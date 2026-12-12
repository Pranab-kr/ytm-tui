//! Live synced lyrics overlay (`y`). Highlights the active lyric line against
//! `AppState::position`, supports manual scrolling, and degrades cleanly to
//! plain lyrics or an empty-state message when none are available.

use crate::{
    app::{AppState, Modal},
    theme::Theme,
    util::text::{display_width, truncate_to_width, wrap_to_width},
};
use ratatui::{
    Frame,
    layout::{Alignment, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph},
};

const MAX_WIDTH: u16 = 76;

pub fn draw(f: &mut Frame, area: Rect, s: &AppState, t: &Theme) {
    let Some(Modal::Lyrics {
        title,
        artist,
        loading,
        lyrics,
        error,
        scroll,
        follow_sync,
        ..
    }) = &s.modal
    else {
        return;
    };

    if area.width < 12 || area.height < 6 {
        return;
    }

    let w = (area.width * 78 / 100).clamp(36, MAX_WIDTH).min(area.width);
    let h = (area.height * 80 / 100).max(8).min(area.height);
    let rect = Rect::new(
        area.x + area.width.saturating_sub(w) / 2,
        area.y + area.height.saturating_sub(h) / 2,
        w,
        h,
    );

    let mode_tag = if *loading {
        " loading… "
    } else if let Some(l) = lyrics {
        if l.synced { " synced " } else { " plain " }
    } else {
        ""
    };

    let heading = format!(" Lyrics{mode_tag}");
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
        push_centered_note(&mut lines, body_h, "Fetching lyrics…", base_bg.fg(t.fg_dim));
    } else if let Some(err) = error {
        push_centered_note(
            &mut lines,
            body_h,
            &truncate_to_width(err, iw),
            base_bg.fg(t.error),
        );
    } else if let Some(l) = lyrics
        && !l.lines.is_empty()
    {
        let total = l.lines.len();
        if l.synced {
            let pos_ms = s.effective_position_ms();
            let active = l.active_line_index(pos_ms);
            let start = if *follow_sync {
                active
                    .map(|idx| idx.saturating_sub(body_h / 2))
                    .unwrap_or(0)
                    .min(total.saturating_sub(body_h))
            } else {
                (*scroll).min(total.saturating_sub(body_h))
            };
            let end = (start + body_h).min(total);

            for (idx, line) in l.lines.iter().enumerate().take(end).skip(start) {
                let text = if line.text.is_empty() {
                    "\u{266A}".to_owned()
                } else {
                    truncate_to_width(&line.text, iw)
                };
                let style = match active {
                    Some(a) if idx == a => base_bg.fg(t.accent).add_modifier(Modifier::BOLD),
                    Some(a) if idx < a => base_bg.fg(t.fg_dim),
                    _ => base_bg.fg(t.fg),
                };
                lines.push(Line::from(Span::styled(text, style)));
            }
        } else {
            let start = (*scroll).min(total.saturating_sub(body_h));
            let end = (start + body_h).min(total);
            for line in &l.lines[start..end] {
                lines.push(Line::from(Span::styled(
                    truncate_to_width(&line.text, iw),
                    base_bg.fg(t.fg),
                )));
            }
        }
        while lines.len() < 2 + body_h {
            lines.push(Line::from(Span::styled("", base_bg)));
        }
    } else {
        push_centered_note(
            &mut lines,
            body_h,
            "No lyrics found for this track",
            base_bg.fg(t.fg_dim),
        );
    }

    let footer = if lyrics.as_ref().is_some_and(|l| l.synced) && !*follow_sync {
        "[j/k] scroll   [c] re-sync   [y/esc] close"
    } else {
        "[j/k] scroll   [y/esc] close"
    };
    lines.push(
        Line::from(Span::styled(
            truncate_to_width(footer, iw),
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

/// Docked live-lyrics panel rendered directly beneath the right-side album art.
///
/// Row 0 is always the clickable toggle bar (`[y] lyrics` when hidden, or
/// `Lyrics · synced   [y] hide` when shown) so users can toggle lyrics on/off
/// without leaving the track list or shifting the layout.
pub fn draw_panel(f: &mut Frame, area: Rect, s: &AppState, t: &Theme) {
    if area.width < 6 || area.height == 0 {
        return;
    }

    let iw = area.width as usize;
    let base_bg = if t.bg != Color::Reset {
        Style::default().bg(t.bg)
    } else {
        Style::default()
    };

    if !s.lyrics.visible {
        let toggle = Line::from(Span::styled(
            truncate_to_width("[y] lyrics", iw),
            base_bg.fg(t.fg_dim),
        ));
        f.render_widget(Paragraph::new(vec![toggle]).style(base_bg), area);
        return;
    }

    let mut lines: Vec<Line> = Vec::with_capacity(area.height as usize);

    // Row 0: Header ("Lyrics · synced") + right-aligned "[y] hide" toggle hint.
    let status_tag = if s.lyrics.loading {
        " · …"
    } else if let Some(l) = &s.lyrics.lyrics {
        if l.synced { " · synced" } else { " · plain" }
    } else {
        ""
    };
    let toggle_label = "[y] hide";
    let toggle_w = display_width(toggle_label);
    let left_budget = iw.saturating_sub(toggle_w + 1);
    let left_raw = format!("Lyrics{status_tag}");
    let left_text = truncate_to_width(&left_raw, left_budget);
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
            Span::styled(rest_part.to_owned(), base_bg.fg(t.fg_dim)),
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
        base_bg.fg(t.fg_dim),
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
        struct VisualRow {
            src_idx: Option<usize>,
            text: String,
            continuation: bool,
        }

        // Expand logical lyric lines into display-width-wrapped visual rows,
        // adding a 1-row blank gap between consecutive lyric entries and
        // centering wrapped 2nd+ continuation lines under their parent line.
        let mut visual: Vec<VisualRow> = Vec::with_capacity(l.lines.len() * 2);
        for (idx, line) in l.lines.iter().enumerate() {
            let trimmed = line.text.trim();
            let needs_gap = !visual.is_empty() && visual.last().is_some_and(|v| !v.text.is_empty());
            if trimmed.is_empty() {
                if l.synced {
                    if needs_gap {
                        visual.push(VisualRow {
                            src_idx: None,
                            text: String::new(),
                            continuation: false,
                        });
                    }
                    visual.push(VisualRow {
                        src_idx: Some(idx),
                        text: "\u{266A}".to_owned(),
                        continuation: true,
                    });
                } else if needs_gap {
                    visual.push(VisualRow {
                        src_idx: None,
                        text: String::new(),
                        continuation: false,
                    });
                }
            } else {
                if needs_gap {
                    visual.push(VisualRow {
                        src_idx: None,
                        text: String::new(),
                        continuation: false,
                    });
                }
                for (seg_idx, seg) in wrap_to_width(trimmed, iw).into_iter().enumerate() {
                    visual.push(VisualRow {
                        src_idx: Some(idx),
                        text: seg,
                        continuation: seg_idx > 0,
                    });
                }
            }
        }

        let total = visual.len();
        if l.synced {
            let pos_ms = s.effective_position_ms();
            let active = l.active_line_index(pos_ms);
            // Anchor the active line slightly above vertical center so upcoming
            // lines stay easy to read ahead.
            let anchor = (body_h * 2) / 5;
            let start = active
                .and_then(|a| visual.iter().position(|v| v.src_idx == Some(a)))
                .map(|vis_idx| vis_idx.saturating_sub(anchor))
                .unwrap_or(0)
                .min(total.saturating_sub(body_h));
            let end = (start + body_h).min(total);

            for v in &visual[start..end] {
                let Some(src_idx) = v.src_idx else {
                    lines.push(Line::from(Span::styled("", base_bg)));
                    continue;
                };
                let style = match active {
                    Some(a) if src_idx == a => base_bg.fg(t.accent).add_modifier(Modifier::BOLD),
                    Some(a) if src_idx < a => base_bg.fg(t.fg_dim),
                    _ => base_bg.fg(t.fg),
                };
                let line = Line::from(Span::styled(v.text.clone(), style));
                lines.push(if v.continuation {
                    line.alignment(Alignment::Center)
                } else {
                    line
                });
            }
        } else {
            let start = s.lyrics.scroll.min(total.saturating_sub(body_h));
            let end = (start + body_h).min(total);
            for v in &visual[start..end] {
                if v.src_idx.is_none() {
                    lines.push(Line::from(Span::styled("", base_bg)));
                    continue;
                }
                let line = Line::from(Span::styled(v.text.clone(), base_bg.fg(t.fg)));
                lines.push(if v.continuation {
                    line.alignment(Alignment::Center)
                } else {
                    line
                });
            }
        }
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
        lines.push(Line::from(Span::styled(msg.to_owned(), style)));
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
    fn synced_lyrics_highlight_active_line_in_accent_color() {
        let lyrics = Lyrics {
            lines: vec![
                LyricLine {
                    time_ms: Some(0),
                    text: "First line".into(),
                },
                LyricLine {
                    time_ms: Some(10_000),
                    text: "Active chorus".into(),
                },
                LyricLine {
                    time_ms: Some(20_000),
                    text: "Next verse".into(),
                },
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
                LyricLine {
                    time_ms: Some(0),
                    text: "Intro line".into(),
                },
                LyricLine {
                    time_ms: Some(10_200),
                    text: "Subsecond precision chorus line that wraps cleanly".into(),
                },
                LyricLine {
                    time_ms: Some(15_000),
                    text: "Final verse".into(),
                },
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
                video_id: Some(VideoId::from("v1")),
                loading: false,
                lyrics: Some(lyrics),
                error: None,
                scroll: 0,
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
            panel_rows[cont_idx + 2].starts_with("Final verse"),
            "next lyric should appear after the gap row, got {:?}",
            panel_rows[cont_idx + 2]
        );
    }
}
