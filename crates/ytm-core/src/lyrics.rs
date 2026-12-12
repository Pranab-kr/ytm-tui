//! Live synced (LRC) and plain lyrics fetching + parsing.
//!
//! Queries LRCLIB (free, no API key, rich time-synced LRC catalog) and parses
//! standard `[mm:ss.xx]` timestamps for live highlighting against playback time.

use std::time::Duration;

mod romanize;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LyricLine {
    /// Timestamp in milliseconds when synced; `None` for plain unsynced lyrics.
    pub time_ms: Option<u64>,
    pub text: String,
    reading: Option<String>,
}

impl LyricLine {
    /// Compute the alternative once when loading lyrics, never during redraws.
    pub fn new(time_ms: Option<u64>, text: impl Into<String>) -> Self {
        let text = text.into();
        let reading = romanize::reading(&text);
        Self {
            time_ms,
            text,
            reading,
        }
    }

    pub fn display_text(&self, romanized: bool) -> &str {
        if romanized {
            self.reading.as_deref().unwrap_or(&self.text)
        } else {
            &self.text
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lyrics {
    pub lines: Vec<LyricLine>,
    pub synced: bool,
    pub source: String,
}

impl Lyrics {
    pub fn has_romanization(&self) -> bool {
        self.lines.iter().any(|line| line.reading.is_some())
    }

    /// Index of the active line at `pos_ms` for synced lyrics, using binary search.
    /// Returns `None` for unsynced lyrics or before the first timestamp.
    pub fn active_line_index(&self, pos_ms: u64) -> Option<usize> {
        if !self.synced || self.lines.is_empty() {
            return None;
        }
        let idx = self
            .lines
            .partition_point(|l| l.time_ms.is_some_and(|t| t <= pos_ms));
        idx.checked_sub(1)
    }
}

/// Parse an LRC string into timestamp-sorted `LyricLine`s.
/// Handles `[mm:ss.xx]`, `[mm:ss.xxx]`, `[mm:ss]`, `[offset:±ms]`, and
/// multi-timestamp lines like `[00:12.00][01:20.50]Chorus`. Other metadata tags
/// (`[ar:...]`, `[ti:...]`) are skipped.
pub fn parse_lrc(lrc: &str) -> Vec<LyricLine> {
    let mut out = Vec::new();
    let mut offset_ms: i64 = 0;
    for raw_line in lrc.lines() {
        let mut rest = raw_line.trim();
        if rest.is_empty() {
            continue;
        }
        let mut times = Vec::new();
        while let Some(after_open) = rest.strip_prefix('[') {
            let Some(close) = after_open.find(']') else {
                break;
            };
            let tag = &after_open[..close];
            if let Some(ms) = parse_lrc_timestamp(tag) {
                times.push(ms);
                rest = &after_open[close + 1..];
            } else {
                // Honour LRC `[offset:±ms]` (positive shifts lyrics earlier).
                if let Some((k, v)) = tag.split_once(':')
                    && k.trim().eq_ignore_ascii_case("offset")
                    && let Ok(parsed) = v.trim().parse::<i64>()
                {
                    offset_ms = parsed;
                }
                // Non-timestamp tag like [ar:Artist] — skip the entire metadata line.
                times.clear();
                break;
            }
        }
        if times.is_empty() {
            continue;
        }
        let line = LyricLine::new(None, rest.trim());
        for t in times {
            out.push(LyricLine {
                time_ms: Some(t),
                ..line.clone()
            });
        }
    }
    if offset_ms != 0 {
        for line in &mut out {
            if let Some(t) = line.time_ms.as_mut() {
                *t = (*t as i64 - offset_ms).max(0) as u64;
            }
        }
    }
    out.sort_by_key(|l| l.time_ms.unwrap_or(u64::MAX));
    out
}

fn parse_lrc_timestamp(tag: &str) -> Option<u64> {
    let (min_s, sec_part) = tag.trim().split_once(':')?;
    let mins: u64 = min_s.parse().ok()?;
    let (secs, ms) = if let Some((s, frac)) = sec_part.split_once('.') {
        let secs: u64 = s.parse().ok()?;
        let frac = frac.trim();
        let ms: u64 = match frac.len() {
            0 => 0,
            1 => frac.parse::<u64>().ok()? * 100,
            2 => frac.parse::<u64>().ok()? * 10,
            _ => frac[..3].parse::<u64>().ok()?,
        };
        (secs, ms)
    } else {
        (sec_part.parse::<u64>().ok()?, 0)
    };
    Some(mins * 60_000 + secs * 1_000 + ms)
}

pub fn from_plain(plain: &str, source: impl Into<String>) -> Option<Lyrics> {
    let lines: Vec<LyricLine> = plain
        .lines()
        .map(|l| LyricLine::new(None, l.trim_end()))
        .collect();
    if lines.iter().all(|l| l.text.is_empty()) {
        return None;
    }
    Some(Lyrics {
        lines,
        synced: false,
        source: source.into(),
    })
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct LrcLibItem {
    synced_lyrics: Option<String>,
    plain_lyrics: Option<String>,
    duration: Option<f64>,
    #[serde(default)]
    instrumental: bool,
}

impl LrcLibItem {
    fn into_lyrics(self) -> Option<Lyrics> {
        if self.instrumental {
            return Some(Lyrics {
                lines: vec![LyricLine::new(None, "♪ Instrumental ♪")],
                synced: false,
                source: "LRCLIB".to_owned(),
            });
        }
        if let Some(synced) = self.synced_lyrics.as_deref() {
            let lines = parse_lrc(synced);
            if !lines.is_empty() {
                return Some(Lyrics {
                    lines,
                    synced: true,
                    source: "LRCLIB".to_owned(),
                });
            }
        }
        self.plain_lyrics
            .as_deref()
            .and_then(|p| from_plain(p, "LRCLIB"))
    }
}

/// Strip parenthetical/bracketed suffixes like `(Official Audio)` or `[Remastered]`
/// to improve LRCLIB match rates on YouTube Music titles.
pub fn clean_track_title(title: &str) -> String {
    let mut cleaned = title.trim().to_owned();
    for (open, close) in [('(', ')'), ('[', ']')] {
        while let Some(start) = cleaned.find(open) {
            if let Some(rel_end) = cleaned[start..].find(close) {
                let inner = cleaned[start + 1..start + rel_end].to_ascii_lowercase();
                if inner.contains("official")
                    || inner.contains("video")
                    || inner.contains("audio")
                    || inner.contains("lyric")
                    || inner.contains("remaster")
                    || inner.contains("visualizer")
                    || inner.contains("hd")
                    || inner.contains("4k")
                {
                    cleaned.replace_range(start..=start + rel_end, "");
                    continue;
                }
            }
            break;
        }
    }
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Fetch synced (or fallback plain) lyrics from LRCLIB.
/// Returns `Ok(None)` when no lyrics exist for the track.
pub async fn fetch_lyrics(
    client: &reqwest::Client,
    title: &str,
    artist: &str,
    album: Option<&str>,
    duration_secs: u64,
) -> Result<Option<Lyrics>, String> {
    let clean_title = clean_track_title(title);
    let ua = format!(
        "ytm-tui/{} (https://github.com/Pranab-kr/ytm-tui)",
        env!("CARGO_PKG_VERSION")
    );

    // 1. Exact lookup via /api/get
    let mut params: Vec<(&str, String)> = vec![
        ("track_name", clean_title.clone()),
        ("artist_name", artist.to_owned()),
    ];
    if let Some(alb) = album.filter(|a| !a.trim().is_empty()) {
        params.push(("album_name", alb.to_owned()));
    }
    if duration_secs > 0 {
        params.push(("duration", duration_secs.to_string()));
    }

    let exact = tokio::time::timeout(
        Duration::from_secs(8),
        client
            .get("https://lrclib.net/api/get")
            .header(reqwest::header::USER_AGENT, &ua)
            .query(&params)
            .send(),
    )
    .await;

    if let Ok(Ok(resp)) = exact
        && resp.status().is_success()
        && let Ok(item) = resp.json::<LrcLibItem>().await
        && let Some(lyrics) = item.into_lyrics()
    {
        return Ok(Some(lyrics));
    }

    // 2. Fallback search via /api/search, preferring synced results closest to track duration.
    let search_resp = tokio::time::timeout(
        Duration::from_secs(8),
        client
            .get("https://lrclib.net/api/search")
            .header(reqwest::header::USER_AGENT, &ua)
            .query(&[
                ("track_name", clean_title.as_str()),
                ("artist_name", artist),
            ])
            .send(),
    )
    .await
    .map_err(|_| "lyrics request timed out".to_owned())?
    .map_err(|e| format!("could not fetch lyrics: {e}"))?;

    if !search_resp.status().is_success() {
        return Ok(None);
    }

    let items: Vec<LrcLibItem> = search_resp
        .json()
        .await
        .map_err(|e| format!("invalid lyrics response: {e}"))?;

    let target_dur = duration_secs as f64;
    let best = items.into_iter().min_by_key(|item| {
        let has_synced = item
            .synced_lyrics
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let has_plain = item
            .plain_lyrics
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
            || item.instrumental;
        let tier: u64 = if has_synced {
            0
        } else if has_plain {
            1
        } else {
            2
        };
        let dur_diff = item
            .duration
            .map(|d| (d - target_dur).abs().round() as u64)
            .unwrap_or(999);
        (tier, dur_diff)
    });

    Ok(best.and_then(LrcLibItem::into_lyrics))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standard_and_multi_timestamp_lrc() {
        let lrc = "\
[ar:Boards of Canada]
[ti:Roygbiv]
[00:05.50]First line
[00:10.00][00:25.125]Repeated chorus
[00:15.00]Middle line
";
        let lines = parse_lrc(lrc);
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0].time_ms, Some(5_500));
        assert_eq!(lines[0].text, "First line");
        assert_eq!(lines[1].time_ms, Some(10_000));
        assert_eq!(lines[1].text, "Repeated chorus");
        assert_eq!(lines[2].time_ms, Some(15_000));
        assert_eq!(lines[3].time_ms, Some(25_125));
        assert_eq!(lines[3].text, "Repeated chorus");
    }

    #[test]
    fn active_line_tracks_playback_position() {
        let lyrics = Lyrics {
            lines: parse_lrc("[00:05.00]A\n[00:10.00]B\n[00:20.00]C\n"),
            synced: true,
            source: "test".into(),
        };
        assert_eq!(lyrics.active_line_index(4_999), None);
        assert_eq!(lyrics.active_line_index(5_000), Some(0));
        assert_eq!(lyrics.active_line_index(12_000), Some(1));
        assert_eq!(lyrics.active_line_index(99_000), Some(2));
    }

    #[test]
    fn cleans_youtube_noise_suffixes_from_titles() {
        assert_eq!(
            clean_track_title("Bohemian Rhapsody (Official Video) [Remastered 2011]"),
            "Bohemian Rhapsody"
        );
        assert_eq!(
            clean_track_title("Clair de Lune (feat. Orchestra)"),
            "Clair de Lune (feat. Orchestra)"
        );
    }

    #[test]
    fn parse_lrc_honors_positive_and_negative_offset_tags() {
        // Positive offset shifts lyrics earlier; clamps at 0.
        let pos = parse_lrc("[offset:500]\n[00:00.20]Early\n[00:10.00]Main\n");
        assert_eq!(pos[0].time_ms, Some(0));
        assert_eq!(pos[1].time_ms, Some(9_500));

        // Negative offset shifts lyrics later.
        let neg = parse_lrc("[offset:-350]\n[00:05.00]Delayed\n");
        assert_eq!(neg[0].time_ms, Some(5_350));
    }
}
