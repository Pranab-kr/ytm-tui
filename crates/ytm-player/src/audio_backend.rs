//! Pure-Rust audio playback engine using `symphonia` 0.6 + `symphonia-opus` + `cpal` + `rtrb`.
//!
//! Zero C dependencies, zero `libmpv` DLLs — runs natively on Linux, Windows (WASAPI
//! realtime), and macOS (CoreAudio).
//!
//! Architecture:
//! - A dedicated audio-host OS thread owns the `cpal::Stream` (keeping `AudioEngine: Send + Sync`
//!   across platforms where `cpal::Stream` is `!Send`) and runs the Symphonia demux/decode loop.
//! - A lock-free SPSC ring buffer (`rtrb`) carries stereo `f32` PCM from the decoder thread to the
//!   real-time `cpal` audio callback, which performs zero allocations and zero locks.
//! - Supports instant atomic pause/volume/normalize toggles, seeking with ring-buffer flush,
//!   `-14 LUFS` loudness normalization with soft-knee limiting, and true 0-sample gapless
//!   transitions via `preload_next`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, mpsc as std_mpsc};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, StreamConfig};
use rtrb::{Consumer, Producer, RingBuffer};
use symphonia_core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia_core::codecs::registry::CodecRegistry;
use symphonia_core::common::Tier;
use symphonia_core::errors::Error as SymphoniaError;
use symphonia_core::formats::probe::Hint;
use symphonia_core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia_core::io::MediaSourceStream;
use symphonia_core::meta::{MetadataOptions, StandardTag, Tag};
use symphonia_core::units::{Time, TimeBase};
use symphonia_opus::OpusDecoder;

use crate::player::PlayerError;
use crate::stream_spool::{SpoolSource, StreamOpenError, VaultTarget};

/// Delay before calling `cpal::Stream::pause()` after user pause so the audio
/// callback completes its ~5 ms smooth fade-out ramp without clicking.
const PAUSE_FADE_GRACE: Duration = Duration::from_millis(30);

/// Build the shared codec registry once: all enabled Symphonia codecs plus pure-Rust Opus.
pub fn codec_registry() -> &'static CodecRegistry {
    static REGISTRY: OnceLock<CodecRegistry> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        let mut codecs = CodecRegistry::new();
        symphonia::default::register_enabled_codecs(&mut codecs);
        codecs.register_audio_decoder_at_tier::<OpusDecoder>(Tier::Fallback);
        codecs
    })
}

/// What the audio engine opens and decodes.
pub enum AudioSourceSpec {
    LocalFile(PathBuf),
    RemoteUrl {
        url: String,
        client: reqwest::Client,
        vault: Option<VaultTarget>,
        rt: tokio::runtime::Handle,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndReason {
    Eof,
    Expired,
    Error(String),
    Stop,
}

#[derive(Debug, Clone)]
pub enum AudioEvent {
    Loaded {
        gen_id: u64,
        duration_secs: Option<u64>,
        extracted_loudness_db: Option<f32>,
    },
    Ended {
        gen_id: u64,
        reason: EndReason,
    },
    GaplessTransition {
        from_gen: u64,
        to_gen: u64,
        duration_secs: Option<u64>,
        extracted_loudness_db: Option<f32>,
    },
    /// Sent if `swap_to_preloaded` was requested before the preloaded track finished opening.
    PreloadMiss {
        gen_id: u64,
    },
}

enum EngineCmd {
    Load {
        gen_id: u64,
        source: AudioSourceSpec,
        loudness_db: Option<f32>,
    },
    TrackReady {
        gen_id: u64,
        result: Result<Box<DecodedTrack>, EndReason>,
    },
    PreloadNext {
        gen_id: u64,
        source: AudioSourceSpec,
        loudness_db: Option<f32>,
    },
    PreloadReady {
        gen_id: u64,
        result: Result<Box<DecodedTrack>, EndReason>,
    },
    SwapToPreloaded {
        expected_gen: u64,
    },
    ClearPreload,
    SetPaused(bool),
    SeekAbsoluteMs {
        gen_id: u64,
        ms: u64,
    },
    RebuildStream,
    Stop,
    Shutdown,
}

/// Shared lock-free state between `AudioEngine` callers, the decoder thread,
/// and the real-time `cpal` callback.
struct SharedAudioState {
    paused: AtomicBool,
    /// Precomputed cubic linear gain (f32 bits) from 0..=100 volume.
    volume_gain_bits: AtomicU32,
    normalize: AtomicBool,
    /// Track duration in seconds (0 = unknown).
    duration_secs: AtomicU64,
    /// Output frames actually consumed by the audio callback since last track start / seek.
    played_frames: AtomicU64,
    /// Base position in milliseconds at the last track start / seek.
    base_pos_ms: AtomicU64,
    /// Incremented whenever the decoder wants the callback to flush buffered PCM immediately.
    flush_epoch: AtomicU64,
    /// Output device sample rate in Hz.
    output_rate: AtomicU32,
}

impl SharedAudioState {
    fn new(output_rate: u32) -> Self {
        Self {
            paused: AtomicBool::new(false),
            volume_gain_bits: AtomicU32::new(perceptual_gain(70).to_bits()),
            normalize: AtomicBool::new(true),
            duration_secs: AtomicU64::new(0),
            played_frames: AtomicU64::new(0),
            base_pos_ms: AtomicU64::new(0),
            flush_epoch: AtomicU64::new(0),
            output_rate: AtomicU32::new(output_rate.max(1)),
        }
    }

    fn current_position_ms(&self) -> u64 {
        let rate = u64::from(self.output_rate.load(Ordering::Relaxed)).max(1);
        let base_ms = self.base_pos_ms.load(Ordering::Acquire);
        let frames = self.played_frames.load(Ordering::Acquire);
        base_ms.saturating_add(frames.saturating_mul(1000) / rate)
    }

    fn current_position_secs(&self) -> u64 {
        self.current_position_ms() / 1000
    }
}

/// Handle held by the player actor. All state queries and pause/volume/normalize
/// mutations are wait-free atomics.
pub struct AudioEngine {
    cmd_tx: std_mpsc::Sender<EngineCmd>,
    shared: Arc<SharedAudioState>,
}

impl AudioEngine {
    /// Probe the platform audio output device and start the playback engine.
    pub fn new(
        event_tx: tokio::sync::mpsc::UnboundedSender<AudioEvent>,
    ) -> Result<Self, PlayerError> {
        let (cmd_tx, cmd_rx) = std_mpsc::channel::<EngineCmd>();
        let (init_tx, init_rx) =
            std_mpsc::sync_channel::<Result<Arc<SharedAudioState>, PlayerError>>(1);
        let host_cmd_tx = cmd_tx.clone();

        std::thread::Builder::new()
            .name("ytm-audio-engine".into())
            .spawn(move || run_audio_host_thread(host_cmd_tx, cmd_rx, event_tx, init_tx))
            .map_err(|e| PlayerError::AudioUnavailable(e.to_string()))?;

        let shared = init_rx.recv().map_err(|_| {
            PlayerError::AudioUnavailable("audio thread exited during startup".into())
        })??;

        Ok(Self { cmd_tx, shared })
    }

    pub fn load(
        &self,
        gen_id: u64,
        source: AudioSourceSpec,
        loudness_db: Option<f32>,
    ) -> Result<(), PlayerError> {
        self.cmd_tx
            .send(EngineCmd::Load {
                gen_id,
                source,
                loudness_db,
            })
            .map_err(|_| PlayerError::ActorGone)
    }

    pub fn preload_next(
        &self,
        gen_id: u64,
        source: AudioSourceSpec,
        loudness_db: Option<f32>,
    ) -> Result<(), PlayerError> {
        self.cmd_tx
            .send(EngineCmd::PreloadNext {
                gen_id,
                source,
                loudness_db,
            })
            .map_err(|_| PlayerError::ActorGone)
    }

    pub fn swap_to_preloaded(&self, expected_gen: u64) -> Result<(), PlayerError> {
        self.cmd_tx
            .send(EngineCmd::SwapToPreloaded { expected_gen })
            .map_err(|_| PlayerError::ActorGone)
    }

    pub fn clear_preload(&self) {
        let _ = self.cmd_tx.send(EngineCmd::ClearPreload);
    }

    pub fn set_pause(&self, paused: bool) {
        self.shared.paused.store(paused, Ordering::Release);
        let _ = self.cmd_tx.send(EngineCmd::SetPaused(paused));
    }

    pub fn set_volume(&self, v: u8) {
        let gain = perceptual_gain(v);
        self.shared
            .volume_gain_bits
            .store(gain.to_bits(), Ordering::Relaxed);
    }

    pub fn set_normalize(&self, enabled: bool) {
        self.shared.normalize.store(enabled, Ordering::Relaxed);
    }

    pub fn seek_absolute(&self, gen_id: u64, secs: u64) -> Result<(), PlayerError> {
        self.seek_absolute_ms(gen_id, secs.saturating_mul(1000))
    }

    pub fn seek_absolute_ms(&self, gen_id: u64, ms: u64) -> Result<(), PlayerError> {
        self.cmd_tx
            .send(EngineCmd::SeekAbsoluteMs { gen_id, ms })
            .map_err(|_| PlayerError::ActorGone)
    }

    pub fn stop(&self) -> Result<(), PlayerError> {
        self.cmd_tx
            .send(EngineCmd::Stop)
            .map_err(|_| PlayerError::ActorGone)
    }

    pub fn shutdown(&self) {
        let _ = self.cmd_tx.send(EngineCmd::Shutdown);
    }

    pub fn position(&self) -> Option<u64> {
        Some(self.shared.current_position_secs())
    }

    pub fn position_ms(&self) -> Option<u64> {
        Some(self.shared.current_position_ms())
    }

    pub fn duration(&self) -> Option<u64> {
        let d = self.shared.duration_secs.load(Ordering::Relaxed);
        (d > 0).then_some(d)
    }
}

/// Perceptual (cubic) volume curve matching `mpv`'s volume feel:
/// 0 -> 0.0, 50 -> 0.125, 100 -> 1.0.
pub fn perceptual_gain(volume: u8) -> f32 {
    let x = f32::from(volume.min(100)) / 100.0;
    x * x * x
}

/// Compute linear replay/loudness gain targeting `-14.0 LUFS` (Sonora reference).
pub fn loudness_gain_from_db(loudness_db: f32) -> f32 {
    const TARGET_LUFS: f32 = -14.0;
    10.0_f32
        .powf((TARGET_LUFS - loudness_db) / 20.0)
        .clamp(0.25, 2.5)
}

/// Soft-knee peak limiter: bit-exact linear pass below `0.96` (`-0.35 dBFS`),
/// smooth asymptotic compression into `(-1.0, 1.0)` above `0.96`.
#[inline]
pub fn soft_limit(x: f32) -> f32 {
    const KNEE: f32 = 0.96;
    const HEADROOM: f32 = 1.0 - KNEE;
    let ax = x.abs();
    if ax <= KNEE {
        x
    } else {
        let excess = (ax - KNEE) / HEADROOM;
        let compressed = KNEE + HEADROOM * (excess / (1.0 + excess));
        compressed.copysign(x)
    }
}

/// Static per-track loudness normalizer targeting `-14.0 LUFS`.
///
/// Applies a single constant gain across the entire track (from YouTube
/// loudness metadata or container ReplayGain/R128 tags) rather than dynamic
/// block-by-block AGC, eliminating volume pumping and vocal ducking during
/// bass-heavy passages. When track loudness metadata is unavailable, leaves
/// audio untouched at unity gain (`1.0`). Smoothly ramps gain only when
/// normalization is live-toggled on or off mid-track.
pub struct LoudnessNormalizer {
    target_enabled_gain: f32,
    current_gain: f32,
    initialized: bool,
}

impl LoudnessNormalizer {
    pub fn new(loudness_db: Option<f32>) -> Self {
        let target_enabled_gain = loudness_db.map(loudness_gain_from_db).unwrap_or(1.0);
        Self {
            target_enabled_gain,
            current_gain: target_enabled_gain,
            initialized: false,
        }
    }

    pub fn reset(&mut self) {
        self.initialized = false;
    }

    /// Static linear gain applied when normalization is enabled.
    pub fn enabled_gain(&self) -> f32 {
        self.target_enabled_gain
    }

    /// Process interleaved stereo `f32` samples in place.
    pub fn process_stereo(&mut self, samples: &mut [f32], enabled: bool) {
        if samples.is_empty() {
            return;
        }

        let desired_gain = if enabled {
            self.target_enabled_gain
        } else {
            1.0
        };

        if !self.initialized {
            self.current_gain = desired_gain;
            self.initialized = true;
        }

        // Steady-state fast path: exact constant gain across the whole track.
        if (self.current_gain - desired_gain).abs() < 1e-6 {
            self.current_gain = desired_gain;
            if !enabled {
                for s in samples.iter_mut() {
                    *s = s.clamp(-1.0, 1.0);
                }
            } else if (desired_gain - 1.0).abs() < 1e-6 {
                for s in samples.iter_mut() {
                    *s = soft_limit(*s);
                }
            } else {
                for s in samples.iter_mut() {
                    *s = soft_limit(*s * desired_gain);
                }
            }
            return;
        }

        // Smooth click-free transition (~35ms at 48 kHz) only when live-toggling `normalize`.
        const RAMP_ALPHA: f32 = 0.002;
        for frame in samples.chunks_exact_mut(2) {
            let diff = desired_gain - self.current_gain;
            if diff.abs() > 1e-5 {
                self.current_gain += diff * RAMP_ALPHA;
            } else {
                self.current_gain = desired_gain;
            }
            let g = self.current_gain;
            frame[0] = soft_limit(frame[0] * g);
            frame[1] = soft_limit(frame[1] * g);
        }
        if samples.len() % 2 == 1 {
            let last = samples.len() - 1;
            samples[last] = soft_limit(samples[last] * self.current_gain);
        }
    }
}

/// Parse a ReplayGain dB string (e.g. `"-6.24 dB"`, `"+2.5dB"`) into absolute LUFS
/// assuming the standard ReplayGain 2.0 reference of `-18.0 LUFS`.
pub fn parse_replaygain_lufs(raw: &str) -> Option<f32> {
    let token = raw.split_whitespace().next()?;
    let trimmed = token
        .strip_suffix("dB")
        .or_else(|| token.strip_suffix("db"))
        .or_else(|| token.strip_suffix("DB"))
        .unwrap_or(token);
    let gain_db: f32 = trimmed.parse().ok()?;
    let lufs = -18.0 - gain_db;
    (lufs.is_finite() && (-60.0..=10.0).contains(&lufs)).then_some(lufs)
}

/// Parse an RFC 7845 `R128_TRACK_GAIN` value (signed Q7.8 dB relative to `-23.0 LUFS`)
/// into absolute LUFS.
pub fn parse_r128_track_lufs(raw: &str) -> Option<f32> {
    let q78: i32 = raw.trim().parse().ok()?;
    let gain_db = (q78 as f32) / 256.0;
    let lufs = -23.0 - gain_db;
    (lufs.is_finite() && (-60.0..=10.0).contains(&lufs)).then_some(lufs)
}

fn loudness_lufs_from_tags(tags: &[Tag]) -> Option<f32> {
    for tag in tags {
        if let Some(StandardTag::ReplayGainTrackGain(val)) = &tag.std
            && let Some(lufs) = parse_replaygain_lufs(val)
        {
            return Some(lufs);
        }
        if tag.raw.key.eq_ignore_ascii_case("REPLAYGAIN_TRACK_GAIN")
            && let Some(lufs) = parse_replaygain_lufs(&tag.raw.value.to_string())
        {
            return Some(lufs);
        }
        if tag.raw.key.eq_ignore_ascii_case("R128_TRACK_GAIN")
            && let Some(lufs) = parse_r128_track_lufs(&tag.raw.value.to_string())
        {
            return Some(lufs);
        }
    }
    None
}

fn extract_track_loudness_lufs(format: &mut dyn FormatReader) -> Option<f32> {
    let metadata = format.metadata();
    let rev = metadata.current()?;
    if let Some(lufs) = loudness_lufs_from_tags(&rev.media.tags) {
        return Some(lufs);
    }
    for per_track in &rev.per_track {
        if let Some(lufs) = loudness_lufs_from_tags(&per_track.metadata.tags) {
            return Some(lufs);
        }
    }
    None
}

/// Convert arbitrary interleaved PCM channels into stereo interleaved `f32`.
pub fn mix_to_stereo(interleaved: &[f32], channels: usize, out: &mut Vec<f32>) {
    out.clear();
    if channels == 0 || interleaved.is_empty() {
        return;
    }
    if channels == 2 {
        out.extend_from_slice(interleaved);
        return;
    }
    let frames = interleaved.len() / channels;
    out.reserve(frames * 2);
    if channels == 1 {
        for &s in interleaved {
            out.push(s);
            out.push(s);
        }
    } else {
        // Multi-channel downmix (e.g. 5.1): preserve L/R and fold center at -3 dB.
        for frame in interleaved.chunks_exact(channels) {
            let mut l = frame[0];
            let mut r = frame[1];
            if channels >= 3 {
                let c = frame[2] * 0.707;
                l += c;
                r += c;
            }
            out.push(l);
            out.push(r);
        }
    }
}

/// 4-point Catmull-Rom cubic Hermite stereo resampler carrying fractional phase
/// and boundary history across packet edges for clean, artifact-free rate conversion.
pub struct LinearResampler {
    in_rate: u32,
    out_rate: u32,
    phase: f64,
    /// Last 3 input stereo frames from previous packets: `[x[n-3], x[n-2], x[n-1]]`.
    hist: [[f32; 2]; 3],
    hist_len: usize,
}

#[inline]
fn catmull_rom(p0: f32, p1: f32, p2: f32, p3: f32, t: f32) -> f32 {
    let a0 = -0.5 * p0 + 1.5 * p1 - 1.5 * p2 + 0.5 * p3;
    let a1 = p0 - 2.5 * p1 + 2.0 * p2 - 0.5 * p3;
    let a2 = -0.5 * p0 + 0.5 * p2;
    ((a0 * t + a1) * t + a2) * t + p1
}

impl LinearResampler {
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        Self {
            in_rate: in_rate.max(1),
            out_rate: out_rate.max(1),
            phase: 0.0,
            hist: [[0.0, 0.0]; 3],
            hist_len: 0,
        }
    }

    pub fn set_out_rate(&mut self, out_rate: u32) {
        let rate = out_rate.max(1);
        if self.out_rate != rate {
            self.out_rate = rate;
            self.reset();
        }
    }

    pub fn reset(&mut self) {
        self.phase = 0.0;
        self.hist = [[0.0, 0.0]; 3];
        self.hist_len = 0;
    }

    #[inline]
    fn sample_at(&self, input: &[f32], in_frames: usize, idx: isize) -> [f32; 2] {
        if idx >= 0 {
            let i = (idx as usize).min(in_frames - 1) * 2;
            [input[i], input[i + 1]]
        } else {
            // `idx == -1` -> `hist[2]`, `-2` -> `hist[1]`, `-3` -> `hist[0]`.
            let back = (-idx) as usize;
            if back <= self.hist_len {
                self.hist[3 - back]
            } else if in_frames >= 2 {
                // Linear boundary extrapolation at stream start preserves linear ramps exactly.
                let f = idx as f32;
                let l0 = input[0];
                let r0 = input[1];
                let l1 = input[2];
                let r1 = input[3];
                [l0 + (l1 - l0) * f, r0 + (r1 - r0) * f]
            } else {
                [input[0], input[1]]
            }
        }
    }

    fn push_history(&mut self, input: &[f32], in_frames: usize) {
        if in_frames >= 3 {
            let base = (in_frames - 3) * 2;
            self.hist[0] = [input[base], input[base + 1]];
            self.hist[1] = [input[base + 2], input[base + 3]];
            self.hist[2] = [input[base + 4], input[base + 5]];
            self.hist_len = 3;
        } else {
            for k in 0..in_frames {
                self.hist[0] = self.hist[1];
                self.hist[1] = self.hist[2];
                self.hist[2] = [input[k * 2], input[k * 2 + 1]];
                self.hist_len = (self.hist_len + 1).min(3);
            }
        }
    }

    pub fn resample_stereo(&mut self, input: &[f32], out: &mut Vec<f32>) {
        out.clear();
        let in_frames = input.len() / 2;
        if in_frames == 0 {
            return;
        }
        if self.in_rate == self.out_rate {
            out.extend_from_slice(input);
            self.push_history(input, in_frames);
            return;
        }
        if in_frames < 2 {
            self.phase -= in_frames as f64;
            self.push_history(input, in_frames);
            return;
        }

        let ratio = f64::from(self.in_rate) / f64::from(self.out_rate);
        let est_frames = ((in_frames as f64) / ratio).ceil() as usize + 4;
        out.reserve(est_frames * 2);

        let mut pos = self.phase;
        // Stop once `idx + 2 >= in_frames` so every 4-point stencil stays exact
        // across arbitrary packet boundaries.
        let limit = (in_frames - 2) as f64;
        while pos < limit {
            let idx = pos.floor() as isize;
            let frac = (pos - idx as f64) as f32;

            let p0 = self.sample_at(input, in_frames, idx - 1);
            let p1 = self.sample_at(input, in_frames, idx);
            let p2 = self.sample_at(input, in_frames, idx + 1);
            let p3 = self.sample_at(input, in_frames, idx + 2);

            out.push(catmull_rom(p0[0], p1[0], p2[0], p3[0], frac));
            out.push(catmull_rom(p0[1], p1[1], p2[1], p3[1], frac));
            pos += ratio;
        }

        self.phase = pos - in_frames as f64;
        self.push_history(input, in_frames);
    }
}

struct DecodedTrack {
    gen_id: u64,
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    time_base: Option<TimeBase>,
    duration_secs: Option<u64>,
    extracted_loudness_db: Option<f32>,
    resampler: LinearResampler,
    normalizer: LoudnessNormalizer,
}

impl DecodedTrack {
    fn open(
        gen_id: u64,
        source: AudioSourceSpec,
        output_rate: u32,
        loudness_db: Option<f32>,
    ) -> Result<Self, EndReason> {
        let spool = match source {
            AudioSourceSpec::LocalFile(path) => {
                SpoolSource::from_file(&path).map_err(|e| EndReason::Error(e.to_string()))?
            }
            AudioSourceSpec::RemoteUrl {
                url,
                client,
                vault,
                rt,
            } => SpoolSource::from_url(client, url, vault, rt).map_err(|e| match e {
                StreamOpenError::Expired(_) => EndReason::Expired,
                other => EndReason::Error(other.to_string()),
            })?,
        };

        let mss = MediaSourceStream::new(Box::new(spool), Default::default());
        // Always probe by magic bytes (empty Hint) so legacy `.opus` filenames
        // containing WebM or M4A containers still open seamlessly.
        let mut format = symphonia::default::get_probe()
            .probe(
                &Hint::new(),
                mss,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(|e| EndReason::Error(format!("could not probe audio stream: {e}")))?;

        let extracted_loudness_db = if loudness_db.is_none() {
            extract_track_loudness_lufs(&mut *format)
        } else {
            None
        };
        let effective_loudness_db = loudness_db.or(extracted_loudness_db);

        let track = format
            .default_track(TrackType::Audio)
            .ok_or_else(|| EndReason::Error("no audio track found in stream".into()))?;

        let track_id = track.id;
        let time_base = track.time_base;
        let codec_params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .ok_or_else(|| EndReason::Error("missing audio codec parameters".into()))?
            .clone();

        let duration_secs = track
            .duration
            .and_then(|dur| time_base.and_then(|tb| tb.calc_duration(dur)))
            .map(|t| t.as_secs().max(0) as u64)
            .or_else(|| {
                let frames = track.num_frames?;
                let rate = u64::from(codec_params.sample_rate?);
                (rate > 0).then_some(frames / rate)
            });

        let in_rate = codec_params.sample_rate.unwrap_or(48_000);
        let decoder = codec_registry()
            .make_audio_decoder(&codec_params, &AudioDecoderOptions::default())
            .map_err(|e| EndReason::Error(format!("unsupported audio codec: {e}")))?;

        Ok(Self {
            gen_id,
            format,
            decoder,
            track_id,
            time_base,
            duration_secs,
            extracted_loudness_db,
            resampler: LinearResampler::new(in_rate, output_rate),
            normalizer: LoudnessNormalizer::new(effective_loudness_db),
        })
    }
}

fn build_output_stream<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    mut consumer: Consumer<f32>,
    shared: Arc<SharedAudioState>,
    device_error: Arc<AtomicBool>,
    err_cmd_tx: std_mpsc::Sender<EngineCmd>,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample + FromSample<f32>,
{
    let out_channels = usize::from(config.channels).max(1);
    let mut last_flush_epoch = shared.flush_epoch.load(Ordering::Acquire);
    let mut smooth_gain = 0.0_f32;

    let err_fn = move |err| {
        tracing::warn!(error = %err, "cpal audio output stream error");
        if !device_error.swap(true, Ordering::AcqRel) {
            let _ = err_cmd_tx.send(EngineCmd::RebuildStream);
        }
    };

    device.build_output_stream(
        *config,
        move |data: &mut [T], _| {
            // Check for an immediate flush request (Seek / Stop / Load).
            let epoch = shared.flush_epoch.load(Ordering::Acquire);
            if epoch != last_flush_epoch {
                last_flush_epoch = epoch;
                let avail = consumer.slots();
                if let Ok(chunk) = consumer.read_chunk(avail) {
                    chunk.commit_all();
                }
                // Fade in smoothly (~5 ms) on new track or post-seek audio.
                smooth_gain = 0.0;
            }

            let paused = shared.paused.load(Ordering::Acquire);
            let target_gain = if paused {
                0.0
            } else {
                f32::from_bits(shared.volume_gain_bits.load(Ordering::Relaxed))
            };

            if paused && smooth_gain < 0.0005 {
                data.fill(T::EQUILIBRIUM);
                return;
            }

            let total_frames = data.len() / out_channels;
            let avail_frames = consumer.slots() / 2;
            let to_read_frames = total_frames.min(avail_frames);
            let mut frames_written: usize = 0;

            if to_read_frames > 0
                && let Ok(chunk) = consumer.read_chunk(to_read_frames * 2)
            {
                let (first, second) = chunk.as_slices();
                let mut process_slice = |src: &[f32]| {
                    for pair in src.chunks_exact(2) {
                        let diff = target_gain - smooth_gain;
                        if diff.abs() > 0.0001 {
                            smooth_gain += diff * 0.01;
                        } else {
                            smooth_gain = target_gain;
                        }

                        let l = pair[0] * smooth_gain;
                        let r = pair[1] * smooth_gain;
                        let base = frames_written * out_channels;
                        if out_channels == 1 {
                            data[base] = T::from_sample((l + r) * 0.5);
                        } else {
                            data[base] = T::from_sample(l);
                            data[base + 1] = T::from_sample(r);
                            for extra in &mut data[base + 2..base + out_channels] {
                                *extra = T::EQUILIBRIUM;
                            }
                        }
                        frames_written += 1;
                    }
                };
                process_slice(first);
                process_slice(second);
                chunk.commit_all();
            }

            // Fill remaining underrun frames with silence while continuing gain decay.
            for frame_idx in frames_written..total_frames {
                let diff = target_gain - smooth_gain;
                if diff.abs() > 0.0001 {
                    smooth_gain += diff * 0.01;
                } else {
                    smooth_gain = target_gain;
                }
                let base = frame_idx * out_channels;
                data[base..base + out_channels].fill(T::EQUILIBRIUM);
            }

            if frames_written > 0 {
                shared
                    .played_frames
                    .fetch_add(frames_written as u64, Ordering::Relaxed);
            }
        },
        err_fn,
        None,
    )
}

fn open_cpal_output(
    shared: &Arc<SharedAudioState>,
    device_error: &Arc<AtomicBool>,
    cmd_tx: &std_mpsc::Sender<EngineCmd>,
) -> Result<(cpal::Stream, Producer<f32>, u32), PlayerError> {
    let host = cpal::default_host();
    let Some(device) = host.default_output_device() else {
        return Err(PlayerError::AudioUnavailable(
            "no audio output device found".into(),
        ));
    };
    let default_config = device
        .default_output_config()
        .map_err(|e| PlayerError::AudioUnavailable(e.to_string()))?;

    let sample_format = default_config.sample_format();
    let stream_config: StreamConfig = default_config.into();
    let output_rate = stream_config.sample_rate.max(1);

    // 350 ms stereo ring buffer: snappy pause/seek while resilient against OS jitter.
    let ring_samples = ((output_rate as usize) * 7 / 20).max(4096) * 2;
    let (producer, consumer) = RingBuffer::<f32>::new(ring_samples);
    shared.output_rate.store(output_rate, Ordering::Release);

    let stream = match sample_format {
        SampleFormat::F32 => build_output_stream::<f32>(
            &device,
            &stream_config,
            consumer,
            Arc::clone(shared),
            Arc::clone(device_error),
            cmd_tx.clone(),
        ),
        SampleFormat::I16 => build_output_stream::<i16>(
            &device,
            &stream_config,
            consumer,
            Arc::clone(shared),
            Arc::clone(device_error),
            cmd_tx.clone(),
        ),
        SampleFormat::I32 => build_output_stream::<i32>(
            &device,
            &stream_config,
            consumer,
            Arc::clone(shared),
            Arc::clone(device_error),
            cmd_tx.clone(),
        ),
        SampleFormat::U16 => build_output_stream::<u16>(
            &device,
            &stream_config,
            consumer,
            Arc::clone(shared),
            Arc::clone(device_error),
            cmd_tx.clone(),
        ),
        SampleFormat::F64 => build_output_stream::<f64>(
            &device,
            &stream_config,
            consumer,
            Arc::clone(shared),
            Arc::clone(device_error),
            cmd_tx.clone(),
        ),
        SampleFormat::I8 => build_output_stream::<i8>(
            &device,
            &stream_config,
            consumer,
            Arc::clone(shared),
            Arc::clone(device_error),
            cmd_tx.clone(),
        ),
        SampleFormat::U8 => build_output_stream::<u8>(
            &device,
            &stream_config,
            consumer,
            Arc::clone(shared),
            Arc::clone(device_error),
            cmd_tx.clone(),
        ),
        SampleFormat::I24 => build_output_stream::<cpal::I24>(
            &device,
            &stream_config,
            consumer,
            Arc::clone(shared),
            Arc::clone(device_error),
            cmd_tx.clone(),
        ),
        SampleFormat::U24 => build_output_stream::<cpal::U24>(
            &device,
            &stream_config,
            consumer,
            Arc::clone(shared),
            Arc::clone(device_error),
            cmd_tx.clone(),
        ),
        other => {
            return Err(PlayerError::AudioUnavailable(format!(
                "unsupported audio output sample format: {other:?}"
            )));
        }
    }
    .map_err(|e| PlayerError::AudioUnavailable(e.to_string()))?;

    Ok((stream, producer, output_rate))
}

fn spawn_open_track(
    gen_id: u64,
    source: AudioSourceSpec,
    output_rate: u32,
    loudness_db: Option<f32>,
    is_preload: bool,
    cmd_tx: std_mpsc::Sender<EngineCmd>,
) {
    let run = move |source: AudioSourceSpec| {
        let result = DecodedTrack::open(gen_id, source, output_rate, loudness_db).map(Box::new);
        let cmd = if is_preload {
            EngineCmd::PreloadReady { gen_id, result }
        } else {
            EngineCmd::TrackReady { gen_id, result }
        };
        let _ = cmd_tx.send(cmd);
    };

    match source {
        AudioSourceSpec::RemoteUrl {
            url,
            client,
            vault,
            rt,
        } => {
            let spawn_rt = rt.clone();
            spawn_rt.spawn_blocking(move || {
                run(AudioSourceSpec::RemoteUrl {
                    url,
                    client,
                    vault,
                    rt,
                });
            });
        }
        local @ AudioSourceSpec::LocalFile(_) => {
            let _ = std::thread::Builder::new()
                .name("ytm-audio-open".into())
                .spawn(move || run(local));
        }
    }
}

fn run_audio_host_thread(
    cmd_tx: std_mpsc::Sender<EngineCmd>,
    cmd_rx: std_mpsc::Receiver<EngineCmd>,
    event_tx: tokio::sync::mpsc::UnboundedSender<AudioEvent>,
    init_tx: std_mpsc::SyncSender<Result<Arc<SharedAudioState>, PlayerError>>,
) {
    let shared = Arc::new(SharedAudioState::new(48_000));
    let device_error = Arc::new(AtomicBool::new(false));

    let (mut stream, mut producer, mut output_rate) =
        match open_cpal_output(&shared, &device_error, &cmd_tx) {
            Ok(out) => out,
            Err(e) => {
                let _ = init_tx.send(Err(e));
                return;
            }
        };

    // Start with the hardware stream paused so idle startup uses 0 Hz WASAPI callbacks.
    let mut stream_playing = false;
    let mut pause_stream_at: Option<Instant> = None;

    let _ = init_tx.send(Ok(Arc::clone(&shared)));

    let mut current: Option<DecodedTrack> = None;
    let mut preloaded: Option<DecodedTrack> = None;
    let mut draining_eof: Option<u64> = None;
    let mut latest_load_gen: u64 = 0;
    let mut latest_preload_gen: u64 = 0;
    let mut pending_cmd: Option<EngineCmd> = None;

    let mut raw_pcm: Vec<f32> = Vec::with_capacity(8192);
    let mut stereo_pcm: Vec<f32> = Vec::new();
    let mut resampled_pcm: Vec<f32> = Vec::new();
    let mut pending_pcm: Vec<f32> = Vec::new();
    let mut pending_offset: usize = 0;

    let flush_ring =
        |shared: &SharedAudioState, pending_pcm: &mut Vec<f32>, pending_offset: &mut usize| {
            pending_pcm.clear();
            *pending_offset = 0;
            shared.flush_epoch.fetch_add(1, Ordering::Release);
        };

    let ensure_stream_playing =
        |stream: &cpal::Stream,
         stream_playing: &mut bool,
         pause_stream_at: &mut Option<Instant>,
         device_error: &AtomicBool,
         cmd_tx: &std_mpsc::Sender<EngineCmd>| {
            *pause_stream_at = None;
            if !*stream_playing {
                match stream.play() {
                    Ok(()) => *stream_playing = true,
                    Err(e) => {
                        tracing::warn!(error = %e, "cpal stream.play() failed; scheduling rebuild");
                        if !device_error.swap(true, Ordering::AcqRel) {
                            let _ = cmd_tx.send(EngineCmd::RebuildStream);
                        }
                    }
                }
            }
        };

    let pause_stream_now = |stream: &cpal::Stream,
                            stream_playing: &mut bool,
                            pause_stream_at: &mut Option<Instant>| {
        *pause_stream_at = None;
        if *stream_playing {
            let _ = stream.pause();
            *stream_playing = false;
        }
    };

    loop {
        // Check if the deferred pause-fade grace window expired.
        if let Some(deadline) = pause_stream_at
            && Instant::now() >= deadline
        {
            pause_stream_now(&stream, &mut stream_playing, &mut pause_stream_at);
        }

        // 1. Drain commands. Block cleanly (0 Hz CPU) when stopped or paused with buffer ready.
        let is_paused = shared.paused.load(Ordering::Acquire);
        let ring_ready_while_paused = is_paused
            && (pending_offset < pending_pcm.len() || producer.slots() < 2048 || current.is_none());
        let idle = (current.is_none() && draining_eof.is_none()) || ring_ready_while_paused;

        let next_cmd = if let Some(cmd) = pending_cmd.take() {
            Some(cmd)
        } else if idle {
            if let Some(deadline) = pause_stream_at {
                let wait = deadline.saturating_duration_since(Instant::now());
                match cmd_rx.recv_timeout(wait) {
                    Ok(cmd) => Some(cmd),
                    Err(std_mpsc::RecvTimeoutError::Timeout) => {
                        pause_stream_now(&stream, &mut stream_playing, &mut pause_stream_at);
                        continue;
                    }
                    Err(std_mpsc::RecvTimeoutError::Disconnected) => return,
                }
            } else {
                match cmd_rx.recv() {
                    Ok(cmd) => Some(cmd),
                    Err(_) => return,
                }
            }
        } else {
            match cmd_rx.try_recv() {
                Ok(cmd) => Some(cmd),
                Err(std_mpsc::TryRecvError::Empty) => None,
                Err(std_mpsc::TryRecvError::Disconnected) => return,
            }
        };

        if let Some(mut cmd) = next_cmd {
            // Coalesce consecutive SeekAbsoluteMs commands for the same generation.
            if let EngineCmd::SeekAbsoluteMs { gen_id, .. } = cmd {
                while let Ok(peek) = cmd_rx.try_recv() {
                    match peek {
                        EngineCmd::SeekAbsoluteMs {
                            gen_id: next_g,
                            ms: next_ms,
                        } if next_g == gen_id => {
                            cmd = EngineCmd::SeekAbsoluteMs {
                                gen_id: next_g,
                                ms: next_ms,
                            };
                        }
                        other => {
                            pending_cmd = Some(other);
                            break;
                        }
                    }
                }
            }

            match cmd {
                EngineCmd::Shutdown => {
                    pause_stream_now(&stream, &mut stream_playing, &mut pause_stream_at);
                    return;
                }
                EngineCmd::Stop => {
                    latest_load_gen = 0;
                    latest_preload_gen = 0;
                    current = None;
                    preloaded = None;
                    draining_eof = None;
                    flush_ring(&shared, &mut pending_pcm, &mut pending_offset);
                    shared.played_frames.store(0, Ordering::Release);
                    shared.base_pos_ms.store(0, Ordering::Release);
                    shared.duration_secs.store(0, Ordering::Relaxed);
                    pause_stream_now(&stream, &mut stream_playing, &mut pause_stream_at);
                    continue;
                }
                EngineCmd::ClearPreload => {
                    latest_preload_gen = 0;
                    preloaded = None;
                    continue;
                }
                EngineCmd::SetPaused(paused) => {
                    if paused {
                        if stream_playing && pause_stream_at.is_none() {
                            pause_stream_at = Some(Instant::now() + PAUSE_FADE_GRACE);
                        }
                    } else if current.is_some() || draining_eof.is_some() {
                        ensure_stream_playing(
                            &stream,
                            &mut stream_playing,
                            &mut pause_stream_at,
                            &device_error,
                            &cmd_tx,
                        );
                    }
                    continue;
                }
                EngineCmd::RebuildStream => {
                    device_error.store(false, Ordering::Release);
                    pause_stream_now(&stream, &mut stream_playing, &mut pause_stream_at);
                    // Wait briefly for OS audio routing to settle after plug/unplug.
                    std::thread::sleep(Duration::from_millis(150));
                    match open_cpal_output(&shared, &device_error, &cmd_tx) {
                        Ok((new_stream, new_producer, new_rate)) => {
                            stream = new_stream;
                            producer = new_producer;
                            output_rate = new_rate;
                            pending_pcm.clear();
                            pending_offset = 0;
                            if let Some(t) = current.as_mut() {
                                t.resampler.set_out_rate(output_rate);
                            }
                            if let Some(t) = preloaded.as_mut() {
                                t.resampler.set_out_rate(output_rate);
                            }
                            if (current.is_some() || draining_eof.is_some())
                                && !shared.paused.load(Ordering::Acquire)
                            {
                                ensure_stream_playing(
                                    &stream,
                                    &mut stream_playing,
                                    &mut pause_stream_at,
                                    &device_error,
                                    &cmd_tx,
                                );
                            }
                            tracing::info!(output_rate, "audio output stream rebuilt");
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, "failed to rebuild audio output stream");
                        }
                    }
                    continue;
                }
                EngineCmd::Load {
                    gen_id,
                    source,
                    loudness_db,
                } => {
                    latest_load_gen = gen_id;
                    latest_preload_gen = 0;
                    current = None;
                    preloaded = None;
                    draining_eof = None;
                    flush_ring(&shared, &mut pending_pcm, &mut pending_offset);
                    shared.played_frames.store(0, Ordering::Release);
                    shared.base_pos_ms.store(0, Ordering::Release);
                    shared.duration_secs.store(0, Ordering::Relaxed);
                    spawn_open_track(
                        gen_id,
                        source,
                        output_rate,
                        loudness_db,
                        false,
                        cmd_tx.clone(),
                    );
                    continue;
                }
                EngineCmd::TrackReady { gen_id, result } => {
                    if gen_id != latest_load_gen {
                        // Track was skipped while opening; drop silently.
                        continue;
                    }
                    match result {
                        Ok(mut track) => {
                            track.resampler.set_out_rate(output_rate);
                            let dur = track.duration_secs;
                            let extracted_loudness_db = track.extracted_loudness_db;
                            shared
                                .duration_secs
                                .store(dur.unwrap_or(0), Ordering::Relaxed);
                            current = Some(*track);
                            if !shared.paused.load(Ordering::Acquire) {
                                ensure_stream_playing(
                                    &stream,
                                    &mut stream_playing,
                                    &mut pause_stream_at,
                                    &device_error,
                                    &cmd_tx,
                                );
                            }
                            let _ = event_tx.send(AudioEvent::Loaded {
                                gen_id,
                                duration_secs: dur,
                                extracted_loudness_db,
                            });
                        }
                        Err(reason) => {
                            let _ = event_tx.send(AudioEvent::Ended { gen_id, reason });
                        }
                    }
                    continue;
                }
                EngineCmd::PreloadNext {
                    gen_id,
                    source,
                    loudness_db,
                } => {
                    latest_preload_gen = gen_id;
                    spawn_open_track(
                        gen_id,
                        source,
                        output_rate,
                        loudness_db,
                        true,
                        cmd_tx.clone(),
                    );
                    continue;
                }
                EngineCmd::PreloadReady { gen_id, result } => {
                    if gen_id == latest_preload_gen
                        && let Ok(mut track) = result
                    {
                        track.resampler.set_out_rate(output_rate);
                        preloaded = Some(*track);
                    }
                    continue;
                }
                EngineCmd::SwapToPreloaded { expected_gen } => {
                    if preloaded.as_ref().is_some_and(|t| t.gen_id == expected_gen) {
                        let mut track = preloaded.take().unwrap();
                        track.resampler.set_out_rate(output_rate);
                        latest_load_gen = expected_gen;
                        latest_preload_gen = 0;
                        draining_eof = None;
                        flush_ring(&shared, &mut pending_pcm, &mut pending_offset);
                        shared.played_frames.store(0, Ordering::Release);
                        shared.base_pos_ms.store(0, Ordering::Release);
                        let dur = track.duration_secs;
                        let extracted_loudness_db = track.extracted_loudness_db;
                        shared
                            .duration_secs
                            .store(dur.unwrap_or(0), Ordering::Relaxed);
                        current = Some(track);
                        if !shared.paused.load(Ordering::Acquire) {
                            ensure_stream_playing(
                                &stream,
                                &mut stream_playing,
                                &mut pause_stream_at,
                                &device_error,
                                &cmd_tx,
                            );
                        }
                        let _ = event_tx.send(AudioEvent::Loaded {
                            gen_id: expected_gen,
                            duration_secs: dur,
                            extracted_loudness_db,
                        });
                    } else {
                        let _ = event_tx.send(AudioEvent::PreloadMiss {
                            gen_id: expected_gen,
                        });
                    }
                    continue;
                }
                EngineCmd::SeekAbsoluteMs { gen_id, ms } => {
                    if let Some(track) = current.as_mut()
                        && track.gen_id == gen_id
                        && let Some(time) =
                            Time::try_new((ms / 1000) as i64, ((ms % 1000) as u32) * 1_000_000)
                    {
                        match track.format.seek(
                            SeekMode::Coarse,
                            SeekTo::Time {
                                time,
                                track_id: Some(track.track_id),
                            },
                        ) {
                            Ok(seeked) => {
                                track.decoder.reset();
                                track.resampler.reset();
                                flush_ring(&shared, &mut pending_pcm, &mut pending_offset);

                                let mut actual_ts = seeked.actual_ts;
                                let target_ts = seeked.required_ts;

                                // Packet-accurate advance inside WebM/Opus coarse clusters:
                                // skip packets before `target_ts`, priming the last 2 packets
                                // into the decoder so Opus MDCT overlap starts click-free.
                                if actual_ts < target_ts {
                                    let mut skipped: usize = 0;
                                    while skipped < 512 {
                                        let Ok(Some(pkt)) = track.format.next_packet() else {
                                            break;
                                        };
                                        if pkt.track_id != track.track_id {
                                            continue;
                                        }
                                        skipped += 1;
                                        let pkt_end = pkt.pts.saturating_add(pkt.dur);
                                        if pkt_end < target_ts {
                                            if pkt_end.saturating_add(pkt.dur.saturating_mul(2))
                                                >= target_ts
                                            {
                                                let _ = track.decoder.decode(&pkt);
                                            }
                                            actual_ts = pkt_end;
                                            continue;
                                        }
                                        actual_ts = pkt.pts;
                                        if let Ok(buf) = track.decoder.decode(&pkt) {
                                            let spec = buf.spec();
                                            let in_rate = spec.rate();
                                            let channels = spec.channels().count();
                                            if in_rate > 0 && in_rate != track.resampler.in_rate {
                                                track.resampler =
                                                    LinearResampler::new(in_rate, output_rate);
                                            }
                                            raw_pcm.clear();
                                            buf.copy_to_vec_interleaved::<f32>(&mut raw_pcm);
                                            let norm = shared.normalize.load(Ordering::Relaxed);
                                            let pcm = process_decoded_pcm(
                                                &mut raw_pcm,
                                                channels,
                                                in_rate,
                                                output_rate,
                                                &mut stereo_pcm,
                                                &mut resampled_pcm,
                                                &mut track.resampler,
                                                &mut track.normalizer,
                                                norm,
                                            );
                                            pending_pcm.extend_from_slice(pcm);
                                        }
                                        break;
                                    }
                                }

                                let actual_ms = track
                                    .time_base
                                    .and_then(|tb| tb.calc_time(actual_ts))
                                    .map(|t| t.as_millis().max(0) as u64)
                                    .unwrap_or(ms);
                                // Reset `played_frames` BEFORE updating `base_pos_ms` so readers
                                // never momentarily add old frames to the new seek position.
                                shared.played_frames.store(0, Ordering::Release);
                                shared.base_pos_ms.store(actual_ms, Ordering::Release);
                                draining_eof = None;
                            }
                            Err(e) => {
                                tracing::debug!(error = %e, ms, "audio seek failed");
                            }
                        }
                    }
                    continue;
                }
            }
        }

        // 2. Push any leftover pending PCM samples into the ring buffer.
        if pending_offset < pending_pcm.len() {
            let written = push_pcm(&mut producer, &pending_pcm[pending_offset..]);
            pending_offset += written;
            if pending_offset < pending_pcm.len() {
                // Ring buffer full; wait on `cmd_rx` so Pause/Seek/Skip wake immediately.
                match cmd_rx.recv_timeout(Duration::from_millis(8)) {
                    Ok(cmd) => pending_cmd = Some(cmd),
                    Err(std_mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std_mpsc::RecvTimeoutError::Disconnected) => return,
                }
                continue;
            }
            pending_pcm.clear();
            pending_offset = 0;
        }

        // 3. If waiting for the ring buffer to finish draining at natural EOF:
        if let Some(eof_gen) = draining_eof {
            let ring_drained = producer.slots() >= producer.buffer().capacity();
            if ring_drained {
                draining_eof = None;
                pause_stream_now(&stream, &mut stream_playing, &mut pause_stream_at);
                let _ = event_tx.send(AudioEvent::Ended {
                    gen_id: eof_gen,
                    reason: EndReason::Eof,
                });
            } else {
                match cmd_rx.recv_timeout(Duration::from_millis(10)) {
                    Ok(cmd) => pending_cmd = Some(cmd),
                    Err(std_mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std_mpsc::RecvTimeoutError::Disconnected) => return,
                }
            }
            continue;
        }

        // 4. Decode the next audio packet from `current`.
        let Some(track) = current.as_mut() else {
            continue;
        };

        // Keep ring buffer comfortably filled while waking instantaneously on commands.
        if producer.slots() < 2048 {
            match cmd_rx.recv_timeout(Duration::from_millis(8)) {
                Ok(cmd) => pending_cmd = Some(cmd),
                Err(std_mpsc::RecvTimeoutError::Timeout) => {}
                Err(std_mpsc::RecvTimeoutError::Disconnected) => return,
            }
            continue;
        }

        let handle_eof =
            |finished_gen: u64,
             current: &mut Option<DecodedTrack>,
             preloaded: &mut Option<DecodedTrack>,
             draining_eof: &mut Option<u64>,
             shared: &SharedAudioState,
             event_tx: &tokio::sync::mpsc::UnboundedSender<AudioEvent>| {
                if let Some(next_track) = preloaded.take() {
                    let to_gen = next_track.gen_id;
                    let dur = next_track.duration_secs;
                    let extracted_loudness_db = next_track.extracted_loudness_db;
                    *current = Some(next_track);
                    shared.played_frames.store(0, Ordering::Release);
                    shared.base_pos_ms.store(0, Ordering::Release);
                    shared
                        .duration_secs
                        .store(dur.unwrap_or(0), Ordering::Relaxed);
                    let _ = event_tx.send(AudioEvent::GaplessTransition {
                        from_gen: finished_gen,
                        to_gen,
                        duration_secs: dur,
                        extracted_loudness_db,
                    });
                } else {
                    *current = None;
                    *draining_eof = Some(finished_gen);
                }
            };

        match track.format.next_packet() {
            Ok(Some(packet)) => {
                if packet.track_id != track.track_id {
                    continue;
                }
                match track.decoder.decode(&packet) {
                    Ok(buf) => {
                        let spec = buf.spec();
                        let in_rate = spec.rate();
                        let channels = spec.channels().count();
                        if in_rate > 0 && in_rate != track.resampler.in_rate {
                            track.resampler = LinearResampler::new(in_rate, output_rate);
                        }
                        raw_pcm.clear();
                        buf.copy_to_vec_interleaved::<f32>(&mut raw_pcm);
                        let norm = shared.normalize.load(Ordering::Relaxed);
                        let pcm = process_decoded_pcm(
                            &mut raw_pcm,
                            channels,
                            in_rate,
                            output_rate,
                            &mut stereo_pcm,
                            &mut resampled_pcm,
                            &mut track.resampler,
                            &mut track.normalizer,
                            norm,
                        );

                        let written = push_pcm(&mut producer, pcm);
                        if written < pcm.len() {
                            pending_pcm.clear();
                            pending_pcm.extend_from_slice(&pcm[written..]);
                            pending_offset = 0;
                        }
                    }
                    Err(SymphoniaError::DecodeError(msg)) => {
                        tracing::debug!(error = %msg, "skipping corrupt audio packet");
                    }
                    Err(e) => {
                        let gen_id = track.gen_id;
                        current = None;
                        pause_stream_now(&stream, &mut stream_playing, &mut pause_stream_at);
                        let _ = event_tx.send(AudioEvent::Ended {
                            gen_id,
                            reason: EndReason::Error(e.to_string()),
                        });
                    }
                }
            }
            Ok(None) => {
                let finished_gen = track.gen_id;
                handle_eof(
                    finished_gen,
                    &mut current,
                    &mut preloaded,
                    &mut draining_eof,
                    &shared,
                    &event_tx,
                );
            }
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                let finished_gen = track.gen_id;
                handle_eof(
                    finished_gen,
                    &mut current,
                    &mut preloaded,
                    &mut draining_eof,
                    &shared,
                    &event_tx,
                );
            }
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::PermissionDenied =>
            {
                let gen_id = track.gen_id;
                current = None;
                pause_stream_now(&stream, &mut stream_playing, &mut pause_stream_at);
                let _ = event_tx.send(AudioEvent::Ended {
                    gen_id,
                    reason: EndReason::Expired,
                });
            }
            Err(e) => {
                let gen_id = track.gen_id;
                current = None;
                pause_stream_now(&stream, &mut stream_playing, &mut pause_stream_at);
                let _ = event_tx.send(AudioEvent::Ended {
                    gen_id,
                    reason: EndReason::Error(e.to_string()),
                });
            }
        }
    }
}

/// Mix to stereo, resample when rates differ, and normalize in place — skipping
/// both redundant copies in the common 48 kHz stereo Opus path.
#[allow(clippy::too_many_arguments)]
fn process_decoded_pcm<'a>(
    raw_pcm: &'a mut [f32],
    channels: usize,
    in_rate: u32,
    output_rate: u32,
    stereo_pcm: &'a mut Vec<f32>,
    resampled_pcm: &'a mut Vec<f32>,
    resampler: &mut LinearResampler,
    normalizer: &mut LoudnessNormalizer,
    normalize: bool,
) -> &'a [f32] {
    let same_rate = in_rate == 0 || in_rate == output_rate;
    if channels == 2 && same_rate {
        normalizer.process_stereo(raw_pcm, normalize);
        return raw_pcm;
    }
    let stereo: &mut [f32] = if channels == 2 {
        raw_pcm
    } else {
        mix_to_stereo(raw_pcm, channels, stereo_pcm);
        stereo_pcm.as_mut_slice()
    };
    if same_rate {
        normalizer.process_stereo(stereo, normalize);
        stereo
    } else {
        resampler.resample_stereo(stereo, resampled_pcm);
        normalizer.process_stereo(resampled_pcm, normalize);
        resampled_pcm.as_slice()
    }
}

fn push_pcm(producer: &mut Producer<f32>, samples: &[f32]) -> usize {
    let avail = producer.slots().min(samples.len());
    // Push in stereo pairs so L/R channel alignment can never drift.
    let pairs = avail - (avail % 2);
    if pairs == 0 {
        return 0;
    }
    if let Ok(mut chunk) = producer.write_chunk_uninit(pairs) {
        let (first, second) = chunk.as_mut_slices();
        let n1 = first.len();
        // SAFETY: `MaybeUninit<f32>` has identical layout to `f32`, and slices are non-overlapping.
        unsafe {
            std::ptr::copy_nonoverlapping(samples.as_ptr(), first.as_mut_ptr().cast::<f32>(), n1);
            if !second.is_empty() {
                std::ptr::copy_nonoverlapping(
                    samples[n1..].as_ptr(),
                    second.as_mut_ptr().cast::<f32>(),
                    second.len(),
                );
            }
            chunk.commit_all();
        }
        pairs
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn perceptual_volume_curve_is_zero_at_zero_and_unity_at_hundred() {
        assert_eq!(perceptual_gain(0), 0.0);
        assert!((perceptual_gain(100) - 1.0).abs() < 1e-6);
        assert!((perceptual_gain(50) - 0.125).abs() < 1e-6);
        assert!((perceptual_gain(200) - 1.0).abs() < 1e-6, "clamped at 100");
    }

    #[test]
    fn loudness_gain_targets_minus_fourteen_lufs_and_clamps() {
        assert!((loudness_gain_from_db(-14.0) - 1.0).abs() < 1e-5);
        assert!(loudness_gain_from_db(-8.0) < 1.0, "loud tracks attenuate");
        assert!(loudness_gain_from_db(-20.0) > 1.0, "quiet tracks boost");
        assert_eq!(loudness_gain_from_db(-60.0), 2.5);
        assert_eq!(loudness_gain_from_db(20.0), 0.25);
    }

    #[test]
    fn soft_limiter_stays_linear_below_knee_and_bounded_above() {
        assert_eq!(soft_limit(0.5), 0.5);
        assert_eq!(soft_limit(-0.85), -0.85);
        assert!(soft_limit(5.0) < 1.0 && soft_limit(5.0) > 0.95);
        assert!(soft_limit(-5.0) > -1.0 && soft_limit(-5.0) < -0.95);
    }

    #[test]
    fn mix_to_stereo_handles_mono_stereo_and_surround() {
        let mut out = Vec::new();
        mix_to_stereo(&[0.25, -0.5], 1, &mut out);
        assert_eq!(out, vec![0.25, 0.25, -0.5, -0.5]);

        mix_to_stereo(&[0.1, 0.2, 0.3, 0.4], 2, &mut out);
        assert_eq!(out, vec![0.1, 0.2, 0.3, 0.4]);

        mix_to_stereo(&[0.2, 0.4, 0.2, 0.0, 0.0, 0.0], 6, &mut out);
        assert_eq!(out.len(), 2);
        assert!(out[0] > 0.3 && out[1] > 0.5);
    }

    #[test]
    fn resampler_preserves_length_on_match_and_scales_across_rates() {
        let mut same = LinearResampler::new(48_000, 48_000);
        let input = vec![0.1, -0.1, 0.2, -0.2, 0.3, -0.3];
        let mut out = Vec::new();
        same.resample_stereo(&input, &mut out);
        assert_eq!(out, input);

        let mut up = LinearResampler::new(44_100, 48_000);
        let one_sec_44k = vec![0.5_f32; 44_100 * 2];
        up.resample_stereo(&one_sec_44k, &mut out);
        let out_frames = out.len() / 2;
        assert!(
            (47_990..=48_010).contains(&out_frames),
            "expected ~48000 frames, got {out_frames}"
        );
    }

    #[test]
    fn opus_decoder_is_registered_in_pure_rust_codec_registry() {
        use symphonia_core::codecs::audio::AudioCodecParameters;
        use symphonia_core::codecs::audio::well_known::CODEC_ID_OPUS;
        use symphonia_core::packet::PacketRef;
        use symphonia_core::units::{Duration as SymDur, Timestamp};

        let opus_head: [u8; 19] = [
            b'O', b'p', b'u', b's', b'H', b'e', b'a', b'd', 1, 2, 0x38, 0x01, 0x80, 0xBB, 0x00,
            0x00, 0x00, 0x00, 0,
        ];
        let mut params = AudioCodecParameters::new();
        params
            .for_codec(CODEC_ID_OPUS)
            .with_extra_data(Box::new(opus_head));

        let mut decoder = codec_registry()
            .make_audio_decoder(&params, &AudioDecoderOptions::default())
            .expect("pure-Rust Opus decoder must be registered");
        let silence_pkt = [0xFC, 0xFF, 0xFE];
        let pkt = PacketRef::new(0, Timestamp::from(0u32), SymDur::from(960u64), &silence_pkt);
        let decoded = decoder.decode_ref(&pkt).expect("Opus frame decodes");
        assert_eq!(decoded.frames(), 960);
    }

    #[test]
    fn decoded_track_opens_valid_wav_by_magic_bytes_ignoring_wrong_extension() {
        // Build a minimal valid 16-bit stereo 48kHz WAV file and save it with
        // a deliberately misleading `.opus` extension to prove magic-byte probing works.
        let dir = std::env::temp_dir().join(format!("ytm-decode-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("fake_ext.opus");

        let num_samples: u32 = 4800; // 0.1s stereo
        let data_bytes = num_samples * 2 * 2;
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&2u16.to_le_bytes()); // stereo
        wav.extend_from_slice(&48_000u32.to_le_bytes());
        wav.extend_from_slice(&(48_000u32 * 4).to_le_bytes());
        wav.extend_from_slice(&4u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_bytes.to_le_bytes());
        wav.resize(wav.len() + data_bytes as usize, 0);
        std::fs::write(&path, &wav).unwrap();

        let track = DecodedTrack::open(1, AudioSourceSpec::LocalFile(path), 48_000, None)
            .expect("magic-byte probing should ignore .opus extension");
        assert_eq!(track.gen_id, 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn normalizer_never_pumps_vocals_when_heavy_bass_hits() {
        // Simulate 20ms stereo packets: quiet vocal-only packets followed by heavy
        // bass drops and back to quiet vocals. Gain must remain strictly constant
        // across every packet — never ducking vocals or pumping volume up and down.
        for loudness_db in [None, Some(-7.16)] {
            let mut norm = LoudnessNormalizer::new(loudness_db);
            let expected_gain = loudness_db.map(loudness_gain_from_db).unwrap_or(1.0);

            // 10 quiet vocal packets (amplitude 0.08)
            for _ in 0..10 {
                let mut quiet = vec![0.08_f32; 1920];
                norm.process_stereo(&mut quiet, true);
                assert!(
                    (quiet[0] - 0.08 * expected_gain).abs() < 1e-6,
                    "quiet section must keep exact static gain (lufs={loudness_db:?})"
                );
            }

            // 15 heavy bass packets (amplitude 0.85)
            for _ in 0..15 {
                let mut bass = vec![0.85_f32; 1920];
                norm.process_stereo(&mut bass, true);
                assert!(
                    (bass[1919] - soft_limit(0.85 * expected_gain)).abs() < 1e-6,
                    "heavy bass must not dynamically duck gain (lufs={loudness_db:?})"
                );
            }

            // Return to quiet vocals — must have the exact same gain as before the bass hit!
            let mut vocal_after = vec![0.08_f32; 1920];
            norm.process_stereo(&mut vocal_after, true);
            assert!(
                (vocal_after[0] - 0.08 * expected_gain).abs() < 1e-6,
                "vocals after bass hit must not be ducked or pumped (lufs={loudness_db:?})"
            );
        }
    }

    #[test]
    fn normalizer_disabled_keeps_in_range_peaks_bit_exact() {
        let mut norm = LoudnessNormalizer::new(Some(-7.0));
        let mut samples = vec![0.5, -0.95, 0.99, -1.2, 1.3];
        norm.process_stereo(&mut samples, false);
        assert_eq!(samples[0], 0.5);
        assert_eq!(samples[1], -0.95);
        assert_eq!(samples[2], 0.99);
        assert_eq!(samples[3], -1.0);
        assert_eq!(samples[4], 1.0);
    }

    #[test]
    fn normalizer_ramps_smoothly_when_toggled_mid_track() {
        let mut norm = LoudnessNormalizer::new(Some(-8.0));
        let gain_on = loudness_gain_from_db(-8.0);
        let mut pkt1 = vec![0.4_f32; 1920];
        norm.process_stereo(&mut pkt1, true);
        assert!((pkt1[0] - 0.4 * gain_on).abs() < 1e-6);

        // Toggle normalization OFF mid-track: first sample starts near `gain_on`
        // rather than clicking straight to 1.0, and settles to 1.0 over several packets.
        let mut pkt2 = vec![0.4_f32; 1920];
        norm.process_stereo(&mut pkt2, false);
        assert!(
            pkt2[0] < 0.4 * 0.95,
            "first frame must ramp instead of hard-stepping"
        );
        assert!(pkt2[1918] > pkt2[0], "gain must ramp upward toward unity");
        assert_eq!(
            pkt2[100], pkt2[101],
            "L/R stereo pair must share identical ramp gain"
        );

        for _ in 0..10 {
            let mut pkt = vec![0.4_f32; 1920];
            norm.process_stereo(&mut pkt, false);
        }
        let mut settled = vec![0.4_f32; 64];
        norm.process_stereo(&mut settled, false);
        assert!(
            (settled[0] - 0.4).abs() < 1e-4,
            "must settle cleanly to unity"
        );
    }

    #[test]
    fn replaygain_and_r128_tag_parsers_convert_to_absolute_lufs() {
        assert!((parse_replaygain_lufs("-6.24 dB").unwrap() - (-11.76)).abs() < 1e-4);
        assert!((parse_replaygain_lufs("+2.5dB").unwrap() - (-20.5)).abs() < 1e-4);
        assert!(parse_replaygain_lufs("not-a-number").is_none());

        assert!((parse_r128_track_lufs("-2560").unwrap() - (-13.0)).abs() < 1e-4);
        assert!((parse_r128_track_lufs("0").unwrap() - (-23.0)).abs() < 1e-4);
        assert!(parse_r128_track_lufs("abc").is_none());
    }

    #[test]
    fn resampler_interpolates_continuously_across_packet_boundaries() {
        // A linear ramp resampled in one continuous chunk must match the same ramp
        // split across multiple packets, with zero flat-hold discontinuity at boundaries.
        let total_frames = 200usize;
        let ramp: Vec<f32> = (0..total_frames)
            .flat_map(|i| {
                let v = i as f32 / total_frames as f32;
                [v, -v]
            })
            .collect();

        let mut single = LinearResampler::new(44_100, 48_000);
        let mut out_single = Vec::new();
        single.resample_stereo(&ramp, &mut out_single);

        let mut chunked = LinearResampler::new(44_100, 48_000);
        let mut out_chunked = Vec::new();
        let mut tmp = Vec::new();
        for chunk in ramp.chunks(40) {
            chunked.resample_stereo(chunk, &mut tmp);
            out_chunked.extend_from_slice(&tmp);
        }

        assert_eq!(out_single.len(), out_chunked.len());
        for (i, (a, b)) in out_single.iter().zip(out_chunked.iter()).enumerate() {
            assert!(
                (a - b).abs() < 1e-5,
                "sample {i} diverged across packet boundary: single={a} vs chunked={b}"
            );
        }
    }
}
