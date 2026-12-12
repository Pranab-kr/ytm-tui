//! Persistent on-disk cache for album and row-cover bytes.
//!
//! The in-memory caches in `ytm_tui::widgets::art` die with the process, so
//! every launch re-downloaded the same covers. This keeps the raw bytes on disk
//! under a hashed filename, bounded by a hard cap with LRU eviction. It is a
//! pure cache: every failure is a miss, never an error the UI has to handle.

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Clone)]
pub struct DiskArtCache {
    inner: Arc<Inner>,
}

struct Inner {
    dir: PathBuf,
    max_bytes: u64,
    dir_ready: AtomicBool,
    indexed: OnceLock<()>,
    state: Mutex<State>,
}

struct State {
    /// Keyed by 128-bit FNV-1a URL hash -> `(file_size_bytes, last_used_stamp)`.
    /// Storing the raw `u128` hash instead of duplicate 32-char hex `String`s
    /// cuts per-entry memory by >3x and gives O(1) LRU touches on every `get`.
    entries: HashMap<u128, (u64, u64)>,
    total: u64,
    tick: u64,
}

impl State {
    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }
}

impl DiskArtCache {
    pub fn with_limit(dir: PathBuf, max_bytes: u64) -> Self {
        Self {
            inner: Arc::new(Inner {
                dir,
                max_bytes,
                dir_ready: AtomicBool::new(false),
                indexed: OnceLock::new(),
                state: Mutex::new(State {
                    entries: HashMap::new(),
                    total: 0,
                    tick: 0,
                }),
            }),
        }
    }

    fn ensure_indexed(&self) {
        self.inner.indexed.get_or_init(|| {
            // Directory scanning and stale-temp unlinking happen completely
            // outside the index mutex.
            let found = scan_dir_and_sweep_tmp(&self.inner.dir);
            if found.is_empty() {
                return;
            }
            let dead = {
                let Ok(mut state) = self.inner.state.lock() else {
                    return;
                };
                for (hash, size) in found {
                    let stamp = state.next_tick();
                    if state.entries.insert(hash, (size, stamp)).is_none() {
                        state.total = state.total.saturating_add(size);
                    }
                }
                collect_evictions(&mut state, &self.inner.dir, self.inner.max_bytes)
            };
            for path in dead {
                let _ = std::fs::remove_file(path);
            }
        });
    }

    pub fn get(&self, url: &str) -> Option<Vec<u8>> {
        self.ensure_indexed();
        let hash = url_hash(url);
        let indexed_size = {
            let state = self.inner.state.lock().ok()?;
            state.entries.get(&hash)?.0
        };
        let path = self.inner.dir.join(format!("{hash:032x}.img"));

        // Perform file I/O without holding the index mutex so concurrent cover
        // fetches never serialize on disk reads.
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(_) => {
                if let Ok(mut state) = self.inner.state.lock()
                    && let Some((old, _)) = state.entries.remove(&hash)
                {
                    state.total = state.total.saturating_sub(old);
                }
                return None;
            }
        };

        let actual = bytes.len() as u64;
        if let Ok(mut state) = self.inner.state.lock() {
            let stamp = state.next_tick();
            let old_size = if let Some(entry) = state.entries.get_mut(&hash) {
                let prev = entry.0;
                if actual != indexed_size {
                    entry.0 = actual;
                }
                entry.1 = stamp;
                (actual != indexed_size).then_some(prev)
            } else {
                None
            };
            if let Some(prev) = old_size {
                state.total = state.total.saturating_sub(prev).saturating_add(actual);
            }
        }

        Some(bytes)
    }

    pub fn put(&self, url: &str, bytes: &[u8]) -> io::Result<()> {
        let size = bytes.len() as u64;
        // A single image that cannot fit is skipped rather than evicting
        // everything else to make room for something the cap cannot hold.
        if size > self.inner.max_bytes {
            return Ok(());
        }
        self.ensure_indexed();
        let hash = url_hash(url);

        // Do directory creation, write, and atomic rename outside the mutex.
        if !self.inner.dir_ready.load(Ordering::Relaxed) {
            std::fs::create_dir_all(&self.inner.dir)?;
            self.inner.dir_ready.store(true, Ordering::Relaxed);
        }
        let tmp = self.inner.dir.join(format!(
            "{hash:032x}.{}.{}.tmp",
            std::process::id(),
            NEXT_TMP.fetch_add(1, Ordering::Relaxed)
        ));
        if let Err(e) = std::fs::write(&tmp, bytes) {
            // If the cache directory was externally removed (e.g., `cache clear`),
            // recreate it once and retry before surfacing the error.
            if e.kind() == io::ErrorKind::NotFound {
                std::fs::create_dir_all(&self.inner.dir)?;
                if let Err(e2) = std::fs::write(&tmp, bytes) {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(e2);
                }
            } else {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
        }
        let path = self.inner.dir.join(format!("{hash:032x}.img"));
        if let Err(e) = rename_replacing(&tmp, &path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }

        let to_evict = {
            let mut state = self
                .inner
                .state
                .lock()
                .map_err(|_| io::Error::other("art cache lock poisoned"))?;
            let stamp = state.next_tick();
            // Replace rather than add: re-fetching a URL must not count its bytes twice.
            if let Some((old, _)) = state.entries.insert(hash, (size, stamp)) {
                state.total = state.total.saturating_sub(old);
            }
            state.total = state.total.saturating_add(size);
            collect_evictions(&mut state, &self.inner.dir, self.inner.max_bytes)
        };
        for dead in to_evict {
            let _ = std::fs::remove_file(dead);
        }
        Ok(())
    }

    pub fn remove(&self, url: &str) {
        self.ensure_indexed();
        let hash = url_hash(url);
        if let Ok(mut state) = self.inner.state.lock()
            && let Some((size, _)) = state.entries.remove(&hash)
        {
            state.total = state.total.saturating_sub(size);
        }
        let path = self.inner.dir.join(format!("{hash:032x}.img"));
        let _ = std::fs::remove_file(path);
    }
}

/// Temp-file names only have to be unique within the process; the pid and this
/// counter are enough, and neither can collide with a `.img` index entry.
static NEXT_TMP: AtomicU64 = AtomicU64::new(0);

/// Scan the cache directory once per instance, sweeping stale `.tmp` files and
/// returning `(url_hash, size)` ordered oldest-mtime first so LRU order survives
/// restarts.
fn scan_dir_and_sweep_tmp(dir: &std::path::Path) -> Vec<(u128, u64)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<(u128, u64, std::time::SystemTime)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        // A crash between `write` and `rename` leaves a temp file that is not
        // part of the index. Sweep it unless it looks like an active recent
        // temp file belonging to another process (< 60s old).
        if path.extension().and_then(|e| e.to_str()) == Some("tmp") {
            let is_fresh_other_pid = path
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| {
                    let mut parts = s.split('.');
                    let _hash = parts.next()?;
                    let pid: u32 = parts.next()?.parse().ok()?;
                    let _seq: u64 = parts.next()?.parse().ok()?;
                    Some(pid != std::process::id())
                })
                .unwrap_or(false)
                && entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|age| age < std::time::Duration::from_secs(60));
            if !is_fresh_other_pid {
                let _ = std::fs::remove_file(&path);
            }
            continue;
        }
        if path.extension().and_then(|e| e.to_str()) != Some("img") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if stem.len() != 32 {
            continue;
        }
        let Ok(hash) = u128::from_str_radix(stem, 16) else {
            continue;
        };
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        // `metadata` follows symlinks, so this also rejects a directory named
        // `<hash>.img` without reading it.
        if !meta.is_file() {
            continue;
        }
        let mtime = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        found.push((hash, meta.len(), mtime));
    }
    found.sort_unstable_by_key(|entry| entry.2);
    found
        .into_iter()
        .map(|(hash, size, _)| (hash, size))
        .collect()
}

/// Drop the oldest entries until the directory fits, returning paths to unlink
/// outside the index mutex.
fn collect_evictions(state: &mut State, dir: &std::path::Path, max_bytes: u64) -> Vec<PathBuf> {
    if state.total <= max_bytes {
        return Vec::new();
    }
    let mut dead = Vec::new();
    // Fast path for the common case where dropping the single oldest entry
    // brings total back within the cap without allocating a sort buffer.
    if let Some((&oldest_hash, &(oldest_size, _))) =
        state.entries.iter().min_by_key(|(_, (_, stamp))| *stamp)
    {
        state.entries.remove(&oldest_hash);
        state.total = state.total.saturating_sub(oldest_size);
        dead.push(dir.join(format!("{oldest_hash:032x}.img")));
        if state.total <= max_bytes {
            return dead;
        }
    }
    // Multi-eviction path (e.g. startup after cap shrank, or a large cover).
    let mut by_age: Vec<(u64, u128, u64)> = state
        .entries
        .iter()
        .map(|(&h, &(sz, stamp))| (stamp, h, sz))
        .collect();
    by_age.sort_unstable_by_key(|e| e.0);
    for (_, hash, size) in by_age {
        if state.total <= max_bytes {
            break;
        }
        if state.entries.remove(&hash).is_some() {
            state.total = state.total.saturating_sub(size);
            dead.push(dir.join(format!("{hash:032x}.img")));
        }
    }
    dead
}

/// Rename `src` onto `dst`, retrying after removing `dst` if Windows rejects an
/// overwrite on an existing destination.
fn rename_replacing(src: &std::path::Path, dst: &std::path::Path) -> io::Result<()> {
    match std::fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(e) => {
            #[cfg(windows)]
            {
                let _ = std::fs::remove_file(dst);
                std::fs::rename(src, dst).map_err(|_| e)
            }
            #[cfg(not(windows))]
            {
                Err(e)
            }
        }
    }
}

/// A 128-bit FNV-1a hash of the URL.
fn url_hash(url: &str) -> u128 {
    const OFFSET_BASIS: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    const PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;

    let mut hash = OFFSET_BASIS;
    for byte in url.as_bytes() {
        hash ^= u128::from(*byte);
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

/// 32 lowercase hex digits of [`url_hash`]. The filename never contains the URL
/// itself — no separators, no query strings, and no accidental account
/// identifiers on disk.
#[cfg(test)]
fn file_stem(url: &str) -> String {
    format!("{:032x}", url_hash(url))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    /// A unique directory under the system temp dir, removed on drop. A guard
    /// rather than a manual cleanup call so a panicking assertion cannot leave
    /// test images behind.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "ytm-tui-art-disk-{tag}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("create the temp dir");
            Self(dir)
        }

        fn path(&self) -> PathBuf {
            self.0.clone()
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn img_files(dir: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|ext| ext == "img"))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn set_mtime(path: &Path, secs: u64) {
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .expect("open the cached file");
        file.set_modified(std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(secs))
            .expect("set the cached file's mtime");
    }

    /// The shipped default, so the tests exercise the same cap a user gets.
    const TEST_CAP: u64 = 128 * 1024 * 1024;

    fn default_cache(dir: &TempDir) -> DiskArtCache {
        DiskArtCache::with_limit(dir.path(), TEST_CAP)
    }

    #[test]
    fn a_missing_url_is_a_miss_not_an_error() {
        let dir = TempDir::new("miss");
        let cache = default_cache(&dir);
        assert!(cache.get("https://example.com/missing.jpg").is_none());
    }

    #[test]
    fn put_then_get_round_trips_the_exact_bytes() {
        let dir = TempDir::new("round-trip");
        let cache = default_cache(&dir);
        let bytes = b"\x89PNG\r\n\x1a\nnot really a png";
        cache.put("https://example.com/a.jpg", bytes).unwrap();
        assert_eq!(cache.get("https://example.com/a.jpg").unwrap(), bytes);
    }

    #[test]
    fn replacing_a_url_updates_the_total_without_double_counting() {
        let dir = TempDir::new("replace");
        let cache = DiskArtCache::with_limit(dir.path(), 1024);
        cache.put("u", b"aaaa").unwrap();
        cache.put("u", b"bb").unwrap();

        assert_eq!(cache.get("u").unwrap(), b"bb");
        let state = cache.inner.state.lock().unwrap();
        assert_eq!(state.entries.len(), 1, "one URL is one index entry");
        assert_eq!(state.total, 2, "the old size must not still be counted");
    }

    #[test]
    fn eviction_drops_the_least_recently_used_url_to_stay_under_the_cap() {
        let dir = TempDir::new("lru");
        let cache = DiskArtCache::with_limit(dir.path(), 10);
        cache.put("a", b"aaaa").unwrap();
        cache.put("b", b"bbbb").unwrap();
        // Reading `a` makes `b` the least recently used, even though it is newer.
        assert_eq!(cache.get("a").unwrap(), b"aaaa");
        cache.put("c", b"cccc").unwrap();

        assert_eq!(cache.get("a").unwrap(), b"aaaa", "a was just used");
        assert!(cache.get("b").is_none(), "b is the least recently used");
        assert_eq!(cache.get("c").unwrap(), b"cccc");
        assert_eq!(cache.inner.state.lock().unwrap().total, 8);
    }

    #[test]
    fn an_image_larger_than_the_whole_cap_is_not_cached() {
        let dir = TempDir::new("too-big");
        let cache = DiskArtCache::with_limit(dir.path(), 3);
        cache.put("huge", b"1234").unwrap();

        assert!(cache.get("huge").is_none());
        assert!(img_files(&dir.path()).is_empty(), "nothing may be written");
        assert_eq!(cache.inner.state.lock().unwrap().total, 0);
    }

    #[test]
    fn different_urls_get_different_files() {
        let dir = TempDir::new("distinct");
        let cache = default_cache(&dir);
        cache.put("https://example.com/a.jpg", b"a").unwrap();
        cache.put("https://example.com/b.jpg", b"b").unwrap();

        let files = img_files(&dir.path());
        assert_eq!(files.len(), 2);
        assert_ne!(files[0], files[1]);
    }

    #[test]
    fn a_reopened_cache_still_serves_the_bytes_from_disk() {
        let dir = TempDir::new("reopen");
        {
            let cache = default_cache(&dir);
            cache
                .put("https://example.com/a.jpg", b"cover bytes")
                .unwrap();
        }
        let reopened = default_cache(&dir);
        assert_eq!(
            reopened.get("https://example.com/a.jpg").unwrap(),
            b"cover bytes",
            "a later launch must not need the network for a known cover"
        );
        assert_eq!(img_files(&dir.path()).len(), 1);
    }

    #[test]
    fn the_index_loads_files_in_oldest_mtime_order() {
        // The restart equivalent of the in-memory LRU: whichever file was used
        // longest ago is the first to go when the cap is tight.
        let dir = TempDir::new("mtime-order");
        {
            let cache = DiskArtCache::with_limit(dir.path(), 100);
            cache.put("old", b"aaaa").unwrap();
            cache.put("new", b"bbbb").unwrap();
            set_mtime(&dir.path().join(format!("{}.img", file_stem("old"))), 1_000);
            set_mtime(&dir.path().join(format!("{}.img", file_stem("new"))), 2_000);
        }

        let reopened = DiskArtCache::with_limit(dir.path(), 6);
        assert!(
            reopened.get("old").is_none(),
            "the oldest file is evicted first when the cap shrinks"
        );
        assert_eq!(reopened.get("new").unwrap(), b"bbbb");
    }

    #[test]
    fn index_loading_ignores_temp_files_and_subdirectories() {
        let dir = TempDir::new("ignore");
        std::fs::write(dir.path().join("leftover.tmp"), b"junk").unwrap();
        std::fs::create_dir_all(dir.path().join("nested")).unwrap();
        std::fs::write(
            dir.path()
                .join("nested")
                .join(format!("{}.img", file_stem("nested"))),
            b"junk",
        )
        .unwrap();

        let cache = default_cache(&dir);
        assert!(cache.get("anything").is_none());
        assert!(
            !dir.path().join("leftover.tmp").exists(),
            "a crash-orphaned temp file must not escape the cap forever"
        );
        let state = cache.inner.state.lock().unwrap();
        assert_eq!(state.total, 0, "only top-level .img files are ours");
        assert!(state.entries.is_empty());
    }

    #[test]
    fn remove_deletes_the_file_and_turns_the_next_get_into_a_miss() {
        let dir = TempDir::new("remove");
        let cache = default_cache(&dir);
        cache.put("u", b"bytes").unwrap();
        assert!(cache.get("u").is_some());

        cache.remove("u");

        assert!(cache.get("u").is_none());
        assert!(img_files(&dir.path()).is_empty());
        assert_eq!(cache.inner.state.lock().unwrap().total, 0);
    }

    #[test]
    fn the_filename_is_a_stable_32_hex_digit_hash() {
        let a = file_stem("https://example.com/a.jpg");
        assert_eq!(a.len(), 32);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(a, file_stem("https://example.com/a.jpg"));
        assert_ne!(a, file_stem("https://example.com/b.jpg"));
        assert_eq!(
            file_stem(""),
            "6c62272e07bb014262b821756295c58d",
            "FNV-1a 128 of the empty string is the offset basis"
        );
    }

    #[test]
    fn the_cache_can_move_between_blocking_tasks() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<DiskArtCache>();
    }
}
