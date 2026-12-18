use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};

use crate::app::events::{AppState, FocusPane, ModalState, Route, RouteContext, ViewState};

use super::layout::{LayoutTier, compute_layout, truncate_to_width};

/// Render the full application frame from immutable `&AppState`.
pub fn render_app(state: &AppState, frame: &mut Frame) {
    let area = frame.area();
    if area.width == 0 || area.height == 0 {
        return;
    }

    let regions = compute_layout(area, state.modal.is_some());

    match regions.tier {
        LayoutTier::Compact => render_compact(state, frame, regions.content, regions.status),
        LayoutTier::Narrow => {
            render_narrow_nav(state, frame, regions.nav);
            render_content(state, frame, regions.content);
            render_status(state, frame, regions.status);
        }
        LayoutTier::Medium | LayoutTier::Wide => {
            render_rail_nav(state, frame, regions.nav);
            render_content(state, frame, regions.content);
            render_status(state, frame, regions.status);
        }
    }

    if let (Some(modal), Some(modal_rect)) = (state.modal.as_ref(), regions.modal) {
        render_modal(modal, frame, modal_rect);
    }
    if let Some(palette) = state.themes.get(&state.settings[0].value)
        && !palette.is_empty()
    {
        use crate::app::preferences::Swatch;
        let color = |name: &str, fallback: Color| match palette.get(name) {
            Some(Swatch::Rgb([r, g, b])) => Color::Rgb(*r, *g, *b),
            Some(Swatch::Default(_)) => Color::Reset,
            None => fallback,
        };
        for cell in &mut frame.buffer_mut().content {
            cell.fg = color(
                match cell.fg {
                    Color::Cyan => "accent",
                    Color::Yellow => "selected",
                    Color::DarkGray => "subdued",
                    Color::Red => "error",
                    _ => "text",
                },
                cell.fg,
            );
            cell.bg = color("background", cell.bg);
        }
    }
}

fn format_mmss(total_sec: u32) -> String {
    let mins = total_sec / 60;
    let secs = total_sec % 60;
    format!("{mins}:{secs:02}")
}

fn render_compact(state: &AppState, frame: &mut Frame, content: Rect, status: Rect) {
    let max_w = content.width as usize;
    let route = state.current_route();
    let mut lines = Vec::new();
    lines.push(Line::from(truncate_to_width(
        &format!("{} · {}", state.current_title, route.rail_label()),
        max_w,
    )));
    if content.height >= 2 {
        lines.push(Line::from(truncate_to_width(
            &format!("{} · Resize >=32x8", state.transport.label()),
            max_w,
        )));
    }
    if content.height >= 3 {
        lines.push(Line::from(truncate_to_width("[?] Help  [q] Quit", max_w)));
    }
    frame.render_widget(Paragraph::new(lines), content);

    if status.height > 0 {
        let s = truncate_to_width(
            &format!(
                "{} | Vol {}% | [q] Quit",
                state.transport.label(),
                state.volume
            ),
            status.width as usize,
        );
        frame.render_widget(Paragraph::new(Line::from(s)), status);
    }
}

fn render_narrow_nav(state: &AppState, frame: &mut Frame, area: Rect) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let focused = state.modal.is_none() && state.focus == FocusPane::Nav;
    let tag = if focused { "[Nav]" } else { "Nav" };
    let route = state.current_route();
    let text = truncate_to_width(
        &format!(
            "{tag} >{} ({}/{})",
            route.rail_label(),
            state.nav_index() + 1,
            state.routes().count()
        ),
        area.width as usize,
    );
    let style = if focused {
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
    };
    frame.render_widget(Paragraph::new(Line::from(Span::styled(text, style))), area);
}

fn render_rail_nav(state: &AppState, frame: &mut Frame, area: Rect) {
    let focused = state.modal.is_none() && state.focus == FocusPane::Nav;
    let title = if focused { "Nav*" } else { "Nav" };
    let border_style = if focused {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(border_style);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let visible = inner.height as usize;
    let active_idx = state.nav_index();
    let start = if active_idx >= visible {
        active_idx + 1 - visible
    } else {
        0
    };
    let max_w = inner.width as usize;

    let lines: Vec<Line> = state
        .routes()
        .enumerate()
        .skip(start)
        .take(visible)
        .map(|(idx, route)| {
            let selected = idx == active_idx;
            let prefix = if selected { ">" } else { " " };
            let text = truncate_to_width(&format!("{prefix}{}", route.rail_label()), max_w);
            let style = if selected {
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            Line::from(Span::styled(text, style))
        })
        .collect();

    frame.render_widget(Paragraph::new(lines), inner);
}

fn render_content(state: &AppState, frame: &mut Frame, area: Rect) {
    let focused = state.modal.is_none() && state.focus == FocusPane::Content;
    let current = state.current_frame();
    let base_title = match &current.context {
        RouteContext::TopLevel => current.route.title().to_string(),
        RouteContext::ArtistAlbums { artist } => format!("Albums · {artist}"),
        RouteContext::AlbumTracks { album, artist } => format!("{album} · {artist}"),
        RouteContext::GenreTracks { genre } => format!("Genre · {genre}"),
        RouteContext::FolderPath { path, .. } => format!("Folders · {path}"),
        RouteContext::PlaylistEntries { playlist, .. } => format!(
            "Playlist · {}",
            super::layout::sanitize_terminal_text(playlist)
        ),
    };
    let title = if focused {
        format!("{base_title}*")
    } else {
        base_title
    };
    let border_style = if focused {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let block = Block::default()
        .title(truncate_to_width(
            &title,
            area.width.saturating_sub(2) as usize,
        ))
        .borders(Borders::ALL)
        .border_style(border_style);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let max_w = inner.width as usize;
    let max_rows = inner.height as usize;

    let live_search = state.live_browse && current.route == Route::Search;
    match &current.view_state {
        ViewState::Loading { .. } | ViewState::Error { .. } | ViewState::Empty { .. }
            if live_search =>
        {
            let status = match &current.view_state {
                ViewState::Loading { message } => message.as_str(),
                ViewState::Error { reason, .. } => reason.as_str(),
                ViewState::Empty { .. } if state.search_query.trim().is_empty() => {
                    "Type a query to search the catalog"
                }
                ViewState::Empty { .. } if matches!(state.catalog_view(), Some(crate::db::browse::View::Search(q)) if q.fuzzy_scope() == Some(false)) => {
                    "No candidates matched. F3: search all tracks"
                }
                _ => "No matches",
            };
            let lines = [
                search_header(state),
                super::layout::sanitize_terminal_text(status),
            ]
            .map(|line| Line::from(truncate_to_width(&line, max_w)));
            frame.render_widget(Paragraph::new(lines.to_vec()), inner);
            return;
        }
        ViewState::Loading { message } => {
            let lines = vec![
                Line::from(Span::styled(
                    truncate_to_width(&format!("Loading: {message}"), max_w),
                    Style::default().fg(Color::Cyan),
                )),
                Line::from(truncate_to_width("[c] Cancel", max_w)),
            ];
            frame.render_widget(Paragraph::new(lines), inner);
            return;
        }
        ViewState::Error { reason, retry_hint } => {
            let lines = vec![
                Line::from(Span::styled(
                    truncate_to_width(&format!("Error: {reason}"), max_w),
                    Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                )),
                Line::from(truncate_to_width(retry_hint, max_w)),
            ];
            frame.render_widget(Paragraph::new(lines), inner);
            return;
        }
        ViewState::Empty {
            message,
            next_action,
        } => {
            let lines = vec![
                Line::from(truncate_to_width(message, max_w)),
                Line::from(Span::styled(
                    truncate_to_width(next_action, max_w),
                    Style::default().fg(Color::DarkGray),
                )),
            ];
            frame.render_widget(Paragraph::new(lines), inner);
            return;
        }
        ViewState::Ready | ViewState::Offline { .. } => {}
    }

    let mut lines = Vec::new();
    if let ViewState::Offline { reason } = &current.view_state {
        lines.push(Line::from(Span::styled(
            truncate_to_width(&format!("OFFLINE: {reason}"), max_w),
            Style::default().fg(Color::Yellow),
        )));
    }

    let paged = state.live_browse
        && (matches!(
            current.route,
            Route::Queue | Route::Favorites | Route::Playlists
        ) || matches!(current.context, RouteContext::PlaylistEntries { .. }));
    let start = if paged { current.scroll_offset } else { 0 };
    let limit = if paged { max_rows } else { usize::MAX };
    let (header, rows, footer) = build_route_rows(state, max_w, start, limit);
    if let Some(hdr) = header {
        lines.push(Line::from(Span::styled(
            truncate_to_width(&hdr, max_w),
            Style::default().add_modifier(Modifier::BOLD),
        )));
    }

    let reserved = lines.len() + usize::from(footer.is_some());
    let list_budget = max_rows.saturating_sub(reserved);
    let offset = current.scroll_offset - start;

    for (idx, row_text) in rows.into_iter().enumerate().skip(offset).take(list_budget) {
        let selected = idx + start == current.selected;
        let prefix = if selected { "> " } else { "  " };
        let rendered = truncate_to_width(&format!("{prefix}{row_text}"), max_w);
        let style = if selected && focused {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else if selected {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };
        lines.push(Line::from(Span::styled(rendered, style)));
    }

    if let Some(ftr) = footer
        && lines.len() < max_rows
    {
        lines.push(Line::from(Span::styled(
            truncate_to_width(&ftr, max_w),
            Style::default().fg(Color::DarkGray),
        )));
    }

    lines.truncate(max_rows);
    frame.render_widget(Paragraph::new(lines), inner);
}

fn search_header(state: &AppState) -> String {
    let cursor = if state.search_editing { "_" } else { "" };
    let query = super::layout::sanitize_terminal_text(&state.search_query);
    let mode = match state.catalog_view() {
        Some(crate::db::browse::View::Search(q)) => match q.fuzzy_scope() {
            Some(false) => "Fuzzy · candidate-limited",
            Some(true) => "Fuzzy · all tracks",
            None => state.search_mode.label(),
        },
        _ => state.search_mode.label(),
    };
    format!("{mode}   Find: {query}{cursor}")
}

fn build_route_rows(
    state: &AppState,
    max_w: usize,
    start: usize,
    limit: usize,
) -> (Option<String>, Vec<String>, Option<String>) {
    let wide_cols = max_w >= 46;
    let current = state.current_frame();
    if state.live_browse {
        use super::layout::sanitize_terminal_text as clean;
        match current.route {
            Route::Playlists => {
                return (
                    Some("Collections · Entries".into()),
                    state
                        .collections
                        .lists
                        .iter()
                        .skip(start)
                        .take(limit)
                        .map(|p| format!("{} · {}", clean(&p.name), p.entries.len()))
                        .collect(),
                    Some("n: new  e: rename  Del: delete  E: enqueue".into()),
                );
            }
            Route::Favorites => {
                return (
                    Some("Saved tracks · Added".into()),
                    state
                        .collections
                        .favorites
                        .iter()
                        .skip(start)
                        .take(limit)
                        .map(|f| clean(&f.title))
                        .collect(),
                    Some("f: remove  a: add to playlist  e: enqueue".into()),
                );
            }
            _ if matches!(current.context, RouteContext::PlaylistEntries { .. }) => {
                return (
                    Some("Playlist order".into()),
                    state.open_playlist().map_or_else(Vec::new, |p| {
                        p.entries
                            .iter()
                            .skip(start)
                            .take(limit)
                            .map(|e| clean(&e.title))
                            .collect()
                    }),
                    Some("J/K: move  Del: remove  e: enqueue  f: favorite".into()),
                );
            }
            _ => {}
        }
    }

    if let Some(view) = state.catalog_view() {
        let rows = state.catalog_pages.as_ref().map_or_else(Vec::new, |pages| {
            pages
                .current
                .rows
                .iter()
                .map(|row| super::layout::sanitize_terminal_text(&row.label))
                .collect()
        });
        let footer = match view {
            crate::db::browse::View::Search(q) if q.fuzzy_scope() == Some(false) => {
                "[/] Edit   F2: mode   F3: search all tracks"
            }
            crate::db::browse::View::Search(q) if q.fuzzy_scope() == Some(true) => {
                "[/] Edit   F2: mode   F3: return to candidates"
            }
            crate::db::browse::View::Search(_) => "[/] Edit   F2: mode   PgUp/PgDn: browse",
            crate::db::browse::View::Tracks(crate::db::browse::Filter::Album(_), _) => {
                "Disc/track order"
            }
            crate::db::browse::View::Tracks(..) => {
                "Enter: play  e: enqueue  a: playlist  f: favorite  [s] Sort"
            }
            _ => "Enter: open   PgUp/PgDn: browse",
        };
        return (
            Some(if current.route == Route::Search {
                search_header(state)
            } else {
                current.route.title().into()
            }),
            rows,
            Some(footer.into()),
        );
    }

    match (current.route, &current.context) {
        (Route::Library, _) => {
            let hdr = if wide_cols {
                "Roots                     Files      State".to_string()
            } else {
                "Roots".to_string()
            };
            let rows = state
                .roots
                .iter()
                .map(|r| {
                    let st = if r.online { "Online" } else { "Offline" };
                    if wide_cols {
                        format!("{:<24} {:>7}     {}", r.path, r.tracks, st)
                    } else {
                        format!("{} ({st})", r.path)
                    }
                })
                .collect();
            let ftr = "[a] Add  [r] Scan  [c] Cancel  [R] Rebuild  [D] Detach".to_string();
            (Some(hdr), rows, Some(ftr))
        }
        (Route::Tracks, ctx) => {
            let hdr = if wide_cols {
                "Title                     Artist          Time".to_string()
            } else {
                "Title".to_string()
            };
            let rows: Vec<String> = state
                .displayed_tracks()
                .into_iter()
                .map(|t| {
                    format_track_row(
                        t.title.as_str(),
                        t.artist.as_str(),
                        t.duration_sec,
                        wide_cols,
                    )
                })
                .collect();
            let ftr = match ctx {
                RouteContext::AlbumTracks { .. } => {
                    format!("Disc/track order ({} tracks)", rows.len())
                }
                RouteContext::PlaylistEntries { .. } => {
                    format!("Playlist order ({} tracks)", rows.len())
                }
                _ => format!(
                    "{} ({} tracks)     [s] Sort",
                    state.track_sort.label(),
                    rows.len()
                ),
            };
            (Some(hdr), rows, Some(ftr))
        }
        (Route::Artists, _) => {
            let hdr = if wide_cols {
                "Artists                   Albums     Tracks".to_string()
            } else {
                "Artists".to_string()
            };
            let rows = state
                .artists
                .iter()
                .map(|a| {
                    if wide_cols {
                        format!("{:<24} {:>6}     {:>6}", a.name, a.albums, a.tracks)
                    } else {
                        a.name.clone()
                    }
                })
                .collect();
            (
                Some(hdr),
                rows,
                Some("Enter: albums       Back: artists".to_string()),
            )
        }
        (Route::Albums, ctx) => {
            let hdr = if wide_cols {
                "Album                     Album artist".to_string()
            } else {
                "Album".to_string()
            };
            let rows = state
                .albums
                .iter()
                .filter(|a| match ctx {
                    RouteContext::ArtistAlbums { artist } => {
                        a.album_artist == *artist || a.album_artist == "Various Artists"
                    }
                    _ => true,
                })
                .map(|a| {
                    if wide_cols {
                        format!("{:<24} {}", a.title, a.album_artist)
                    } else {
                        a.title.clone()
                    }
                })
                .collect();
            (Some(hdr), rows, Some("Enter: discs and tracks".to_string()))
        }
        (Route::Genres, _) => {
            let hdr = if wide_cols {
                "Genre                     Tracks".to_string()
            } else {
                "Genre".to_string()
            };
            let rows = state
                .genres
                .iter()
                .map(|g| {
                    if wide_cols {
                        format!("{:<24} {:>6}", g.name, g.tracks)
                    } else {
                        g.name.clone()
                    }
                })
                .collect();
            (Some(hdr), rows, Some("Enter: tracks in genre".to_string()))
        }
        (Route::Folders, ctx) => {
            let folder_path = match ctx {
                RouteContext::FolderPath { path, .. } => path.clone(),
                _ => r"D:\Music\Live".to_string(),
            };
            let rows = state
                .folders
                .iter()
                .map(|e| {
                    if e.is_dir {
                        format!("[Dir] {}", e.name)
                    } else {
                        e.name.clone()
                    }
                })
                .collect();
            (Some(folder_path), rows, Some("Back: parent".to_string()))
        }
        (Route::Search, _) => {
            let cursor = if state.search_editing { "_" } else { "" };
            let hdr = format!(
                "Find: {}{}   Mode: {}",
                state.search_query,
                cursor,
                state.search_mode.label()
            );
            let rows = state
                .filtered_search_tracks()
                .into_iter()
                .map(|t| {
                    if wide_cols {
                        format!("{:<22} {}", t.title, t.artist)
                    } else {
                        t.title.clone()
                    }
                })
                .collect();
            (
                Some(hdr),
                rows,
                Some("Tab: results   F2: mode   Esc: leave edit".to_string()),
            )
        }
        (Route::Playing, _) => {
            let hdr = format!(
                "{} / {} / {}",
                state.current_title, state.current_artist, state.current_album
            );
            let progress_slots = 20usize;
            let filled = if state.duration_sec > 0 {
                ((state.position_sec as usize) * progress_slots / (state.duration_sec as usize))
                    .min(progress_slots)
            } else {
                0
            };
            let bar = format!(
                "{} [{}{}] {}",
                format_mmss(state.position_sec),
                "=".repeat(filled),
                ".".repeat(progress_slots.saturating_sub(filled)),
                format_mmss(state.duration_sec)
            );
            if state.live_browse {
                return (
                    Some(hdr),
                    vec![state.signal.clone(), state.active_device.clone(), bar],
                    Some("Left/Right: seek 5s   Space: play/pause   x: stop".into()),
                );
            }
            let rows = vec![
                "FLAC  44.1 kHz  24 bit  stereo".to_string(),
                format!("Shared -> 48 kHz float   {}", state.active_device),
                bar,
            ];
            (
                Some(hdr),
                rows,
                Some("Left/Right: seek 5s   Space: play/pause".to_string()),
            )
        }
        (Route::Queue, _) => {
            let hdr = if state.live_browse {
                format!(
                    "s Shuffle: {}   r Repeat: {}   {}",
                    state.queue_state.shuffle.label(),
                    state.queue_state.repeat.label(),
                    if state.queue_state.pending.is_some() {
                        "Saving…"
                    } else {
                        ""
                    }
                )
            } else if wide_cols {
                "#    Title                     State".to_string()
            } else {
                "#    Title".to_string()
            };
            let rows = state
                .queue
                .iter()
                .enumerate()
                .skip(start)
                .take(limit)
                .map(|(idx, q)| {
                    if state.live_browse {
                        let mark = if Some(q.id) == state.playing_id {
                            state.transport.label()
                        } else {
                            ""
                        };
                        return format!("{:02} {mark} {}", idx + 1, q.title);
                    }
                    if wide_cols {
                        format!("{:02}   {:<24} {}", idx + 1, q.title, q.state)
                    } else {
                        format!("{:02} {}", idx + 1, q.title)
                    }
                })
                .collect();
            (
                Some(hdr),
                rows,
                Some(
                    if state.live_browse {
                        "Enter: play   e: append   K/J: move   Del: remove"
                    } else {
                        "Shift+K/J: move    Del: remove"
                    }
                    .to_string(),
                ),
            )
        }
        (Route::Playlists, _) => {
            let hdr = if wide_cols {
                "Collections               Entries".to_string()
            } else {
                "Collections".to_string()
            };
            let rows = state
                .playlists
                .iter()
                .map(|p| {
                    if wide_cols {
                        format!("{:<24} {:>7}", p.name, p.entries.len())
                    } else {
                        p.name.clone()
                    }
                })
                .collect();
            (
                Some(hdr),
                rows,
                Some("[n] New   [e] Rename   Del: delete".to_string()),
            )
        }
        (Route::Favorites, _) => {
            let hdr = if wide_cols {
                "Saved tracks              Added".to_string()
            } else {
                "Saved tracks".to_string()
            };
            let rows = state
                .favorites
                .iter()
                .map(|f| {
                    if wide_cols {
                        format!("{:<24} {}", f.title, f.added)
                    } else {
                        f.title.clone()
                    }
                })
                .collect();
            (Some(hdr), rows, Some("[f] Remove favorite".to_string()))
        }
        (Route::Recent, _) => {
            let hdr = if wide_cols {
                "Started  Title                 Heard".to_string()
            } else {
                "Title".to_string()
            };
            let rows = state
                .recent
                .iter()
                .map(|r| {
                    if wide_cols {
                        format!(
                            "{:<8} {:<20} {}",
                            r.started,
                            super::layout::sanitize_terminal_text(&r.title),
                            super::layout::sanitize_terminal_text(&r.heard)
                        )
                    } else {
                        super::layout::sanitize_terminal_text(&r.title)
                    }
                })
                .collect();
            (Some(hdr), rows, Some("Enter: play again".to_string()))
        }
        (Route::Equalizer, _) => {
            let hdr = format!("Preset: {}      Preamp: 0 dB", state.eq_preset);
            let rows = state
                .eq_bands
                .iter()
                .map(|b| {
                    format!(
                        "{:<2} {:>5} Hz   Q {:.1}   {:+} dB",
                        b.index,
                        b.hz,
                        f32::from(b.q_tenths) / 10.0,
                        b.gain_db
                    )
                })
                .collect();
            (
                Some(hdr),
                rows,
                Some("Enter: edit band     [p] Presets".to_string()),
            )
        }
        (Route::Spectrum, _) => {
            let hdr = "dBFS  20 Hz                 20 kHz".to_string();
            let rows = vec![
                "-12       ##                      ".to_string(),
                "-48   ########    ####     ##     ".to_string(),
                "L -12.1 dB     R -12.4 dB    Clip: no".to_string(),
            ];
            (
                Some(hdr),
                rows,
                Some("Mock spectrum (interactive in Phase 10)".to_string()),
            )
        }
        (Route::Devices, _) => {
            let hdr = match &state.exclusive_probe {
                Some((id, result))
                    if state
                        .devices
                        .get(current.selected)
                        .is_some_and(|dev| dev.id == *id) =>
                {
                    format!("Exclusive probe: {result}")
                }
                _ => "Mode: Shared       Select endpoint".to_string(),
            };
            let rows = state
                .devices
                .iter()
                .map(|d| {
                    let star = if (state.live_browse && d.id == state.device_id)
                        || (!state.live_browse && d.name == state.active_device)
                    {
                        "* "
                    } else {
                        "  "
                    };
                    format!("{star}{} ({})", d.name, d.status)
                })
                .collect();
            let footer = if state.live_browse {
                "Enter: shared   P: probe exclusive 48k/24 stereo"
            } else {
                "Enter: select endpoint"
            };
            (Some(hdr), rows, Some(footer.to_string()))
        }
        (Route::Settings, _) => {
            let hdr = "Setting               Value".to_string();
            let rows = state
                .settings
                .iter()
                .map(|s| {
                    format!(
                        "{:<20} {}",
                        s.key,
                        super::layout::sanitize_terminal_text(&s.value)
                    )
                })
                .collect();
            (
                Some(hdr),
                rows,
                Some(
                    if state.live_browse {
                        "Enter: change selected setting"
                    } else {
                        "Enter: toggle setting"
                    }
                    .to_string(),
                ),
            )
        }
        (Route::Help, _) => {
            let cursor = if state.help_editing { "_" } else { "" };
            let hdr = format!("Find binding: {}{}", state.help_filter, cursor);
            let rows = state
                .filtered_help_bindings()
                .into_iter()
                .map(|b| format!("{:<18} {} [{}]", b.keys, b.description, b.scope))
                .collect();
            (Some(hdr), rows, Some("Esc: back / close".to_string()))
        }
    }
}

fn format_track_row(title: &str, artist: &str, duration_sec: u32, wide_cols: bool) -> String {
    if wide_cols {
        format!("{:<24} {:<14} {}", title, artist, format_mmss(duration_sec))
    } else {
        title.to_string()
    }
}

fn render_status(state: &AppState, frame: &mut Frame, area: Rect) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let max_w = area.width as usize;
    let focus_label = if state.modal.is_some() {
        "Modal"
    } else {
        match state.focus {
            FocusPane::Nav => "Nav",
            FocusPane::Content => "Content",
        }
    };

    let row1 = if max_w >= 52 {
        format!(
            "{}   {}   {} / {}   Shared   Vol {}%",
            state.transport.label(),
            state.current_title,
            format_mmss(state.position_sec),
            format_mmss(state.duration_sec),
            state.volume
        )
    } else {
        format!(
            "{} {} {}/{} Vol {}%",
            state.transport.label(),
            truncate_to_width(&state.current_title, max_w.saturating_sub(24).max(4)),
            format_mmss(state.position_sec),
            format_mmss(state.duration_sec),
            state.volume
        )
    };
    let mut lines = vec![Line::from(truncate_to_width(&row1, max_w))];

    if area.height >= 2 {
        let notice = state
            .status_notice
            .as_deref()
            .unwrap_or("[?] Help  [/] Search  [q] Quit");
        let row2 = format!(
            "Focus:{focus_label}  Route:{}  {notice}",
            state.current_route().rail_label()
        );
        lines.push(Line::from(truncate_to_width(&row2, max_w)));
    }

    frame.render_widget(Paragraph::new(lines), area);
}

fn render_modal(modal: &ModalState, frame: &mut Frame, area: Rect) {
    frame.render_widget(Clear, area);
    let block = Block::default()
        .title(truncate_to_width(
            &modal.title,
            area.width.saturating_sub(2) as usize,
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Yellow));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let max_w = inner.width as usize;
    let mut lines = vec![Line::from(truncate_to_width(&modal.prompt, max_w))];
    if inner.height >= 2 {
        lines.push(Line::from(truncate_to_width(
            &format!("> {}_", modal.input),
            max_w,
        )));
    }
    if inner.height >= 3 {
        let hint = if modal.default_cancel {
            "[Esc] Cancel (default)   [Enter] Confirm"
        } else {
            "[Enter] Confirm   [Esc] Cancel"
        };
        lines.push(Line::from(truncate_to_width(hint, max_w)));
    }
    frame.render_widget(Paragraph::new(lines), inner);
}
