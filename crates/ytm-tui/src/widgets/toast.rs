//! Overlays: toasts above playback, modals centered.

use crate::{
    app::{AppState, ToastKind},
    theme::Theme,
    util::text::{display_width, truncate_to_width},
};
use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Style},
    text::{Line, Span},
    widgets::{Clear, Paragraph},
};

/// At most this many toasts on screen; a burst of failures must not bury the
/// pane it is describing.
const MAX_VISIBLE: usize = 3;
/// Leave a margin so a toast never sits flush against the frame edge.
const MARGIN: u16 = 1;

/// A rect of `pct_x`% x `pct_y`% centered in `area`, never larger than it.
pub fn centered_rect(pct_x: u16, pct_y: u16, area: Rect) -> Rect {
    let h = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - pct_y) / 2),
            Constraint::Percentage(pct_y),
            Constraint::Percentage((100 - pct_y) / 2),
        ])
        .split(area);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - pct_x) / 2),
            Constraint::Percentage(pct_x),
            Constraint::Percentage((100 - pct_x) / 2),
        ])
        .split(h[1])[1]
}

/// A compact, opaque stack at the foot of the main list. Severity is readable
/// without color and each message is clipped by display width.
pub fn draw(f: &mut Frame, area: Rect, s: &AppState, t: &Theme) {
    let available = area.width.saturating_sub(MARGIN * 2).min(78) as usize;
    if available == 0 || area.height <= MARGIN {
        return;
    }
    for (i, toast) in s.toasts.iter().rev().take(MAX_VISIBLE).enumerate() {
        if i as u16 + MARGIN >= area.height {
            break;
        }
        let (badge, color) = match toast.kind {
            ToastKind::Error => (" ! Error ", t.error),
            ToastKind::Success => (" ✓ Done ", t.success),
            ToastKind::Info => (" i ", t.accent),
        };
        let badge = if available < 22 { "" } else { badge };
        let pad = if available > 4 { " " } else { "" };
        let max_text = available - display_width(badge) - 2 * pad.len();
        let text = truncate_to_width(&toast.text.replace(['\n', '\r', '\t'], " "), max_text);
        let width = (display_width(badge) + display_width(&text) + pad.len() * 2) as u16;
        let rect = Rect::new(
            area.x + (area.width - width) / 2,
            area.bottom() - 1 - MARGIN - i as u16,
            width,
            1,
        );
        let ink = if t.is_light() {
            Color::White
        } else {
            Color::Rgb(16, 17, 22)
        };
        let line = Line::from(vec![
            Span::styled(badge, Style::default().bg(color).fg(ink).bold()),
            Span::styled(
                format!("{pad}{text}{pad}"),
                Style::default().bg(t.bg_sel).fg(t.fg_bright).bold(),
            ),
        ]);
        f.render_widget(Clear, rect);
        f.render_widget(line, rect);
    }
}

/// The activity indicator, top-right of the pane it belongs to (FR-U4). The frame
/// index comes from `elapsed_ms` rather than a stored `ThrobberState`, so rendering
/// stays a pure function of `AppState` and is reproducible in a test.
pub fn draw_spinner(f: &mut Frame, area: Rect, s: &AppState, t: &Theme) {
    if !s.loading || area.width == 0 || area.height == 0 {
        return;
    }
    let style = if t.bg != Color::Reset {
        Style::default().fg(t.accent).bg(t.bg)
    } else {
        Style::default().fg(t.accent)
    };
    let throbber = throbber_widgets_tui::Throbber::default().throbber_style(style);
    let mut state = throbber_widgets_tui::ThrobberState::default();
    // A zero step randomizes this widget. Use positive frame indices instead.
    state.calc_step(1 + ((s.elapsed_ms / 100) % 120) as i8);
    let mut line = Line::from(throbber.to_symbol_span(&state));
    // An empty list already displays its own loading message.
    if area.width >= 11 && s.list_len() != 0 {
        line.push_span(Span::styled("Loading", style.fg(t.fg_dim)));
    }
    let w = line.width() as u16;
    let rect = Rect {
        x: area.right().saturating_sub(w),
        y: area.top(),
        width: w.min(area.width),
        height: 1,
    };
    f.render_widget(Clear, rect);
    f.render_widget(Paragraph::new(line), rect);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        app::{AppState, ToastKind},
        theme::Theme,
        util::text::{display_width, truncate_to_width},
    };
    use ratatui::layout::Rect;

    fn text_of(s: &AppState) -> String {
        use ratatui::{Terminal, backend::TestBackend};
        let mut t = Terminal::new(TestBackend::new(80, 20)).unwrap();
        let theme = Theme::default();
        t.draw(|f| {
            crate::render::render(
                f,
                s,
                &theme,
                &crate::keymap::KeyMap::default(),
                &mut crate::widgets::art::ArtCache::disabled(),
            )
        })
        .unwrap();
        t.backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect()
    }

    #[test]
    fn centered_rect_is_centered_and_correctly_sized() {
        let area = Rect::new(0, 0, 100, 100);
        let r = centered_rect(50, 40, area);
        assert_eq!(r.width, 50);
        assert_eq!(r.height, 40);
        assert_eq!(r.x, 25);
        assert_eq!(r.y, 30);
    }

    #[test]
    fn centered_rect_never_exceeds_a_tiny_area() {
        let area = Rect::new(0, 0, 4, 3);
        let r = centered_rect(90, 90, area);
        assert!(r.width <= 4 && r.height <= 3, "got {r:?}");
    }

    #[test]
    fn switching_lyrics_replaces_the_previous_notice_and_keeps_errors() {
        use crate::event::{AppEvent, InputAction};
        let mut s = AppState::default();
        s.push_toast(ToastKind::Error, "Network timeout", 0);
        for _ in 0..3 {
            s.apply(AppEvent::Input(InputAction::ToggleRomanization));
        }
        let text = text_of(&s);
        assert!(text.contains("Network timeout"));
        assert_eq!(text.matches("Original lyrics").count(), 1);
        assert!(!text.contains("Romanized lyrics"));
    }

    #[test]
    fn notices_stay_inside_the_list_and_leave_the_lyrics_column_clear() {
        use ratatui::{Terminal, backend::TestBackend};
        let mut s = AppState::default();
        s.lyrics.visible = true;
        s.push_toast(ToastKind::Success, "Added to queue", 0);
        let mut terminal = Terminal::new(TestBackend::new(160, 40)).unwrap();
        let frame = terminal
            .draw(|f| {
                crate::render::render(
                    f,
                    &s,
                    &Theme::default(),
                    &crate::keymap::KeyMap::default(),
                    &mut crate::widgets::art::ArtCache::for_test(),
                )
            })
            .unwrap();
        let rows: Vec<String> = frame
            .buffer
            .content()
            .chunks(160)
            .map(|cells| cells.iter().map(|c| c.symbol()).collect())
            .collect();
        let row = rows
            .iter()
            .find(|row| row.contains("Added to queue"))
            .unwrap();
        assert!(
            row.chars()
                .take(120)
                .collect::<String>()
                .contains("Done  Added to queue")
        );
    }

    #[test]
    fn error_toasts_render_their_text() {
        let mut s = AppState::default();
        s.push_toast(ToastKind::Error, "rate limited", 0);
        assert!(text_of(&s).contains("rate limited"));
    }

    #[test]
    fn at_most_three_toasts_are_visible_at_once() {
        // A burst of failures must not paper over the whole pane.
        let mut s = AppState::default();
        for i in 0..6 {
            s.push_toast(ToastKind::Error, &format!("problem {i}"), 0);
        }
        let text = text_of(&s);
        let shown = (0..6)
            .filter(|i| text.contains(&format!("problem {i}")))
            .count();
        assert_eq!(shown, 3, "expected 3 of 6 toasts, saw {shown}");
    }

    #[test]
    fn the_newest_toast_is_the_one_kept() {
        let mut s = AppState::default();
        for i in 0..5 {
            s.push_toast(ToastKind::Error, &format!("problem {i}"), 0);
        }
        let text = text_of(&s);
        assert!(text.contains("problem 4"), "the newest must survive");
        assert!(!text.contains("problem 0"), "the oldest must be dropped");
    }

    #[test]
    fn a_long_toast_is_truncated_rather_than_wrapping_off_screen() {
        let long = "x".repeat(200);
        let fitted = truncate_to_width(&long, 40);
        assert!(display_width(&fitted) <= 40);
    }

    #[test]
    fn a_long_toast_does_not_push_the_frame_wider_than_the_terminal() {
        let mut s = AppState::default();
        s.push_toast(ToastKind::Error, &"x".repeat(300), 0);
        // 80x20 = 1600 cells. Overflowing layout math would panic or clip.
        assert_eq!(text_of(&s).chars().count(), 1600);
    }

    #[test]
    fn no_toasts_means_nothing_is_drawn_over_the_list() {
        let s = AppState {
            pane: crate::app::Pane::Songs,
            tracks: vec![ytm_core::Track::stub("v1", "Roygbiv")],
            ..Default::default()
        };
        assert!(text_of(&s).contains("Roygbiv"));
    }

    #[test]
    fn the_spinner_shows_only_while_loading() {
        // FR-U4: a fetch in flight must be visible.
        let mut s = AppState {
            pane: crate::app::Pane::Songs,
            tracks: vec![ytm_core::Track::stub("id", "Cached")],
            loading: true,
            ..Default::default()
        };
        let busy = text_of(&s);
        assert!(busy.contains("Loading"));
        s.elapsed_ms = 250;
        assert_ne!(busy, text_of(&s), "spinner must advance between ticks");
        s.loading = false;
        let idle = text_of(&s);
        assert!(!idle.contains("Loading"));
        assert_ne!(busy, idle, "the spinner must change the frame");
    }
}
