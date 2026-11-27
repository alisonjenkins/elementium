//! Turns what the capture sinks deliver into what the transport sends: Opus for the
//! microphone, VP8 for the camera, written to the session's [`MediaWriter`].
//!
//! Decided overnight, review: one worker thread per track, fed by a bounded queue that drops
//! its oldest item when full. A capture callback must never wait on an encoder, and a stale
//! frame is worth less than a fresh one, so under overload the newest media wins and the loss
//! is counted (and logged on the first drop and every 100th).
//!
//! Decided overnight, review: the pipeline outlives the media session. The writer is bound
//! late and re-bound by the call loop, so frames captured before the join (or during a
//! reconnect) are skipped and counted instead of queued, and nothing here holds a transport.
//!
//! Decided overnight, review: the microphone is sent as mono 48 kHz in 20 ms Opus frames, the
//! camera as VP8 at its own size, shrunk to fit 1280x720 and with a keyframe every 3 s. A
//! receiver's picture-loss request is not wired to the encoder yet, so a late joiner waits up
//! to one interval for a picture.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use elementium_codec::{
    EncoderConfig, NegotiatedEncoder, OpusEncoder, OpusEncoderConfig, VideoCodec, VideoEncoder,
    rgba_to_i420, scale_i420, scaled_dimensions,
};
use elementium_media::audio_capture::downmix_to_mono;
use elementium_media::audio_playback::resample_interleaved;
use elementium_platform::CodecImpl;
use elementium_platform::call_media::{
    AudioTrackSource, MediaWriter, OutboundAudioStats, OutboundVideoStats, TrackKind,
    TransportStats, VideoTrackSource,
};
use elementium_platform::capture::{AudioFrameSink, VideoFrameSink};
use elementium_types::{AudioFrame, PlaintextMedia, VideoFrame};

use super::controls::MediaTap;

/// Opus is fed 48 kHz mono, whatever the device runs at.
const OPUS_RATE: u32 = 48_000;
/// 20 ms at [`OPUS_RATE`]: the frame size the SFU and browsers expect.
const OPUS_FRAME_SAMPLES: usize = 960;
/// One second of 20 ms frames. Enough to ride out a scheduling hiccup, short enough that a
/// stuck encoder never plays out stale speech.
const AUDIO_QUEUE: usize = 50;
/// Raw frames are large (about 8 MB at 1080p), so only a few are kept.
const VIDEO_QUEUE: usize = 4;
/// How often a keyframe is forced while picture-loss requests are not wired.
const KEYFRAME_INTERVAL: Duration = Duration::from_secs(3);
/// A drop or failure is logged the first time and then once per this many.
const LOG_EVERY: u64 = 100;

/// How one video track is encoded.
#[derive(Clone, Copy)]
struct VideoProfile {
    /// Names the track in logs.
    label: &'static str,
    track: TrackKind,
    /// Larger pictures are scaled down to fit.
    max_size: (u32, u32),
    bitrate_kbps: u32,
    max_framerate: u32,
}

const CAMERA_VIDEO: VideoProfile = VideoProfile {
    label: "camera",
    track: TrackKind::Camera,
    max_size: (1280, 720),
    bitrate_kbps: 1_500,
    max_framerate: 30,
};

/// How one audio track is encoded.
#[derive(Clone, Copy)]
struct AudioProfile {
    /// Names the track in logs.
    label: &'static str,
    track: TrackKind,
}

const MICROPHONE_AUDIO: AudioProfile = AudioProfile {
    label: "microphone",
    track: TrackKind::Microphone,
};

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn bump(counter: &AtomicU64) -> u64 {
    counter.fetch_add(1, Ordering::Relaxed).saturating_add(1)
}

const fn logs(count: u64) -> bool {
    count == 1 || count.is_multiple_of(LOG_EVERY)
}

struct Queue<T> {
    items: VecDeque<T>,
    closed: bool,
}

/// A bounded queue whose producer never waits: when it is full the oldest item is discarded.
pub struct DropOldest<T> {
    state: Mutex<Queue<T>>,
    ready: Condvar,
    capacity: usize,
    dropped: AtomicU64,
}

impl<T> DropOldest<T> {
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            state: Mutex::new(Queue {
                items: VecDeque::new(),
                closed: false,
            }),
            ready: Condvar::new(),
            capacity: capacity.max(1),
            dropped: AtomicU64::new(0),
        }
    }

    /// Adds `item`. Returns the running total of dropped items when this displaced the oldest
    /// one, `None` otherwise (including after [`Self::close`]).
    pub fn push(&self, item: T) -> Option<u64> {
        let mut state = lock(&self.state);
        if state.closed {
            return None;
        }
        let displaced = state.items.len() >= self.capacity && state.items.pop_front().is_some();
        state.items.push_back(item);
        drop(state);
        self.ready.notify_one();
        displaced.then(|| bump(&self.dropped))
    }

    /// The oldest item, waiting for one. `None` once the queue is closed.
    pub fn pop(&self) -> Option<T> {
        let mut state = lock(&self.state);
        loop {
            if state.closed {
                return None;
            }
            if let Some(item) = state.items.pop_front() {
                return Some(item);
            }
            state = self
                .ready
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Discards what is queued and wakes the consumer with `None`.
    pub fn close(&self) {
        let mut state = lock(&self.state);
        state.closed = true;
        state.items.clear();
        drop(state);
        self.ready.notify_all();
    }

    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

/// What one track's worker has done, read without stopping it.
#[derive(Default)]
struct TrackCounters {
    captured: AtomicU64,
    encoded: AtomicU64,
    keyframes: AtomicU64,
    bytes: AtomicU64,
    encode_failures: AtomicU64,
    write_failures: AtomicU64,
    /// Captured while no transport was bound, so never encoded.
    skipped_unbound: AtomicU64,
    first_encoded: OnceLock<Instant>,
}

impl TrackCounters {
    fn record_encoded(&self, bytes: usize, keyframe: bool) {
        self.first_encoded.get_or_init(Instant::now);
        bump(&self.encoded);
        self.bytes
            .fetch_add(u64::try_from(bytes).unwrap_or(u64::MAX), Ordering::Relaxed);
        if keyframe {
            bump(&self.keyframes);
        }
    }

    /// Average (kbit/s, frames/s) since the first frame was encoded.
    fn rates(&self) -> (u32, f32) {
        let Some(first) = self.first_encoded.get() else {
            return (0, 0.0);
        };
        let elapsed = first.elapsed();
        let millis = u64::try_from(elapsed.as_millis())
            .unwrap_or(u64::MAX)
            .max(1);
        // bits per millisecond is kbit/s
        let kbps = self
            .bytes
            .load(Ordering::Relaxed)
            .saturating_mul(8)
            .checked_div(millis)
            .unwrap_or(0);
        let frames =
            f32::from(u16::try_from(self.encoded.load(Ordering::Relaxed)).unwrap_or(u16::MAX));
        let seconds = elapsed.as_secs_f32().max(0.001);
        (u32::try_from(kbps).unwrap_or(u32::MAX), frames / seconds)
    }
}

struct Shared {
    writer: Mutex<Option<Arc<dyn MediaWriter>>>,
    audio: TrackCounters,
    video: TrackCounters,
}

impl Shared {
    fn writer(&self) -> Option<Arc<dyn MediaWriter>> {
        lock(&self.writer).clone()
    }

    fn write(&self, counters: &TrackCounters, track: TrackKind, media: PlaintextMedia) {
        let Some(writer) = self.writer() else {
            bump(&counters.skipped_unbound);
            return;
        };
        if let Err(error) = writer.write(track, media) {
            let failures = bump(&counters.write_failures);
            if logs(failures) {
                tracing::warn!(?track, %error, failures, "an encoded frame did not reach the transport");
            }
        }
    }
}

/// Encodes captured audio to Opus: mono, 48 kHz, 20 ms frames.
struct AudioStage {
    profile: AudioProfile,
    encoder: Option<OpusEncoder>,
    pending: Vec<f32>,
}

struct Encoded<T> {
    packets: Vec<T>,
    failed: u64,
}

impl AudioStage {
    const fn new(profile: AudioProfile) -> Self {
        Self {
            profile,
            encoder: None,
            pending: Vec::new(),
        }
    }

    fn push(&mut self, frame: &AudioFrame) -> Encoded<PlaintextMedia> {
        let mut out = Encoded {
            packets: Vec::new(),
            failed: 0,
        };
        if self.encoder.is_none() {
            match OpusEncoder::with_config(OPUS_RATE, 1, OpusEncoderConfig::default()) {
                Ok(encoder) => self.encoder = Some(encoder),
                Err(error) => {
                    tracing::error!(%error, track = self.profile.label, "cannot create the Opus encoder");
                    out.failed = 1;
                    return out;
                }
            }
        }
        let Some(encoder) = self.encoder.as_mut() else {
            return out;
        };
        let mono = downmix_to_mono(&frame.data, frame.channels);
        if frame.sample_rate == OPUS_RATE {
            self.pending.extend_from_slice(&mono);
        } else {
            self.pending
                .extend(resample_interleaved(&mono, 1, frame.sample_rate, OPUS_RATE));
        }
        while self.pending.len() >= OPUS_FRAME_SAMPLES {
            let data: Vec<f32> = self.pending.drain(..OPUS_FRAME_SAMPLES).collect();
            let chunk = AudioFrame {
                sample_rate: OPUS_RATE,
                channels: 1,
                data,
                timestamp_us: frame.timestamp_us,
            };
            match encoder.encode(&chunk) {
                Ok(packet) => out.packets.push(packet),
                Err(error) => {
                    out.failed = out.failed.saturating_add(1);
                    tracing::warn!(%error, "an Opus frame failed to encode");
                }
            }
        }
        out
    }
}

/// Encodes captured pictures to VP8.
struct VideoStage {
    profile: VideoProfile,
    encoder: Option<NegotiatedEncoder>,
    size: (u32, u32),
    last_keyframe: Option<Instant>,
}

/// The size `width`x`height` is sent at: itself, or shrunk to fit `max`.
fn fit(max: (u32, u32), width: u32, height: u32) -> (u32, u32) {
    let ratio = |size: u32, max: u32| {
        f32::from(u16::try_from(size).unwrap_or(u16::MAX))
            / f32::from(u16::try_from(max).unwrap_or(u16::MAX))
    };
    scaled_dimensions(width, height, ratio(width, max.0).max(ratio(height, max.1)))
}

impl VideoStage {
    const fn new(profile: VideoProfile) -> Self {
        Self {
            profile,
            encoder: None,
            size: (0, 0),
            last_keyframe: None,
        }
    }

    fn push(&mut self, frame: &VideoFrame, now: Instant) -> Encoded<(PlaintextMedia, bool)> {
        let mut out = Encoded {
            packets: Vec::new(),
            failed: 0,
        };
        let wanted = usize::try_from(frame.width)
            .unwrap_or(usize::MAX)
            .saturating_mul(usize::try_from(frame.height).unwrap_or(usize::MAX))
            .saturating_mul(4);
        if frame.width == 0 || frame.height == 0 || frame.data.len() < wanted {
            out.failed = 1;
            return out;
        }
        let mut picture = rgba_to_i420(frame.width, frame.height, &frame.data);
        let size = fit(self.profile.max_size, frame.width, frame.height);
        if size != (frame.width, frame.height) {
            let Some(scaled) = scale_i420(&picture, size.0, size.1) else {
                out.failed = 1;
                return out;
            };
            picture = scaled;
        }
        if self.encoder.is_none() || self.size != size {
            let config = EncoderConfig {
                width: size.0,
                height: size.1,
                bitrate_kbps: self.profile.bitrate_kbps,
                max_framerate: self.profile.max_framerate,
            };
            match NegotiatedEncoder::new(VideoCodec::Vp8, config) {
                Ok(encoder) => {
                    tracing::info!(
                        track = self.profile.label,
                        width = size.0,
                        height = size.1,
                        "VP8 encoder started"
                    );
                    self.encoder = Some(encoder);
                    self.size = size;
                    self.last_keyframe = None;
                }
                Err(error) => {
                    tracing::error!(%error, track = self.profile.label, "cannot create the VP8 encoder");
                    self.encoder = None;
                    out.failed = 1;
                    return out;
                }
            }
        }
        let Some(encoder) = self.encoder.as_mut() else {
            return out;
        };
        let due = self
            .last_keyframe
            .is_none_or(|at| now.saturating_duration_since(at) >= KEYFRAME_INTERVAL);
        if due {
            encoder.request_keyframe();
            self.last_keyframe = Some(now);
        }
        match VideoEncoder::encode(encoder, &picture) {
            Ok(frames) => {
                out.packets
                    .extend(frames.into_iter().map(|f| (f.data, f.is_keyframe)));
            }
            Err(error) => {
                out.failed = 1;
                tracing::warn!(%error, "a VP8 frame failed to encode");
            }
        }
        out
    }
}

fn run_audio(queue: &DropOldest<AudioFrame>, shared: &Shared, profile: AudioProfile) {
    let mut stage = AudioStage::new(profile);
    while let Some(frame) = queue.pop() {
        if shared.writer().is_none() {
            bump(&shared.audio.skipped_unbound);
            continue;
        }
        let out = stage.push(&frame);
        shared
            .audio
            .encode_failures
            .fetch_add(out.failed, Ordering::Relaxed);
        for packet in out.packets {
            shared.audio.record_encoded(packet.len(), false);
            shared.write(&shared.audio, stage.profile.track, packet);
        }
    }
}

fn run_video(queue: &DropOldest<VideoFrame>, shared: &Shared, profile: VideoProfile) {
    let mut stage = VideoStage::new(profile);
    while let Some(frame) = queue.pop() {
        if shared.writer().is_none() {
            bump(&shared.video.skipped_unbound);
            continue;
        }
        let out = stage.push(&frame, Instant::now());
        shared
            .video
            .encode_failures
            .fetch_add(out.failed, Ordering::Relaxed);
        for (packet, keyframe) in out.packets {
            shared.video.record_encoded(packet.len(), keyframe);
            shared.write(&shared.video, stage.profile.track, packet);
        }
    }
}

/// One call's encode-and-send pipeline. Give its sinks to the capture controls and its [`MediaTap`]
/// to the same controls; dropping it stops the workers.
pub struct MediaPipeline {
    shared: Arc<Shared>,
    audio: Arc<DropOldest<AudioFrame>>,
    video: Arc<DropOldest<VideoFrame>>,
    workers: Vec<JoinHandle<()>>,
}

impl MediaPipeline {
    /// Starts the workers. They idle until a writer is bound and frames arrive.
    ///
    /// # Errors
    /// The OS refused to start a worker thread.
    pub fn start() -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            writer: Mutex::new(None),
            audio: TrackCounters::default(),
            video: TrackCounters::default(),
        });
        let audio = Arc::new(DropOldest::new(AUDIO_QUEUE));
        let video = Arc::new(DropOldest::new(VIDEO_QUEUE));
        let mut pipeline = Self {
            shared: Arc::clone(&shared),
            audio: Arc::clone(&audio),
            video: Arc::clone(&video),
            workers: Vec::new(),
        };
        let audio_shared = Arc::clone(&shared);
        pipeline.workers.push(
            std::thread::Builder::new()
                .name("call-audio-encode".to_owned())
                .spawn(move || run_audio(&audio, &audio_shared, MICROPHONE_AUDIO))?,
        );
        pipeline.workers.push(
            std::thread::Builder::new()
                .name("call-video-encode".to_owned())
                .spawn(move || run_video(&video, &shared, CAMERA_VIDEO))?,
        );
        Ok(pipeline)
    }

    /// Where the microphone capture delivers frames. Never blocks.
    #[must_use]
    pub fn audio_sink(&self) -> AudioFrameSink {
        let queue = Arc::clone(&self.audio);
        let shared = Arc::clone(&self.shared);
        Arc::new(move |frame| {
            bump(&shared.audio.captured);
            if let Some(dropped) = queue.push(frame)
                && logs(dropped)
            {
                tracing::warn!(dropped, "microphone frames dropped: the encoder is behind");
            }
        })
    }

    /// Where the camera capture delivers frames. Never blocks.
    #[must_use]
    pub fn video_sink(&self) -> VideoFrameSink {
        let queue = Arc::clone(&self.video);
        let shared = Arc::clone(&self.shared);
        Arc::new(move |frame| {
            bump(&shared.video.captured);
            if let Some(dropped) = queue.push(frame)
                && logs(dropped)
            {
                tracing::warn!(dropped, "camera frames dropped: the encoder is behind");
            }
        })
    }
}

impl Drop for MediaPipeline {
    fn drop(&mut self) {
        self.audio.close();
        self.video.close();
        for worker in self.workers.drain(..) {
            if worker.join().is_err() {
                tracing::error!("a media encode worker panicked");
            }
        }
    }
}

impl MediaTap for MediaPipeline {
    fn bind(&self, writer: Option<Arc<dyn MediaWriter>>) {
        let mut slot = lock(&self.shared.writer);
        let same = match (slot.as_ref(), writer.as_ref()) {
            (Some(old), Some(new)) => std::ptr::addr_eq(Arc::as_ptr(old), Arc::as_ptr(new)),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        tracing::info!(bound = writer.is_some(), "media pipeline transport changed");
        *slot = writer;
    }

    fn add_stats(&self, stats: &mut TransportStats) {
        let shared = &self.shared;
        if shared.video.captured.load(Ordering::Relaxed) > 0 {
            let (bitrate_actual_kbps, fps_sent) = shared.video.rates();
            stats.outbound_video.push(OutboundVideoStats {
                track: VideoTrackSource::Camera,
                frames_captured: shared.video.captured.load(Ordering::Relaxed),
                frames_encoded: shared.video.encoded.load(Ordering::Relaxed),
                frames_dropped_pacer: self.video.dropped(),
                keyframes_encoded: shared.video.keyframes.load(Ordering::Relaxed),
                keyframe_requests_received: 0,
                keyframe_requests_answered: 0,
                bitrate_target_kbps: CAMERA_VIDEO.bitrate_kbps,
                bitrate_actual_kbps,
                encrypt_failures: 0,
                write_failures: shared.video.write_failures.load(Ordering::Relaxed),
                encoder_kind: CodecImpl::Software {
                    codec: "vp8".to_owned(),
                },
                fps_sent,
                packet_loss_pct: None,
                rtt_ms: None,
            });
        }
        if shared.audio.captured.load(Ordering::Relaxed) > 0 {
            stats.outbound_audio.push(OutboundAudioStats {
                frames_captured: shared.audio.captured.load(Ordering::Relaxed),
                frames_encoded: shared.audio.encoded.load(Ordering::Relaxed),
                encrypt_failures: 0,
                write_failures: shared.audio.write_failures.load(Ordering::Relaxed),
                source: AudioTrackSource::Microphone,
                audio_scope: None,
                capture_overruns: self.audio.dropped(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_queue_drops_its_oldest_and_counts_it() {
        let queue = DropOldest::new(2);
        assert_eq!(queue.push(1), None);
        assert_eq!(queue.push(2), None);
        assert_eq!(queue.push(3), Some(1), "the first drop is reported as one");
        assert_eq!(queue.push(4), Some(2));
        assert_eq!(queue.dropped(), 2);
        assert_eq!(queue.pop(), Some(3));
        assert_eq!(queue.pop(), Some(4));
    }

    #[test]
    fn closing_wakes_a_waiting_consumer_with_none() {
        let queue = Arc::new(DropOldest::<u8>::new(2));
        let waiting = Arc::clone(&queue);
        let consumer = std::thread::spawn(move || waiting.pop());
        std::thread::sleep(Duration::from_millis(50));
        queue.close();
        assert_eq!(consumer.join().ok(), Some(None));
        assert_eq!(queue.push(1), None, "a closed queue takes nothing");
    }

    #[test]
    fn a_picture_that_fits_is_left_alone_and_a_big_one_is_shrunk_evenly() {
        let max = CAMERA_VIDEO.max_size;
        assert_eq!(fit(max, 320, 240), (320, 240));
        assert_eq!(fit(max, 1280, 720), (1280, 720));
        let (w, h) = fit(max, 1920, 1080);
        assert_eq!((w, h), (1280, 720));
        let (w, h) = fit(max, 3840, 2160);
        assert_eq!((w, h), (1280, 720));
        assert!(w.is_multiple_of(2) && h.is_multiple_of(2));
    }
}
