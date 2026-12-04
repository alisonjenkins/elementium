//! Turns what the capture sinks deliver into what the transport sends, written to the
//! session's [`MediaWriter`].
//!
//! The microphone is Opus. Video is in the codec its track was published with
//! ([`MediaWriter::video_codec`]): H.264 where this machine encodes it in hardware, else VP8.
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
//! camera as VP8 at its own size, shrunk to fit 1280x720 and with a keyframe every 3 s, or
//! sooner when a receiver asks for one.
//!
//! Decided overnight, review: a screen share is two more tracks with their own queues and
//! workers. The picture is VP8 at its native size up to 1920x1080 (larger is shrunk to fit),
//! at the capture's 30 fps. Every picture the capture delivers is encoded; only a full queue
//! (an encoder that cannot keep up) drops one, and counts it. Its audio is Opus, stereo when the capture is
//! stereo (the encoder is rebuilt if the channel count changes) and mono otherwise.
//!
//! Decided overnight, review: share audio in quad, 5.1 or 7.1 is folded to stereo, each
//! speaker kept on its side, assuming `PipeWire`'s default channel order. Any other channel
//! count is folded to mono, since a guessed order could swap the sides. The microphone stays
//! mono.
//!
//! Decided overnight, review: a screen capture delivers a frame only when the screen changes,
//! so a still window gives one picture and a receiver that missed it, or asks for a keyframe,
//! would see nothing. Once the screen has delivered nothing for [`STILL_AFTER`] frame
//! intervals after its last picture, the screen worker encodes that picture again, kept
//! already converted, and then again every [`STILL_EVERY`] intervals (5 a second) while
//! nothing new comes.
//!
//! Decided 2026-12-03: the repeat used to fire one frame interval after the last picture,
//! the same period a moving screen delivers at. Capture arrival jitters by a few ms, so the
//! repeat often fired just before the fresh picture: a duplicate was encoded at full cost
//! and the fresh picture waited behind it. A repeat now needs a silence clearly longer than
//! one interval. A keyframe request on a still screen does not wait for a repeat: the worker
//! still wakes every frame interval and answers one, as a stalled camera does.
//!
//! Decided 2026-11-28 (T173): a camera that stops delivering (a stalled feed) still answers
//! keyframe requests. Its worker wakes once per frame interval while it has a picture and,
//! only when a request is waiting and [`MIN_KEYFRAME_GAP`] allows, encodes the last picture
//! again as a keyframe. Unasked, a stalled camera sends nothing, as before.
//!
//! Decided overnight, review: a video track's announced size is the size its encoder sends.
//! Pictures are shrunk to fit the profile's cap with the aspect ratio kept, and every sent
//! size is even. The worker reports the sent size to the writer before the first packet of
//! that size, and again whenever it changes (a resized window, another monitor); the
//! transport turns that into the SFU's `UpdateVideoTrack`.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use elementium_codec::{
    EncoderConfig, EncoderKind, NegotiatedEncoder, OpusEncoder, OpusEncoderConfig, VideoCodec,
    VideoEncoder, rgba_to_i420, scale_i420, scaled_dimensions,
};
use elementium_media::audio_capture::{downmix_to_mono, downmix_to_stereo};
use elementium_media::audio_playback::resample_interleaved;
use elementium_platform::CodecImpl;
use elementium_platform::call_media::{
    AudioTrackSource, FrameSlot, MediaWriter, OutboundAudioStats, OutboundVideoStats, TrackKind,
    TransportStats, VideoTrackSource,
};
use elementium_platform::capture::{AudioFrameSink, VideoFrameSink};
use elementium_types::{AudioFrame, I420Frame, MjpegFrame, PlaintextMedia, VideoPicture};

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
/// A shared screen is 1080p and arrives faster than it is sent, so keep fewer.
const SCREEN_QUEUE: usize = 2;
/// How often a keyframe is forced with nobody asking: the backstop for a loss the receiver
/// never reports.
const KEYFRAME_INTERVAL: Duration = Duration::from_secs(3);
/// The least time between two keyframes when a receiver is the one asking.
///
/// A 720p camera keyframe at 1.5 Mbit/s is several times the size of a delta frame; a
/// receiver that loses packets re-asks every RTT (tens of ms) until a keyframe lands. One
/// answer per 500 ms is about the SFU's own retry pace, so a lost keyframe is retried
/// quickly but a PLI storm cannot turn the stream into all keyframes. An ask refused by
/// this gap is kept and answered when it ends.
const MIN_KEYFRAME_GAP: Duration = Duration::from_millis(500);
/// A drop or failure is logged the first time and then once per this many.
const LOG_EVERY: u64 = 100;
/// How many frame intervals a repeating track must deliver nothing for, once its last picture
/// is encoded, before that picture is sent again. More than one, with room for arrival
/// jitter: a moving screen delivers every interval, give or take a few ms, and must never be
/// raced by a repeat.
const STILL_AFTER: u32 = 2;
/// How many frame intervals pass between repeats once a track is still: 5 a second at 30 fps.
/// Enough to refine the picture and keep a receiver's stream alive; a keyframe request does
/// not wait for it.
const STILL_EVERY: u32 = 6;
/// The least time between two self-view pictures decoded from a camera's JPEG while the
/// GPU encodes that JPEG itself: 15 a second.
///
/// On that path the CPU decodes nothing for the encoder, so the self-view is the only
/// reason left to decode at all. Every decode it skips is a whole JPEG decode saved, and a
/// self-view at 15 fps looks the same in a small tile.
const PREVIEW_JPEG_GAP: Duration = Duration::from_micros(66_667);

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
    /// Encode the last picture again, at a low rate, while the source delivers nothing: see
    /// [`STILL_AFTER`] and [`STILL_EVERY`].
    repeat_when_still: bool,
}

impl VideoProfile {
    /// The time between two pictures at [`Self::max_framerate`].
    fn frame_interval(&self) -> Duration {
        Duration::from_secs(1)
            .checked_div(self.max_framerate)
            .unwrap_or(Duration::from_secs(1))
    }

    /// When a worker with no transport, looking at `looked`, looks again for one with no new
    /// picture; `None` for a track that waits for its source.
    fn next_look(&self, looked: Instant) -> Option<Instant> {
        if !self.repeat_when_still {
            return None;
        }
        looked.checked_add(self.frame_interval())
    }

    /// When the last picture is sent again if no new one comes, `intervals` frame intervals
    /// after `from`; `None` for a track that does not repeat.
    fn repeat_after(&self, from: Instant, intervals: u32) -> Option<Instant> {
        if !self.repeat_when_still {
            return None;
        }
        from.checked_add(self.frame_interval().saturating_mul(intervals))
    }

    /// When the worker next looks for a keyframe request with no new picture, so a source
    /// that has stopped still answers one. `None` while there is no picture to send.
    fn next_wake(&self, sent: Instant, has_picture: bool) -> Option<Instant> {
        if self.repeat_when_still || has_picture {
            sent.checked_add(self.frame_interval())
        } else {
            None
        }
    }
}

const CAMERA_VIDEO: VideoProfile = VideoProfile {
    label: "camera",
    track: TrackKind::Camera,
    max_size: (1280, 720),
    bitrate_kbps: 1_500,
    max_framerate: 30,
    repeat_when_still: false,
};

/// The largest size a shared screen is sent at. The capture is told this too, so a monitor
/// far larger is shrunk as it is read rather than converted whole and scaled here.
pub const SCREEN_MAX_SIZE: (u32, u32) = (1920, 1080);

const SCREEN_VIDEO: VideoProfile = VideoProfile {
    label: "screen",
    track: TrackKind::Screen,
    max_size: SCREEN_MAX_SIZE,
    bitrate_kbps: 2_500,
    // The capture's own rate. Every picture it delivers is encoded; only a full queue drops.
    max_framerate: 30,
    // A screencast sends a frame only when something on screen changes, so a still window
    // gives one picture. Repeating it at a low rate gives a receiver that missed it a picture;
    // one that asks for a keyframe gets it within one frame interval.
    repeat_when_still: true,
};

/// How one audio track is encoded.
#[derive(Clone, Copy)]
struct AudioProfile {
    /// Names the track in logs.
    label: &'static str,
    track: TrackKind,
    /// Send stereo when the capture is stereo or a surround layout with a known channel order
    /// (quad, 5.1, 7.1), folded to two channels; otherwise fold to mono.
    stereo: bool,
}

const MICROPHONE_AUDIO: AudioProfile = AudioProfile {
    label: "microphone",
    track: TrackKind::Microphone,
    stereo: false,
};

const SCREEN_AUDIO: AudioProfile = AudioProfile {
    label: "screen audio",
    track: TrackKind::ScreenAudio,
    stereo: true,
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
    flushed: bool,
}

/// What [`DropOldest::pop_within`] got.
#[derive(Debug, PartialEq, Eq)]
pub enum Popped<T> {
    Item(T),
    /// Nothing arrived in time.
    Idle,
    /// [`DropOldest::flush`] ran since the last pop: what came before is stale.
    Flushed,
    /// The queue was closed.
    Closed,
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
                flushed: false,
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

    /// The oldest item, waiting at most `timeout` for one.
    pub fn pop_within(&self, timeout: Duration) -> Popped<T> {
        let deadline = Instant::now().checked_add(timeout);
        let mut state = lock(&self.state);
        loop {
            if state.closed {
                return Popped::Closed;
            }
            if std::mem::take(&mut state.flushed) {
                return Popped::Flushed;
            }
            if let Some(item) = state.items.pop_front() {
                return Popped::Item(item);
            }
            let left = deadline.map_or(timeout, |at| at.saturating_duration_since(Instant::now()));
            if left.is_zero() {
                return Popped::Idle;
            }
            state = self
                .ready
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Discards what is queued and tells a timed pop, once, that the source ended.
    pub fn flush(&self) {
        let mut state = lock(&self.state);
        state.items.clear();
        state.flushed = true;
        drop(state);
        self.ready.notify_all();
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
    /// Keyframe requests a receiver sent, and those a keyframe answered.
    keyframe_asks: AtomicU64,
    keyframe_answers: AtomicU64,
    first_encoded: OnceLock<Instant>,
    /// What the video encoder is, once one has started.
    encoder_kind: Mutex<Option<EncoderKind>>,
    /// Pictures the capture handed over, and frames sent, over the last second.
    capture_rate: RateMeter,
    send_rate: RateMeter,
}

/// How long a rate is measured over before it is reported.
const RATE_WINDOW: Duration = Duration::from_secs(1);

/// Events per second over the last whole window. A source that stops reads 0 once a window
/// has passed without it, rather than keeping the rate it last had.
#[derive(Default)]
struct RateMeter(Mutex<RateWindow>);

#[derive(Default)]
struct RateWindow {
    start: Option<Instant>,
    count: u32,
    last: f32,
}

impl RateWindow {
    /// The rate of the open window, once it is a whole window long.
    fn closed_rate(&self, now: Instant) -> Option<f32> {
        let elapsed = now.saturating_duration_since(self.start?);
        (elapsed >= RATE_WINDOW).then(|| {
            f32::from(u16::try_from(self.count).unwrap_or(u16::MAX)) / elapsed.as_secs_f32()
        })
    }
}

impl RateMeter {
    fn tick(&self, now: Instant) {
        let mut window = lock(&self.0);
        if let Some(rate) = window.closed_rate(now) {
            *window = RateWindow {
                start: Some(now),
                count: 0,
                last: rate,
            };
        }
        window.start.get_or_insert(now);
        window.count = window.count.saturating_add(1);
    }

    fn rate(&self, now: Instant) -> f32 {
        let window = lock(&self.0);
        window.closed_rate(now).unwrap_or(window.last)
    }
}

impl TrackCounters {
    fn record_encoded(&self, bytes: usize, keyframe: bool) {
        self.first_encoded.get_or_init(Instant::now);
        self.send_rate.tick(Instant::now());
        bump(&self.encoded);
        self.bytes
            .fetch_add(u64::try_from(bytes).unwrap_or(u64::MAX), Ordering::Relaxed);
        if keyframe {
            bump(&self.keyframes);
        }
    }

    /// Average kbit/s since the first frame was encoded.
    fn kbps(&self) -> u32 {
        let Some(first) = self.first_encoded.get() else {
            return 0;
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
        u32::try_from(kbps).unwrap_or(u32::MAX)
    }
}

struct Shared {
    writer: Mutex<Option<Arc<dyn MediaWriter>>>,
    audio: TrackCounters,
    video: TrackCounters,
    screen: TrackCounters,
    screen_audio: TrackCounters,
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

/// Encodes captured audio to Opus: 48 kHz, 20 ms frames, mono or (when the profile allows and
/// the capture is stereo or known surround) stereo.
struct AudioStage {
    profile: AudioProfile,
    encoder: Option<OpusEncoder>,
    /// Channels of `encoder` and of `pending`.
    channels: u16,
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
            channels: 1,
            pending: Vec::new(),
        }
    }

    fn push(&mut self, frame: &AudioFrame) -> Encoded<PlaintextMedia> {
        let mut out = Encoded {
            packets: Vec::new(),
            failed: 0,
        };
        let stereo = self
            .profile
            .stereo
            .then(|| downmix_to_stereo(&frame.data, frame.channels))
            .flatten();
        let channels = if stereo.is_some() { 2 } else { 1 };
        if self.encoder.is_none() || self.channels != channels {
            self.pending.clear();
            match OpusEncoder::with_config(OPUS_RATE, channels, OpusEncoderConfig::default()) {
                Ok(encoder) => {
                    self.encoder = Some(encoder);
                    self.channels = channels;
                }
                Err(error) => {
                    self.encoder = None;
                    tracing::error!(%error, track = self.profile.label, "cannot create the Opus encoder");
                    out.failed = 1;
                    return out;
                }
            }
        }
        let Some(encoder) = self.encoder.as_mut() else {
            return out;
        };
        let samples = stereo.unwrap_or_else(|| downmix_to_mono(&frame.data, frame.channels));
        if frame.sample_rate == OPUS_RATE {
            self.pending.extend_from_slice(&samples);
        } else {
            self.pending.extend(resample_interleaved(
                &samples,
                channels,
                frame.sample_rate,
                OPUS_RATE,
            ));
        }
        let per_frame = OPUS_FRAME_SAMPLES.saturating_mul(usize::from(channels));
        while self.pending.len() >= per_frame {
            let data: Vec<f32> = self.pending.drain(..per_frame).collect();
            let chunk = AudioFrame {
                sample_rate: OPUS_RATE,
                channels,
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

/// Encodes captured pictures in the track's codec.
struct VideoStage {
    profile: VideoProfile,
    /// What the encoder must produce: the codec the track was published with.
    codec: VideoCodec,
    encoder: Option<NegotiatedEncoder>,
    size: (u32, u32),
    /// The last picture, ready for the encoder, kept so a repeat skips the conversion.
    picture: Option<Staged>,
    /// When the self-view last got a picture decoded from a JPEG (see [`PREVIEW_JPEG_GAP`]).
    jpeg_preview_at: Option<Instant>,
    /// GPU JPEG encodes that failed, for logging the first and every [`LOG_EVERY`]th.
    jpeg_failures: u64,
    last_keyframe: Option<Instant>,
    /// A receiver asked for a keyframe and none has gone out since.
    keyframe_pending: bool,
    keyframe_asks: u64,
    keyframe_answers: u64,
}

/// A picture as the encoder takes it.
enum Staged {
    /// Pixels, at the size the track sends.
    Planar(I420Frame),
    /// A camera's JPEG, which the encoder decodes, converts and scales on the GPU. Only
    /// kept while it does; the first JPEG it cannot take is decoded here and kept as
    /// [`Staged::Planar`].
    Jpeg(MjpegFrame),
}

/// A camera JPEG as pixels at `size`: decoded on the CPU, then scaled if the JPEG is larger.
/// `None` when the JPEG is corrupt.
fn decode_to_fit(jpeg: &MjpegFrame, size: (u32, u32)) -> Option<I420Frame> {
    let decoded = elementium_media::pipewire_capture::decode_mjpeg_to_i420(jpeg.bytes())?;
    if (decoded.width(), decoded.height()) == size {
        Some(decoded)
    } else {
        scale_i420(&decoded, size.0, size.1)
    }
}

/// Whether the self-view should get a picture decoded from a JPEG now. Never while nobody can
/// see it, and at most once per [`PREVIEW_JPEG_GAP`]. Records the answer.
fn jpeg_preview_due(last: &mut Option<Instant>, now: Instant, watched: bool) -> bool {
    if !watched {
        return false;
    }
    if last.is_some_and(|at| now.saturating_duration_since(at) < PREVIEW_JPEG_GAP) {
        return false;
    }
    *last = Some(now);
    true
}

/// Puts a picture in the self-view slot. A JPEG is decoded first, paced by
/// [`jpeg_preview_due`]: the tile draws pixels, never compressed bytes.
fn show(preview: &FrameSlot, picture: VideoPicture, last_jpeg: &mut Option<Instant>, now: Instant) {
    match picture {
        VideoPicture::Mjpeg(jpeg) => {
            if !jpeg_preview_due(last_jpeg, now, preview.is_watched()) {
                return;
            }
            if let Some(pixels) =
                elementium_media::pipewire_capture::decode_mjpeg_to_i420(jpeg.bytes())
            {
                preview.put(pixels);
            }
        }
        other => preview.put(other),
    }
}

/// The size `width`x`height` is sent at: itself, or shrunk to fit `max`, keeping the aspect
/// ratio, and in both cases even (encoders subsample chroma by two, and a receiver sees the
/// size the encoder was given).
fn fit(max: (u32, u32), width: u32, height: u32) -> (u32, u32) {
    let ratio = |size: u32, max: u32| {
        f32::from(u16::try_from(size).unwrap_or(u16::MAX))
            / f32::from(u16::try_from(max).unwrap_or(u16::MAX))
    };
    let (width, height) =
        scaled_dimensions(width, height, ratio(width, max.0).max(ratio(height, max.1)));
    (width.max(2) & !1, height.max(2) & !1)
}

impl VideoStage {
    /// Encode in `codec` from the next picture on. A change drops the encoder, so the next
    /// picture starts one in the new codec, with a keyframe.
    fn use_codec(&mut self, codec: VideoCodec) {
        if self.codec != codec {
            self.codec = codec;
            self.encoder = None;
        }
    }

    fn encoder_kind(&self) -> Option<EncoderKind> {
        self.encoder.as_ref().map(NegotiatedEncoder::kind)
    }

    const fn new(profile: VideoProfile) -> Self {
        Self {
            profile,
            codec: VideoCodec::Vp8,
            encoder: None,
            size: (0, 0),
            picture: None,
            jpeg_preview_at: None,
            jpeg_failures: 0,
            last_keyframe: None,
            keyframe_pending: false,
            keyframe_asks: 0,
            keyframe_answers: 0,
        }
    }

    fn note_ask(&mut self, asked: bool) {
        if asked {
            self.keyframe_pending = true;
            self.keyframe_asks = self.keyframe_asks.saturating_add(1);
            tracing::debug!(
                track = self.profile.label,
                asks = self.keyframe_asks,
                "a receiver asked for a keyframe"
            );
        }
    }

    /// Whether the picture at `now` must be a keyframe: the timer is due, or a receiver asked
    /// and [`MIN_KEYFRAME_GAP`] has passed. Records the answer.
    fn keyframe_wanted(&mut self, now: Instant) -> bool {
        let due = self.keyframe_gap_passed(now, KEYFRAME_INTERVAL);
        let forced = self.keyframe_answerable(now);
        if !(due || forced) {
            return false;
        }
        self.last_keyframe = Some(now);
        if self.keyframe_pending {
            self.keyframe_pending = false;
            self.keyframe_answers = self.keyframe_answers.saturating_add(1);
            tracing::info!(
                track = self.profile.label,
                forced,
                asks = self.keyframe_asks,
                answered = self.keyframe_answers,
                "a receiver's keyframe request was honoured"
            );
        }
        true
    }

    fn keyframe_gap_passed(&self, now: Instant, gap: Duration) -> bool {
        self.last_keyframe
            .is_none_or(|at| now.saturating_duration_since(at) >= gap)
    }

    /// A receiver is waiting and [`MIN_KEYFRAME_GAP`] allows answering it now.
    fn keyframe_answerable(&self, now: Instant) -> bool {
        self.keyframe_pending && self.keyframe_gap_passed(now, MIN_KEYFRAME_GAP)
    }

    /// `asked`: a receiver wants a keyframe since the last picture. Recorded even when this
    /// picture fails, so the ask is answered by the next one.
    ///
    /// An I420 picture is encoded as captured, scaled first only when it is larger than the
    /// track sends; an RGBA one is converted once. The captured picture goes on to `preview`
    /// as soon as the encoder no longer needs it, before the encode: the self-view gets the
    /// captured buffer itself rather than a copy, and does not wait for the encoder. Only an
    /// I420 picture sent at its own size is both kept for repeats and shown, so that one is
    /// copied (planes only, no colour conversion).
    fn push(
        &mut self,
        frame: VideoPicture,
        now: Instant,
        asked: bool,
        preview: Option<&FrameSlot>,
    ) -> Encoded<(PlaintextMedia, bool)> {
        let release = |frame: VideoPicture| {
            if let Some(preview) = preview {
                preview.put(frame);
            }
        };
        self.note_ask(asked);
        let mut out = Encoded {
            packets: Vec::new(),
            failed: 0,
        };
        let captured = (frame.width(), frame.height());
        if captured.0 == 0 || captured.1 == 0 {
            out.failed = 1;
            release(frame);
            return out;
        }
        let size = fit(self.profile.max_size, captured.0, captured.1);
        self.picture = None;
        let picture = match frame {
            VideoPicture::Mjpeg(jpeg) => return self.push_jpeg(jpeg, size, now, preview, out),
            VideoPicture::Rgba(frame) => {
                let wanted = usize::try_from(frame.width)
                    .unwrap_or(usize::MAX)
                    .saturating_mul(usize::try_from(frame.height).unwrap_or(usize::MAX))
                    .saturating_mul(4);
                if frame.data.len() < wanted {
                    out.failed = 1;
                    release(VideoPicture::Rgba(frame));
                    return out;
                }
                let converted = rgba_to_i420(frame.width, frame.height, &frame.data);
                release(VideoPicture::Rgba(frame));
                if size == captured {
                    Some(converted)
                } else {
                    scale_i420(&converted, size.0, size.1)
                }
            }
            VideoPicture::I420(frame) if size == captured => {
                release(VideoPicture::I420(frame.clone()));
                Some(frame)
            }
            VideoPicture::I420(frame) => {
                let scaled = scale_i420(&frame, size.0, size.1);
                release(VideoPicture::I420(frame));
                scaled
            }
        };
        let Some(picture) = picture else {
            out.failed = 1;
            return out;
        };
        if !self.ensure_encoder(size) {
            out.failed = 1;
            return out;
        }
        self.picture = Some(Staged::Planar(picture));
        self.encode_last(now, out)
    }

    /// A camera's JPEG: handed to the encoder compressed, so a GPU with a JPEG decoder
    /// decodes, converts, scales and encodes it without the picture ever being pixels in
    /// ordinary memory. Where the encoder cannot (VP8, software H.264, no JPEG block), it is
    /// decoded here once, scaled, and the self-view gets those pixels.
    ///
    /// On the GPU path the self-view is the only thing that needs pixels, so it is decoded
    /// for that alone, only while someone can see it, and at most 15 times a second.
    fn push_jpeg(
        &mut self,
        jpeg: MjpegFrame,
        size: (u32, u32),
        now: Instant,
        preview: Option<&FrameSlot>,
        mut out: Encoded<(PlaintextMedia, bool)>,
    ) -> Encoded<(PlaintextMedia, bool)> {
        if !self.ensure_encoder(size) {
            out.failed = 1;
            if let Some(preview) = preview {
                show(preview, VideoPicture::Mjpeg(jpeg), &mut self.jpeg_preview_at, now);
            }
            return out;
        }
        self.picture = Some(Staged::Jpeg(jpeg));
        let out = self.encode_last(now, out);
        if let Some(preview) = preview {
            match &self.picture {
                // Decoded here because the encoder could not take it: show those pixels
                // rather than decode the JPEG a second time.
                Some(Staged::Planar(pixels)) => preview.put(pixels.clone()),
                Some(Staged::Jpeg(jpeg)) => show(
                    preview,
                    VideoPicture::Mjpeg(jpeg.clone()),
                    &mut self.jpeg_preview_at,
                    now,
                ),
                None => {}
            }
        }
        out
    }

    /// Starts an encoder for `size` unless one already runs at that size. `false` when one
    /// cannot be made.
    fn ensure_encoder(&mut self, size: (u32, u32)) -> bool {
        if self.encoder.is_some() && self.size == size {
            return true;
        }
        let config = EncoderConfig {
            width: size.0,
            height: size.1,
            bitrate_kbps: self.profile.bitrate_kbps,
            max_framerate: self.profile.max_framerate,
        };
        match NegotiatedEncoder::new(self.codec, config) {
            Ok(encoder) => {
                tracing::info!(
                    track = self.profile.label,
                    width = size.0,
                    height = size.1,
                    codec = self.codec.sdp_name(),
                    encoder = %encoder.kind(),
                    "video encoder started"
                );
                self.encoder = Some(encoder);
                self.size = size;
                self.last_keyframe = None;
                true
            }
            Err(error) => {
                tracing::error!(
                    %error,
                    track = self.profile.label,
                    codec = self.codec.sdp_name(),
                    "cannot create the video encoder"
                );
                self.encoder = None;
                false
            }
        }
    }

    /// Encodes the last picture again, as the next frame. Nothing when there is none.
    fn repeat(&mut self, now: Instant, asked: bool) -> Encoded<(PlaintextMedia, bool)> {
        self.note_ask(asked);
        let out = Encoded {
            packets: Vec::new(),
            failed: 0,
        };
        if self.picture.is_none() {
            return out;
        }
        self.encode_last(now, out)
    }

    /// Encodes the last picture again only if that answers a waiting keyframe request: what a
    /// stalled camera sends, so a receiver that lost its picture is not left frozen until the
    /// source resumes.
    fn answer(&mut self, now: Instant, asked: bool) -> Encoded<(PlaintextMedia, bool)> {
        self.note_ask(asked);
        if !self.keyframe_answerable(now) {
            return Encoded {
                packets: Vec::new(),
                failed: 0,
            };
        }
        self.repeat(now, false)
    }

    const fn has_picture(&self) -> bool {
        self.picture.is_some()
    }

    /// Drops the last picture, so nothing is repeated until a new one arrives.
    fn forget(&mut self) {
        self.picture = None;
    }

    fn encode_last(
        &mut self,
        now: Instant,
        mut out: Encoded<(PlaintextMedia, bool)>,
    ) -> Encoded<(PlaintextMedia, bool)> {
        let keyframe = self.keyframe_wanted(now);
        let (Some(encoder), Some(picture)) = (self.encoder.as_mut(), self.picture.take()) else {
            return out;
        };
        if keyframe {
            encoder.request_keyframe();
        }
        let (result, kept) = match picture {
            Staged::Planar(pixels) => (VideoEncoder::encode(encoder, &pixels), Staged::Planar(pixels)),
            Staged::Jpeg(jpeg) => match encoder.encode_mjpeg(jpeg.bytes()) {
                Some(Ok(frames)) => (Ok(frames), Staged::Jpeg(jpeg)),
                fallback => {
                    if let Some(Err(error)) = fallback {
                        // The GPU path exists and failed on this frame (a corrupt JPEG, a
                        // driver hiccup). This frame goes through the CPU; the next is tried
                        // on the GPU again.
                        if self.jpeg_failures.is_multiple_of(LOG_EVERY) {
                            tracing::warn!(
                                %error,
                                failures = self.jpeg_failures.saturating_add(1),
                                "a camera JPEG failed on the GPU; decoding it on the CPU"
                            );
                        }
                        self.jpeg_failures = self.jpeg_failures.saturating_add(1);
                    }
                    let Some(pixels) = decode_to_fit(&jpeg, self.size) else {
                        out.failed = 1;
                        return out;
                    };
                    (VideoEncoder::encode(encoder, &pixels), Staged::Planar(pixels))
                }
            },
        };
        self.picture = Some(kept);
        match result {
            Ok(frames) => {
                out.packets
                    .extend(frames.into_iter().map(|f| (f.data, f.is_keyframe)));
            }
            Err(error) => {
                out.failed = 1;
                tracing::warn!(%error, codec = self.codec.sdp_name(), "a video frame failed to encode");
            }
        }
        out
    }
}

/// Which of [`Shared`]'s counters a worker keeps.
type CountersOf = fn(&Shared) -> &TrackCounters;

fn run_audio(
    queue: &DropOldest<AudioFrame>,
    shared: &Shared,
    profile: AudioProfile,
    counters: CountersOf,
) {
    let counters = counters(shared);
    let mut stage = AudioStage::new(profile);
    while let Some(frame) = queue.pop() {
        if shared.writer().is_none() {
            bump(&counters.skipped_unbound);
            continue;
        }
        let out = stage.push(&frame);
        counters
            .encode_failures
            .fetch_add(out.failed, Ordering::Relaxed);
        for packet in out.packets {
            counters.record_encoded(packet.len(), false);
            shared.write(counters, stage.profile.track, packet);
        }
    }
}

/// The codec the app encodes for a track published as `codec`. The transports publish only
/// VP8 and H.264, which are the two the app's encoders make; anything else is VP8.
const fn encodable(codec: elementium_platform::codec::VideoCodec) -> VideoCodec {
    match codec {
        elementium_platform::codec::VideoCodec::H264 => VideoCodec::H264,
        elementium_platform::codec::VideoCodec::Vp8
        | elementium_platform::codec::VideoCodec::Vp9
        | elementium_platform::codec::VideoCodec::Av1 => VideoCodec::Vp8,
    }
}

fn run_video(
    queue: &DropOldest<VideoPicture>,
    shared: &Shared,
    profile: VideoProfile,
    counters: CountersOf,
    preview: Option<&FrameSlot>,
) {
    let counters = counters(shared);
    let mut stage = VideoStage::new(profile);
    // The newest picture not yet given to the encoder: one that came while no transport was
    // bound is sent once one is, rather than lost until the screen next changes.
    let mut unsent: Option<VideoPicture> = None;
    // When the worker next wakes with no new picture, to look for a keyframe request, a due
    // repeat or a transport. `None`: wait for a picture.
    let mut wake_at: Option<Instant> = None;
    // When the last picture is sent again if no new one has come. `None`: never.
    let mut repeat_at: Option<Instant> = None;
    loop {
        let fresh = wake_at.map_or_else(
            || queue.pop().map_or(Popped::Closed, Popped::Item),
            |at| queue.pop_within(at.saturating_duration_since(Instant::now())),
        );
        let mut arrived = false;
        match fresh {
            Popped::Item(frame) => {
                unsent = Some(frame);
                arrived = true;
            }
            Popped::Idle => {}
            Popped::Flushed => {
                unsent = None;
                stage.forget();
                wake_at = None;
                repeat_at = None;
                continue;
            }
            Popped::Closed => break,
        }
        let started = Instant::now();
        let Some(writer) = shared.writer() else {
            if let Some(frame) = unsent.as_ref() {
                bump(&counters.skipped_unbound);
                // Kept to send once a transport is bound, so the self-view gets a copy. Only
                // until then: once bound, the picture itself goes to the preview.
                if arrived && let Some(preview) = preview {
                    show(preview, frame.clone(), &mut stage.jpeg_preview_at, started);
                }
            }
            // Wake on the next picture, or on the next interval to look for a transport.
            wake_at = profile.next_look(started);
            continue;
        };
        stage.use_codec(encodable(writer.video_codec(stage.profile.track)));
        let asked = writer.take_keyframe_request(stage.profile.track);
        let out = match unsent.take() {
            Some(frame) => {
                let out = stage.push(frame, started, asked, preview);
                // Counted from when the picture was done with, not from when it came: a
                // repeat follows a silence, never a slow encode.
                repeat_at = profile.repeat_after(Instant::now(), STILL_AFTER);
                out
            }
            // Only after a silence clearly longer than a frame interval, so a repeat never
            // races a source that is still delivering.
            None if repeat_at.is_some_and(|due| started >= due) => {
                repeat_at = profile.repeat_after(started, STILL_EVERY);
                stage.repeat(started, asked)
            }
            None => stage.answer(started, asked),
        };
        // From when this picture started, so encode time does not slow the rate; never in the
        // past, so a slow encode cannot queue a burst of catch-up wakes.
        wake_at = profile
            .next_wake(started, stage.has_picture())
            .map(|at| at.max(Instant::now()));
        counters
            .encode_failures
            .fetch_add(out.failed, Ordering::Relaxed);
        counters
            .keyframe_asks
            .store(stage.keyframe_asks, Ordering::Relaxed);
        counters
            .keyframe_answers
            .store(stage.keyframe_answers, Ordering::Relaxed);
        if let Some(kind) = stage.encoder_kind() {
            lock(&counters.encoder_kind).replace(kind);
        }
        if !out.packets.is_empty() {
            // Before the first packet of a size, so the far end is told what is coming.
            let (width, height) = stage.size;
            writer.announce_video_size(stage.profile.track, width, height);
        }
        for (packet, keyframe) in out.packets {
            counters.record_encoded(packet.len(), keyframe);
            shared.write(counters, stage.profile.track, packet);
        }
    }
}

/// One call's encode-and-send pipeline. Give its sinks to the capture controls and its [`MediaTap`]
/// to the same controls; dropping it stops the workers.
pub struct MediaPipeline {
    shared: Arc<Shared>,
    audio: Arc<DropOldest<AudioFrame>>,
    video: Arc<DropOldest<VideoPicture>>,
    screen: Arc<DropOldest<VideoPicture>>,
    screen_audio: Arc<DropOldest<AudioFrame>>,
    workers: Vec<JoinHandle<()>>,
}

impl MediaPipeline {
    /// Starts the workers. They idle until a writer is bound and frames arrive.
    ///
    /// # Errors
    /// The OS refused to start a worker thread.
    pub fn start() -> std::io::Result<Self> {
        Self::start_with_previews(None, None)
    }

    /// [`Self::start`], with this user's own camera and screen pictures also left in
    /// `camera` and `screen` for the self-view tiles. Each picture is handed over once the
    /// encoder has converted it, not copied.
    ///
    /// # Errors
    /// As [`Self::start`].
    pub fn start_with_previews(
        camera: Option<FrameSlot>,
        screen: Option<FrameSlot>,
    ) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            writer: Mutex::new(None),
            audio: TrackCounters::default(),
            video: TrackCounters::default(),
            screen: TrackCounters::default(),
            screen_audio: TrackCounters::default(),
        });
        let mut pipeline = Self {
            shared: Arc::clone(&shared),
            audio: Arc::new(DropOldest::new(AUDIO_QUEUE)),
            video: Arc::new(DropOldest::new(VIDEO_QUEUE)),
            screen: Arc::new(DropOldest::new(SCREEN_QUEUE)),
            screen_audio: Arc::new(DropOldest::new(AUDIO_QUEUE)),
            workers: Vec::new(),
        };
        let (audio, video) = (Arc::clone(&pipeline.audio), Arc::clone(&pipeline.video));
        let (screen_queue, screen_audio) = (
            Arc::clone(&pipeline.screen),
            Arc::clone(&pipeline.screen_audio),
        );
        let worker = |name: &str, run: Box<dyn FnOnce() + Send>| {
            std::thread::Builder::new().name(name.to_owned()).spawn(run)
        };
        let audio_shared = Arc::clone(&shared);
        pipeline.workers.push(worker(
            "call-audio-encode",
            Box::new(move || {
                run_audio(&audio, &audio_shared, MICROPHONE_AUDIO, |s| &s.audio);
            }),
        )?);
        let video_shared = Arc::clone(&shared);
        pipeline.workers.push(worker(
            "call-video-encode",
            Box::new(move || {
                run_video(&video, &video_shared, CAMERA_VIDEO, |s| &s.video, camera.as_ref());
            }),
        )?);
        let screen_shared = Arc::clone(&shared);
        pipeline.workers.push(worker(
            "call-screen-encode",
            Box::new(move || {
                let screen_preview = screen.as_ref();
                run_video(&screen_queue, &screen_shared, SCREEN_VIDEO, |s| &s.screen, screen_preview);
            }),
        )?);
        pipeline.workers.push(worker(
            "call-screen-audio-encode",
            Box::new(move || {
                run_audio(&screen_audio, &shared, SCREEN_AUDIO, |s| &s.screen_audio);
            }),
        )?);
        Ok(pipeline)
    }

    /// Where the microphone capture delivers frames. Never blocks.
    #[must_use]
    pub fn audio_sink(&self) -> AudioFrameSink {
        audio_sink(&self.audio, &self.shared, |s| &s.audio, "microphone")
    }

    /// Where the camera capture delivers frames. Never blocks.
    #[must_use]
    pub fn video_sink(&self) -> VideoFrameSink {
        video_sink(&self.video, &self.shared, |s| &s.video, "camera")
    }

    /// Where a screen share's picture is delivered. Never blocks.
    #[must_use]
    pub fn screen_sink(&self) -> VideoFrameSink {
        video_sink(&self.screen, &self.shared, |s| &s.screen, "screen")
    }

    /// Where a screen share's audio is delivered. Never blocks.
    #[must_use]
    pub fn screen_audio_sink(&self) -> AudioFrameSink {
        audio_sink(
            &self.screen_audio,
            &self.shared,
            |s| &s.screen_audio,
            "screen audio",
        )
    }
}

fn audio_sink(
    queue: &Arc<DropOldest<AudioFrame>>,
    shared: &Arc<Shared>,
    counters: CountersOf,
    label: &'static str,
) -> AudioFrameSink {
    let (queue, shared) = (Arc::clone(queue), Arc::clone(shared));
    Arc::new(move |frame| {
        let counted = counters(&shared);
        bump(&counted.captured);
        counted.capture_rate.tick(Instant::now());
        if let Some(dropped) = queue.push(frame)
            && logs(dropped)
        {
            tracing::warn!(
                dropped,
                track = label,
                "audio frames dropped: the encoder is behind"
            );
        }
    })
}

fn video_sink(
    queue: &Arc<DropOldest<VideoPicture>>,
    shared: &Arc<Shared>,
    counters: CountersOf,
    label: &'static str,
) -> VideoFrameSink {
    let (queue, shared) = (Arc::clone(queue), Arc::clone(shared));
    Arc::new(move |frame| {
        let counted = counters(&shared);
        bump(&counted.captured);
        counted.capture_rate.tick(Instant::now());
        if let Some(dropped) = queue.push(frame)
            && logs(dropped)
        {
            tracing::warn!(
                dropped,
                track = label,
                "video frames dropped: the encoder is behind"
            );
        }
    })
}

impl Drop for MediaPipeline {
    fn drop(&mut self) {
        self.audio.close();
        self.video.close();
        self.screen.close();
        self.screen_audio.close();
        for worker in self.workers.drain(..) {
            if worker.join().is_err() {
                tracing::error!("a media encode worker panicked");
            }
        }
    }
}

fn video_stats(
    source: VideoTrackSource,
    profile: VideoProfile,
    counters: &TrackCounters,
    queue: &DropOldest<VideoPicture>,
) -> Option<OutboundVideoStats> {
    if counters.captured.load(Ordering::Relaxed) == 0 {
        return None;
    }
    let now = Instant::now();
    let kind = *lock(&counters.encoder_kind);
    Some(OutboundVideoStats {
        track: source,
        frames_captured: counters.captured.load(Ordering::Relaxed),
        frames_encoded: counters.encoded.load(Ordering::Relaxed),
        frames_dropped_pacer: queue.dropped(),
        keyframes_encoded: counters.keyframes.load(Ordering::Relaxed),
        keyframe_requests_received: counters.keyframe_asks.load(Ordering::Relaxed),
        keyframe_requests_answered: counters.keyframe_answers.load(Ordering::Relaxed),
        bitrate_target_kbps: profile.bitrate_kbps,
        bitrate_actual_kbps: counters.kbps(),
        encrypt_failures: 0,
        write_failures: counters.write_failures.load(Ordering::Relaxed),
        encoder_kind: match kind {
            Some(EncoderKind::Hardware(api)) => CodecImpl::Hardware {
                api: api.to_owned(),
            },
            Some(EncoderKind::Software(codec)) => CodecImpl::Software {
                codec: codec.to_owned(),
            },
            None => CodecImpl::Software {
                codec: "vp8".to_owned(),
            },
        },
        fps_sent: counters.send_rate.rate(now),
        fps_captured: counters.capture_rate.rate(now),
        packet_loss_pct: None,
        rtt_ms: None,
    })
}

fn audio_stats(
    source: AudioTrackSource,
    counters: &TrackCounters,
    queue: &DropOldest<AudioFrame>,
) -> Option<OutboundAudioStats> {
    if counters.captured.load(Ordering::Relaxed) == 0 {
        return None;
    }
    Some(OutboundAudioStats {
        frames_captured: counters.captured.load(Ordering::Relaxed),
        frames_encoded: counters.encoded.load(Ordering::Relaxed),
        encrypt_failures: 0,
        write_failures: counters.write_failures.load(Ordering::Relaxed),
        source,
        audio_scope: None,
        capture_overruns: queue.dropped(),
    })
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

    fn share_ended(&self) {
        self.screen.flush();
    }

    fn add_stats(&self, stats: &mut TransportStats) {
        let shared = &self.shared;
        stats.outbound_video.extend(video_stats(
            VideoTrackSource::Camera,
            CAMERA_VIDEO,
            &shared.video,
            &self.video,
        ));
        stats.outbound_video.extend(video_stats(
            VideoTrackSource::Screen,
            SCREEN_VIDEO,
            &shared.screen,
            &self.screen,
        ));
        stats.outbound_audio.extend(audio_stats(
            AudioTrackSource::Microphone,
            &shared.audio,
            &self.audio,
        ));
        stats.outbound_audio.extend(audio_stats(
            AudioTrackSource::ScreenAudio,
            &shared.screen_audio,
            &self.screen_audio,
        ));
    }
}

#[cfg(test)]
// Panicking on a failed setup or a missing frame is how these tests fail.
#[allow(clippy::unwrap_used)]
mod tests {
    use elementium_types::VideoFrame;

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
    fn a_timed_pop_returns_an_item_idles_when_empty_and_ends_when_closed() {
        let queue = DropOldest::new(2);
        queue.push(7);
        assert_eq!(queue.pop_within(Duration::from_millis(10)), Popped::Item(7));
        let started = Instant::now();
        assert_eq!(queue.pop_within(Duration::from_millis(30)), Popped::Idle);
        assert!(started.elapsed() >= Duration::from_millis(30));
        queue.close();
        assert_eq!(queue.pop_within(Duration::from_secs(5)), Popped::Closed);
    }

    #[test]
    fn a_flush_drops_the_queue_and_is_reported_once() {
        let queue = DropOldest::new(2);
        queue.push(7);
        queue.flush();
        assert_eq!(queue.pop_within(Duration::from_millis(10)), Popped::Flushed);
        assert_eq!(queue.pop_within(Duration::from_millis(10)), Popped::Idle);
        queue.push(8);
        assert_eq!(queue.pop_within(Duration::from_millis(10)), Popped::Item(8));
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

    #[test]
    fn the_sent_size_is_even_and_keeps_the_aspect_ratio() {
        assert_eq!(
            fit(CAMERA_VIDEO.max_size, 641, 361),
            (640, 360),
            "odd, within the cap"
        );
        assert_eq!(fit(SCREEN_VIDEO.max_size, 1, 1), (2, 2));
        for (cap, width, height) in [
            (SCREEN_VIDEO.max_size, 2560, 1440),
            (SCREEN_VIDEO.max_size, 3440, 1440),
            (SCREEN_VIDEO.max_size, 1440, 3440),
            (SCREEN_VIDEO.max_size, 5120, 2880),
            (CAMERA_VIDEO.max_size, 2000, 1500),
        ] {
            let (w, h) = fit(cap, width, height);
            assert!(
                w <= cap.0 && h <= cap.1,
                "{width}x{height} -> {w}x{h} exceeds {cap:?}"
            );
            assert!(w.is_multiple_of(2) && h.is_multiple_of(2), "{w}x{h} is odd");
            let before = f64::from(width) / f64::from(height);
            let after = f64::from(w) / f64::from(h);
            assert!(
                (before - after).abs() / before < 0.01,
                "{width}x{height} -> {w}x{h} changed the aspect ratio"
            );
        }
    }

    #[test]
    fn a_shared_screen_keeps_1080p_and_shrinks_only_beyond_it() {
        let max = SCREEN_VIDEO.max_size;
        assert_eq!(fit(max, 1920, 1080), (1920, 1080));
        assert_eq!(fit(max, 1366, 768), (1366, 768));
        assert_eq!(fit(max, 3840, 2160), (1920, 1080));
    }

    fn picture(width: u32, height: u32) -> VideoFrame {
        VideoFrame {
            width,
            height,
            data: vec![
                0x80;
                usize::try_from(width.saturating_mul(height).saturating_mul(4)).unwrap_or(0)
            ],
            timestamp_us: 0,
        }
    }

    #[test]
    fn every_picture_a_60_fps_capture_delivers_is_sent() {
        for profile in [CAMERA_VIDEO, SCREEN_VIDEO] {
            let mut stage = VideoStage::new(profile);
            let start = Instant::now();
            for frame in 0..10_u64 {
                let at = start + Duration::from_millis(16 * frame);
                let out = stage.push(picture(64, 48).into(), at, false, None);
                assert!(
                    !out.packets.is_empty(),
                    "{}: picture {frame} was not sent",
                    profile.label
                );
            }
        }
    }

    /// Whether the 64x48 picture pushed at `at`, with `asked`, came out a keyframe.
    fn sent_keyframe(stage: &mut VideoStage, at: Instant, asked: bool) -> bool {
        stage
            .push(picture(64, 48).into(), at, asked, None)
            .packets
            .iter()
            .any(|(_, keyframe)| *keyframe)
    }

    #[test]
    fn a_receiver_ask_forces_a_keyframe_before_the_timed_one() {
        for profile in [CAMERA_VIDEO, SCREEN_VIDEO] {
            let start = Instant::now();
            let mut stage = VideoStage::new(profile);
            assert!(sent_keyframe(&mut stage, start, false), "the first picture");
            assert!(
                !sent_keyframe(&mut stage, start + Duration::from_secs(1), false),
                "{}: nothing asked, nothing forced",
                profile.label
            );
            assert!(
                sent_keyframe(&mut stage, start + Duration::from_secs(2), true),
                "{}: an ask is answered at once",
                profile.label
            );
        }
    }

    #[test]
    fn a_storm_of_asks_yields_one_keyframe_per_gap() {
        let start = Instant::now();
        let mut stage = VideoStage::new(CAMERA_VIDEO);
        sent_keyframe(&mut stage, start, false);
        let at = |ms| start + Duration::from_millis(ms);
        assert!(sent_keyframe(&mut stage, at(1_000), true));
        for ms in [1_100, 1_200, 1_300, 1_499] {
            assert!(
                !sent_keyframe(&mut stage, at(ms), true),
                "an ask {ms} ms in is inside the gap"
            );
        }
        assert!(
            sent_keyframe(&mut stage, at(1_500), false),
            "the refused asks are answered once the gap ends"
        );
        assert!(
            !sent_keyframe(&mut stage, at(1_600), false),
            "and only once"
        );
    }

    fn buffer(channels: u16) -> AudioFrame {
        AudioFrame {
            sample_rate: OPUS_RATE,
            channels,
            data: vec![0.1; OPUS_FRAME_SAMPLES * usize::from(channels)],
            timestamp_us: 0,
        }
    }

    #[test]
    fn screen_audio_stays_stereo_and_the_microphone_stays_mono() {
        let mut screen = AudioStage::new(SCREEN_AUDIO);
        assert_eq!(screen.push(&buffer(2)).packets.len(), 1);
        assert_eq!(screen.channels, 2);
        let mut microphone = AudioStage::new(MICROPHONE_AUDIO);
        assert_eq!(microphone.push(&buffer(2)).packets.len(), 1);
        assert_eq!(microphone.channels, 1);
    }

    #[test]
    fn surround_screen_audio_is_sent_as_stereo_and_surround_microphones_as_mono() {
        for channels in [4, 6, 8] {
            let mut screen = AudioStage::new(SCREEN_AUDIO);
            assert_eq!(screen.push(&buffer(channels)).packets.len(), 1);
            assert_eq!(screen.channels, 2, "{channels}-channel share audio");
            let mut microphone = AudioStage::new(MICROPHONE_AUDIO);
            assert_eq!(microphone.push(&buffer(channels)).packets.len(), 1);
            assert_eq!(microphone.channels, 1, "{channels}-channel microphone");
        }
    }

    #[test]
    fn screen_audio_with_an_unknown_channel_order_is_sent_as_mono() {
        let mut screen = AudioStage::new(SCREEN_AUDIO);
        assert_eq!(screen.push(&buffer(3)).packets.len(), 1);
        assert_eq!(screen.channels, 1);
    }

    #[test]
    fn the_screen_audio_encoder_follows_a_change_of_channel_count() {
        let mut stage = AudioStage::new(SCREEN_AUDIO);
        assert_eq!(stage.push(&buffer(2)).packets.len(), 1);
        assert_eq!(stage.push(&buffer(1)).packets.len(), 1);
        assert_eq!(stage.channels, 1);
        assert_eq!(stage.push(&buffer(2)).packets.len(), 1);
        assert_eq!(stage.channels, 2);
    }

    /// Records what a transport would be given: each written frame and each announced size.
    #[derive(Default)]
    struct Recorder {
        written: Mutex<Vec<(TrackKind, Vec<u8>)>>,
        announced: Mutex<Vec<(TrackKind, (u32, u32))>>,
        keyframe_wanted: std::sync::atomic::AtomicBool,
        /// Set: every video track is published as H.264.
        h264: std::sync::atomic::AtomicBool,
    }

    impl MediaWriter for Recorder {
        fn write(
            &self,
            track: TrackKind,
            media: PlaintextMedia,
        ) -> Result<(), elementium_platform::call_media::WriteError> {
            lock(&self.written).push((track, media.as_bytes().to_vec()));
            Ok(())
        }

        fn announce_video_size(&self, track: TrackKind, width: u32, height: u32) {
            lock(&self.announced).push((track, (width, height)));
        }

        fn take_keyframe_request(&self, _track: TrackKind) -> bool {
            self.keyframe_wanted.swap(false, Ordering::Relaxed)
        }

        fn video_codec(&self, _track: TrackKind) -> elementium_platform::codec::VideoCodec {
            if self.h264.load(Ordering::Relaxed) {
                elementium_platform::codec::VideoCodec::H264
            } else {
                elementium_platform::codec::VideoCodec::Vp8
            }
        }
    }

    /// The size a VP8 keyframe says it is: 14 bits each, after the 3-byte tag and start code.
    fn keyframe_size(frame: &[u8]) -> Option<(u32, u32)> {
        let header = frame.get(..10)?;
        (header.get(3..6)? == [0x9d, 0x01, 0x2a]).then_some(())?;
        let field = |at: usize| -> Option<u32> {
            let raw = u16::from_le_bytes(header.get(at..at.checked_add(2)?)?.try_into().ok()?);
            Some(u32::from(raw & 0x3fff))
        };
        Some((field(6)?, field(8)?))
    }

    /// The size announced for `track` equals the size its first encoded picture declares.
    fn announced_equals_encoded(track: TrackKind, sent: (u32, u32), expected: (u32, u32)) {
        let pipeline = MediaPipeline::start().unwrap();
        let recorder = Arc::new(Recorder::default());
        let writer: Arc<dyn MediaWriter> = Arc::<Recorder>::clone(&recorder);
        pipeline.bind(Some(writer));
        let sink = match track {
            TrackKind::Screen => pipeline.screen_sink(),
            _ => pipeline.video_sink(),
        };
        sink(picture(sent.0, sent.1).into());
        let started = Instant::now();
        while lock(&recorder.written).is_empty() && started.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(10));
        }
        let written = lock(&recorder.written).clone();
        let (_, first) = written.first().unwrap();
        assert_eq!(
            keyframe_size(first),
            Some(expected),
            "what the encoder declares"
        );
        assert_eq!(
            lock(&recorder.announced).first(),
            Some(&(track, expected)),
            "what the transport was told, before the first frame"
        );
    }

    /// A pipeline started with a preview slot hands the captured picture itself to the
    /// self-view once the encoder has converted it: the same buffer, not a copy. A copy was a
    /// full RGBA frame per captured frame per local track.
    #[test]
    fn the_preview_gets_the_captured_buffer_itself_once_converted() {
        let preview = FrameSlot::default();
        let pipeline = MediaPipeline::start_with_previews(Some(preview.clone()), None).unwrap();
        let recorder = Arc::new(Recorder::default());
        let writer: Arc<dyn MediaWriter> = Arc::<Recorder>::clone(&recorder);
        pipeline.bind(Some(writer));
        let frame = picture(320, 240);
        let sent = frame.data.as_ptr();
        pipeline.video_sink()(frame.into());
        assert!(wait_for_packets(&recorder, 1), "no first packet");
        let shown = preview
            .take()
            .and_then(|shown| match shown {
                VideoPicture::Rgba(frame) => Some(frame),
                VideoPicture::I420(_) | VideoPicture::Mjpeg(_) => None,
            })
            .unwrap();
        assert_eq!((shown.width, shown.height), (320, 240));
        assert_eq!(shown.data.as_ptr(), sent, "the captured buffer, not a copy");
    }

    /// A camera's JPEG of a flat grey picture, 4:2:2 as most webcams send.
    fn jpeg(width: u32, height: u32) -> MjpegFrame {
        let rgb = vec![0x80_u8; usize::try_from(width.saturating_mul(height).saturating_mul(3)).unwrap()];
        let mut bytes = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 85)
            .encode(&rgb, width, height, image::ExtendedColorType::Rgb8)
            .unwrap();
        MjpegFrame::new(width, height, bytes, 0)
    }

    /// Waits up to 5 s for the self-view's next picture.
    fn next_shown(preview: &FrameSlot) -> Option<VideoPicture> {
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(5) {
            if let Some(shown) = preview.take() {
                return Some(shown);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        None
    }

    /// A camera's JPEG with an encoder that needs pixels (VP8 here) is decoded once, sent at
    /// its own size, and the self-view gets those decoded pixels, never compressed bytes.
    #[test]
    fn a_camera_jpeg_is_decoded_once_when_the_encoder_needs_pixels() {
        let preview = FrameSlot::default();
        let pipeline = MediaPipeline::start_with_previews(Some(preview.clone()), None).unwrap();
        let recorder = Arc::new(Recorder::default());
        let writer: Arc<dyn MediaWriter> = Arc::<Recorder>::clone(&recorder);
        pipeline.bind(Some(writer));
        pipeline.video_sink()(jpeg(640, 480).into());
        assert!(wait_for_packets(&recorder, 1), "no first packet");
        let first = lock(&recorder.written).first().map(|(_, p)| p.clone()).unwrap();
        assert_eq!(keyframe_size(&first), Some((640, 480)));
        let shown = next_shown(&preview);
        assert!(
            matches!(shown, Some(VideoPicture::I420(ref f)) if (f.width(), f.height()) == (640, 480)),
            "the self-view shows decoded pixels: {shown:?}"
        );
    }

    /// A 1080p camera JPEG in a track capped at 720p is decoded and shrunk once; the
    /// receiver and the self-view both get 720p.
    #[test]
    fn a_big_camera_jpeg_is_sent_and_shown_at_the_track_size() {
        let preview = FrameSlot::default();
        let pipeline = MediaPipeline::start_with_previews(Some(preview.clone()), None).unwrap();
        let recorder = Arc::new(Recorder::default());
        let writer: Arc<dyn MediaWriter> = Arc::<Recorder>::clone(&recorder);
        pipeline.bind(Some(writer));
        pipeline.video_sink()(jpeg(1920, 1080).into());
        assert!(wait_for_packets(&recorder, 1), "no first packet");
        assert_eq!(
            lock(&recorder.announced).first().map(|(_, size)| *size),
            Some((1280, 720))
        );
        let shown = next_shown(&preview);
        assert!(
            matches!(shown, Some(VideoPicture::I420(ref f)) if (f.width(), f.height()) == (1280, 720)),
            "{shown:?}"
        );
    }

    /// With no transport bound the self-view still shows the camera, decoded.
    #[test]
    fn a_camera_jpeg_is_shown_decoded_while_no_transport_is_bound() {
        let preview = FrameSlot::default();
        let pipeline = MediaPipeline::start_with_previews(Some(preview.clone()), None).unwrap();
        pipeline.video_sink()(jpeg(64, 48).into());
        let shown = next_shown(&preview);
        assert!(
            matches!(shown, Some(VideoPicture::I420(ref f)) if (f.width(), f.height()) == (64, 48)),
            "{shown:?}"
        );
    }

    /// A corrupt JPEG is a failed frame, not a crash, and the next good one is sent.
    #[test]
    fn a_corrupt_camera_jpeg_is_skipped() {
        let pipeline = MediaPipeline::start().unwrap();
        let recorder = Arc::new(Recorder::default());
        let writer: Arc<dyn MediaWriter> = Arc::<Recorder>::clone(&recorder);
        pipeline.bind(Some(writer));
        pipeline.video_sink()(MjpegFrame::new(320, 240, vec![0xFF, 0xD8, 0xFF, 0x00, 1, 2], 0).into());
        pipeline.video_sink()(jpeg(320, 240).into());
        assert!(wait_for_packets(&recorder, 1), "the good JPEG after it was not sent");
    }

    /// The self-view decodes a JPEG only while it can be seen, and at most once per
    /// [`PREVIEW_JPEG_GAP`].
    #[test]
    fn jpeg_previews_are_paced_and_skipped_while_unwatched() {
        let start = Instant::now();
        let mut last = None;
        assert!(!jpeg_preview_due(&mut last, start, false), "nobody is looking");
        assert_eq!(last, None, "a skipped preview does not start the gap");
        assert!(jpeg_preview_due(&mut last, start, true));
        let after = |gap: Duration| start.checked_add(gap).unwrap();
        assert!(!jpeg_preview_due(&mut last, after(Duration::from_millis(30)), true));
        assert!(jpeg_preview_due(&mut last, after(PREVIEW_JPEG_GAP), true));
        assert!(!jpeg_preview_due(&mut last, after(PREVIEW_JPEG_GAP.saturating_mul(2)), false));
    }

    /// Decoding for an encoder that needs pixels fits the picture to the track's size, and a
    /// corrupt JPEG gives nothing rather than half a picture.
    #[test]
    fn a_jpeg_decodes_to_the_size_it_is_sent_at() {
        let pixels = decode_to_fit(&jpeg(640, 480), (320, 240)).unwrap();
        assert_eq!((pixels.width(), pixels.height()), (320, 240));
        let same = decode_to_fit(&jpeg(640, 480), (640, 480)).unwrap();
        assert_eq!((same.width(), same.height()), (640, 480));
        assert!(decode_to_fit(&MjpegFrame::new(8, 8, vec![0xFF, 0xD8], 0), (8, 8)).is_none());
    }

    fn planes(width: u32, height: u32) -> I420Frame {
        let (w, h) = (usize::try_from(width).unwrap(), usize::try_from(height).unwrap());
        let chroma = w.div_ceil(2).saturating_mul(h.div_ceil(2));
        let len = w.saturating_mul(h).saturating_add(chroma.saturating_mul(2));
        I420Frame::from_padded(width, height, vec![0x80; len], w, w.div_ceil(2), 0).unwrap()
    }

    /// A screen captured as I420 larger than the track sends is scaled from its planes, with
    /// no RGBA anywhere, and the self-view gets the captured buffer itself.
    #[test]
    fn a_big_i420_screen_is_scaled_from_its_planes_and_previewed_without_a_copy() {
        let preview = FrameSlot::default();
        let pipeline = MediaPipeline::start_with_previews(None, Some(preview.clone())).unwrap();
        let recorder = Arc::new(Recorder::default());
        let writer: Arc<dyn MediaWriter> = Arc::<Recorder>::clone(&recorder);
        pipeline.bind(Some(writer));
        let frame = planes(3840, 2160);
        let sent = frame.y().as_ptr();
        pipeline.screen_sink()(frame.into());
        assert!(wait_for_packets(&recorder, 1), "no first packet");
        assert_eq!(
            lock(&recorder.announced).first().map(|(_, size)| *size),
            Some((1920, 1080)),
            "capped to 1080p"
        );
        let shown = preview
            .take()
            .and_then(|shown| match shown {
                VideoPicture::I420(frame) => Some(frame),
                VideoPicture::Rgba(_) | VideoPicture::Mjpeg(_) => None,
            })
            .unwrap();
        assert_eq!((shown.width(), shown.height()), (3840, 2160));
        assert_eq!(shown.y().as_ptr(), sent, "the captured buffer, not a copy");
    }

    /// An I420 picture at the size the track sends is encoded as it is and shown.
    #[test]
    fn an_i420_camera_picture_is_encoded_and_shown() {
        let preview = FrameSlot::default();
        let pipeline = MediaPipeline::start_with_previews(Some(preview.clone()), None).unwrap();
        let recorder = Arc::new(Recorder::default());
        let writer: Arc<dyn MediaWriter> = Arc::<Recorder>::clone(&recorder);
        pipeline.bind(Some(writer));
        pipeline.video_sink()(planes(320, 240).into());
        assert!(wait_for_packets(&recorder, 1), "no first packet");
        let shown = preview.take();
        assert!(matches!(shown, Some(VideoPicture::I420(ref f)) if f.width() == 320));
    }

    /// A track published as H.264 is sent as H.264 (an Annex B stream that decodes), never
    /// as VP8, whichever encoder this machine has.
    #[test]
    fn a_track_published_as_h264_is_sent_as_h264() {
        let pipeline = MediaPipeline::start().unwrap();
        let recorder = Arc::new(Recorder::default());
        recorder.h264.store(true, Ordering::Relaxed);
        let writer: Arc<dyn MediaWriter> = Arc::<Recorder>::clone(&recorder);
        pipeline.bind(Some(writer));
        pipeline.video_sink()(planes(320, 240).into());
        assert!(wait_for_packets(&recorder, 1), "no first packet");
        let first = lock(&recorder.written)
            .first()
            .map(|(_, p)| p.clone())
            .unwrap();
        assert!(
            first.starts_with(&[0, 0, 0, 1]) || first.starts_with(&[0, 0, 1]),
            "not an Annex B stream"
        );
        let mut decoder = elementium_codec::h264_codec::H264Decoder::new().unwrap();
        let pictures = elementium_codec::VideoDecoder::decode(
            &mut decoder,
            &PlaintextMedia::from_decrypted(first),
        )
        .unwrap();
        assert_eq!(
            pictures.first().map(|p| (p.width(), p.height())),
            Some((320, 240))
        );
    }

    /// Before a transport is bound nothing is encoded, but the self-view still shows the
    /// camera.
    #[test]
    fn the_preview_shows_pictures_while_no_transport_is_bound() {
        let preview = FrameSlot::default();
        let pipeline = MediaPipeline::start_with_previews(None, Some(preview.clone())).unwrap();
        pipeline.screen_sink()(picture(64, 48).into());
        let started = Instant::now();
        let shown = loop {
            if let Some(frame) = preview.take() {
                break Some(frame);
            }
            if started.elapsed() > Duration::from_secs(5) {
                break None;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(shown.map(|f| (f.width(), f.height())), Some((64, 48)));
    }

    /// Starts a bound pipeline, gives `track` one picture, and waits for its first packet.
    fn one_picture(track: TrackKind) -> (MediaPipeline, Arc<Recorder>) {
        let pipeline = MediaPipeline::start().unwrap();
        let recorder = Arc::new(Recorder::default());
        let writer: Arc<dyn MediaWriter> = Arc::<Recorder>::clone(&recorder);
        pipeline.bind(Some(writer));
        let sink = match track {
            TrackKind::Screen => pipeline.screen_sink(),
            _ => pipeline.video_sink(),
        };
        sink(picture(320, 240).into());
        assert!(wait_for_packets(&recorder, 1), "no first packet");
        (pipeline, recorder)
    }

    /// Whether at least `count` packets were written within 5 s.
    fn wait_for_packets(recorder: &Recorder, count: usize) -> bool {
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(5) {
            if lock(&recorder.written).len() >= count {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    #[test]
    fn a_still_screen_keeps_sending_at_a_low_rate() {
        let (_pipeline, recorder) = one_picture(TrackKind::Screen);
        let before = lock(&recorder.written).len();
        std::thread::sleep(Duration::from_secs(1));
        let sent = lock(&recorder.written).len().saturating_sub(before);
        // One after two frame intervals, then 5 a second, with room for a loaded test machine.
        assert!(
            (3..=7).contains(&sent),
            "{sent} pictures in a still second, not about 5"
        );
    }

    /// A moving screen arrives at the frame rate with a few ms of jitter. Each picture is
    /// encoded once: the still-screen repeat must not fire in the gap before a late one.
    #[test]
    fn a_moving_screen_with_jittered_arrival_is_sent_once_per_picture() {
        let (pipeline, recorder) = one_picture(TrackKind::Screen);
        let sink = pipeline.screen_sink();
        let start = Instant::now();
        let mut pushed = 1_usize;
        for frame in 1..=30_u64 {
            // 33 ms apart, alternately 3 ms early and 3 ms late, on an absolute schedule so
            // a slow sleep does not add up.
            let jitter = if frame.is_multiple_of(2) { 3 } else { 0 };
            let due = start + Duration::from_millis(frame * 33 - 3 + jitter * 2);
            std::thread::sleep(due.saturating_duration_since(Instant::now()));
            sink(picture(320, 240).into());
            pushed += 1;
        }
        assert!(wait_for_packets(&recorder, pushed), "not every picture was sent");
        assert_eq!(
            lock(&recorder.written).len(),
            pushed,
            "pictures were sent twice: the repeat raced the capture"
        );
    }

    #[test]
    fn a_still_screen_answers_a_keyframe_request_within_a_few_frames() {
        let (_pipeline, recorder) = one_picture(TrackKind::Screen);
        // Past the gap after the first keyframe, so the ask can be answered at once.
        std::thread::sleep(MIN_KEYFRAME_GAP + Duration::from_millis(100));
        let before = lock(&recorder.written).len();
        recorder.keyframe_wanted.store(true, Ordering::Relaxed);
        let asked = Instant::now();
        let answered = loop {
            let written = lock(&recorder.written).clone();
            if written
                .iter()
                .skip(before)
                .any(|(_, packet)| keyframe_size(packet).is_some())
            {
                break asked.elapsed();
            }
            assert!(asked.elapsed() < Duration::from_secs(5), "never answered");
            std::thread::sleep(Duration::from_millis(2));
        };
        assert!(
            answered < Duration::from_millis(200),
            "answered after {answered:?}"
        );
    }

    #[test]
    fn a_stalled_camera_still_answers_a_keyframe_request() {
        let (_pipeline, recorder) = one_picture(TrackKind::Camera);
        std::thread::sleep(MIN_KEYFRAME_GAP + Duration::from_millis(100));
        let before = lock(&recorder.written).len();
        recorder.keyframe_wanted.store(true, Ordering::Relaxed);
        let asked = Instant::now();
        let answered = loop {
            let written = lock(&recorder.written).clone();
            if written
                .iter()
                .skip(before)
                .any(|(_, packet)| keyframe_size(packet).is_some())
            {
                break asked.elapsed();
            }
            assert!(asked.elapsed() < Duration::from_secs(2), "never answered");
            std::thread::sleep(Duration::from_millis(2));
        };
        assert!(
            answered < Duration::from_millis(200),
            "answered after {answered:?}"
        );
    }

    /// The screen line of what `pipeline` reports.
    fn screen_stats(pipeline: &MediaPipeline) -> OutboundVideoStats {
        let mut stats = TransportStats::default();
        pipeline.add_stats(&mut stats);
        stats
            .outbound_video
            .into_iter()
            .find(|line| line.track == VideoTrackSource::Screen)
            .unwrap()
    }

    #[test]
    fn the_stats_count_keyframe_requests_and_their_answers() {
        let (pipeline, recorder) = one_picture(TrackKind::Screen);
        std::thread::sleep(MIN_KEYFRAME_GAP + Duration::from_millis(100));
        recorder.keyframe_wanted.store(true, Ordering::Relaxed);
        let asked = Instant::now();
        while screen_stats(&pipeline).keyframe_requests_answered == 0 {
            assert!(asked.elapsed() < Duration::from_secs(5), "never answered");
            std::thread::sleep(Duration::from_millis(5));
        }
        let line = screen_stats(&pipeline);
        assert_eq!(
            (
                line.keyframe_requests_received,
                line.keyframe_requests_answered
            ),
            (1, 1)
        );
    }

    #[test]
    fn a_rate_meter_reads_the_last_second_and_falls_to_nothing_when_its_source_stops() {
        let meter = RateMeter::default();
        let start = Instant::now();
        assert!(meter.rate(start) == 0.0, "no ticks yet");
        for frame in 0..=30_u32 {
            meter.tick(start + Duration::from_millis(u64::from(frame) * 1000 / 30));
        }
        let steady = meter.rate(start + Duration::from_millis(1010));
        assert!((28.0..=32.0).contains(&steady), "rate {steady}");
        assert!(
            meter.rate(start + Duration::from_secs(3)) < 1.0,
            "a stopped source still reads as running"
        );
    }

    #[test]
    fn a_still_screen_reports_few_captures_but_a_low_steady_send_rate() {
        let (pipeline, _recorder) = one_picture(TrackKind::Screen);
        std::thread::sleep(Duration::from_millis(1300));
        let line = screen_stats(&pipeline);
        assert!(line.fps_captured < 2.0, "captured {}", line.fps_captured);
        assert!(
            (3.0..=7.0).contains(&line.fps_sent),
            "sent {}",
            line.fps_sent
        );
    }

    #[test]
    fn a_repeat_sends_the_last_picture_again_and_nothing_before_one() {
        let mut stage = VideoStage::new(SCREEN_VIDEO);
        let start = Instant::now();
        assert!(stage.repeat(start, false).packets.is_empty());
        stage.push(picture(64, 48).into(), start, false, None);
        let again = stage.repeat(start + Duration::from_millis(33), false);
        assert!(
            !again.packets.is_empty(),
            "the last picture is not repeated"
        );
        stage.forget();
        assert!(
            stage
                .repeat(start + Duration::from_millis(66), false)
                .packets
                .is_empty(),
            "a forgotten picture is still repeated"
        );
    }

    #[test]
    fn an_ended_share_stops_repeating_its_last_picture() {
        let (pipeline, recorder) = one_picture(TrackKind::Screen);
        pipeline.share_ended();
        std::thread::sleep(Duration::from_millis(100));
        let settled = lock(&recorder.written).len();
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(lock(&recorder.written).len(), settled, "still repeating");
    }

    #[test]
    fn a_still_camera_sends_its_picture_once() {
        let (_pipeline, recorder) = one_picture(TrackKind::Camera);
        std::thread::sleep(Duration::from_millis(1200));
        assert_eq!(lock(&recorder.written).len(), 1);
    }

    #[test]
    fn a_small_camera_announces_its_own_size() {
        announced_equals_encoded(TrackKind::Camera, (320, 240), (320, 240));
    }

    #[test]
    fn a_synthetic_screen_announces_its_own_size() {
        announced_equals_encoded(TrackKind::Screen, (640, 360), (640, 360));
    }

    #[test]
    fn an_oversized_screen_is_capped_and_announces_the_capped_size() {
        announced_equals_encoded(TrackKind::Screen, (2560, 1440), (1920, 1080));
    }

    #[test]
    fn a_wide_screen_keeps_its_aspect_ratio_when_capped() {
        announced_equals_encoded(TrackKind::Screen, (3440, 1440), (1920, 804));
    }
}
