//! The player actor: coordinates the queue, async cancellable `yt-dlp` stream
//! resolution, bounded lookahead prefetch, gapless pre-buffering, and the
//! pure-Rust `AudioEngine`.

use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use reqwest::header::USER_AGENT;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use ytm_core::{Track, TrackDuration, VideoId};

use crate::audio_backend::{AudioEngine, AudioEvent, AudioSourceSpec, EndReason};
use crate::player::*;
use crate::queue::Queue;
use crate::resolver::{ResolvedStream, StreamResolver};
use crate::storage::{AudioStorageManager, safe_file_stem};
use crate::stream_spool::{BROWSER_USER_AGENT, VaultTarget, build_stream_client, detect_audio_ext};

/// Seconds before EOF at which gapless pre-buffering starts opening the next track.
const GAPLESS_LEAD_SECS: u64 = 15;

/// Sequence counter for temporary prefetch `.part` files.
static PREFETCH_PART_SEQ: AtomicU64 = AtomicU64::new(0);

/// One retry per track, per FR-P6.
#[derive(Default)]
pub struct RetryState {
    used: bool,
}

impl RetryState {
    pub fn should_retry(&mut self) -> bool {
        if self.used {
            false
        } else {
            self.used = true;
            true
        }
    }
    pub fn reset(&mut self) {
        self.used = false;
    }
}

/// Startup tuning options for the player actor.
#[derive(Debug, Clone)]
pub struct PlayerOptions {
    pub volume: u8,
    pub normalize: bool,
    pub gapless: bool,
    pub cookie_header_file: Option<PathBuf>,
    pub storage: Option<AudioStorageManager>,
    /// Optional shared HTTP client to consolidate TLS/connection pools across crates.
    pub http_client: Option<reqwest::Client>,
}

impl Default for PlayerOptions {
    fn default() -> Self {
        Self {
            volume: 70,
            normalize: true,
            gapless: true,
            cookie_header_file: None,
            storage: None,
            http_client: None,
        }
    }
}

/// Handle held by the event loop. Never blocks.
pub struct AudioPlayer {
    tx: mpsc::UnboundedSender<PlayerCommand>,
}

/// Backwards-compatible alias for callers expecting `MpvPlayer`.
pub type MpvPlayer = AudioPlayer;

impl Player for AudioPlayer {
    fn send(&self, cmd: PlayerCommand) -> Result<(), PlayerError> {
        self.tx.send(cmd).map_err(|_| PlayerError::ActorGone)
    }
}

/// Start the actor with default options (normalize=true, gapless=true).
pub fn spawn_player(
    volume: u8,
    cookie_header_file: Option<PathBuf>,
    storage: Option<AudioStorageManager>,
) -> Result<(AudioPlayer, mpsc::UnboundedReceiver<PlayerEvent>), PlayerError> {
    spawn_player_with_options(PlayerOptions {
        volume,
        cookie_header_file,
        storage,
        ..Default::default()
    })
}

/// Start the actor thread with explicit options. Probes the audio output device
/// before returning so an unavailable device fails cleanly at startup.
pub fn spawn_player_with_options(
    opts: PlayerOptions,
) -> Result<(AudioPlayer, mpsc::UnboundedReceiver<PlayerEvent>), PlayerError> {
    let (audio_ev_tx, audio_ev_rx) = mpsc::unbounded_channel::<AudioEvent>();
    let engine = AudioEngine::new(audio_ev_tx)?;
    engine.set_volume(opts.volume);
    engine.set_normalize(opts.normalize);

    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel::<PlayerCommand>();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel::<PlayerEvent>();

    std::thread::Builder::new()
        .name("ytm-player".into())
        .spawn(move || run_actor_thread(engine, audio_ev_rx, cmd_rx, ev_tx, opts))
        .map_err(|e| PlayerError::AudioUnavailable(e.to_string()))?;

    Ok((AudioPlayer { tx: cmd_tx }, ev_rx))
}

/// Internal result sent back when an async resolve task finishes.
enum ResolveOutcome {
    Primary {
        gen_id: u64,
        video_id: VideoId,
        result: Result<ResolvedStream, String>,
    },
    Gapless {
        for_gen: u64,
        next_gen: u64,
        next_track: Track,
        result: Result<ResolvedStream, String>,
    },
    GaplessLocal {
        for_gen: u64,
        next_gen: u64,
        next_track: Track,
        path: PathBuf,
        loudness_db: Option<f32>,
    },
}

struct Actor {
    engine: AudioEngine,
    rt_handle: tokio::runtime::Handle,
    stream_client: reqwest::Client,
    resolver: Arc<StreamResolver>,
    storage: Option<AudioStorageManager>,
    prefetch_tx: Option<watch::Sender<Vec<VideoId>>>,
    normalize_flag: Arc<AtomicBool>,
    queue: Queue,
    retry: RetryState,
    state: PlaybackState,
    /// Preserves a Pause issued while the track is still `Loading`.
    want_paused: bool,
    volume: u8,
    muted_at: Option<u8>,
    gapless: bool,
    /// Monotonic load generation ID — every `play_track` bumps this so stale
    /// resolves or `AudioEvent`s from previous tracks are silently discarded.
    active_gen: u64,
    /// Local path loaded for `active_gen`, if any (so corrupt cache files can be
    /// evicted on retry instead of reloaded twice).
    active_local_path: Option<PathBuf>,
    /// In-flight primary resolve handle; aborted immediately on Skip/PlayNow/Stop.
    resolve_task: Option<JoinHandle<()>>,
    /// In-flight gapless preload resolve handle.
    gapless_task: Option<JoinHandle<()>>,
    /// The `(gen_id, track)` already preloaded into `AudioEngine` for gapless swap.
    preloaded_next: Option<(u64, Track)>,
    /// Guard so we only trigger gapless preload once per playing track.
    gapless_requested_for: Option<u64>,
    /// Guard so we only emit `QueueNearlyEnded` once per track generation.
    autoplay_requested_for: Option<u64>,
    /// Set when the queue finishes naturally so an arriving `AppendAutoplay`
    /// starts playing immediately.
    awaiting_autoplay: bool,
    /// Pending relative-seek target for coalescing rapid seek key repeats.
    pending_seek_ms: Option<(u64, Instant)>,
    /// Position (gen_id, ms) to restore after a mid-song retry reloads the track.
    retry_resume_ms: Option<(u64, u64)>,
    resolve_tx: mpsc::UnboundedSender<ResolveOutcome>,
    events: mpsc::UnboundedSender<PlayerEvent>,
}

impl Actor {
    fn emit(&self, e: PlayerEvent) {
        let _ = self.events.send(e);
    }

    fn set_state(&mut self, s: PlaybackState) {
        if self.state != s {
            self.state = s;
            self.emit(PlayerEvent::StateChanged(s));
        }
    }

    fn emit_queue(&self) {
        self.emit(PlayerEvent::QueueChanged {
            tracks: self.queue.tracks().to_vec(),
            current: self.queue.current_index(),
        });
    }

    fn next_gen(&mut self) -> u64 {
        self.active_gen = self.active_gen.wrapping_add(1);
        self.active_gen
    }

    fn current_gen(&self) -> u64 {
        self.active_gen
    }

    fn normalize_enabled(&self) -> bool {
        self.normalize_flag.load(Ordering::Relaxed)
    }

    fn save_loudness_bg(&self, video_id: VideoId, lufs: f32) {
        if let Some(storage) = self.storage.clone() {
            self.rt_handle.spawn_blocking(move || {
                storage.save_loudness(&video_id, lufs);
            });
        }
    }

    fn seed_resolver_loudness(&self, video_id: &VideoId) -> Option<f32> {
        let lufs = self
            .storage
            .as_ref()
            .and_then(|s| s.cached_loudness(video_id))
            .or_else(|| self.resolver.cached_loudness(video_id));
        if let Some(v) = lufs {
            self.resolver.cache_loudness(video_id.clone(), v);
        }
        lufs
    }

    fn cancel_in_flight(&mut self) {
        if let Some(h) = self.resolve_task.take() {
            h.abort();
        }
        if let Some(h) = self.gapless_task.take() {
            h.abort();
        }
        self.preloaded_next = None;
        self.gapless_requested_for = None;
        self.pending_seek_ms = None;
        self.retry_resume_ms = None;
        self.engine.clear_preload();
    }

    fn play_track(&mut self, track: &Track) {
        self.play_track_with_pref(track, None);
    }

    fn play_track_with_pref(&mut self, track: &Track, pref: Option<bool>) {
        self.cancel_in_flight();
        self.awaiting_autoplay = false;
        self.want_paused = false;
        self.active_local_path = None;
        self.autoplay_requested_for = None;

        let gen_id = self.next_gen();
        self.emit(PlayerEvent::TrackChanged(Some(track.clone())));
        self.set_state(PlaybackState::Loading);

        let normalize = self.normalize_enabled();
        let known_loudness = self.seed_resolver_loudness(&track.video_id);

        // Local download / vault cache hit plays instantly with zero yt-dlp call!
        if let Some(path) = self
            .storage
            .as_ref()
            .and_then(|s| s.find_local_audio(&track.video_id))
        {
            if normalize
                && known_loudness.is_none()
                && let Some(storage) = self.storage.clone()
            {
                // Populate loudness cache asynchronously for subsequent/offline plays
                // without delaying local playback startup.
                let resolver = Arc::clone(&self.resolver);
                let vid = track.video_id.clone();
                let rt = self.rt_handle.clone();
                self.rt_handle.spawn(async move {
                    if let Some(lufs) = resolver.fetch_loudness_lufs(&vid).await {
                        rt.spawn_blocking(move || storage.save_loudness(&vid, lufs));
                    }
                });
            }
            self.active_local_path = Some(path.clone());
            self.engine.set_pause(false);
            if let Err(e) =
                self.engine
                    .load(gen_id, AudioSourceSpec::LocalFile(path), known_loudness)
            {
                self.emit(PlayerEvent::Error(e.to_string()));
                self.set_state(PlaybackState::Stopped);
            }
        } else {
            // Spawn async cancellable resolution so Pause/Skip/Volume stay 100% responsive.
            let resolver = Arc::clone(&self.resolver);
            let video_id = track.video_id.clone();
            let tx = self.resolve_tx.clone();
            let handle = self.rt_handle.spawn(async move {
                let res = resolver
                    .resolve_stream_with_options(&video_id, pref, normalize)
                    .await
                    .map_err(|e| e.to_string());
                let _ = tx.send(ResolveOutcome::Primary {
                    gen_id,
                    video_id,
                    result: res,
                });
            });
            self.resolve_task = Some(handle);
        }

        self.trigger_lookahead_prefetch();
        self.maybe_request_autoplay(gen_id, track);
    }

    fn maybe_request_autoplay(&mut self, gen_id: u64, track: &Track) {
        if self.queue.is_on_last_track() && self.autoplay_requested_for != Some(gen_id) {
            self.autoplay_requested_for = Some(gen_id);
            self.emit(PlayerEvent::QueueNearlyEnded(track.video_id.clone()));
        }
    }

    fn trigger_lookahead_prefetch(&self) {
        let Some(storage) = self.storage.as_ref() else {
            return;
        };
        let Some(tx) = self.prefetch_tx.as_ref() else {
            return;
        };
        let count = storage.prefetch_count();
        if count == 0 {
            return;
        }
        let upcoming = self.queue.upcoming_ids(count);
        tx.send_if_modified(|cur| {
            if *cur == upcoming {
                false
            } else {
                *cur = upcoming;
                true
            }
        });
    }

    fn maybe_preload_gapless(&mut self) {
        if !self.gapless || self.state != PlaybackState::Playing {
            return;
        }
        let cur_gen = self.current_gen();
        if self.gapless_requested_for == Some(cur_gen) {
            return;
        }
        let Some(next_track) = self.queue.peek_next().cloned() else {
            return;
        };

        let pos = self.engine.position().unwrap_or(0);
        let dur = self
            .engine
            .duration()
            .or_else(|| self.queue.current().map(|t| t.duration.as_secs()))
            .unwrap_or(0);
        if dur == 0 || pos + GAPLESS_LEAD_SECS < dur {
            return;
        }

        self.gapless_requested_for = Some(cur_gen);
        let next_gen = cur_gen.wrapping_add(1_000_000);
        let normalize = self.normalize_enabled();
        let cached_lufs = self.seed_resolver_loudness(&next_track.video_id);

        if let Some(path) = self
            .storage
            .as_ref()
            .and_then(|s| s.find_local_audio(&next_track.video_id))
        {
            if cached_lufs.is_some() || !normalize {
                if self
                    .engine
                    .preload_next(next_gen, AudioSourceSpec::LocalFile(path), cached_lufs)
                    .is_ok()
                {
                    self.preloaded_next = Some((next_gen, next_track));
                }
            } else {
                // We have ~15s before EOF: fetch track loudness asynchronously before preloading.
                let resolver = Arc::clone(&self.resolver);
                let tx = self.resolve_tx.clone();
                let vid = next_track.video_id.clone();
                let handle = self.rt_handle.spawn(async move {
                    let loudness_db = resolver.fetch_loudness_lufs(&vid).await;
                    let _ = tx.send(ResolveOutcome::GaplessLocal {
                        for_gen: cur_gen,
                        next_gen,
                        next_track,
                        path,
                        loudness_db,
                    });
                });
                self.gapless_task = Some(handle);
            }
            return;
        }

        let resolver = Arc::clone(&self.resolver);
        let tx = self.resolve_tx.clone();
        let vid = next_track.video_id.clone();
        let handle = self.rt_handle.spawn(async move {
            let res = resolver
                .resolve_stream_with_options(&vid, None, normalize)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(ResolveOutcome::Gapless {
                for_gen: cur_gen,
                next_gen,
                next_track,
                result: res,
            });
        });
        self.gapless_task = Some(handle);
    }

    fn handle_resolve_outcome(&mut self, outcome: ResolveOutcome) {
        match outcome {
            ResolveOutcome::Primary {
                gen_id,
                video_id,
                result,
            } => {
                if gen_id != self.current_gen() {
                    return; // Stale resolve from a skipped track!
                }
                self.resolve_task = None;
                match result {
                    Ok(stream) => {
                        if let Some(lufs) = stream.loudness_db {
                            self.save_loudness_bg(video_id.clone(), lufs);
                        }
                        let loudness_db = stream.loudness_db.or_else(|| {
                            self.storage
                                .as_ref()
                                .and_then(|s| s.cached_loudness(&video_id))
                        });
                        let vault = self.storage.as_ref().map(|s| VaultTarget {
                            video_id,
                            storage: s.clone(),
                        });
                        self.engine.set_pause(self.want_paused);
                        let spec = AudioSourceSpec::RemoteUrl {
                            url: stream.url,
                            client: self.stream_client.clone(),
                            vault,
                            rt: self.rt_handle.clone(),
                        };
                        if let Err(e) = self.engine.load(gen_id, spec, loudness_db) {
                            self.emit(PlayerEvent::Error(e.to_string()));
                            self.set_state(PlaybackState::Stopped);
                        }
                    }
                    Err(msg) => {
                        self.emit(PlayerEvent::Error(msg));
                        self.set_state(PlaybackState::Stopped);
                    }
                }
            }
            ResolveOutcome::Gapless {
                for_gen,
                next_gen,
                next_track,
                result,
            } => {
                self.gapless_task = None;
                if for_gen != self.current_gen() {
                    return;
                }
                if let Ok(stream) = result {
                    if let Some(lufs) = stream.loudness_db {
                        self.save_loudness_bg(next_track.video_id.clone(), lufs);
                    }
                    let loudness_db = stream.loudness_db.or_else(|| {
                        self.storage
                            .as_ref()
                            .and_then(|s| s.cached_loudness(&next_track.video_id))
                    });
                    let vault = self.storage.as_ref().map(|s| VaultTarget {
                        video_id: next_track.video_id.clone(),
                        storage: s.clone(),
                    });
                    let spec = AudioSourceSpec::RemoteUrl {
                        url: stream.url,
                        client: self.stream_client.clone(),
                        vault,
                        rt: self.rt_handle.clone(),
                    };
                    if self
                        .engine
                        .preload_next(next_gen, spec, loudness_db)
                        .is_ok()
                    {
                        self.preloaded_next = Some((next_gen, next_track));
                    }
                }
            }
            ResolveOutcome::GaplessLocal {
                for_gen,
                next_gen,
                next_track,
                path,
                loudness_db,
            } => {
                self.gapless_task = None;
                if for_gen != self.current_gen() {
                    return;
                }
                if let Some(lufs) = loudness_db {
                    self.save_loudness_bg(next_track.video_id.clone(), lufs);
                }
                if self
                    .engine
                    .preload_next(next_gen, AudioSourceSpec::LocalFile(path), loudness_db)
                    .is_ok()
                {
                    self.preloaded_next = Some((next_gen, next_track));
                }
            }
        }
    }

    fn handle_audio_event(&mut self, ev: AudioEvent) {
        match ev {
            AudioEvent::Loaded {
                gen_id,
                duration_secs,
                extracted_loudness_db,
            } => {
                if gen_id != self.current_gen() {
                    return;
                }
                if let Some(lufs) = extracted_loudness_db
                    && let Some(id) = self.queue.current().map(|t| t.video_id.clone())
                {
                    self.resolver.cache_loudness(id.clone(), lufs);
                    self.save_loudness_bg(id, lufs);
                }
                self.engine.set_pause(self.want_paused);
                self.set_state(if self.want_paused {
                    PlaybackState::Paused
                } else {
                    PlaybackState::Playing
                });
                let dur = duration_secs
                    .or_else(|| self.queue.current().map(|t| t.duration.as_secs()))
                    .unwrap_or(0);

                // If this load was a mid-song retry recovery, resume where playback failed.
                let mut start_ms = 0u64;
                if let Some((retry_gen, resume_ms)) = self.retry_resume_ms.take()
                    && retry_gen == gen_id
                {
                    let clamped = if dur > 0 {
                        resume_ms.min(dur.saturating_mul(1000).saturating_sub(500))
                    } else {
                        resume_ms
                    };
                    if clamped > 0 && self.engine.seek_absolute_ms(gen_id, clamped).is_ok() {
                        start_ms = clamped;
                    }
                }
                self.emit(PlayerEvent::Progress {
                    position: TrackDuration::from_secs(start_ms / 1000),
                    position_ms: start_ms,
                    duration: TrackDuration::from_secs(dur),
                });
            }
            AudioEvent::GaplessTransition {
                from_gen,
                to_gen,
                duration_secs,
                extracted_loudness_db,
            } => {
                if from_gen != self.current_gen() {
                    return;
                }
                let finished = self.queue.current().map(|t| t.video_id.clone());
                if let Some(id) = finished {
                    self.emit(PlayerEvent::TrackEnded(id));
                }
                // Sync active_gen to the preloaded track's generation ID.
                self.active_gen = to_gen;
                self.preloaded_next = None;
                self.gapless_requested_for = None;
                self.active_local_path = None;
                self.pending_seek_ms = None;
                self.retry_resume_ms = None;
                self.retry.reset();

                if let Some(next_t) = self.queue.advance().cloned() {
                    if let Some(lufs) = extracted_loudness_db {
                        self.resolver.cache_loudness(next_t.video_id.clone(), lufs);
                        self.save_loudness_bg(next_t.video_id.clone(), lufs);
                    }
                    self.emit_queue();
                    self.emit(PlayerEvent::TrackChanged(Some(next_t.clone())));
                    let dur = duration_secs.unwrap_or(next_t.duration.as_secs());
                    self.emit(PlayerEvent::Progress {
                        position: TrackDuration::from_secs(0),
                        position_ms: 0,
                        duration: TrackDuration::from_secs(dur),
                    });
                    self.trigger_lookahead_prefetch();
                    self.maybe_request_autoplay(to_gen, &next_t);
                }
            }
            AudioEvent::PreloadMiss { gen_id } => {
                if gen_id != self.current_gen() {
                    return;
                }
                if let Some(track) = self.queue.current().cloned() {
                    self.play_track(&track);
                }
            }
            AudioEvent::Ended { gen_id, reason } => {
                if gen_id != self.current_gen() {
                    return; // Stale end event from an earlier track!
                }
                let finished = self.queue.current().map(|t| t.video_id.clone());
                match reason {
                    EndReason::Eof => {
                        if let Some(id) = finished {
                            self.emit(PlayerEvent::TrackEnded(id));
                        }
                        self.advance_and_play_natural();
                    }
                    EndReason::Expired | EndReason::Error(_) => self.retry_current(reason),
                    EndReason::Stop => {}
                }
            }
        }
    }

    fn retry_current(&mut self, reason: EndReason) {
        let Some(track) = self.queue.current().cloned() else {
            return;
        };
        if self.retry.should_retry() {
            let resume_ms = self.engine.position_ms().unwrap_or(0);
            // If we failed playing a corrupt local cache file (never touch permanent
            // downloads!), remove the broken cache entry so retry streams fresh.
            if let Some(local) = self.active_local_path.take()
                && self.storage.as_ref().is_some_and(|s| s.is_in_cache(&local))
            {
                let _ = std::fs::remove_file(&local);
            }
            let was_with_cookies = self.resolver.invalidate(&track.video_id);
            let alt_pref = was_with_cookies.map(|c| !c);
            self.play_track_with_pref(&track, alt_pref);
            if resume_ms >= 3_000 {
                self.retry_resume_ms = Some((self.active_gen, resume_ms));
            }
        } else {
            let msg = match reason {
                EndReason::Expired => {
                    "this track's stream expired and could not be renewed".to_owned()
                }
                EndReason::Error(e) => format!("playback failed: {e}"),
                _ => "this track could not be played".to_owned(),
            };
            self.emit(PlayerEvent::Error(msg));
            self.set_state(PlaybackState::Stopped);
        }
    }

    fn advance_and_play_natural(&mut self) {
        self.retry.reset();
        match self.queue.advance().cloned() {
            Some(t) => {
                self.emit_queue();
                self.play_track(&t);
            }
            None => {
                self.awaiting_autoplay = true;
                self.set_state(PlaybackState::Stopped);
                self.emit(PlayerEvent::TrackChanged(None));
            }
        }
    }

    fn advance_and_play_manual(&mut self) {
        self.retry.reset();
        match self.queue.advance_manual().cloned() {
            Some(t) => {
                self.emit_queue();
                if let Some((pre_gen, _)) = self
                    .preloaded_next
                    .take_if(|(_, pre)| pre.video_id == t.video_id)
                {
                    if let Some(h) = self.resolve_task.take() {
                        h.abort();
                    }
                    if let Some(h) = self.gapless_task.take() {
                        h.abort();
                    }
                    self.active_gen = pre_gen;
                    self.gapless_requested_for = None;
                    self.autoplay_requested_for = None;
                    self.awaiting_autoplay = false;
                    self.want_paused = false;
                    self.active_local_path = None;
                    self.pending_seek_ms = None;
                    self.retry_resume_ms = None;
                    self.emit(PlayerEvent::TrackChanged(Some(t.clone())));
                    self.set_state(PlaybackState::Loading);
                    self.engine.set_pause(false);
                    if let Err(e) = self.engine.swap_to_preloaded(pre_gen) {
                        self.emit(PlayerEvent::Error(e.to_string()));
                        self.set_state(PlaybackState::Stopped);
                    } else {
                        self.trigger_lookahead_prefetch();
                        self.maybe_request_autoplay(pre_gen, &t);
                    }
                } else {
                    self.play_track(&t);
                }
            }
            None => {
                let _ = self.engine.stop();
                self.cancel_in_flight();
                self.set_state(PlaybackState::Stopped);
                self.emit(PlayerEvent::TrackChanged(None));
            }
        }
    }

    fn play_previous(&mut self) {
        self.retry.reset();
        if let Some(t) = self.queue.previous().cloned() {
            self.emit_queue();
            self.play_track(&t);
        }
    }

    fn set_volume(&mut self, v: u8) {
        let v = clamp_volume(i64::from(v));
        self.engine.set_volume(v);
        self.volume = v;
        self.muted_at = None;
        self.emit(PlayerEvent::VolumeChanged(v));
    }

    fn toggle_mute(&mut self) {
        match self.muted_at.take() {
            Some(prev) => {
                self.engine.set_volume(prev);
                self.volume = prev;
                self.emit(PlayerEvent::VolumeChanged(prev));
            }
            None => {
                let prev = self.volume;
                self.engine.set_volume(0);
                self.muted_at = Some(prev);
                self.volume = 0;
                self.emit(PlayerEvent::VolumeChanged(0));
            }
        }
    }

    fn current_duration_secs(&self) -> u64 {
        self.engine
            .duration()
            .or_else(|| self.queue.current().map(|t| t.duration.as_secs()))
            .unwrap_or(0)
    }

    fn seek_relative(&mut self, delta: i64) {
        if matches!(self.state, PlaybackState::Stopped | PlaybackState::Loading) {
            return;
        }
        let now = Instant::now();
        let base_ms = self
            .pending_seek_ms
            .filter(|(_, at)| now.duration_since(*at) < Duration::from_millis(500))
            .map(|(ms, _)| ms)
            .unwrap_or_else(|| self.engine.position_ms().unwrap_or(0));
        let dur_secs = self.current_duration_secs();
        let dur_ms = dur_secs.saturating_mul(1000) as i64;
        let delta_ms = delta.saturating_mul(1000);
        let target_ms = if dur_ms > 0 {
            apply_seek(base_ms as i64, delta_ms, dur_ms) as u64
        } else {
            (base_ms as i64 + delta_ms).max(0) as u64
        };
        self.pending_seek_ms = Some((target_ms, now));
        self.dispatch_seek_ms(target_ms, dur_secs);
    }

    fn seek_absolute_ms(&mut self, ms: u64) {
        if matches!(self.state, PlaybackState::Stopped | PlaybackState::Loading) {
            return;
        }
        let dur_secs = self.current_duration_secs();
        let target_ms = if dur_secs > 0 {
            ms.min(dur_secs.saturating_mul(1000))
        } else {
            ms
        };
        self.pending_seek_ms = Some((target_ms, Instant::now()));
        self.dispatch_seek_ms(target_ms, dur_secs);
    }

    fn dispatch_seek_ms(&mut self, target_ms: u64, dur_secs: u64) {
        let gen_id = self.current_gen();
        if let Err(e) = self.engine.seek_absolute_ms(gen_id, target_ms) {
            self.emit(PlayerEvent::Error(e.to_string()));
        } else {
            self.emit(PlayerEvent::Progress {
                position: TrackDuration::from_secs(target_ms / 1000),
                position_ms: target_ms,
                duration: TrackDuration::from_secs(dur_secs),
            });
        }
    }

    fn invalidate_preload_on_queue_change(&mut self) {
        let next_id = self.queue.peek_next().map(|t| &t.video_id);
        let preloaded_matches = self
            .preloaded_next
            .as_ref()
            .is_some_and(|(_, pre)| Some(&pre.video_id) == next_id);
        if !preloaded_matches {
            if let Some(h) = self.gapless_task.take() {
                h.abort();
            }
            self.preloaded_next = None;
            self.gapless_requested_for = None;
            self.engine.clear_preload();
        }
        self.trigger_lookahead_prefetch();
    }

    fn handle_current_removed(&mut self) {
        self.retry.reset();
        match self.queue.current().cloned() {
            Some(t) => self.play_track(&t),
            None => {
                self.cancel_in_flight();
                self.next_gen();
                let _ = self.engine.stop();
                self.set_state(PlaybackState::Stopped);
                self.emit(PlayerEvent::TrackChanged(None));
            }
        }
    }

    fn handle(&mut self, cmd: PlayerCommand) {
        match cmd {
            PlayerCommand::Shutdown => {}

            PlayerCommand::PlayNow(t) => {
                self.retry.reset();
                let track = self.queue.push_next_and_select(t).clone();
                self.emit_queue();
                self.play_track(&track);
            }

            PlayerCommand::JumpTo(idx) => {
                self.retry.reset();
                if let Some(t) = self.queue.jump_to(idx) {
                    self.emit_queue();
                    self.play_track(&t);
                }
            }

            PlayerCommand::Pause => {
                if matches!(self.state, PlaybackState::Stopped) {
                    return;
                }
                self.want_paused = true;
                self.engine.set_pause(true);
                if self.state == PlaybackState::Playing {
                    self.set_state(PlaybackState::Paused);
                }
            }
            PlayerCommand::Resume => {
                if matches!(self.state, PlaybackState::Stopped) {
                    return;
                }
                self.want_paused = false;
                self.engine.set_pause(false);
                if self.state == PlaybackState::Paused {
                    self.set_state(PlaybackState::Playing);
                }
            }
            PlayerCommand::TogglePause => match self.state {
                PlaybackState::Stopped => {}
                PlaybackState::Loading => {
                    self.want_paused = !self.want_paused;
                    self.engine.set_pause(self.want_paused);
                }
                PlaybackState::Playing => {
                    self.want_paused = true;
                    self.engine.set_pause(true);
                    self.set_state(PlaybackState::Paused);
                }
                PlaybackState::Paused => {
                    self.want_paused = false;
                    self.engine.set_pause(false);
                    self.set_state(PlaybackState::Playing);
                }
            },
            PlayerCommand::Stop => {
                self.cancel_in_flight();
                self.awaiting_autoplay = false;
                self.next_gen();
                let _ = self.engine.stop();
                self.set_state(PlaybackState::Stopped);
            }

            PlayerCommand::Next => self.advance_and_play_manual(),
            PlayerCommand::Previous => self.play_previous(),

            PlayerCommand::SeekRelative(d) => self.seek_relative(d),
            PlayerCommand::SeekAbsolute(s) => self.seek_absolute_ms(s.saturating_mul(1000)),
            PlayerCommand::SeekAbsoluteMs(ms) => self.seek_absolute_ms(ms),

            PlayerCommand::SetVolume(v) => self.set_volume(v),
            PlayerCommand::ToggleMute => self.toggle_mute(),

            PlayerCommand::SetShuffle(on) => {
                if self.queue.is_shuffled() == on {
                    return;
                }
                self.queue.set_shuffle(on);
                self.emit(PlayerEvent::ShuffleChanged(on));
                self.emit_queue();
                self.invalidate_preload_on_queue_change();
            }
            PlayerCommand::SetRepeat(m) => {
                if self.queue.repeat() == m {
                    return;
                }
                self.queue.set_repeat(m);
                self.emit(PlayerEvent::RepeatChanged(m));
                self.invalidate_preload_on_queue_change();
            }
            PlayerCommand::SetNormalize(on) => {
                self.normalize_flag.store(on, Ordering::Relaxed);
                self.engine.set_normalize(on);
            }
            PlayerCommand::SetGapless(on) => {
                self.gapless = on;
                if !on {
                    if let Some(h) = self.gapless_task.take() {
                        h.abort();
                    }
                    self.preloaded_next = None;
                    self.gapless_requested_for = None;
                    self.engine.clear_preload();
                }
            }

            PlayerCommand::EnqueueBack(ts) => {
                let was_empty = self.queue.is_empty();
                self.queue.push_back(ts);
                self.emit_queue();
                if let Some(t) = self.queue.current().cloned().filter(|_| was_empty) {
                    self.retry.reset();
                    self.play_track(&t);
                } else {
                    self.invalidate_preload_on_queue_change();
                }
            }
            PlayerCommand::EnqueueNext(ts) => {
                let was_empty = self.queue.is_empty();
                self.queue.push_next(ts);
                self.emit_queue();
                if let Some(t) = self.queue.current().cloned().filter(|_| was_empty) {
                    self.retry.reset();
                    self.play_track(&t);
                } else {
                    self.invalidate_preload_on_queue_change();
                }
            }
            PlayerCommand::AppendAutoplay(ts) => {
                if ts.is_empty() {
                    return;
                }
                let prev_len = self.queue.len();
                self.queue.push_back(ts);
                if self.awaiting_autoplay && self.state == PlaybackState::Stopped {
                    self.awaiting_autoplay = false;
                    if let Some(t) = self.queue.jump_to(prev_len) {
                        self.retry.reset();
                        self.emit_queue();
                        self.play_track(&t);
                        return;
                    }
                }
                self.emit_queue();
                self.invalidate_preload_on_queue_change();
            }
            PlayerCommand::RemoveFromQueue(i) => {
                let was_current = self.queue.current_index() == Some(i);
                self.queue.remove(i);
                self.emit_queue();
                if was_current {
                    self.handle_current_removed();
                } else {
                    self.invalidate_preload_on_queue_change();
                }
            }
            PlayerCommand::RemoveManyFromQueue(indices) => {
                let was_current = self.queue.remove_many(&indices);
                self.emit_queue();
                if was_current {
                    self.handle_current_removed();
                } else {
                    self.invalidate_preload_on_queue_change();
                }
            }
            PlayerCommand::MoveInQueue { from, to } => {
                self.queue.move_item(from, to);
                self.emit_queue();
                self.invalidate_preload_on_queue_change();
            }
            PlayerCommand::ClearQueue => {
                self.cancel_in_flight();
                self.awaiting_autoplay = false;
                self.next_gen();
                self.queue.clear();
                let _ = self.engine.stop();
                self.set_state(PlaybackState::Stopped);
                self.emit(PlayerEvent::TrackChanged(None));
                self.emit_queue();
            }
        }
    }
}

/// Download a single resolved stream URL into `cache_dir` with immediate
/// cancellation whenever `rx` changes, populating both `StreamResolver` and
/// the local disk cache without spawning a separate blocking `yt-dlp` download.
async fn prefetch_one_track(
    id: &VideoId,
    storage: &AudioStorageManager,
    resolver: &Arc<StreamResolver>,
    client: &reqwest::Client,
    normalize: bool,
    rx: &mut watch::Receiver<Vec<VideoId>>,
) {
    let Some(stem) = safe_file_stem(id) else {
        return;
    };
    if let Some(lufs) = storage.cached_loudness(id) {
        resolver.cache_loudness(id.clone(), lufs);
    }

    let resolved = tokio::select! {
        biased;
        _ = rx.changed() => return,
        res = resolver.resolve_stream_with_options(id, None, normalize) => match res {
            Ok(s) => s,
            Err(_) => return,
        },
    };

    if let Some(lufs) = resolved.loudness_db {
        let st = storage.clone();
        let vid = id.clone();
        tokio::task::spawn_blocking(move || st.save_loudness(&vid, lufs));
    }

    // Re-check in case another path cached the track while resolving.
    if storage.find_local_audio(id).is_some() {
        return;
    }

    let response = tokio::select! {
        biased;
        _ = rx.changed() => return,
        res = tokio::time::timeout(
            Duration::from_secs(15),
            client
                .get(&resolved.url)
                .header(USER_AGENT, BROWSER_USER_AGENT)
                .send(),
        ) => match res {
            Ok(Ok(resp)) if resp.status().is_success() => resp,
            _ => return,
        },
    };

    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let expected_len = response.content_length();

    let cache_dir = storage.cache_dir().to_path_buf();
    let _ = std::fs::create_dir_all(&cache_dir);
    let seq = PREFETCH_PART_SEQ.fetch_add(1, Ordering::Relaxed);
    let part_path = cache_dir.join(format!("{stem}.{}.pf{seq}.part", std::process::id()));
    let Ok(file) = std::fs::File::create(&part_path) else {
        return;
    };
    let mut writer = BufWriter::with_capacity(64 * 1024, file);
    let mut header = Vec::with_capacity(64);
    let mut written: u64 = 0;
    let mut resp = response;

    loop {
        let chunk_res = tokio::select! {
            biased;
            _ = rx.changed() => {
                drop(writer);
                let _ = std::fs::remove_file(&part_path);
                return;
            }
            res = tokio::time::timeout(Duration::from_secs(15), resp.chunk()) => res,
        };
        match chunk_res {
            Ok(Ok(Some(chunk))) => {
                if header.len() < 64 {
                    let take = (64 - header.len()).min(chunk.len());
                    header.extend_from_slice(&chunk[..take]);
                }
                if writer.write_all(&chunk).is_err() {
                    drop(writer);
                    let _ = std::fs::remove_file(&part_path);
                    return;
                }
                written += chunk.len() as u64;
            }
            Ok(Ok(None)) => break,
            _ => {
                drop(writer);
                let _ = std::fs::remove_file(&part_path);
                return;
            }
        }
    }

    if writer.flush().is_err() || written == 0 || expected_len.is_some_and(|exp| written < exp) {
        drop(writer);
        let _ = std::fs::remove_file(&part_path);
        return;
    }
    drop(writer);

    let ext = detect_audio_ext(&header, content_type.as_deref());
    let final_path = cache_dir.join(format!("{stem}.{ext}"));
    if !final_path.exists() {
        if std::fs::rename(&part_path, &final_path).is_ok() {
            let st = storage.clone();
            let vid = id.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let _ = st.prune_cache_except(Some(&vid));
            })
            .await;
        } else {
            let _ = std::fs::remove_file(&part_path);
        }
    } else {
        let _ = std::fs::remove_file(&part_path);
    }
}

/// Bounded single-worker lookahead prefetch loop. Never spawns unbounded OS
/// threads, skips already-cached tracks, cancels immediately on queue changes,
/// and exits cleanly when `watch` closes.
fn spawn_prefetch_worker(
    storage: AudioStorageManager,
    resolver: Arc<StreamResolver>,
    client: reqwest::Client,
    normalize_flag: Arc<AtomicBool>,
    mut rx: watch::Receiver<Vec<VideoId>>,
    rt: &tokio::runtime::Handle,
) {
    rt.spawn(async move {
        loop {
            if rx.changed().await.is_err() {
                break;
            }
            let targets = rx.borrow_and_update().clone();
            for id in targets {
                if rx.has_changed().unwrap_or(true) {
                    break;
                }
                let normalize = normalize_flag.load(Ordering::Relaxed);
                if storage.find_local_audio(&id).is_some() {
                    if normalize
                        && storage.cached_loudness(&id).is_none()
                        && let Some(lufs) = resolver.fetch_loudness_lufs(&id).await
                    {
                        let st = storage.clone();
                        let vid = id.clone();
                        tokio::task::spawn_blocking(move || st.save_loudness(&vid, lufs));
                    }
                    continue;
                }
                prefetch_one_track(&id, &storage, &resolver, &client, normalize, &mut rx).await;
            }
        }
    });
}

fn run_actor_thread(
    engine: AudioEngine,
    mut audio_events: mpsc::UnboundedReceiver<AudioEvent>,
    mut cmds: mpsc::UnboundedReceiver<PlayerCommand>,
    events: mpsc::UnboundedSender<PlayerEvent>,
    opts: PlayerOptions,
) {
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = events.send(PlayerEvent::Error(format!("player failed to start: {e}")));
            return;
        }
    };

    rt.block_on(async move {
        let stream_client = opts.http_client.unwrap_or_else(build_stream_client);
        let normalize_flag = Arc::new(AtomicBool::new(opts.normalize));

        let resolver = Arc::new({
            let r = StreamResolver::with_client(stream_client.clone());
            if let Some(path) = opts.cookie_header_file.as_deref() {
                r.use_cookie_header_file(path);
            }
            r
        });

        // Clean up any orphaned `.part` / `.tmp` files left by crashed sessions.
        if let Some(st) = opts.storage.clone() {
            tokio::task::spawn_blocking(move || {
                let _ = st.sweep_stale_temp_files();
            });
        }

        let prefetch_tx = opts.storage.as_ref().map(|st| {
            let (tx, rx) = watch::channel(Vec::new());
            spawn_prefetch_worker(
                st.clone(),
                Arc::clone(&resolver),
                stream_client.clone(),
                Arc::clone(&normalize_flag),
                rx,
                &tokio::runtime::Handle::current(),
            );
            tx
        });

        let (resolve_tx, mut resolve_rx) = mpsc::unbounded_channel::<ResolveOutcome>();
        let mut actor = Actor {
            engine,
            rt_handle: tokio::runtime::Handle::current(),
            stream_client,
            resolver,
            storage: opts.storage,
            prefetch_tx,
            normalize_flag,
            queue: Queue::default(),
            retry: RetryState::default(),
            state: PlaybackState::Stopped,
            want_paused: false,
            volume: opts.volume,
            muted_at: None,
            gapless: opts.gapless,
            active_gen: 0,
            active_local_path: None,
            resolve_task: None,
            gapless_task: None,
            preloaded_next: None,
            gapless_requested_for: None,
            autoplay_requested_for: None,
            awaiting_autoplay: false,
            pending_seek_ms: None,
            retry_resume_ms: None,
            resolve_tx,
            events,
        };

        let mut progress_tick = tokio::time::interval(Duration::from_millis(80));
        progress_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            let was_active = actor.state.is_active();
            tokio::select! {
                biased;

                cmd = cmds.recv() => {
                    match cmd {
                        Some(PlayerCommand::Shutdown) | None => {
                            actor.cancel_in_flight();
                            actor.engine.shutdown();
                            return;
                        }
                        Some(c) => {
                            actor.handle(c);
                            // Coalesce burst commands (e.g. rapid skips) before next progress tick.
                            while let Ok(next_c) = cmds.try_recv() {
                                if matches!(next_c, PlayerCommand::Shutdown) {
                                    actor.cancel_in_flight();
                                    actor.engine.shutdown();
                                    return;
                                }
                                actor.handle(next_c);
                            }
                        }
                    }
                }

                Some(ev) = audio_events.recv() => {
                    actor.handle_audio_event(ev);
                }

                Some(outcome) = resolve_rx.recv() => {
                    actor.handle_resolve_outcome(outcome);
                }

                // Disabled when stopped/paused/loading so idle player uses 0 Hz wakeups.
                _ = progress_tick.tick(), if actor.state.is_active() => {
                    let pos_ms = actor.engine.position_ms().unwrap_or(0);
                    let dur = actor.current_duration_secs();
                    actor.emit(PlayerEvent::Progress {
                        position: TrackDuration::from_secs(pos_ms / 1000),
                        position_ms: pos_ms,
                        duration: TrackDuration::from_secs(dur),
                    });
                    actor.maybe_preload_gapless();
                }
            }
            if !was_active && actor.state.is_active() {
                progress_tick.reset();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_send<T: Send>() {}

    #[test]
    fn audio_player_is_send() {
        assert_send::<AudioPlayer>();
    }

    #[test]
    fn a_403_is_retried_exactly_once() {
        let mut r = RetryState::default();
        assert!(r.should_retry(), "first failure retries");
        assert!(!r.should_retry(), "second failure gives up");
    }

    #[test]
    fn retry_state_resets_on_a_new_track() {
        let mut r = RetryState::default();
        r.should_retry();
        r.reset();
        assert!(r.should_retry(), "each track gets its own retry budget");
    }

    #[test]
    fn play_now_advances_under_repeat_one() {
        let mut q = Queue::default();
        q.push_back(vec![Track::stub("v1", "One"), Track::stub("v2", "Two")]);
        q.set_repeat(RepeatMode::One);
        let picked = q.push_next_and_select(Track::stub("v3", "Three")).clone();
        assert_eq!(picked.video_id.as_str(), "v3");
        assert_eq!(q.current().unwrap().video_id.as_str(), "v3");
    }

    #[test]
    fn manual_next_skips_past_repeat_one() {
        let mut q = Queue::default();
        q.push_back(vec![Track::stub("v1", "One"), Track::stub("v2", "Two")]);
        q.set_repeat(RepeatMode::One);
        assert_eq!(q.advance().unwrap().video_id.as_str(), "v1");
        assert_eq!(q.advance_manual().unwrap().video_id.as_str(), "v2");
    }

    #[test]
    fn push_back_shuffles_when_shuffle_was_enabled_on_empty_queue() {
        let mut q = Queue::default();
        q.set_shuffle(true);
        let input: Vec<Track> = (0..30)
            .map(|i| Track::stub(&format!("v{i}"), &format!("Track {i}")))
            .collect();
        q.push_back(input.clone());
        assert_eq!(q.len(), 30);
        // Disable shuffle restores the exact original insertion order.
        q.set_shuffle(false);
        let ids: Vec<&str> = q.tracks().iter().map(|t| t.video_id.as_str()).collect();
        let expected: Vec<String> = (0..30).map(|i| format!("v{i}")).collect();
        let exp_refs: Vec<&str> = expected.iter().map(String::as_str).collect();
        assert_eq!(ids, exp_refs);
    }

    #[test]
    fn clear_preserves_shuffle_mode_for_future_enqueues() {
        let mut q = Queue::default();
        q.set_shuffle(true);
        q.push_back(vec![Track::stub("v1", "One")]);
        q.clear();
        q.push_back(vec![Track::stub("a", "A"), Track::stub("b", "B")]);
        q.set_shuffle(false);
        let ids: Vec<&str> = q.tracks().iter().map(|t| t.video_id.as_str()).collect();
        assert_eq!(ids, vec!["a", "b"]);
    }

    #[test]
    fn remove_many_drops_all_requested_indices_in_one_batch() {
        let mut q = Queue::default();
        q.push_back(vec![
            Track::stub("v0", "0"),
            Track::stub("v1", "1"),
            Track::stub("v2", "2"),
            Track::stub("v3", "3"),
        ]);
        let hit_current = q.remove_many(&[1, 3]);
        assert!(!hit_current);
        let ids: Vec<&str> = q.tracks().iter().map(|t| t.video_id.as_str()).collect();
        assert_eq!(ids, vec!["v0", "v2"]);
    }

    #[test]
    fn upcoming_ids_wraps_under_repeat_all() {
        let mut q = Queue::default();
        q.push_back(vec![
            Track::stub("v0", "0"),
            Track::stub("v1", "1"),
            Track::stub("v2", "2"),
        ]);
        q.set_repeat(RepeatMode::All);
        q.jump_to(2);
        let owned = q.upcoming_ids(2);
        assert_eq!(owned, vec![VideoId::from("v0"), VideoId::from("v1")]);
    }
}
