//! Video pipeline: camera/screen → encode → str0m → decode → frame buffer
//!
//! This module wires together:
//! - Camera capture (via elementium-media) or screen capture frames
//! - VP8 encoding of captured frames
//! - Feeding encoded video into str0m peer connections
//! - Receiving encoded video from str0m
//! - VP8 decoding of received video
//! - Writing decoded frames to a shared buffer for the webview

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use elementium_codec::{NegotiatedDecoder, VideoCodec, VideoDecoder};
use elementium_types::MediaTrackKey;

use crate::audio_pipeline::{
    InboundAudioCounters, InboundAudioSnapshot, OutboundAudioCounters, OutboundAudioSnapshot,
};
use crate::engine::VideoFrameBuffer;
use crate::peer_connection::PcEvent;

/// Manages the video pipeline for a call session.
pub struct VideoPipeline {
    /// Whether playback (decode) is active.
    playback_active: bool,
    /// Where decoded frames are counted, if anyone is keeping count.
    diagnostics: Option<Arc<PcDiagnostics>>,
}

impl VideoPipeline {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            playback_active: false,
            diagnostics: None,
        }
    }

    /// Count decoded frames per track in `diagnostics`.
    #[must_use]
    pub fn with_diagnostics(mut self, diagnostics: Arc<PcDiagnostics>) -> Self {
        self.diagnostics = Some(diagnostics);
        self
    }

    /// Start the playback (decode) pipeline: peer connection → VP8 decode → frame buffer.
    ///
    /// Decode failures inside the spawned thread are logged and skipped per-frame (see
    /// the `tracing::error!`/`tracing::debug!` calls below), never returned: the thread
    /// runs independently of this call and outlives it. A `Result` that could never be
    /// `Err` taught every caller to write dead error-handling around it -- see
    /// `specs/BACKLOG-2026-08-09-errors.md` X4.
    /// Returns the decode thread's handle, or `None` if playback was already running.
    /// Production callers drop it (which detaches, as before); it exists so a test can
    /// join the thread and prove it really does end when its channel closes, rather than
    /// asserting on the absence of something.
    pub fn start_playback(
        &mut self,
        mut event_rx: mpsc::Receiver<PcEvent>,
        frame_buffer: VideoFrameBuffer,
        pc_id: String,
    ) -> Option<std::thread::JoinHandle<()>> {
        if self.playback_active {
            return None;
        }
        self.playback_active = true;
        let diagnostics = self.diagnostics.clone();

        Some(std::thread::spawn(move || {
            // One decoder per remote track (`mid`), not one shared decoder for the whole
            // PC -- a single PeerConnection can carry more than one remote video track
            // (e.g. camera + screen share both active), and VP8 decoding is stateful
            // (keyframe/interframe references), so interleaving two tracks' packets
            // through one decoder would corrupt both. Same class of bug as the audio
            // pipeline's per-mid Opus decoder fix.
            // Keyed by mid *and* codec. A remote track that switches codec mid-call gets a
            // fresh decoder rather than feeding H.264 to a VP8 decoder, which produces
            // nothing and says nothing.
            let mut decoders: HashMap<(String, VideoCodec), NegotiatedDecoder> = HashMap::new();
            // (frames decoded, packets that produced nothing), per track.
            //
            // Inbound audio has been counted for months and inbound video was not, so
            // between "packets are arriving" and "there is a picture" the log said nothing
            // at all -- and "we decode nothing" and "we decode fine and draw nowhere" are
            // two different faults that both happened, on the same evening, looking
            // identical from outside.
            let mut tallies: HashMap<String, (u64, u64)> = HashMap::new();

            tracing::info!(pc_id = %pc_id, "Video playback pipeline started");

            // Blocks until a packet arrives rather than polling and sleeping -- see the
            // same change in `audio_pipeline`. Decoding is the expensive half of this
            // thread's work; the old shape spent the cheap half waking up to find an empty
            // queue, and could not tell an empty queue from a closed one, so the thread
            // outlived its connection forever.
            while let Some(event) = event_rx.blocking_recv() {
                // Other events (audio, state changes) are not routed here.
                let PcEvent::VideoData {
                    mid,
                    data: packet,
                    codec,
                    contiguous: _,
                } = event
                else {
                    continue;
                };
                {
                    let decoder = match decoders.entry((mid.clone(), codec)) {
                        std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                        std::collections::hash_map::Entry::Vacant(v) => {
                            match NegotiatedDecoder::new(codec) {
                                Ok(d) => v.insert(d),
                                Err(e) => {
                                    tracing::error!(mid, ?codec, error = %e, "Failed to create decoder for track");
                                    continue;
                                }
                            }
                        }
                    };

                    // One display slot per track, not per connection.
                    //
                    // On an SFU every remote participant's video arrives on the same
                    // subscriber connection, told apart only by mid. Keyed by connection,
                    // two people on camera write to one slot sixty times a second and
                    // overwrite each other -- the viewer gets one flickering picture of
                    // two people, and no way to show the second at all. The decoders were
                    // already split per mid; only the display key was not.
                    let track_key = format!("{pc_id}-{mid}");
                    let tally = tallies.entry(mid.clone()).or_insert((0, 0));
                    match VideoDecoder::decode(decoder, &packet) {
                        Ok(frames) => {
                            for i420_frame in frames {
                                tally.0 = tally.0.saturating_add(1);
                                if let Some(d) = &diagnostics {
                                    d.inbound(&mid).record_decoded();
                                }
                                // Convert I420 to RGBA for display
                                let rgba_frame = elementium_codec::i420_to_rgba(&i420_frame);

                                // Store in the shared frame buffer.
                                if let Ok(mut buf) = frame_buffer.lock() {
                                    if let Some(existing) = buf.get_mut(&track_key) {
                                        *existing = rgba_frame;
                                    } else {
                                        buf.insert(track_key.clone(), rgba_frame);
                                    }
                                    if let Some(d) = &diagnostics {
                                        d.inbound(&mid).record_shown();
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            tally.1 = tally.1.saturating_add(1);
                            tracing::debug!(mid, ?codec, "video decode error: {e}");
                        }
                    }
                    // Every 30th frame is about once a second on a 30fps track: often enough
                    // to measure a rate from, rare enough not to bury the rest of the log.
                    let report = (tally.0 > 0 && tally.0.is_multiple_of(30))
                        || (tally.1 > 0 && tally.1.is_multiple_of(100));
                    if report {
                        tracing::info!(
                            mid,
                            ?codec,
                            frames_decoded = tally.0,
                            decode_failures = tally.1,
                            "Inbound video frame decoded"
                        );
                    }
                }
            }

            tracing::info!(pc_id = %pc_id, "Video playback stopped: the event channel closed");
        }))
    }

    #[must_use]
    pub const fn is_playback_active(&self) -> bool {
        self.playback_active
    }
}

/// How long after a receiver asks for a keyframe one may leave and still count as the answer.
///
/// From the call-diagnostics contract: `keyframe_requests_answered` is "requests that produced
/// a keyframe within 1 s".
pub const KEYFRAME_ANSWER_WINDOW: Duration = Duration::from_secs(1);

/// What the far end's RTCP says about the path a track travels, as the call-diagnostics
/// contract names it. Every field is `None` until a report arrives: an unmeasured link is
/// not a clean one.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LinkHealth {
    pub packet_loss_pct: Option<f64>,
    pub rtt_ms: Option<u64>,
    pub jitter_ms: Option<f64>,
}

impl LinkHealth {
    /// Convert the units RTCP reports in (loss as a `0.0..=1.0` fraction, jitter in RTP clock
    /// ticks) into the contract's percent and milliseconds.
    ///
    /// `clock_rate_hz` is the track's RTP clock (90 kHz video, 48 kHz Opus); a zero clock
    /// leaves jitter unknown rather than dividing by it.
    #[must_use]
    pub fn from_rtcp(
        loss_fraction: Option<f32>,
        rtt: Option<Duration>,
        jitter_rtp: Option<u32>,
        clock_rate_hz: u32,
    ) -> Self {
        Self {
            packet_loss_pct: loss_fraction.map(|f| round_hundredths(f64::from(f * 100.0))),
            rtt_ms: rtt.and_then(|d| u64::try_from(d.as_millis()).ok()),
            jitter_ms: jitter_rtp
                .filter(|_| clock_rate_hz > 0)
                .map(|j| round_hundredths(f64::from(j) * 1000.0 / f64::from(clock_rate_hz))),
        }
    }
}

/// Two decimals is far finer than RTCP's own resolution, and keeps `f32` noise out of the log.
fn round_hundredths(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// What the wire saw of one outbound video track, cumulative since the track began.
///
/// Fields that nothing feeds are `None`, not zero: "this path does not count that" and
/// "it happened zero times" are different answers, and a diagnostics line that conflates
/// them sends the investigator after a fault that is not there.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OutboundVideoSnapshot {
    pub frames_captured: Option<u64>,
    pub frames_encoded: Option<u64>,
    pub frames_dropped_pacer: Option<u64>,
    /// Frames handed to the transport and accepted, keyframe or not.
    pub frames_written: u64,
    /// Of those, the ones that decode without an earlier frame.
    pub keyframes_written: u64,
    pub bytes_written: u64,
    pub keyframe_requests_received: u64,
    pub keyframe_requests_answered: u64,
    pub bitrate_target_kbps: Option<u32>,
    pub encrypt_failures: u64,
    pub write_failures: u64,
    pub encoder_kind: Option<String>,
    /// Loss and round trip from the SFU's receiver reports.
    pub link: LinkHealth,
}

/// Rates over one reporting window, from two cumulative snapshots.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutboundVideoRates {
    pub fps_sent: f64,
    pub bitrate_actual_kbps: f64,
}

impl OutboundVideoSnapshot {
    /// What this track did between `earlier` and now, over `window`.
    #[must_use]
    pub fn rates_since(&self, earlier: &Self, window: Duration) -> OutboundVideoRates {
        let secs = window.as_secs_f64();
        if secs <= 0.0 {
            return OutboundVideoRates {
                fps_sent: 0.0,
                bitrate_actual_kbps: 0.0,
            };
        }
        let frames = self.frames_written.saturating_sub(earlier.frames_written);
        let bytes = self.bytes_written.saturating_sub(earlier.bytes_written);
        OutboundVideoRates {
            fps_sent: u64_to_f64(frames) / secs,
            bitrate_actual_kbps: u64_to_f64(bytes) * 8.0 / 1000.0 / secs,
        }
    }
}

/// Frames per second shown between two snapshots, `None` when no renderer has reported.
#[must_use]
pub fn fps_shown_since(
    now: &InboundVideoSnapshot,
    earlier: &InboundVideoSnapshot,
    window: Duration,
) -> Option<f64> {
    let secs = window.as_secs_f64();
    let shown = now.frames_shown?;
    if secs <= 0.0 {
        return Some(0.0);
    }
    Some(u64_to_f64(shown.saturating_sub(earlier.frames_shown.unwrap_or(0))) / secs)
}

/// Counts are far below 2^52, so the conversion is exact for any call that fits in a day.
#[allow(clippy::as_conversions, clippy::cast_precision_loss)]
const fn u64_to_f64(n: u64) -> f64 {
    n as f64
}

pub(crate) fn bump_optional(counter: &mut Option<u64>) {
    *counter = Some(counter.unwrap_or(0).saturating_add(1));
}

#[derive(Default)]
struct OutboundInner {
    snapshot: OutboundVideoSnapshot,
    /// When the oldest unanswered request arrived, and how many are waiting on one keyframe.
    pending_since: Option<Instant>,
    pending_requests: u64,
}

/// Counters for one outbound video track. Shared between the encode thread, the transport
/// and the reporter, so every method takes `&self`.
#[derive(Default)]
pub struct OutboundVideoCounters {
    inner: Mutex<OutboundInner>,
}

impl OutboundVideoCounters {
    fn with<R>(&self, f: impl FnOnce(&mut OutboundInner) -> R) -> Option<R> {
        self.inner.lock().ok().map(|mut g| f(&mut g))
    }

    pub fn record_captured(&self) {
        self.with(|i| bump_optional(&mut i.snapshot.frames_captured));
    }

    pub fn record_encoded(&self) {
        self.with(|i| bump_optional(&mut i.snapshot.frames_encoded));
    }

    pub fn record_dropped_pacer(&self) {
        self.with(|i| bump_optional(&mut i.snapshot.frames_dropped_pacer));
    }

    pub fn set_bitrate_target_kbps(&self, kbps: u32) {
        self.with(|i| i.snapshot.bitrate_target_kbps = Some(kbps));
    }

    pub fn set_encoder_kind(&self, kind: &str) {
        self.with(|i| i.snapshot.encoder_kind = Some(kind.to_owned()));
    }

    pub fn record_encrypt_failure(&self) {
        self.with(|i| i.snapshot.encrypt_failures = i.snapshot.encrypt_failures.saturating_add(1));
    }

    pub fn record_write_failure(&self) {
        self.with(|i| i.snapshot.write_failures = i.snapshot.write_failures.saturating_add(1));
    }

    /// The SFU's latest receiver report for this track.
    pub fn set_link(&self, link: LinkHealth) {
        self.with(|i| i.snapshot.link = link);
    }

    /// A receiver asked this track for a keyframe.
    pub fn record_keyframe_request(&self, now: Instant) {
        self.with(|i| {
            i.snapshot.keyframe_requests_received =
                i.snapshot.keyframe_requests_received.saturating_add(1);
            i.pending_since.get_or_insert(now);
            i.pending_requests = i.pending_requests.saturating_add(1);
        });
    }

    /// A frame was accepted by the transport.
    ///
    /// A keyframe closes the wait: every request that arrived while it was open is answered
    /// if the keyframe came within [`KEYFRAME_ANSWER_WINDOW`] of the first, and none are if
    /// it came later. Either way the wait ends, so the next request starts a fresh clock.
    pub fn record_frame_written(&self, now: Instant, keyframe: bool, bytes: usize) {
        self.with(|i| {
            i.snapshot.frames_written = i.snapshot.frames_written.saturating_add(1);
            i.snapshot.bytes_written = i
                .snapshot
                .bytes_written
                .saturating_add(u64::try_from(bytes).unwrap_or(u64::MAX));
            if !keyframe {
                return;
            }
            i.snapshot.keyframes_written = i.snapshot.keyframes_written.saturating_add(1);
            if let Some(since) = i.pending_since.take() {
                if now.saturating_duration_since(since) <= KEYFRAME_ANSWER_WINDOW {
                    i.snapshot.keyframe_requests_answered = i
                        .snapshot
                        .keyframe_requests_answered
                        .saturating_add(i.pending_requests);
                }
                i.pending_requests = 0;
            }
        });
    }

    #[must_use]
    pub fn snapshot(&self) -> OutboundVideoSnapshot {
        self.with(|i| i.snapshot.clone()).unwrap_or_default()
    }
}

/// Why an inbound frame could not be decrypted. Different faults, so counted apart: a
/// missing key is a signalling problem, a wrong key is a rotation or index problem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecryptFailure {
    NoKey,
    BadKey,
}

/// What one inbound video track has been through, cumulative. Three counts of the same
/// stream so the stage that loses frames can be named.
///
/// `frames_decoded` is `None` until a decoder that reports to these counters has run: the
/// `LiveKit` subscriber path decodes in `room.rs` and does not, and a zero there would read
/// as "decoded nothing".
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct InboundVideoSnapshot {
    pub frames_received: u64,
    pub frames_decrypted: u64,
    pub frames_decoded: Option<u64>,
    /// Frames handed to the display; `None` until a renderer reports. Decoded-but-not-shown
    /// is a different fault from not decoded.
    pub frames_shown: Option<u64>,
    /// Jitter and loss from our own receiver reports for this track.
    pub link: LinkHealth,
    pub decrypt_failures_no_key: u64,
    pub decrypt_failures_bad_key: u64,
    pub keyframe_requests_sent: u64,
}

/// Counters for one inbound video track (one `mid`).
#[derive(Default)]
pub struct InboundVideoCounters {
    inner: Mutex<InboundVideoSnapshot>,
}

impl InboundVideoCounters {
    fn with(&self, f: impl FnOnce(&mut InboundVideoSnapshot)) {
        if let Ok(mut g) = self.inner.lock() {
            f(&mut g);
        }
    }

    pub fn record_received(&self) {
        self.with(|s| s.frames_received = s.frames_received.saturating_add(1));
    }

    pub fn record_decrypted(&self) {
        self.with(|s| s.frames_decrypted = s.frames_decrypted.saturating_add(1));
    }

    pub fn record_decoded(&self) {
        self.with(|s| bump_optional(&mut s.frames_decoded));
    }

    pub fn record_shown(&self) {
        self.with(|s| bump_optional(&mut s.frames_shown));
    }

    /// The receive path's latest numbers for this track.
    pub fn set_link(&self, link: LinkHealth) {
        self.with(|s| s.link = link);
    }

    pub fn record_decrypt_failure(&self, why: DecryptFailure) {
        self.with(|s| {
            let counter = match why {
                DecryptFailure::NoKey => &mut s.decrypt_failures_no_key,
                DecryptFailure::BadKey => &mut s.decrypt_failures_bad_key,
            };
            *counter = counter.saturating_add(1);
        });
    }

    pub fn record_keyframe_request_sent(&self) {
        self.with(|s| s.keyframe_requests_sent = s.keyframe_requests_sent.saturating_add(1));
    }

    #[must_use]
    pub fn snapshot(&self) -> InboundVideoSnapshot {
        self.inner.lock().map(|g| *g).unwrap_or_default()
    }
}

/// Every video counter of one peer connection: outbound by track, inbound by `mid`.
///
/// One handle is shared by the transport that writes frames, the decrypt step, the decode
/// thread and the reporter, so none of them needs to know about the others.
#[derive(Default)]
pub struct PcDiagnostics {
    outbound: Mutex<HashMap<MediaTrackKey, Arc<OutboundVideoCounters>>>,
    inbound: Mutex<HashMap<String, Arc<InboundVideoCounters>>>,
    outbound_audio: Mutex<HashMap<MediaTrackKey, Arc<OutboundAudioCounters>>>,
    inbound_audio: Mutex<HashMap<String, Arc<InboundAudioCounters>>>,
}

impl PcDiagnostics {
    /// The counters for an outbound track, created on first use.
    #[must_use]
    pub fn outbound(&self, key: MediaTrackKey) -> Arc<OutboundVideoCounters> {
        self.outbound
            .lock()
            .map(|mut m| Arc::clone(m.entry(key).or_default()))
            .unwrap_or_default()
    }

    /// The counters for an inbound track, created on first use.
    #[must_use]
    pub fn inbound(&self, mid: &str) -> Arc<InboundVideoCounters> {
        self.inbound
            .lock()
            .map(|mut m| Arc::clone(m.entry(mid.to_owned()).or_default()))
            .unwrap_or_default()
    }

    /// The counters for an outbound audio track, created on first use.
    #[must_use]
    pub fn outbound_audio(&self, key: MediaTrackKey) -> Arc<OutboundAudioCounters> {
        self.outbound_audio
            .lock()
            .map(|mut m| Arc::clone(m.entry(key).or_default()))
            .unwrap_or_default()
    }

    /// The counters for an inbound audio track, created on first use.
    #[must_use]
    pub fn inbound_audio(&self, mid: &str) -> Arc<InboundAudioCounters> {
        self.inbound_audio
            .lock()
            .map(|mut m| Arc::clone(m.entry(mid.to_owned()).or_default()))
            .unwrap_or_default()
    }

    /// Every outbound audio track's totals so far.
    #[must_use]
    pub fn outbound_audio_snapshots(&self) -> Vec<(MediaTrackKey, OutboundAudioSnapshot)> {
        self.outbound_audio
            .lock()
            .map(|m| m.iter().map(|(k, c)| (*k, c.snapshot())).collect())
            .unwrap_or_default()
    }

    /// Every inbound audio track's totals so far, ordered by `mid`.
    #[must_use]
    pub fn inbound_audio_snapshots(&self) -> Vec<(String, InboundAudioSnapshot)> {
        let mut all: Vec<_> = self
            .inbound_audio
            .lock()
            .map(|m| m.iter().map(|(k, c)| (k.clone(), c.snapshot())).collect())
            .unwrap_or_default();
        all.sort_by(|a, b| a.0.cmp(&b.0));
        all
    }

    /// Every outbound track's totals so far.
    #[must_use]
    pub fn outbound_snapshots(&self) -> Vec<(MediaTrackKey, OutboundVideoSnapshot)> {
        self.outbound
            .lock()
            .map(|m| m.iter().map(|(k, c)| (*k, c.snapshot())).collect())
            .unwrap_or_default()
    }

    /// Every inbound track's totals so far, ordered by `mid` so reports are stable.
    #[must_use]
    pub fn inbound_snapshots(&self) -> Vec<(String, InboundVideoSnapshot)> {
        let mut all: Vec<_> = self
            .inbound
            .lock()
            .map(|m| m.iter().map(|(k, c)| (k.clone(), c.snapshot())).collect())
            .unwrap_or_default();
        all.sort_by(|a, b| a.0.cmp(&b.0));
        all
    }
}

/// Whether an encoded frame decodes without any earlier one, read from the bytes.
///
/// The transport receives frames as bytes with no flag, and the cheapest honest answer is
/// the one the codec itself gives. Must be given the frame before encryption: H.264's
/// NAL headers are not in the clear once the payload is encrypted.
#[must_use]
pub fn is_keyframe(codec: VideoCodec, frame: &[u8]) -> bool {
    match codec {
        // RFC 6386 section 9.1: bit 0 of the frame tag is 0 for a key frame.
        VideoCodec::Vp8 => frame.first().is_some_and(|b| b & 0x01 == 0),
        VideoCodec::H264 => annex_b_has_idr(frame),
        VideoCodec::Av1 => false,
    }
}

/// Whether an Annex B stream carries an IDR slice (NAL unit type 5).
fn annex_b_has_idr(stream: &[u8]) -> bool {
    stream.windows(4).any(|w| match w {
        [0, 0, 1, header] => header & 0x1f == 5,
        _ => false,
    })
}

impl Default for VideoPipeline {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{VideoFrameBuffer, VideoPipeline};
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    /// The decode thread must end when its sender is dropped.
    ///
    /// Fails against the previous implementation, which polled with `try_recv().ok()` --
    /// a closed channel and an empty one both yielded `None`, so the thread slept 5ms and
    /// looked again, forever. One leaked per peer connection, and a call that reconnects
    /// makes several.
    #[test]
    #[allow(clippy::expect_used)]
    fn the_decode_thread_ends_when_its_channel_closes() {
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        let frames: VideoFrameBuffer = Arc::new(Mutex::new(HashMap::new()));
        let mut pipeline = VideoPipeline::new();
        let handle = pipeline
            .start_playback(rx, frames, "pc-test".to_owned())
            .expect("a fresh pipeline starts playback");

        drop(tx);

        // Joining directly would hang rather than fail if the thread never ends, which
        // reports a bug as a stuck test suite. Polling gives it a verdict.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !handle.is_finished() {
            assert!(
                Instant::now() < deadline,
                "the decode thread was still running 5s after its channel closed"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        handle.join().expect("the decode thread ended cleanly");
    }

    mod decode_counting {
        use super::super::{PcDiagnostics, VideoFrameBuffer, VideoPipeline};
        use crate::peer_connection::PcEvent;
        use elementium_codec::{EncoderConfig, NegotiatedEncoder, VideoCodec, VideoEncoder};
        use elementium_types::{I420Frame, PlaintextMedia};
        use std::collections::HashMap;
        use std::sync::{Arc, Mutex};
        use std::time::{Duration, Instant};

        #[test]
        #[allow(clippy::expect_used)]
        fn decoded_frames_are_counted_per_track() {
            let (w, h) = (64_usize, 64_usize);
            let uv = (w / 2) * (h / 2);
            let frame = I420Frame::from_planes(
                64,
                64,
                &vec![100; w * h],
                &vec![128; uv],
                &vec![128; uv],
                0,
            )
            .expect("planes match");
            let mut encoder = NegotiatedEncoder::new(
                VideoCodec::Vp8,
                EncoderConfig {
                    width: 64,
                    height: 64,
                    bitrate_kbps: 300,
                    max_framerate: 30,
                },
            )
            .expect("encoder");
            let packets = encoder.encode(&frame).expect("encode");
            assert!(!packets.is_empty(), "the opening frame must produce output");

            let diagnostics = Arc::new(PcDiagnostics::default());
            let (tx, rx) = tokio::sync::mpsc::channel(8);
            let frames: VideoFrameBuffer = Arc::new(Mutex::new(HashMap::new()));
            let mut pipeline = VideoPipeline::new().with_diagnostics(Arc::clone(&diagnostics));
            let handle = pipeline
                .start_playback(rx, frames, "pc-test".to_owned())
                .expect("a fresh pipeline starts playback");
            for packet in packets {
                tx.blocking_send(PcEvent::VideoData {
                    mid: "7".to_owned(),
                    data: PlaintextMedia::from_encoder(packet.data.as_bytes().to_vec()),
                    codec: VideoCodec::Vp8,
                    contiguous: true,
                })
                .expect("the decode thread is listening");
            }
            drop(tx);

            let deadline = Instant::now() + Duration::from_secs(5);
            while !handle.is_finished() {
                assert!(
                    Instant::now() < deadline,
                    "the decode thread did not finish"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            handle.join().expect("clean exit");

            assert_eq!(diagnostics.inbound("7").snapshot().frames_decoded, Some(1));
            assert_eq!(diagnostics.inbound("8").snapshot().frames_decoded, None);
        }
    }

    mod outbound_counters {
        use super::super::{KEYFRAME_ANSWER_WINDOW, OutboundVideoCounters};
        use std::time::{Duration, Instant};

        #[test]
        fn a_keyframe_inside_the_window_answers_every_waiting_request() {
            let counters = OutboundVideoCounters::default();
            let t0 = Instant::now();
            counters.record_keyframe_request(t0);
            counters.record_keyframe_request(t0 + Duration::from_millis(100));
            counters.record_frame_written(t0 + Duration::from_millis(400), true, 9000);

            let s = counters.snapshot();
            assert_eq!(s.keyframe_requests_received, 2);
            assert_eq!(s.keyframe_requests_answered, 2);
            assert_eq!(s.keyframes_written, 1);
        }

        #[test]
        fn a_keyframe_after_the_window_does_not_count_as_an_answer() {
            let counters = OutboundVideoCounters::default();
            let t0 = Instant::now();
            counters.record_keyframe_request(t0);
            counters.record_frame_written(
                t0 + KEYFRAME_ANSWER_WINDOW + Duration::from_millis(1),
                true,
                9000,
            );

            let s = counters.snapshot();
            assert_eq!(s.keyframe_requests_received, 1);
            assert_eq!(
                s.keyframe_requests_answered, 0,
                "answered too late is not answered"
            );
        }

        #[test]
        fn delta_frames_never_answer_a_request() {
            let counters = OutboundVideoCounters::default();
            let t0 = Instant::now();
            counters.record_keyframe_request(t0);
            counters.record_frame_written(t0 + Duration::from_millis(10), false, 800);

            let s = counters.snapshot();
            assert_eq!(s.keyframe_requests_answered, 0);
            assert_eq!(s.frames_written, 1);
            assert_eq!(s.bytes_written, 800);
            assert_eq!(s.keyframes_written, 0);
        }

        #[test]
        fn a_periodic_keyframe_with_nothing_pending_answers_nothing() {
            let counters = OutboundVideoCounters::default();
            counters.record_frame_written(Instant::now(), true, 9000);

            let s = counters.snapshot();
            assert_eq!(s.keyframes_written, 1);
            assert_eq!(s.keyframe_requests_answered, 0);
        }

        #[test]
        fn a_request_after_an_answered_one_starts_a_new_wait() {
            let counters = OutboundVideoCounters::default();
            let t0 = Instant::now();
            counters.record_keyframe_request(t0);
            counters.record_frame_written(t0 + Duration::from_millis(50), true, 1);
            counters.record_keyframe_request(t0 + Duration::from_secs(5));
            counters.record_frame_written(
                t0 + Duration::from_secs(5) + Duration::from_millis(50),
                true,
                1,
            );

            assert_eq!(counters.snapshot().keyframe_requests_answered, 2);
        }

        #[test]
        fn failures_and_unwired_fields_are_kept_distinct() {
            let counters = OutboundVideoCounters::default();
            let before = counters.snapshot();
            assert_eq!(before.frames_captured, None, "not wired is not zero");
            assert_eq!(before.bitrate_target_kbps, None);
            assert_eq!(before.encoder_kind, None);

            counters.record_write_failure();
            counters.record_encrypt_failure();
            counters.record_encrypt_failure();
            counters.record_captured();
            counters.record_encoded();
            counters.record_dropped_pacer();
            counters.set_bitrate_target_kbps(1700);
            counters.set_encoder_kind("software:vp8");

            let s = counters.snapshot();
            assert_eq!(s.write_failures, 1);
            assert_eq!(s.encrypt_failures, 2);
            assert_eq!(s.frames_captured, Some(1));
            assert_eq!(s.frames_encoded, Some(1));
            assert_eq!(s.frames_dropped_pacer, Some(1));
            assert_eq!(s.bitrate_target_kbps, Some(1700));
            assert_eq!(s.encoder_kind.as_deref(), Some("software:vp8"));
        }

        #[test]
        fn rates_are_computed_over_the_window() {
            let counters = OutboundVideoCounters::default();
            let t0 = Instant::now();
            let start = counters.snapshot();
            for _ in 0..300 {
                counters.record_frame_written(t0, false, 1250);
            }
            let rates = counters
                .snapshot()
                .rates_since(&start, Duration::from_secs(10));
            assert!(
                (rates.fps_sent - 30.0).abs() < 1e-9,
                "fps {}",
                rates.fps_sent
            );
            // 300 * 1250 B = 375000 B = 3000 kbit over 10 s.
            assert!(
                (rates.bitrate_actual_kbps - 300.0).abs() < 1e-9,
                "kbps {}",
                rates.bitrate_actual_kbps
            );
        }

        #[test]
        fn an_empty_window_has_no_rate_rather_than_a_division_by_zero() {
            let counters = OutboundVideoCounters::default();
            let s = counters.snapshot();
            let rates = s.rates_since(&s, Duration::ZERO);
            assert!(rates.fps_sent.abs() < f64::EPSILON);
            assert!(rates.bitrate_actual_kbps.abs() < f64::EPSILON);
        }
    }

    mod keyframe_detection {
        use super::super::is_keyframe;
        use elementium_codec::VideoCodec;

        #[test]
        fn vp8_reads_the_frame_tag() {
            assert!(
                is_keyframe(VideoCodec::Vp8, &[0x10, 0, 0]),
                "bit 0 clear is a key frame"
            );
            assert!(
                !is_keyframe(VideoCodec::Vp8, &[0x11, 0, 0]),
                "bit 0 set is a delta frame"
            );
            assert!(
                !is_keyframe(VideoCodec::Vp8, &[]),
                "no bytes is no keyframe"
            );
        }

        #[test]
        fn h264_finds_an_idr_after_either_start_code() {
            let idr3 = [0, 0, 1, 0x65, 0xaa];
            let idr4 = [0, 0, 0, 1, 0x65, 0xaa];
            let sps_then_idr = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x65, 9];
            let delta = [0, 0, 0, 1, 0x41, 0xaa, 0xbb];
            assert!(is_keyframe(VideoCodec::H264, &idr3));
            assert!(is_keyframe(VideoCodec::H264, &idr4));
            assert!(is_keyframe(VideoCodec::H264, &sps_then_idr));
            assert!(!is_keyframe(VideoCodec::H264, &delta));
            assert!(!is_keyframe(VideoCodec::H264, &[]));
        }

        #[test]
        fn av1_is_never_called_a_keyframe() {
            assert!(!is_keyframe(VideoCodec::Av1, &[0x10, 0, 0]));
        }
    }

    mod inbound_counters {
        use super::super::{DecryptFailure, PcDiagnostics};
        use elementium_types::MediaTrackKey;

        #[test]
        fn the_three_stage_counts_and_two_failure_kinds_are_kept_apart() {
            let diag = PcDiagnostics::default();
            let track = diag.inbound("3");
            for _ in 0..5 {
                track.record_received();
            }
            for _ in 0..3 {
                track.record_decrypted();
            }
            track.record_decoded();
            track.record_decoded();
            track.record_decrypt_failure(DecryptFailure::NoKey);
            track.record_decrypt_failure(DecryptFailure::BadKey);
            track.record_decrypt_failure(DecryptFailure::BadKey);
            track.record_keyframe_request_sent();

            let s = track.snapshot();
            assert_eq!(s.frames_received, 5);
            assert_eq!(s.frames_decrypted, 3);
            assert_eq!(s.frames_decoded, Some(2));
            assert_eq!(s.decrypt_failures_no_key, 1);
            assert_eq!(s.decrypt_failures_bad_key, 2);
            assert_eq!(s.keyframe_requests_sent, 1);
        }

        #[test]
        fn the_registry_hands_out_one_counter_per_track() {
            let diag = PcDiagnostics::default();
            diag.inbound("1").record_received();
            diag.inbound("1").record_received();
            diag.inbound("2").record_received();
            diag.outbound(MediaTrackKey::camera())
                .record_write_failure();
            diag.outbound(MediaTrackKey::screen_share())
                .record_write_failure();
            diag.outbound(MediaTrackKey::camera())
                .record_write_failure();

            let inbound = diag.inbound_snapshots();
            assert_eq!(inbound.len(), 2);
            assert_eq!(
                inbound
                    .first()
                    .map(|(m, s)| (m.as_str(), s.frames_received)),
                Some(("1", 2))
            );
            assert_eq!(
                inbound.get(1).map(|(m, s)| (m.as_str(), s.frames_received)),
                Some(("2", 1))
            );

            let outbound = diag.outbound_snapshots();
            assert_eq!(outbound.len(), 2);
            let camera = outbound.iter().find(|(k, _)| *k == MediaTrackKey::camera());
            assert_eq!(camera.map(|(_, s)| s.write_failures), Some(2));
        }
    }
}
