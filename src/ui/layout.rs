use ratatui::layout::{Constraint, Direction, Layout, Rect};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub const COMPACT_MIN_WIDTH: u16 = 32;
pub const COMPACT_MIN_HEIGHT: u16 = 8;
pub const MEDIUM_MIN_WIDTH: u16 = 60;
pub const WIDE_MIN_WIDTH: u16 = 100;

pub const MEDIUM_RAIL_WIDTH: u16 = 12;
pub const WIDE_RAIL_WIDTH: u16 = 20;
pub const STATUS_ROWS: u16 = 2;
pub const NARROW_NAV_ROWS: u16 = 1;

/// Responsive layout tier per `docs/UI_DESIGN.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutTier {
    /// Below 32x8: minimal title, transport, and resize hint with help/quit still available.
    Compact,
    /// 32..60 columns (height >= 8): one-line navigation selector above content + status line.
    Narrow,
    /// 60..100 columns (height >= 8): 12-column left rail + flexible content + 2-row status footer.
    Medium,
    /// >= 100 columns (height >= 8): 20-column left rail + flexible content + 2-row status footer.
    Wide,
}

/// Computed screen regions for a single frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameRegions {
    pub tier: LayoutTier,
    pub nav: Rect,
    pub content: Rect,
    pub status: Rect,
    pub modal: Option<Rect>,
}

/// Compute the responsive three-region layout and optional centered modal using saturating math.
pub fn compute_layout(area: Rect, has_modal: bool) -> FrameRegions {
    if area.width == 0 || area.height == 0 {
        return FrameRegions {
            tier: LayoutTier::Compact,
            nav: Rect::default(),
            content: Rect::default(),
            status: Rect::default(),
            modal: None,
        };
    }

    if area.width < COMPACT_MIN_WIDTH || area.height < COMPACT_MIN_HEIGHT {
        let status_h = if area.height >= 2 { 1 } else { 0 };
        let content_h = area.height.saturating_sub(status_h);
        let content = Rect {
            x: area.x,
            y: area.y,
            width: area.width,
            height: content_h,
        };
        let status = Rect {
            x: area.x,
            y: area.y.saturating_add(content_h),
            width: area.width,
            height: status_h,
        };
        let modal = if has_modal {
            centered_modal_rect(area)
        } else {
            None
        };
        return FrameRegions {
            tier: LayoutTier::Compact,
            nav: Rect::default(),
            content,
            status,
            modal,
        };
    }

    let status_h = STATUS_ROWS.min(area.height.saturating_sub(1));
    let main_and_status = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(status_h)])
        .split(area);
    let main_area = main_and_status[0];
    let status = main_and_status[1];

    let (tier, nav, content) = if area.width < MEDIUM_MIN_WIDTH {
        let parts = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(NARROW_NAV_ROWS), Constraint::Min(1)])
            .split(main_area);
        (LayoutTier::Narrow, parts[0], parts[1])
    } else if area.width < WIDE_MIN_WIDTH {
        let rail_w = MEDIUM_RAIL_WIDTH.min(main_area.width.saturating_sub(1));
        let parts = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(rail_w), Constraint::Min(1)])
            .split(main_area);
        (LayoutTier::Medium, parts[0], parts[1])
    } else {
        let rail_w = WIDE_RAIL_WIDTH.min(main_area.width.saturating_sub(1));
        let parts = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(rail_w), Constraint::Min(1)])
            .split(main_area);
        (LayoutTier::Wide, parts[0], parts[1])
    };

    let modal = if has_modal {
        centered_modal_rect(area)
    } else {
        None
    };

    FrameRegions {
        tier,
        nav,
        content,
        status,
        modal,
    }
}

fn centered_modal_rect(area: Rect) -> Option<Rect> {
    if area.width < 12 || area.height < 5 {
        return None;
    }
    let width = area.width.saturating_sub(4).clamp(12, 64).min(area.width);
    let height = area.height.saturating_sub(2).clamp(5, 11).min(area.height);
    let x = area.x.saturating_add(area.width.saturating_sub(width) / 2);
    let y = area
        .y
        .saturating_add(area.height.saturating_sub(height) / 2);
    Some(Rect {
        x,
        y,
        width,
        height,
    })
}

/// Strip ANSI escape sequences (CSI, OSC, and 2-byte ESC sequences) and all C0/C1 control
/// characters so pasted or untrusted text cannot corrupt terminal output or layout.
pub fn sanitize_terminal_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.peek().copied() {
                // CSI sequence: ESC [ <params/intermediates> <final byte 0x40..=0x7E>
                Some('[') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
                // OSC sequence: ESC ] ... (BEL or ST `ESC \`)
                Some(']') => {
                    chars.next();
                    while let Some(next) = chars.next() {
                        if next == '\x07' {
                            break;
                        }
                        if next == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                // Other 2-byte ESC sequence: consume the following byte if present.
                Some(_) => {
                    chars.next();
                }
                None => {}
            }
            continue;
        }

        if ch.is_control() {
            continue;
        }

        out.push(ch);
    }

    out
}

/// Sanitize and truncate text at Unicode grapheme cluster boundaries so rendered output
/// never exceeds `max_width` terminal cells or splits combining marks.
pub fn truncate_to_width(input: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    let clean = sanitize_terminal_text(input);
    let mut out = String::new();
    let mut used = 0usize;

    for grapheme in clean.graphemes(true) {
        let w = UnicodeWidthStr::width(grapheme);
        if used.saturating_add(w) > max_width {
            break;
        }
        out.push_str(grapheme);
        used = used.saturating_add(w);
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_handles_zero_and_tiny_dimensions_without_panic() {
        for (w, h) in [(0, 0), (0, 24), (80, 0), (1, 1), (10, 4), (31, 7)] {
            let regions = compute_layout(Rect::new(0, 0, w, h), true);
            assert_eq!(regions.tier, LayoutTier::Compact, "size {w}x{h}");
            assert_eq!(regions.nav, Rect::default());
        }
    }

    #[test]
    fn layout_switches_tiers_at_documented_breakpoints() {
        let narrow = compute_layout(Rect::new(0, 0, 40, 12), false);
        assert_eq!(narrow.tier, LayoutTier::Narrow);
        assert_eq!(narrow.nav.height, NARROW_NAV_ROWS);
        assert_eq!(narrow.nav.width, 40);
        assert_eq!(narrow.status.height, STATUS_ROWS);
        assert_eq!(narrow.content.height, 12 - NARROW_NAV_ROWS - STATUS_ROWS);

        let medium = compute_layout(Rect::new(0, 0, 80, 24), false);
        assert_eq!(medium.tier, LayoutTier::Medium);
        assert_eq!(medium.nav.width, MEDIUM_RAIL_WIDTH);
        assert_eq!(medium.content.width, 80 - MEDIUM_RAIL_WIDTH);
        assert_eq!(medium.status.height, STATUS_ROWS);

        let wide = compute_layout(Rect::new(0, 0, 120, 32), true);
        assert_eq!(wide.tier, LayoutTier::Wide);
        assert_eq!(wide.nav.width, WIDE_RAIL_WIDTH);
        assert_eq!(wide.content.width, 120 - WIDE_RAIL_WIDTH);
        assert_eq!(wide.status.height, STATUS_ROWS);
        assert!(wide.modal.is_some());
    }

    #[test]
    fn sanitize_strips_ansi_csi_osc_and_control_characters() {
        let dirty = "\x1b[31mHello\x1b[0m\r\n\t\x07\x1b]0;WindowTitle\x07เพลง\u{0085}ไทย\x7f";
        assert_eq!(sanitize_terminal_text(dirty), "Helloเพลงไทย");
    }

    #[test]
    fn truncate_preserves_thai_grapheme_clusters() {
        // "กลาง" = ก (1) + ล (1) + า (1) + ง (1) = 4 cells
        // "คืน"  = ค (1) + ื (0, combining) + น (1) = 2 cells
        let text = "เพลงกลางคืน";
        let clipped = truncate_to_width(text, 6);
        assert!(UnicodeWidthStr::width(clipped.as_str()) <= 6);
        assert_eq!(clipped, "เพลงกล");
    }
}
