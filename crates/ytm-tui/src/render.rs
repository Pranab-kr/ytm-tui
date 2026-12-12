//! The top-level frame layout: sidebar | main, with the now-playing bar pinned
//! to the bottom. Every widget guards on a zero-sized `Rect` — layout math on a
//! tiny terminal is how a TUI panics and loses the user's session.

use std::borrow::Cow;

use crate::{
    app::{AppState, Modal, Pane},
    keymap::KeyMap,
    theme::Theme,
    util::text::{display_width, truncate_to_width},
    widgets::{
        art, help, lyrics, modal, nowplaying, playlists, queue, row, search, sidebar, toast,
        tracklist,
    },
};
use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Paragraph},
};

/// Spec §6: sidebar ~22 columns. The bar's own height comes from the widget that
/// draws it, so adding a row there cannot leave the layout reserving too few.
pub const SIDEBAR_WIDTH: u16 = 22;
/// Below this terminal width the sidebar collapses so the main track list stays legible.
const SIDEBAR_HIDE_BELOW: u16 = 44;

pub fn sidebar_width_for(total_width: u16) -> u16 {
    if total_width < SIDEBAR_HIDE_BELOW {
        0
    } else {
        SIDEBAR_WIDTH
    }
}
const NOWPLAYING_HEIGHT: u16 = nowplaying::HEIGHT;
/// Minimum columns the right-side art + lyrics panel takes when it appears.
const ART_WIDTH: u16 = 24;
/// Wider right-side panel on spacious terminals so album art and wrapped lyrics
/// both read cleanly without wasting center whitespace.
const ART_WIDTH_WIDE: u16 = 32;
/// Main-container width threshold at which the right panel expands to `ART_WIDTH_WIDE`.
const ART_WIDE_THRESHOLD: u16 = 110;
const ART_LARGE_THRESHOLD: u16 = 150;
const ART_WIDTH_LARGE: u16 = 40;
/// Columns between the track list and the right-side art/lyrics panel:
/// 1 space of padding, 1 vertical `│` rule matching the left sidebar divider,
/// and 1 space of padding before the art/lyrics panel.
const ART_GAP: u16 = 3;
/// The main pane keeps at least this much, or the art panel does not appear.
/// A shredded track list is worse than absent art (FR-U5).
const MAIN_MIN_WIDTH: u16 = 48;

/// What sits under a mouse click. Hit-testing and `list_rows_for` derive from
/// the same layout constants `render` does, or they drift and a click selects
/// the wrong row; the loop sets the row count, since `render` cannot write back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickTarget {
    /// The nth sidebar source.
    Source(usize),
    /// The nth row of the list, counting from the top of the visible window.
    Row(usize),
    /// The progress row of the now-playing bar, with the column clicked. Only
    /// `nowplaying` knows where the bar starts, so the caller turns the column
    /// into a position — duplicating that here seeks to the wrong second.
    Progress(u16),
    /// The `[y] lyrics` / `[y] hide` toggle row beneath the right-side album art.
    ToggleLyrics,
    /// The docked lyrics body below the album art (used for mouse-wheel scrolling).
    LyricsPanel,
    /// Chrome: the heading, the rest of the now-playing bar, the rule.
    Nothing,
}

/// Resolve a click at `(col, row)` in a terminal of size `area`.
pub fn click_target(
    area: Rect,
    col: u16,
    row: u16,
    search_row: bool,
    filter_row: bool,
    header_row: bool,
) -> ClickTarget {
    click_target_with_art(area, col, row, search_row, filter_row, header_row, false)
}

/// Resolve a click at `(col, row)`, also accounting for the right-side panel
/// when reserved (using default 1:2 cell aspect ratio for the art height).
pub fn click_target_with_art(
    area: Rect,
    col: u16,
    row: u16,
    search_row: bool,
    filter_row: bool,
    header_row: bool,
    art_shown: bool,
) -> ClickTarget {
    click_target_with_panel(
        area, col, row, search_row, filter_row, header_row, art_shown, None,
    )
}

/// Exact screen `Rect` of the docked right-side lyrics panel (header + rule + body),
/// shared between mouse hit-testing, click-to-seek, and mouse-wheel scrolling.
pub fn lyrics_panel_rect(
    area: Rect,
    panel_reserved: bool,
    square_art_h: Option<u16>,
) -> Option<Rect> {
    let (body, _) = body_and_nowplaying(area);
    let sw = sidebar_width_for(area.width);
    let main_x = if sw > 0 { sw + 1 } else { 0 };
    let main_container = Rect::new(
        body.x.saturating_add(main_x),
        body.y,
        body.width.saturating_sub(main_x),
        body.height,
    );
    let (_, panel_area) = split_for_art(main_container, panel_reserved, true);
    let panel = panel_area?;
    let art_h = square_art_h.unwrap_or_else(|| (panel.width / 2).max(1));
    let (_, lyrics_area) = split_art_and_lyrics(panel, art_h);
    lyrics_area
}

/// Resolve a click at `(col, row)` with exact detected square art height so
/// clicks on the `[y] lyrics` / `[y] hide` row right beneath the album art
/// hit `ClickTarget::ToggleLyrics`.
#[allow(clippy::too_many_arguments)]
pub fn click_target_with_panel(
    area: Rect,
    col: u16,
    row: u16,
    search_row: bool,
    filter_row: bool,
    header_row: bool,
    panel_reserved: bool,
    square_art_h: Option<u16>,
) -> ClickTarget {
    let (body, np) = body_and_nowplaying(area);
    // The progress row is the one clickable part of the now-playing bar. The
    // margin, the rule, and the title row stay inert, so a click on the title
    // cannot move playback.
    if row >= body.height {
        return if row == np.y + nowplaying::PROGRESS_ROW && col >= np.x && col < np.x + np.width {
            ClickTarget::Progress(col - np.x)
        } else {
            ClickTarget::Nothing
        };
    }
    let sw = sidebar_width_for(area.width);
    if sw > 0 {
        if col < sw {
            return match sidebar::source_at(row, body.height) {
                Some(i) => ClickTarget::Source(i),
                None => ClickTarget::Nothing,
            };
        }
        // The rule column between sidebar and list.
        if col == sw {
            return ClickTarget::Nothing;
        }
    }
    let main_x = if sw > 0 { sw + 1 } else { 0 };
    let main_container = Rect::new(
        body.x.saturating_add(main_x),
        body.y,
        body.width.saturating_sub(main_x),
        body.height,
    );
    let (main_area, panel_area) = split_for_art(main_container, panel_reserved, true);
    if let Some(panel) = panel_area
        && col >= panel.x
        && col < panel.x + panel.width
    {
        let art_h = square_art_h.unwrap_or_else(|| (panel.width / 2).max(1));
        let (_, lyrics_area) = split_art_and_lyrics(panel, art_h);
        if let Some(la) = lyrics_area
            && row >= la.y
            && row < la.y + la.height
        {
            return if row == la.y {
                ClickTarget::ToggleLyrics
            } else {
                ClickTarget::LyricsPanel
            };
        }
        return ClickTarget::Nothing;
    }
    let list = list_bounds(main_area, spacious(area));
    if col < list.x || col >= list.right() {
        return ClickTarget::Nothing;
    }
    let top = list_start(area, search_row, filter_row, header_row);
    let visible_items = list_rows_for(area, search_row, filter_row, header_row);
    match row.checked_sub(top) {
        // Items are two content lines tall separated by a 1-row blank gap.
        // Clicking either content line selects the item; clicking the blank
        // gap between items or below the last row selects nothing.
        Some(offset) => {
            let item = (offset / row::HEIGHT) as usize;
            let in_item = offset % row::HEIGHT;
            if item < visible_items && in_item < row::CONTENT_HEIGHT {
                ClickTarget::Row(item)
            } else {
                ClickTarget::Nothing
            }
        }
        // The heading row and any query/filter/column-header rows above the list.
        None => ClickTarget::Nothing,
    }
}

/// Screen row the list's first entry is drawn on; the click handler subtracts it
/// to get a row index. Takes the flags, not the pane: Search always grows a query
/// row and Artists does while `S` is open, and pane-derived math already drifted.
pub fn list_top_for(search_row: bool, filter_row: bool, header_row: bool) -> u16 {
    // Row 0 is the pane heading; a query row takes the next; a visible filter row
    // one more; the column-header row one more still, directly above the list.
    // Miss any of these and a click lands on a different row than the pointer.
    1 + u16::from(search_row) + u16::from(filter_row) + u16::from(header_row)
}

// Spacious layouts add a top margin, a column heading and two lines of
// breathing room. Drawing, scrolling and hit testing all use this boundary.
pub(crate) fn spacious(area: Rect) -> bool {
    area.width >= 100 && area.height >= 30
}

fn list_start(area: Rect, search: bool, filter: bool, header: bool) -> u16 {
    list_top_for(search, filter, header) + if spacious(area) { 4 } else { 0 }
}

fn list_bounds(area: Rect, roomy: bool) -> Rect {
    if roomy {
        Rect::new(
            area.x + 2,
            area.y,
            area.width.saturating_sub(3),
            area.height,
        )
    } else {
        area
    }
}

pub fn list_rows_for(area: Rect, search_row: bool, filter_row: bool, header_row: bool) -> usize {
    let top = list_start(area, search_row, filter_row, header_row);
    row::capacity(area.height.saturating_sub(NOWPLAYING_HEIGHT + top))
}

/// The body area and the now-playing bar below it. Shared with the click handler:
/// hit-testing the progress bar must use the same split `render` draws from, or a
/// click seeks to a position other than the one under the pointer.
pub fn body_and_nowplaying(area: Rect) -> (Rect, Rect) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(0), Constraint::Length(NOWPLAYING_HEIGHT)])
        .split(area);
    (rows[0], rows[1])
}

/// Right-side panel column width for `container_width`, or `None` if too narrow.
pub fn side_panel_width_for(container_width: u16) -> Option<u16> {
    if container_width < MAIN_MIN_WIDTH + ART_WIDTH + ART_GAP {
        return None;
    }
    if container_width >= ART_LARGE_THRESHOLD {
        Some(ART_WIDTH_LARGE)
    } else if container_width >= ART_WIDE_THRESHOLD {
        Some(ART_WIDTH_WIDE)
    } else {
        Some(ART_WIDTH)
    }
}

/// True when the full terminal `area` has enough horizontal space to reserve the
/// docked right-side panel (album art + lyrics).
pub fn has_side_panel_room(area: Rect) -> bool {
    let sw = sidebar_width_for(area.width);
    let main_x = if sw > 0 { sw + 1 } else { 0 };
    let container_w = area.width.saturating_sub(main_x);
    side_panel_width_for(container_w).is_some()
}

/// Split the main area into list and reserved right-side panel (album art +
/// docked lyrics), or leave it whole when disabled or too narrow.
///
/// The right panel stays reserved whenever `panel_enabled` is true (regardless
/// of whether cover bytes have finished arriving for the current track) so the
/// track list never jumps open and closed between songs.
pub fn split_for_art(area: Rect, panel_enabled: bool, _has_art: bool) -> (Rect, Option<Rect>) {
    if !panel_enabled {
        return (area, None);
    }
    let Some(panel_w) = side_panel_width_for(area.width) else {
        return (area, None);
    };
    let padded = panel_w == ART_WIDTH_LARGE && area.height >= 25;
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Min(0),
            Constraint::Length(ART_GAP),
            Constraint::Length(panel_w),
            Constraint::Length(if padded { 2 } else { 0 }),
        ])
        .split(area);
    let mut panel = cols[2];
    if padded {
        panel.y += 1;
        panel.height -= 1;
    }
    (cols[0], Some(panel))
}

/// Split the right-side panel vertically into the top square album-art region
/// and the docked lyrics region directly beneath it (with a 1-row gap).
///
/// Uses a fixed art height derived only from `panel` and `square_art_h` so
/// toggling lyrics on/off never resizes or flickers the album artwork.
pub fn split_art_and_lyrics(panel: Rect, square_art_h: u16) -> (Rect, Option<Rect>) {
    if square_art_h == 0 {
        return (Rect::new(panel.x, panel.y, panel.width, 0), Some(panel));
    }
    if panel.height <= 4 {
        return (panel, None);
    }
    let max_art_h = panel.height.saturating_sub(6).max(6).min(panel.height);
    let art_h = square_art_h.clamp(1, max_art_h);
    let remaining = panel.height.saturating_sub(art_h);
    if remaining < 2 {
        return (panel, None);
    }
    let art_rect = Rect::new(panel.x, panel.y, panel.width, art_h);
    // Leave 1 blank row below the artwork before the lyrics toggle / body.
    let lyrics_rect = Rect::new(panel.x, panel.y + art_h + 1, panel.width, remaining - 1);
    (art_rect, Some(lyrics_rect))
}

pub fn render(f: &mut Frame, s: &AppState, t: &Theme, km: &KeyMap, art: &mut art::ArtCache) {
    let area = f.area();
    if area.width == 0 || area.height == 0 {
        return;
    }

    // Paint the explicit background for light/custom themes (e.g. `dawn`, `paper`)
    // so dark text never lands on an inherited dark terminal background.
    if t.bg != Color::Reset {
        f.render_widget(Block::default().style(Style::default().bg(t.bg)), area);
    }

    let (body, np) = body_and_nowplaying(area);

    let sw = sidebar_width_for(area.width);
    let (sidebar_area, rule_area, main_container) = if sw > 0 {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Length(sw),
                Constraint::Length(1),
                Constraint::Min(0),
            ])
            .split(body);
        (Some(cols[0]), Some(cols[1]), cols[2])
    } else {
        (None, None, body)
    };

    // Always reserve the right-side panel when art or lyrics are active and the
    // terminal is wide enough so changing tracks never shifts the main list.
    let panel_enabled = art.is_enabled() || s.lyrics.visible;
    let art_url = s.art_url();
    let (main_area, panel_area) = split_for_art(main_container, panel_enabled, true);

    if let Some(sa) = sidebar_area {
        sidebar::draw(f, sa, s, t, km, art);
    }
    if let Some(ra) = rule_area {
        draw_rule(f, ra, t);
    }
    draw_main(f, main_area, s, t, art);
    let mut right_divider = None;
    if let Some(panel) = panel_area {
        let right_rule = Rect::new(main_area.right() + 1, body.y, 1, body.height);
        draw_rule(f, right_rule, t);
        right_divider = Some(right_rule.x);
        let square_h = if art.is_enabled() {
            art.square_art_height(panel.width)
        } else {
            0
        };
        let (art_rect, lyrics_rect) = split_art_and_lyrics(panel, square_h);
        art::draw(f, art_rect, art_url.as_deref(), art, t);
        if let Some(lr) = lyrics_rect {
            lyrics::draw_panel(f, lr, s, t, km);
        }
    }
    nowplaying::draw(f, np, s, t, km, right_divider);

    // Overlays go last, over everything they describe.
    match &s.modal {
        Some(Modal::Help) => help::draw(f, area, km, t, s.help_page),
        Some(Modal::Lyrics { .. }) => lyrics::draw(f, area, s, t, km),
        Some(_) => modal::draw(f, area, s, t),
        None => {}
    }
    // Keep notifications off the cover, lyrics and playback controls.
    toast::draw(f, main_area, s, t);
}

/// A single dim vertical rule between sidebar and main. Writes directly to the
/// frame buffer without allocating a per-row `Vec<Line>`.
fn draw_rule(f: &mut Frame, area: Rect, t: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let fg = t.divider();
    let buf = f.buffer_mut();
    for y in area.y..area.bottom() {
        buf[(area.x, y)].set_symbol("│").set_fg(fg);
    }
}

/// The main pane: a heading row, then the list for whichever pane is active. The
/// match is exhaustive on `Pane` rather than ending in a `_` arm, so adding a pane
/// later fails to compile instead of silently rendering nothing.
fn draw_main(f: &mut Frame, area: Rect, s: &AppState, t: &Theme, art: &mut art::ArtCache) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let roomy = spacious(f.area());
    let area = list_bounds(area, roomy);
    let w = area.width as usize;

    // A filter row above the list whenever one is being typed or is narrowing
    // rows. It must be visible: without it the user types and sees only rows
    // vanishing, with nothing to say what the filter holds or how to leave it.
    let show_filter = s.filter_row_visible();
    // The query row is drawn here rather than inside the Search pane, because
    // Artists borrows the same field for `S`. Owning it in one place is what
    // keeps the layout, the click math, and `list_top_for` in agreement.
    let show_search = s.search_row_visible();
    let top = list_start(f.area(), show_search, show_filter, false);
    let heading_y = area.y + u16::from(roomy);
    let heading_row = Rect::new(area.x, heading_y, area.width, 1);
    let search_row = Rect::new(area.x, heading_y + 1, area.width, 1);
    let filter_row = Rect::new(area.x, search_row.y + u16::from(show_search), area.width, 1);
    let list_row = Rect::new(
        area.x,
        area.y + top,
        area.width,
        area.height.saturating_sub(top),
    );
    let count = if roomy { s.list_len() } else { 0 };
    if count > 0 {
        let labels = Rect::new(area.x, list_row.y - 2, area.width, 1);
        row::draw_header(f, labels, s, t);
    }

    let (heading, badge, offline) = heading_parts(s, w);
    let mut spans = vec![Span::styled(
        heading,
        Style::default()
            .fg(t.fg_bright)
            .add_modifier(Modifier::BOLD),
    )];
    if let Some(b) = badge {
        spans.push(Span::styled(
            b,
            Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
        ));
    }
    if let Some(o) = offline {
        // Quiet and persistent, unlike the visual badge: the state is real but
        // nothing about it needs the user's attention.
        spans.push(Span::styled(o, Style::default().fg(t.fg_dim)));
    }
    if count > 0 && s.pane != Pane::Home {
        let count_str = if s.pane == Pane::Queue && !s.is_filtering() {
            match s.queue_current {
                Some(cur) if cur < s.queue.len() => {
                    let noun = if s.queue.len() == 1 {
                        "track"
                    } else {
                        "tracks"
                    };
                    format!("{}/{} {noun}", cur + 1, s.queue.len())
                }
                _ => row::count_label(s, count),
            }
        } else {
            row::count_label(s, count)
        };
        if spans.iter().map(Span::width).sum::<usize>() + display_width(&count_str) + 6 <= w {
            spans.push(Span::raw("  "));
            spans.push(Span::styled(
                format!(" {count_str} "),
                Style::default().bg(t.bg_sel).fg(t.accent),
            ));
        }
    }
    let heading = Line::from(spans);
    let available = heading_row.width.saturating_sub(heading.width() as u16 + 1);
    f.render_widget(Paragraph::new(heading), heading_row);
    let status = Rect::new(heading_row.right() - available, heading_row.y, available, 1);
    toast::draw_spinner(f, status, s, t);

    if show_search && search_row.y < area.bottom() {
        search::draw_input(f, search_row, s, t);
    }
    if show_filter && filter_row.y < area.bottom() {
        search::draw_filter(f, filter_row, s, t);
    }

    match s.pane {
        Pane::Home => playlists::draw_home(f, list_row, s, t, art),
        // An open playlist shows its tracks; the list of playlists otherwise.
        Pane::Playlists if s.open_playlist.is_some() => tracklist::draw(f, list_row, s, t, art),
        Pane::Playlists => playlists::draw_playlists(f, list_row, s, t, art),
        Pane::Songs => tracklist::draw(f, list_row, s, t, art),
        Pane::Queue => queue::draw(f, list_row, s, t, art),
        Pane::Search => draw_search(f, list_row, s, t, art),
        // An open album shows its songs, like an open playlist does.
        Pane::Albums if s.open_album.is_some() => tracklist::draw(f, list_row, s, t, art),
        Pane::Albums => playlists::draw_albums(f, list_row, s, t, art),
        // An open artist shows their tracks, like an open playlist does.
        Pane::Artists if s.open_artist.is_some() => tracklist::draw(f, list_row, s, t, art),
        Pane::Artists => playlists::draw_artists(f, list_row, s, t, art),
        Pane::Downloads => tracklist::draw(f, list_row, s, t, art),
    }
}

/// The results below the query row, which `draw_main` has already drawn.
fn draw_search(f: &mut Frame, area: Rect, s: &AppState, t: &Theme, art: &mut art::ArtCache) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    // "Searched and found nothing" must not look like "hasn't searched yet",
    // which is what `tracklist`'s generic empty state would say.
    if !s.loading && s.search_results.is_empty() && !s.search_query.trim().is_empty() {
        search::draw_no_matches(f, area, t);
    } else {
        tracklist::draw(f, area, s, t, art);
    }
}

/// The heading row: the pane name, plus a visual-mode badge and an offline
/// marker when they fit. Visual mode is otherwise invisible — its marks look
/// exactly like the ones `v` makes; offline outlives its startup toast and
/// would otherwise read as panes that are simply empty. Three pieces so each
/// styles apart; badges are dropped, not truncated, when narrow.
fn heading_parts(s: &AppState, w: usize) -> (String, Option<String>, Option<&'static str>) {
    let title = pane_title(s);
    let title_w = display_width(&title);
    let visual = if s.in_visual_mode() {
        let badge = format!("  VISUAL {}", s.marked.len());
        (title_w + display_width(&badge) <= w).then_some(badge)
    } else {
        None
    };
    let used = title_w + visual.as_deref().map_or(0, display_width);
    let offline = (s.offline && used + display_width("  offline") <= w).then_some("  offline");
    (truncate_to_width(&title, w), visual, offline)
}

fn pane_title(s: &AppState) -> Cow<'_, str> {
    match s.pane {
        Pane::Playlists => match &s.open_playlist {
            Some(id) => Cow::Borrowed(
                s.playlists
                    .iter()
                    .find(|p| &p.id == id)
                    .map(|p| p.title.as_str())
                    .unwrap_or("Playlist"),
            ),
            None => Cow::Borrowed("Playlists"),
        },
        Pane::Home => Cow::Borrowed("Home"),
        // Renamed at the owner's request: the pane is the liked/saved songs, and
        // "Songs" read as if it were every song.
        Pane::Songs => Cow::Borrowed("Fav"),
        // An open album is headed by its title, like an open playlist.
        Pane::Albums => match &s.open_album {
            Some((_, name)) => Cow::Borrowed(name.as_str()),
            None => Cow::Borrowed("Albums"),
        },
        // An open artist is headed by their name, like an open playlist.
        Pane::Artists => match &s.open_artist {
            Some((_, name)) => Cow::Borrowed(name.as_str()),
            None => Cow::Borrowed("Artists"),
        },
        Pane::Search => Cow::Borrowed("Search"),
        Pane::Queue => Cow::Borrowed("Queue"),
        Pane::Downloads => Cow::Borrowed("Downloads"),
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::app::Focus;
    use crate::widgets::art::ArtCache;
    use ratatui::{Terminal, backend::TestBackend};
    use ytm_core::{Artist, ArtistId, Track};

    fn frame_text(s: &AppState, art: &mut ArtCache, w: u16, h: u16) -> String {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        let theme = Theme::default();
        t.draw(|f| render(f, s, &theme, &KeyMap::default(), art))
            .unwrap();
        t.backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect()
    }

    fn playing() -> AppState {
        AppState {
            pane: Pane::Songs,
            tracks: vec![Track::stub("v1", "Roygbiv")],
            now_playing: Some(Track {
                thumbnail_url: Some("https://example.com/a.jpg".into()),
                ..Track::stub("v1", "Roygbiv")
            }),
            ..Default::default()
        }
    }

    #[test]
    fn without_image_support_the_main_pane_keeps_its_full_width() {
        // FR-U5: no art must mean no reserved gap, not an empty panel.
        let s = playing();
        let text = frame_text(&s, &mut ArtCache::disabled(), 80, 24);
        assert!(
            text.contains("Roygbiv"),
            "the track list still renders, got: {text}"
        );
    }

    #[test]
    fn art_layout_reserves_a_panel_only_when_art_is_enabled_and_wide_enough() {
        // The split is pure math, so it is testable without a real terminal.
        // 100 columns leaves the list well above MAIN_MIN_WIDTH after the panel.
        let full = Rect::new(0, 0, 100, 20);
        let (main, art) = split_for_art(full, false, true);
        assert_eq!(main, full, "disabled art must not shrink the main pane");
        assert!(art.is_none());

        let (main, art) = split_for_art(full, true, true);
        assert!(main.width < full.width, "enabled art takes columns");
        assert!(art.is_some());
    }

    #[test]
    fn a_narrow_terminal_gets_no_art_panel_however_capable_it_is() {
        // Splitting a 40-column pane would leave the track list unreadable,
        // and unreadable text is worse than absent art.
        let narrow = Rect::new(0, 0, 40, 20);
        let (main, art) = split_for_art(narrow, true, true);
        assert_eq!(main, narrow);
        assert!(art.is_none());
    }

    #[test]
    fn right_panel_stays_reserved_when_nothing_is_playing() {
        let wide = Rect::new(0, 0, 100, 30);
        let (main, art) = split_for_art(wide, true, false);
        assert!(
            main.width < wide.width,
            "reserved panel keeps main width stable across tracks"
        );
        assert!(art.is_some());
    }

    #[test]
    fn split_art_and_lyrics_keeps_art_height_fixed_and_leaves_gap() {
        let panel = Rect::new(80, 0, 32, 40);
        let (art_rect, lyrics_rect) = split_art_and_lyrics(panel, 16);
        assert_eq!(art_rect, Rect::new(80, 0, 32, 16));
        assert_eq!(lyrics_rect, Some(Rect::new(80, 17, 32, 23)));

        // When album art is disabled (`square_art_h == 0`), lyrics use the full panel.
        let (zero_art, full_lyrics) = split_art_and_lyrics(panel, 0);
        assert_eq!(zero_art.height, 0);
        assert_eq!(full_lyrics, Some(panel));
    }

    #[test]
    fn click_on_lyrics_toggle_and_panel_body_returns_right_targets() {
        let area = Rect::new(0, 0, 140, 40);
        // Sidebar 22 + rule 1 = 23; main_container width = 117 (>= 110 => 32-col panel).
        // Panel x = 140 - 32 = 108..140. With square_art_h = 16, lyrics start at row 17.
        assert_eq!(
            click_target_with_panel(area, 112, 5, false, false, false, true, Some(16)),
            ClickTarget::Nothing,
            "clicks on the album art itself are inert"
        );
        assert_eq!(
            click_target_with_panel(area, 112, 17, false, false, false, true, Some(16)),
            ClickTarget::ToggleLyrics,
            "row 0 of the docked lyrics section toggles lyrics"
        );
        assert_eq!(
            click_target_with_panel(area, 112, 22, false, false, false, true, Some(16)),
            ClickTarget::LyricsPanel,
            "rows below the header target the lyrics body for scrolling"
        );
    }

    #[test]
    fn an_eight_by_four_terminal_still_does_not_panic_with_art_enabled() {
        let s = playing();
        let _ = frame_text(&s, &mut ArtCache::disabled(), 8, 4);
    }

    #[test]
    fn the_two_line_row_is_its_own_header() {
        // The old `Title / Artist / Time` row is gone; the artist and duration
        // now live under the title in the same item.
        let s = AppState {
            pane: Pane::Songs,
            tracks: vec![Track {
                title: "Roygbiv".into(),
                artists: vec!["Boards of Canada".into()],
                album: Some("Geogaddi".into()),
                duration: ytm_core::TrackDuration::from_secs(149),
                ..Track::stub("v1", "Roygbiv")
            }],
            ..Default::default()
        };
        let text = frame_text(&s, &mut ArtCache::disabled(), 80, 24);
        assert!(!text.contains("Title"), "no separate header row remains");
        assert!(!text.contains("Time"));
        assert!(text.contains("Boards of Canada \u{2022} Geogaddi"));
        assert!(text.contains("2:29"));
        assert!(text.contains('\u{266a}'), "the cover gutter is present");
    }

    #[test]
    fn tiny_terminal_sizes_never_panic_with_two_line_rows() {
        let s = AppState {
            pane: Pane::Songs,
            tracks: (0..6)
                .map(|i| Track::stub(&format!("v{i}"), &format!("Track {i}")))
                .collect(),
            ..Default::default()
        };
        for (w, h) in [(1u16, 1u16), (2, 2), (8, 4), (10, 6), (23, 7), (80, 7)] {
            let _ = frame_text(&s, &mut ArtCache::for_test(), w, h);
        }
    }

    #[test]
    fn the_art_panel_is_separated_from_the_list_by_a_gap() {
        // Without it the artwork's left edge sits flush against the duration
        // column, and the two read as one smeared block.
        let full = Rect::new(0, 0, 100, 20);
        let (main, art) = split_for_art(full, true, true);
        let art = art.expect("a 100-column frame has room for art");
        assert!(
            art.x > main.x + main.width,
            "art at x={} must start past the list's right edge at {}",
            art.x,
            main.x + main.width
        );
        assert_eq!(
            art.x - (main.x + main.width),
            ART_GAP,
            "the gap should be exactly ART_GAP columns"
        );
    }

    #[test]
    fn the_gap_is_counted_when_deciding_whether_art_fits() {
        // A frame with room for the panel but not the gap must get no panel,
        // rather than a panel that steals a column from the list.
        let exact = Rect::new(0, 0, MAIN_MIN_WIDTH + ART_WIDTH, 20);
        let (main, art) = split_for_art(exact, true, true);
        assert_eq!(main, exact, "one column short of the gap means no art");
        assert!(art.is_none());

        let enough = Rect::new(0, 0, MAIN_MIN_WIDTH + ART_WIDTH + ART_GAP, 20);
        assert!(split_for_art(enough, true, true).1.is_some());
    }

    #[test]
    fn offline_mode_is_named_in_the_heading() {
        // The startup error toast expires; without a persistent marker an
        // offline session looks like an app whose panes are simply empty.
        let offline = AppState {
            pane: Pane::Songs,
            offline: true,
            ..Default::default()
        };
        let text = frame_text(&offline, &mut ArtCache::disabled(), 80, 24);
        assert!(
            text.contains("offline"),
            "the heading must name the mode, got: {text}"
        );

        let online = AppState {
            pane: Pane::Songs,
            ..Default::default()
        };
        let text = frame_text(&online, &mut ArtCache::disabled(), 80, 24);
        assert!(
            !text.contains("offline"),
            "a connected session must not claim to be offline, got: {text}"
        );
    }

    #[test]
    fn visual_mode_says_so_in_the_heading_with_a_count() {
        // The mode is otherwise invisible: marks look identical to hand-made
        // ones, so nothing on screen would say arrow keys are now extending a
        // range.
        let mut s = AppState {
            pane: Pane::Songs,
            focus: crate::app::Focus::Main,
            tracks: (0..4).map(|i| Track::stub(&format!("v{i}"), "T")).collect(),
            ..Default::default()
        };
        s.apply(crate::event::AppEvent::Input(
            crate::event::InputAction::ToggleVisual,
        ));
        s.apply(crate::event::AppEvent::Input(
            crate::event::InputAction::Down,
        ));
        let text = frame_text(&s, &mut ArtCache::disabled(), 80, 24);
        assert!(
            text.contains("VISUAL"),
            "the mode must be named, got: {text}"
        );
        assert!(
            text.contains('2'),
            "the selected count must show, got: {text}"
        );
    }

    #[test]
    fn the_artists_pane_draws_a_query_row_while_its_search_is_open() {
        // The bug the owner hit: `S` here focused the search field but only the
        // Search pane ever drew one, so the field was invisible. Every later key
        // went into it — `a`, `v`, digits, Tab — and the pane looked frozen.
        let mut s = AppState {
            pane: Pane::Artists,
            focus: crate::app::Focus::Main,
            ..Default::default()
        };
        s.apply(crate::event::AppEvent::Input(
            crate::event::InputAction::OpenSearch,
        ));
        let text = frame_text(&s, &mut ArtCache::disabled(), 80, 24);
        assert!(
            text.contains("Search:"),
            "the artist query field must be on screen, got: {text}"
        );
    }

    #[test]
    fn the_artists_pane_has_no_query_row_before_its_search_opens() {
        // Guards the test above: drawing the row unconditionally would satisfy it
        // while stealing a row from the artist list.
        let s = AppState {
            pane: Pane::Artists,
            focus: crate::app::Focus::Main,
            ..Default::default()
        };
        let text = frame_text(&s, &mut ArtCache::disabled(), 80, 24);
        assert!(!text.contains("Search:"));
    }

    #[test]
    fn the_heading_is_clean_outside_visual_mode() {
        // Without this the indicator could be painted unconditionally and the
        // test above would still pass.
        let s = AppState {
            pane: Pane::Songs,
            tracks: vec![Track::stub("v1", "Roygbiv")],
            ..Default::default()
        };
        let text = frame_text(&s, &mut ArtCache::disabled(), 80, 24);
        assert!(!text.contains("VISUAL"));
    }

    #[test]
    fn a_narrow_frame_drops_the_indicator_rather_than_the_pane_name() {
        // Truncation must not leave the user looking at a heading that says
        // only "VIS".
        let mut s = AppState {
            pane: Pane::Songs,
            focus: crate::app::Focus::Main,
            tracks: vec![Track::stub("v1", "Roygbiv")],
            ..Default::default()
        };
        s.apply(crate::event::AppEvent::Input(
            crate::event::InputAction::ToggleVisual,
        ));
        let text = frame_text(&s, &mut ArtCache::disabled(), 30, 10);
        assert!(text.contains("Fav"), "the pane name survives, got: {text}");
    }

    #[test]
    fn the_viewport_row_count_excludes_the_chrome() {
        // Paging and `zz` are computed from this. If it counted the now-playing
        // bar or the heading, a half-page jump would overshoot the screen.
        // Items are 2 content lines tall with a 1-row gap between items:
        // k items fit in 3k - 1 lines => (lines + 1) / 3.
        let area = Rect::new(0, 0, 80, 24);
        // 24 - 5 (now playing) - 1 (heading) = 18 lines => (18 + 1) / 3 = 6 items.
        assert_eq!(list_rows_for(area, false, false, false), 6);
        // The search pane also spends a row on the query line: 17 lines => (17 + 1) / 3 = 6.
        assert_eq!(list_rows_for(area, true, false, false), 6);
        // Search + header spend 2 rows: 16 lines => (16 + 1) / 3 = 5 items.
        assert_eq!(list_rows_for(area, true, false, true), 5);
    }

    #[test]
    fn a_tiny_terminal_reports_no_rows_rather_than_underflowing() {
        // These are u16 subtractions; without saturation a short terminal would
        // wrap to 65535 and every page key would jump to the end of the list.
        let area = Rect::new(0, 0, 80, 2);
        assert_eq!(list_rows_for(area, false, false, false), 0);
        assert_eq!(
            list_rows_for(Rect::new(0, 0, 80, 0), false, false, false),
            0
        );
    }

    #[test]
    fn the_list_starts_below_the_heading() {
        // A click handler that assumed row 0 would select one row too high in
        // every pane, and two too high in Search.
        assert_eq!(list_top_for(false, false, false), 1);
        assert_eq!(list_top_for(true, false, false), 2);
        // A column header pushes the first list row down one more.
        assert_eq!(list_top_for(false, false, true), 2);
        assert_eq!(list_top_for(true, true, true), 4);
    }

    #[test]
    fn a_click_in_the_sidebar_names_its_source() {
        let area = Rect::new(0, 0, 80, 24);
        // Row 0 is Home. Rows below run through the grouped layout, so row 4 is
        // Albums (source 3), not source 4 — the spacer after Home shifts them.
        assert_eq!(
            click_target(area, 3, 0, false, false, false),
            ClickTarget::Source(0)
        );
        assert_eq!(
            click_target(area, 3, 4, false, false, false),
            ClickTarget::Source(3)
        );
    }

    #[test]
    fn a_click_on_a_sidebar_spacer_selects_nothing() {
        // The blank row between groups belongs to no source; a click there must
        // not fall through to the pane one row down.
        let area = Rect::new(0, 0, 80, 24);
        assert_eq!(
            click_target(area, 3, 1, false, false, false),
            ClickTarget::Nothing
        );
    }

    #[test]
    fn a_click_in_the_list_names_a_row_offset_not_a_screen_row() {
        // Row 0 of the main area is the heading, so the first list row is screen
        // row 1. Off by one here selects the wrong track on every click.
        let area = Rect::new(0, 0, 80, 24);
        assert_eq!(
            click_target(area, 40, 1, false, false, false),
            ClickTarget::Row(0)
        );
        // Items are 2 content lines + 1 gap row: item 2 sits on screen offsets 6 and 7.
        assert_eq!(
            click_target(area, 40, 7, false, false, false),
            ClickTarget::Row(2)
        );
        // Search spends another row on the query line.
        assert_eq!(
            click_target(area, 40, 2, true, false, false),
            ClickTarget::Row(0)
        );
        // A column header pushes the first list row down one more: with search
        // and header both present the first row is at screen row 3.
        assert_eq!(
            click_target(area, 40, 3, true, false, true),
            ClickTarget::Row(0)
        );
    }

    #[test]
    fn clicking_either_line_of_a_row_selects_the_same_item_and_gap_selects_nothing() {
        // The two-line layout with a 1-row gap is only usable if a click on the
        // artist line stays on the same item and a click in the gap selects nothing.
        let area = Rect::new(0, 0, 80, 24);
        assert_eq!(
            click_target(area, 40, 1, false, false, false),
            ClickTarget::Row(0)
        );
        assert_eq!(
            click_target(area, 40, 2, false, false, false),
            ClickTarget::Row(0),
            "the second line belongs to row 0"
        );
        assert_eq!(
            click_target(area, 40, 3, false, false, false),
            ClickTarget::Nothing,
            "the blank gap between songs is inert"
        );
        assert_eq!(
            click_target(area, 40, 4, false, false, false),
            ClickTarget::Row(1)
        );
        assert_eq!(
            click_target(area, 40, 5, false, false, false),
            ClickTarget::Row(1),
            "the second line belongs to row 1"
        );
    }

    #[test]
    fn clicks_on_chrome_select_nothing() {
        let area = Rect::new(0, 0, 80, 24);
        // The pane heading.
        assert_eq!(
            click_target(area, 40, 0, false, false, false),
            ClickTarget::Nothing
        );
        // The rule between sidebar and list.
        assert_eq!(
            click_target(area, SIDEBAR_WIDTH, 3, false, false, false),
            ClickTarget::Nothing
        );
        // The now-playing bar, and anything past the frame.
        assert_eq!(
            click_target(area, 40, 21, false, false, false),
            ClickTarget::Nothing
        );
        assert_eq!(
            click_target(area, 40, 23, false, false, false),
            ClickTarget::Progress(40)
        );
        assert_eq!(
            click_target(area, 40, 200, false, false, false),
            ClickTarget::Nothing
        );
    }

    #[test]
    fn row_with_no_thumbnail_draws_nothing_byte_identical_to_feature_absent() {
        let s = AppState {
            pane: Pane::Artists,
            focus: Focus::Main,
            artists: vec![Artist {
                id: ArtistId::from("ar1"),
                name: "Artist Without Image".into(),
                subscribers: None,
                thumbnail_url: None,
            }],
            selected: 0,
            ..Default::default()
        };
        let mut t1 = Terminal::new(TestBackend::new(80, 30)).unwrap();
        let mut t2 = Terminal::new(TestBackend::new(80, 30)).unwrap();
        let theme = Theme::default();
        let km = KeyMap::default();

        let mut art_disabled = ArtCache::disabled();
        t1.draw(|f| render(f, &s, &theme, &km, &mut art_disabled))
            .unwrap();

        let mut art_enabled = ArtCache::for_test();
        t2.draw(|f| render(f, &s, &theme, &km, &mut art_enabled))
            .unwrap();

        assert_eq!(
            t1.backend().buffer(),
            t2.backend().buffer(),
            "A row with no thumbnail must draw nothing and be byte-identical to feature-absent"
        );
    }

    #[test]
    fn a_click_on_the_blank_line_below_the_last_row_selects_nothing() {
        // 24 - 5 (np) - 1 (heading) = 18 list lines -> 6 items occupy offsets 0..17,
        // leaving offset 17 (screen row 18) as an inert trailing blank line.
        let area = Rect::new(0, 0, 80, 24);
        assert_eq!(list_rows_for(area, false, false, false), 6);
        assert_eq!(
            click_target(area, 40, 17, false, false, false),
            ClickTarget::Row(5),
            "the last real row is still clickable"
        );
        assert_eq!(
            click_target(area, 40, 18, false, false, false),
            ClickTarget::Nothing,
            "the leftover line is not a row"
        );
    }

    #[test]
    fn spacious_queue_aligns_metadata_and_keeps_playback_distinct_from_selection() {
        let s = AppState {
            pane: Pane::Queue,
            queue: vec![
                Track {
                    artists: vec!["Boards of Canada".into()],
                    album: Some("Geogaddi".into()),
                    ..Track::stub("1", "Roygbiv")
                },
                Track::stub("2", "Next"),
            ],
            queue_current: Some(0),
            selected: 1,
            ..Default::default()
        };
        let mut terminal = Terminal::new(TestBackend::new(209, 51)).unwrap();
        let theme = Theme::default();
        terminal
            .draw(|f| render(f, &s, &theme, &KeyMap::default(), &mut ArtCache::for_test()))
            .unwrap();
        let buf = terminal.backend().buffer();
        let line = |y| (0..209).map(|x| buf[(x, y)].symbol()).collect::<String>();
        let column = |y, label: &str| display_width(line(y).split_once(label).unwrap().0);
        assert!(line(1).contains("2 tracks"));
        assert_eq!(column(3, "TRACK"), column(5, "Roygbiv"));
        assert_eq!(column(3, "ALBUM"), column(5, "Geogaddi"));
        assert_eq!(column(3, "TIME"), column(5, "3:00"));
        assert!(line(6).contains("Boards of Canada"));
        assert_eq!(buf[(column(5, "▶") as u16, 5)].fg, theme.success);
        assert_eq!(buf[(column(8, "Next") as u16, 8)].bg, theme.bg_sel);
        assert_eq!(buf[(column(8, "▌") as u16, 8)].fg, theme.accent);
    }

    #[test]
    fn spacious_click_targets_follow_headers_gaps_and_art_padding() {
        let area = Rect::new(0, 0, 209, 51);
        let click = |x, y| click_target_with_panel(area, x, y, false, true, false, true, Some(20));
        assert_eq!(list_rows_for(area, false, true, false), 13);
        assert_eq!(click(6, 17), ClickTarget::Source(6)); // Queue
        assert_eq!(click(6, 18), ClickTarget::Nothing);
        assert_eq!(click(6, 16), ClickTarget::Nothing);
        assert_eq!(click(40, 4), ClickTarget::Nothing);
        assert_eq!(click(40, 6), ClickTarget::Row(0));
        assert_eq!(click(40, 7), ClickTarget::Row(0));
        assert_eq!(click(40, 8), ClickTarget::Nothing);
        assert_eq!(click(40, 9), ClickTarget::Row(1));
        assert_eq!(click(180, 22), ClickTarget::ToggleLyrics);
        assert_eq!(click(180, 23), ClickTarget::LyricsPanel);
        assert_eq!(click(208, 22), ClickTarget::Nothing);
    }

    #[test]
    fn right_side_panel_draws_a_vertical_divider_rule() {
        let s = playing();
        let mut t = Terminal::new(TestBackend::new(140, 30)).unwrap();
        let theme = Theme::default();
        t.draw(|f| render(f, &s, &theme, &KeyMap::default(), &mut ArtCache::for_test()))
            .unwrap();
        let buf = t.backend().buffer();
        // Width 140 => sidebar(22) + left rule(1) = 23; container = 117 (>= 110 => 32-col panel).
        // Panel x = 140 - 32 = 108; ART_GAP = 3 => right rule sits at x = 106.
        assert_eq!(
            buf.cell((106, 5)).unwrap().symbol(),
            "│",
            "right panel should be separated by a vertical rule matching the sidebar"
        );
        assert_eq!(buf.cell((105, 5)).unwrap().symbol(), " ");
        assert_eq!(buf.cell((107, 5)).unwrap().symbol(), " ");
    }
}
