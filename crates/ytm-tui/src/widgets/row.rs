//! Shared two-line list rows. A compact row keeps the album beside the artist.
//! The spacious layout gives the index, cover, album and duration their own
//! columns, with a common set of widths for the labels and the rows.

use std::borrow::Cow;

use crate::{
    app::{AppState, Pane},
    render::spacious,
    theme::Theme,
    util::text::{display_width, pad_to_width, truncate_cow, truncate_to_width},
    widgets::{art, tracklist::visible_window},
};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

/// Content lines one item draws (title + subtitle, and the cover thumbnail height).
pub const CONTENT_HEIGHT: u16 = 2;
/// Vertical stride per item, including the 1-row breathing gap between rows.
pub const HEIGHT: u16 = 3;
/// Columns reserved for the cover.
pub const ART_WIDTH: u16 = 4;
/// Blank columns between the cover and the text.
pub const ART_GAP: u16 = 1;
/// Columns reserved for the mark or play glyph on the title line.
pub const MARK_WIDTH: usize = 2;
/// Right-aligned detail column on the second line (duration, count, year…).
pub const RIGHT_WIDTH: usize = 10;
/// Largest cover requested from the CDN. Four columns is ~40px wide, so 64px
/// stays crisp on high-DPI displays while cutting row-cover memory by ~55%.
pub const ROW_ART_PX: u32 = 64;

/// Maximum number of items that fit in `lines` vertical rows.
///
/// The last visible item does not need a trailing blank gap row below it, so
/// `k` items fit in `k * HEIGHT - (HEIGHT - CONTENT_HEIGHT)` lines.
pub fn capacity(lines: u16) -> usize {
    let gap = HEIGHT.saturating_sub(CONTENT_HEIGHT);
    (usize::from(lines) + usize::from(gap)) / usize::from(HEIGHT)
}

/// Column where the text starts: cover plus the gap.
const TEXT_X: usize = ART_WIDTH as usize + ART_GAP as usize;
/// Column where the title and subtitle start: text plus the mark gutter.
const CONTENT_X: usize = TEXT_X + MARK_WIDTH;
/// Precomputed spaces for compact row indentation (`CONTENT_X == 7`).
const COMPACT_INDENT: &str = "       ";
/// Precomputed compact cover placeholder (`"♪"` padded to `TEXT_X == 5`).
const COMPACT_COVER_PLACEHOLDER: &str = "♪    ";

/// One rendered row. Borrows directly from `AppState` where possible via `Cow`
/// so rendering a screenful avoids unnecessary `String` clones.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Row<'a> {
    pub title: Cow<'a, str>,
    pub subtitle: Cow<'a, str>,
    pub album: Option<Cow<'a, str>>,
    pub right: Cow<'a, str>,
    /// Raw thumbnail URL. [`thumbnail_key`] sizes it for the cache; the field
    /// deliberately stays raw so fetch and draw both go through one helper.
    pub thumbnail: Option<&'a str>,
    /// Mark or play glyph, at most [`MARK_WIDTH`] columns.
    pub marker: Cow<'a, str>,
    /// Highlight the playing track independently of the selection.
    pub accent: bool,
    /// Draw the selection background over both lines.
    pub marked: bool,
    /// A section heading: title on line one, blank line two, no cover gutter.
    pub heading: bool,
    /// Subtle dim explicit (`E`) indicator.
    pub explicit: bool,
    /// Subtle dim offline-downloaded (`↓`) indicator.
    pub downloaded: bool,
}

impl<'a> Row<'a> {
    pub fn track(track: &'a ytm_core::Track, current: bool, marked: bool) -> Self {
        Self::track_with_badges(track, current, marked, false)
    }

    pub fn track_with_badges(
        track: &'a ytm_core::Track,
        current: bool,
        marked: bool,
        downloaded: bool,
    ) -> Self {
        Self {
            title: Cow::Borrowed(track.title.as_str()),
            subtitle: track.artist_display_cow(),
            album: track
                .album
                .as_deref()
                .filter(|a| !a.is_empty())
                .map(Cow::Borrowed),
            right: Cow::Owned(track.duration.to_string()),
            thumbnail: track.thumbnail_url.as_deref(),
            marker: Cow::Borrowed(if marked {
                "• "
            } else if current {
                "▶ "
            } else {
                ""
            }),
            accent: current,
            marked,
            heading: false,
            explicit: track.is_explicit,
            downloaded,
        }
    }
}

// Collection views use a different heading and detail column from tracks.
fn collection_labels(
    s: &AppState,
) -> Option<(&'static str, &'static str, &'static str, &'static str)> {
    match s.pane {
        Pane::Home => Some(("pick", "PICK", "Type", "TYPE")),
        Pane::Playlists if s.open_playlist.is_none() => {
            Some(("playlist", "PLAYLIST", "Access", "ACCESS"))
        }
        Pane::Artists if s.open_artist.is_none() => {
            Some(("artist", "ARTIST", "Subscribers", "SUBSCRIBERS"))
        }
        Pane::Albums if s.open_album.is_none() => Some(("album", "ALBUM", "Year", "YEAR")),
        _ => None,
    }
}

pub fn count_label(s: &AppState, count: usize) -> String {
    let name = collection_labels(s).map_or("track", |(lower, _, _, _)| lower);
    format!("{count} {name}{}", if count == 1 { "" } else { "s" })
}

// One selection rail, four columns for the index and two before the cover.
const INDEX_WIDTH: usize = 7;
const WIDE_CONTENT_X: usize = INDEX_WIDTH + ART_WIDTH as usize + 2;
const DETAIL_PAD: usize = 2;

struct Columns {
    title: usize,
    album: usize,
    detail: usize,
}

impl Columns {
    fn new(width: usize, s: &AppState) -> Self {
        let content = width.saturating_sub(WIDE_CONTENT_X);
        let tracks = collection_labels(s).is_none();
        let detail = content.min(if tracks { 10 } else { 14 });
        let remaining = content - detail;
        let album = if tracks && remaining >= 46 {
            remaining * 2 / 5
        } else {
            0
        };
        Self {
            title: remaining - album,
            album,
            detail,
        }
    }
}

pub fn draw_header(f: &mut Frame, area: Rect, s: &AppState, t: &Theme) {
    let cols = Columns::new(area.width.into(), s);
    let (_, title_upper, _, detail_upper) =
        collection_labels(s).unwrap_or(("track", "TRACK", "Time", "TIME"));
    let line = Line::from(vec![
        Span::raw(pad_to_width("    #", WIDE_CONTENT_X)),
        Span::raw(pad_to_width(title_upper, cols.title)),
        Span::raw(pad_to_width("ALBUM", cols.album)),
        Span::raw(right_aligned(
            detail_upper,
            cols.detail.saturating_sub(DETAIL_PAD),
        )),
    ]);
    f.render_widget(
        Paragraph::new(line).style(Style::default().fg(t.fg_dim).bg(t.surface())),
        area,
    );
}

/// The cache key for a row cover. Fetch and draw must both call this, or a URL
/// fetched at 120px is looked up at 64px and never appears.
pub fn thumbnail_key(url: &str) -> String {
    ytm_core::mapping::thumbnail_at_size(url, ROW_ART_PX)
}

/// Right-align by display width in a single allocation.
fn right_aligned(s: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let text = truncate_cow(s, width);
    let pad = width.saturating_sub(display_width(&text));
    let mut out = String::with_capacity(pad + text.len());
    out.extend(std::iter::repeat_n(' ', pad));
    out.push_str(&text);
    out
}

/// Draw a list of two-line rows plus their covers. `row_at` is called once per
/// visible row and may return a heading, which occupies the same two lines.
pub fn draw_list<'a, F>(
    f: &mut Frame,
    area: Rect,
    s: &AppState,
    t: &Theme,
    art: &mut art::ArtCache,
    len: usize,
    mut row_at: F,
) where
    F: FnMut(usize) -> Row<'a>,
{
    if area.width == 0 || area.height == 0 {
        return;
    }
    if len == 0 {
        f.render_widget(
            Paragraph::new(Span::styled(
                s.empty_message(),
                Style::default().fg(t.fg_dim),
            )),
            area,
        );
        return;
    }

    let viewport = capacity(area.height);
    if viewport == 0 {
        return;
    }
    let (start, end) = visible_window(s.selected, s.scroll_offset, viewport, len);
    if start >= end {
        return;
    }

    let wide = spacious(f.area());
    let width = usize::from(area.width);
    let cols = Columns::new(width, s);
    let accent = Style::default().fg(t.accent).add_modifier(Modifier::BOLD);
    let playing = Style::default().fg(t.success).add_modifier(Modifier::BOLD);

    for idx in start..end {
        let row = row_at(idx);
        let y = area.y + (idx - start) as u16 * HEIGHT;
        let rect = Rect::new(area.x, y, area.width, CONTENT_HEIGHT);
        let selected = idx == s.selected;
        let highlighted = selected || row.marked;
        if highlighted {
            f.buffer_mut()
                .set_style(rect, Style::default().bg(t.bg_sel));
        }
        if row.heading {
            f.render_widget(
                Span::styled(truncate_to_width(&row.title, width), accent),
                rect,
            );
            continue;
        }

        let dim = Style::default().fg(if highlighted { t.fg } else { t.fg_dim });
        let title_style = if row.accent {
            playing
        } else if selected {
            Style::default()
                .fg(t.fg_bright)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(t.fg)
        };
        let marker_style = if row.accent && !row.marked {
            playing
        } else {
            accent
        };
        let badge_prefix = match (row.explicit, row.downloaded) {
            (true, true) => "E ↓ ",
            (true, false) => "E ",
            (false, true) => "↓ ",
            (false, false) => "",
        };
        let subtitle: Cow<'_, str> = match (&row.album, badge_prefix.is_empty()) {
            (Some(album), true) if !wide || cols.album == 0 => {
                Cow::Owned(format!("{} • {album}", row.subtitle))
            }
            (Some(album), false) if !wide || cols.album == 0 => {
                Cow::Owned(format!("{badge_prefix}{} • {album}", row.subtitle))
            }
            (_, false) => Cow::Owned(format!("{badge_prefix}{}", row.subtitle)),
            (_, true) => row.subtitle,
        };
        let lines = if wide {
            let rail = Span::styled(if selected { "▌" } else { " " }, accent);
            let index = if row.marker.is_empty() {
                Span::styled(format!("{:>4}", idx + 1), dim)
            } else {
                Span::styled(right_aligned(row.marker.trim(), 4), marker_style)
            };
            let cover = if highlighted {
                dim
            } else {
                dim.bg(t.surface())
            };
            let mut top = vec![
                rail.clone(),
                index,
                Span::raw("  "),
                Span::styled(" ♪  ", cover),
                Span::raw("  "),
                Span::styled(
                    pad_to_width(&row.title, cols.title.saturating_sub(2)),
                    title_style,
                ),
                Span::raw("  "),
            ];
            if cols.album > 0 {
                top.push(Span::styled(
                    pad_to_width(row.album.as_deref().unwrap_or("—"), cols.album),
                    dim,
                ));
            }
            top.push(Span::styled(
                right_aligned(&row.right, cols.detail.saturating_sub(DETAIL_PAD)),
                if row.accent { playing } else { dim },
            ));
            vec![
                Line::from(top),
                Line::from(vec![
                    rail,
                    Span::raw("      "),
                    Span::styled("    ", cover),
                    Span::raw("  "),
                    Span::styled(
                        truncate_to_width(&subtitle, width.saturating_sub(WIDE_CONTENT_X + 2)),
                        dim,
                    ),
                ]),
            ]
        } else {
            let title_w = width.saturating_sub(CONTENT_X);
            let right_w = RIGHT_WIDTH.min(title_w);
            vec![
                Line::from(vec![
                    Span::styled(COMPACT_COVER_PLACEHOLDER, dim),
                    Span::styled(pad_to_width(&row.marker, MARK_WIDTH), marker_style),
                    Span::styled(truncate_to_width(&row.title, title_w), title_style),
                ]),
                Line::from(vec![
                    Span::raw(COMPACT_INDENT),
                    Span::styled(pad_to_width(&subtitle, title_w - right_w), dim),
                    Span::styled(right_aligned(&row.right, right_w), dim),
                ]),
            ]
        };
        f.render_widget(Paragraph::new(lines), rect);

        // The cover replaces its placeholder after the row background is drawn.
        if let Some(url) = row.thumbnail.filter(|u| !u.trim().is_empty()) {
            let inset = if wide { INDEX_WIDTH as u16 } else { 0 };
            let width = ART_WIDTH.min(area.width.saturating_sub(inset));
            let cover = Rect::new(area.x + inset, y, width, CONTENT_HEIGHT);
            art::draw_row(f, cover, Some(&thumbnail_key(url)), art);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{app::Pane, theme::Theme, widgets::art::ArtCache};
    use ratatui::{Terminal, backend::TestBackend, buffer::Buffer};

    fn text_rows(buf: &Buffer) -> Vec<String> {
        let w = usize::from(buf.area.width);
        buf.content()
            .chunks(w)
            .map(|row| row.iter().map(|c| c.symbol()).collect())
            .collect()
    }

    fn render_rows<'a>(
        width: u16,
        height: u16,
        s: &AppState,
        art: &mut ArtCache,
        len: usize,
        mut row_at: impl FnMut(usize) -> Row<'a>,
    ) -> Buffer {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let theme = Theme::default();
        terminal
            .draw(|f| {
                let area = f.area();
                draw_list(f, area, s, &theme, art, len, &mut row_at);
            })
            .unwrap();
        terminal.backend().buffer().clone()
    }

    fn song<'a>(title: &'a str) -> Row<'a> {
        Row {
            title: Cow::Borrowed(title),
            subtitle: Cow::Borrowed("Boards of Canada • Geogaddi"),
            right: Cow::Borrowed("2:29"),
            ..Row::default()
        }
    }

    #[test]
    fn a_row_is_two_lines_with_a_placeholder_cover_gutter() {
        let s = AppState {
            selected: 0,
            ..Default::default()
        };
        let mut art = ArtCache::disabled();
        let buf = render_rows(60, 2, &s, &mut art, 1, |_| song("Roygbiv"));
        let rows = text_rows(&buf);

        assert_eq!(
            rows[0].chars().take(7).collect::<String>(),
            "♪      ",
            "the cover gutter is four columns plus a gap, then the mark gutter"
        );
        assert!(
            rows[0]
                .chars()
                .skip(7)
                .collect::<String>()
                .starts_with("Roygbiv"),
            "title starts after the cover and mark gutters, got {:?}",
            &rows[0][..]
        );
        assert!(
            rows[1]
                .chars()
                .skip(7)
                .collect::<String>()
                .starts_with("Boards of Canada"),
            "subtitle must line up with the title, got {:?}",
            &rows[1][..]
        );
        assert!(
            rows[1].ends_with("2:29"),
            "duration lives on the second line, right-aligned"
        );
    }

    #[test]
    fn the_mark_gutter_sits_between_the_cover_and_the_title() {
        let s = AppState::default();
        let mut art = ArtCache::disabled();
        let buf = render_rows(40, 2, &s, &mut art, 1, |_| Row {
            marker: Cow::Borrowed("\u{2022} "),
            ..song("Marked")
        });
        let first = &text_rows(&buf)[0];
        assert_eq!(
            first.chars().skip(5).take(2).collect::<String>(),
            "\u{2022} ",
            "the mark takes the two columns after the cover gutter"
        );
        assert!(
            first
                .chars()
                .skip(7)
                .collect::<String>()
                .starts_with("Marked")
        );
    }

    #[test]
    fn the_right_detail_is_aligned_in_the_last_ten_columns() {
        let s = AppState::default();
        let mut art = ArtCache::disabled();
        let buf = render_rows(40, 2, &s, &mut art, 1, |_| Row {
            title: Cow::Borrowed("Song"),
            subtitle: Cow::Borrowed("Artist"),
            right: Cow::Borrowed("1:02:03"),
            ..Row::default()
        });
        let second = &text_rows(&buf)[1];
        assert_eq!(second.chars().count(), 40);
        assert_eq!(
            second.chars().skip(30).collect::<String>(),
            "   1:02:03",
            "the detail is right-aligned in RIGHT_WIDTH columns"
        );
    }

    #[test]
    fn unicode_titles_truncate_by_display_width_without_shifting_columns() {
        let s = AppState::default();
        let mut art = ArtCache::disabled();
        let buf = render_rows(20, 2, &s, &mut art, 1, |_| Row {
            title: Cow::Borrowed("日本語のとても長いタイトル"),
            subtitle: Cow::Borrowed("Artist"),
            right: Cow::Borrowed("1:23"),
            ..Row::default()
        });

        assert_eq!(buf.cell((7, 0)).unwrap().symbol(), "日");
        assert_eq!(
            buf.cell((19, 0)).unwrap().symbol(),
            "…",
            "a 13-column title budget leaves room for the ellipsis"
        );
        assert_eq!(
            buf.cell((7, 1)).unwrap().symbol(),
            "A",
            "the subtitle must still start at column 7"
        );
        let second: String = (0..20)
            .map(|x| buf.cell((x, 1)).unwrap().symbol())
            .collect();
        assert!(second.ends_with("1:23"));
    }

    #[test]
    fn a_heading_uses_the_panes_left_edge_and_leaves_the_second_line_blank() {
        let s = AppState::default();
        let mut art = ArtCache::disabled();
        let buf = render_rows(30, 5, &s, &mut art, 2, |idx| {
            if idx == 0 {
                Row {
                    title: Cow::Borrowed("Quick picks"),
                    heading: true,
                    ..Row::default()
                }
            } else {
                song("Song 1")
            }
        });
        let rows = text_rows(&buf);
        assert!(
            rows[0].starts_with("Quick picks"),
            "headings start at column zero, got {:?}",
            rows[0]
        );
        assert!(
            rows[1].trim().is_empty(),
            "the heading's second line is blank, got {:?}",
            rows[1]
        );
        assert!(
            rows[2].trim().is_empty(),
            "a 1-row spacer separates consecutive items, got {:?}",
            rows[2]
        );
        assert_eq!(
            buf.cell((0, 3)).unwrap().symbol(),
            "♪",
            "the item below the heading gets the cover gutter"
        );
    }

    #[test]
    fn marks_alone_cover_both_lines() {
        use crate::theme::Theme;
        // selected is outside this one-item list, so only `marked` highlights.
        let s = AppState {
            selected: 1,
            ..Default::default()
        };
        let mut art = ArtCache::disabled();
        let buf = render_rows(40, 2, &s, &mut art, 1, |_| Row {
            marked: true,
            marker: Cow::Borrowed("\u{2022} "),
            ..song("Marked")
        });
        let theme = Theme::default();
        assert_eq!(buf.cell((0, 0)).unwrap().bg, theme.bg_sel);
        assert_eq!(buf.cell((0, 1)).unwrap().bg, theme.bg_sel);
        assert_eq!(buf.cell((39, 1)).unwrap().bg, theme.bg_sel);
    }

    #[test]
    fn selection_alone_covers_both_lines() {
        use crate::theme::Theme;
        let s = AppState {
            selected: 0,
            ..Default::default()
        };
        let mut art = ArtCache::disabled();
        let buf = render_rows(40, 2, &s, &mut art, 1, |_| song("Selected"));
        let theme = Theme::default();
        assert_eq!(buf.cell((0, 0)).unwrap().bg, theme.bg_sel);
        assert_eq!(buf.cell((0, 1)).unwrap().bg, theme.bg_sel);
    }

    #[test]
    fn the_window_counts_spaced_items_not_screen_lines() {
        let s = AppState {
            selected: 4,
            ..Default::default()
        };
        let mut art = ArtCache::disabled();
        // 8 lines fit 3 spaced items: (0..2), gap 2, (3..5), gap 5, (6..8).
        let buf = render_rows(30, 8, &s, &mut art, 10, |idx| Row {
            title: Cow::Owned(format!("Track {idx}")),
            ..song("")
        });
        let text = text_rows(&buf).concat();
        assert!(text.contains("Track 2"), "first visible row");
        assert!(text.contains("Track 3"));
        assert!(text.contains("Track 4"), "selection must stay visible");
        assert!(!text.contains("Track 1"), "one row above the window");
        assert!(!text.contains("Track 5"), "one row below the window");
    }

    #[test]
    fn consecutive_song_rows_have_an_unhighlighted_blank_gap_row() {
        let s = AppState {
            selected: 0,
            ..Default::default()
        };
        let mut art = ArtCache::disabled();
        let buf = render_rows(40, 5, &s, &mut art, 2, |idx| Row {
            title: Cow::Owned(format!("Track {idx}")),
            ..song("")
        });
        let theme = Theme::default();
        let rows = text_rows(&buf);
        assert!(rows[0].contains("Track 0"));
        assert!(rows[2].trim().is_empty(), "row 2 is the blank gap");
        assert_ne!(
            buf.cell((0, 2)).unwrap().bg,
            theme.bg_sel,
            "the gap row must not inherit the selection highlight"
        );
        assert!(rows[3].contains("Track 1"));
    }

    #[test]
    fn an_empty_list_shows_the_pane_specific_message() {
        let s = AppState {
            pane: Pane::Songs,
            ..Default::default()
        };
        let mut art = ArtCache::disabled();
        let buf = render_rows(40, 4, &s, &mut art, 0, |_| Row::default());
        assert!(text_rows(&buf).concat().contains("No liked songs"));
    }

    #[test]
    fn a_zero_sized_area_is_a_no_op() {
        let s = AppState::default();
        let theme = Theme::default();
        let mut art = ArtCache::disabled();
        let mut terminal = Terminal::new(TestBackend::new(4, 4)).unwrap();
        terminal
            .draw(|f| {
                draw_list(f, Rect::new(0, 0, 0, 0), &s, &theme, &mut art, 5, |_| {
                    song("Song")
                })
            })
            .unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(text.trim().is_empty());
    }

    #[test]
    fn thumbnail_keys_ask_the_cdn_for_the_row_size() {
        assert_eq!(
            thumbnail_key("https://example.com/a.jpg=w120-h120-l90-rj"),
            "https://example.com/a.jpg=w64-h64-l90-rj"
        );
        assert_eq!(
            thumbnail_key("https://example.com/plain.jpg"),
            "https://example.com/plain.jpg",
            "an unsized URL is left alone"
        );
    }

    #[test]
    fn a_cached_cover_is_drawn_over_the_placeholder() {
        let url = "https://example.com/a.jpg=w120-h120-l90-rj";
        let key = thumbnail_key(url);
        let mut art = ArtCache::for_test();
        // A solid colour encodes to spaces; variation guarantees painted cells.
        let mut img = image::RgbImage::new(120, 120);
        for (x, y, pixel) in img.enumerate_pixels_mut() {
            *pixel = image::Rgb([x as u8, y as u8, (x + y) as u8]);
        }
        art.insert_row(&key, image::DynamicImage::ImageRgb8(img));

        let s = AppState::default();
        let buf = render_rows(40, 2, &s, &mut art, 1, |_| Row {
            thumbnail: Some(url),
            ..song("With cover")
        });
        let painted = (0..4).any(|x| {
            (0..2).any(|y| {
                let symbol = buf.cell((x, y)).unwrap().symbol();
                symbol != " " && symbol != "♪"
            })
        });
        assert!(
            painted,
            "the cached cover must replace the placeholder in the gutter"
        );
    }

    #[test]
    fn a_scrolled_window_draws_the_cover_of_the_track_it_shows() {
        // The cover loop indexes the visible slice, not the whole list. If it
        // used absolute indices after scrolling, the top row would wear another
        // track's cover or none at all.
        let url = "https://example.com/t2.jpg";
        let mut art = ArtCache::for_test();
        let mut img = image::RgbImage::new(96, 96);
        for (x, y, pixel) in img.enumerate_pixels_mut() {
            *pixel = image::Rgb([x as u8, y as u8, (x + y) as u8]);
        }
        art.insert_row(&thumbnail_key(url), image::DynamicImage::ImageRgb8(img));

        let s = AppState {
            selected: 2,
            ..Default::default()
        };
        let buf = render_rows(40, 2, &s, &mut art, 3, |idx| Row {
            title: Cow::Owned(format!("Track {idx}")),
            thumbnail: (idx == 2).then_some(url),
            ..Row::default()
        });

        assert!(
            text_rows(&buf)[0].contains("Track 2"),
            "the window must show the selected track"
        );
        let painted = (0..4).any(|x| {
            (0..2).any(|y| {
                let symbol = buf.cell((x, y)).unwrap().symbol();
                symbol != " " && symbol != "♪"
            })
        });
        assert!(
            painted,
            "the scrolled-to track's cover must be painted at the top of the window"
        );
    }
}
