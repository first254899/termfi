use super::events::{AppState, Effect, Event, MockDevice, Route, TransportStatus, reduce};
use super::history::{Recorder, Updates};
use super::queue::Edit;
use super::session::Session;
use crate::{
    audio::{Playback, ReplayGain, ReplayTags, shared::Endpoint},
    db::Catalog,
    devices,
    library::{identity, scan},
};
use std::{
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{
            AtomicU8, AtomicU64,
            Ordering::{Acquire, Release},
        },
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

pub(crate) fn play(
    path: PathBuf,
    mode: super::config::DataDirMode,
    output: Option<String>,
    volume: Option<u8>,
) -> io::Result<()> {
    thread::Builder::new()
        .name("termfi-shared".into())
        .spawn(move || play_file(path, mode, output, volume))?
        .join()
        .map_err(|_| io::Error::other("Shared output worker stopped"))?
}

fn play_file(
    path: PathBuf,
    mode: super::config::DataDirMode,
    output: Option<String>,
    volume: Option<u8>,
) -> io::Result<()> {
    let owner = super::config::DataDirOwner::acquire(mode).map_err(io::Error::other)?;
    let config = crate::app::preferences::File::open(owner.paths().config_path.clone())?;
    config.prefs.output.shared()?;
    let (mode, preamp) = config.prefs.replay();
    let mut tags = ReplayTags::default();
    if mode != ReplayGain::Off
        && let Ok(media) = crate::library::tags::read(&path)
    {
        tags = ReplayTags {
            track: media.gain,
            track_peak: media.peak,
            album: media.album_gain,
            album_peak: media.album_peak,
        };
    }
    crate::audio::shared::play_file(path, config, output, volume, tags.multiplier(mode, preamp))
}

struct Track {
    tags: ReplayTags,
    path: PathBuf,
    artist: String,
    album: String,
    duration_ms: u64,
    rate: u32,
}

fn resolve(db: &rusqlite::Connection, id: i64) -> Result<Track, Box<dyn std::error::Error>> {
    let mut stmt = db.prepare_cached(
        "SELECT r.path,r.volume,l.rel,l.volume,l.file_id,t.duration_ms,t.rate_hz,a.name,b.title,
          t.track_gain_db,t.track_peak,t.album_gain_db,t.album_peak
         FROM tracks t JOIN locations l ON l.track_id=t.id JOIN roots r ON r.id=l.root_id
         LEFT JOIN track_artists ta ON ta.track_id=t.id LEFT JOIN artists a ON a.id=ta.artist_id
         LEFT JOIN albums b ON b.id=t.album_id
         WHERE t.id=?1 AND r.state='online' AND l.state='present' ORDER BY ta.pos LIMIT 1",
    )?;
    let mut rows = stmt.query([id])?;
    let row = rows.next()?.ok_or("Track missing or offline")?;
    let root = scan::decode(&row.get::<_, Vec<u8>>(0)?)?;
    let rel = scan::decode(&row.get::<_, Vec<u8>>(2)?)?;
    if !identity::root_accessible(&root, &row.get::<_, Vec<u8>>(1)?)
        || identity::old_path_state(&root, &rel) != identity::PathAbsence::Present
    {
        return Err("Track path unavailable or changed".into());
    }
    let path = root.join(rel);
    let (key, meta) = scan::inspect(&path)?;
    if !meta.is_file()
        || row
            .get::<_, Option<Vec<u8>>>(3)?
            .is_some_and(|v| v != key[..8])
        || row
            .get::<_, Option<Vec<u8>>>(4)?
            .is_some_and(|v| v != key[8..])
    {
        return Err("Track identity changed. Rescan the library.".into());
    }
    Ok(Track {
        tags: ReplayTags {
            track: row.get(9).ok(),
            track_peak: row.get(10).ok(),
            album: row.get(11).ok(),
            album_peak: row.get(12).ok(),
        },
        path,
        duration_ms: row
            .get::<_, Option<i64>>(5)?
            .unwrap_or_default()
            .try_into()?,
        rate: row.get::<_, Option<u32>>(6)?.unwrap_or_default(),
        artist: row.get::<_, Option<String>>(7)?.unwrap_or_default(),
        album: row.get::<_, Option<String>>(8)?.unwrap_or_default(),
    })
}

#[derive(Default)]
struct Intent {
    resume_ms: u64,
    id: Option<i64>,
    paused: bool,
    frame: u64,
    rate: u32,
    duration_ms: u64,
    retry: Option<Instant>,
    failures: usize,
}

impl Intent {
    fn command(&mut self, effect: &Effect) {
        match effect {
            Effect::LoadTrack(id) | Effect::LoadPaused(id, _) => {
                *self = Self {
                    id: Some(*id),
                    paused: matches!(effect, Effect::LoadPaused(..)),
                    resume_ms: if let Effect::LoadPaused(_, ms) = effect {
                        *ms
                    } else {
                        0
                    },
                    ..Self::default()
                }
            }
            Effect::Stop => *self = Self::default(),
            Effect::TogglePlayback if self.id.is_some() => self.paused = !self.paused,
            Effect::SeekDeltaSec(delta) => {
                let limit = if self.duration_ms == 0 {
                    u64::MAX
                } else {
                    (self.duration_ms.saturating_mul(self.rate as u64) / 1000).saturating_sub(1)
                };
                self.frame = self
                    .frame
                    .saturating_add_signed(delta.saturating_mul(self.rate as i64))
                    .min(limit);
            }
            _ => {}
        }
    }

    fn position_ms(&self) -> Option<i64> {
        (self.id.is_some() && self.rate > 0).then(|| {
            (self.frame as u128 * 1000 / u128::from(self.rate)).min(i64::MAX as u128) as i64
        })
    }

    fn lost(&mut self, now: Instant) {
        self.retry = Some(now + Duration::from_secs([1, 2, 4, 10][self.failures.min(3)]));
        self.failures = self.failures.saturating_add(1);
    }

    fn ready(&mut self) {
        self.retry = None;
        self.failures = 0;
    }

    fn status(&self) -> TransportStatus {
        if self.id.is_none() {
            TransportStatus::Idle
        } else if self.retry.is_some() {
            TransportStatus::DeviceLost
        } else if self.paused {
            TransportStatus::Paused
        } else {
            TransportStatus::Playing
        }
    }
}

struct Snapshot {
    generation: u64,
    status: TransportStatus,
    seconds: u32,
    restart: bool,
    duration: u32,
    device: String,
    endpoint: String,
    signal: String,
    artist: String,
    album: String,
    notice: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Plan {
    generation: u64,
    revision: i64,
    from: i64,
    entry: i64,
    track: i64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Offered,
    Appended,
    Presented,
}

#[derive(Default)]
struct Link {
    probe: Mutex<Option<String>>,
    report: Mutex<Option<(String, String)>>,
    join: Mutex<Option<(Plan, Phase)>>,
    recent: Updates,
    generation: Arc<AtomicU64>,
    stop: AtomicU64,
    volume: AtomicU8,
    replay: Mutex<(ReplayGain, f64)>,
    snapshot: Mutex<Option<Snapshot>>,
    // Progress is replaceable. Completion survives seeks, pauses and device changes.
    ended: Mutex<Option<(u64, bool)>>,
    replacement: AtomicU64,
}

pub struct Client {
    session: Option<Arc<Session>>,
    send: mpsc::SyncSender<(u64, Effect)>,
    link: Arc<Link>,
    devices: mpsc::Receiver<Vec<MockDevice>>,
}

impl Drop for Client {
    fn drop(&mut self) {
        self.link.generation.fetch_add(1, Release);
    }
}

impl Client {
    pub fn start<'s>(
        scope: &'s thread::Scope<'s, '_>,
        path: &Path,
        state: &mut AppState,
        writer: &'s crate::db::writer::CatalogWriter,
    ) -> Self {
        state.recent.clear();
        state.queue.clear();
        state.devices.clear();
        state.current_title = "No track".into();
        state.current_artist.clear();
        state.current_album.clear();
        state.active_device.clear();
        state.transport = TransportStatus::Idle;
        state.position_sec = 0;
        state.duration_sec = 0;
        let session = Arc::new(Session::start(scope, writer, path, state));
        let (send, receive) = mpsc::sync_channel(16);
        let link = Arc::new(Link::default());
        link.volume.store(state.volume, Release);
        *link.replay.lock().unwrap() = (state.replay_gain, state.preamp_db);
        let worker = link.clone();
        let path = path.to_owned();
        let recorder = Recorder::start(scope, writer, link.recent.clone());
        let saves = session.clone();
        scope.spawn(move || run(&path, receive, &worker, recorder, &saves));
        let (publish, devices) = mpsc::sync_channel(1);
        let probes = link.clone();
        scope.spawn(move || {
            loop {
                let request = probes.probe.lock().unwrap().take();
                if let Some(id) = request {
                    let report = crate::audio::exclusive::probe(id.clone(), None)
                        .unwrap_or_else(|e| e.to_string());
                    *probes.report.lock().unwrap() = Some((id, report));
                }
                let list = devices::outputs();
                if let Err(mpsc::TrySendError::Disconnected(_)) = publish.try_send(list) {
                    break;
                }
                thread::sleep(Duration::from_secs(1));
            }
        });
        Self {
            session: Some(session),
            send,
            link,
            devices,
        }
    }

    // Return whether buffered audio must be invalidated even if the command queue is full.
    fn sync_join(&self, state: &mut AppState, effects: &mut Vec<Effect>) -> bool {
        let mut slot = self.link.join.lock().unwrap();
        let Some((plan, phase)) = *slot else {
            return false;
        };
        if effects.iter().any(replaces_track) {
            *slot = None;
        } else if state.queue_state.pending.is_some()
            || state.queue_state.revision != plan.revision
            || state.playing_id != Some(plan.from)
        {
            *slot = None;
            // A zero-distance seek invalidates buffered successor frames and re-primes the stream.
            if phase == Phase::Appended && !effects.iter().any(is_control) {
                effects.push(Effect::SeekDeltaSec(0));
            } else if phase == Phase::Presented {
                effects.push(Effect::Stop);
                state.queue_step(false, Some(false));
            }
        } else if phase == Phase::Presented {
            *slot = None;
            state.playing_id = Some(plan.entry);
            if let Some(row) = state.queue.iter().find(|q| q.id == plan.entry) {
                state.current_title.clone_from(&row.title);
            }
            state.position_sec = 0;
            state.restart_previous = false;
            state.request_queue(Edit::Joined(plan.entry));
        } else if effects.iter().any(is_control) {
            // Revoke under the same lock the worker uses to commit the boundary.
            *slot = None;
        }
        phase == Phase::Appended && slot.is_none()
    }

    fn offer(&self, state: &AppState, generation: u64) {
        let Some(from) = state.playing_id else { return };
        if state.queue_state.pending.is_some() {
            return;
        }
        let mut slot = self.link.join.lock().unwrap();
        if slot.is_none()
            && let Some((entry, track)) = state.successor()
        {
            *slot = Some((
                Plan {
                    generation,
                    revision: state.queue_state.revision,
                    from,
                    entry,
                    track,
                },
                Phase::Offered,
            ));
        }
    }

    pub fn poll(&self, state: &mut AppState, effects: &mut Vec<Effect>) {
        if let Some((id, result)) = self.link.report.lock().unwrap().take()
            && state
                .exclusive_probe
                .as_ref()
                .is_some_and(|(pending, _)| *pending == id)
        {
            state.exclusive_probe = Some((id, result));
            state.dirty = true;
        }
        // A very short successor can already have ended before the UI wakes.
        let completion = self.link.ended.lock().unwrap().take();
        let mut flush_required = self.sync_join(state, effects);
        if let Some(update) = self.link.recent.try_lock().ok().and_then(|mut s| s.take()) {
            match update {
                Ok(rows) => {
                    let selected = state
                        .recent
                        .get(state.current_frame().selected)
                        .map(|r| r.id);
                    state.recent = rows;
                    if state.current_route() == Route::Recent {
                        if let Some(index) =
                            state.recent.iter().position(|r| Some(r.id) == selected)
                        {
                            state.current_frame_mut().selected = index;
                        }
                        state.sync_empty_view_state();
                        state.clamp_scroll();
                    }
                }
                Err(e) => state.status_notice = Some(format!("History write failed: {e}")),
            }
            state.dirty = true;
        }
        if let Ok(list) = self.devices.try_recv()
            && list != state.devices
        {
            let selected = state
                .devices
                .get(state.current_frame().selected)
                .map(|d| &d.id);
            let index = list
                .iter()
                .position(|d| Some(&d.id) == selected)
                .unwrap_or(0);
            state.devices = list;
            if state.current_route() == Route::Devices {
                state.current_frame_mut().selected = index;
                state.sync_empty_view_state();
            }
            state.dirty = true;
        }
        let snapshot = self
            .link
            .snapshot
            .try_lock()
            .ok()
            .and_then(|mut s| s.take());
        if let Some(s) = snapshot
            && s.generation == self.link.generation.load(Acquire)
            && !effects.iter().any(is_control)
        {
            state.transport = s.status;
            state.position_sec = s.seconds;
            state.restart_previous = s.restart;
            state.duration_sec = s.duration;
            state.current_artist = s.artist;
            state.current_album = s.album;
            state.device_id = s.device;
            state.active_device = s.endpoint;
            state.signal = s.signal;
            state.dirty = true;
            if let Some(message) = s.notice {
                state.status_notice = Some(message);
            }
        }
        if let Some((generation, failed)) = completion
            && generation >= self.link.replacement.load(Acquire)
            && !effects.iter().any(replaces_track)
        {
            reduce(state, Event::TrackEnded { failed }, effects);
        }
        if let Some(session) = &self.session {
            session.poll(
                state,
                effects
                    .iter()
                    .any(|e| matches!(e, Effect::SaveConfig | Effect::SetVolume(_))),
            );
            if !effects.iter().any(is_control) {
                session.target(state, self.link.generation.load(Acquire));
            }
        }
        for effect in effects.iter() {
            if let Effect::ProbeExclusive(id) = effect {
                *self.link.probe.lock().unwrap() = Some(id.clone());
            } else if matches!(effect, Effect::SaveConfig) {
                *self.link.replay.lock().unwrap() = (state.replay_gain, state.preamp_db);
            } else if let Effect::SetVolume(v) = effect {
                self.link.volume.store(*v, Release);
            } else if is_control(effect) {
                let generation = self.link.generation.load(Acquire) + 1;
                if replaces_track(effect) {
                    self.link.replacement.store(generation, Release);
                }
                if matches!(effect, Effect::Stop) {
                    self.link.stop.store(generation, Release);
                } else if let Err(error) = self.send.try_send((generation, effect.clone())) {
                    if replaces_track(effect) || flush_required {
                        self.link.replacement.store(generation, Release);
                        self.link.stop.store(generation, Release);
                        self.link.generation.store(generation, Release);
                        state.clear_playback();
                        if let Some(session) = &self.session {
                            session.target(state, generation);
                        }
                    }
                    state.status_notice = Some(
                        match error {
                            mpsc::TrySendError::Full(_) => "Audio busy. Retry.",
                            mpsc::TrySendError::Disconnected(_) => "Audio worker stopped",
                        }
                        .into(),
                    );
                    state.dirty = true;
                    continue;
                }
                if let Some(session) = &self.session {
                    session.target(state, generation);
                }
                flush_required = false;
                *self.link.join.lock().unwrap() = None;
                if !matches!(effect, Effect::Stop) {
                    self.offer(state, generation);
                }
                self.link.generation.store(generation, Release);
            }
        }
        if !effects.iter().any(is_control) {
            self.offer(state, self.link.generation.load(Acquire));
        }
    }
}

fn replaces_track(effect: &Effect) -> bool {
    matches!(
        effect,
        Effect::LoadTrack(_) | Effect::LoadPaused(..) | Effect::Advance(_) | Effect::Stop
    )
}

fn is_control(effect: &Effect) -> bool {
    replaces_track(effect)
        || matches!(
            effect,
            Effect::TogglePlayback | Effect::SeekDeltaSec(_) | Effect::SelectDevice { .. }
        )
}

fn run(
    path: &Path,
    receive: mpsc::Receiver<(u64, Effect)>,
    link: &Link,
    mut history: Recorder,
    saves: &Session,
) {
    let mut checkpoint_ms = 0;
    let mut save_cursor = false;
    let mut notice = None;
    let mut device = saves.device.clone();
    let mut endpoint = device.clone();
    let mut signal = String::new();
    let mut intent = Intent::default();
    let mut generation = 0;
    let mut player: Option<Playback> = None;
    let mut track: Option<Track> = None;
    let mut pending_device = None;
    let mut previous = None;
    let mut publish = Instant::now();
    let mut check = Instant::now();
    let mut ended = None;
    let mut dirty = true;
    let mut pending_seek = 0i64;
    let mut queued = None;
    let mut attempted = None;
    let mut staged: Option<(Plan, Track)> = None;
    loop {
        if generation != link.generation.load(Acquire) {
            staged = None;
            attempted = None;
            if let Some(mut old) = player.take() {
                let (cursor, delta) = old.progress();
                intent.frame = cursor;
                if let Some(id) = intent.id {
                    history.observe(id, delta, old.rate());
                }
                history.save("open");
            }
            let stop = link.stop.load(Acquire);
            let (seq, command) = if stop > generation {
                pending_device = None;
                queued = receive.try_iter().find(|(id, _)| *id > stop);
                (stop, Effect::Stop)
            } else if let Some(msg) = queued.take() {
                msg
            } else {
                match receive.recv_timeout(Duration::from_millis(15)) {
                    Ok((seq, _)) if seq <= generation => continue,
                    Ok(msg) => msg,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                }
            };
            generation = seq;
            save_cursor = matches!(
                command,
                Effect::SeekDeltaSec(_) | Effect::TogglePlayback | Effect::SelectDevice { .. }
            );
            let command = match command {
                Effect::Advance(id) => {
                    history.save("next");
                    id.map_or(Effect::Stop, Effect::LoadTrack)
                }
                Effect::Stop | Effect::LoadTrack(_) | Effect::LoadPaused(..) => {
                    history.save(if command == Effect::Stop {
                        "stopped"
                    } else {
                        "replaced"
                    });
                    command
                }
                _ => command,
            };
            match &command {
                Effect::LoadTrack(_) | Effect::LoadPaused(..) | Effect::Stop => {
                    checkpoint_ms = 0;
                    pending_seek = 0;
                    signal.clear();
                    track = None;
                    previous = None;
                    ended = None;
                    notice = matches!(command, Effect::Stop).then(|| "Stopped".into());
                }
                Effect::SelectDevice { name } => pending_device = Some(name.clone()),
                Effect::TogglePlayback if !intent.paused => notice = Some("Paused".into()),
                Effect::SeekDeltaSec(delta) => {
                    previous.get_or_insert(intent.frame);
                    if track.is_none() {
                        pending_seek = pending_seek.saturating_add(*delta).max(0);
                    }
                }
                _ => {}
            }
            intent.command(&command);
            if saves.blocked && intent.id.is_some() {
                if !intent.paused {
                    notice =
                        Some("Playback disabled. Check output preferences and restart.".into());
                }
                intent.paused = true;
                previous = None;
            }
            dirty = true;
            continue;
        }
        let cancelled = || generation != link.generation.load(Acquire);
        let open = |id: &str, origin| {
            if saves.blocked {
                return Err(io::Error::other(
                    "Configured output prohibits shared playback",
                ));
            }
            Endpoint::open(
                devices::select(id)?,
                0,
                origin,
                Some((&link.generation, generation)),
            )
        };
        if let Some(id) = pending_device.take() {
            match open(&id, 0).and_then(|ep| {
                saves.pin(id.clone(), ep.name.clone())?;
                Ok(ep.description)
            }) {
                Ok(label) => {
                    device = id;
                    endpoint = label;
                    intent.ready();
                    notice = Some("Output selected".into());
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                    pending_device = Some(id);
                    continue;
                }
                Err(e) => notice = Some(format!("Output unchanged: {e}")),
            }
        }
        if let Some(id) = intent.id
            && track.is_none()
            && (!intent.paused || dirty)
        {
            match Catalog::open_reader(path)
                .map_err(|e| e.to_string())
                .and_then(|db| resolve(&db, id).map_err(|e| e.to_string()))
            {
                Ok(t) => {
                    intent.rate = t.rate;
                    intent.duration_ms = t.duration_ms;
                    intent.frame = intent
                        .resume_ms
                        .saturating_mul(u64::from(t.rate))
                        .div_ceil(1000);
                    intent.resume_ms = 0;
                    if pending_seek != 0 {
                        intent.command(&Effect::SeekDeltaSec(pending_seek));
                        pending_seek = 0;
                    }
                    track = Some(t);
                }
                Err(e) if intent.paused => {
                    notice = Some(format!("Paused track unavailable: {e}. Press n to skip."));
                }
                Err(e) => {
                    notice = Some(format!("Skipping track: {e}"));
                    ended = Some(true);
                    intent = Intent::default();
                }
            }
        }
        let now = Instant::now();
        if let Some(t) = &track
            && !saves.blocked
            && player.is_none()
            && intent.retry.is_none_or(|deadline| now >= deadline)
            && (!intent.paused || intent.retry.is_some() || now >= check || previous.is_some())
        {
            check = now + Duration::from_secs(1);
            dirty = true;
            if intent.paused && previous.is_none() && intent.retry.is_none() {
                if let Err(e) = devices::select(&device) {
                    intent.lost(now);
                    notice = Some(e.to_string());
                }
            } else {
                match open(&device, intent.frame) {
                    Ok(ep) => {
                        endpoint.clone_from(&ep.description);
                        intent.ready();
                        if !intent.paused || previous.is_some() {
                            match Playback::open(
                                &t.path,
                                intent.frame,
                                ep,
                                link.volume.load(Acquire),
                                t.tags,
                                &cancelled,
                            ) {
                                Ok(session) => {
                                    intent.rate = session.rate();
                                    signal = session.signal();
                                    previous = None;
                                    if !intent.paused {
                                        player = Some(session);
                                    }
                                    notice.get_or_insert_with(|| {
                                        if intent.paused { "Paused" } else { "Playing" }.into()
                                    });
                                }
                                Err(_) if cancelled() => continue,
                                Err(e) => {
                                    if let Some(old) = previous.take() {
                                        intent.frame = old;
                                        intent.paused = true;
                                        notice = Some(format!("Seek failed: {e}"));
                                    } else {
                                        notice = Some(format!("Skipping track: {e}"));
                                        intent = Intent::default();
                                        track = None;
                                        ended = Some(true);
                                    }
                                }
                            }
                        } else {
                            notice = Some("Device restored. Paused".into());
                        }
                    }
                    Err(_) if cancelled() => continue,
                    Err(e) => {
                        intent.lost(Instant::now());
                        notice = Some(format!("{e}. Retrying…"));
                    }
                }
            }
        }
        if let Some(active) = &mut player {
            if active.near_end() {
                let offered = match *link.join.lock().unwrap() {
                    Some((p, Phase::Offered)) if p.generation == generation => Some(p),
                    _ => None,
                };
                if attempted != offered {
                    attempted = offered;
                    active.discard_stage();
                    staged = offered.and_then(|p| {
                        let db = Catalog::open_reader(path).ok()?;
                        let next = resolve(&db, p.track).ok()?;
                        active.stage(&next.path, next.tags).then_some((p, next))
                    });
                }
            }
            let replay = *link.replay.lock().unwrap();
            let result = active.pump(link.volume.load(Acquire), replay, &cancelled, || {
                let mut slot = link.join.lock().unwrap();
                if let Some((plan, _)) = &staged
                    && *slot == Some((*plan, Phase::Offered))
                {
                    *slot = Some((*plan, Phase::Appended));
                    true
                } else {
                    false
                }
            });
            let (cursor, delta) = active.progress();
            intent.frame = cursor;
            if let Some(id) = intent.id {
                history.observe(id, delta, active.rate());
            }
            if active.at_boundary()
                && let Some((plan, next)) = staged.take()
            {
                let mut slot = link.join.lock().unwrap();
                if *slot != Some((plan, Phase::Appended)) {
                    continue;
                }
                *slot = Some((plan, Phase::Presented));
                drop(slot);
                active.cross_boundary();
                history.save("ended");
                let (frame, heard) = active.progress();
                intent.id = Some(plan.track);
                intent.frame = frame;
                intent.duration_ms = next.duration_ms;
                track = Some(next);
                checkpoint_ms = 0;
                history.observe(plan.track, heard, active.rate());
                signal = format!(
                    "{} · {}",
                    active.signal(),
                    if active.uninterrupted() {
                        "gapless"
                    } else {
                        "joined after underrun"
                    }
                );
                dirty = true;
            }
            match result {
                Ok(false) => {}
                Err(ref e) if e.kind() == io::ErrorKind::Interrupted && cancelled() => continue,
                Ok(true) => {
                    player = None;
                    track = None;
                    intent = Intent::default();
                    ended = Some(false);
                    dirty = true;
                }
                Err(e) => {
                    if active.lost() || e.kind() == io::ErrorKind::TimedOut {
                        attempted = None;
                        staged = None;
                        let mut slot = link.join.lock().unwrap();
                        if let Some((plan, Phase::Appended)) = *slot {
                            *slot = Some((plan, Phase::Offered));
                        }
                        drop(slot);
                        save_cursor = true;
                        history.save("open");
                        intent.lost(Instant::now());
                        notice = Some(format!("Output lost: {e}. Retrying…"));
                    } else {
                        intent = Intent::default();
                        track = None;
                        ended = Some(true);
                        notice = Some(format!("Decode failed: {e}"));
                    }
                    player = None;
                    dirty = true;
                }
            }
        }
        if previous.is_none()
            && let Some(ms) = intent.position_ms()
            && (save_cursor || (player.is_some() && ms.saturating_sub(checkpoint_ms) >= 5000))
            && !matches!(*link.join.lock().unwrap(), Some((_, Phase::Presented)))
        {
            saves.cursor(generation, ms, false);
            save_cursor = false;
            checkpoint_ms = ms;
        }
        if let Some(failed) = ended.take() {
            history.save(if failed { "error" } else { "ended" });
            *link.ended.lock().unwrap() = Some((generation, failed));
        }
        if dirty || (player.is_some() && Instant::now() >= publish) {
            let rate = u64::from(intent.rate.max(1));
            let snapshot = Snapshot {
                generation,
                status: intent.status(),
                seconds: (intent.position_ms().unwrap_or(intent.resume_ms as i64) / 1000)
                    .min(u32::MAX as i64) as u32,
                restart: intent.frame > 3 * rate,
                duration: intent.duration_ms.div_ceil(1000).min(u32::MAX as u64) as u32,
                device: device.clone(),
                endpoint: endpoint.clone(),
                signal: signal.clone(),
                artist: track.as_ref().map(|t| t.artist.clone()).unwrap_or_default(),
                album: track.as_ref().map(|t| t.album.clone()).unwrap_or_default(),
                notice: notice.take(),
            };
            *link.snapshot.lock().unwrap() = Some(snapshot);
            dirty = false;
            publish = Instant::now() + Duration::from_millis(100);
        }
        if player.is_none() {
            thread::sleep(Duration::from_millis(15));
        }
    }
    if previous.is_none()
        && let Some(ms) = intent.position_ms()
    {
        saves.cursor(generation, ms, true);
    }
    history.save("exit");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_wait_for_presentation_and_flush_only_after_append() {
        let (send, _receive) = mpsc::sync_channel(4);
        let (_, devices) = mpsc::sync_channel(1);
        let client = Client {
            session: None,
            send,
            devices,
            link: Arc::default(),
        };
        let mut app = AppState::new_mock(String::new(), false);
        let first = app.queue[0].id;
        let second = app.queue[1].id;
        app.playing_id = Some(first);
        client.offer(&app, 0);
        let (plan, _) = client.link.join.lock().unwrap().unwrap();
        app.queue_state.revision += 1;
        let mut effects = vec![];
        client.sync_join(&mut app, &mut effects);
        assert!(effects.is_empty());
        *client.link.join.lock().unwrap() = Some((plan, Phase::Appended));
        client.sync_join(&mut app, &mut effects);
        assert_eq!(effects, [Effect::SeekDeltaSec(0)]);
        assert_eq!(app.playing_id, Some(first));
        client.offer(&app, 1);
        let (plan, _) = client.link.join.lock().unwrap().unwrap();
        *client.link.join.lock().unwrap() = Some((plan, Phase::Presented));
        client.sync_join(&mut app, &mut vec![]);
        assert_eq!(app.playing_id, Some(second));
        assert_eq!(app.queue_state.pending, Some(Edit::Joined(second)));
    }

    #[test]
    fn completion_survives_controls_but_never_replaces_a_new_track() {
        let (send, _receive) = mpsc::sync_channel(4);
        let (_, devices) = mpsc::sync_channel(1);
        let client = Client {
            session: None,
            send,
            devices,
            link: Arc::default(),
        };
        let mut app = AppState::new_mock(String::new(), false);
        app.live_browse = true;
        app.playing_id = Some(app.queue[0].id);
        *client.link.ended.lock().unwrap() = Some((0, false));
        client.poll(&mut app, &mut vec![Effect::TogglePlayback]);
        assert!(app.queue_state.pending.take().is_some());
        client.poll(&mut app, &mut vec![Effect::LoadTrack(9)]);
        *client.link.ended.lock().unwrap() = Some((1, true));
        client.poll(&mut app, &mut vec![]);
        assert!(app.queue_state.pending.is_none());
        *client.link.ended.lock().unwrap() = Some((2, true));
        client.poll(&mut app, &mut vec![Effect::SeekDeltaSec(5)]);
        assert!(app.queue_state.pending.take().is_some());
        client.poll(&mut app, &mut vec![]);
        assert!(app.queue_state.pending.is_none());
    }

    #[test]
    fn saturated_seek_cannot_leave_revoked_join_playing() {
        let (send, _receive) = mpsc::sync_channel(1);
        let (_, devices) = mpsc::sync_channel(1);
        let client = Client {
            session: None,
            send,
            devices,
            link: Arc::default(),
        };
        let mut app = AppState::new_mock(String::new(), false);
        app.playing_id = Some(app.queue[0].id);
        client.poll(&mut app, &mut vec![Effect::LoadTrack(1)]);
        client.link.join.lock().unwrap().as_mut().unwrap().1 = Phase::Appended;
        client.poll(&mut app, &mut vec![Effect::SeekDeltaSec(5)]);
        assert_eq!(client.link.stop.load(Acquire), 2);
        assert_eq!(client.link.replacement.load(Acquire), 2);
        assert!(app.playing_id.is_none());
    }

    #[test]
    fn saturated_commands_cannot_block_stop() {
        let (send, receive) = mpsc::sync_channel(1);
        let (_, devices) = mpsc::sync_channel(1);
        let client = Client {
            session: None,
            send,
            devices,
            link: Arc::default(),
        };
        let mut app = AppState::new_mock(String::new(), false);
        client.poll(
            &mut app,
            &mut vec![Effect::LoadTrack(9), Effect::SeekDeltaSec(5), Effect::Stop],
        );
        assert_eq!(receive.try_recv().unwrap(), (1, Effect::LoadTrack(9)));
        assert_eq!(client.link.stop.load(Acquire), 2);
        assert_eq!(client.link.generation.load(Acquire), 2);
        assert!(app.status_notice.unwrap().contains("busy"));
    }

    #[test]
    fn fake_clock_loss_seek_pause_resume_and_stop() {
        let now = Instant::now();
        let mut s = Intent::default();
        s.command(&Effect::LoadTrack(32));
        s.rate = 44100;
        s.duration_ms = 8000;
        s.command(&Effect::TogglePlayback);
        for delay in [1, 2, 4, 10, 10] {
            s.lost(now);
            assert_eq!(s.status(), TransportStatus::DeviceLost);
            assert_eq!(s.retry, Some(now + Duration::from_secs(delay)));
        }
        s.command(&Effect::SeekDeltaSec(5));
        s.command(&Effect::SeekDeltaSec(5));
        assert_eq!(s.frame, 8 * 44100 - 1);
        s.ready();
        assert_eq!(s.status(), TransportStatus::Paused);
        s.lost(now);
        s.command(&Effect::TogglePlayback);
        s.ready();
        assert_eq!(s.status(), TransportStatus::Playing);
        s.command(&Effect::SeekDeltaSec(-10));
        assert_eq!(s.frame, 0);
        s.lost(now);
        s.command(&Effect::Stop);
        assert_eq!(s.status(), TransportStatus::Idle);
        assert_eq!(s.retry, None);
    }
}
