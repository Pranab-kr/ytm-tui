//! Progressive HTTP-to-disk stream spooler with smart Range seeking and
//! automatic Stream-into-Cache ("Vault") persistence.
//!
//! Implements `symphonia_core::io::MediaSource` so Symphonia can decode and
//! seek both local cached/downloaded files and live YouTube HTTPS audio streams
//! identically. When a remote stream finishes cleanly, the temporary `.part`
//! file is atomically promoted into `cache_dir/<video_id>.<ext>` once the
//! reader handle drops (avoiding Windows sharing violations).

use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use bytes::Bytes;
use reqwest::header::{ACCEPT_RANGES, CONTENT_TYPE, RANGE, USER_AGENT};
use symphonia_core::io::MediaSource;
use tokio::sync::Notify;
use ytm_core::VideoId;

use crate::storage::AudioStorageManager;

pub const BROWSER_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) \
    AppleWebKit/537.36 (KHTML, like Gecko) Chrome/149.0.0.0 Safari/537.36";

/// Wait for sequential download when a seek lands within this distance of the
/// download frontier instead of opening a separate HTTP Range connection.
const NEARBY_SEEK_BYTES: u64 = 512 * 1024;

/// Byte chunk size for far-ahead HTTP Range seeks and lookahead prefetch.
const RANGE_CHUNK_SIZE: u64 = 512 * 1024;

/// Maximum time a reader waits for bytes from the downloader before treating
/// the stream as stalled.
const READ_STALL_TIMEOUT: Duration = Duration::from_secs(20);

/// Flush threshold for progressive disk writes once past initial container probing.
const WRITE_FLUSH_THRESHOLD: u64 = 32 * 1024;

/// Always flush promptly during the initial container header probe window.
const INITIAL_PROBE_WINDOW: u64 = 64 * 1024;

static PART_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, thiserror::Error)]
pub enum StreamOpenError {
    #[error("stream URL expired (HTTP {0})")]
    Expired(u16),
    #[error("HTTP error {0}")]
    Http(u16),
    #[error("network error: {0}")]
    Network(String),
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
}

/// Detect the real audio container extension from leading magic bytes, falling
/// back to the HTTP `Content-Type` header.
pub fn detect_audio_ext(header: &[u8], content_type: Option<&str>) -> &'static str {
    if header.len() >= 4 {
        // Matroska / WebM EBML header
        if header[..4] == [0x1A, 0x45, 0xDF, 0xA3] {
            return "webm";
        }
        // Ogg container (Opus or Vorbis)
        if &header[..4] == b"OggS" {
            return "ogg";
        }
        // FLAC
        if &header[..4] == b"fLaC" {
            return "flac";
        }
        // WAV (RIFF....WAVE)
        if header.len() >= 12 && &header[..4] == b"RIFF" && &header[8..12] == b"WAVE" {
            return "wav";
        }
        // ISO BMFF / MP4 / M4A (....ftyp)
        if header.len() >= 8 && &header[4..8] == b"ftyp" {
            return "m4a";
        }
        // MP3 with ID3v2 header or MPEG sync word
        if &header[..3] == b"ID3"
            || (header[0] == 0xFF && (header[1] & 0xE0) == 0xE0 && (header[1] & 0x06) != 0)
        {
            return "mp3";
        }
    }

    if let Some(ct) = content_type {
        let lower = ct.to_ascii_lowercase();
        if lower.contains("webm") || lower.contains("matroska") {
            return "webm";
        }
        if lower.contains("mp4") || lower.contains("m4a") || lower.contains("aac") {
            return "m4a";
        }
        if lower.contains("ogg") || lower.contains("opus") {
            return "ogg";
        }
        if lower.contains("mpeg") || lower.contains("mp3") {
            return "mp3";
        }
        if lower.contains("flac") {
            return "flac";
        }
        if lower.contains("wav") {
            return "wav";
        }
    }

    "m4a"
}

/// Builds a shared pooled HTTP client for audio streaming.
pub fn build_stream_client() -> reqwest::Client {
    reqwest::Client::builder()
        .use_rustls_tls()
        .connect_timeout(Duration::from_secs(12))
        .tcp_keepalive(Some(Duration::from_secs(30)))
        .pool_idle_timeout(Duration::from_secs(60))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

/// Optional target for committing a fully downloaded stream into `cache_dir`.
#[derive(Clone)]
pub struct VaultTarget {
    pub video_id: VideoId,
    pub storage: AudioStorageManager,
}

struct SharedState {
    downloaded: u64,
    total_len: Option<u64>,
    finished: bool,
    error: Option<String>,
    expired: bool,
    header_bytes: Vec<u8>,
    content_type: Option<String>,
}

struct SpoolShared {
    state: Mutex<SharedState>,
    condvar: Condvar,
    cancelled: AtomicBool,
    /// Lock-free mirror of `state.downloaded` (flushed bytes safe to read from disk).
    downloaded_atomic: AtomicU64,
    /// Set by `RemoteReader::read` when blocked waiting on progressive download.
    reader_waiting: AtomicBool,
    /// Wakes `download_loop` immediately on cancellation instead of waiting for network timeout.
    cancel_notify: Notify,
}

struct RemoteReader {
    /// Handle to the `.part` file being progressively written by the background task.
    file: Option<File>,
    /// Current OS file offset of `self.file`, avoiding redundant `seek()` syscalls.
    file_pos: u64,
    part_path: PathBuf,
    pos: u64,
    total_len: Option<u64>,
    accept_ranges: bool,
    url: Arc<str>,
    client: reqwest::Client,
    rt: tokio::runtime::Handle,
    shared: Arc<SpoolShared>,
    vault: Option<VaultTarget>,
    /// Secondary ranged HTTP buffer used when seeking far ahead of `downloaded`.
    range_buf: Option<RangeCursor>,
    /// Async prefetch of the next 512 KiB range chunk while consuming `range_buf`.
    prefetch_range: Option<(u64, tokio::task::JoinHandle<io::Result<Bytes>>)>,
}

struct RangeCursor {
    start_offset: u64,
    bytes: Bytes,
}

async fn fetch_range_bytes(
    client: reqwest::Client,
    url: Arc<str>,
    offset: u64,
    total_len: Option<u64>,
) -> io::Result<Bytes> {
    if let Some(total) = total_len
        && offset >= total
    {
        return Ok(Bytes::new());
    }
    let end = match total_len {
        Some(total) if total > 0 => (offset + RANGE_CHUNK_SIZE - 1).min(total - 1),
        _ => offset + RANGE_CHUNK_SIZE - 1,
    };
    let range_header = format!("bytes={offset}-{end}");
    let resp = tokio::time::timeout(
        Duration::from_secs(12),
        client
            .get(url.as_ref())
            .header(USER_AGENT, BROWSER_USER_AGENT)
            .header(RANGE, range_header)
            .send(),
    )
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "range request timed out"))?
    .map_err(|e| io::Error::other(e.to_string()))?;

    let code = resp.status().as_u16();
    if code == 403 || code == 410 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("range HTTP {code}"),
        ));
    }
    if !resp.status().is_success() {
        return Err(io::Error::other(format!("range HTTP {code}")));
    }
    tokio::time::timeout(Duration::from_secs(12), resp.bytes())
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "range read timed out"))?
        .map_err(|e| io::Error::other(e.to_string()))
}

impl RemoteReader {
    fn open(
        client: reqwest::Client,
        url: String,
        vault: Option<VaultTarget>,
        rt: tokio::runtime::Handle,
    ) -> Result<Self, StreamOpenError> {
        let dir = vault
            .as_ref()
            .map(|v| v.storage.cache_dir().to_path_buf())
            .unwrap_or_else(std::env::temp_dir);
        let _ = std::fs::create_dir_all(&dir);

        let seq = PART_COUNTER.fetch_add(1, Ordering::Relaxed);
        let stem = vault
            .as_ref()
            .and_then(|v| crate::storage::safe_file_stem(&v.video_id))
            .unwrap_or("stream");
        let part_path = dir.join(format!("{stem}.{}.{seq}.part", std::process::id()));

        let url: Arc<str> = Arc::from(url);

        // Perform the initial HTTP GET synchronously via the runtime handle so
        // 403/410 expired URLs fail immediately at load time.
        let req_client = client.clone();
        let req_url = Arc::clone(&url);
        let response = rt.block_on(async move {
            tokio::time::timeout(
                Duration::from_secs(15),
                req_client
                    .get(req_url.as_ref())
                    .header(USER_AGENT, BROWSER_USER_AGENT)
                    .send(),
            )
            .await
        });

        let response = match response {
            Ok(Ok(resp)) => resp,
            Ok(Err(e)) => return Err(StreamOpenError::Network(e.to_string())),
            Err(_) => return Err(StreamOpenError::Network("stream request timed out".into())),
        };

        let status = response.status();
        if status.as_u16() == 403 || status.as_u16() == 410 {
            return Err(StreamOpenError::Expired(status.as_u16()));
        }
        if !status.is_success() {
            return Err(StreamOpenError::Http(status.as_u16()));
        }

        let total_len = response.content_length();
        let accept_ranges = response
            .headers()
            .get(ACCEPT_RANGES)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.eq_ignore_ascii_case("bytes"))
            || total_len.is_some();
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);

        let writer = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&part_path)?;
        let reader = OpenOptions::new().read(true).open(&part_path)?;

        let shared = Arc::new(SpoolShared {
            state: Mutex::new(SharedState {
                downloaded: 0,
                total_len,
                finished: false,
                error: None,
                expired: false,
                header_bytes: Vec::with_capacity(64),
                content_type,
            }),
            condvar: Condvar::new(),
            cancelled: AtomicBool::new(false),
            downloaded_atomic: AtomicU64::new(0),
            reader_waiting: AtomicBool::new(false),
            cancel_notify: Notify::new(),
        });

        let bg_shared = Arc::clone(&shared);
        let bg_client = client.clone();
        let bg_url = Arc::clone(&url);
        let bg_part_path = part_path.clone();
        rt.spawn(async move {
            download_loop(bg_client, bg_url, response, writer, bg_part_path, bg_shared).await;
        });

        Ok(Self {
            file: Some(reader),
            file_pos: 0,
            part_path,
            pos: 0,
            total_len,
            accept_ranges,
            url,
            client,
            rt,
            shared,
            vault,
            range_buf: None,
            prefetch_range: None,
        })
    }

    fn cancel_prefetch_range(&mut self) {
        if let Some((_, handle)) = self.prefetch_range.take() {
            handle.abort();
        }
    }

    fn maybe_prefetch_next_range(&mut self, rc_start: u64, rc_len: u64) {
        if self.prefetch_range.is_some() || rc_len == 0 {
            return;
        }
        let next_offset = rc_start.saturating_add(rc_len);
        if self.total_len.is_some_and(|t| next_offset >= t) {
            return;
        }
        if self.pos >= rc_start.saturating_add(rc_len / 2) {
            let client = self.client.clone();
            let url = Arc::clone(&self.url);
            let total_len = self.total_len;
            let handle = self
                .rt
                .spawn(fetch_range_bytes(client, url, next_offset, total_len));
            self.prefetch_range = Some((next_offset, handle));
        }
    }

    /// Fetch a chunk directly via HTTP Range when seeking far past `downloaded`,
    /// reusing an already-prefetched chunk when available.
    fn fetch_range_chunk(&mut self, offset: u64) -> io::Result<()> {
        if let Some(total) = self.total_len
            && offset >= total
        {
            self.range_buf = None;
            self.cancel_prefetch_range();
            return Ok(());
        }

        if let Some((pref_offset, handle)) = self.prefetch_range.take() {
            if pref_offset == offset {
                match self.rt.block_on(handle) {
                    Ok(Ok(bytes)) => {
                        self.range_buf = Some(RangeCursor {
                            start_offset: offset,
                            bytes,
                        });
                        return Ok(());
                    }
                    Ok(Err(e)) if e.kind() == io::ErrorKind::PermissionDenied => return Err(e),
                    _ => {}
                }
            } else {
                handle.abort();
            }
        }

        let bytes = self.rt.block_on(fetch_range_bytes(
            self.client.clone(),
            Arc::clone(&self.url),
            offset,
            self.total_len,
        ))?;

        self.range_buf = Some(RangeCursor {
            start_offset: offset,
            bytes,
        });
        Ok(())
    }
}

async fn download_loop(
    client: reqwest::Client,
    url: Arc<str>,
    initial_response: reqwest::Response,
    writer: File,
    part_path: PathBuf,
    shared: Arc<SpoolShared>,
) {
    let mut writer = BufWriter::with_capacity(64 * 1024, writer);
    let mut response = initial_response;
    let mut written: u64 = 0;
    let mut flushed: u64 = 0;
    let mut header_captured: usize = 0;
    let mut retries: u32 = 0;
    const MAX_RETRIES: u32 = 3;

    let abort_and_cleanup =
        |writer: BufWriter<File>, expired: bool, error: Option<String>, shared: &SpoolShared| {
            drop(writer);
            let _ = std::fs::remove_file(&part_path);
            let mut st = shared.state.lock().unwrap_or_else(|p| p.into_inner());
            if expired {
                st.expired = true;
            }
            if error.is_some() {
                st.error = error;
            }
            st.finished = true;
            shared.condvar.notify_all();
        };

    loop {
        if shared.cancelled.load(Ordering::Relaxed) {
            break;
        }
        let chunk_res = tokio::select! {
            biased;
            _ = shared.cancel_notify.notified() => break,
            res = tokio::time::timeout(Duration::from_secs(15), response.chunk()) => res,
        };
        match chunk_res {
            Ok(Ok(Some(chunk))) => {
                if chunk.is_empty() {
                    continue;
                }
                if let Err(e) = writer.write_all(&chunk) {
                    abort_and_cleanup(writer, false, Some(e.to_string()), &shared);
                    return;
                }
                written += chunk.len() as u64;
                if header_captured < 64 {
                    let need = 64 - header_captured;
                    let take = need.min(chunk.len());
                    let mut st = shared.state.lock().unwrap_or_else(|p| p.into_inner());
                    st.header_bytes.extend_from_slice(&chunk[..take]);
                    header_captured = st.header_bytes.len();
                }

                let should_flush = written - flushed >= WRITE_FLUSH_THRESHOLD
                    || written <= INITIAL_PROBE_WINDOW
                    || shared.reader_waiting.load(Ordering::Acquire);
                if should_flush {
                    if let Err(e) = writer.flush() {
                        abort_and_cleanup(writer, false, Some(e.to_string()), &shared);
                        return;
                    }
                    flushed = written;
                    let mut st = shared.state.lock().unwrap_or_else(|p| p.into_inner());
                    st.downloaded = flushed;
                    shared.downloaded_atomic.store(flushed, Ordering::Release);
                    shared.condvar.notify_all();
                }
                retries = 0;
            }
            Ok(Ok(None)) => {
                if let Err(e) = writer.flush() {
                    abort_and_cleanup(writer, false, Some(e.to_string()), &shared);
                    return;
                }
                flushed = written;
                let expected = {
                    let mut st = shared.state.lock().unwrap_or_else(|p| p.into_inner());
                    st.downloaded = flushed;
                    shared.downloaded_atomic.store(flushed, Ordering::Release);
                    shared.condvar.notify_all();
                    st.total_len
                };
                // If Content-Length was known and the connection closed early,
                // resume with a Range request instead of truncating the track.
                if let Some(total) = expected
                    && written < total
                    && retries < MAX_RETRIES
                    && !shared.cancelled.load(Ordering::Relaxed)
                {
                    retries += 1;
                    if let Ok(resp) = resume_from(&client, url.as_ref(), written).await {
                        response = resp;
                        continue;
                    }
                    abort_and_cleanup(
                        writer,
                        false,
                        Some("connection closed early".into()),
                        &shared,
                    );
                    return;
                }
                // Drop the writer handle BEFORE marking `finished = true` so Windows
                // allows `RemoteReader::drop` to atomically rename `.part` into cache_dir.
                drop(writer);
                let mut st = shared.state.lock().unwrap_or_else(|p| p.into_inner());
                st.downloaded = written;
                st.total_len = Some(written);
                st.finished = true;
                shared.downloaded_atomic.store(written, Ordering::Release);
                shared.condvar.notify_all();
                return;
            }
            Ok(Err(e)) => {
                let _ = writer.flush();
                if retries < MAX_RETRIES && !shared.cancelled.load(Ordering::Relaxed) {
                    retries += 1;
                    tokio::select! {
                        biased;
                        _ = shared.cancel_notify.notified() => break,
                        _ = tokio::time::sleep(Duration::from_millis(250 * u64::from(retries))) => {}
                    }
                    if shared.cancelled.load(Ordering::Relaxed) {
                        break;
                    }
                    match resume_from(&client, url.as_ref(), written).await {
                        Ok(resp) => {
                            response = resp;
                            continue;
                        }
                        Err(StreamOpenError::Expired(_)) => {
                            abort_and_cleanup(
                                writer,
                                true,
                                Some("stream URL expired".into()),
                                &shared,
                            );
                            return;
                        }
                        Err(_) => {}
                    }
                }
                abort_and_cleanup(writer, false, Some(e.to_string()), &shared);
                return;
            }
            Err(_) => {
                let _ = writer.flush();
                if retries < MAX_RETRIES && !shared.cancelled.load(Ordering::Relaxed) {
                    retries += 1;
                    if let Ok(resp) = resume_from(&client, url.as_ref(), written).await {
                        response = resp;
                        continue;
                    }
                }
                abort_and_cleanup(writer, false, Some("stream stalled".into()), &shared);
                return;
            }
        }
    }

    abort_and_cleanup(writer, false, None, &shared);
}

async fn resume_from(
    client: &reqwest::Client,
    url: &str,
    offset: u64,
) -> Result<reqwest::Response, StreamOpenError> {
    let resp = tokio::time::timeout(
        Duration::from_secs(12),
        client
            .get(url)
            .header(USER_AGENT, BROWSER_USER_AGENT)
            .header(RANGE, format!("bytes={offset}-"))
            .send(),
    )
    .await
    .map_err(|_| StreamOpenError::Network("resume timed out".into()))?
    .map_err(|e| StreamOpenError::Network(e.to_string()))?;

    let code = resp.status().as_u16();
    if code == 403 || code == 410 {
        return Err(StreamOpenError::Expired(code));
    }
    if code != 206 && !(offset == 0 && resp.status().is_success()) {
        return Err(StreamOpenError::Http(code));
    }
    Ok(resp)
}

impl Read for RemoteReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }

        // Lock-free fast check against the flushed download frontier.
        let downloaded = self.shared.downloaded_atomic.load(Ordering::Acquire);

        // If the reader jumped far ahead of the progressive download, serve
        // from a Range buffer until the progressive download catches up.
        if self.pos >= downloaded
            && self.accept_ranges
            && self.pos.saturating_sub(downloaded) > NEARBY_SEEK_BYTES
        {
            if let Some(rc) = &self.range_buf {
                let rc_start = rc.start_offset;
                let rc_len = rc.bytes.len() as u64;
                let end = rc_start + rc_len;
                if self.pos >= rc_start && self.pos < end {
                    let rel = (self.pos - rc_start) as usize;
                    let avail = &rc.bytes[rel..];
                    let n = avail.len().min(buf.len());
                    buf[..n].copy_from_slice(&avail[..n]);
                    self.pos += n as u64;
                    self.maybe_prefetch_next_range(rc_start, rc_len);
                    return Ok(n);
                }
            }
            match self.fetch_range_chunk(self.pos) {
                Ok(()) => {
                    if let Some(rc) = &self.range_buf
                        && !rc.bytes.is_empty()
                    {
                        let rc_start = rc.start_offset;
                        let rc_len = rc.bytes.len() as u64;
                        let n = rc.bytes.len().min(buf.len());
                        buf[..n].copy_from_slice(&rc.bytes[..n]);
                        self.pos += n as u64;
                        self.maybe_prefetch_next_range(rc_start, rc_len);
                        return Ok(n);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return Err(e),
                Err(_) => {}
            }
        } else {
            self.range_buf = None;
            self.cancel_prefetch_range();
        }

        // Only lock & wait when the reader actually overtakes the flushed frontier.
        if self.pos >= downloaded {
            self.shared.reader_waiting.store(true, Ordering::Release);
            let wait_res = (|| -> io::Result<Option<usize>> {
                let mut st = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
                let deadline = std::time::Instant::now() + READ_STALL_TIMEOUT;
                while st.downloaded <= self.pos && !st.finished {
                    if self.shared.cancelled.load(Ordering::Relaxed) {
                        return Ok(Some(0));
                    }
                    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                    if remaining.is_zero() {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "audio stream stalled",
                        ));
                    }
                    let (guard, _) = self
                        .shared
                        .condvar
                        .wait_timeout(st, remaining)
                        .unwrap_or_else(|p| p.into_inner());
                    st = guard;
                }
                if st.downloaded <= self.pos {
                    if let Some(err) = &st.error {
                        let kind = if st.expired {
                            io::ErrorKind::PermissionDenied
                        } else {
                            io::ErrorKind::Other
                        };
                        return Err(io::Error::new(kind, err.clone()));
                    }
                    return Ok(Some(0));
                }
                Ok(None)
            })();
            self.shared.reader_waiting.store(false, Ordering::Release);
            if let Some(early_n) = wait_res? {
                return Ok(early_n);
            }
        }

        let Some(file) = self.file.as_mut() else {
            return Ok(0);
        };
        if self.file_pos != self.pos {
            file.seek(SeekFrom::Start(self.pos))?;
            self.file_pos = self.pos;
        }
        let n = file.read(buf)?;
        self.pos += n as u64;
        self.file_pos = self.pos;
        Ok(n)
    }
}

impl Seek for RemoteReader {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let len = {
            let st = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
            st.total_len.or(self.total_len).unwrap_or(st.downloaded)
        };
        let target: i128 = match pos {
            SeekFrom::Start(o) => i128::from(o),
            SeekFrom::Current(delta) => i128::from(self.pos) + i128::from(delta),
            SeekFrom::End(delta) => i128::from(len) + i128::from(delta),
        };
        if target < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek before start of stream",
            ));
        }
        let target = target as u64;
        self.pos = target;
        Ok(target)
    }
}

impl Drop for RemoteReader {
    fn drop(&mut self) {
        self.cancel_prefetch_range();
        // Close our read handle FIRST so Windows allows renaming or deleting `.part`.
        self.file.take();

        let (commit_ready, ext) = {
            let st = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
            let complete = st.finished
                && st.error.is_none()
                && !self.shared.cancelled.load(Ordering::Relaxed)
                && st.downloaded > 0
                && st.total_len.is_none_or(|t| st.downloaded >= t);
            let ext = detect_audio_ext(&st.header_bytes, st.content_type.as_deref());
            (complete, ext)
        };

        if commit_ready
            && let Some(vault) = self.vault.take()
            && let Some(stem) = crate::storage::safe_file_stem(&vault.video_id)
        {
            let final_path = vault.storage.cache_dir().join(format!("{stem}.{ext}"));
            if !final_path.exists() {
                if std::fs::rename(&self.part_path, &final_path).is_ok() {
                    // Offload directory scan + LRU unlink so dropping a finished
                    // stream never stalls the audio decoder thread.
                    self.rt.spawn_blocking(move || {
                        let _ = vault.storage.prune_cache_except(Some(&vault.video_id));
                    });
                    return;
                }
            } else {
                let _ = std::fs::remove_file(&self.part_path);
                return;
            }
        }

        // Not complete (or skipped early): wake `download_loop` immediately so
        // it drops its writer and deletes `.part` without stalling this thread.
        self.shared.cancelled.store(true, Ordering::Release);
        self.shared.cancel_notify.notify_waiters();
        self.shared.condvar.notify_all();
        let _ = std::fs::remove_file(&self.part_path);
    }
}

enum SpoolSourceInner {
    Local { file: File, len: u64 },
    Remote(Box<RemoteReader>),
}

/// Symphonia `MediaSource` backed either by a local file or a progressive
/// HTTP spool with Vault caching.
pub struct SpoolSource(SpoolSourceInner);

impl SpoolSource {
    pub fn from_file(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        Ok(Self(SpoolSourceInner::Local { file, len }))
    }

    pub fn from_url(
        client: reqwest::Client,
        url: String,
        vault: Option<VaultTarget>,
        rt: tokio::runtime::Handle,
    ) -> Result<Self, StreamOpenError> {
        Ok(Self(SpoolSourceInner::Remote(Box::new(
            RemoteReader::open(client, url, vault, rt)?,
        ))))
    }
}

impl Read for SpoolSource {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match &mut self.0 {
            SpoolSourceInner::Local { file, .. } => file.read(buf),
            SpoolSourceInner::Remote(r) => r.read(buf),
        }
    }
}

impl Seek for SpoolSource {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        match &mut self.0 {
            SpoolSourceInner::Local { file, .. } => file.seek(pos),
            SpoolSourceInner::Remote(r) => r.seek(pos),
        }
    }
}

impl MediaSource for SpoolSource {
    fn is_seekable(&self) -> bool {
        match &self.0 {
            SpoolSourceInner::Local { .. } => true,
            SpoolSourceInner::Remote(r) => r.accept_ranges || r.total_len.is_some(),
        }
    }

    fn byte_len(&self) -> Option<u64> {
        match &self.0 {
            SpoolSourceInner::Local { len, .. } => Some(*len),
            SpoolSourceInner::Remote(r) => {
                let st = r.shared.state.lock().unwrap_or_else(|p| p.into_inner());
                st.total_len.or(r.total_len)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_real_container_from_magic_bytes() {
        assert_eq!(
            detect_audio_ext(&[0x1A, 0x45, 0xDF, 0xA3, 0x01], None),
            "webm"
        );
        assert_eq!(
            detect_audio_ext(&[0x00, 0x00, 0x00, 0x20, b'f', b't', b'y', b'p'], None),
            "m4a"
        );
        assert_eq!(detect_audio_ext(b"OggS\x00\x02", None), "ogg");
        assert_eq!(detect_audio_ext(b"fLaC\x00\x00", None), "flac");
        assert_eq!(detect_audio_ext(b"RIFF\x24\x00\x00\x00WAVE", None), "wav");
        assert_eq!(detect_audio_ext(b"ID3\x04\x00", None), "mp3");
    }

    #[test]
    fn falls_back_to_content_type_when_magic_unknown() {
        assert_eq!(
            detect_audio_ext(&[], Some("audio/webm; codecs=opus")),
            "webm"
        );
        assert_eq!(detect_audio_ext(&[], Some("audio/mp4")), "m4a");
        assert_eq!(detect_audio_ext(&[], Some("audio/ogg")), "ogg");
        assert_eq!(detect_audio_ext(&[], Some("audio/mpeg")), "mp3");
        assert_eq!(detect_audio_ext(&[], None), "m4a");
    }

    #[test]
    fn local_spool_source_reads_and_seeks() {
        let dir = std::env::temp_dir().join(format!("ytm-spool-local-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file_path = dir.join("sample.bin");
        std::fs::write(&file_path, b"0123456789abcdef").unwrap();

        let mut src = SpoolSource::from_file(&file_path).unwrap();
        assert!(src.is_seekable());
        assert_eq!(src.byte_len(), Some(16));

        let mut buf = [0u8; 4];
        src.seek(SeekFrom::Start(10)).unwrap();
        src.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"abcd");

        drop(src);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
