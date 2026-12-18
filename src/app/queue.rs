//! The UI holds the last committed queue. A single pending edit serializes acknowledgements.
use super::events::{AppState, Effect, MockQueueItem, Route, TransportStatus};
use super::shuffle::{self, Mode, Step};
use crate::db::writer::{CatalogWriter, WritePriority};
use rusqlite::{OptionalExtension, Transaction};
use std::{collections::HashSet, sync::mpsc, thread};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Repeat {
    #[default]
    Off,
    All,
    One,
}

impl Repeat {
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::All => "all",
            Self::One => "one",
        }
    }
    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::All,
            Self::All => Self::One,
            Self::One => Self::Off,
        }
    }
}

use super::collections::{Change, Update};
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Edit {
    Shuffle,
    Draw(Step, HashSet<i64>),
    Collection(Change),
    Restore,
    Append(i64),
    Start(i64),
    Select(Option<i64>),
    Joined(i64),
    Next(Option<i64>),
    Swap(i64, i64),
    Remove(i64),
    Repeat(Repeat),
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Queue {
    pub(super) revision: i64,
    pub repeat: Repeat,
    pub shuffle: Mode,
    pub pending: Option<Edit>,
    failed: HashSet<i64>,
    deferred_end: Option<bool>,
    stop_pending: bool,
}

struct Snapshot {
    position_ms: u64,
    collections: Option<Update>,
    notice: Option<&'static str>,
    rows: Option<Vec<MockQueueItem>>,
    current: Option<i64>,
    revision: i64,
    repeat: Repeat,
    shuffle: Mode,
    conflict: bool,
}

fn apply(tx: &Transaction<'_>, expected: i64, edit: Edit) -> rusqlite::Result<Snapshot> {
    let (revision, current, mode): (i64, Option<i64>, String) = tx.query_row(
        "SELECT revision,entry_id,repeat_mode FROM session WHERE id=1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let mut repeat = match mode.as_str() {
        "off" => Repeat::Off,
        "all" => Repeat::All,
        "one" => Repeat::One,
        _ => return Err(rusqlite::Error::InvalidQuery),
    };
    let mut shuffle = Mode::load(tx)?;
    let conflict = edit != Edit::Restore && revision != expected;
    let mut next = current;
    let mut revision = revision;
    let mut notice = None;
    let before = tx.total_changes();
    let collections = if conflict || edit == Edit::Restore {
        Update::load(tx, None)?
    } else if let Edit::Collection(change) = &edit {
        notice = Some(change.apply(tx)?);
        // Stale or rejected edits need a fresh snapshot, not a local delta.
        Update::load(tx, (tx.total_changes() > before).then_some(change))?
    } else {
        None
    };
    if !conflict
        && edit != Edit::Restore
        && (!matches!(edit, Edit::Collection(_))
            || (matches!(edit, Edit::Collection(Change::Enqueue(_)))
                && tx.total_changes() > before))
    {
        let end = || {
            tx.query_row(
                "SELECT coalesce(max(pos),-1)+1 FROM queue_entries",
                [],
                |r| r.get::<_, i64>(0),
            )
        };
        match edit {
            Edit::Shuffle => shuffle = shuffle.change(tx, current)?,
            Edit::Draw(step, ref failed) => {
                next = shuffle::step(tx, shuffle, current, step, repeat == Repeat::All, failed)?
            }
            Edit::Collection(_) => {}
            Edit::Start(track) | Edit::Append(track) => {
                let existing = if matches!(edit, Edit::Start(_)) {
                    tx.query_row(
                        "SELECT id FROM queue_entries WHERE track_id=?1 ORDER BY pos LIMIT 1",
                        [track],
                        |r| r.get(0),
                    )
                    .optional()?
                } else {
                    None
                };
                let id = match existing {
                    Some(id) => id,
                    None => tx.query_row(
                        "INSERT INTO queue_entries(track_id,pos) VALUES(?1,?2) RETURNING id",
                        [track, end()?],
                        |r| r.get(0),
                    )?,
                };
                if matches!(edit, Edit::Start(_)) {
                    next = Some(id);
                }
            }
            Edit::Select(id) | Edit::Next(id) => next = id,
            Edit::Joined(id) => next = Some(id),
            Edit::Swap(a, b) => {
                let pos = |id: i64| {
                    tx.query_row("SELECT pos FROM queue_entries WHERE id=?1", [id], |r| {
                        r.get::<_, i64>(0)
                    })
                };
                let (x, y) = (pos(a)?, pos(b)?);
                // SQLite enforces UNIQUE(pos) on each update.
                for (id, slot) in [(a, end()?), (b, x), (a, y)] {
                    tx.execute("UPDATE queue_entries SET pos=?2 WHERE id=?1", [id, slot])?;
                }
            }
            Edit::Remove(id) => {
                if Some(id) == current {
                    next = tx
                        .query_row(
                            "SELECT id FROM queue_entries WHERE pos >
                        (SELECT pos FROM queue_entries WHERE id=?1) ORDER BY pos LIMIT 1",
                            [id],
                            |r| r.get(0),
                        )
                        .optional()?;
                }
                if tx.execute("DELETE FROM queue_entries WHERE id=?1", [id])? != 1 {
                    return Err(rusqlite::Error::QueryReturnedNoRows);
                }
            }
            Edit::Repeat(value) => repeat = value,
            Edit::Restore => unreachable!(),
        }
        if shuffle != Mode::Off
            && matches!(edit, Edit::Start(_) | Edit::Select(Some(_)))
            && let Some(id) = next
        {
            shuffle::record(tx, id)?;
        }
        let reset = next != current
            || matches!(
                edit,
                Edit::Start(_) | Edit::Select(_) | Edit::Next(_) | Edit::Draw(..)
            );
        revision = tx.query_row(
            "UPDATE session SET entry_id=?1,repeat_mode=?2,
            position_ms=CASE WHEN ?3 THEN 0 ELSE position_ms END, revision=revision+1
            WHERE id=1 AND revision=?4 RETURNING revision",
            (next, repeat.label(), reset, expected),
            |r| r.get(0),
        )?;
    }
    let rows = if conflict
        || matches!(
            edit,
            Edit::Restore
                | Edit::Start(_)
                | Edit::Append(_)
                | Edit::Remove(_)
                | Edit::Swap(..)
                | Edit::Collection(Change::Enqueue(_))
        ) {
        let mut stmt = tx.prepare(
            "SELECT q.id,q.track_id,t.title FROM queue_entries q
        JOIN tracks t ON t.id=q.track_id ORDER BY q.pos",
        )?;
        let rows = stmt
            .query_map([], |r| {
                let id = r.get(0)?;
                Ok(MockQueueItem {
                    id,
                    track_id: r.get(1)?,
                    title: r.get(2)?,
                    artist: String::new(),
                    state: if Some(id) == next {
                        "Current"
                    } else {
                        "Queued"
                    },
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Some(rows)
    } else {
        None
    };
    let position_ms=tx.query_row(
        "SELECT max(0,min(s.position_ms,CASE WHEN t.duration_ms>0 THEN t.duration_ms-1 ELSE s.position_ms END))
         FROM session s LEFT JOIN queue_entries q ON q.id=s.entry_id LEFT JOIN tracks t ON t.id=q.track_id WHERE s.id=1",
        [],|r|r.get::<_,i64>(0))? as u64;
    Ok(Snapshot {
        position_ms,
        collections,
        notice,
        rows,
        current: next,
        shuffle,
        revision,
        repeat,
        conflict,
    })
}

pub(crate) struct Client {
    requests: mpsc::SyncSender<(i64, Edit)>,
    replies: mpsc::Receiver<Result<Snapshot, String>>,
    sent: bool,
}

impl Client {
    pub fn start<'s>(
        scope: &'s thread::Scope<'s, '_>,
        writer: &'s CatalogWriter,
        state: &mut AppState,
    ) -> Self {
        let (requests, receive) = mpsc::sync_channel(1);
        let (send, replies) = mpsc::sync_channel(1);
        scope.spawn(move || {
            while let Ok((revision, edit)) = receive.recv() {
                let (stage, result) = mpsc::sync_channel(1);
                let ack = writer.execute_sync(WritePriority::Interactive, move |tx| {
                    let _ = stage.send(apply(tx, revision, edit)?);
                    Ok(())
                });
                let answer = ack
                    .map_err(|e| e.to_string())
                    .and_then(|_| result.recv().map_err(|e| e.to_string()));
                if send.send(answer).is_err() {
                    break;
                }
            }
        });
        state.request_queue(Edit::Restore);
        Self {
            requests,
            replies,
            sent: false,
        }
    }

    pub fn poll(&mut self, state: &mut AppState, effects: &mut Vec<Effect>) {
        let Some(edit) = state.queue_state.pending.as_ref() else {
            return;
        };
        if !self.sent {
            self.sent = self
                .requests
                .try_send((state.queue_state.revision, edit.clone()))
                .is_ok();
        }
        match self.replies.try_recv() {
            Err(mpsc::TryRecvError::Empty) if self.sent => return,
            Ok(result) => state.finish_queue(edit.clone(), result, effects),
            _ => state.finish_queue(
                edit.clone(),
                Err("Queue worker unavailable".into()),
                effects,
            ),
        }
        self.sent = false;
    }
}

impl AppState {
    pub(super) fn successor(&self) -> Option<(i64, i64)> {
        if self.queue_state.shuffle != Mode::Off || self.queue_state.repeat == Repeat::One {
            return None;
        }
        let current = self.playing_id?;
        if self.queue.last()?.id == current {
            return None;
        }
        let index = self.queue.iter().position(|q| q.id == current)?;
        let item = self.queue.get(index + 1)?;
        Some((item.id, item.track_id))
    }

    pub(crate) fn request_queue(&mut self, edit: Edit) {
        if self.queue_state.pending.is_some() {
            self.status_notice = Some("Queue edit pending. Retry shortly.".into());
        } else {
            self.queue_state.pending = Some(edit);
            self.status_notice = Some("Saving queue…".into());
        }
        self.dirty = true;
    }

    pub(crate) fn queue_stop(&mut self, effects: &mut Vec<Effect>) {
        self.stop_playback(effects);
        self.queue_state.deferred_end = None;
        if self.queue_state.pending.is_some() {
            self.queue_state.stop_pending = true;
        } else {
            self.request_queue(Edit::Select(None));
        }
    }

    pub(crate) fn queue_step(&mut self, previous: bool, ended: Option<bool>) {
        if self.queue_state.pending.is_some() {
            if ended.is_some() {
                self.queue_state.deferred_end = ended;
            } else {
                self.status_notice = Some("Queue busy. Retry shortly.".into());
                self.dirty = true;
            }
            return;
        }
        let index = self
            .queue
            .iter()
            .position(|q| Some(q.id) == self.playing_id);
        if ended == Some(true) {
            if let Some(id) = self.playing_id {
                self.queue_state.failed.insert(id);
            }
        } else {
            self.queue_state.failed.clear();
        }
        if self.queue_state.shuffle != Mode::Off {
            let step = if index.is_some()
                && ((previous && self.restart_previous)
                    || (ended == Some(false) && self.queue_state.repeat == Repeat::One))
            {
                Step::Restart
            } else if previous {
                Step::Previous
            } else if index.is_some() && ended.is_none() {
                Step::Next
            } else {
                Step::Auto
            };
            self.request_queue(Edit::Draw(step, self.queue_state.failed.clone()));
            return;
        }
        let next = match index {
            None => self.queue.first(),
            Some(i) if previous => self.queue.get(if self.restart_previous {
                i
            } else {
                i.saturating_sub(1)
            }),
            Some(i) if ended == Some(false) && self.queue_state.repeat == Repeat::One => {
                self.queue.get(i)
            }
            Some(i) => {
                let wrap = if self.queue_state.repeat == Repeat::All {
                    i + 1
                } else {
                    0
                };
                self.queue[i + 1..]
                    .iter()
                    .chain(&self.queue[..wrap])
                    .find(|q| !self.queue_state.failed.contains(&q.id))
            }
        };
        let id = next.map(|q| q.id);
        self.request_queue(if index.is_some() && !previous && ended.is_none() {
            Edit::Next(id)
        } else {
            Edit::Select(id)
        });
    }

    fn finish_queue(
        &mut self,
        edit: Edit,
        result: Result<Snapshot, String>,
        effects: &mut Vec<Effect>,
    ) {
        self.queue_state.pending = None;
        self.dirty = true;
        let stop = std::mem::take(&mut self.queue_state.stop_pending);
        let ended = self.queue_state.deferred_end.take();
        let before = self.playing_id;
        match result {
            Err(e) => {
                if matches!(edit, Edit::Joined(_)) && !stop {
                    self.stop_playback(effects);
                    self.request_queue(Edit::Restore);
                    self.status_notice = Some(format!("Join not saved. Restoring queue: {e}"));
                    return;
                }
                self.status_notice = Some(format!("Queue unchanged. Retry: {e}"));
            }
            Ok(snapshot) => {
                let selected = self.current_frame().selected;
                let bookmark = self.queue.get(selected).map(|q| q.id);
                if let Some(rows) = snapshot.rows {
                    self.queue = rows;
                }
                self.queue_state.revision = snapshot.revision;
                self.queue_state.repeat = snapshot.repeat;
                self.queue_state.shuffle = snapshot.shuffle;
                self.status_notice = Some(
                    if snapshot.conflict {
                        "Queue changed. Reloaded, retry the edit."
                    } else {
                        "Queue ready"
                    }
                    .into(),
                );
                if let Some(msg) = snapshot.notice {
                    self.status_notice = Some(msg.into());
                }
                if let Some(collections) = snapshot.collections {
                    self.collections.merge(collections);
                    if matches!(self.current_route(), Route::Playlists | Route::Favorites)
                        || self.open_playlist().is_some()
                    {
                        if let Edit::Collection(Change::Move(key, id, _)) = &edit
                            && let Some(pl) = self.open_playlist()
                            && pl.key.0 == key.0
                            && let Some(pos) = pl.entries.iter().position(|e| e.id == *id)
                        {
                            self.current_frame_mut().selected = pos;
                        }
                        self.sync_empty_view_state();
                        self.clamp_scroll();
                    }
                }
                if self.current_route() == Route::Queue {
                    let index = self
                        .queue
                        .iter()
                        .position(|q| Some(q.id) == bookmark)
                        .unwrap_or(selected);
                    self.current_frame_mut().selected = index;
                    self.sync_empty_view_state();
                    self.clamp_scroll();
                }
                if stop {
                    self.request_queue(Edit::Select(None));
                    return;
                }
                let manual =
                    !snapshot.conflict && matches!(edit, Edit::Next(_) | Edit::Draw(Step::Next, _));
                let play = manual
                    || (!snapshot.conflict
                        && matches!(edit, Edit::Start(_) | Edit::Select(_) | Edit::Draw(..)));
                if play || before != snapshot.current {
                    if let Some(item) = self.queue.iter().find(|q| Some(q.id) == snapshot.current) {
                        self.playing_id = Some(item.id);
                        self.current_title.clone_from(&item.title);
                        self.current_artist.clear();
                        self.current_album.clear();
                        self.signal.clear();
                        self.position_sec = 0;
                        self.duration_sec = 0;
                        self.restart_previous = false;
                        if play {
                            self.transport = TransportStatus::Idle;
                            effects.push(if manual {
                                Effect::Advance(Some(item.track_id))
                            } else {
                                Effect::LoadTrack(item.track_id)
                            });
                        } else {
                            self.transport = TransportStatus::Paused;
                            self.position_sec =
                                (snapshot.position_ms / 1000).min(u32::MAX as u64) as u32;
                            effects.push(Effect::LoadPaused(item.track_id, snapshot.position_ms));
                        }
                    } else if manual {
                        self.clear_playback();
                        effects.push(Effect::Advance(None));
                    } else {
                        self.stop_playback(effects);
                    }
                    return;
                }
            }
        }
        if stop {
            self.request_queue(Edit::Select(None));
        } else if let Some(failed) = ended {
            self.queue_step(false, Some(failed));
        }
    }
}

#[cfg(test)]
mod shuffle_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::events::{Action, Event, FocusPane, RouteFrame, reduce};
    use rusqlite::Connection;

    fn setup() -> (Connection, AppState) {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("../../migrations/0001.sql"))
            .unwrap();
        db.execute_batch(
            "INSERT INTO tracks(id,title,title_key) VALUES(42,'Orbit','orbit'),(73,'Moon','moon');",
        )
        .unwrap();
        let mut state = AppState::new_mock(String::new(), false);
        state.queue.clear();
        state.live_browse = true;
        state.focus = FocusPane::Content;
        state.route_stack = vec![RouteFrame::top_level(Route::Queue)];
        state.transport = TransportStatus::Idle;
        (db, state)
    }

    fn commit(db: &mut Connection, app: &mut AppState) -> Vec<Effect> {
        let edit = app.queue_state.pending.take().unwrap();
        let tx = db.transaction().unwrap();
        let result = apply(&tx, app.queue_state.revision, edit.clone()).unwrap();
        tx.commit().unwrap();
        let mut effects = vec![];
        app.finish_queue(edit, Ok(result), &mut effects);
        effects
    }

    fn input(app: &mut AppState, action: Action) {
        let mut effects = vec![];
        reduce(app, Event::Input(action), &mut effects);
        assert!(effects.is_empty(), "Transport ran before commit");
    }

    #[test]
    fn collection_updates_preserve_unrelated_lists_and_reload_stale_edits() {
        let (mut db, mut app) = setup();
        for name in ["First", "Second"] {
            app.request_queue(Edit::Collection(Change::Create(name.into())));
            commit(&mut db, &mut app);
        }
        let key = app.collections.lists[0].key;
        for change in [
            Change::Add(key, 42),
            Change::Favorite(73, true),
            Change::Delete(key),
        ] {
            app.request_queue(Edit::Collection(change));
            commit(&mut db, &mut app);
        }
        assert_eq!(app.collections.lists.len(), 2);
        assert_eq!(app.collections.lists[0].entries[0].track, 42);
        assert_eq!(app.collections.favorites[0].track, 73);
        assert!(app.status_notice.unwrap().contains("Reloaded"));
    }

    #[test]
    fn live_navigation_skips_unavailable_screens_and_actions() {
        let (_, mut app) = setup();
        app.focus = FocusPane::Nav;
        app.route_stack = vec![RouteFrame::top_level(Route::Recent)];
        app.nav_selected = Route::Recent.index();
        let mut effects = vec![];
        reduce(&mut app, Event::Input(Action::MoveDown), &mut effects);
        assert_eq!(app.current_route(), Route::Devices);
        reduce(
            &mut app,
            Event::Input(Action::OpenContextMenu),
            &mut effects,
        );
        assert!(app.modal.is_none());
        reduce(&mut app, Event::Input(Action::MoveUp), &mut effects);
        assert_eq!(app.current_route(), Route::Recent);
    }

    #[test]
    #[ignore = "manual release timing"]
    fn large_queue_profile() {
        use ratatui::{Terminal, backend::TestBackend};
        use std::time::Instant;
        let (mut db, mut app) = setup();
        db.execute_batch(
            "WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM n WHERE i<9999)
            INSERT INTO queue_entries SELECT i+1,42,i FROM n",
        )
        .unwrap();
        app.request_queue(Edit::Restore);
        commit(&mut db, &mut app);
        let mut terminal = Terminal::new(TestBackend::new(100, 26)).unwrap();
        let mut samples = Vec::new();
        for id in 1..=101 {
            let start = Instant::now();
            app.request_queue(Edit::Select(Some(id)));
            commit(&mut db, &mut app);
            terminal
                .draw(|f| crate::ui::screens::render_app(&app, f))
                .unwrap();
            if id != 1 {
                samples.push(start.elapsed());
            }
        }
        assert_eq!(app.playing_id, Some(101));
        samples.sort();
        eprintln!(
            "select + draw p50 {:?} p95 {:?} max {:?}",
            samples[49], samples[94], samples[99]
        );
    }

    #[test]
    fn failed_join_stops_and_restores_last_committed_entry_paused() {
        let (mut db, mut app) = setup();
        db.execute_batch(
            "INSERT INTO queue_entries VALUES(1,42,0),(2,73,1);
            UPDATE session SET entry_id=1;",
        )
        .unwrap();
        app.playing_id = Some(2);
        let mut effects = vec![];
        app.finish_queue(Edit::Joined(2), Err("disk full".into()), &mut effects);
        assert_eq!(effects, [Effect::Stop]);
        assert_eq!(commit(&mut db, &mut app), [Effect::LoadPaused(42, 0)]);
        assert_eq!(app.playing_id, Some(1));
    }

    #[test]
    fn session_restore_clamps_to_track_and_stays_paused() {
        let (mut db, mut app) = setup();
        db.execute_batch(
            "UPDATE tracks SET duration_ms=9012;
            INSERT INTO queue_entries VALUES(1,42,0),(2,42,1);
            UPDATE session SET entry_id=2,position_ms=23000,revision=14;",
        )
        .unwrap();
        app.request_queue(Edit::Restore);
        assert_eq!(commit(&mut db, &mut app), [Effect::LoadPaused(42, 9011)]);
        assert_eq!(app.transport, TransportStatus::Paused);
        assert_eq!(app.queue_state.revision, 14);
        assert_eq!(app.playing_id, Some(2));
        assert_eq!(app.position_sec, 9);
    }

    #[test]
    fn shuffle_repeat_one_holds_until_manual_next() {
        let (mut db, mut app) = setup();
        db.execute_batch(
            "INSERT INTO roots VALUES(1,x'01',NULL,'Music','online');
             INSERT INTO locations(track_id,root_id,rel,parent,size,mtime_ticks,seen_gen,state)
             SELECT id,1,CAST(id AS BLOB),x'',1,0,1,'present' FROM tracks;",
        )
        .unwrap();
        for edit in [Edit::Start(42), Edit::Append(73), Edit::Repeat(Repeat::One)] {
            app.request_queue(edit);
            commit(&mut db, &mut app);
        }
        input(&mut app, Action::CycleShuffle);
        assert!(commit(&mut db, &mut app).is_empty());
        app.queue_step(false, Some(false));
        assert_eq!(commit(&mut db, &mut app), [Effect::LoadTrack(42)]);
        input(&mut app, Action::NextTrack);
        assert_eq!(commit(&mut db, &mut app), [Effect::Advance(Some(73))]);
        input(&mut app, Action::CycleShuffle);
        commit(&mut db, &mut app);
        input(&mut app, Action::CycleShuffle);
        commit(&mut db, &mut app);
        assert_eq!(app.queue_state.shuffle, Mode::Off);
    }

    #[test]
    fn duplicates_follow_entry_identity_and_removal_pauses_successor() {
        let (mut db, mut app) = setup();
        app.request_queue(Edit::Start(42));
        assert_eq!(commit(&mut db, &mut app), [Effect::LoadTrack(42)]);
        let first = app.playing_id.unwrap();
        input(&mut app, Action::Enqueue);
        assert!(commit(&mut db, &mut app).is_empty());
        let copy = app.queue[1].id;
        assert_ne!(first, copy);
        app.request_queue(Edit::Append(73));
        commit(&mut db, &mut app);
        app.position_sec = 17;
        input(&mut app, Action::MoveQueueDown);
        assert_eq!(app.queue[0].id, first);
        assert!(commit(&mut db, &mut app).is_empty());
        assert_eq!(app.current_frame().selected, 1);
        assert_eq!(app.position_sec, 17);
        assert_eq!(app.playing_id, Some(first));
        input(&mut app, Action::DeleteItem);
        assert_eq!(commit(&mut db, &mut app), [Effect::LoadPaused(73, 0)]);
        assert_eq!(app.transport, TransportStatus::Paused);
        assert_eq!(app.queue[0].id, copy);
        assert_eq!(app.playing_id, Some(app.queue[1].id));
        input(&mut app, Action::DeleteItem);
        assert_eq!(commit(&mut db, &mut app), [Effect::Stop]);
    }

    #[test]
    fn manual_next_ignores_repeat_one_and_failed_cycle_is_finite() {
        let (mut db, mut app) = setup();
        for edit in [Edit::Start(42), Edit::Append(73), Edit::Repeat(Repeat::One)] {
            app.request_queue(edit);
            commit(&mut db, &mut app);
        }
        app.queue_step(false, Some(false));
        assert_eq!(commit(&mut db, &mut app), [Effect::LoadTrack(42)]);
        input(&mut app, Action::NextTrack);
        assert_eq!(commit(&mut db, &mut app), [Effect::Advance(Some(73))]);
        app.restart_previous = true;
        input(&mut app, Action::PrevTrack);
        assert_eq!(commit(&mut db, &mut app), [Effect::LoadTrack(73)]);
        input(&mut app, Action::PrevTrack);
        assert_eq!(commit(&mut db, &mut app), [Effect::LoadTrack(42)]);
        input(&mut app, Action::CycleRepeat);
        commit(&mut db, &mut app);
        assert_eq!(app.queue_state.repeat, Repeat::Off);
        input(&mut app, Action::NextTrack);
        commit(&mut db, &mut app);
        app.queue_step(false, Some(false));
        assert_eq!(commit(&mut db, &mut app), [Effect::Stop]);
        input(&mut app, Action::CycleRepeat);
        commit(&mut db, &mut app);
        input(&mut app, Action::NextTrack);
        commit(&mut db, &mut app);
        input(&mut app, Action::NextTrack);
        commit(&mut db, &mut app);
        app.queue_step(false, Some(true));
        assert_eq!(commit(&mut db, &mut app), [Effect::LoadTrack(42)]);
        app.queue_step(false, Some(true));
        assert_eq!(commit(&mut db, &mut app), [Effect::Stop]);
        assert_eq!(app.queue_state.pending, None);
    }

    #[test]
    fn mid_swap_abort_rolls_back_and_stale_revision_reloads() {
        let (mut db, mut app) = setup();
        for edit in [Edit::Start(42), Edit::Append(73)] {
            app.request_queue(edit);
            commit(&mut db, &mut app);
        }
        db.execute_batch("CREATE TEMP TRIGGER fail_swap BEFORE UPDATE OF pos ON queue_entries WHEN NEW.pos=0 BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
        input(&mut app, Action::MoveQueueDown);
        let edit = app.queue_state.pending.take().unwrap();
        let tx = db.transaction().unwrap();
        assert!(apply(&tx, 2, edit.clone()).is_err());
        tx.rollback().unwrap();
        let mut effects = vec![];
        app.finish_queue(edit, Err("injected".into()), &mut effects);
        assert!(effects.is_empty());
        assert_eq!(app.queue_state.revision, 2);
        assert_eq!(
            db.query_row("SELECT track_id FROM queue_entries WHERE pos=0", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap(),
            42
        );
        db.execute_batch("UPDATE session SET revision=3,repeat_mode='one'")
            .unwrap();
        input(&mut app, Action::DeleteItem);
        assert!(commit(&mut db, &mut app).is_empty());
        assert_eq!(app.queue.len(), 2);
        assert_eq!(app.queue_state.repeat, Repeat::One);
        assert!(app.status_notice.unwrap().contains("retry"));
    }

    #[test]
    fn end_during_reorder_uses_committed_order_and_stop_wins_race() {
        let (mut db, mut app) = setup();
        for edit in [Edit::Start(42), Edit::Append(73)] {
            app.request_queue(edit);
            commit(&mut db, &mut app);
        }
        input(&mut app, Action::MoveQueueDown);
        app.queue_step(false, Some(false));
        assert!(commit(&mut db, &mut app).is_empty());
        assert_eq!(commit(&mut db, &mut app), [Effect::Stop]);
        input(&mut app, Action::Enter);
        let mut effects = vec![];
        app.queue_stop(&mut effects);
        assert_eq!(effects, [Effect::Stop]);
        assert!(commit(&mut db, &mut app).is_empty());
        assert_eq!(commit(&mut db, &mut app), [Effect::Stop]);
    }
}
