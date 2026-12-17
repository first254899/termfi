use super::events::MockRecent;
use crate::db::writer::{CatalogWriter, WritePriority};
use rusqlite::Transaction;
use std::{
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy)]
struct Interval {
    token: [u8; 16],
    track: i64,
    started: i64,
    heard: i64,
    reason: &'static str,
}

#[derive(Default)]
struct Listening {
    current: Option<Interval>,
    frames: u64,
    checkpoint: i64,
}

type Recent = Result<Vec<MockRecent>, String>;
pub(super) type Updates = Arc<Mutex<Option<Recent>>>;
pub(super) struct Recorder {
    send: mpsc::SyncSender<Interval>,
    listening: Listening,
}

impl Recorder {
    pub fn start<'s>(
        scope: &'s thread::Scope<'s, '_>,
        writer: &'s CatalogWriter,
        updates: Updates,
    ) -> Self {
        let (send, receive) = mpsc::sync_channel(16);
        scope.spawn(move || {
            // Recovery precedes all events from this process. Publish only after commit.
            for event in std::iter::once(None).chain(receive.into_iter().map(Some)) {
                let (stage, rows) = mpsc::sync_channel(1);
                let result = writer
                    .execute_sync(WritePriority::Interactive, move |tx| {
                        let _ = stage.send(save(tx, event)?);
                        Ok(())
                    })
                    .map_err(|e| e.to_string())
                    .and_then(|_| rows.recv().map_err(|e| e.to_string()));
                *updates.lock().unwrap() = Some(result);
            }
        });
        Self {
            send,
            listening: Listening::default(),
        }
    }
    pub fn observe(&mut self, track: i64, frames: u64, rate: u32) {
        if frames == 0 {
            return;
        }
        let state = &mut self.listening;
        if state.current.is_none() {
            let Ok(guid) = windows::core::GUID::new() else {
                return;
            };
            let started = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as i64;
            state.current = Some(Interval {
                token: guid.to_u128().to_le_bytes(),
                track,
                started,
                heard: 0,
                reason: "open",
            });
        }
        state.frames = state.frames.saturating_add(frames);
        let row = state.current.as_mut().unwrap();
        row.heard = (state.frames.saturating_mul(1000) / u64::from(rate)) as i64;
        if (state.checkpoint == 0 || row.heard - state.checkpoint >= 5000)
            && self.send.try_send(*row).is_ok()
        {
            state.checkpoint = row.heard.max(1);
        }
    }
    pub fn save(&mut self, reason: &'static str) {
        if let Some(mut row) = self.listening.current {
            row.reason = reason;
            let _ = self.send.send(row);
            if reason != "open" {
                self.listening = Listening::default();
            }
        }
    }
}

fn save(tx: &Transaction<'_>, event: Option<Interval>) -> rusqlite::Result<Vec<MockRecent>> {
    if let Some(row) = event {
        let mut stmt = tx.prepare(
            "INSERT INTO history(play_token,track_id,started_ms,heard_ms,reason)
             VALUES(?1,?2,?3,?4,?5)
             ON CONFLICT(play_token) DO UPDATE SET heard_ms=max(heard_ms,excluded.heard_ms),
             reason=excluded.reason WHERE history.reason='open' RETURNING track_id",
        )?;
        let track = stmt
            .query_map(
                (row.token, row.track, row.started, row.heard, row.reason),
                |r| r.get::<_, i64>(0),
            )?
            .next()
            .transpose()?;
        drop(stmt);
        if row.reason != "open"
            && let Some(id) = track
        {
            crate::db::writer::refresh_stats(tx, id)?;
        }
    } else {
        let mut stmt = tx.prepare(
            "UPDATE history SET reason='interrupted' WHERE reason='open' RETURNING track_id",
        )?;
        let tracks = stmt
            .query_map([], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for id in tracks {
            crate::db::writer::refresh_stats(tx, id)?;
        }
    }
    let mut recent = tx.prepare(
        "SELECT h.track_id,strftime('%m-%d %H:%M',h.started_ms/1000,'unixepoch','localtime'),
         t.title,h.heard_ms,h.reason,EXISTS(SELECT 1 FROM locations l JOIN roots r ON r.id=l.root_id
         WHERE l.track_id=t.id AND l.state='present' AND r.state='online'),h.id
         FROM history h JOIN tracks t ON t.id=h.track_id ORDER BY h.started_ms DESC,h.id DESC LIMIT 100",
    )?;
    recent
        .query_map([], |r| {
            let ms: i64 = r.get(3)?;
            let reason: String = r.get(4)?;
            let status = if r.get::<_, bool>(5)? {
                ""
            } else {
                " · offline"
            };
            Ok(MockRecent {
                id: r.get(6)?,
                track: r.get(0)?,
                started: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                title: r.get(2)?,
                heard: format!("{}:{:02} · {reason}{status}", ms / 60000, ms / 1000 % 60),
            })
        })?
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    fn commit(db: &mut Connection, event: Option<Interval>) -> Vec<MockRecent> {
        let tx = db.transaction().unwrap();
        let rows = save(&tx, event).unwrap();
        tx.commit().unwrap();
        rows
    }

    #[test]
    fn history_fake_clock_duplicate_terminal_and_restart() {
        let path = std::env::temp_dir().join(format!(
            "termfi-history-{}.db",
            windows::core::GUID::new().unwrap().to_u128()
        ));
        let mut db = Connection::open(&path).unwrap();
        db.execute_batch(include_str!("../../migrations/0001.sql"))
            .unwrap();
        db.execute_batch(
            "INSERT INTO tracks(id,title,title_key,duration_ms) VALUES
            (1,'Short','short',2001),(2,'Unknown','unknown',NULL),(3,'Long','long',90000)",
        )
        .unwrap();
        let (send, events) = mpsc::sync_channel(16);
        let mut recorder = Recorder {
            send,
            listening: Listening::default(),
        };
        recorder.observe(1, 0, 44100);
        assert!(events.try_recv().is_err());
        recorder.observe(1, 22050, 44100);
        let first = events.recv().unwrap();
        commit(&mut db, Some(first));
        recorder.observe(1, 22050, 44100);
        recorder.save("open");
        let paused = events.recv().unwrap();
        assert_eq!(paused.heard, 1000);
        commit(&mut db, Some(paused));
        recorder.observe(1, 45, 44100);
        recorder.save("ended");
        recorder.save("next");
        let end = events.recv().unwrap();
        assert!(events.try_recv().is_err());
        assert_eq!(end.token, first.token);
        assert_eq!(end.heard, 1001);
        db.execute_batch("CREATE TEMP TRIGGER full BEFORE INSERT ON stats BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
        {
            let tx = db.transaction().unwrap();
            assert!(save(&tx, Some(end)).is_err());
        }
        db.execute_batch("DROP TRIGGER full").unwrap();
        assert_eq!(
            db.query_row(
                "SELECT heard_ms FROM history WHERE reason='open'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            1000
        );
        commit(&mut db, Some(end));
        commit(
            &mut db,
            Some(Interval {
                reason: "next",
                ..first
            }),
        );
        commit(&mut db, Some(first));
        for (n, track, heard, reason) in [
            (1, 1, 1000, "next"),
            (2, 2, 29999, "stopped"),
            (3, 2, 30000, "next"),
            (4, 3, 30000, "open"),
        ] {
            commit(
                &mut db,
                Some(Interval {
                    token: [n; 16],
                    started: first.started + n as i64,
                    track,
                    heard,
                    reason,
                }),
            );
        }
        drop(db);
        let mut db = Connection::open(&path).unwrap();
        let rows = commit(&mut db, None);
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0].track, 3);
        assert!(rows[0].heard.contains("interrupted"));
        assert!(rows[4].heard.contains("ended"));
        assert_eq!(commit(&mut db, None), rows);
        let stats = db
            .prepare("SELECT track_id,plays,skips FROM stats ORDER BY track_id")
            .unwrap()
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(stats, [(1, 1, 1), (2, 1, 0), (3, 1, 0)]);
        drop(db);
        std::fs::remove_file(path).unwrap();
    }
}
