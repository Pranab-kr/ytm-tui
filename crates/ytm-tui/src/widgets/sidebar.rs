//! The source list down the left edge. Labels are asserted on by tests and by
//! the user's muscle memory — do not rename them casually.

use crate::{
    app::{AppState, Focus, Pane},
    event::InputAction,
    keymap::KeyMap,
    theme::Theme,
    util::text::pad_to_width,
    widgets::art::ArtCache,
};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Paragraph},
};

/// Display order of the sources, top to bottom.
pub const SOURCES: [(Pane, &str); 8] = [
    (Pane::Home, "Home"),
    (Pane::Playlists, "Playlists"),
    // "Fav" rather than "Songs": the pane is the liked/saved songs, and the old
    // label read as if it listed everything.
    (Pane::Songs, "Fav"),
    (Pane::Albums, "Albums"),
    (Pane::Artists, "Artists"),
    (Pane::Search, "Search"),
    (Pane::Queue, "Queue"),
    (Pane::Downloads, "Downloads"),
];

/// One line of the sidebar as it is drawn: a source, or a blank row separating
/// one group from the next. The renderer and the click handler both walk this, so
/// a click on a spacer selects nothing rather than the pane one row down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarRow {
    /// The nth entry of `SOURCES`.
    Source(usize),
    /// A blank grouping row.
    Spacer,
}

/// The sidebar top to bottom: Home, the library (Playlists/Fav/Albums/Artists),
/// then Search and Queue, each group set apart by a blank row. `Source` indices
/// are into `SOURCES`/`PANE_ORDER`, and the number shown is the jump key.
pub const LAYOUT: [SidebarRow; 10] = [
    SidebarRow::Source(0), // Home
    SidebarRow::Spacer,
    SidebarRow::Source(1), // Playlists
    SidebarRow::Source(2), // Fav
    SidebarRow::Source(3), // Albums
    SidebarRow::Source(4), // Artists
    SidebarRow::Spacer,
    SidebarRow::Source(5), // Search
    SidebarRow::Source(6), // Queue
    SidebarRow::Source(7), // Downloads
];

/// The source index drawn at screen `row`, or `None` for a spacer or a row past
/// the end of the layout. Shared with the click handler so the two cannot
/// disagree about which row is which source.
pub fn source_at_row(row: usize) -> Option<usize> {
    match LAYOUT.get(row)? {
        SidebarRow::Source(i) => Some(*i),
        SidebarRow::Spacer => None,
    }
}

/// Minimum sidebar height that switches from compact rows to the grouped
/// header + section-labelled layout. Standard 24-row terminals have a 19-row
/// body and stay compact; 25+ row terminals get the spacious grouped view.
const SPACIOUS_HEIGHT: u16 = 20;

/// Grouped 1-row-per-tab layout in spacious mode:
/// - row 1: typographic brand (`▂▅█▃▆▂  ytm-tui`)
/// - row 2: subtle rule
/// - row 3: Home
/// - row 5: `Library` section label, rows 6–9: Playlists, Fav, Albums, Artists
/// - row 11: `Player` section label, rows 12–14: Search, Queue, Downloads
const NAV_ROWS: [u16; SOURCES.len()] = [3, 6, 7, 8, 9, 12, 13, 14];
const ICONS_PADDED: [&str; SOURCES.len()] = ["⌂ ", "≡ ", "♡ ", "◎ ", "♫ ", "⌕ ", "≣ ", "↓ "];
const NUMBERS: [&str; SOURCES.len()] = ["1 ", "2 ", "3 ", "4 ", "5 ", "6 ", "7 ", "8 "];

pub fn source_at(row: u16, height: u16) -> Option<usize> {
    if height >= SPACIOUS_HEIGHT {
        NAV_ROWS.iter().position(|&y| y == row)
    } else {
        source_at_row(row as usize)
    }
}

/// The label colour for one source row. A guest cannot enter the account panes,
/// so they read as dimmed rather than selectable; everything else keeps the
/// existing active/inactive contrast.
pub fn source_label_color(
    pane: Pane,
    active: bool,
    s: &AppState,
    t: &Theme,
) -> ratatui::style::Color {
    if s.guest && pane.requires_auth() {
        t.fg_dim
    } else if active {
        t.fg_bright
    } else {
        t.fg
    }
}

pub fn draw(f: &mut Frame, area: Rect, s: &AppState, t: &Theme, km: &KeyMap, _art: &mut ArtCache) {
    if area.is_empty() {
        return;
    }
    let spacious = area.height >= SPACIOUS_HEIGHT;
    let dim = Style::default().fg(t.fg_dim);
    let muted = Style::default().fg(t.divider());
    let accent = Style::default().fg(t.accent).add_modifier(Modifier::BOLD);
    let bright = Style::default()
        .fg(t.fg_bright)
        .add_modifier(Modifier::BOLD);
    f.render_widget(
        Block::default().style(Style::default().bg(t.surface())),
        area,
    );

    let h = area.height as usize;
    let mut lines = vec![Line::default(); h];
    let rule_w = usize::from(area.width.saturating_sub(4));

    if spacious {
        lines[1] = Line::from(vec![
            Span::raw("  "),
            Span::styled("▂▅█", accent),
            Span::styled("▃▆▂", Style::default().fg(t.success)),
            Span::raw("  "),
            Span::styled("ytm-tui", bright),
        ]);
        if rule_w > 0 {
            lines[2] = Line::from(vec![
                Span::raw("  "),
                Span::styled("─".repeat(rule_w), muted),
            ]);
        }
        lines[5] = Line::styled("  LIBRARY", dim);
        lines[11] = Line::styled("  PLAYER", dim);

        // Compact 1-row-per-shortcut footer separated by a subtle rule when there
        // is comfortable breathing room beneath the navigation groups.
        if area.height >= 22 {
            let start = h - 5;
            if start > 15 && rule_w > 0 {
                lines[start - 1] = Line::from(vec![
                    Span::raw("  "),
                    Span::styled("─".repeat(rule_w), muted),
                ]);
            }
            for (n, (action, label)) in [
                (InputAction::OpenFilter, "Filter"),
                (InputAction::CycleTheme, "Theme"),
                (InputAction::ToggleAdaptive, "Colors"),
                (InputAction::OpenHelp, "Help"),
            ]
            .into_iter()
            .enumerate()
            {
                if let Some(key) = km.shortcut(action) {
                    lines[start + n] = Line::from(vec![
                        Span::raw("  "),
                        Span::styled(format!(" {key} "), accent.bg(t.bg_sel)),
                        Span::raw(" "),
                        Span::styled(label, dim),
                    ]);
                }
            }
        }
    }

    let label_w = usize::from(area.width.saturating_sub(6));
    let row_for_source = |i: usize| -> Option<usize> {
        if spacious {
            let y = usize::from(NAV_ROWS[i]);
            (y < h).then_some(y)
        } else {
            LAYOUT
                .iter()
                .position(|slot| *slot == SidebarRow::Source(i))
                .filter(|&y| y < h)
        }
    };

    for (i, &(pane, label)) in SOURCES.iter().enumerate() {
        let Some(y) = row_for_source(i) else {
            continue;
        };
        let active = pane == s.pane;
        let cursor = s.focus == Focus::Sidebar && i == s.sidebar_selected;
        let mut label_style = Style::default().fg(source_label_color(pane, active, s, t));
        if active {
            label_style = label_style.add_modifier(Modifier::BOLD);
        }
        let icon_style = if active || cursor { accent } else { dim };
        let num_style = if active || cursor { accent } else { muted };
        let mut source = Line::from(vec![
            Span::styled(
                if cursor {
                    "▌ "
                } else if active {
                    "▎ "
                } else {
                    "  "
                },
                accent,
            ),
            Span::styled(ICONS_PADDED[i], icon_style),
            Span::styled(pad_to_width(label, label_w), label_style),
            Span::styled(NUMBERS[i], num_style),
        ]);
        if active || cursor {
            source = source.style(Style::default().bg(t.bg_sel));
        }
        lines[y] = source;
    }

    f.render_widget(Paragraph::new(lines), area);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guest_account_source_style_is_dim() {
        let theme = Theme::default();
        let state = AppState {
            guest: true,
            ..Default::default()
        };
        assert_eq!(
            source_label_color(Pane::Playlists, false, &state, &theme),
            theme.fg_dim,
            "an account pane a guest cannot enter reads as dimmed"
        );
        assert_eq!(
            source_label_color(Pane::Search, false, &state, &theme),
            theme.fg,
            "Search stays available to a guest"
        );
    }

    #[test]
    fn signed_in_sources_keep_their_normal_contrast() {
        let theme = Theme::default();
        let state = AppState::default();
        assert_eq!(
            source_label_color(Pane::Playlists, true, &state, &theme),
            theme.fg_bright
        );
        assert_eq!(
            source_label_color(Pane::Playlists, false, &state, &theme),
            theme.fg
        );
    }

    #[test]
    fn the_number_keys_match_the_order_the_sidebar_renders() {
        // `goto_source` indexes PANE_ORDER; this widget renders SOURCES. If the
        // two ever disagree, pressing 3 highlights one row and opens another.
        use crate::app::PANE_ORDER;
        let rendered: Vec<_> = SOURCES.iter().map(|(p, _)| *p).collect();
        assert_eq!(
            rendered,
            PANE_ORDER.to_vec(),
            "sidebar order and PANE_ORDER must stay identical"
        );
    }

    #[test]
    fn the_layout_covers_every_source_exactly_once() {
        // The LAYOUT indices are hand-written, so a source added to SOURCES
        // without a row here would silently vanish from the sidebar, and a
        // duplicated index would draw one twice and shift every click below it.
        let mut seen = vec![0usize; SOURCES.len()];
        for slot in LAYOUT {
            if let SidebarRow::Source(i) = slot {
                assert!(i < SOURCES.len(), "layout points at a missing source {i}");
                seen[i] += 1;
            }
        }
        assert!(
            seen.iter().all(|&c| c == 1),
            "every source must appear exactly once, got {seen:?}"
        );
    }

    #[test]
    fn a_spacer_row_belongs_to_no_source() {
        // The click handler relies on this: a click on the blank gap must select
        // nothing, not the pane that follows it.
        assert_eq!(source_at_row(0), Some(0), "row 0 is Home");
        assert_eq!(source_at_row(1), None, "row 1 is the spacer after Home");
        assert_eq!(source_at_row(2), Some(1), "row 2 is Playlists");
        assert_eq!(source_at_row(99), None, "past the end is nothing");
    }

    #[test]
    fn active_sidebar_row_renders_with_highlighted_background() {
        let state = AppState {
            pane: Pane::Playlists,
            ..Default::default()
        };
        let theme = Theme::preset("tokyonight").unwrap();
        let backend = ratatui::backend::TestBackend::new(20, 10);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        let mut art = ArtCache::disabled();
        terminal
            .draw(|f| draw(f, f.area(), &state, &theme, &KeyMap::default(), &mut art))
            .unwrap();

        let buffer = terminal.backend().buffer();
        // Row 2 in LAYOUT is Playlists (row 0 is Home, row 1 is Spacer, row 2 is Playlists)
        let cell = buffer.cell((2, 2)).unwrap();
        assert_eq!(cell.bg, theme.bg_sel);
    }

    #[test]
    fn spacious_sidebar_maps_every_nav_row_and_keeps_headers_and_gaps_inert() {
        for (i, &y) in NAV_ROWS.iter().enumerate() {
            assert_eq!(source_at(y, 30), Some(i), "row {y} must map to source {i}");
        }
        for inert in [0u16, 1, 2, 4, 5, 10, 11, 15, 20] {
            assert_eq!(
                source_at(inert, 30),
                None,
                "header/divider/label row {inert} must be inert"
            );
        }
    }
}
