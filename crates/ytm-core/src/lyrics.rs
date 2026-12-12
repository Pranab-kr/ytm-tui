//! Live synced (LRC) and plain lyrics fetching + parsing.
//!
//! Queries LRCLIB (free, no API key, rich time-synced LRC catalog) and parses
//! standard `[mm:ss.xx]` timestamps for live highlighting against playback time.

use std::borrow::Cow;
use std::collections::HashMap;
use std::time::Duration;

mod romanize;

const USER_AGENT: &str = concat!(
    "ytm-tui/",
    env!("CARGO_PKG_VERSION"),
    " (https://github.com/Pranab-kr/ytm-tui)"
);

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

    /// Reconstruct a cached line without re-running local romanization.
    pub fn from_parts(time_ms: Option<u64>, text: String, reading: Option<String>) -> Self {
        Self {
            time_ms,
            text,
            reading,
        }
    }

    pub fn reading(&self) -> Option<&str> {
        self.reading.as_deref()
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
    let mut times = Vec::new();
    let mut reading_cache: HashMap<&str, Option<String>> = HashMap::new();
    for raw_line in lrc.lines() {
        let mut rest = raw_line.trim();
        if rest.is_empty() {
            continue;
        }
        times.clear();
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
        let text_str = rest.trim();
        let reading = if text_str.is_ascii() {
            None
        } else {
            reading_cache
                .entry(text_str)
                .or_insert_with(|| romanize::reading(text_str))
                .clone()
        };
        if times.len() == 1 {
            out.push(LyricLine {
                time_ms: Some(times[0]),
                text: text_str.to_owned(),
                reading,
            });
        } else {
            let line = LyricLine {
                time_ms: None,
                text: text_str.to_owned(),
                reading,
            };
            for &t in &times {
                out.push(LyricLine {
                    time_ms: Some(t),
                    ..line.clone()
                });
            }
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
            _ => frac.get(..3)?.parse::<u64>().ok()?,
        };
        (secs, ms)
    } else {
        (sec_part.parse::<u64>().ok()?, 0)
    };
    Some(mins * 60_000 + secs * 1_000 + ms)
}

pub fn from_plain(plain: &str, source: impl Into<String>) -> Option<Lyrics> {
    let mut reading_cache: HashMap<&str, Option<String>> = HashMap::new();
    let lines: Vec<LyricLine> = plain
        .lines()
        .map(|l| {
            let text_str = l.trim_end();
            let reading = if text_str.is_ascii() {
                None
            } else {
                reading_cache
                    .entry(text_str)
                    .or_insert_with(|| romanize::reading(text_str))
                    .clone()
            };
            LyricLine {
                time_ms: None,
                text: text_str.to_owned(),
                reading,
            }
        })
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
                lines: vec![LyricLine::from_parts(
                    None,
                    "♪ Instrumental ♪".to_owned(),
                    None,
                )],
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
        let mut cursor = 0usize;
        while cursor < cleaned.len() {
            let Some(rel_start) = cleaned[cursor..].find(open) else {
                break;
            };
            let start = cursor + rel_start;
            let Some(rel_end) = cleaned[start..].find(close) else {
                break;
            };
            let end = start + rel_end;
            let inner = cleaned[start + open.len_utf8()..end].to_ascii_lowercase();
            if inner.contains("official")
                || inner.contains("video")
                || inner.contains("audio")
                || inner.contains("lyric")
                || inner.contains("remaster")
                || inner.contains("visualizer")
                || inner.contains("hd")
                || inner.contains("4k")
            {
                cleaned.replace_range(start..=end, "");
                cursor = start;
            } else {
                cursor = end + close.len_utf8();
            }
        }
    }
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Strip YouTube auto-generated `" - Topic"` channel suffixes from artist names.
pub fn clean_artist_name(artist: &str) -> &str {
    let trimmed = artist.trim();
    if trimmed.len() > 8
        && trimmed
            .as_bytes()
            .get(trimmed.len() - 8..)
            .is_some_and(|s| s.eq_ignore_ascii_case(b" - topic"))
    {
        trimmed[..trimmed.len() - 8].trim_end()
    } else {
        trimmed
    }
}

fn pick_best_lrclib_item(items: Vec<LrcLibItem>, duration_secs: u64) -> Option<LrcLibItem> {
    let target_dur = duration_secs as f64;
    items
        .into_iter()
        .filter(|item| {
            let has_text = item
                .synced_lyrics
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
                || item
                    .plain_lyrics
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty())
                || item.instrumental;
            if !has_text {
                return false;
            }
            // Reject wildly mismatched lengths (e.g. a 9-minute live medley for a 3-minute song).
            if duration_secs > 0
                && let Some(d) = item.duration
                && (d - target_dur).abs() > 25.0
            {
                return false;
            }
            true
        })
        .min_by_key(|item| {
            let has_synced = item
                .synced_lyrics
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty());
            let tier: u64 = if has_synced { 0 } else { 1 };
            let dur_diff = if duration_secs == 0 {
                0
            } else {
                item.duration
                    .map(|d| (d - target_dur).abs().round() as u64)
                    .unwrap_or(999)
            };
            (tier, dur_diff)
        })
}

async fn search_lrclib(
    client: &reqwest::Client,
    params: &[(&str, &str)],
    duration_secs: u64,
) -> Result<Option<LrcLibItem>, String> {
    let resp = tokio::time::timeout(Duration::from_secs(8), async {
        let resp = client
            .get("https://lrclib.net/api/search")
            .header(reqwest::header::USER_AGENT, USER_AGENT)
            .query(params)
            .send()
            .await
            .map_err(|e| format!("could not fetch lyrics: {e}"))?;
        if !resp.status().is_success() {
            return Ok::<Option<LrcLibItem>, String>(None);
        }
        let items: Vec<LrcLibItem> = resp
            .json()
            .await
            .map_err(|e| format!("invalid lyrics response: {e}"))?;
        Ok(pick_best_lrclib_item(items, duration_secs))
    })
    .await
    .map_err(|_| "lyrics request timed out".to_owned())??;
    Ok(resp)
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
    let clean_artist = clean_artist_name(artist);

    // 1. Exact lookup via /api/get (timeout covers both headers and JSON body).
    let mut params: Vec<(&str, Cow<'_, str>)> = vec![
        ("track_name", Cow::Borrowed(&clean_title)),
        ("artist_name", Cow::Borrowed(clean_artist)),
    ];
    if let Some(alb) = album.filter(|a| !a.trim().is_empty()) {
        params.push(("album_name", Cow::Borrowed(alb)));
    }
    let dur_str = (duration_secs > 0).then(|| duration_secs.to_string());
    if let Some(ref d) = dur_str {
        params.push(("duration", Cow::Borrowed(d)));
    }

    let exact_item = tokio::time::timeout(Duration::from_secs(8), async {
        let resp = client
            .get("https://lrclib.net/api/get")
            .header(reqwest::header::USER_AGENT, USER_AGENT)
            .query(&params)
            .send()
            .await
            .map_err(|e| format!("could not fetch lyrics: {e}"))?;
        if !resp.status().is_success() {
            return Ok::<Option<LrcLibItem>, String>(None);
        }
        match resp.json::<LrcLibItem>().await {
            Ok(item) => Ok(Some(item)),
            Err(_) => Ok(None),
        }
    })
    .await
    .map_err(|_| "lyrics request timed out".to_owned())??;

    if let Some(item) = exact_item {
        let lyrics = tokio::task::spawn_blocking(move || item.into_lyrics())
            .await
            .unwrap_or(None);
        if lyrics.is_some() {
            return Ok(lyrics);
        }
    }

    // 2. Structured fallback search via /api/search.
    let mut best = search_lrclib(
        client,
        &[("track_name", &clean_title), ("artist_name", clean_artist)],
        duration_secs,
    )
    .await?;

    // 3. Free-text fallback for uploads titled "Artist - Song" or alternate credits.
    if best.is_none() && !clean_title.is_empty() {
        let combined =
            if clean_artist.is_empty() || clean_artist.eq_ignore_ascii_case("unknown artist") {
                clean_title.clone()
            } else {
                format!("{clean_title} {clean_artist}")
            };
        best = search_lrclib(client, &[("q", &combined)], duration_secs).await?;
    }

    match best {
        Some(item) => Ok(tokio::task::spawn_blocking(move || item.into_lyrics())
            .await
            .unwrap_or(None)),
        None => Ok(None),
    }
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
        assert_eq!(
            clean_track_title("Song (feat. Artist) (Official Video)"),
            "Song (feat. Artist)"
        );
        assert_eq!(
            clean_artist_name("Boards of Canada - Topic"),
            "Boards of Canada"
        );
        assert_eq!(clean_artist_name("Daft Punk"), "Daft Punk");
    }

    #[test]
    fn malformed_utf8_lrc_fractional_timestamp_does_not_panic() {
        assert!(parse_lrc("[00:12.éé]Broken line").is_empty());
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
