//! Turns a VideoId into a playable audio URL by shelling out to yt-dlp.
//!
//! Isolated on purpose: yt-dlp breaking is the single most likely runtime
//! failure, and this is the only file that needs to change when it does.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::Deserialize;
use tokio::sync::broadcast;
use ytm_core::VideoId;

use crate::storage::YTDLP_AUDIO_FORMAT;

/// Resolved URLs are valid ~6h upstream; expire at 4h so playback never
/// starts with a URL that dies mid-track.
pub const TTL_SECS: i64 = 4 * 60 * 60;

/// Hard upper bound on the in-memory URL cache so long sessions never leak RAM.
const MAX_CACHE_ENTRIES: usize = 256;

/// Subprocess timeout for a single `yt-dlp -g` invocation.
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(18);

/// Timeout for the best-effort YouTube InnerTube loudness metadata lookup.
const LOUDNESS_TIMEOUT: Duration = Duration::from_secs(3);

/// Hard upper bound on the in-memory per-track loudness cache.
const MAX_LOUDNESS_ENTRIES: usize = 2048;

/// Resolved playable stream URL paired with optional absolute track loudness (LUFS).
#[derive(Debug, Clone)]
pub struct ResolvedStream {
    pub url: String,
    pub loudness_db: Option<f32>,
}

/// Minimal schema for `/youtubei/v1/player` — ignores the ~200 KB of formats,
/// storyboards, and captions so loudness lookup parses in microseconds.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlayerLoudnessResp {
    player_config: Option<PlayerConfig>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlayerConfig {
    audio_config: Option<AudioConfig>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AudioConfig {
    perceptual_loudness_db: Option<f64>,
    loudness_db: Option<f64>,
}

impl AudioConfig {
    fn into_lufs(self) -> Option<f32> {
        let lufs = self
            .perceptual_loudness_db
            .map(|v| v as f32)
            .or_else(|| self.loudness_db.map(|rel| -14.0 + rel as f32))?;
        (lufs.is_finite() && (-60.0..=10.0).contains(&lufs)).then_some(lufs)
    }
}

/// Extract absolute track integrated loudness (LUFS) from a YouTube InnerTube
/// `/youtubei/v1/player` JSON response (`playerConfig.audioConfig`).
///
/// Prefers `perceptualLoudnessDb` (absolute LUFS, e.g. `-7.16`). Falls back to
/// `loudnessDb` (dB relative to YouTube's `-14.0 LUFS` reference, so
/// `lufs = -14.0 + loudnessDb`).
pub fn parse_youtube_loudness_lufs(json: &serde_json::Value) -> Option<f32> {
    let audio_cfg = json.get("playerConfig")?.get("audioConfig")?;
    let lufs = audio_cfg
        .get("perceptualLoudnessDb")
        .and_then(|v| v.as_f64())
        .map(|v| v as f32)
        .or_else(|| {
            audio_cfg
                .get("loudnessDb")
                .and_then(|v| v.as_f64())
                .map(|rel| -14.0 + rel as f32)
        })?;
    (lufs.is_finite() && (-60.0..=10.0).contains(&lufs)).then_some(lufs)
}

/// Serializes writes to the derived Netscape cookie jar so concurrent threads
/// never collide on Windows or serve a half-written file to `yt-dlp`.
static COOKIE_JAR_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, thiserror::Error)]
pub enum ResolveError {
    #[error("yt-dlp is not installed or not on PATH — install it to play audio")]
    NotInstalled,
    #[error("yt-dlp could not find an audio stream for this track")]
    NoAudioStream,
    #[error("yt-dlp failed: {0}")]
    Failed(String),
}

struct Entry {
    url: String,
    fetched_at: i64,
    used_cookies: bool,
}

type InFlightMap = HashMap<VideoId, broadcast::Sender<Result<ResolvedStream, ResolveError>>>;

struct InFlightGuard<'a> {
    map: &'a Mutex<InFlightMap>,
    id: VideoId,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        self.map
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&self.id);
    }
}

pub struct StreamResolver {
    http_client: reqwest::Client,
    cache: Mutex<HashMap<VideoId, Entry>>,
    /// Maps `VideoId -> Some(lufs)` for known loudness or `None` for negative-cached misses.
    loudness_cache: Mutex<HashMap<VideoId, Option<f32>>>,
    /// Single-flight deduplication so concurrent primary + prefetch resolves share one `yt-dlp`.
    in_flight: Mutex<InFlightMap>,
    /// A Netscape cookie jar for yt-dlp, if cookie auth is configured.
    cookie_jar: Mutex<Option<PathBuf>>,
    /// Tracks whether we created a temp jar file that must be deleted on `Drop`.
    owned_temp_jar: Mutex<Option<PathBuf>>,
    /// Set to true once an anonymous resolve hits YouTube's bot check so later
    /// tracks skip the wasted anonymous `yt-dlp` cold start.
    session_prefers_cookies: AtomicBool,
}

/// Convert a raw `Cookie:` header into the Netscape jar format yt-dlp wants — the
/// two are not interchangeable, so deriving one saves exporting cookies twice.
/// Strips any leading UTF-8 BOM or `"Cookie:"` header label.
pub fn netscape_from_header(header: &str) -> Option<String> {
    const EXPIRY: &str = "2147483647";
    let header = header.trim_start_matches('\u{FEFF}').trim();
    let header = header
        .strip_prefix("Cookie:")
        .or_else(|| header.strip_prefix("cookie:"))
        .unwrap_or(header);

    let mut out = String::with_capacity(header.len().saturating_add(128));
    out.push_str("# Netscape HTTP Cookie File\n");
    let mut any = false;
    for pair in header.split(';') {
        let pair = pair.trim();
        let Some((name, value)) = pair.split_once('=') else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let _ = writeln!(
            out,
            ".youtube.com\tTRUE\t/\tTRUE\t{EXPIRY}\t{name}\t{}",
            value.trim()
        );
        any = true;
    }
    any.then_some(out)
}

impl Default for StreamResolver {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for StreamResolver {
    fn drop(&mut self) {
        if let Some(temp) = self
            .owned_temp_jar
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            let _ = std::fs::remove_file(temp);
        }
    }
}

/// Ensure the cookie file is in Netscape format suitable for `yt-dlp --cookies`.
/// If the file is already a Netscape cookie jar, returns the path unchanged.
/// If it's a raw `Cookie:` header, converts it atomically into a temp Netscape file.
pub fn ensure_netscape_cookie_jar(path: &Path) -> Option<PathBuf> {
    let _guard = COOKIE_JAR_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let meta_in = path.metadata().ok()?;

    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut hasher);
    let path_hash = hasher.finish();
    let out = std::env::temp_dir().join(format!(
        "ytm-tui-cookies-{}-{:016x}.txt",
        std::process::id(),
        path_hash
    ));

    // Check freshness before reading the source file on disk.
    let is_fresh = match out.metadata() {
        Ok(meta_out) => match (meta_in.modified(), meta_out.modified()) {
            (Ok(m_in), Ok(m_out)) => m_out >= m_in && meta_out.len() > 0,
            _ => false,
        },
        _ => false,
    };
    if is_fresh {
        return Some(out);
    }

    let Ok(content) = std::fs::read_to_string(path) else {
        return None;
    };
    let clean = content.trim_start_matches('\u{FEFF}');
    if clean.starts_with("# Netscape") || clean.starts_with("# HTTP Cookie File") {
        // If there was no BOM, reuse the file directly.
        if clean.len() == content.len() {
            return Some(path.to_path_buf());
        }
    }

    let jar = if clean.starts_with("# Netscape") || clean.starts_with("# HTTP Cookie File") {
        clean.to_owned()
    } else {
        netscape_from_header(clean)?
    };

    let tmp = std::env::temp_dir().join(format!(
        "ytm-tui-cookies-{}-{:016x}.tmp",
        std::process::id(),
        path_hash
    ));
    if std::fs::write(&tmp, jar).is_ok() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        if std::fs::rename(&tmp, &out).is_ok() {
            Some(out)
        } else {
            let _ = std::fs::remove_file(&tmp);
            None
        }
    } else {
        let _ = std::fs::remove_file(&tmp);
        None
    }
}

impl StreamResolver {
    pub fn new() -> Self {
        Self::with_client(crate::stream_spool::build_stream_client())
    }

    pub fn with_client(http_client: reqwest::Client) -> Self {
        Self {
            http_client,
            cache: Mutex::new(HashMap::new()),
            loudness_cache: Mutex::new(HashMap::new()),
            in_flight: Mutex::new(HashMap::new()),
            cookie_jar: Mutex::new(None),
            owned_temp_jar: Mutex::new(None),
            session_prefers_cookies: AtomicBool::new(false),
        }
    }

    pub fn cached_loudness(&self, id: &VideoId) -> Option<f32> {
        self.loudness_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(id)
            .copied()
            .flatten()
    }

    fn loudness_lookup(&self, id: &VideoId) -> Option<Option<f32>> {
        self.loudness_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(id)
            .copied()
    }

    fn insert_loudness_entry(&self, id: VideoId, value: Option<f32>) {
        let mut g = self
            .loudness_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if g.len() >= MAX_LOUDNESS_ENTRIES
            && !g.contains_key(&id)
            && let Some(evict) = g.keys().next().cloned()
        {
            g.remove(&evict);
        }
        g.insert(id, value);
    }

    pub fn cache_loudness(&self, id: VideoId, lufs: f32) {
        if !lufs.is_finite() || !(-60.0..=10.0).contains(&lufs) {
            return;
        }
        self.insert_loudness_entry(id, Some(lufs));
    }

    /// Best-effort fetch of YouTube's precomputed integrated track loudness (LUFS).
    /// Returns `None` on network/API failure without affecting playback.
    pub async fn fetch_loudness_lufs(&self, id: &VideoId) -> Option<f32> {
        if let Some(cached) = self.loudness_lookup(id) {
            return cached;
        }

        let body = serde_json::json!({
            "videoId": id.as_str(),
            "context": {
                "client": {
                    "clientName": "ANDROID",
                    "clientVersion": "20.10.38",
                    "hl": "en",
                    "gl": "US"
                }
            }
        });

        let resp = tokio::time::timeout(
            LOUDNESS_TIMEOUT,
            self.http_client
                .post("https://www.youtube.com/youtubei/v1/player?prettyPrint=false")
                .json(&body)
                .send(),
        )
        .await
        .ok()?
        .ok()?;

        if !resp.status().is_success() {
            return None;
        }

        let parsed: PlayerLoudnessResp = tokio::time::timeout(LOUDNESS_TIMEOUT, resp.json())
            .await
            .ok()?
            .ok()?;

        let lufs = parsed
            .player_config
            .and_then(|pc| pc.audio_config)
            .and_then(AudioConfig::into_lufs);
        self.insert_loudness_entry(id.clone(), lufs);
        lufs
    }

    /// Point yt-dlp at cookies derived from the API's cookie file. The jar is written
    /// once and reused rather than converted per resolve.
    pub fn use_cookie_header_file(&self, path: &Path) {
        if let Some(out) = ensure_netscape_cookie_jar(path) {
            if out != path {
                *self
                    .owned_temp_jar
                    .lock()
                    .unwrap_or_else(|p| p.into_inner()) = Some(out.clone());
            }
            *self.cookie_jar.lock().unwrap_or_else(|p| p.into_inner()) = Some(out);
        }
    }

    pub fn cookie_jar(&self) -> Option<PathBuf> {
        self.cookie_jar
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Cached URL if present and still inside the TTL.
    pub fn cached_at(&self, id: &VideoId, now_unix: i64) -> Option<String> {
        let g = self.cache.lock().unwrap_or_else(|p| p.into_inner());
        let e = g.get(id)?;
        (now_unix - e.fetched_at < TTL_SECS).then(|| e.url.clone())
    }

    pub fn invalidate(&self, id: &VideoId) -> Option<bool> {
        self.cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(id)
            .map(|e| e.used_cookies)
    }

    #[doc(hidden)]
    pub fn insert_for_test(&self, id: &VideoId, url: &str, at: i64) {
        self.insert_entry(id.clone(), url.to_owned(), at, false);
    }

    fn insert_entry(&self, id: VideoId, url: String, now: i64, used_cookies: bool) {
        let mut g = self.cache.lock().unwrap_or_else(|p| p.into_inner());
        if g.len() >= MAX_CACHE_ENTRIES {
            // Drop expired entries first; if still full, evict oldest entries.
            g.retain(|_, e| now - e.fetched_at < TTL_SECS);
            if g.len() >= MAX_CACHE_ENTRIES {
                let oldest = g
                    .iter()
                    .min_by_key(|(_, e)| e.fetched_at)
                    .map(|(k, _)| k.clone());
                if let Some(k) = oldest {
                    g.remove(&k);
                }
            }
        }
        g.insert(
            id,
            Entry {
                url,
                fetched_at: now,
                used_cookies,
            },
        );
    }

    pub async fn resolve(&self, id: &VideoId) -> Result<String, ResolveError> {
        self.resolve_with_auth_preference(id, None).await
    }

    pub async fn resolve_with_auth_preference(
        &self,
        id: &VideoId,
        prefer_cookies: Option<bool>,
    ) -> Result<String, ResolveError> {
        self.resolve_stream_with_auth_preference(id, prefer_cookies)
            .await
            .map(|s| s.url)
    }

    pub async fn resolve_stream(&self, id: &VideoId) -> Result<ResolvedStream, ResolveError> {
        self.resolve_stream_with_auth_preference(id, None).await
    }

    /// Resolve both the direct audio stream URL and YouTube's precomputed
    /// track loudness (LUFS). Runs the lightweight loudness lookup concurrently
    /// with `yt-dlp` so it adds zero latency in the normal case and never blocks
    /// playback if unavailable.
    pub async fn resolve_stream_with_auth_preference(
        &self,
        id: &VideoId,
        prefer_cookies: Option<bool>,
    ) -> Result<ResolvedStream, ResolveError> {
        self.resolve_stream_with_options(id, prefer_cookies, true)
            .await
    }

    /// Resolve a stream URL with explicit auth preference and optional loudness
    /// lookup. Concurrent calls for the same `VideoId` coalesce onto a single
    /// `yt-dlp` subprocess via single-flight deduplication.
    pub async fn resolve_stream_with_options(
        &self,
        id: &VideoId,
        prefer_cookies: Option<bool>,
        need_loudness: bool,
    ) -> Result<ResolvedStream, ResolveError> {
        loop {
            let now = now_unix();
            if let Some(url) = self.cached_at(id, now) {
                let loudness_db = if !need_loudness {
                    self.cached_loudness(id)
                } else {
                    match self.loudness_lookup(id) {
                        Some(v) => v,
                        None => tokio::time::timeout(
                            Duration::from_millis(500),
                            self.fetch_loudness_lufs(id),
                        )
                        .await
                        .ok()
                        .flatten(),
                    }
                };
                return Ok(ResolvedStream { url, loudness_db });
            }

            // Single-flight: join an already-running resolve for the same track
            // unless the caller explicitly requested an alternate cookie preference
            // (e.g., retry after 403).
            enum Flight {
                Leader(broadcast::Sender<Result<ResolvedStream, ResolveError>>),
                Follower(broadcast::Receiver<Result<ResolvedStream, ResolveError>>),
            }
            let flight = if prefer_cookies.is_some() {
                None
            } else {
                let mut map = self.in_flight.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(tx) = map.get(id) {
                    Some(Flight::Follower(tx.subscribe()))
                } else {
                    let (tx, _) = broadcast::channel(1);
                    map.insert(id.clone(), tx.clone());
                    Some(Flight::Leader(tx))
                }
            };

            if let Some(Flight::Follower(mut rx)) = flight {
                match rx.recv().await {
                    Ok(res) => return res,
                    // Leader was cancelled (e.g., skipped); retry as leader.
                    Err(_) => continue,
                }
            }

            let _guard = match &flight {
                Some(Flight::Leader(_)) => Some(InFlightGuard {
                    map: &self.in_flight,
                    id: id.clone(),
                }),
                _ => None,
            };

            let res = self
                .resolve_uncached_inner(id, prefer_cookies, need_loudness, now)
                .await;

            if let Some(Flight::Leader(tx)) = flight {
                let _ = tx.send(res.clone());
            }
            return res;
        }
    }

    async fn resolve_uncached_inner(
        &self,
        id: &VideoId,
        prefer_cookies: Option<bool>,
        need_loudness: bool,
        now: i64,
    ) -> Result<ResolvedStream, ResolveError> {
        let pre_cached_loudness = if need_loudness {
            self.loudness_lookup(id)
        } else {
            Some(self.cached_loudness(id))
        };

        let (url, used_cookies, loudness_db) = if let Some(known_loudness) = pre_cached_loudness {
            let (url, used_cookies) = self.resolve_url_uncached(id, prefer_cookies).await?;
            (url, used_cookies, known_loudness)
        } else {
            let ytdlp_fut = self.resolve_url_uncached(id, prefer_cookies);
            let loud_fut = self.fetch_loudness_lufs(id);
            tokio::pin!(ytdlp_fut);
            tokio::pin!(loud_fut);

            let mut loudness_db: Option<f32> = None;
            let mut loud_done = false;

            let (url, used_cookies) = loop {
                tokio::select! {
                    res = &mut ytdlp_fut => {
                        let pair = res?;
                        if !loud_done
                            && let Ok(lufs) = tokio::time::timeout(Duration::from_millis(400), &mut loud_fut).await
                        {
                            loudness_db = lufs;
                        }
                        break pair;
                    }
                    lufs = &mut loud_fut, if !loud_done => {
                        loudness_db = lufs;
                        loud_done = true;
                    }
                }
            };
            (url, used_cookies, loudness_db)
        };

        self.insert_entry(id.clone(), url.clone(), now, used_cookies);
        Ok(ResolvedStream { url, loudness_db })
    }

    async fn resolve_url_uncached(
        &self,
        id: &VideoId,
        prefer_cookies: Option<bool>,
    ) -> Result<(String, bool), ResolveError> {
        let jar = self.cookie_jar();
        let try_cookies_first = match prefer_cookies {
            Some(explicit) => explicit,
            None => jar.is_some() && self.session_prefers_cookies.load(Ordering::Relaxed),
        };

        if try_cookies_first {
            if let Some(ref j) = jar {
                match Self::run_yt_dlp(id, Some(j)).await {
                    Ok(u) => Ok((u, true)),
                    Err(ResolveError::NotInstalled) => Err(ResolveError::NotInstalled),
                    Err(_) => {
                        let u = Self::run_yt_dlp(id, None).await?;
                        self.session_prefers_cookies.store(false, Ordering::Relaxed);
                        Ok((u, false))
                    }
                }
            } else {
                Ok((Self::run_yt_dlp(id, None).await?, false))
            }
        } else {
            match Self::run_yt_dlp(id, None).await {
                Ok(u) => Ok((u, false)),
                Err(ResolveError::NotInstalled) => Err(ResolveError::NotInstalled),
                Err(e) => {
                    if let Some(ref j) = jar {
                        let u = Self::run_yt_dlp(id, Some(j)).await?;
                        // Remember that this connection needed cookies so future tracks
                        // don't pay 2x yt-dlp cold-start latency.
                        self.session_prefers_cookies.store(true, Ordering::Relaxed);
                        Ok((u, true))
                    } else {
                        Err(e)
                    }
                }
            }
        }
    }

    /// `-g` prints the direct URL; filters out HLS `.m3u8` manifests so our
    /// pure-Rust Symphonia backend receives direct WebM/Opus or M4A/AAC streams.
    async fn run_yt_dlp(id: &VideoId, cookies: Option<&Path>) -> Result<String, ResolveError> {
        let url = format!("https://music.youtube.com/watch?v={id}");
        let mut cmd = tokio::process::Command::new("yt-dlp");
        cmd.kill_on_drop(true).args([
            "--no-config",
            "--socket-timeout",
            "10",
            "-f",
            YTDLP_AUDIO_FORMAT,
            "--no-playlist",
            "--no-warnings",
            "-g",
        ]);
        if let Some(jar) = cookies {
            cmd.arg("--cookies").arg(jar);
        }
        cmd.arg(&url);

        let out = tokio::time::timeout(RESOLVE_TIMEOUT, cmd.output())
            .await
            .map_err(|_| ResolveError::Failed("yt-dlp timed out while resolving stream".into()))?
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => ResolveError::NotInstalled,
                _ => ResolveError::Failed(e.to_string()),
            })?;

        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            if stderr.contains("not a bot") || stderr.contains("Sign in to confirm") {
                return Err(ResolveError::Failed(bot_check_error()));
            }
            return Err(ResolveError::Failed(
                stderr.lines().last().unwrap_or("unknown").to_owned(),
            ));
        }
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .find(|l| l.starts_with("http"))
            .map(str::to_owned)
            .ok_or(ResolveError::NoAudioStream)
    }
}

fn bot_check_error() -> String {
    "YouTube asked this connection to sign in before streaming; set auth.cookie_file in config.toml and restart".to_owned()
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ytm_core::VideoId;

    #[test]
    fn cache_returns_a_fresh_entry() {
        let r = StreamResolver::new();
        r.insert_for_test(&VideoId::from("v1"), "https://example.com/a", 1_000);
        assert_eq!(
            r.cached_at(&VideoId::from("v1"), 1_100).as_deref(),
            Some("https://example.com/a")
        );
    }

    #[test]
    fn cache_expires_after_the_ttl() {
        let r = StreamResolver::new();
        r.insert_for_test(&VideoId::from("v1"), "https://example.com/a", 1_000);
        assert!(
            r.cached_at(&VideoId::from("v1"), 1_000 + TTL_SECS - 1)
                .is_some()
        );
        assert!(
            r.cached_at(&VideoId::from("v1"), 1_000 + TTL_SECS + 1)
                .is_none()
        );
    }

    #[test]
    fn cache_is_bounded_and_evicts_oldest() {
        let r = StreamResolver::new();
        for i in 0..(MAX_CACHE_ENTRIES + 10) {
            r.insert_for_test(
                &VideoId::from(format!("v{i}").as_str()),
                "https://example.com/a",
                1000 + i as i64,
            );
        }
        assert!(r.cache.lock().unwrap().len() <= MAX_CACHE_ENTRIES);
        assert!(r.cached_at(&VideoId::from("v0"), 2000).is_none());
    }

    #[test]
    fn invalidate_drops_the_entry_so_a_403_can_re_resolve() {
        let r = StreamResolver::new();
        r.insert_for_test(&VideoId::from("v1"), "https://example.com/a", 1_000);
        let was_cookies = r.invalidate(&VideoId::from("v1"));
        assert_eq!(was_cookies, Some(false));
        assert!(r.cached_at(&VideoId::from("v1"), 1_001).is_none());
        assert_eq!(r.invalidate(&VideoId::from("v1")), None);
    }

    #[test]
    fn bot_check_error_offers_optional_cookie_upgrade() {
        assert_eq!(
            bot_check_error(),
            "YouTube asked this connection to sign in before streaming; set auth.cookie_file in config.toml and restart"
        );
    }

    #[test]
    fn ttl_is_four_hours() {
        assert_eq!(TTL_SECS, 4 * 60 * 60);
    }

    #[test]
    fn a_cookie_header_becomes_a_netscape_jar_and_strips_bom_and_prefix() {
        let jar = netscape_from_header("\u{FEFF}Cookie: SAPISID=abc; HSID=def; SSID=ghi")
            .expect("should convert");
        assert!(jar.starts_with("# Netscape HTTP Cookie File"));
        let lines: Vec<&str> = jar.lines().skip(1).collect();
        assert_eq!(lines.len(), 3);
        for line in &lines {
            assert_eq!(line.matches('\t').count(), 6);
            assert!(line.starts_with(".youtube.com\tTRUE\t/\tTRUE\t"));
        }
        assert!(lines[0].ends_with("\tSAPISID\tabc"));
    }

    #[test]
    fn a_cookie_value_containing_an_equals_sign_survives() {
        let jar = netscape_from_header("PSID=a=b=c").expect("should convert");
        assert!(jar.lines().nth(1).unwrap().ends_with("\tPSID\ta=b=c"));
    }

    #[test]
    fn whitespace_and_stray_semicolons_do_not_produce_junk_lines() {
        let jar = netscape_from_header("  A=1 ;; B=2 ; ").expect("should convert");
        assert_eq!(jar.lines().count(), 3);
    }

    #[test]
    fn a_header_with_no_cookies_converts_to_nothing() {
        assert!(netscape_from_header("").is_none());
        assert!(netscape_from_header("not a cookie header").is_none());
        assert!(netscape_from_header(";;;").is_none());
    }

    #[test]
    fn a_resolver_without_cookies_still_works() {
        let r = StreamResolver::new();
        r.use_cookie_header_file(Path::new("/nonexistent/cookies.txt"));
        assert!(r.cookie_jar.lock().unwrap().is_none());
    }

    #[test]
    fn dropping_resolver_cleans_up_derived_temp_cookie_jar() {
        let tmp = std::env::temp_dir().join(format!("ytm-cookie-drop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let raw_file = tmp.join("raw_cookies.txt");
        std::fs::write(&raw_file, "SID=abc12345; HSID=xyz987").unwrap();

        let jar_path = {
            let r = StreamResolver::new();
            r.use_cookie_header_file(&raw_file);
            let p = r.cookie_jar().expect("derived jar exists");
            assert!(p.exists());
            p
        };
        assert!(
            !jar_path.exists(),
            "temp cookie jar must be deleted on Drop"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn parses_youtube_perceptual_and_relative_loudness_json() {
        let with_both = serde_json::json!({
            "playerConfig": {
                "audioConfig": {
                    "loudnessDb": 6.84,
                    "perceptualLoudnessDb": -7.16
                }
            }
        });
        assert!((parse_youtube_loudness_lufs(&with_both).unwrap() - (-7.16)).abs() < 1e-4);

        let relative_only = serde_json::json!({
            "playerConfig": {
                "audioConfig": {
                    "loudnessDb": 5.5
                }
            }
        });
        assert!((parse_youtube_loudness_lufs(&relative_only).unwrap() - (-8.5)).abs() < 1e-4);

        let quiet_relative = serde_json::json!({
            "playerConfig": {
                "audioConfig": {
                    "loudnessDb": -4.0
                }
            }
        });
        assert!((parse_youtube_loudness_lufs(&quiet_relative).unwrap() - (-18.0)).abs() < 1e-4);

        let missing = serde_json::json!({ "playabilityStatus": { "status": "LOGIN_REQUIRED" } });
        assert!(parse_youtube_loudness_lufs(&missing).is_none());

        let absurd = serde_json::json!({
            "playerConfig": { "audioConfig": { "perceptualLoudnessDb": 999.0 } }
        });
        assert!(parse_youtube_loudness_lufs(&absurd).is_none());
    }
}
