//! Local audio storage management and lookahead cache.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use ytm_core::VideoId;

/// Audio extensions probed in preference order.
pub const AUDIO_EXTENSIONS: &[&str] = &[
    ".webm", ".m4a", ".ogg", ".opus", ".mp3", ".flac", ".wav", "",
];

/// Format selector that avoids HLS `.m3u8` manifests so pure-Rust Symphonia
/// always receives a direct audio container (WebM/Opus or M4A/AAC).
pub const YTDLP_AUDIO_FORMAT: &str = "bestaudio[protocol^=http][protocol!*=m3u8]/bestaudio";

/// Global prune lock so concurrent prefetch/vault commits never race on
/// reading metadata and unlinking files in the same cache directory.
static PRUNE_LOCK: Mutex<()> = Mutex::new(());

/// Serializes atomic writes to `loudness.json` so concurrent threads in the
/// same process never collide on `.tmp` paths or reorder older snapshots.
static LOUDNESS_WRITE_LOCK: Mutex<()> = Mutex::new(());
static LOUDNESS_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Validate a `VideoId` before interpolating it into a filesystem path.
/// Rejects path separators, traversal segments, empty strings, and Windows
/// reserved device names.
pub fn safe_file_stem(id: &VideoId) -> Option<&str> {
    let s = id.as_str();
    if s.is_empty()
        || s.len() > 128
        || s.contains('/')
        || s.contains('\\')
        || s.contains("..")
        || s.contains(':')
        || s.chars().any(|c| c.is_control())
    {
        return None;
    }
    if s.len() <= 4
        && (s.eq_ignore_ascii_case("CON")
            || s.eq_ignore_ascii_case("PRN")
            || s.eq_ignore_ascii_case("AUX")
            || s.eq_ignore_ascii_case("NUL")
            || ((s.len() == 4)
                && (s[..3].eq_ignore_ascii_case("COM") || s[..3].eq_ignore_ascii_case("LPT"))
                && matches!(s.as_bytes()[3], b'1'..=b'9')))
    {
        return None;
    }
    Some(s)
}

/// Maximum entries kept in the persistent per-track loudness cache (`loudness.json`).
const MAX_LOUDNESS_CACHE_ENTRIES: usize = 4096;

#[derive(Debug, Default)]
struct LoudnessCacheState {
    loaded: bool,
    entries: HashMap<String, f32>,
}

/// Manages local audio files: permanent offline downloads and bounded lookahead cache.
#[derive(Debug, Clone)]
pub struct AudioStorageManager {
    download_dir: PathBuf,
    cache_dir: PathBuf,
    loudness_cache_path: PathBuf,
    loudness_cache: Arc<Mutex<LoudnessCacheState>>,
    cache_size_mb: u64,
    prefetch_count: usize,
}

impl AudioStorageManager {
    pub fn new(download_dir: PathBuf, cache_dir: PathBuf, cache_size_mb: u64) -> Self {
        let loudness_cache_path = match cache_dir.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.join("loudness.json"),
            _ => cache_dir.join("loudness.json"),
        };
        Self {
            download_dir,
            cache_dir,
            loudness_cache_path,
            loudness_cache: Arc::new(Mutex::new(LoudnessCacheState::default())),
            cache_size_mb,
            prefetch_count: 2,
        }
    }

    fn ensure_loudness_loaded(&self, state: &mut LoudnessCacheState) {
        if state.loaded {
            return;
        }
        state.loaded = true;
        if let Ok(text) = std::fs::read_to_string(&self.loudness_cache_path)
            && let Ok(parsed) = serde_json::from_str::<HashMap<String, f32>>(&text)
        {
            state.entries = parsed
                .into_iter()
                .filter(|(_, v)| v.is_finite() && (-60.0..=10.0).contains(v))
                .collect();
        }
    }

    /// Look up previously cached track integrated loudness (absolute LUFS).
    pub fn cached_loudness(&self, id: &VideoId) -> Option<f32> {
        let mut guard = self
            .loudness_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        self.ensure_loudness_loaded(&mut guard);
        guard.entries.get(id.as_str()).copied()
    }

    /// Persist a track's integrated loudness (absolute LUFS) so cached and offline
    /// plays apply static per-track normalization immediately on startup.
    pub fn save_loudness(&self, id: &VideoId, loudness_lufs: f32) {
        if !loudness_lufs.is_finite() || !(-60.0..=10.0).contains(&loudness_lufs) {
            return;
        }
        let _write_guard = LOUDNESS_WRITE_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let snapshot = {
            let mut guard = self
                .loudness_cache
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            self.ensure_loudness_loaded(&mut guard);
            if guard
                .entries
                .get(id.as_str())
                .is_some_and(|prev| (*prev - loudness_lufs).abs() < 0.01)
            {
                return;
            }
            if guard.entries.len() >= MAX_LOUDNESS_CACHE_ENTRIES
                && !guard.entries.contains_key(id.as_str())
                && let Some(evict) = guard.entries.keys().next().cloned()
            {
                guard.entries.remove(&evict);
            }
            guard.entries.insert(id.as_str().to_owned(), loudness_lufs);
            serde_json::to_string(&guard.entries).ok()
        };

        if let Some(json) = snapshot {
            if let Some(parent) = self.loudness_cache_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let seq = LOUDNESS_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let tmp = self
                .loudness_cache_path
                .with_extension(format!("json.{}.{seq}.tmp", std::process::id()));
            if std::fs::write(&tmp, &json).is_ok()
                && std::fs::rename(&tmp, &self.loudness_cache_path).is_err()
            {
                let _ = std::fs::remove_file(&tmp);
                let _ = std::fs::write(&self.loudness_cache_path, &json);
            }
        }
    }

    pub fn with_prefetch_count(mut self, count: usize) -> Self {
        self.prefetch_count = count;
        self
    }

    pub fn prefetch_count(&self) -> usize {
        self.prefetch_count
    }

    pub fn set_prefetch_count(&mut self, count: usize) {
        self.prefetch_count = count;
    }

    pub fn download_dir(&self) -> &Path {
        &self.download_dir
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    pub fn cache_size_mb(&self) -> u64 {
        self.cache_size_mb
    }

    /// Look for a permanent offline download in `download_dir`.
    pub fn find_downloaded_audio(&self, id: &VideoId) -> Option<PathBuf> {
        let stem = safe_file_stem(id)?;
        for ext in AUDIO_EXTENSIONS {
            let p = self.download_dir.join(format!("{stem}{ext}"));
            if p.is_file() {
                return Some(p);
            }
        }
        None
    }

    /// Look for a cached audio file in `cache_dir` without modifying its `mtime`.
    pub fn find_cached_audio(&self, id: &VideoId) -> Option<PathBuf> {
        let stem = safe_file_stem(id)?;
        for ext in AUDIO_EXTENSIONS {
            let p = self.cache_dir.join(format!("{stem}{ext}"));
            if p.is_file() {
                return Some(p);
            }
        }
        None
    }

    /// Remove any permanent downloaded audio files for `id` in `download_dir`.
    /// Returns the number of files deleted.
    pub fn delete_downloaded_audio(&self, id: &VideoId) -> usize {
        let Some(stem) = safe_file_stem(id) else {
            return 0;
        };
        let mut deleted = 0;
        for ext in AUDIO_EXTENSIONS {
            let p = self.download_dir.join(format!("{stem}{ext}"));
            if p.is_file() && std::fs::remove_file(&p).is_ok() {
                deleted += 1;
            }
        }
        deleted
    }

    /// Sweep orphaned `.part`/`.tmp` spool files left in `cache_dir` by prior
    /// runs, and stale derived cookie jars from dead PIDs in the system temp dir.
    pub fn sweep_stale_temp_files(&self) -> usize {
        let my_pid = std::process::id().to_string();
        let now = SystemTime::now();
        let mut removed = 0;

        if let Ok(entries) = std::fs::read_dir(&self.cache_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                let is_temp = path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                    e.eq_ignore_ascii_case("part") || e.eq_ignore_ascii_case("tmp")
                });
                if !is_temp {
                    continue;
                }
                let Ok(meta) = entry.metadata() else { continue };
                if !meta.is_file() {
                    continue;
                }
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default();
                let belongs_to_self = name.split('.').any(|seg| seg == my_pid);
                let is_old = meta
                    .modified()
                    .ok()
                    .and_then(|m| now.duration_since(m).ok())
                    .is_some_and(|age| age > Duration::from_secs(600));
                if (!belongs_to_self || is_old) && std::fs::remove_file(&path).is_ok() {
                    removed += 1;
                }
            }
        }

        let cookie_prefix = "ytm-tui-cookies-";
        let my_cookie_prefix = format!("{cookie_prefix}{my_pid}-");
        if let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) {
            for entry in entries.flatten() {
                let path = entry.path();
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if !name.starts_with(cookie_prefix) || name.starts_with(&my_cookie_prefix) {
                    continue;
                }
                let Ok(meta) = entry.metadata() else { continue };
                if !meta.is_file() {
                    continue;
                }
                let is_stale = meta
                    .modified()
                    .ok()
                    .and_then(|m| now.duration_since(m).ok())
                    .is_some_and(|age| age > Duration::from_secs(3600));
                if is_stale && std::fs::remove_file(&path).is_ok() {
                    removed += 1;
                }
            }
        }

        removed
    }

    /// Look for a local audio file corresponding to `id`.
    /// Checks `download_dir` first (permanent downloads), then `cache_dir` (lookahead/vault cache).
    /// Bumps `mtime` on cache hits so LRU reflects actual playback recency (NTFS disables `atime`).
    pub fn find_local_audio(&self, id: &VideoId) -> Option<PathBuf> {
        if let Some(p) = self.find_downloaded_audio(id) {
            return Some(p);
        }
        if let Some(p) = self.find_cached_audio(id) {
            // Best-effort mtime bump so LRU eviction keeps recently replayed tracks.
            if let Ok(file) = std::fs::OpenOptions::new().write(true).open(&p) {
                let _ = file.set_modified(SystemTime::now());
            }
            return Some(p);
        }
        None
    }

    /// True if `path` resides in `cache_dir` (so corrupt cached files can be
    /// evicted on playback error without ever touching permanent downloads).
    pub fn is_in_cache(&self, path: &Path) -> bool {
        path.starts_with(&self.cache_dir)
    }

    /// Prune `cache_dir` using LRU (Least Recently Used) policy based on `mtime`
    /// until total size is under `max_bytes` (targeting <= 90% of `max_bytes`).
    /// Skips `.part`/`.tmp` files and `protected_id`.
    pub fn prune_lru_except(
        &self,
        max_bytes: u64,
        protected_id: Option<&VideoId>,
    ) -> std::io::Result<usize> {
        let _guard = PRUNE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        if !self.cache_dir.exists() {
            return Ok(0);
        }
        let protected_stem = protected_id.and_then(safe_file_stem);
        let mut entries = Vec::new();
        let mut total_size: u64 = 0;

        for entry in std::fs::read_dir(&self.cache_dir)? {
            let Ok(entry) = entry else { continue };
            let path = entry.path();
            if let Some(ext) = path.extension().and_then(|e| e.to_str())
                && (ext.eq_ignore_ascii_case("part")
                    || ext.eq_ignore_ascii_case("tmp")
                    || ext.eq_ignore_ascii_case("json"))
            {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                // Concurrent unlink is harmless.
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let size = meta.len();
            let mtime = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            total_size = total_size.saturating_add(size);

            if let Some(prot) = protected_stem
                && path.file_stem().and_then(|s| s.to_str()) == Some(prot)
            {
                continue;
            }
            entries.push((mtime, size, path));
        }

        if total_size <= max_bytes {
            return Ok(0);
        }

        entries.sort_by_key(|(time, _, _)| *time);

        let target_size = (max_bytes / 10).saturating_mul(9);
        let mut pruned = 0;

        for (_time, size, path) in entries {
            if total_size <= target_size {
                break;
            }
            if std::fs::remove_file(&path).is_ok() {
                total_size = total_size.saturating_sub(size);
                pruned += 1;
            }
        }

        Ok(pruned)
    }

    pub fn prune_lru(&self, max_bytes: u64) -> std::io::Result<usize> {
        self.prune_lru_except(max_bytes, None)
    }

    /// Prune cache according to configured `cache_size_mb`.
    pub fn prune_cache(&self) -> std::io::Result<usize> {
        self.prune_cache_except(None)
    }

    pub fn prune_cache_except(&self, protected_id: Option<&VideoId>) -> std::io::Result<usize> {
        let cap = self.cache_size_mb.saturating_mul(1024).saturating_mul(1024);
        self.prune_lru_except(cap, protected_id)
    }

    /// Download audio for `video_id` into `dir` using its true container
    /// extension (`<video_id>.%(ext)s`, e.g. `.webm` or `.m4a`).
    pub fn download_track_to_dir(
        &self,
        video_id: &VideoId,
        dir: &Path,
        cookie_jar: Option<&Path>,
    ) -> Result<PathBuf, crate::resolver::ResolveError> {
        let stem = safe_file_stem(video_id).ok_or_else(|| {
            crate::resolver::ResolveError::Failed(format!("unsafe video id: {video_id}"))
        })?;
        std::fs::create_dir_all(dir)
            .map_err(|e| crate::resolver::ResolveError::Failed(e.to_string()))?;

        let url = format!("https://music.youtube.com/watch?v={stem}");
        let mut cmd = std::process::Command::new("yt-dlp");
        // Set `current_dir` and pass a bare relative template so `%` characters
        // in user directory paths (e.g. on Windows) are never interpreted by yt-dlp.
        cmd.current_dir(dir).args([
            "--no-config",
            "--no-progress",
            "--socket-timeout",
            "15",
            "-f",
            YTDLP_AUDIO_FORMAT,
            "--no-playlist",
            "--no-warnings",
            "-o",
            &format!("{stem}.%(ext)s"),
            "--print",
            "after_move:filepath",
        ]);

        let effective_jar = cookie_jar.and_then(crate::resolver::ensure_netscape_cookie_jar);
        let jar_to_use = effective_jar.as_deref().or(cookie_jar);
        if let Some(jar) = jar_to_use {
            cmd.arg("--cookies").arg(jar.as_os_str());
        }
        cmd.arg(&url);

        let out = run_with_timeout(cmd, Duration::from_secs(120))?;

        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            if stderr.contains("not a bot") || stderr.contains("Sign in to confirm") {
                return Err(crate::resolver::ResolveError::Failed(
                    "YouTube requested sign-in to stream or download this audio".to_owned(),
                ));
            }
            return Err(crate::resolver::ResolveError::Failed(
                stderr.lines().last().unwrap_or("unknown error").to_owned(),
            ));
        }

        // Resolve the real saved path printed by `--print after_move:filepath`.
        let printed = String::from_utf8_lossy(&out.stdout)
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .map(|l| {
                let p = PathBuf::from(l.trim());
                if p.is_absolute() { p } else { dir.join(p) }
            });

        if let Some(p) = printed
            && p.is_file()
        {
            return Ok(p);
        }

        // Fallback: probe directory for `<stem>.<ext>`.
        for ext in AUDIO_EXTENSIONS {
            let candidate = dir.join(format!("{stem}{ext}"));
            if candidate.is_file() {
                return Ok(candidate);
            }
        }

        Err(crate::resolver::ResolveError::Failed(
            "yt-dlp exited without producing an audio file".to_owned(),
        ))
    }

    /// Compatibility wrapper: downloads into `target_path`'s parent directory
    /// with the real container extension.
    pub fn download_track_sync(
        &self,
        video_id: &VideoId,
        target_path: &Path,
        cookie_jar: Option<&Path>,
    ) -> Result<PathBuf, crate::resolver::ResolveError> {
        let dir = target_path.parent().unwrap_or_else(|| Path::new("."));
        self.download_track_to_dir(video_id, dir, cookie_jar)
    }
}

/// Run a `std::process::Command` with a hard timeout, draining stdout/stderr
/// concurrently so the child never deadlocks on a full OS pipe buffer.
fn run_with_timeout(
    mut cmd: std::process::Command,
    timeout: Duration,
) -> Result<std::process::Output, crate::resolver::ResolveError> {
    use std::process::Stdio;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => crate::resolver::ResolveError::NotInstalled,
        _ => crate::resolver::ResolveError::Failed(e.to_string()),
    })?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = stdout_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        buf
    });
    let stderr_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = stderr_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        buf
    });

    let start = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_thread.join();
                    let _ = stderr_thread.join();
                    return Err(crate::resolver::ResolveError::Failed(
                        "yt-dlp download timed out".to_owned(),
                    ));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_thread.join();
                let _ = stderr_thread.join();
                return Err(crate::resolver::ResolveError::Failed(e.to_string()));
            }
        }
    };

    let stdout = stdout_thread.join().unwrap_or_default();
    let stderr = stderr_thread.join().unwrap_or_default();
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_file_stem_rejects_traversal_and_windows_reserved_names() {
        assert_eq!(
            safe_file_stem(&VideoId::from("dQw4w9WgXcQ")),
            Some("dQw4w9WgXcQ")
        );
        assert!(safe_file_stem(&VideoId::from("")).is_none());
        assert!(safe_file_stem(&VideoId::from("../evil")).is_none());
        assert!(safe_file_stem(&VideoId::from("a\\b")).is_none());
        assert!(safe_file_stem(&VideoId::from("CON")).is_none());
        assert!(safe_file_stem(&VideoId::from("nul")).is_none());
    }

    #[test]
    fn find_local_audio_prefers_downloads_over_cache() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!("ytm-storage-test-1-{}", nanos));
        let dl_dir = tmp.join("downloads");
        let cache_dir = tmp.join("cache");
        std::fs::create_dir_all(&dl_dir).unwrap();
        std::fs::create_dir_all(&cache_dir).unwrap();

        let id = VideoId::from("abc123");
        let dl_file = dl_dir.join("abc123.webm");
        let cache_file = cache_dir.join("abc123.opus");

        std::fs::write(&cache_file, b"cached").unwrap();
        let mgr = AudioStorageManager::new(dl_dir.clone(), cache_dir.clone(), 1024);
        assert_eq!(mgr.find_local_audio(&id), Some(cache_file));

        std::fs::write(&dl_file, b"downloaded").unwrap();
        assert_eq!(mgr.find_local_audio(&id), Some(dl_file));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn lru_eviction_removes_oldest_and_skips_part_and_protected() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!("ytm-storage-test-2-{}", nanos));
        let cache_dir = tmp.join("cache");
        std::fs::create_dir_all(&cache_dir).unwrap();

        let f_prot = cache_dir.join("playing.webm");
        let f_old = cache_dir.join("old.webm");
        let f_new = cache_dir.join("new.webm");
        let f_part = cache_dir.join("active.1.0.part");

        std::fs::write(&f_prot, vec![0u8; 400]).unwrap();
        std::fs::write(&f_old, vec![0u8; 400]).unwrap();
        std::fs::write(&f_part, vec![0u8; 400]).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        std::fs::write(&f_new, vec![0u8; 400]).unwrap();

        let mgr = AudioStorageManager::new(tmp.join("dl"), cache_dir, 1);
        // Total tracked bytes = 1200 (f_prot + f_old + f_new); cap 900 has
        // 90% target = 810, so pruning only f_old (400 B) brings total to 800 B.
        mgr.prune_lru_except(900, Some(&VideoId::from("playing")))
            .unwrap();

        assert!(
            f_prot.exists(),
            "currently playing track must never be pruned"
        );
        assert!(f_part.exists(), "in-flight .part files must not be pruned");
        assert!(!f_old.exists(), "oldest unprotected entry must be pruned");
        assert!(f_new.exists(), "newest entry should survive");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn download_track_sync_converts_raw_cookie_header_file() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!("ytm-storage-test-3-{}", nanos));
        let cookie_file = tmp.join("cookies.txt");
        let dl_dir = tmp.join("dl");
        let cache_dir = tmp.join("cache");
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(
            &cookie_file,
            b"YSC=test_ysc; VISITOR_INFO1_LIVE=test_visitor\n",
        )
        .unwrap();

        let mgr = AudioStorageManager::new(dl_dir.clone(), cache_dir, 1024);
        let dest = dl_dir.join("test.opus");
        let res =
            mgr.download_track_sync(&VideoId::from("invalid_test_id"), &dest, Some(&cookie_file));
        if let Err(crate::resolver::ResolveError::Failed(msg)) = res {
            assert!(
                !msg.contains("does not look like a Netscape format cookies file"),
                "yt-dlp rejected raw cookie header file: {msg}"
            );
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn loudness_cache_persists_across_instances_and_ignores_invalid_values() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!("ytm-storage-loudness-{}", nanos));
        let dl_dir = tmp.join("dl");
        let cache_dir = tmp.join("audio");
        std::fs::create_dir_all(&cache_dir).unwrap();

        let id = VideoId::from("8Cp-8gZ4mnE");
        let mgr1 = AudioStorageManager::new(dl_dir.clone(), cache_dir.clone(), 1024);
        assert_eq!(mgr1.cached_loudness(&id), None);
        mgr1.save_loudness(&id, -7.16);
        mgr1.save_loudness(&VideoId::from("bad_nan"), f32::NAN);
        mgr1.save_loudness(&VideoId::from("bad_range"), 42.0);
        assert!((mgr1.cached_loudness(&id).unwrap() - (-7.16)).abs() < 1e-4);

        // Fresh manager pointing at the same cache root must reload persisted loudness.
        let mgr2 = AudioStorageManager::new(dl_dir, cache_dir, 1024);
        assert!((mgr2.cached_loudness(&id).unwrap() - (-7.16)).abs() < 1e-4);
        assert_eq!(mgr2.cached_loudness(&VideoId::from("bad_nan")), None);
        assert_eq!(mgr2.cached_loudness(&VideoId::from("bad_range")), None);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn delete_downloaded_audio_removes_exact_extension_and_sweep_cleans_stale_parts() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!("ytm-storage-delete-{}", nanos));
        let dl_dir = tmp.join("downloads");
        let cache_dir = tmp.join("cache");
        std::fs::create_dir_all(&dl_dir).unwrap();
        std::fs::create_dir_all(&cache_dir).unwrap();

        let id = VideoId::from("delTrack1");
        let dl_file = dl_dir.join("delTrack1.webm");
        std::fs::write(&dl_file, b"audio").unwrap();

        // Stale .part from another PID must be swept; active .part for our PID stays.
        let stale_part = cache_dir.join("oldTrack.99999999.0.part");
        let own_part = cache_dir.join(format!("curTrack.{}.0.part", std::process::id()));
        let valid_cache = cache_dir.join("cachedTrack.m4a");
        std::fs::write(&stale_part, b"partial").unwrap();
        std::fs::write(&own_part, b"active").unwrap();
        std::fs::write(&valid_cache, b"complete").unwrap();

        let mgr = AudioStorageManager::new(dl_dir, cache_dir, 1024);
        assert_eq!(
            mgr.find_cached_audio(&VideoId::from("cachedTrack")),
            Some(valid_cache.clone())
        );
        assert_eq!(mgr.delete_downloaded_audio(&id), 1);
        assert!(!dl_file.exists());

        let swept = mgr.sweep_stale_temp_files();
        assert!(swept >= 1);
        assert!(!stale_part.exists(), "foreign PID .part must be swept");
        assert!(own_part.exists(), "fresh own-PID .part must be preserved");
        assert!(valid_cache.exists(), "complete cached audio must stay");

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
