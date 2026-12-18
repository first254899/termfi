use std::io;
use std::time::Duration;

use crossterm::event::{
    self, Event as CrosstermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton,
    MouseEventKind,
};

use crate::app::events::{Action, Event as AppEvent, Route};

use super::layout::sanitize_terminal_text;

/// Maximum poll wait while UI work is active (per `docs/ARCHITECTURE.md`).
pub const ACTIVE_POLL_TIMEOUT: Duration = Duration::from_millis(16);
/// Maximum poll wait while UI is idle (per `docs/ARCHITECTURE.md`).
pub const IDLE_POLL_TIMEOUT: Duration = Duration::from_millis(50);

/// Narrow boundary over synchronous terminal event polling/reading.
pub trait EventSource {
    fn poll(&mut self, timeout: Duration) -> io::Result<bool>;
    fn read(&mut self) -> io::Result<CrosstermEvent>;
}

/// Production Crossterm event reader running synchronously on the main UI thread.
#[derive(Debug, Default)]
pub struct CrosstermEventSource;

impl EventSource for CrosstermEventSource {
    fn poll(&mut self, timeout: Duration) -> io::Result<bool> {
        event::poll(timeout)
    }

    fn read(&mut self) -> io::Result<CrosstermEvent> {
        event::read()
    }
}

/// Translate a raw Crossterm event into an application `Event`, ignoring key releases,
/// limiting key repeats to navigation/backspace, stripping pasted control sequences,
/// and respecting modal/text-input focus, route-local bindings, and opt-in mouse mode.
pub fn translate_event(
    ev: CrosstermEvent,
    route: Route,
    text_input_active: bool,
    modal_open: bool,
    mouse_enabled: bool,
) -> Option<AppEvent> {
    match ev {
        CrosstermEvent::Key(key) => {
            translate_key(key, route, text_input_active, modal_open).map(AppEvent::Input)
        }
        CrosstermEvent::Paste(raw) => {
            let clean = sanitize_terminal_text(&raw);
            if clean.is_empty() {
                None
            } else {
                Some(AppEvent::Input(Action::Paste(clean)))
            }
        }
        CrosstermEvent::Mouse(mouse) => {
            if !mouse_enabled {
                return None;
            }
            let action = match mouse.kind {
                MouseEventKind::Down(MouseButton::Left) => Action::MouseClick {
                    col: mouse.column,
                    row: mouse.row,
                },
                MouseEventKind::ScrollUp => Action::MouseScrollUp,
                MouseEventKind::ScrollDown => Action::MouseScrollDown,
                _ => return None,
            };
            Some(AppEvent::Input(action))
        }
        CrosstermEvent::Resize(w, h) => Some(AppEvent::Resize(w, h)),
        CrosstermEvent::FocusGained | CrosstermEvent::FocusLost => None,
    }
}

fn translate_key(
    key: KeyEvent,
    route: Route,
    text_input_active: bool,
    modal_open: bool,
) -> Option<Action> {
    // Never act on key release events (critical on Windows Terminal).
    if key.kind == KeyEventKind::Release {
        return None;
    }

    let is_repeat = key.kind == KeyEventKind::Repeat;

    // Ctrl+C always requests clean exit (ignoring repeat).
    if key.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C'))
    {
        return if !is_repeat { Some(Action::Quit) } else { None };
    }

    if text_input_active {
        return match key.code {
            KeyCode::Esc if !is_repeat => Some(Action::Cancel),
            KeyCode::Enter if !is_repeat => Some(Action::Enter),
            KeyCode::Tab | KeyCode::BackTab if !modal_open && !is_repeat => {
                Some(Action::SwitchPane)
            }
            KeyCode::F(2) if !modal_open && !is_repeat => Some(Action::CycleSearchMode),
            KeyCode::F(3) if !modal_open && !is_repeat && route == Route::Search => {
                Some(Action::ToggleDeepSearch)
            }
            KeyCode::Backspace => Some(Action::Backspace),
            KeyCode::Char(ch) if !is_repeat && !ch.is_control() => {
                if key.modifiers.contains(KeyModifiers::CONTROL)
                    || key.modifiers.contains(KeyModifiers::ALT)
                {
                    None
                } else {
                    Some(Action::TextChar(ch))
                }
            }
            _ => None,
        };
    }

    match key.code {
        // Navigation (repeat permitted)
        KeyCode::Up | KeyCode::Char('k') => Some(Action::MoveUp),
        KeyCode::Down | KeyCode::Char('j') => Some(Action::MoveDown),
        KeyCode::PageUp => Some(Action::PageUp),
        KeyCode::PageDown => Some(Action::PageDown),
        KeyCode::Left => Some(Action::SeekBackward),
        KeyCode::Right => Some(Action::SeekForward),

        // Non-repeating navigation and global/local actions
        KeyCode::Tab | KeyCode::BackTab if !is_repeat => Some(Action::SwitchPane),
        KeyCode::Char('g') | KeyCode::Home if !is_repeat => Some(Action::JumpFirst),
        KeyCode::Char('G') | KeyCode::End if !is_repeat => Some(Action::JumpLast),
        KeyCode::Enter if !is_repeat => Some(Action::Enter),
        KeyCode::Char('l') if !is_repeat => Some(Action::Open),
        KeyCode::Char('h') | KeyCode::Backspace if !is_repeat => Some(Action::Back),
        KeyCode::Esc if !is_repeat => Some(Action::Cancel),
        KeyCode::Char(' ') if !is_repeat => Some(Action::TogglePlayPause),
        KeyCode::Char('x') if !is_repeat => Some(Action::Stop),
        KeyCode::Char('n') if !is_repeat => {
            if route == Route::Playlists {
                Some(Action::NewPlaylist)
            } else {
                Some(Action::NextTrack)
            }
        }
        KeyCode::Char('N') if !is_repeat => Some(Action::PrevTrack),
        KeyCode::Char('+') | KeyCode::Char('=') if !is_repeat => Some(Action::VolumeUp),
        KeyCode::Char('-') if !is_repeat => Some(Action::VolumeDown),
        KeyCode::Char('/') if !is_repeat => Some(Action::OpenSearch),
        KeyCode::Char('?') if !is_repeat => Some(Action::OpenHelp),
        KeyCode::Char('a') if !is_repeat => Some(Action::OpenContextMenu),
        KeyCode::Char('s') if !is_repeat && route == Route::Queue => Some(Action::CycleShuffle),
        KeyCode::Char('s') if !is_repeat => Some(Action::CycleSort),
        KeyCode::Char('r') if !is_repeat && route == Route::Queue => Some(Action::CycleRepeat),
        KeyCode::Char('r') if !is_repeat => Some(Action::Scan),
        KeyCode::Char('R') if !is_repeat && route == Route::Library => Some(Action::Rebuild),
        KeyCode::Char('D') if !is_repeat && route == Route::Library => Some(Action::Detach),
        KeyCode::Char('c') if !is_repeat => Some(Action::CancelScan),
        KeyCode::F(2) if !is_repeat => Some(Action::CycleSearchMode),
        KeyCode::F(3) if !is_repeat && route == Route::Search => Some(Action::ToggleDeepSearch),
        KeyCode::Char('K') if !is_repeat && matches!(route, Route::Queue | Route::Tracks) => {
            Some(Action::MoveQueueUp)
        }
        KeyCode::Char('J') if !is_repeat && matches!(route, Route::Queue | Route::Tracks) => {
            Some(Action::MoveQueueDown)
        }
        KeyCode::Char('E') if !is_repeat && route == Route::Playlists => Some(Action::Enqueue),
        KeyCode::Delete if !is_repeat => Some(Action::DeleteItem),
        KeyCode::Char('e')
            if !is_repeat
                && matches!(
                    route,
                    Route::Queue
                        | Route::Folders
                        | Route::Tracks
                        | Route::Search
                        | Route::Favorites
                ) =>
        {
            Some(Action::Enqueue)
        }
        KeyCode::Char('e') if !is_repeat => Some(Action::RenamePlaylist),
        KeyCode::Char('f') if !is_repeat => Some(Action::ToggleFavorite),
        KeyCode::Char('P') if route == Route::Devices && !is_repeat => Some(Action::ProbeExclusive),
        KeyCode::Char('p') if !is_repeat => Some(Action::CyclePresets),
        KeyCode::Char('q') | KeyCode::Char('Q') if !is_repeat => Some(Action::Quit),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyEventState, MouseEvent};

    fn key_event(code: KeyCode, kind: KeyEventKind, modifiers: KeyModifiers) -> CrosstermEvent {
        CrosstermEvent::Key(KeyEvent {
            code,
            modifiers,
            kind,
            state: KeyEventState::NONE,
        })
    }

    #[test]
    fn library_confirmation_keys_are_local_and_ignore_repeat() {
        for (key, action) in [('R', Action::Rebuild), ('D', Action::Detach)] {
            let event = |kind| key_event(KeyCode::Char(key), kind, KeyModifiers::SHIFT);
            assert_eq!(
                translate_event(
                    event(KeyEventKind::Press),
                    Route::Library,
                    false,
                    false,
                    false
                ),
                Some(AppEvent::Input(action))
            );
            assert_eq!(
                translate_event(
                    event(KeyEventKind::Repeat),
                    Route::Library,
                    false,
                    false,
                    false
                ),
                None
            );
            assert_eq!(
                translate_event(
                    event(KeyEventKind::Press),
                    Route::Tracks,
                    false,
                    false,
                    false
                ),
                None
            );
        }
    }

    #[test]
    fn ignores_key_release_events_in_all_modes() {
        let rel_q = key_event(
            KeyCode::Char('q'),
            KeyEventKind::Release,
            KeyModifiers::NONE,
        );
        let rel_down = key_event(KeyCode::Down, KeyEventKind::Release, KeyModifiers::NONE);
        let rel_esc = key_event(KeyCode::Esc, KeyEventKind::Release, KeyModifiers::NONE);

        assert_eq!(
            translate_event(rel_q, Route::Library, false, false, false),
            None
        );
        assert_eq!(
            translate_event(rel_down, Route::Tracks, false, false, false),
            None
        );
        assert_eq!(
            translate_event(rel_esc, Route::Search, true, true, false),
            None
        );
    }

    #[test]
    fn limits_key_repeat_to_navigation_and_backspace() {
        let rep_down = key_event(KeyCode::Down, KeyEventKind::Repeat, KeyModifiers::NONE);
        let rep_q = key_event(KeyCode::Char('q'), KeyEventKind::Repeat, KeyModifiers::NONE);
        let rep_bs = key_event(KeyCode::Backspace, KeyEventKind::Repeat, KeyModifiers::NONE);
        let rep_char = key_event(KeyCode::Char('x'), KeyEventKind::Repeat, KeyModifiers::NONE);

        assert_eq!(
            translate_event(rep_down, Route::Tracks, false, false, false),
            Some(AppEvent::Input(Action::MoveDown))
        );
        assert_eq!(
            translate_event(rep_q, Route::Tracks, false, false, false),
            None
        );
        assert_eq!(
            translate_event(rep_bs, Route::Search, true, false, false),
            Some(AppEvent::Input(Action::Backspace))
        );
        assert_eq!(
            translate_event(rep_char, Route::Search, true, false, false),
            None
        );
    }

    #[test]
    fn sanitizes_pasted_control_characters() {
        let only_controls = CrosstermEvent::Paste("\x1b[2J\x1b]0;evil\x07\r\n\t\x00".to_string());
        assert_eq!(
            translate_event(only_controls, Route::Search, true, false, false),
            None
        );

        let mixed = CrosstermEvent::Paste("\x1b[31mเพลง\r\nกลางคืน\x07".to_string());
        assert_eq!(
            translate_event(mixed, Route::Search, true, false, false),
            Some(AppEvent::Input(Action::Paste("เพลงกลางคืน".to_string())))
        );
    }

    #[test]
    fn text_input_captures_printable_keys_including_q_and_space() {
        let press_q = key_event(KeyCode::Char('q'), KeyEventKind::Press, KeyModifiers::NONE);
        assert_eq!(
            translate_event(press_q, Route::Search, true, false, false),
            Some(AppEvent::Input(Action::TextChar('q')))
        );
        let press_space = key_event(KeyCode::Char(' '), KeyEventKind::Press, KeyModifiers::NONE);
        assert_eq!(
            translate_event(press_space, Route::Search, true, false, false),
            Some(AppEvent::Input(Action::TextChar(' ')))
        );
    }

    #[test]
    fn mouse_events_require_opt_in() {
        let click = CrosstermEvent::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 5,
            row: 3,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(
            translate_event(click.clone(), Route::Library, false, false, false),
            None
        );
        assert_eq!(
            translate_event(click, Route::Library, false, false, true),
            Some(AppEvent::Input(Action::MouseClick { col: 5, row: 3 }))
        );
    }
}
