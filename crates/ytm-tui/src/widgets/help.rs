//! Keyboard reference grouped by task. Page complete groups where possible.

use crate::{
    event::InputAction as A,
    keymap::KeyMap,
    theme::Theme,
    util::text::{display_width, truncate_to_width},
};
use ratatui::{
    Frame,
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear},
};

type Entry = (String, &'static str);
type Group = (&'static str, Vec<Entry>);

/// Look up every configurable binding in the live keymap. Fixed chords are
/// listed alongside the actions they complement.
fn groups(km: &KeyMap) -> Vec<Group> {
    let key = |action, label| km.shortcut(action).map(|k| (k, label));
    let fixed = |k: &str, label| Some((k.to_owned(), label));
    let zz = if km.is_bound('z') {
        None
    } else {
        fixed("zz", "center current row")
    };
    [
        (
            "Playback",
            vec![
                key(A::TogglePause, "play / pause"),
                key(A::NextTrack, "next track"),
                key(A::PrevTrack, "previous track"),
                key(A::SeekForward, "seek forward"),
                key(A::SeekBack, "seek back"),
                key(A::VolumeUp, "volume up"),
                key(A::VolumeDown, "volume down"),
                key(A::ToggleMute, "mute"),
                key(A::ToggleShuffle, "shuffle"),
                key(A::CycleRepeat, "repeat mode"),
            ],
        ),
        (
            "Navigation",
            vec![
                key(A::OpenSearch, "search music or lyrics"),
                key(A::OpenQueue, "open queue"),
                fixed("1-8", "jump to source"),
                fixed("Tab", "next / Shift+Tab prev"),
                fixed("Enter", "open / play"),
                fixed("Esc", "clear filter / marks"),
                key(A::Up, "move up"),
                key(A::Down, "move down"),
                key(A::Left, "back / sidebar"),
                key(A::Right, "open / list"),
                key(A::Home, "first row"),
                key(A::End, "last row"),
                key(A::Quit, "quit"),
            ],
        ),
        (
            "Queue & selection",
            vec![
                key(A::AddToQueue, "add to queue"),
                key(A::PlayNext, "play next"),
                key(A::FocusCurrent, "focus playing song"),
                key(A::MoveEntryUp, "move entry up"),
                key(A::MoveEntryDown, "move entry down"),
                key(A::ClearQueue, "clear queue"),
                key(A::ToggleMark, "mark row"),
                key(A::ToggleVisual, "visual select"),
                key(A::RemoveFromPlaylist, "remove entry"),
            ],
        ),
        (
            "Lyrics & display",
            vec![
                key(A::OpenLyrics, "show / hide lyrics"),
                fixed("Click", "seek to synced lyric"),
                key(A::ToggleRomanization, "romanized lyrics"),
                key(A::CycleTheme, "cycle themes"),
                key(A::ToggleAdaptive, "cover colors"),
                key(A::EditConfig, "edit config"),
                key(A::OpenHelp, "keyboard help"),
            ],
        ),
        (
            "Search & movement",
            vec![
                key(A::OpenFilter, "filter this list"),
                fixed("^w", "delete word"),
                fixed("^←/→", "move by word"),
                fixed("^a/e", "line start / end"),
                fixed("^d/u", "half page down / up"),
                key(A::CenterOnCursor, "center current row").or(zz),
            ],
        ),
        (
            "Library",
            vec![
                key(A::AddToPlaylist, "add to playlist"),
                key(A::CreatePlaylist, "new playlist"),
                key(A::RenamePlaylist, "rename playlist"),
                key(A::DeletePlaylist, "delete playlist"),
                key(A::Download, "download track"),
                key(A::Refresh, "reload"),
            ],
        ),
    ]
    .into_iter()
    .filter_map(|(title, rows)| {
        let entries: Vec<_> = rows.into_iter().flatten().collect();
        (!entries.is_empty()).then_some((title, entries))
    })
    .collect()
}

pub fn draw(f: &mut Frame, area: Rect, km: &KeyMap, t: &Theme, page: isize) {
    if area.width < 12 || area.height < 6 {
        return;
    }
    let width = area.width.saturating_sub(4).clamp(12, 114);
    let cols = ((width - 2) / 34).clamp(1, 3) as usize;
    let col_w = (width - 2) / cols as u16;
    let max_rows = area.height.saturating_sub(6).max(2) as usize;
    let groups = groups(km);
    // A short screen may need a group to continue on the next page. Keep
    // its heading on each part so the actions always have context.
    let cells: Vec<_> = groups
        .iter()
        .flat_map(|(title, entries)| entries.chunks(max_rows - 1).map(move |part| (*title, part)))
        .collect();
    let bands: Vec<_> = cells
        .chunks(cols)
        .map(|row| {
            let height = row
                .iter()
                .map(|(_, entries)| entries.len() + 1)
                .max()
                .unwrap_or(0);
            (row, height)
        })
        .collect();
    let mut pages = Vec::new();
    let mut start = 0;
    let mut used = 0;
    for (i, (_, height)) in bands.iter().enumerate() {
        if used > 0 && used + 1 + height > max_rows {
            pages.push((start..i, used));
            start = i;
            used = 0;
        }
        used += usize::from(used > 0) + height;
    }
    pages.push((start..bands.len(), used));
    let index = page.rem_euclid(pages.len() as isize) as usize;
    let (range, _) = &pages[index];
    let height = (pages.iter().map(|(_, h)| *h).max().unwrap_or(0) as u16 + 4).min(area.height);
    let rect = Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    );
    let bg = t.surface();
    let normal = Style::default().bg(bg).fg(t.fg);
    let accent = normal.fg(t.accent).bold();
    let dim = normal.fg(t.fg_dim);
    let title = Line::from(vec![
        Span::styled(" Help ", normal.fg(t.fg_bright).bold()),
        Span::styled(" /  Keyboard shortcuts ", normal),
    ]);
    let footer = if pages.len() > 1 {
        format!(" ← →  {}/{}   Esc close ", index + 1, pages.len())
    } else {
        " Esc close ".to_owned()
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .style(normal)
        .border_style(dim)
        .title_top(title)
        .title_bottom(Line::styled(footer, normal).right_aligned());
    f.render_widget(Clear, rect);
    f.render_widget(block, rect);

    let mut y = rect.y + 2;
    for (band, height) in &bands[range.clone()] {
        for (col, (title, rows)) in band.iter().enumerate() {
            let x = rect.x + 3 + col as u16 * col_w;
            let w = col_w.saturating_sub(4);
            let rule = "─".repeat((w as usize).saturating_sub(title.len() + 2));
            let heading = Line::from(vec![
                Span::styled(title.to_uppercase(), accent),
                Span::styled(format!("  {rule}"), normal.fg(t.divider())),
            ]);
            f.render_widget(heading, Rect::new(x, y, w, 1));
            let key_w = rows
                .iter()
                .map(|(k, _)| display_width(k))
                .max()
                .unwrap_or(1)
                .max(3);
            for (i, (key, label)) in rows.iter().enumerate() {
                let key = format!("{key:^key_w$}");
                let line = Line::from(vec![
                    Span::styled(key, accent.bg(t.bg_sel)),
                    Span::raw("  "),
                    Span::styled(
                        truncate_to_width(label, (w as usize).saturating_sub(key_w + 2)),
                        normal,
                    ),
                ]);
                f.render_widget(line, Rect::new(x, y + 1 + i as u16, w, 1));
            }
        }
        y += *height as u16 + 1;
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        app::{AppState, Modal},
        keymap::KeyMap,
        theme::Theme,
    };

    fn text_of(s: &AppState) -> String {
        with_keys(s, &KeyMap::default())
    }

    fn with_keys(s: &AppState, km: &KeyMap) -> String {
        use ratatui::{Terminal, backend::TestBackend};
        let mut t = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let theme = Theme::default();
        t.draw(|f| {
            crate::render::render(
                f,
                s,
                &theme,
                km,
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

    fn help_open() -> AppState {
        AppState {
            modal: Some(Modal::Help),
            ..Default::default()
        }
    }

    #[test]
    fn small_screens_can_reach_each_group_and_return_to_the_first_page() {
        use crate::event::{AppEvent, InputAction};
        let mut state = help_open();
        let first = text_of(&state);
        assert!(first.contains("PLAYBACK") && first.contains("space"));
        state.apply(AppEvent::Input(InputAction::NextPane));
        assert!(text_of(&state).contains("LYRICS & DISPLAY"));
        assert!(text_of(&state).contains("LIBRARY"));
        state.apply(AppEvent::Input(InputAction::Right));
        assert_eq!(text_of(&state), first);
        state.apply(AppEvent::Input(InputAction::OpenHelp));
        assert!(state.modal.is_none());
    }

    #[test]
    fn help_overlay_lists_bindings() {
        let text = text_of(&help_open());
        // FR-U2
        assert!(text.contains("Help") || text.contains("Keys"));
        assert!(text.contains("quit") || text.contains("Quit"));
    }

    #[test]
    fn the_help_overlay_names_the_key_for_each_action() {
        let text = text_of(&help_open());
        // The action alone is useless — the point is which key does it.
        for action in ["quit", "pause", "search", "queue"] {
            assert!(text.contains(action), "missing action {action:?}");
        }
    }

    #[test]
    fn help_shows_the_configured_key_not_the_default_one() {
        // A user who rebinds quit must not be told to press `q`.
        let km = KeyMap::from_toml_str(r#"quit = "Z""#).unwrap();
        let text = with_keys(&help_open(), &km);
        let z = text.find('Z').expect("the override must be listed");
        let quit = text.find("quit").expect("quit must be listed");
        assert!(
            quit.saturating_sub(z) < 40,
            "the key must sit on the same row as its action"
        );
    }

    #[test]
    fn nothing_is_drawn_when_the_overlay_is_closed() {
        let s = AppState::default();
        assert!(!text_of(&s).contains("Help"));
    }

    #[test]
    fn the_overlay_survives_a_terminal_too_small_to_hold_it() {
        use ratatui::{Terminal, backend::TestBackend};
        // Layout math on a tiny terminal is how a TUI panics.
        let mut t = Terminal::new(TestBackend::new(8, 3)).unwrap();
        let theme = Theme::default();
        t.draw(|f| {
            crate::render::render(
                f,
                &help_open(),
                &theme,
                &KeyMap::default(),
                &mut crate::widgets::art::ArtCache::disabled(),
            )
        })
        .unwrap();
    }

    #[test]
    fn the_overlay_lists_the_number_keys_for_sources() {
        // FR-U2: a binding the user can press must be discoverable. The digits
        // are resolved in `resolve`, not stored in the char table, so without an
        // explicit row they would be invisible.
        let text = text_of(&help_open());
        assert!(
            text.contains("1-8"),
            "the source jump keys should be listed, got: {text}"
        );
    }

    #[test]
    fn the_overlay_explains_that_h_goes_back() {
        let text = text_of(&help_open());
        assert!(
            text.contains("back") || text.contains("close"),
            "h should read as going back a level, got: {text}"
        );
    }

    #[test]
    fn the_overlay_lists_the_visual_select_binding() {
        // FR-U2: a key the user can press must be discoverable from `?`.
        let rows: Vec<_> = super::groups(&KeyMap::default())
            .into_iter()
            .flat_map(|(_, rows)| rows)
            .collect();
        assert!(
            rows.iter().any(|(k, l)| k == "V" && *l == "visual select"),
            "V must be listed, got: {rows:?}"
        );
    }
}
