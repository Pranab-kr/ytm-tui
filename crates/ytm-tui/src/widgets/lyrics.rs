//! Live synced lyrics overlay (`y`) and docked panel beneath album art.
//! Highlights the active lyric line against `AppState::position_ms`, supports
//! manual scrolling, caches wrapped lines per `(track, width, script)`, and
//! supports click-to-seek on any synced lyric line.

use std::cell::{Cell, RefCell};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use crate::{
    app::{AppState, Modal},
    event::InputAction,
    keymap::KeyMap,
    theme::Theme,
    util::text::{display_width, truncate_cow, truncate_to_width, wrap_to_width},
};
use ratatui::{
    Frame,
    layout::{Alignment, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph},
};
use ytm_core::{VideoId, lyrics::Lyrics};

const MAX_WIDTH: u16 = 76;

struct VisualRow {
    src_idx: Option<usize>,
    text: String,
}

#[derive(PartialEq, Eq)]
struct LyricsCacheKey {
    video_id: Option<VideoId>,
    synced: bool,
    line_count: usize,
    content_hash: u64,
    width: usize,
    romanized: bool,
    with_gaps: bool,
}

struct WrappedLyricsCache {
    key: LyricsCacheKey,
    visual: Vec<VisualRow>,
    /// Maps each logical lyric line index to its first row index in `visual`.
    line_to_visual: Vec<usize>,
    has_romanization: bool,
}

thread_local! {
    static PANEL_WRAP_CACHE: RefCell<Option<WrappedLyricsCache>> = const { RefCell::new(None) };
    static MODAL_WRAP_CACHE: RefCell<Option<WrappedLyricsCache>> = const { RefCell::new(None) };
    static LAST_MODAL_MAX_SCROLL: Cell<Option<usize>> = const { Cell::new(None) };
}

/// Last rendered max scroll offset for `Modal::Lyrics`, so `End` (`G`) and
/// `Down` clamp cleanly to wrapped visual rows.
pub fn last_modal_max_scroll() -> Option<usize> {
    LAST_MODAL_MAX_SCROLL.with(Cell::get)
}

fn lyrics_content_hash(l: &Lyrics) -> u64 {
    let mut h = DefaultHasher::new();
    l.synced.hash(&mut h);
    l.lines.len().hash(&mut h);
    for line in l.lines.iter().take(2) {
        line.time_ms.hash(&mut h);
        line.text.hash(&mut h);
    }
    if l.lines.len() > 2 {
        for line in l.lines.iter().rev().take(2) {
            line.time_ms.hash(&mut h);
            line.text.hash(&mut h);
        }
    }
    h.finish()
}

fn build_wrapped_cache(
    key: LyricsCacheKey,
    l: &Lyrics,
    width: usize,
    romanized: bool,
    with_gaps: bool,
) -> WrappedLyricsCache {
    let mut visual: Vec<VisualRow> =
        Vec::with_capacity(l.lines.len() * if with_gaps { 2 } else { 1 });
    let mut line_to_visual: Vec<usize> = vec![usize::MAX; l.lines.len()];
    let mut has_romanization = false;

    for (idx, line) in l.lines.iter().enumerate() {
        if line.reading().is_some() {
            has_romanization = true;
        }
        let raw = line.display_text(romanized);
        let trimmed = raw.trim();
        let needs_gap =
            with_gaps && !visual.is_empty() && visual.last().is_some_and(|v| !v.text.is_empty());

        if trimmed.is_empty() {
            if l.synced {
                if needs_gap {
                    visual.push(VisualRow {
                        src_idx: None,
                        text: String::new(),
                    });
                }
                line_to_visual[idx] = visual.len();
                visual.push(VisualRow {
                    src_idx: Some(idx),
                    text: "\u{266A}".to_owned(),
                });
            } else if needs_gap || !with_gaps {
                visual.push(VisualRow {
                    src_idx: None,
                    text: String::new(),
                });
            }
        } else {
            if needs_gap {
                visual.push(VisualRow {
                    src_idx: None,
                    text: String::new(),
                });
            }
            line_to_visual[idx] = visual.len();
            for seg in wrap_to_width(trimmed, width) {
                visual.push(VisualRow {
                    src_idx: Some(idx),
                    text: seg,
                });
            }
        }
    }

    WrappedLyricsCache {
        key,
        visual,
        line_to_visual,
        has_romanization,
    }
}

fn with_wrapped_cache<R>(
    slot: &'static std::thread::LocalKey<RefCell<Option<WrappedLyricsCache>>>,
    video_id: Option<&VideoId>,
    l: &Lyrics,
    width: usize,
    romanized: bool,
    with_gaps: bool,
    f: impl FnOnce(&WrappedLyricsCache) -> R,
) -> R {
    let key = LyricsCacheKey {
        video_id: video_id.cloned(),
        synced: l.synced,
        line_count: l.lines.len(),
        content_hash: lyrics_content_hash(l),
        width,
        romanized,
        with_gaps,
    };
    slot.with(|cell| {
        let mut borrow = cell.borrow_mut();
        if borrow.as_ref().is_none_or(|c| c.key != key) {
            *borrow = Some(build_wrapped_cache(key, l, width, romanized, with_gaps));
        }
        f(borrow.as_ref().unwrap())
    })
}

fn panel_viewport_start(
    s: &AppState,
    l: &Lyrics,
    cache: &WrappedLyricsCache,
    body_h: usize,
) -> usize {
    let max_scroll = cache.visual.len().saturating_sub(body_h);
    if l.synced && s.lyrics.follow_sync {
        let active = l.active_line_index(s.effective_position_ms());
        let anchor = (body_h * 2) / 5;
        active
            .and_then(|a| cache.line_to_visual.get(a).copied())
            .filter(|&v| v != usize::MAX)
            .map(|vis_idx| vis_idx.saturating_sub(anchor))
            .unwrap_or(0)
            .min(max_scroll)
    } else {
        s.lyrics.scroll.min(max_scroll)
    }
}

fn modal_viewport_start(
    s: &AppState,
    l: &Lyrics,
    scroll: usize,
    follow_sync: bool,
    cache: &WrappedLyricsCache,
    body_h: usize,
) -> usize {
    let max_scroll = cache.visual.len().saturating_sub(body_h);
    if l.synced && follow_sync {
        let active = l.active_line_index(s.effective_position_ms());
        active
            .and_then(|a| cache.line_to_visual.get(a).copied())
            .filter(|&v| v != usize::MAX)
            .map(|vis_idx| vis_idx.saturating_sub(body_h / 2))
            .unwrap_or(0)
            .min(max_scroll)
    } else {
        scroll.min(max_scroll)
    }
}

fn modal_rect(area: Rect) -> Option<Rect> {
    if area.width < 12 || area.height < 6 {
        return None;
    }
    let w = (area.width * 78 / 100).clamp(36, MAX_WIDTH).min(area.width);
    let h = (area.height * 80 / 100).max(8).min(area.height);
    Some(Rect::new(
        area.x + area.width.saturating_sub(w) / 2,
        area.y + area.height.saturating_sub(h) / 2,
        w,
        h,
    ))
}

/// Current `(start_row, max_scroll)` of the docked lyrics panel body, used so
/// mouse-wheel scrolling starts from the active synced position without jumping.
pub fn panel_scroll_state(panel_area: Rect, s: &AppState) -> Option<(usize, usize)> {
    if !s.lyrics.visible || s.lyrics.loading || s.lyrics.error.is_some() {
        return None;
    }
    let l = s.lyrics.lyrics.as_ref()?;
    if l.lines.is_empty() {
        return None;
    }
    let iw = panel_area.width as usize;
    let body_h = (panel_area.height as usize).saturating_sub(2);
    if iw == 0 || body_h == 0 {
        return None;
    }
    Some(with_wrapped_cache(
        &PANEL_WRAP_CACHE,
        s.lyrics.video_id.as_ref(),
        l,
        iw,
        s.lyrics.romanized,
        true,
        |cache| {
            let max_scroll = cache.visual.len().saturating_sub(body_h);
            let start = panel_viewport_start(s, l, cache, body_h);
            (start, max_scroll)
        },
    ))
}

/// Resolve a left-click at `screen_row` inside the docked lyrics panel into
/// the clicked synced lyric line's timestamp in milliseconds, or `None` if the
/// click landed on chrome, a blank gap row, or non-synced lyrics.
pub fn timestamp_at_panel_row(panel_area: Rect, screen_row: u16, s: &AppState) -> Option<u64> {
    if !s.lyrics.visible || s.lyrics.loading || s.lyrics.error.is_some() {
        return None;
    }
    let l = s.lyrics.lyrics.as_ref()?;
    if !l.synced || l.lines.is_empty() {
        return None;
    }
    let iw = panel_area.width as usize;
    let body_h = (panel_area.height as usize).saturating_sub(2);
    if iw == 0 || body_h == 0 {
        return None;
    }
    let rel = screen_row.checked_sub(panel_area.y.saturating_add(2))? as usize;
    if rel >= body_h {
        return None;
    }
    with_wrapped_cache(
        &PANEL_WRAP_CACHE,
        s.lyrics.video_id.as_ref(),
        l,
        iw,
        s.lyrics.romanized,
        true,
        |cache| {
            let start = panel_viewport_start(s, l, cache, body_h);
            let src_idx = cache.visual.get(start + rel)?.src_idx?;
            l.lines.get(src_idx)?.time_ms
        },
    )
}

/// Resolve a left-click at `(col, row)` inside `Modal::Lyrics` into the
/// clicked synced lyric line's timestamp in milliseconds, or `None` when
/// outside the modal body or when lyrics are plain/loading.
pub fn timestamp_at_modal_row(area: Rect, col: u16, row: u16, s: &AppState) -> Option<u64> {
    let Some(Modal::Lyrics {
        video_id,
        loading: false,
        lyrics: Some(l),
        error: None,
        scroll,
        follow_sync,
        ..
    }) = &s.modal
    else {
        return None;
    };
    if !l.synced || l.lines.is_empty() {
        return None;
    }
    let rect = modal_rect(area)?;
    let inner = Rect::new(
        rect.x.saturating_add(1),
        rect.y.saturating_add(1),
        rect.width.saturating_sub(2),
        rect.height.saturating_sub(2),
    );
    if inner.width == 0 || inner.height < 4 || col < inner.x || col >= inner.x + inner.width {
        return None;
    }
    let body_h = (inner.height as usize).saturating_sub(3);
    let rel = row.checked_sub(inner.y.saturating_add(2))? as usize;
    if rel >= body_h {
        return None;
    }
    with_wrapped_cache(
        &MODAL_WRAP_CACHE,
        Some(video_id),
        l,
        inner.width as usize,
        s.lyrics.romanized,
        false,
        |cache| {
            let start = modal_viewport_start(s, l, *scroll, *follow_sync, cache, body_h);
            let src_idx = cache.visual.get(start + rel)?.src_idx?;
            l.lines.get(src_idx)?.time_ms
        },
    )
}

pub fn draw(f: &mut Frame, area: Rect, s: &AppState, t: &Theme, km: &KeyMap) {
    let Some(Modal::Lyrics {
        video_id,
        title,
        artist,
        loading,
        lyrics,
        error,
        scroll,
        follow_sync,
    }) = &s.modal
    else {
        return;
    };

    let Some(rect) = modal_rect(area) else {
        return;
    };

    let mode_tag = if *loading {
        " loading… "
    } else if let Some(l) = lyrics {
        if l.synced { " synced " } else { " plain " }
    } else {
        ""
    };

    let inner_w = rect.width.saturating_sub(2) as usize;
    let has_rom = lyrics.as_ref().is_some_and(|l| {
        if inner_w > 0 && !l.lines.is_empty() {
            with_wrapped_cache(
                &MODAL_WRAP_CACHE,
                Some(video_id),
                l,
                inner_w,
                s.lyrics.romanized,
                false,
                |c| c.has_romanization,
            )
        } else {
            l.has_romanization()
        }
    });
    let script = script_label_flag(has_rom, s.lyrics.romanized);
    let heading = format!(" Lyrics{mode_tag}{script}");
    let mut block = Block::default()
        .borders(Borders::ALL)
        .title(Span::styled(
            heading,
            Style::default()
                .fg(t.fg_bright)
                .add_modifier(Modifier::BOLD),
        ))
        .border_style(Style::default().fg(t.accent));
    if t.bg != Color::Reset {
        block = block.style(Style::default().bg(t.bg));
    }

    let inner = block.inner(rect);
    f.render_widget(Clear, rect);
    f.render_widget(block, rect);

    if inner.width == 0 || inner.height < 3 {
        return;
    }

    let iw = inner.width as usize;
    let ih = inner.height as usize;
    let base_bg = if t.bg != Color::Reset {
        Style::default().bg(t.bg)
    } else {
        Style::default()
    };

    // Row 0: Track title — artist
    let header_text = if artist.is_empty() {
        truncate_to_width(title, iw)
    } else {
        truncate_to_width(&format!("{title} \u{2014} {artist}"), iw)
    };
    let mut lines: Vec<Line> = Vec::with_capacity(ih);
    lines.push(Line::from(Span::styled(
        header_text,
        base_bg.fg(t.fg_bright).add_modifier(Modifier::BOLD),
    )));
    lines.push(Line::from(Span::styled(
        "\u{2500}".repeat(iw),
        base_bg.fg(t.fg_dim),
    )));

    // Middle body rows (leave 1 row at bottom for footer).
    let body_h = ih.saturating_sub(3);

    if *loading {
        LAST_MODAL_MAX_SCROLL.with(|c| c.set(Some(0)));
        push_centered_note(&mut lines, body_h, "Fetching lyrics…", base_bg.fg(t.fg_dim));
    } else if let Some(err) = error {
        LAST_MODAL_MAX_SCROLL.with(|c| c.set(Some(0)));
        push_centered_note(
            &mut lines,
            body_h,
            &truncate_to_width(err, iw),
            base_bg.fg(t.error),
        );
    } else if let Some(l) = lyrics
        && !l.lines.is_empty()
    {
        with_wrapped_cache(
            &MODAL_WRAP_CACHE,
            Some(video_id),
            l,
            iw,
            s.lyrics.romanized,
            false,
            |cache| {
                let total = cache.visual.len();
                let max_scroll = total.saturating_sub(body_h);
                LAST_MODAL_MAX_SCROLL.with(|c| c.set(Some(max_scroll)));
                let start = modal_viewport_start(s, l, *scroll, *follow_sync, cache, body_h);
                let end = (start + body_h).min(total);

                if l.synced {
                    let active = l.active_line_index(s.effective_position_ms());
                    for v in &cache.visual[start..end] {
                        let Some(src_idx) = v.src_idx else {
                            lines.push(Line::from(Span::styled("", base_bg)));
                            continue;
                        };
                        let style = match active {
                            Some(a) if src_idx == a => {
                                base_bg.fg(t.accent).add_modifier(Modifier::BOLD)
                            }
                            Some(a) if src_idx < a => base_bg.fg(t.fg_dim),
                            _ => base_bg.fg(t.fg),
                        };
                        lines.push(Line::from(Span::styled(v.text.clone(), style)));
                    }
                } else {
                    for v in &cache.visual[start..end] {
                        lines.push(Line::from(Span::styled(v.text.clone(), base_bg.fg(t.fg))));
                    }
                }
            },
        );
        while lines.len() < 2 + body_h {
            lines.push(Line::from(Span::styled("", base_bg)));
        }
    } else {
        LAST_MODAL_MAX_SCROLL.with(|c| c.set(Some(0)));
        push_centered_note(
            &mut lines,
            body_h,
            "No lyrics found for this track",
            base_bg.fg(t.fg_dim),
        );
    }

    let close_key = km
        .shortcut(InputAction::OpenLyrics)
        .unwrap_or_else(|| "y".into());
    let mut footer_parts: Vec<String> = vec!["[j/k] scroll".into()];
    if lyrics.as_ref().is_some_and(|l| l.synced) {
        footer_parts.push("[click] seek".into());
        if !*follow_sync {
            let sync_key = km
                .shortcut(InputAction::FocusCurrent)
                .unwrap_or_else(|| "c".into());
            footer_parts.push(format!("[{sync_key}] re-sync"));
        }
    }
    if has_rom {
        let rom_key = km
            .shortcut(InputAction::ToggleRomanization)
            .unwrap_or_else(|| "Y".into());
        footer_parts.push(format!("[{rom_key}] script"));
    }
    footer_parts.push(format!("[{close_key}/esc] close"));
    let footer = footer_parts.join("   ");
    lines.push(
        Line::from(Span::styled(
            truncate_to_width(&footer, iw),
            base_bg.fg(t.fg_dim),
        ))
        .alignment(Alignment::Center),
    );

    f.render_widget(Paragraph::new(lines).style(base_bg), inner);
}

fn push_centered_note(lines: &mut Vec<Line<'static>>, body_h: usize, msg: &str, style: Style) {
    let top_pad = body_h / 2;
    for _ in 0..top_pad {
        lines.push(Line::from(""));
    }
    if body_h > 0 {
        lines.push(Line::from(Span::styled(msg.to_owned(), style)).alignment(Alignment::Center));
    }
    while lines.len() < 2 + body_h {
        lines.push(Line::from(""));
    }
}

fn script_label_flag(has_romanization: bool, romanized: bool) -> &'static str {
    if !has_romanization {
        ""
    } else if romanized {
        "· Romanized"
    } else {
        "· Original"
    }
}

/// Docked live-lyrics panel rendered directly beneath the right-side album art.
///
/// Row 0 is always the clickable toggle bar (`[y] lyrics` when hidden, or
/// `Lyrics · synced   [y] hide` when shown) so users can toggle lyrics on/off
/// without leaving the track list or shifting the layout. Clicking any synced
/// lyric line in the body seeks directly to that line's timestamp.
pub fn draw_panel(f: &mut Frame, area: Rect, s: &AppState, t: &Theme, km: &KeyMap) {
    if area.width < 6 || area.height == 0 {
        return;
    }

    let iw = area.width as usize;
    let base_bg = if t.bg != Color::Reset {
        Style::default().bg(t.bg)
    } else {
        Style::default()
    };

    let hint = km
        .shortcut(InputAction::OpenLyrics)
        .map(|key| format!("[{key}] "))
        .unwrap_or_default();
    if !s.lyrics.visible {
        let toggle = Line::from(Span::styled(
            truncate_to_width(&format!("{hint}lyrics"), iw),
            base_bg.fg(t.accent),
        ));
        f.render_widget(Paragraph::new(vec![toggle]).style(base_bg), area);
        return;
    }

    let has_rom = s.lyrics.lyrics.as_ref().is_some_and(|l| {
        if !l.lines.is_empty() {
            with_wrapped_cache(
                &PANEL_WRAP_CACHE,
                s.lyrics.video_id.as_ref(),
                l,
                iw,
                s.lyrics.romanized,
                true,
                |c| c.has_romanization,
            )
        } else {
            false
        }
    });

    let mut lines: Vec<Line> = Vec::with_capacity(area.height as usize);

    // Row 0: Header ("Lyrics · synced") + right-aligned "[y] hide" toggle hint.
    let status_tag = if s.lyrics.loading {
        " · …"
    } else if let Some(l) = &s.lyrics.lyrics {
        if l.synced { " · synced" } else { " · plain" }
    } else {
        ""
    };
    let toggle_label = format!("{hint}hide");
    let toggle_w = display_width(&toggle_label);
    let left_budget = iw.saturating_sub(toggle_w + 1);
    let mut left_raw = format!("Lyrics{status_tag}");
    let script = script_label_flag(has_rom, s.lyrics.romanized);
    if !script.is_empty() && display_width(&left_raw) + 1 + display_width(script) <= left_budget {
        left_raw.push(' ');
        left_raw.push_str(script);
    }
    let left_text = truncate_cow(&left_raw, left_budget);
    let left_w = display_width(&left_text);

    if iw >= toggle_w + 8 {
        let gap = iw.saturating_sub(left_w + toggle_w);
        let title_part = truncate_to_width("Lyrics", left_budget);
        let rest_part = left_text.strip_prefix(&title_part).unwrap_or("");
        lines.push(Line::from(vec![
            Span::styled(
                title_part,
                base_bg.fg(t.fg_bright).add_modifier(Modifier::BOLD),
            ),
            Span::styled(rest_part.to_owned(), base_bg.fg(t.success)),
            Span::styled(" ".repeat(gap), base_bg),
            Span::styled(toggle_label, base_bg.fg(t.fg_dim)),
        ]));
    } else {
        lines.push(Line::from(Span::styled(
            truncate_to_width(&left_raw, iw),
            base_bg.fg(t.fg_bright).add_modifier(Modifier::BOLD),
        )));
    }

    if area.height == 1 {
        f.render_widget(Paragraph::new(lines).style(base_bg), area);
        return;
    }

    // Row 1: Subtle rule separating header from scrolling lyrics body.
    lines.push(Line::from(Span::styled(
        "\u{2500}".repeat(iw),
        base_bg.fg(t.divider()),
    )));

    let body_h = (area.height as usize).saturating_sub(2);
    if body_h == 0 {
        f.render_widget(Paragraph::new(lines).style(base_bg), area);
        return;
    }

    if s.now_playing.is_none() {
        push_panel_note(
            &mut lines,
            body_h,
            &truncate_to_width("Play a track for lyrics", iw),
            base_bg.fg(t.fg_dim),
        );
    } else if s.lyrics.loading {
        push_panel_note(
            &mut lines,
            body_h,
            &truncate_to_width("Fetching lyrics…", iw),
            base_bg.fg(t.fg_dim),
        );
    } else if let Some(err) = &s.lyrics.error {
        for wrapped in wrap_to_width(err, iw).into_iter().take(body_h) {
            lines.push(Line::from(Span::styled(wrapped, base_bg.fg(t.error))));
        }
    } else if let Some(l) = &s.lyrics.lyrics
        && !l.lines.is_empty()
    {
        with_wrapped_cache(
            &PANEL_WRAP_CACHE,
            s.lyrics.video_id.as_ref(),
            l,
            iw,
            s.lyrics.romanized,
            true,
            |cache| {
                let total = cache.visual.len();
                let start = panel_viewport_start(s, l, cache, body_h);
                let end = (start + body_h).min(total);

                if l.synced {
                    let active = l.active_line_index(s.effective_position_ms());
                    for v in &cache.visual[start..end] {
                        let Some(src_idx) = v.src_idx else {
                            lines.push(Line::from(Span::styled("", base_bg)));
                            continue;
                        };
                        let style = match active {
                            Some(a) if src_idx == a => base_bg
                                .bg(t.bg_sel)
                                .fg(t.accent)
                                .add_modifier(Modifier::BOLD),
                            Some(a) if src_idx < a => base_bg.fg(t.fg_dim),
                            _ => base_bg.fg(t.fg),
                        };
                        lines.push(Line::styled(v.text.clone(), style).centered());
                    }
                } else {
                    for v in &cache.visual[start..end] {
                        if v.src_idx.is_none() {
                            lines.push(Line::from(Span::styled("", base_bg)));
                            continue;
                        }
                        lines.push(Line::styled(v.text.clone(), base_bg.fg(t.fg)).centered());
                    }
                }
            },
        );
    } else {
        push_panel_note(
            &mut lines,
            body_h,
            &truncate_to_width("No lyrics found", iw),
            base_bg.fg(t.fg_dim),
        );
    }

    f.render_widget(Paragraph::new(lines).style(base_bg), area);
}

fn push_panel_note(lines: &mut Vec<Line<'static>>, body_h: usize, msg: &str, style: Style) {
    let pad = (body_h / 3).min(body_h.saturating_sub(1));
    for _ in 0..pad {
        lines.push(Line::from(""));
    }
    if body_h > 0 {
        lines.push(Line::styled(msg.to_owned(), style).centered());
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        app::{AppState, Modal},
        keymap::KeyMap,
        theme::Theme,
    };
    use ratatui::{Terminal, backend::TestBackend};
    use ytm_core::{
        TrackDuration, VideoId,
        lyrics::{LyricLine, Lyrics},
    };

    fn render_lyrics(s: &AppState, w: u16, h: u16) -> ratatui::buffer::Buffer {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        let theme = Theme::default();
        t.draw(|f| {
            crate::render::render(
                f,
                s,
                &theme,
                &KeyMap::default(),
                &mut crate::widgets::art::ArtCache::disabled(),
            )
        })
        .unwrap();
        t.backend().buffer().clone()
    }

    #[test]
    fn panel_can_switch_scripts_without_changing_sync_or_the_source() {
        use crate::event::{AppEvent, InputAction};
        let lyrics = Lyrics {
            lines: ytm_core::lyrics::parse_lrc("[00:01.00]Hello\n[00:02.25][00:04.00]മഴ, हाँ"),
            synced: true,
            source: "LRCLIB".into(),
        };
        assert_eq!(lyrics.active_line_index(2250), Some(1));
        assert_eq!(lyrics.lines[2].display_text(true), "mazha, haan");
        let mut state = AppState {
            now_playing: Some(ytm_core::Track::stub("v1", "Track")),
            position_ms: 2250,
            ..Default::default()
        };
        state.lyrics.visible = true;
        state.lyrics.lyrics = Some(lyrics.clone());
        let mut terminal = Terminal::new(TestBackend::new(40, 14)).unwrap();
        let mut render = |state: &AppState| {
            terminal
                .draw(|f| {
                    super::draw_panel(f, f.area(), state, &Theme::default(), &KeyMap::default())
                })
                .unwrap();
            terminal
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|cell| cell.symbol())
                .collect::<String>()
        };
        let first = render(&state);
        assert!(first.contains("Romanized") && first.contains("mazha, haan"));
        state.apply(AppEvent::Input(InputAction::ToggleRomanization));
        let original = render(&state);
        assert!(original.contains("Original") && original.contains("മഴ"));
        assert_eq!(state.lyrics.lyrics.as_ref(), Some(&lyrics));
        assert_eq!(state.position_ms, 2250);
        state.apply(AppEvent::Input(InputAction::ToggleRomanization));
        assert_eq!(render(&state), first);
    }

    #[test]
    fn plain_overlay_uses_the_same_script_switch() {
        use crate::event::{AppEvent, InputAction};
        let mut state = AppState {
            modal: Some(Modal::Lyrics {
                video_id: VideoId::from("v1"),
                title: "Track".into(),
                artist: String::new(),
                loading: false,
                lyrics: ytm_core::lyrics::from_plain("Hello, മഴ", "LRCLIB"),
                error: None,
                scroll: 0,
                follow_sync: false,
            }),
            ..Default::default()
        };
        let render = |s: &AppState| {
            render_lyrics(s, 80, 24)
                .content()
                .iter()
                .map(|cell| cell.symbol())
                .collect::<String>()
        };
        assert!(render(&state).contains("Hello, mazha"));
        state.apply(AppEvent::Input(InputAction::ToggleRomanization));
        assert!(render(&state).contains("Hello, മഴ"));
    }

    #[test]
    fn synced_lyrics_highlight_active_line_in_accent_color() {
        let lyrics = Lyrics {
            lines: vec![
                LyricLine::new(Some(0), "First line"),
                LyricLine::new(Some(10_000), "Active chorus"),
                LyricLine::new(Some(20_000), "Next verse"),
            ],
            synced: true,
            source: "LRCLIB".into(),
        };
        let s = AppState {
            position: TrackDuration::from_secs(12),
            modal: Some(Modal::Lyrics {
                video_id: VideoId::from("v1"),
                title: "Roygbiv".into(),
                artist: "Boards of Canada".into(),
                loading: false,
                lyrics: Some(lyrics),
                error: None,
                scroll: 0,
                follow_sync: true,
            }),
            ..Default::default()
        };
        let buf = render_lyrics(&s, 80, 24);
        let text: String = buf.content().iter().map(|c| c.symbol()).collect();
        assert!(text.contains("Lyrics synced"));
        assert!(text.contains("Active chorus"));

        let theme = Theme::default();
        let active_is_accent = buf
            .content()
            .iter()
            .any(|c| c.symbol() == "A" && c.fg == theme.accent);
        assert!(
            active_is_accent,
            "active lyric line should use accent color"
        );
    }

    #[test]
    fn lyrics_overlay_survives_tiny_terminals() {
        let s = AppState {
            modal: Some(Modal::Lyrics {
                video_id: VideoId::from("v1"),
                title: "Song".into(),
                artist: "Artist".into(),
                loading: true,
                lyrics: None,
                error: None,
                scroll: 0,
                follow_sync: true,
            }),
            ..Default::default()
        };
        let _ = render_lyrics(&s, 8, 4);
    }

    #[test]
    fn docked_panel_renders_toggle_when_hidden_and_subsecond_sync_when_visible() {
        use crate::app::LyricsPanel;
        use ytm_core::Track;

        let lyrics = Lyrics {
            lines: vec![
                LyricLine::new(Some(0), "Intro line"),
                LyricLine::new(
                    Some(10_200),
                    "Subsecond precision chorus line that wraps cleanly",
                ),
                LyricLine::new(Some(15_000), "Final verse"),
            ],
            synced: true,
            source: "LRCLIB".into(),
        };

        // Hidden panel with art enabled shows the `[y] lyrics` toggle beneath the reserved art slot.
        let hidden = AppState {
            now_playing: Some(Track::stub("v1", "Catch Catch")),
            lyrics: LyricsPanel {
                visible: false,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut t = Terminal::new(TestBackend::new(140, 40)).unwrap();
        let theme = Theme::default();
        t.draw(|f| {
            crate::render::render(
                f,
                &hidden,
                &theme,
                &KeyMap::default(),
                &mut crate::widgets::art::ArtCache::for_test(),
            )
        })
        .unwrap();
        let hidden_text: String = t
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(hidden_text.contains("[y] lyrics"));

        // Visible panel highlights line 1 at 10_250ms (even though whole-second position is still 10s).
        let visible = AppState {
            now_playing: Some(Track::stub("v1", "Catch Catch")),
            position: TrackDuration::from_secs(10),
            position_ms: 10_250,
            lyrics: LyricsPanel {
                visible: true,
                romanized: true,
                video_id: Some(VideoId::from("v1")),
                loading: false,
                lyrics: Some(lyrics),
                error: None,
                scroll: 0,
                follow_sync: true,
            },
            ..Default::default()
        };
        let buf = render_lyrics(&visible, 140, 40);
        let text: String = buf.content().iter().map(|c| c.symbol()).collect();
        assert!(text.contains("Lyrics"));
        assert!(text.contains("[y] hide"));
        assert!(text.contains("Subsecond precision"));
        assert!(text.contains("wraps cleanly"));
        assert!(
            buf.content()
                .iter()
                .any(|c| c.symbol() == "S" && c.fg == theme.accent),
            "sub-second active line must highlight in accent color"
        );

        // Verify wrapped continuation line is centered (indented from panel left edge)
        // and separated from the next lyric entry by a blank spacer row.
        let panel_x = 140 - 32;
        let panel_rows: Vec<String> = (0..35)
            .map(|y| {
                (panel_x..140)
                    .map(|x| buf.cell((x, y)).unwrap().symbol())
                    .collect::<String>()
            })
            .collect();
        let cont_idx = panel_rows
            .iter()
            .position(|r| r.contains("wraps cleanly"))
            .expect("wrapped continuation row should render");
        assert!(
            panel_rows[cont_idx].starts_with("   "),
            "wrapped 2nd line should be centered, got {:?}",
            panel_rows[cont_idx]
        );
        assert!(
            panel_rows[cont_idx + 1].trim().is_empty(),
            "consecutive lyric entries should have a blank gap row, got {:?}",
            panel_rows[cont_idx + 1]
        );
        assert!(
            panel_rows[cont_idx + 2].trim() == "Final verse"
                && panel_rows[cont_idx + 2].starts_with("   "),
            "next lyric should appear after the gap row, got {:?}",
            panel_rows[cont_idx + 2]
        );
    }

    #[test]
    fn clicking_a_synced_lyric_line_in_panel_or_modal_resolves_its_timestamp() {
        use crate::app::LyricsPanel;
        use ratatui::layout::Rect;
        use ytm_core::Track;

        let lyrics = Lyrics {
            lines: vec![
                LyricLine::new(Some(1_500), "Intro line"),
                LyricLine::new(
                    Some(12_340),
                    "Wrapped chorus line that spans across two visual rows",
                ),
                LyricLine::new(Some(25_000), "Outro line"),
            ],
            synced: true,
            source: "LRCLIB".into(),
        };

        let mut state = AppState {
            now_playing: Some(Track::stub("v1", "Track")),
            position_ms: 1_500,
            lyrics: LyricsPanel {
                visible: true,
                romanized: true,
                video_id: Some(VideoId::from("v1")),
                loading: false,
                lyrics: Some(lyrics.clone()),
                error: None,
                scroll: 0,
                follow_sync: true,
            },
            ..Default::default()
        };

        // Docked panel at y=10..26, width=28:
        // row 10: header, row 11: rule
        // row 12: visual[0] = "Intro line" (1500ms)
        // row 13: visual[1] = blank gap
        // row 14: visual[2] = line 1 first wrapped row (12340ms)
        // row 15: visual[3] = line 1 second wrapped row (12340ms)
        // row 16: visual[4] = blank gap
        // row 17: visual[5] = "Outro line" (25000ms)
        let panel = Rect::new(80, 10, 28, 16);
        assert_eq!(super::timestamp_at_panel_row(panel, 10, &state), None);
        assert_eq!(super::timestamp_at_panel_row(panel, 11, &state), None);
        assert_eq!(
            super::timestamp_at_panel_row(panel, 12, &state),
            Some(1_500)
        );
        assert_eq!(super::timestamp_at_panel_row(panel, 13, &state), None);
        assert_eq!(
            super::timestamp_at_panel_row(panel, 14, &state),
            Some(12_340)
        );
        assert_eq!(
            super::timestamp_at_panel_row(panel, 15, &state),
            Some(12_340),
            "wrapped continuation row must also seek to its line timestamp"
        );
        assert_eq!(super::timestamp_at_panel_row(panel, 16, &state), None);
        assert_eq!(
            super::timestamp_at_panel_row(panel, 17, &state),
            Some(25_000)
        );

        // Plain lyrics never seek.
        state.lyrics.lyrics.as_mut().unwrap().synced = false;
        assert_eq!(super::timestamp_at_panel_row(panel, 12, &state), None);

        // Modal click-to-seek maps inner body rows accurately.
        let modal_state = AppState {
            position_ms: 1_500,
            modal: Some(Modal::Lyrics {
                video_id: VideoId::from("v1"),
                title: "Track".into(),
                artist: "Artist".into(),
                loading: false,
                lyrics: Some(lyrics),
                error: None,
                scroll: 0,
                follow_sync: true,
            }),
            ..Default::default()
        };
        let area = Rect::new(0, 0, 80, 24);
        let rect = super::modal_rect(area).unwrap();
        let inner_x = rect.x + 2;
        let body_y = rect.y + 3; // border(1) + title(1) + rule(1)
        assert_eq!(
            super::timestamp_at_modal_row(area, inner_x, body_y, &modal_state),
            Some(1_500)
        );
        assert_eq!(
            super::timestamp_at_modal_row(area, inner_x, body_y + 1, &modal_state),
            Some(12_340)
        );
        assert_eq!(
            super::timestamp_at_modal_row(area, 0, body_y, &modal_state),
            None,
            "clicks outside the modal must not seek"
        );
    }
}
