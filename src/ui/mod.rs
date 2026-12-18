pub mod input;
pub mod layout;
pub mod screens;

use std::io::{self, Stdout, Write};
use std::sync::Once;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crossterm::cursor::{Hide, Show};
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use crossterm::tty::IsTty;
use ratatui::Terminal;
use ratatui::backend::{Backend, CrosstermBackend};
use windows::Win32::System::Console::{
    CONSOLE_MODE, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetConsoleMode,
};

use crate::app::events::{AppState, Effect, Event as AppEvent, reduce};

use input::{
    ACTIVE_POLL_TIMEOUT, CrosstermEventSource, EventSource, IDLE_POLL_TIMEOUT, translate_event,
};
use screens::render_app;

static TERMINAL_ACTIVE: AtomicBool = AtomicBool::new(false);
static MOUSE_CAPTURE_ACTIVE: AtomicBool = AtomicBool::new(false);
static SAVED_IN_MODE_SET: AtomicBool = AtomicBool::new(false);
static SAVED_IN_MODE: AtomicU32 = AtomicU32::new(0);
static SAVED_OUT_MODE_SET: AtomicBool = AtomicBool::new(false);
static SAVED_OUT_MODE: AtomicU32 = AtomicU32::new(0);
static PANIC_HOOK_INSTALLED: Once = Once::new();

/// Returns true only when both stdin and stdout are attached to an interactive terminal.
pub fn is_interactive_terminal() -> bool {
    io::stdin().is_tty() && io::stdout().is_tty()
}

/// Snapshot the current Windows console input and output mode bitmasks before any mutation.
fn capture_console_modes() {
    // SAFETY: `GetStdHandle` and `GetConsoleMode` are thread-safe Win32 queries on the process's
    // standard handles. If either handle is not an attached console, the corresponding flag stays false.
    unsafe {
        if let Ok(in_h) = GetStdHandle(STD_INPUT_HANDLE) {
            let mut in_mode = CONSOLE_MODE(0);
            if GetConsoleMode(in_h, &mut in_mode).is_ok() {
                SAVED_IN_MODE.store(in_mode.0, Ordering::SeqCst);
                SAVED_IN_MODE_SET.store(true, Ordering::SeqCst);
            }
        }
        if let Ok(out_h) = GetStdHandle(STD_OUTPUT_HANDLE) {
            let mut out_mode = CONSOLE_MODE(0);
            if GetConsoleMode(out_h, &mut out_mode).is_ok() {
                SAVED_OUT_MODE.store(out_mode.0, Ordering::SeqCst);
                SAVED_OUT_MODE_SET.store(true, Ordering::SeqCst);
            }
        }
    }
}

fn restore_saved_input_mode() -> io::Result<()> {
    if !SAVED_IN_MODE_SET.swap(false, Ordering::SeqCst) {
        return Ok(());
    }
    let saved = SAVED_IN_MODE.load(Ordering::SeqCst);
    // SAFETY: Restoring the exact `CONSOLE_MODE` previously queried from `STD_INPUT_HANDLE`.
    unsafe {
        let in_h = GetStdHandle(STD_INPUT_HANDLE).map_err(|e| io::Error::other(e.to_string()))?;
        SetConsoleMode(in_h, CONSOLE_MODE(saved)).map_err(|e| io::Error::other(e.to_string()))
    }
}

fn restore_saved_output_mode() -> io::Result<()> {
    if !SAVED_OUT_MODE_SET.swap(false, Ordering::SeqCst) {
        return Ok(());
    }
    let saved = SAVED_OUT_MODE.load(Ordering::SeqCst);
    // SAFETY: Restoring the exact `CONSOLE_MODE` previously queried from `STD_OUTPUT_HANDLE`.
    unsafe {
        let out_h = GetStdHandle(STD_OUTPUT_HANDLE).map_err(|e| io::Error::other(e.to_string()))?;
        SetConsoleMode(out_h, CONSOLE_MODE(saved)).map_err(|e| io::Error::other(e.to_string()))
    }
}

/// Run each cleanup step independently so a failure in any single step cannot skip
/// subsequent terminal reversals or exact console-mode restoration.
fn run_cleanup_steps(steps: &mut [&mut dyn FnMut() -> io::Result<()>]) {
    for step in steps {
        let _ = step();
    }
}

/// Idempotently restore terminal modes (mouse, bracketed paste, cursor, alternate screen,
/// raw mode, and exact original Windows input/output console modes).
/// Safe to invoke from `Drop`, partial setup failure, and the panic hook.
pub fn restore_terminal_now() {
    if !TERMINAL_ACTIVE.swap(false, Ordering::SeqCst) {
        return;
    }

    let disable_mouse_needed = MOUSE_CAPTURE_ACTIVE.swap(false, Ordering::SeqCst);
    let mut step_mouse = || -> io::Result<()> {
        if disable_mouse_needed {
            let mut stdout = io::stdout();
            execute!(stdout, DisableMouseCapture)
        } else {
            Ok(())
        }
    };
    let mut step_paste = || -> io::Result<()> {
        let mut stdout = io::stdout();
        execute!(stdout, DisableBracketedPaste)
    };
    let mut step_cursor = || -> io::Result<()> {
        let mut stdout = io::stdout();
        execute!(stdout, Show)
    };
    let mut step_alt_screen = || -> io::Result<()> {
        let mut stdout = io::stdout();
        execute!(stdout, LeaveAlternateScreen)
    };
    let mut step_flush = || -> io::Result<()> { io::stdout().flush() };
    let mut step_raw = || -> io::Result<()> { disable_raw_mode() };
    // Apply exact saved Win32 console modes AFTER `disable_raw_mode()` so crossterm's default
    // mode bits (e.g., `ENABLE_ECHO_INPUT`) cannot overwrite the caller's original console modes.
    let mut step_in_mode = || -> io::Result<()> { restore_saved_input_mode() };
    let mut step_out_mode = || -> io::Result<()> { restore_saved_output_mode() };

    run_cleanup_steps(&mut [
        &mut step_mouse,
        &mut step_paste,
        &mut step_cursor,
        &mut step_alt_screen,
        &mut step_flush,
        &mut step_raw,
        &mut step_in_mode,
        &mut step_out_mode,
    ]);
}

fn install_panic_restore_hook() {
    PANIC_HOOK_INSTALLED.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore_terminal_now();
            previous(info);
        }));
    });
}

/// RAII guard owning raw mode, alternate screen, bracketed paste, optional mouse capture,
/// and the Ratatui `Terminal`. Captures original Windows console input/output modes before
/// the first mutation and restores both exact values on normal exit, event-loop error,
/// partial setup failure, or panic unwind.
pub struct TerminalGuard {
    terminal: Terminal<CrosstermBackend<Stdout>>,
}

impl TerminalGuard {
    pub fn enter(mouse_enabled: bool) -> io::Result<Self> {
        install_panic_restore_hook();

        // Capture exact pre-launch Windows console input/output modes before any mutation.
        capture_console_modes();
        TERMINAL_ACTIVE.store(true, Ordering::SeqCst);

        if let Err(err) = enable_raw_mode() {
            restore_terminal_now();
            return Err(err);
        }

        let mut stdout = io::stdout();
        let setup_res = (|| -> io::Result<()> {
            execute!(stdout, EnterAlternateScreen, EnableBracketedPaste, Hide)?;
            if mouse_enabled {
                execute!(stdout, EnableMouseCapture)?;
                MOUSE_CAPTURE_ACTIVE.store(true, Ordering::SeqCst);
            }
            stdout.flush()
        })();

        if let Err(err) = setup_res {
            restore_terminal_now();
            return Err(err);
        }

        let backend = CrosstermBackend::new(io::stdout());
        match Terminal::new(backend) {
            Ok(mut terminal) => {
                if let Err(err) = terminal.clear() {
                    restore_terminal_now();
                    return Err(err);
                }
                Ok(Self { terminal })
            }
            Err(err) => {
                restore_terminal_now();
                Err(err)
            }
        }
    }

    pub fn terminal_mut(&mut self) -> &mut Terminal<CrosstermBackend<Stdout>> {
        &mut self.terminal
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal_now();
    }
}

/// Run the synchronous reducer/render event loop on any Ratatui `Backend` and `EventSource`.
#[cfg(test)]
fn run_app_loop<B: Backend, E: EventSource>(
    terminal: &mut Terminal<B>,
    events: &mut E,
    state: &mut AppState,
    shutdown: &AtomicBool,
    effects: &mut Vec<Effect>,
) -> io::Result<()>
where
    B::Error: std::fmt::Display,
{
    drive(
        terminal,
        events,
        state,
        shutdown,
        effects,
        (None, None, None, None),
    )
}

fn drive<B, E>(
    terminal: &mut Terminal<B>,
    events: &mut E,
    state: &mut AppState,
    shutdown: &AtomicBool,
    collected_effects: &mut Vec<Effect>,
    mut workers: (
        Option<&crate::library::Library>,
        Option<&BrowseClient>,
        Option<&crate::app::playback::Client>,
        Option<&mut crate::app::queue::Client>,
    ),
) -> io::Result<()>
where
    B: Backend,
    B::Error: std::fmt::Display,
    E: EventSource,
{
    let initial_size = terminal
        .size()
        .map_err(|e| io::Error::other(e.to_string()))?;
    reduce(
        state,
        AppEvent::Resize(initial_size.width, initial_size.height),
        collected_effects,
    );

    while !state.should_quit && !shutdown.load(Ordering::Relaxed) {
        if let Some(queue) = &mut workers.3 {
            queue.poll(state, collected_effects);
        }
        if let Some(audio) = workers.2 {
            audio.poll(state, collected_effects);
            if TERMINAL_ACTIVE.load(Ordering::SeqCst)
                && state.mouse_enabled != MOUSE_CAPTURE_ACTIVE.load(Ordering::SeqCst)
            {
                if state.mouse_enabled {
                    execute!(io::stdout(), EnableMouseCapture)?;
                } else {
                    execute!(io::stdout(), DisableMouseCapture)?;
                }
                MOUSE_CAPTURE_ACTIVE.store(state.mouse_enabled, Ordering::SeqCst);
            }
        }
        if let Some(worker) = workers.0 {
            worker.poll(state, collected_effects);
        }
        if let Some(worker) = workers.1 {
            worker.poll(state);
        }
        if state.dirty {
            terminal
                .draw(|frame| render_app(state, frame))
                .map_err(|e| io::Error::other(e.to_string()))?;
            state.dirty = false;
        }

        let timeout = if state.scan_active || state.catalog_pending.is_some() {
            ACTIVE_POLL_TIMEOUT
        } else {
            IDLE_POLL_TIMEOUT
        };

        if events.poll(timeout)? {
            let raw = events.read()?;
            if let Some(app_event) = translate_event(
                raw,
                state.current_route(),
                state.is_text_input_active(),
                state.modal.is_some(),
                state.mouse_enabled,
            ) {
                reduce(state, app_event, collected_effects);
            }
        }
    }

    Ok(())
}

/// Launch the interactive terminal application through `TerminalGuard`.
pub fn run_interactive_shell(
    data_root_display: String,
    mouse_enabled: bool,
    library: &crate::library::Library,
    path: &std::path::Path,
    writer: &crate::db::writer::CatalogWriter,
) -> io::Result<()> {
    let mut events = CrosstermEventSource;
    let mut state = AppState::new_mock(data_root_display, mouse_enabled);
    state.roots.clear();
    state.live_browse = true;
    state.search_mode = crate::app::events::SearchMode::Exact;
    state.scan_active = true;
    let shutdown = AtomicBool::new(false);
    let mut effects = Vec::new();

    std::thread::scope(|scope| {
        use std::sync::mpsc;
        let (send, receive) = mpsc::sync_channel::<BrowseRequest>(1);
        let (publish, replies) = mpsc::sync_channel(1);
        let latest = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let requested = latest.clone();
        let revision = std::sync::Arc::new(std::sync::atomic::AtomicI64::new(0));
        let observed = revision.clone();
        scope.spawn(move || {
            let mut reader = crate::db::Catalog::open_reader(path);
            loop {
                let message = receive.recv_timeout(std::time::Duration::from_millis(100));
                if let Ok(db) = &reader {
                    observe_catalog_revision(db, &observed);
                }
                let (id, view, seek) = match message {
                    Ok(request) => request,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                };
                if requested.load(Ordering::Acquire) != id {
                    continue;
                }
                let result = match &mut reader {
                    Ok(db) => {
                        let generation = requested.clone();
                        let result = db
                            .progress_handler(
                                1000,
                                Some(move || generation.load(Ordering::Acquire) != id),
                            )
                            .and_then(|()| crate::db::browse::pages(db, &view, &seek));
                        let cleared = db.progress_handler(0, None::<fn() -> bool>);
                        observe_catalog_revision(db, &observed);
                        result
                            .and_then(|pages| cleared.map(|()| pages))
                            .map_err(|error| error.to_string())
                    }
                    Err(error) => Err(error.to_string()),
                };
                if requested.load(Ordering::Acquire) != id {
                    continue;
                }
                if publish.send((id, result)).is_err() {
                    break;
                }
            }
        });
        let worker = BrowseClient {
            send,
            replies,
            latest,
            revision,
            last_revision: std::cell::Cell::new(0),
        };
        let audio = crate::app::playback::Client::start(scope, path, &mut state, writer);
        let mut queue = crate::app::queue::Client::start(scope, writer, &mut state);
        let mut guard = TerminalGuard::enter(state.mouse_enabled)?;
        drive(
            guard.terminal_mut(),
            &mut events,
            &mut state,
            &shutdown,
            &mut effects,
            (Some(library), Some(&worker), Some(&audio), Some(&mut queue)),
        )
    })
}

type BrowseRequest = (u64, crate::db::browse::View, crate::db::browse::Seek);
type BrowseReply = (u64, Result<crate::db::browse::Pages, String>);

struct BrowseClient {
    send: std::sync::mpsc::SyncSender<BrowseRequest>,
    replies: std::sync::mpsc::Receiver<BrowseReply>,
    latest: std::sync::Arc<std::sync::atomic::AtomicU64>,
    revision: std::sync::Arc<std::sync::atomic::AtomicI64>,
    last_revision: std::cell::Cell<i64>,
}

fn observe_catalog_revision(db: &rusqlite::Connection, observed: &std::sync::atomic::AtomicI64) {
    if let Ok(version) = db.pragma_query_value(None, "data_version", |row| row.get(0)) {
        observed.store(version, Ordering::Release);
    }
}

impl Drop for BrowseClient {
    fn drop(&mut self) {
        self.latest.store(0, Ordering::Release);
    }
}

impl BrowseClient {
    fn poll(&self, state: &mut AppState) {
        use std::sync::mpsc::TrySendError;
        let revision = self.revision.load(Ordering::Acquire);
        let previous = self.last_revision.replace(revision);
        if previous != 0 && previous != revision {
            state.refresh_catalog();
        }
        self.latest
            .store(state.catalog_pending.unwrap_or(0), Ordering::Release);
        if let Ok((id, result)) = self.replies.try_recv() {
            state.finish_catalog(id, result);
        }
        if state
            .catalog_not_before
            .is_none_or(|at| std::time::Instant::now() >= at)
            && let Some(request) = state.catalog_request.take()
        {
            match self.send.try_send(request) {
                Ok(()) => {}
                Err(TrySendError::Full(request)) => state.catalog_request = Some(request),
                Err(TrySendError::Disconnected((id, _, _))) => {
                    state.finish_catalog(id, Err("Catalog reader stopped".into()));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::time::Duration;

    use crossterm::event::{
        Event as CrosstermEvent, KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers,
    };
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;

    use crate::app::events::{FocusPane, Route, ViewState};

    #[test]
    fn fuzzy_screen_offers_explicit_deep_search_and_cancels_it_on_edit() {
        use crate::app::events::{Action, SearchMode};
        use crate::db::browse::{View, pages};
        let mut db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("../../migrations/0001.sql"))
            .unwrap();
        db.execute_batch(
            "INSERT INTO tracks(id,title,title_key) VALUES(1,'Orbit','orbit');
                          INSERT INTO search_docs VALUES(1,'orbit');",
        )
        .unwrap();
        let mut app = AppState::new_mock(String::new(), false);
        app.live_browse = true;
        app.search_mode = SearchMode::Exact;
        let mut effects = Vec::new();
        for action in [
            Action::OpenSearch,
            Action::CycleSearchMode,
            Action::CycleSearchMode,
            Action::Paste("oribt".into()),
        ] {
            reduce(&mut app, AppEvent::Input(action), &mut effects);
        }
        let (id, view, seek) = app.catalog_request.take().unwrap();
        app.finish_catalog(id, Ok(pages(&mut db, &view, &seek).unwrap()));
        let mut terminal = Terminal::new(TestBackend::new(100, 26)).unwrap();
        terminal.draw(|frame| render_app(&app, frame)).unwrap();
        let text = buffer_to_text(terminal.backend().buffer());
        assert!(text.contains("candidate-limited") && text.contains("F3: search all tracks"));
        let f3 =
            || translate_event(press(KeyCode::F(3)), Route::Search, true, false, false).unwrap();
        reduce(&mut app, f3(), &mut effects);
        let (deep, view, seek) = app.catalog_request.take().unwrap();
        assert!(matches!(view,View::Search(ref q) if q.fuzzy_scope() == Some(true)));
        let result = pages(&mut db, &view, &seek).unwrap();
        app.finish_catalog(deep, Ok(result.clone()));
        terminal.draw(|frame| render_app(&app, frame)).unwrap();
        let text = buffer_to_text(terminal.backend().buffer());
        assert!(text.contains("all tracks") && text.contains("Orbit"));
        reduce(&mut app, AppEvent::Input(Action::Backspace), &mut effects);
        app.finish_catalog(deep, Ok(result));
        assert!(app.catalog_pages.is_none());
        assert!(
            matches!(app.catalog_view(),Some(View::Search(q)) if q.fuzzy_scope() == Some(false))
        );
    }

    #[test]
    fn live_search_replaces_old_requests_on_edit_clear_and_revision() {
        use crate::app::events::{Action, SearchMode};
        use crate::db::browse::pages;
        let mut db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("../../migrations/0001.sql"))
            .unwrap();
        db.execute_batch(
            "INSERT INTO tracks(id,title,title_key) VALUES(1,'อยู่กลางใจ','อยู่กลางใจ');
            INSERT INTO search_docs VALUES(1,'อยู่กลางใจ');",
        )
        .unwrap();
        let mut terminal = Terminal::new(TestBackend::new(100, 26)).unwrap();
        let mut app = AppState::new_mock(String::new(), false);
        app.live_browse = true;
        app.search_mode = SearchMode::Exact;
        let mut effects = Vec::new();
        let input = |state: &mut AppState, effects: &mut Vec<_>, action| {
            reduce(state, AppEvent::Input(action), effects);
        };
        input(&mut app, &mut effects, Action::OpenSearch);
        input(&mut app, &mut effects, Action::Paste("wrong".into()));
        let (old, _, _) = app.catalog_request.take().unwrap();
        for _ in 0..5 {
            input(&mut app, &mut effects, Action::Backspace);
        }
        input(&mut app, &mut effects, Action::Paste("กลาง".into()));
        let (latest, view, seek) = app.catalog_request.take().unwrap();
        assert!(app.catalog_not_before.is_some());
        app.finish_catalog(old, Err("obsolete".into()));
        terminal.draw(|frame| render_app(&app, frame)).unwrap();
        assert!(buffer_to_text(terminal.backend().buffer()).contains("Searching catalog"));
        app.finish_catalog(latest, Ok(pages(&mut db, &view, &seek).unwrap()));
        assert_eq!(
            app.catalog_pages.as_ref().unwrap().current.rows[0].label,
            "อยู่กลางใจ"
        );
        let (send, commands) = std::sync::mpsc::sync_channel(1);
        let (_reply, replies) = std::sync::mpsc::sync_channel(1);
        let worker = BrowseClient {
            send,
            replies,
            latest: Default::default(),
            revision: std::sync::Arc::new(2.into()),
            last_revision: std::cell::Cell::new(1),
        };
        worker.poll(&mut app);
        let (revision, _, seek) = commands.try_recv().unwrap();
        assert!(revision > latest);
        assert_eq!(seek, crate::db::browse::Seek::First);
        for _ in 0..4 {
            input(&mut app, &mut effects, Action::Backspace);
        }
        app.finish_catalog(revision, Err("obsolete".into()));
        let (blank, view, seek) = app.catalog_request.take().unwrap();
        app.finish_catalog(blank, Ok(pages(&mut db, &view, &seek).unwrap()));
        assert_eq!(app.active_list_len(), 0);
        terminal.draw(|frame| render_app(&app, frame)).unwrap();
        assert!(buffer_to_text(terminal.backend().buffer()).contains("Type a query"));
    }

    #[test]
    fn session_theme_keyboard_and_custom_palette() {
        use crate::app::{events::RouteFrame, preferences::Preferences};
        use ratatui::style::Color;
        let prefs: Preferences = toml::from_str(
            "theme='ocean'\n[themes.ocean]\naccent=[23,42,99]\nbackground='terminal'",
        )
        .unwrap();
        let mut state = AppState::new_mock(String::new(), false);
        state.live_browse = true;
        state.route_stack = vec![RouteFrame::top_level(Route::Settings)];
        state.focus = FocusPane::Content;
        prefs.apply(&mut state);
        let mut terminal = Terminal::new(TestBackend::new(100, 26)).unwrap();
        terminal.draw(|f| render_app(&state, f)).unwrap();
        assert!(
            terminal
                .backend()
                .buffer()
                .content
                .iter()
                .any(|c| c.fg == Color::Rgb(23, 42, 99))
        );
        let event =
            translate_event(press(KeyCode::Enter), Route::Settings, false, false, false).unwrap();
        let mut effects = vec![];
        reduce(&mut state, event, &mut effects);
        assert_eq!(state.settings[0].value, "terminal");
        assert_eq!(effects, [Effect::SaveConfig]);
        state.current_frame_mut().selected = 2;
        for expected in ["Track", "Album", "Off"] {
            effects.clear();
            let event =
                translate_event(press(KeyCode::Enter), Route::Settings, false, false, false)
                    .unwrap();
            reduce(&mut state, event, &mut effects);
            assert_eq!(state.settings[2].value, expected);
            assert_eq!(effects, [Effect::SaveConfig]);
            terminal.draw(|f| render_app(&state, f)).unwrap();
        }
    }

    #[test]
    fn exclusive_probe_follows_highlighted_endpoint() {
        use crate::app::events::{Effect, RouteFrame};
        let mut app = AppState::new_mock(String::new(), false);
        app.live_browse = true;
        app.focus = FocusPane::Content;
        app.route_stack = vec![RouteFrame::top_level(Route::Devices)];
        app.devices[1].id = "wasapi:test".into();
        app.current_frame_mut().selected = 1;
        let event = translate_event(
            press(KeyCode::Char('P')),
            Route::Devices,
            false,
            false,
            false,
        )
        .unwrap();
        let mut effects = vec![];
        reduce(&mut app, event, &mut effects);
        assert!(matches!(effects.as_slice(),[Effect::ProbeExclusive(id)] if id=="wasapi:test"));
        app.exclusive_probe = Some(("wasapi:test".into(), "Endpoint busy".into()));
        let mut terminal = Terminal::new(TestBackend::new(100, 26)).unwrap();
        for selected in [1, 0] {
            app.current_frame_mut().selected = selected;
            terminal.draw(|f| render_app(&app, f)).unwrap();
            assert_eq!(
                buffer_to_text(terminal.backend().buffer()).contains("Endpoint busy"),
                selected == 1
            );
        }
    }

    #[test]
    fn live_queue_shows_pending_edit_and_maps_shortcuts() {
        use crate::app::{
            events::RouteFrame,
            queue::{Edit, Repeat},
        };
        let mut app = AppState::new_mock(String::new(), false);
        app.live_browse = true;
        app.route_stack = vec![RouteFrame::top_level(Route::Queue)];
        app.focus = FocusPane::Content;
        let mut terminal = Terminal::new(TestBackend::new(100, 26)).unwrap();
        for (key, edit) in [
            ('e', Edit::Append(1)),
            ('r', Edit::Repeat(Repeat::All)),
            ('s', Edit::Shuffle),
            ('J', Edit::Swap(1, 2)),
        ] {
            let event =
                translate_event(press(KeyCode::Char(key)), Route::Queue, false, false, false)
                    .unwrap();
            reduce(&mut app, event, &mut Vec::new());
            assert_eq!(app.queue_state.pending, Some(edit));
            terminal.draw(|frame| render_app(&app, frame)).unwrap();
            let text = buffer_to_text(terminal.backend().buffer());
            assert!(
                text.contains("Saving") && text.contains("One Summer"),
                "{text}"
            );
            app.queue_state.pending = None;
        }
    }

    #[test]
    fn live_playing_uses_endpoint_telemetry_and_stop_key() {
        use crate::app::events::{RouteFrame, TransportStatus};
        let mut app = AppState::new_mock(String::new(), false);
        app.live_browse = true;
        app.route_stack = vec![RouteFrame::top_level(Route::Playing)];
        app.focus = FocusPane::Content;
        app.active_device = "Studio headphones".into();
        app.playing_id = Some(1);
        app.signal = "44100 Hz → Shared 48000 Hz".into();
        let mut terminal = Terminal::new(TestBackend::new(100, 26)).unwrap();
        terminal.draw(|frame| render_app(&app, frame)).unwrap();
        let text = buffer_to_text(terminal.backend().buffer());
        assert!(text.contains("Studio headphones") && text.contains("44100 Hz"));
        let mut effects = Vec::new();
        for code in [
            KeyCode::Right,
            KeyCode::Left,
            KeyCode::Char(' '),
            KeyCode::Char('x'),
        ] {
            let event = translate_event(press(code), Route::Playing, false, false, false).unwrap();
            reduce(&mut app, event, &mut effects);
        }
        assert_eq!(app.transport, TransportStatus::Idle);
        assert_eq!(app.position_sec, 0);
        assert_eq!(
            effects,
            [
                Effect::SeekDeltaSec(5),
                Effect::SeekDeltaSec(-5),
                Effect::TogglePlayback,
                Effect::Stop
            ]
        );
    }

    #[test]
    fn catalog_revision_reloads_tracks_and_restores_the_selected_row() {
        use crate::app::events::Action;
        use crate::db::browse::{Filter, Seek, View, pages};
        let mut db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("../../migrations/0001.sql"))
            .unwrap();
        db.execute(
            "INSERT INTO tracks(id,title,title_key) VALUES(1,'Orbit','orbit')",
            [],
        )
        .unwrap();
        let mut app = AppState::new_mock(String::new(), false);
        app.live_browse = true;
        app.focus = FocusPane::Nav;
        app.nav_selected = Route::Library.index();
        reduce(&mut app, AppEvent::Input(Action::MoveDown), &mut Vec::new());
        let (id, view, seek) = app.catalog_request.take().unwrap();
        assert_eq!(view, View::Tracks(Filter::All, false));
        app.finish_catalog(id, Ok(pages(&mut db, &view, &seek).unwrap()));

        let (send, commands) = std::sync::mpsc::sync_channel(1);
        let (reply, replies) = std::sync::mpsc::sync_channel(1);
        let worker = BrowseClient {
            send,
            replies,
            latest: Default::default(),
            revision: std::sync::Arc::new(1.into()),
            last_revision: std::cell::Cell::new(1),
        };
        worker.poll(&mut app);
        assert!(commands.try_recv().is_err());

        db.execute(
            "INSERT INTO tracks(id,title,title_key) VALUES(2,'Arrival','arrival')",
            [],
        )
        .unwrap();
        worker.revision.store(2, Ordering::Release);
        worker.poll(&mut app);
        let (refresh, view, seek) = commands.try_recv().unwrap();
        assert!(refresh > id);
        assert_eq!(view, View::Tracks(Filter::All, false));
        assert_eq!(seek, Seek::First);

        reply
            .send((refresh, Ok(pages(&mut db, &view, &seek).unwrap())))
            .unwrap();
        worker.poll(&mut app);
        let selected = app.current_frame().selected;
        assert_eq!(selected, 1);
        let rows = &app.catalog_pages.as_ref().unwrap().current.rows;
        assert_eq!(rows[selected].label, "Orbit");
        app.focus = FocusPane::Content;
        let mut effects = Vec::new();
        reduce(&mut app, AppEvent::Input(Action::Enter), &mut effects);
        assert_eq!(
            app.queue_state.pending,
            Some(crate::app::queue::Edit::Start(1))
        );
        assert!(effects.is_empty());
    }

    #[test]
    fn live_browse_snapshot_restores_parent_and_ignores_old_reply() {
        use crate::app::events::Action;
        use crate::db::browse::{View, pages};
        let mut db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("../../migrations/0001.sql"))
            .unwrap();
        db.execute_batch(
            "INSERT INTO artists VALUES (1,'First Artist','first'),(2,'Selected Artist','selected');
             INSERT INTO albums(id,title,title_key,release_key,album_artist_id)
             VALUES (1,'Live Album','live','unique',2),(2,'First Album','first','first',1);
             INSERT INTO tracks(id,title,title_key,album_id) VALUES(1,'Live Track','live',1),(2,'First Track','first',2);",
        ).unwrap();
        let mut terminal = Terminal::new(TestBackend::new(100, 26)).unwrap();
        let mut app = AppState::new_mock(String::new(), false);
        app.live_browse = true;
        let mut effects = Vec::new();
        let input = |app: &mut AppState, effects: &mut Vec<_>, action| {
            reduce(app, AppEvent::Input(action), effects);
        };
        app.focus = FocusPane::Nav;
        app.nav_selected = Route::Tracks.index();
        input(&mut app, &mut effects, Action::MoveDown);
        let (id, view, seek) = app.catalog_request.take().unwrap();
        assert_eq!(view, View::Artists);
        app.finish_catalog(id, Ok(pages(&mut db, &view, &seek).unwrap()));
        input(&mut app, &mut effects, Action::Enter);
        input(&mut app, &mut effects, Action::MoveDown);
        input(&mut app, &mut effects, Action::Enter);
        let (album_id, album_view, album_seek) = app.catalog_request.take().unwrap();
        assert_eq!(album_view, View::Albums(Some(2)));
        app.finish_catalog(
            album_id,
            Ok(pages(&mut db, &album_view, &album_seek).unwrap()),
        );
        terminal.draw(|frame| render_app(&app, frame)).unwrap();
        let screen = buffer_to_text(terminal.backend().buffer());
        assert!(screen.contains("Live Album"), "{screen}");
        input(&mut app, &mut effects, Action::Back);
        let (back, view, seek) = app.catalog_request.take().unwrap();
        app.finish_catalog(album_id, Err("obsolete".into()));
        assert!(matches!(
            app.current_frame().view_state,
            ViewState::Loading { .. }
        ));
        app.finish_catalog(back, Ok(pages(&mut db, &view, &seek).unwrap()));
        assert_eq!(app.current_frame().selected, 1);
        terminal.draw(|frame| render_app(&app, frame)).unwrap();
        assert!(buffer_to_text(terminal.backend().buffer()).contains("Selected Artist"));
    }

    struct MockEventSource {
        queue: VecDeque<CrosstermEvent>,
    }

    impl MockEventSource {
        fn new(events: impl IntoIterator<Item = CrosstermEvent>) -> Self {
            Self {
                queue: events.into_iter().collect(),
            }
        }
    }

    impl EventSource for MockEventSource {
        fn poll(&mut self, _timeout: Duration) -> io::Result<bool> {
            Ok(!self.queue.is_empty())
        }

        fn read(&mut self) -> io::Result<CrosstermEvent> {
            self.queue
                .pop_front()
                .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "no more events"))
        }
    }

    fn key(code: KeyCode, kind: KeyEventKind) -> CrosstermEvent {
        CrosstermEvent::Key(KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind,
            state: KeyEventState::NONE,
        })
    }

    fn press(code: KeyCode) -> CrosstermEvent {
        key(code, KeyEventKind::Press)
    }

    fn buffer_to_text(buf: &Buffer) -> String {
        let area = buf.area;
        let mut lines = Vec::with_capacity(area.height as usize);
        for y in 0..area.height {
            let mut row = String::with_capacity(area.width as usize);
            for x in 0..area.width {
                row.push_str(buf[(x, y)].symbol());
            }
            lines.push(row);
        }
        lines.join("\n")
    }

    fn rect_to_text(buf: &Buffer, rect: ratatui::layout::Rect) -> String {
        let mut lines = Vec::with_capacity(rect.height as usize);
        for y in rect.y..rect.y.saturating_add(rect.height) {
            let mut row = String::with_capacity(rect.width as usize);
            for x in rect.x..rect.x.saturating_add(rect.width) {
                row.push_str(buf[(x, y)].symbol());
            }
            lines.push(row);
        }
        lines.join("\n")
    }

    fn distinguishing_content_marker(route: Route) -> &'static str {
        match route {
            Route::Library => r"D:\Music",
            Route::Tracks => "Archive Track 005",
            Route::Artists => "Mali",
            Route::Albums => "Evening Songs",
            Route::Genres => "Jazz",
            Route::Folders => "[Dir] Bangkok",
            Route::Search => "Find:",
            Route::Playing => "44.1 kHz",
            Route::Queue => "01",
            Route::Playlists => "Morning",
            Route::Favorites => "Night Bus",
            Route::Recent => "Enter: play again",
            Route::Equalizer => "31 Hz",
            Route::Spectrum => "20 Hz",
            Route::Devices => "System default",
            Route::Settings => "ReplayGain",
            Route::Help => "Find binding:",
        }
    }

    #[test]
    fn per_route_snapshots_render_all_17_routes_across_widths() {
        let mut state =
            AppState::new_mock(r"C:\Users\Test\AppData\Local\TermFi".to_string(), false);
        let mut effects = Vec::new();

        for (idx, route) in Route::ALL.iter().copied().enumerate() {
            if idx > 0 {
                reduce(
                    &mut state,
                    AppEvent::Input(crate::app::events::Action::MoveDown),
                    &mut effects,
                );
            }
            assert_eq!(
                state.current_route(),
                route,
                "expected route {route:?} at index {idx}"
            );

            let marker = distinguishing_content_marker(route);
            for (w, h) in [(120u16, 32u16), (80, 24), (40, 12)] {
                let mut term = Terminal::new(TestBackend::new(w, h)).expect("test backend");
                term.draw(|f| render_app(&state, f))
                    .expect("render route snapshot");
                let buf = term.backend().buffer();
                let regions = layout::compute_layout(ratatui::layout::Rect::new(0, 0, w, h), false);
                let full_text = buffer_to_text(buf);
                let content_text = rect_to_text(buf, regions.content);
                assert!(
                    full_text.contains(route.rail_label()),
                    "route {:?} at {w}x{h} missing rail label '{}':\n{full_text}",
                    route,
                    route.rail_label()
                );
                assert!(
                    content_text.contains(marker),
                    "route {:?} at {w}x{h} missing distinguishing content '{}' inside content pane:\n{content_text}",
                    route,
                    marker
                );
                assert!(
                    full_text.contains("Vol 80%"),
                    "route {:?} at {w}x{h} missing status bar",
                    route
                );
            }
        }
    }

    #[test]
    fn keyboard_replay_reaches_all_17_wireframes_and_restores_selection_on_back() {
        let mut term = Terminal::new(TestBackend::new(100, 28)).expect("test backend");
        let mut state = AppState::new_mock("portable".to_string(), false);
        let shutdown = AtomicBool::new(false);
        let mut effects = Vec::new();

        // Walk all 17 routes via Nav rail from startup Library -> Help, then jump back to
        // Library (g), move down to Artists (j, j), enter Content (Tab), select Lum (j),
        // drill down via l -> Albums -> l -> Tracks (First Light), return via h and Backspace,
        // and quit cleanly with q.
        let mut seq = Vec::new();
        for _ in 0..16 {
            seq.push(press(KeyCode::Char('j')));
        }
        seq.extend([
            press(KeyCode::Char('g')),
            press(KeyCode::Char('j')),
            press(KeyCode::Char('j')),
            press(KeyCode::Tab),
            press(KeyCode::Char('j')),
            press(KeyCode::Char('l')),
            press(KeyCode::Char('l')),
            press(KeyCode::Char('h')),
            press(KeyCode::Backspace),
            press(KeyCode::Char('q')),
        ]);

        let mut events = MockEventSource::new(seq);
        run_app_loop(&mut term, &mut events, &mut state, &shutdown, &mut effects)
            .expect("replay exits cleanly");

        let loaded_routes: Vec<Route> = effects
            .iter()
            .filter_map(|e| match e {
                Effect::LoadRoute { route, .. } => Some(*route),
                _ => None,
            })
            .collect();

        // Assert exact visited route sequence across all 17 routes + drill-down sequence.
        let mut expected_routes = Route::ALL[1..].to_vec();
        expected_routes.extend([
            Route::Library,
            Route::Tracks,
            Route::Artists,
            Route::Albums,
            Route::Tracks,
        ]);
        assert_eq!(
            loaded_routes, expected_routes,
            "visited route sequence must match every documented wireframe and drill-down"
        );

        assert!(state.should_quit);
        assert_eq!(state.current_route(), Route::Artists);
        assert_eq!(
            state.current_frame().selected,
            1,
            "back navigation must restore prior Artist selection (Lum)"
        );
    }

    #[test]
    fn night_bus_drill_down_play_and_favorite_use_displayed_track_identity() {
        let mut term = Terminal::new(TestBackend::new(100, 28)).expect("test backend");
        let mut state = AppState::new_mock("portable".to_string(), false);
        let shutdown = AtomicBool::new(false);
        let mut effects = Vec::new();

        // Exact Astra reproduction from startup: j, j, Tab, j, l, l -> Artists -> Lum -> First Light.
        // Then press Enter (PlayTrack must be Night Bus / Lum), toggle favorite twice (remove then re-add
        // Night Bus without touching One Summer), and quit.
        let mut events = MockEventSource::new([
            press(KeyCode::Char('j')),
            press(KeyCode::Char('j')),
            press(KeyCode::Tab),
            press(KeyCode::Char('j')),
            press(KeyCode::Char('l')),
            press(KeyCode::Char('l')),
            press(KeyCode::Enter),
            press(KeyCode::Char('f')),
            press(KeyCode::Char('f')),
            press(KeyCode::Char('q')),
        ]);

        run_app_loop(&mut term, &mut events, &mut state, &shutdown, &mut effects)
            .expect("Night Bus drill-down replay exits cleanly");

        assert_eq!(state.current_route(), Route::Tracks);
        assert_eq!(
            state.selected_displayed_track().map(|t| t.title.as_str()),
            Some("Night Bus")
        );
        assert!(
            effects.contains(&Effect::PlayTrack {
                title: "Night Bus".to_string(),
                artist: "Lum".to_string(),
            }),
            "Enter on First Light row 0 must emit PlayTrack for Night Bus, got {effects:?}"
        );
        assert_eq!(state.current_title, "Night Bus");
        assert_eq!(state.current_artist, "Lum");

        // Favorites must contain Night Bus at position 0 (re-added by second 'f') and keep One Summer intact.
        assert_eq!(state.favorites[0].title, "Night Bus");
        assert_eq!(state.favorites[0].added, "Today");
        assert!(
            state.favorites.iter().any(|f| f.title == "One Summer"),
            "toggling Night Bus must not remove One Summer"
        );

        // Also verify GenreTracks and PlaylistEntries drill-downs act on displayed track identity.
        let mut genre_state = AppState::new_mock("portable".to_string(), false);
        let mut genre_effects = Vec::new();
        // Navigate to Genres -> Rock -> Enter (first displayed track) -> Enter (PlayTrack)
        while genre_state.current_route() != Route::Genres {
            reduce(
                &mut genre_state,
                AppEvent::Input(crate::app::events::Action::MoveDown),
                &mut genre_effects,
            );
        }
        reduce(
            &mut genre_state,
            AppEvent::Input(crate::app::events::Action::SwitchPane),
            &mut genre_effects,
        );
        reduce(
            &mut genre_state,
            AppEvent::Input(crate::app::events::Action::MoveDown),
            &mut genre_effects,
        );
        reduce(
            &mut genre_state,
            AppEvent::Input(crate::app::events::Action::Enter),
            &mut genre_effects,
        );
        let first_rock = genre_state
            .selected_displayed_track()
            .expect("Rock genre has tracks")
            .clone();
        reduce(
            &mut genre_state,
            AppEvent::Input(crate::app::events::Action::Enter),
            &mut genre_effects,
        );
        assert!(genre_effects.contains(&Effect::PlayTrack {
            title: first_rock.title.clone(),
            artist: first_rock.artist.clone(),
        }));

        // Navigate to Playlists -> "Albums for travel" (index 1; row 0 is Night Bus) -> Enter -> PlayTrack
        let mut pl_state = AppState::new_mock("portable".to_string(), false);
        let mut pl_effects = Vec::new();
        while pl_state.current_route() != Route::Playlists {
            reduce(
                &mut pl_state,
                AppEvent::Input(crate::app::events::Action::MoveDown),
                &mut pl_effects,
            );
        }
        reduce(
            &mut pl_state,
            AppEvent::Input(crate::app::events::Action::SwitchPane),
            &mut pl_effects,
        );
        reduce(
            &mut pl_state,
            AppEvent::Input(crate::app::events::Action::MoveDown),
            &mut pl_effects,
        );
        reduce(
            &mut pl_state,
            AppEvent::Input(crate::app::events::Action::Enter),
            &mut pl_effects,
        );
        assert_eq!(
            pl_state
                .selected_displayed_track()
                .map(|t| t.title.as_str()),
            Some("Night Bus")
        );
        reduce(
            &mut pl_state,
            AppEvent::Input(crate::app::events::Action::Enter),
            &mut pl_effects,
        );
        assert!(pl_effects.contains(&Effect::PlayTrack {
            title: "Night Bus".to_string(),
            artist: "Lum".to_string(),
        }));
    }

    #[test]
    fn tracks_sort_reorders_rows_retains_selected_id_and_keeps_visible() {
        let mut term = Terminal::new(TestBackend::new(80, 24)).expect("test backend");
        let mut state = AppState::new_mock("portable".to_string(), false);
        let mut effects = Vec::new();
        reduce(&mut state, AppEvent::Resize(80, 24), &mut effects);

        // Move to Tracks and focus Content
        reduce(
            &mut state,
            AppEvent::Input(crate::app::events::Action::MoveDown),
            &mut effects,
        );
        reduce(
            &mut state,
            AppEvent::Input(crate::app::events::Action::SwitchPane),
            &mut effects,
        );
        assert_eq!(state.current_route(), Route::Tracks);

        // In TitleAsc: row 0 is "Archive Track 005", "One Summer" (id 1) is at index 118.
        let title_order_ids = state.displayed_track_ids();
        assert_eq!(
            state
                .track_by_id(title_order_ids[0])
                .map(|t| t.title.as_str()),
            Some("Archive Track 005")
        );
        let one_summer_title_idx = title_order_ids
            .iter()
            .position(|&id| id == 1)
            .expect("One Summer in TitleAsc");
        assert!(one_summer_title_idx > 100);

        // Select "One Summer" (JumpLast -> MoveUp from index 119 to 118).
        reduce(
            &mut state,
            AppEvent::Input(crate::app::events::Action::JumpLast),
            &mut effects,
        );
        reduce(
            &mut state,
            AppEvent::Input(crate::app::events::Action::MoveUp),
            &mut effects,
        );
        assert_eq!(state.current_frame().selected, one_summer_title_idx);
        assert_eq!(
            state.selected_displayed_track().map(|t| t.id),
            Some(1),
            "selected track must be One Summer before sort"
        );

        // Press 's' to switch to AlbumOrder: "Evening Songs" track 1 is Night Blue (id 4),
        // track 2 is One Summer (id 1) -> One Summer must move to index 1 and stay visible!
        reduce(
            &mut state,
            AppEvent::Input(crate::app::events::Action::CycleSort),
            &mut effects,
        );
        let album_order_ids = state.displayed_track_ids();
        assert_ne!(
            title_order_ids, album_order_ids,
            "sort must reorder displayed rows"
        );
        assert_eq!(
            state
                .track_by_id(album_order_ids[0])
                .map(|t| t.title.as_str()),
            Some("Night Blue")
        );
        assert_eq!(
            state
                .track_by_id(album_order_ids[1])
                .map(|t| t.title.as_str()),
            Some("One Summer")
        );
        assert_eq!(
            state.current_frame().selected,
            1,
            "sort must retain selected track One Summer by ID"
        );
        assert!(
            state.current_frame().scroll_offset <= 1,
            "retained track must remain visible in viewport after sort"
        );

        // Render and verify "> One Summer" is visible inside the content pane.
        term.draw(|f| render_app(&state, f))
            .expect("draw sorted tracks");
        let regions = layout::compute_layout(ratatui::layout::Rect::new(0, 0, 80, 24), false);
        let content_text = rect_to_text(term.backend().buffer(), regions.content);
        assert!(
            content_text.contains("> One Summer"),
            "expected visible '> One Summer' after sort:\n{content_text}"
        );

        // Acting on the retained selection after sorting must play One Summer.
        reduce(
            &mut state,
            AppEvent::Input(crate::app::events::Action::Enter),
            &mut effects,
        );
        assert!(effects.contains(&Effect::PlayTrack {
            title: "One Summer".to_string(),
            artist: "Mali".to_string(),
        }));
    }

    #[test]
    fn fixed_order_album_and_playlist_views_omit_sort_and_ignore_s() {
        use crate::app::events::TrackSort;

        let mut term = Terminal::new(TestBackend::new(100, 28)).expect("test backend");
        let regions = layout::compute_layout(ratatui::layout::Rect::new(0, 0, 100, 28), false);

        // 1. Album drill-down: exact First Light reproduction (j, j, Tab, j, l, l)
        let mut album_state = AppState::new_mock("portable".to_string(), false);
        let shutdown = AtomicBool::new(false);
        let mut album_effects = Vec::new();
        let mut events = MockEventSource::new([
            press(KeyCode::Char('j')),
            press(KeyCode::Char('j')),
            press(KeyCode::Tab),
            press(KeyCode::Char('j')),
            press(KeyCode::Char('l')),
            press(KeyCode::Char('l')),
            press(KeyCode::Char('s')), // Must be a no-op in fixed-order AlbumTracks
            press(KeyCode::Char('q')),
        ]);
        run_app_loop(
            &mut term,
            &mut events,
            &mut album_state,
            &shutdown,
            &mut album_effects,
        )
        .expect("First Light replay exits cleanly");

        let album_rows = album_state.displayed_tracks();
        assert_eq!(album_rows[0].title, "Night Bus");
        assert_eq!(album_rows[1].title, "Archive Track 005");
        assert_eq!(
            album_state.track_sort,
            TrackSort::TitleAsc,
            "pressing s in AlbumTracks must not mutate global track_sort"
        );
        assert_eq!(
            album_state.status_notice, None,
            "pressing s in AlbumTracks must not mutate status_notice"
        );

        term.draw(|f| render_app(&album_state, f))
            .expect("draw First Light");
        let album_content = rect_to_text(term.backend().buffer(), regions.content);
        assert!(
            album_content.contains("Disc/track order"),
            "First Light footer must show actual disc/track ordering:\n{album_content}"
        );
        assert!(!album_content.contains("Title ascending"));
        assert!(!album_content.contains("[s] Sort"));

        // Contextual Help opened from AlbumTracks must omit "Cycle track sort"
        album_state.should_quit = false;
        reduce(
            &mut album_state,
            AppEvent::Input(crate::app::events::Action::OpenHelp),
            &mut album_effects,
        );
        let album_help = album_state.filtered_help_bindings();
        assert!(
            !album_help
                .iter()
                .any(|b| b.description == "Cycle track sort"),
            "contextual Help from AlbumTracks must omit Cycle track sort"
        );

        // 2. Playlist drill-down: Playlists -> Albums for travel (Night Bus, เพลงกลางคืน)
        let mut pl_state = AppState::new_mock("portable".to_string(), false);
        let mut pl_effects = Vec::new();
        while pl_state.current_route() != Route::Playlists {
            reduce(
                &mut pl_state,
                AppEvent::Input(crate::app::events::Action::MoveDown),
                &mut pl_effects,
            );
        }
        reduce(
            &mut pl_state,
            AppEvent::Input(crate::app::events::Action::SwitchPane),
            &mut pl_effects,
        );
        reduce(
            &mut pl_state,
            AppEvent::Input(crate::app::events::Action::MoveDown),
            &mut pl_effects,
        );
        reduce(
            &mut pl_state,
            AppEvent::Input(crate::app::events::Action::Enter),
            &mut pl_effects,
        );

        let before_ids = pl_state.displayed_track_ids();
        assert_eq!(
            pl_state
                .displayed_tracks()
                .iter()
                .map(|t| t.title.as_str())
                .collect::<Vec<_>>(),
            vec!["Night Bus", "เพลงกลางคืน"]
        );

        // Pressing s must leave playlist order, global track_sort, and status_notice unchanged.
        reduce(
            &mut pl_state,
            AppEvent::Input(crate::app::events::Action::CycleSort),
            &mut pl_effects,
        );
        assert_eq!(pl_state.displayed_track_ids(), before_ids);
        assert_eq!(pl_state.track_sort, TrackSort::TitleAsc);
        assert_eq!(pl_state.status_notice, None);

        term.draw(|f| render_app(&pl_state, f))
            .expect("draw playlist entries");
        let pl_content = rect_to_text(term.backend().buffer(), regions.content);
        assert!(
            pl_content.contains("Playlist order"),
            "Playlist drill-down footer must show actual playlist ordering:\n{pl_content}"
        );
        assert!(!pl_content.contains("Title ascending"));
        assert!(!pl_content.contains("[s] Sort"));

        // Contextual Help opened from PlaylistEntries must omit "Cycle track sort"
        reduce(
            &mut pl_state,
            AppEvent::Input(crate::app::events::Action::OpenHelp),
            &mut pl_effects,
        );
        let pl_help = pl_state.filtered_help_bindings();
        assert!(
            !pl_help.iter().any(|b| b.description == "Cycle track sort"),
            "contextual Help from PlaylistEntries must omit Cycle track sort"
        );

        // 3. Genre drill-down MUST still support sorting via 's' and expose it in Help & footer
        let mut genre_state = AppState::new_mock("portable".to_string(), false);
        let mut genre_effects = Vec::new();
        while genre_state.current_route() != Route::Genres {
            reduce(
                &mut genre_state,
                AppEvent::Input(crate::app::events::Action::MoveDown),
                &mut genre_effects,
            );
        }
        reduce(
            &mut genre_state,
            AppEvent::Input(crate::app::events::Action::SwitchPane),
            &mut genre_effects,
        );
        reduce(
            &mut genre_state,
            AppEvent::Input(crate::app::events::Action::Enter),
            &mut genre_effects,
        );
        let genre_before = genre_state.displayed_track_ids();
        reduce(
            &mut genre_state,
            AppEvent::Input(crate::app::events::Action::CycleSort),
            &mut genre_effects,
        );
        assert_eq!(genre_state.track_sort, TrackSort::AlbumOrder);
        assert_ne!(
            genre_state.displayed_track_ids(),
            genre_before,
            "sorting in GenreTracks must still reorder rows"
        );
        reduce(
            &mut genre_state,
            AppEvent::Input(crate::app::events::Action::OpenHelp),
            &mut genre_effects,
        );
        assert!(
            genre_state
                .filtered_help_bindings()
                .iter()
                .any(|b| b.description == "Cycle track sort"),
            "contextual Help from GenreTracks must include Cycle track sort"
        );
    }

    #[test]
    fn esc_in_modal_preserves_route_and_focus_without_quitting() {
        let mut term = Terminal::new(TestBackend::new(80, 24)).expect("test backend");
        let mut state = AppState::new_mock("portable".to_string(), false);
        let shutdown = AtomicBool::new(false);
        let mut effects = Vec::new();

        let mut events = MockEventSource::new([
            // Focus Content on Library
            press(KeyCode::Tab),
            // Key-release 'q' must be ignored
            key(KeyCode::Char('q'), KeyEventKind::Release),
            // Open Add Root modal with 'a'
            press(KeyCode::Char('a')),
            // Typing 'q' inside modal must NOT quit
            press(KeyCode::Char('q')),
            // Pasted control sequences stripped, Thai preserved
            CrosstermEvent::Paste("\x1b[31mเพลง\r\nไทย\x07".to_string()),
            // Esc cancels modal and restores Content focus without leaving Library
            press(KeyCode::Esc),
            // Now 'q' quits cleanly
            press(KeyCode::Char('q')),
        ]);

        run_app_loop(&mut term, &mut events, &mut state, &shutdown, &mut effects)
            .expect("modal replay exits cleanly");

        assert!(state.should_quit);
        assert!(state.modal.is_none());
        assert_eq!(state.current_route(), Route::Library);
        assert_eq!(state.focus, FocusPane::Content);
        assert_eq!(state.roots.len(), 2, "cancelled modal must not add root");
    }

    #[test]
    fn thai_grapheme_search_and_help_back_navigation() {
        let mut term = Terminal::new(TestBackend::new(80, 24)).expect("test backend");
        let mut state = AppState::new_mock("portable".to_string(), false);
        let shutdown = AtomicBool::new(false);
        let mut effects = Vec::new();

        let mut events = MockEventSource::new([
            // Open Search with '/'
            press(KeyCode::Char('/')),
            // Paste Thai text with combining marks ("คืน" has combining ื)
            CrosstermEvent::Paste("กลางคืน".to_string()),
            // Backspace deletes last grapheme ('น'), leaving "กลางคื"
            press(KeyCode::Backspace),
            // Leave search edit mode with Esc
            press(KeyCode::Esc),
            // Open Help with '?'
            press(KeyCode::Char('?')),
            // Leave Help edit mode with Esc, then close Help with Esc -> returns to Search
            press(KeyCode::Esc),
            press(KeyCode::Esc),
            // Quit
            press(KeyCode::Char('q')),
        ]);

        run_app_loop(&mut term, &mut events, &mut state, &shutdown, &mut effects)
            .expect("thai search replay exits cleanly");

        assert_eq!(state.current_route(), Route::Search);
        assert_eq!(state.search_query, "กลางคื");
        assert_eq!(
            state.filtered_search_tracks().len(),
            1,
            "Thai substring should match เพลงกลางคืน"
        );
    }

    #[test]
    fn long_list_navigation_and_error_offline_loading_empty_states() {
        let mut term = Terminal::new(TestBackend::new(80, 24)).expect("test backend");
        let mut state = AppState::new_mock("portable".to_string(), false);
        let mut effects = Vec::new();

        // 1. Loading state on Library via Scan ('r') and Cancel ('c')
        reduce(
            &mut state,
            AppEvent::Input(crate::app::events::Action::Scan),
            &mut effects,
        );
        assert!(matches!(
            state.current_frame().view_state,
            ViewState::Loading { .. }
        ));
        term.draw(|f| render_app(&state, f)).expect("draw loading");
        assert!(buffer_to_text(term.backend().buffer()).contains("Loading:"));
        reduce(
            &mut state,
            AppEvent::Input(crate::app::events::Action::CancelScan),
            &mut effects,
        );
        assert_eq!(state.current_frame().view_state, ViewState::Ready);

        // 2. Offline state: drill into Offline root (E:\Archive)
        reduce(
            &mut state,
            AppEvent::Input(crate::app::events::Action::SwitchPane),
            &mut effects,
        );
        reduce(
            &mut state,
            AppEvent::Input(crate::app::events::Action::MoveDown),
            &mut effects,
        );
        reduce(
            &mut state,
            AppEvent::Input(crate::app::events::Action::Enter),
            &mut effects,
        );
        assert_eq!(state.current_route(), Route::Folders);
        assert!(matches!(
            state.current_frame().view_state,
            ViewState::Offline { .. }
        ));
        term.draw(|f| render_app(&state, f)).expect("draw offline");
        assert!(buffer_to_text(term.backend().buffer()).contains("OFFLINE:"));
        reduce(
            &mut state,
            AppEvent::Input(crate::app::events::Action::Back),
            &mut effects,
        );
        assert_eq!(state.current_route(), Route::Library);
        assert_eq!(state.current_frame().selected, 1);

        // 3. Long list navigation on Tracks (120 items)
        reduce(
            &mut state,
            AppEvent::Input(crate::app::events::Action::SwitchPane),
            &mut effects,
        );
        reduce(
            &mut state,
            AppEvent::Input(crate::app::events::Action::MoveDown),
            &mut effects,
        );
        assert_eq!(state.current_route(), Route::Tracks);
        reduce(
            &mut state,
            AppEvent::Input(crate::app::events::Action::SwitchPane),
            &mut effects,
        );
        reduce(
            &mut state,
            AppEvent::Input(crate::app::events::Action::JumpLast),
            &mut effects,
        );
        assert_eq!(state.current_frame().selected, 119);
        assert!(state.current_frame().scroll_offset > 0);
        term.draw(|f| render_app(&state, f))
            .expect("draw long list bottom");
        assert!(buffer_to_text(term.backend().buffer()).contains("เพลงกลางคืน"));
        reduce(
            &mut state,
            AppEvent::Input(crate::app::events::Action::PageUp),
            &mut effects,
        );
        assert!(state.current_frame().selected < 119);
        reduce(
            &mut state,
            AppEvent::Input(crate::app::events::Action::JumpFirst),
            &mut effects,
        );
        assert_eq!(state.current_frame().selected, 0);
        assert_eq!(state.current_frame().scroll_offset, 0);

        // 4. Error state on Devices (selecting unavailable Studio DAC) and leaving it with Retry ('r')
        reduce(
            &mut state,
            AppEvent::Input(crate::app::events::Action::SwitchPane),
            &mut effects,
        );
        while state.current_route() != Route::Devices {
            reduce(
                &mut state,
                AppEvent::Input(crate::app::events::Action::MoveDown),
                &mut effects,
            );
        }
        reduce(
            &mut state,
            AppEvent::Input(crate::app::events::Action::SwitchPane),
            &mut effects,
        );
        reduce(
            &mut state,
            AppEvent::Input(crate::app::events::Action::JumpLast),
            &mut effects,
        );
        reduce(
            &mut state,
            AppEvent::Input(crate::app::events::Action::Enter),
            &mut effects,
        );
        assert!(matches!(
            state.current_frame().view_state,
            ViewState::Error { .. }
        ));
        term.draw(|f| render_app(&state, f)).expect("draw error");
        assert!(
            buffer_to_text(term.backend().buffer())
                .contains("Error: Device unavailable: Studio DAC")
        );
        reduce(
            &mut state,
            AppEvent::Input(crate::app::events::Action::Scan),
            &mut effects,
        );
        assert_eq!(state.current_frame().view_state, ViewState::Ready);

        // 5. Empty state on Favorites after removing both items
        reduce(
            &mut state,
            AppEvent::Input(crate::app::events::Action::SwitchPane),
            &mut effects,
        );
        while state.current_route() != Route::Favorites {
            reduce(
                &mut state,
                AppEvent::Input(crate::app::events::Action::MoveUp),
                &mut effects,
            );
        }
        reduce(
            &mut state,
            AppEvent::Input(crate::app::events::Action::SwitchPane),
            &mut effects,
        );
        reduce(
            &mut state,
            AppEvent::Input(crate::app::events::Action::ToggleFavorite),
            &mut effects,
        );
        reduce(
            &mut state,
            AppEvent::Input(crate::app::events::Action::ToggleFavorite),
            &mut effects,
        );
        assert!(matches!(
            state.current_frame().view_state,
            ViewState::Empty { .. }
        ));
        term.draw(|f| render_app(&state, f)).expect("draw empty");
        assert!(buffer_to_text(term.backend().buffer()).contains("No items in Favorites"));
    }

    #[test]
    fn zero_size_and_compact_render_without_panic() {
        let state = AppState::new_mock("portable".to_string(), false);
        for (w, h) in [(0, 0), (0, 10), (10, 0), (24, 6)] {
            let mut term = Terminal::new(TestBackend::new(w, h)).expect("test backend");
            term.draw(|f| render_app(&state, f))
                .expect("zero/compact draw must not panic");
        }
    }

    #[test]
    fn event_source_error_exits_loop_cleanly() {
        struct FailingEventSource;
        impl EventSource for FailingEventSource {
            fn poll(&mut self, _timeout: Duration) -> io::Result<bool> {
                Ok(true)
            }
            fn read(&mut self) -> io::Result<CrosstermEvent> {
                Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "simulated terminal read failure",
                ))
            }
        }

        let mut term = Terminal::new(TestBackend::new(80, 24)).expect("test terminal");
        let mut state = AppState::new_mock("portable".to_string(), false);
        let shutdown = AtomicBool::new(false);
        let mut events = FailingEventSource;
        let mut effects = Vec::new();

        let err = run_app_loop(&mut term, &mut events, &mut state, &shutdown, &mut effects)
            .expect_err("read failure must propagate cleanly");
        assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
    }

    #[test]
    fn panic_unwind_invokes_terminal_restoration() {
        install_panic_restore_hook();
        TERMINAL_ACTIVE.store(true, Ordering::SeqCst);
        MOUSE_CAPTURE_ACTIVE.store(true, Ordering::SeqCst);

        let result = std::panic::catch_unwind(|| {
            panic!("simulated shell panic");
        });

        assert!(result.is_err(), "panic should be caught");
        assert!(
            !TERMINAL_ACTIVE.load(Ordering::SeqCst),
            "panic hook must clear TERMINAL_ACTIVE"
        );
        assert!(
            !MOUSE_CAPTURE_ACTIVE.load(Ordering::SeqCst),
            "panic hook must clear MOUSE_CAPTURE_ACTIVE"
        );

        restore_terminal_now();
        assert!(!TERMINAL_ACTIVE.load(Ordering::SeqCst));
        assert!(!MOUSE_CAPTURE_ACTIVE.load(Ordering::SeqCst));
    }

    #[test]
    fn cleanup_continues_after_individual_step_failures() {
        let executed = std::cell::RefCell::new(Vec::new());
        let mut s1 = || -> io::Result<()> {
            executed.borrow_mut().push("disable_mouse");
            Err(io::Error::other("simulated mouse failure"))
        };
        let mut s2 = || -> io::Result<()> {
            executed.borrow_mut().push("disable_paste");
            Ok(())
        };
        let mut s3 = || -> io::Result<()> {
            executed.borrow_mut().push("show_cursor");
            Err(io::Error::other("simulated cursor failure"))
        };
        let mut s4 = || -> io::Result<()> {
            executed.borrow_mut().push("leave_alt_screen");
            Ok(())
        };
        let mut s5 = || -> io::Result<()> {
            executed.borrow_mut().push("flush");
            Ok(())
        };
        let mut s6 = || -> io::Result<()> {
            executed.borrow_mut().push("disable_raw");
            Err(io::Error::other("simulated disable_raw failure"))
        };
        let mut s7 = || -> io::Result<()> {
            executed.borrow_mut().push("restore_in_mode");
            Ok(())
        };
        let mut s8 = || -> io::Result<()> {
            executed.borrow_mut().push("restore_out_mode");
            Ok(())
        };

        run_cleanup_steps(&mut [
            &mut s1, &mut s2, &mut s3, &mut s4, &mut s5, &mut s6, &mut s7, &mut s8,
        ]);

        assert_eq!(
            *executed.borrow(),
            vec![
                "disable_mouse",
                "disable_paste",
                "show_cursor",
                "leave_alt_screen",
                "flush",
                "disable_raw",
                "restore_in_mode",
                "restore_out_mode",
            ]
        );
    }

    #[test]
    fn native_windows_console_restoration_smoke() {
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::Console::{
            CONSOLE_MODE, ENABLE_ECHO_INPUT, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE,
            STD_OUTPUT_HANDLE, SetConsoleMode,
        };

        struct HostModeReset {
            in_handle: HANDLE,
            out_handle: HANDLE,
            orig_in: CONSOLE_MODE,
            orig_out: CONSOLE_MODE,
        }

        impl Drop for HostModeReset {
            fn drop(&mut self) {
                unsafe {
                    let _ = SetConsoleMode(self.in_handle, self.orig_in);
                    let _ = SetConsoleMode(self.out_handle, self.orig_out);
                }
            }
        }

        let (in_handle, out_handle, orig_in, orig_out) = unsafe {
            let Ok(in_h) = GetStdHandle(STD_INPUT_HANDLE) else {
                eprintln!("[smoke] skipped: GetStdHandle(STD_INPUT_HANDLE) unavailable");
                return;
            };
            let Ok(out_h) = GetStdHandle(STD_OUTPUT_HANDLE) else {
                eprintln!("[smoke] skipped: GetStdHandle(STD_OUTPUT_HANDLE) unavailable");
                return;
            };
            let mut in_mode = CONSOLE_MODE(0);
            let mut out_mode = CONSOLE_MODE(0);
            if GetConsoleMode(in_h, &mut in_mode).is_err()
                || GetConsoleMode(out_h, &mut out_mode).is_err()
            {
                eprintln!("[smoke] headless/piped runner: no native console handle attached");
                return;
            }
            (in_h, out_h, in_mode, out_mode)
        };

        let _host_reset = HostModeReset {
            in_handle,
            out_handle,
            orig_in,
            orig_out,
        };

        let read_modes = || -> (CONSOLE_MODE, CONSOLE_MODE) {
            let mut in_m = CONSOLE_MODE(0);
            let mut out_m = CONSOLE_MODE(0);
            unsafe {
                GetConsoleMode(in_handle, &mut in_m).expect("read console input mode");
                GetConsoleMode(out_handle, &mut out_m).expect("read console output mode");
            }
            (in_m, out_m)
        };

        let verify_for_starting_mode =
            |label: &str, start_in: CONSOLE_MODE, start_out: CONSOLE_MODE| {
                unsafe {
                    SetConsoleMode(in_handle, start_in).expect("set starting input mode");
                    SetConsoleMode(out_handle, start_out).expect("set starting output mode");
                }
                let (confirmed_in, confirmed_out) = read_modes();
                assert_eq!(confirmed_in, start_in, "{label}: failed to seed input mode");
                assert_eq!(
                    confirmed_out, start_out,
                    "{label}: failed to seed output mode"
                );

                {
                    let _guard = TerminalGuard::enter(false).expect("enter native terminal guard");
                }
                let (after_drop_in, after_drop_out) = read_modes();
                assert_eq!(after_drop_in, start_in);
                assert_eq!(after_drop_out, start_out);

                let fail_after_enter = || -> io::Result<()> {
                    let _guard = TerminalGuard::enter(false)?;
                    Err(io::Error::other("injected loop error"))
                };
                assert_eq!(
                    fail_after_enter().unwrap_err().to_string(),
                    "injected loop error"
                );
                assert_eq!(read_modes(), (start_in, start_out));

                let res = std::panic::catch_unwind(|| {
                    let _guard = TerminalGuard::enter(false).expect("enter guard before panic");
                    panic!("simulated native console panic");
                });
                assert!(res.is_err());

                let (after_panic_in, after_panic_out) = read_modes();
                assert_eq!(after_panic_in, start_in);
                assert_eq!(after_panic_out, start_out);

                capture_console_modes();
                TERMINAL_ACTIVE.store(true, Ordering::SeqCst);
                enable_raw_mode().expect("enable raw mode for partial setup test");
                restore_terminal_now();

                let (after_partial_in, after_partial_out) = read_modes();
                assert_eq!(after_partial_in, start_in);
                assert_eq!(after_partial_out, start_out);
            };

        verify_for_starting_mode("default", orig_in, orig_out);
        let echo_disabled_in = CONSOLE_MODE(orig_in.0 & !ENABLE_ECHO_INPUT.0);
        verify_for_starting_mode("echo-disabled", echo_disabled_in, orig_out);
        eprintln!("[smoke] verified drop, error, panic and partial setup for both console modes");
    }
}
