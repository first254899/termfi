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
    drive(terminal, events, state, shutdown, effects, None)
}

fn drive<B, E>(
    terminal: &mut Terminal<B>,
    events: &mut E,
    state: &mut AppState,
    shutdown: &AtomicBool,
    collected_effects: &mut Vec<Effect>,
    library: Option<&crate::library::Library>,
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
        if let Some(worker) = library {
            worker.poll(state, collected_effects);
        }
        if state.dirty {
            terminal
                .draw(|frame| render_app(state, frame))
                .map_err(|e| io::Error::other(e.to_string()))?;
            state.dirty = false;
        }

        let timeout = if state.scan_active {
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
) -> io::Result<()> {
    let mut guard = TerminalGuard::enter(mouse_enabled)?;
    let mut events = CrosstermEventSource;
    let mut state = AppState::new_mock(data_root_display, mouse_enabled);
    state.roots.clear();
    state.scan_active = true;
    let shutdown = AtomicBool::new(false);
    let mut effects = Vec::new();

    drive(
        guard.terminal_mut(),
        &mut events,
        &mut state,
        &shutdown,
        &mut effects,
        Some(library),
    )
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
