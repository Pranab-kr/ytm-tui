//! Progressive HTTP-to-disk stream spooler with smart Range seeking and
//! automatic Stream-into-Cache ("Vault") persistence.
//!
//! Implements `symphonia_core::io::MediaSource` so Symphonia can decode and
//! seek both local cached/downloaded files and live YouTube HTTPS audio streams
//! identically. When a remote stream finishes cleanly, the temporary `.part`
//! file is atomically promoted into `cache_dir/<video_id>.<ext>` once the
//! reader handle drops (avoiding Windows sharing violations).

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use reqwest::header::{ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_TYPE, RANGE, USER_AGENT};
use symphonia_core::io::MediaSource;
use ytm_core::VideoId;

use crate::storage::AudioStorageManager;

pub const BROWSER_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) \
    AppleWebKit/537.36 (KHTML, like Gecko) Chrome/149.0.0.0 Safari/537.36";

/// Wait for sequential download when a seek lands within this distance of the
/// download frontier instead of opening a separate HTTP Range connection.
const NEARBY_SEEK_BYTES: u64 = 512 * 1024;

/// Maximum time a reader waits for bytes from the downloader before treating
/// the stream as stalled.
const READ_STALL_TIMEOUT: Duration = Duration::from_secs(20);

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
}

struct RemoteReader {
    /// Handle to the `.part` file being progressively written by the background task.
    file: Option<File>,
    part_path: PathBuf,
    pos: u64,
    total_len: Option<u64>,
    accept_ranges: bool,
    url: String,
    client: reqwest::Client,
    rt: tokio::runtime::Handle,
    shared: Arc<SpoolShared>,
    vault: Option<VaultTarget>,
    /// Secondary ranged HTTP buffer used when seeking far ahead of `downloaded`.
    range_buf: Option<RangeCursor>,
}

struct RangeCursor {
    start_offset: u64,
    pos: u64,
    bytes: Vec<u8>,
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

        // Perform the initial HTTP GET synchronously via the runtime handle so
        // 403/410 expired URLs fail immediately at load time.
        let req_client = client.clone();
        let req_url = url.clone();
        let response = rt.block_on(async move {
            tokio::time::timeout(
                Duration::from_secs(15),
                req_client
                    .get(&req_url)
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

        let total_len = response
            .headers()
            .get(CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok())
            .or_else(|| response.content_length());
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
        });

        let bg_shared = Arc::clone(&shared);
        let bg_client = client.clone();
        let bg_url = url.clone();
        rt.spawn(async move {
            download_loop(bg_client, bg_url, response, writer, bg_shared).await;
        });

        Ok(Self {
            file: Some(reader),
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
        })
    }

    /// Fetch a chunk directly via HTTP Range when seeking far past `downloaded`.
    fn fetch_range_chunk(&mut self, offset: u64) -> io::Result<()> {
        const CHUNK_SIZE: u64 = 512 * 1024;
        let end = match self.total_len {
            Some(total) if total > 0 => (offset + CHUNK_SIZE - 1).min(total - 1),
            _ => offset + CHUNK_SIZE - 1,
        };
        if let Some(total) = self.total_len
            && offset >= total
        {
            self.range_buf = None;
            return Ok(());
        }
        let range_header = format!("bytes={offset}-{end}");
        let client = self.client.clone();
        let url = self.url.clone();
        let bytes = self.rt.block_on(async move {
            let resp = tokio::time::timeout(
                Duration::from_secs(12),
                client
                    .get(&url)
                    .header(USER_AGENT, BROWSER_USER_AGENT)
                    .header(RANGE, range_header)
                    .send(),
            )
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "range request timed out"))?
            .map_err(|e| io::Error::other(e.to_string()))?;

            if !resp.status().is_success() {
                return Err(io::Error::other(format!(
                    "range HTTP {}",
                    resp.status().as_u16()
                )));
            }
            let data = tokio::time::timeout(Duration::from_secs(12), resp.bytes())
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "range read timed out"))?
                .map_err(|e| io::Error::other(e.to_string()))?;
            Ok::<Vec<u8>, io::Error>(data.to_vec())
        })?;

        self.range_buf = Some(RangeCursor {
            start_offset: offset,
            pos: offset,
            bytes,
        });
        Ok(())
    }
}

async fn download_loop(
    client: reqwest::Client,
    url: String,
    initial_response: reqwest::Response,
    mut writer: File,
    shared: Arc<SpoolShared>,
) {
    let mut response = initial_response;
    let mut written: u64 = 0;
    let mut retries: u32 = 0;
    const MAX_RETRIES: u32 = 3;

    loop {
        if shared.cancelled.load(Ordering::Relaxed) {
            break;
        }
        match tokio::time::timeout(Duration::from_secs(15), response.chunk()).await {
            Ok(Ok(Some(chunk))) => {
                if chunk.is_empty() {
                    continue;
                }
                if let Err(e) = writer.write_all(&chunk) {
                    let mut st = shared.state.lock().unwrap_or_else(|p| p.into_inner());
                    st.error = Some(e.to_string());
                    st.finished = true;
                    shared.condvar.notify_all();
                    return;
                }
                written += chunk.len() as u64;
                let mut st = shared.state.lock().unwrap_or_else(|p| p.into_inner());
                if st.header_bytes.len() < 64 {
                    let need = 64 - st.header_bytes.len();
                    let take = need.min(chunk.len());
                    st.header_bytes.extend_from_slice(&chunk[..take]);
                }
                st.downloaded = written;
                shared.condvar.notify_all();
                retries = 0;
            }
            Ok(Ok(None)) => {
                let _ = writer.flush();
                let expected = {
                    let st = shared.state.lock().unwrap_or_else(|p| p.into_inner());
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
                    if let Ok(resp) = resume_from(&client, &url, written).await {
                        response = resp;
                        continue;
                    }
                    drop(writer);
                    let mut st = shared.state.lock().unwrap_or_else(|p| p.into_inner());
                    st.error = Some("connection closed early".into());
                    st.finished = true;
                    shared.condvar.notify_all();
                    return;
                }
                // Drop the writer handle BEFORE marking `finished = true` so Windows
                // allows `RemoteReader::drop` to atomically rename `.part` into cache_dir.
                drop(writer);
                let mut st = shared.state.lock().unwrap_or_else(|p| p.into_inner());
                st.total_len = Some(written);
                st.finished = true;
                shared.condvar.notify_all();
                return;
            }
            Ok(Err(e)) => {
                if retries < MAX_RETRIES && !shared.cancelled.load(Ordering::Relaxed) {
                    retries += 1;
                    tokio::time::sleep(Duration::from_millis(250 * u64::from(retries))).await;
                    match resume_from(&client, &url, written).await {
                        Ok(resp) => {
                            response = resp;
                            continue;
                        }
                        Err(StreamOpenError::Expired(_)) => {
                            let mut st = shared.state.lock().unwrap_or_else(|p| p.into_inner());
                            st.expired = true;
                            st.error = Some("stream URL expired".into());
                            st.finished = true;
                            shared.condvar.notify_all();
                            return;
                        }
                        Err(_) => {}
                    }
                }
                let mut st = shared.state.lock().unwrap_or_else(|p| p.into_inner());
                st.error = Some(e.to_string());
                st.finished = true;
                shared.condvar.notify_all();
                return;
            }
            Err(_) => {
                if retries < MAX_RETRIES && !shared.cancelled.load(Ordering::Relaxed) {
                    retries += 1;
                    if let Ok(resp) = resume_from(&client, &url, written).await {
                        response = resp;
                        continue;
                    }
                }
                let mut st = shared.state.lock().unwrap_or_else(|p| p.into_inner());
                st.error = Some("stream stalled".into());
                st.finished = true;
                shared.condvar.notify_all();
                return;
            }
        }
    }

    let mut st = shared.state.lock().unwrap_or_else(|p| p.into_inner());
    st.finished = true;
    shared.condvar.notify_all();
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

        // Check if we can serve straight from the local progressive file.
        let downloaded = {
            let st = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
            st.downloaded
        };

        // If the reader jumped far ahead of the progressive download, serve
        // from a Range buffer until the progressive download catches up.
        if self.pos >= downloaded
            && self.accept_ranges
            && self.pos.saturating_sub(downloaded) > NEARBY_SEEK_BYTES
        {
            if let Some(rc) = &mut self.range_buf {
                let end = rc.start_offset + rc.bytes.len() as u64;
                if self.pos >= rc.start_offset && self.pos < end {
                    let rel = (self.pos - rc.start_offset) as usize;
                    let avail = &rc.bytes[rel..];
                    let n = avail.len().min(buf.len());
                    buf[..n].copy_from_slice(&avail[..n]);
                    self.pos += n as u64;
                    rc.pos = self.pos;
                    return Ok(n);
                }
            }
            if self.fetch_range_chunk(self.pos).is_ok()
                && let Some(rc) = &mut self.range_buf
                && !rc.bytes.is_empty()
            {
                let n = rc.bytes.len().min(buf.len());
                buf[..n].copy_from_slice(&rc.bytes[..n]);
                self.pos += n as u64;
                rc.pos = self.pos;
                return Ok(n);
            }
        } else {
            self.range_buf = None;
        }

        // Wait until the progressive downloader has bytes at `self.pos` or ends.
        {
            let mut st = self.shared.state.lock().unwrap_or_else(|p| p.into_inner());
            let deadline = std::time::Instant::now() + READ_STALL_TIMEOUT;
            while st.downloaded <= self.pos && !st.finished {
                if self.shared.cancelled.load(Ordering::Relaxed) {
                    return Ok(0);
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
                return Ok(0);
            }
        }

        let Some(file) = self.file.as_mut() else {
            return Ok(0);
        };
        file.seek(SeekFrom::Start(self.pos))?;
        let n = file.read(buf)?;
        self.pos += n as u64;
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
            && let Some(vault) = &self.vault
            && let Some(stem) = crate::storage::safe_file_stem(&vault.video_id)
        {
            let final_path = vault.storage.cache_dir().join(format!("{stem}.{ext}"));
            if !final_path.exists() {
                if std::fs::rename(&self.part_path, &final_path).is_ok() {
                    let _ = vault.storage.prune_cache();
                    return;
                }
            } else {
                let _ = std::fs::remove_file(&self.part_path);
                return;
            }
        }

        // Not complete (or skipped early): stop background download & delete `.part`.
        self.shared.cancelled.store(true, Ordering::Relaxed);
        self.shared.condvar.notify_all();
        // Best-effort cleanup; if the background writer still holds it on Windows,
        // wait briefly for the writer to notice `cancelled` and drop.
        for _ in 0..5 {
            if std::fs::remove_file(&self.part_path).is_ok() || !self.part_path.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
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

    /// Signal an in-flight remote download to abort immediately (e.g., on Stop/Skip).
    pub fn cancel(&self) {
        if let SpoolSourceInner::Remote(r) = &self.0 {
            r.shared.cancelled.store(true, Ordering::Relaxed);
            r.shared.condvar.notify_all();
        }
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
