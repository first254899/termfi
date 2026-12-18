use super::{
    events::AppState,
    preferences::{self, File, Ui},
};
use crate::db::writer::{CatalogWriter, WritePriority};
use std::{
    io,
    path::Path,
    sync::{Arc, Mutex, mpsc},
    thread,
};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Target {
    entry: Option<i64>,
    revision: i64,
    generation: u64,
}

enum Save {
    Cursor(Target, i64),
    Preferences(Ui),
    Device(String, String),
}

pub(super) struct Session {
    send: mpsc::SyncSender<Save>,
    target: Arc<Mutex<Target>>,
    error: Arc<Mutex<Option<String>>>,
    pub device: String,
    pub blocked: bool,
}

fn checkpoint(
    tx: &rusqlite::Transaction<'_>,
    latest: Target,
    expected: Target,
    ms: i64,
) -> rusqlite::Result<usize> {
    if latest != expected {
        return Ok(0);
    }
    tx.execute(
        "UPDATE session SET position_ms=?1 WHERE id=1 AND entry_id=?2 AND revision=?3",
        (ms, expected.entry, expected.revision),
    )
}

impl Session {
    pub fn start<'s>(
        scope: &'s thread::Scope<'s, '_>,
        writer: &'s CatalogWriter,
        path: &Path,
        state: &mut AppState,
    ) -> Self {
        let mut file = File::open(path.with_file_name("config.toml"));
        let defaults = preferences::Preferences::default();
        let backup;
        let prefs = match &file {
            Ok(f) => &f.prefs,
            Err(e) => {
                let path = path.with_file_name("config.toml.bak");
                backup = path.is_file().then(|| File::open(path).ok()).flatten();
                let source = if backup.is_some() {
                    "last good settings"
                } else {
                    "defaults"
                };
                preferences::warn(
                    state,
                    format!(
                        "Playback disabled. Repair config.toml and restart. {e}. Using {source}. File preserved."
                    ),
                );
                backup.as_ref().map_or(&defaults, |f| &f.prefs)
            }
        };
        prefs.apply(state);
        if file.is_err() {
            state.settings.retain(|row| row.key != "ReplayGain");
        }
        let device = prefs.output.device().to_owned();
        let blocked = if file.is_err() {
            true
        } else if let Err(e) = prefs.output.shared() {
            preferences::warn(state, e.to_string());
            true
        } else {
            false
        };
        let (send, receive) = mpsc::sync_channel(32);
        let target = Arc::new(Mutex::new(Target::default()));
        let error = Arc::new(Mutex::new(None));
        let latest = target.clone();
        let errors = error.clone();
        scope.spawn(move || {
            for save in receive {
                let result = match save {
                    Save::Cursor(expected, ms) => {
                        let latest = latest.clone();
                        writer
                            .execute_sync(WritePriority::Interactive, move |tx| {
                                let target = *latest.lock().unwrap();
                                checkpoint(tx, target, expected, ms)?;
                                Ok(())
                            })
                            .map(|_| ())
                            .map_err(io::Error::other)
                    }
                    Save::Preferences(ui) => writable(&mut file).and_then(|f| {
                        f.prefs.update(ui)?;
                        f.save()
                    }),
                    Save::Device(id, hint) => writable(&mut file).and_then(|f| {
                        f.prefs.output.pin(id, hint);
                        f.save()
                    }),
                };
                if let Err(e) = result {
                    *errors.lock().unwrap() = Some(format!("Session save failed: {e}"));
                }
            }
            if let Some(message) = errors.lock().unwrap().take() {
                eprintln!("{message}");
            }
        });
        Self {
            send,
            target,
            error,
            device,
            blocked,
        }
    }
    pub fn target(&self, state: &AppState, generation: u64) {
        *self.target.lock().unwrap() = Target {
            entry: state.playing_id,
            revision: state.queue_state.revision,
            generation,
        };
    }
    pub fn poll(&self, state: &mut AppState, changed: bool) {
        if changed
            && self
                .send
                .try_send(Save::Preferences(Ui::capture(state)))
                .is_err()
        {
            preferences::warn(state, "Settings busy. Change was not saved.".into());
        }
        if let Some(error) = self.error.lock().unwrap().take() {
            preferences::warn(state, error);
        }
    }
    pub fn pin(&self, id: String, hint: String) -> io::Result<()> {
        self.send
            .try_send(Save::Device(id, hint))
            .map_err(|_| io::Error::other("Settings busy"))
    }
    pub fn cursor(&self, generation: u64, ms: i64, exit: bool) {
        let target = *self.target.lock().unwrap();
        if target.generation != generation || target.entry.is_none() {
            return;
        }
        let save = Save::Cursor(target, ms);
        if exit {
            let _ = self.send.send(save);
        } else if self.send.try_send(save).is_err() {
            *self.error.lock().unwrap() = Some("Session busy. Position was not saved.".into());
        }
    }
}

fn writable(file: &mut io::Result<File>) -> io::Result<&mut File> {
    file.as_mut()
        .map_err(|_| io::Error::other("config.toml is read-only. Repair it and restart."))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn session_checkpoint_rejects_wrong_generation_revision_and_entry() {
        let mut db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("../../migrations/0001.sql"))
            .unwrap();
        db.execute_batch(
            "INSERT INTO tracks(id,title,title_key) VALUES(1,'Song','song');
            INSERT INTO queue_entries VALUES(1,1,0),(2,1,1);
            UPDATE session SET entry_id=2,revision=5;",
        )
        .unwrap();
        let tx = db.transaction().unwrap();
        let current = Target {
            entry: Some(2),
            revision: 5,
            generation: 8,
        };
        assert_eq!(checkpoint(&tx, current, current, 1234).unwrap(), 1);
        assert_eq!(
            checkpoint(
                &tx,
                current,
                Target {
                    generation: 7,
                    ..current
                },
                9000
            )
            .unwrap(),
            0
        );
        for stale in [
            Target {
                revision: 4,
                ..current
            },
            Target {
                entry: Some(1),
                ..current
            },
        ] {
            assert_eq!(checkpoint(&tx, stale, stale, 9000).unwrap(), 0);
        }
        assert_eq!(
            tx.query_row("SELECT position_ms FROM session", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1234
        );
    }
}
