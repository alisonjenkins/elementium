//! Audio playback pipeline: str0m → decode → speakers.
//!
//! The capture side (mic → Opus → peer connection) is owned by the caller; this module's
//! own former `AudioPipeline::start_capture` was dead code (never constructed anywhere) and
//! has been removed rather than left to drift out of sync with the real capture
//! implementation.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;

use elementium_codec::OpusDecoder;
use elementium_media::audio_events::{AudioCaptureEvents, EventCounter};
use elementium_media::audio_playback::AudioSink;
use elementium_types::{AudioFrame, PlaintextMedia};

use crate::peer_connection::PcEvent;
use crate::video_pipeline::{LinkHealth, PcDiagnostics, bump_optional};

/// What one outbound audio track has done, cumulative. Counters nothing feeds are `None`,
/// not zero, for the same reason as in the video snapshot.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OutboundAudioSnapshot {
    pub frames_captured: Option<u64>,
    pub frames_encoded: Option<u64>,
    pub encrypt_failures: u64,
    pub write_failures: u64,
    /// `microphone` or `screen_audio`.
    pub source: Option<String>,
    /// Capture buffer full, samples lost. `None` until a capture path reports.
    pub capture_overruns: Option<u64>,
    /// Loss and round trip from the SFU's receiver reports.
    pub link: LinkHealth,
}

/// Counters for one outbound audio track, shared between capture, encode, transport and the
/// reporter.
#[derive(Default)]
pub struct OutboundAudioCounters {
    inner: Mutex<OutboundAudioSnapshot>,
    /// The capture pipeline's own counters, once it has been attached. They are read at
    /// snapshot time, so the capture thread never takes a lock to report.
    capture: Mutex<Option<AudioCaptureEvents>>,
}

impl OutboundAudioCounters {
    fn with(&self, f: impl FnOnce(&mut OutboundAudioSnapshot)) {
        if let Ok(mut g) = self.inner.lock() {
            f(&mut g);
        }
    }

    pub fn record_captured(&self) {
        self.with(|s| bump_optional(&mut s.frames_captured));
    }

    pub fn record_encoded(&self) {
        self.with(|s| bump_optional(&mut s.frames_encoded));
    }

    pub fn record_encrypt_failure(&self) {
        self.with(|s| s.encrypt_failures = s.encrypt_failures.saturating_add(1));
    }

    pub fn record_write_failure(&self) {
        self.with(|s| s.write_failures = s.write_failures.saturating_add(1));
    }

    /// The capture buffer was full and samples were lost.
    pub fn record_capture_overrun(&self) {
        self.with(|s| bump_optional(&mut s.capture_overruns));
    }

    /// Report what `events` counts as this track's captured, encoded and overrun totals,
    /// from now on and for everything counted before.
    pub fn attach_capture_events(&self, events: AudioCaptureEvents) {
        if let Ok(mut slot) = self.capture.lock() {
            *slot = Some(events);
        }
    }

    pub fn set_source(&self, source: &str) {
        self.with(|s| s.source = Some(source.to_owned()));
    }

    /// The SFU's latest receiver report for this track.
    pub fn set_link(&self, link: LinkHealth) {
        self.with(|s| s.link = link);
    }

    #[must_use]
    pub fn snapshot(&self) -> OutboundAudioSnapshot {
        let mut snapshot = self.inner.lock().map(|g| g.clone()).unwrap_or_default();
        if let Some(events) = self.capture.lock().ok().and_then(|g| g.clone()) {
            snapshot.frames_captured =
                Some(with_attached(snapshot.frames_captured, &events.captured));
            snapshot.frames_encoded = Some(with_attached(snapshot.frames_encoded, &events.encoded));
            if let Some(overruns) = &events.overruns {
                snapshot.capture_overruns =
                    Some(with_attached(snapshot.capture_overruns, overruns));
            }
        }
        snapshot
    }
}

/// `counted` plus what an attached counter has seen: attaching makes the field reported
/// (possibly 0) even if nothing was counted by hand.
fn with_attached(counted: Option<u64>, attached: &EventCounter) -> u64 {
    counted.unwrap_or(0).saturating_add(attached.total())
}

/// What one inbound audio track has been through, cumulative.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct InboundAudioSnapshot {
    pub frames_received: u64,
    pub frames_decoded: u64,
    /// Playback ran dry. `None` until a playback path reports.
    pub playout_underruns: Option<u64>,
    /// Jitter and loss from our own receiver reports for this track.
    pub link: LinkHealth,
}

/// Counters for one inbound audio track (one `mid`).
#[derive(Default)]
pub struct InboundAudioCounters {
    inner: Mutex<InboundAudioSnapshot>,
    /// The playout buffer's own underrun count, once playback has been attached.
    playout_underruns: Mutex<Option<EventCounter>>,
}

impl InboundAudioCounters {
    fn with(&self, f: impl FnOnce(&mut InboundAudioSnapshot)) {
        if let Ok(mut g) = self.inner.lock() {
            f(&mut g);
        }
    }

    pub fn record_received(&self) {
        self.with(|s| s.frames_received = s.frames_received.saturating_add(1));
    }

    pub fn record_decoded(&self) {
        self.with(|s| s.frames_decoded = s.frames_decoded.saturating_add(1));
    }

    /// Playback needed samples and had none.
    pub fn record_playout_underrun(&self) {
        self.with(|s| bump_optional(&mut s.playout_underruns));
    }

    /// Report what `underruns` counts as this track's playout underruns, from now on and
    /// for everything counted before.
    pub fn attach_playout_underruns(&self, underruns: EventCounter) {
        if let Ok(mut slot) = self.playout_underruns.lock() {
            *slot = Some(underruns);
        }
    }

    /// The receive path's latest numbers for this track.
    pub fn set_link(&self, link: LinkHealth) {
        self.with(|s| s.link = link);
    }

    #[must_use]
    pub fn snapshot(&self) -> InboundAudioSnapshot {
        let mut snapshot = self.inner.lock().map(|g| *g).unwrap_or_default();
        if let Some(underruns) = self.playout_underruns.lock().ok().and_then(|g| g.clone()) {
            snapshot.playout_underruns =
                Some(with_attached(snapshot.playout_underruns, &underruns));
        }
        snapshot
    }
}

/// Whether these bytes really are an Opus packet, checked before decoding them.
///
/// `OpusDecoder::decode` is deliberately tolerant -- libopus turns corrupt input into
/// *noise* rather than erroring -- so a clean decode proves nothing about the input.
/// Parsing the packet's own framing does: real Opus reports a legal sample count (960 =
/// 20ms @ 48kHz for WebRTC audio), while non-Opus bytes (e.g. still-encrypted ciphertext
/// passed through because no E2EE key was configured) fail to parse or report nonsense.
///
/// This is the runtime half of the guarantee whose compile-time half is
/// [`PlaintextMedia`]: the type proves the bytes crossed the decryption boundary, this
/// proves the peer's idea of "plaintext" matches ours. Failing it means playing the bytes
/// would emit noise at the user, so the caller drops the packet instead.
fn is_decodable_opus(
    decoder: &OpusDecoder,
    packet: &PlaintextMedia,
    pc_id: &str,
    mid: &str,
) -> bool {
    let toc_byte = packet.as_bytes().first().copied().unwrap_or(0);
    match decoder.packet_sample_count(packet) {
        Ok(_) => true,
        Err(e) => {
            // Throttled: if this fires it fires for every packet (~50/sec), and the
            // condition is a persistent misconfiguration, not a transient glitch.
            static WARNED: std::sync::Once = std::sync::Once::new();
            WARNED.call_once(|| {
                tracing::error!(
                    pc_id,
                    mid,
                    opus_len = packet.len(),
                    toc_byte,
                    error = %e,
                    "Inbound audio is NOT valid Opus -- dropping it rather than playing noise. \
                     Most likely it is still encrypted (no E2EE key configured for this peer)."
                );
            });
            false
        }
    }
}

/// Everything the playback thread keeps per remote track (`mid`), looked up once per packet
/// instead of re-derived from the mid each time.
struct TrackPlayback {
    /// One decoder per track: Opus decoding is stateful, see [`start_playback_with_diagnostics`].
    decoder: Option<OpusDecoder>,
    counters: Option<Arc<InboundAudioCounters>>,
    /// `{pc_id}-{mid}`, the mixer's key for this track.
    track_id: String,
    /// Bumped by the output callback each time this track's buffer runs dry.
    underruns: EventCounter,
}

impl TrackPlayback {
    fn new(pc_id: &str, mid: &str, diagnostics: Option<&PcDiagnostics>) -> Self {
        let underruns = EventCounter::default();
        let counters = diagnostics.map(|d| d.inbound_audio(mid));
        if let Some(c) = &counters {
            c.attach_playout_underruns(underruns.clone());
        }
        Self {
            decoder: None,
            counters,
            track_id: format!("{pc_id}-{mid}"),
            underruns,
        }
    }
}

/// One line per decoded frame, including its peak amplitude so silent or garbage decodes
/// are visible without having to listen to the audio to know something is wrong.
fn log_decoded_frame(
    pc_id: &str,
    mid: &str,
    count: u64,
    opus_packet: &PlaintextMedia,
    decoded_frame: &AudioFrame,
) {
    let peak = decoded_frame
        .data
        .iter()
        .fold(0.0_f32, |acc, s| acc.max(s.abs()));
    let clipped = decoded_frame.data.iter().filter(|s| s.abs() >= 1.0).count();
    tracing::info!(
        pc_id,
        mid,
        count,
        opus_len = opus_packet.len(),
        decoded_samples = decoded_frame.data.len(),
        decoded_sample_rate = decoded_frame.sample_rate,
        decoded_channels = decoded_frame.channels,
        peak_amplitude = peak,
        clipped_samples = clipped,
        "Decoded inbound Opus audio frame"
    );
}

/// Start the playback pipeline: peer connection → Opus decode → speakers.
///
/// `event_rx` provides audio data events from the I/O loop. `player` is a handle to the
/// audio output stream to play decoded frames to -- shared across every
/// `PeerConnection` in the same engine (see
/// [`crate::engine::WebRtcEngine::shared_audio_player`]), not one per connection: a call
/// can involve more than one native `PeerConnection`, and giving each its own output
/// stream meant two independent cpal streams wrote to the same physical device
/// concurrently, a real confirmed cause of audio glitching separate from decode
/// correctness.
///
/// Failures inside the spawned playback thread (decoder setup) are logged rather than
/// propagated, since the thread runs independently of the caller and outlives this call --
/// there is no `Err` this function can ever produce. A `Result` that is always `Ok` taught
/// every caller to write error handling that could never run; see
/// `specs/BACKLOG-2026-08-09-errors.md` X4.
pub fn start_playback(event_rx: mpsc::Receiver<PcEvent>, pc_id: String, player: AudioSink) {
    start_playback_with_diagnostics(event_rx, pc_id, player, None);
}

/// [`start_playback`], counting what it receives and decodes into `diagnostics` so the
/// call-diagnostics line can show where inbound audio is lost.
pub fn start_playback_with_diagnostics(
    mut event_rx: mpsc::Receiver<PcEvent>,
    pc_id: String,
    player: AudioSink,
    diagnostics: Option<Arc<PcDiagnostics>>,
) {
    std::thread::spawn(move || {
        // AudioSink::play() resamples/remixes to the device's actual negotiated
        // rate/channels internally, so the decoder can stay fixed at Opus's native
        // 48kHz/stereo regardless of what the output device negotiates -- no manual
        // resample/remix step needed here.
        let play_rate = player.sample_rate();
        let play_channels = player.channels();

        // One decoder per remote track (`mid`), not one shared decoder for the whole PC.
        //
        // A single `PeerConnection` can carry more than one remote audio track -- e.g. two
        // participants' audio bundled onto one connection in a mesh call, confirmed from a
        // real session log. Opus decoding is stateful (LPC history, packet-loss
        // concealment); feeding packets from two independent encoder streams through one
        // decoder in whatever order they happen to arrive corrupts both streams' decoded
        // output. This was the actual root cause of a real "digital screeching" bug report
        // that survived an earlier E2EE-only fix.
        let mut tracks: HashMap<String, TrackPlayback> = HashMap::new();

        tracing::info!(pc_id, play_rate, play_channels, "Audio playback started");
        let mut decoded_count: u64 = 0;
        // How many distinct remote tracks have shown up on this PC's audio playback --
        // observability for the "one PC carries more than one remote track" scenario
        // that caused the per-mid decoder bug, so it's visible in logs going forward
        // instead of having to be inferred from raw SDP dumps.
        let mut seen_mids: std::collections::HashSet<String> = std::collections::HashSet::new();

        // Blocks until a frame arrives rather than polling and sleeping. The old shape
        // woke two hundred times a second to find nothing, took a lock per packet, and --
        // because `try_recv().ok()` renders "closed" and "empty" identically -- never
        // noticed the channel had closed. One such thread was left spinning for the life
        // of the process per peer connection, and a call that reconnects creates several.
        while let Some(event) = event_rx.blocking_recv() {
            // `contiguous` intentionally unused -- see the comment below on why
            // gap-triggered concealment is disabled. Audio is the only kind routed to
            // this pipeline; anything else is a caller mistake with nothing useful to do.
            let PcEvent::AudioData {
                mid,
                data: opus_packet,
                contiguous: _,
            } = event
            else {
                continue;
            };
            let track = tracks
                .entry(mid.clone())
                .or_insert_with(|| TrackPlayback::new(&pc_id, &mid, diagnostics.as_deref()));
            if let Some(c) = &track.counters {
                c.record_received();
            }
            {
                let is_new_track = seen_mids.insert(mid.clone());
                if is_new_track {
                    tracing::info!(
                        pc_id,
                        mid,
                        distinct_tracks_seen = seen_mids.len(),
                        "New audio track mid observed on this PC's playback pipeline"
                    );
                }

                if track.decoder.is_none() {
                    match OpusDecoder::new(48000, 2) {
                        Ok(d) => track.decoder = Some(d),
                        Err(e) => {
                            tracing::error!(pc_id, mid, error = %e, "Failed to create Opus decoder for track");
                            continue;
                        }
                    }
                }
                let TrackPlayback {
                    decoder,
                    counters,
                    track_id,
                    underruns,
                } = track;
                let Some(decoder) = decoder.as_mut() else {
                    continue;
                };

                // Gap-triggered Opus PLC (calling `OpusDecoder::conceal` when str0m
                // reports `contiguous == false`) was tried and reverted: a test
                // (`interleaved_plc_calls_corrupt_subsequent_real_decodes`,
                // elementium-codec/opus_codec.rs) proved `conceal()` corrupts the
                // *next real packet's* decode, not just the concealment frame itself,
                // and the corruption doesn't heal on its own. str0m's own docs on
                // `MediaData::contiguous` warn "For audio this flag most likely
                // doesn't matter", so there was no reliable way to know the flag
                // wasn't firing on a healthy connection -- and the failure mode
                // (silent corruption of real audio) was worse than the gap it was
                // meant to smooth over.

                // Fail closed: never hand non-Opus bytes to the decoder, because it
                // renders them as noise instead of rejecting them. Silence is a far
                // better failure mode than screeching at the user.
                if !is_decodable_opus(decoder, &opus_packet, &pc_id, &mid) {
                    continue;
                }

                // Decode the Opus packet. 960 samples per channel (20ms at 48kHz) is what
                // is expected, not a limit: a longer packet comes back at its own length.
                match decoder.decode(&opus_packet, 960) {
                    Ok(decoded_frame) => {
                        decoded_count = decoded_count.saturating_add(1);
                        if let Some(c) = counters {
                            c.record_decoded();
                        }
                        // Logged on the very first frame per mid (so short test calls
                        // still produce evidence) and then every 20th.
                        if decoded_count == 1 || decoded_count.is_multiple_of(20) {
                            log_decoded_frame(
                                &pc_id,
                                &mid,
                                decoded_count,
                                &opus_packet,
                                &decoded_frame,
                            );
                        }
                        // `{pc_id}-{mid}` uniquely identifies this remote track: one
                        // PeerConnection can carry several audio mids, and several
                        // PeerConnections share one output stream. The mixer needs
                        // this to play a track's own frames sequentially while
                        // summing distinct tracks -- see `AudioSink::play`.
                        elementium_media::audio_debug_dump::maybe_dump(
                            track_id,
                            decoded_frame.sample_rate,
                            decoded_frame.channels,
                            &decoded_frame.data,
                        );
                        player.play_counting(track_id, decoded_frame, underruns);
                    }
                    // Throttled: a packet that fails is usually one of a stream of them.
                    Err(e) if decoder.last_failure_is_reportable() => {
                        tracing::warn!(
                            pc_id,
                            mid,
                            opus_len = opus_packet.len(),
                            decode_failures = decoder.decode_failures(),
                            error = %e,
                            "Failed to decode inbound Opus frame, dropping"
                        );
                    }
                    Err(_) => {}
                }
            }
        }

        tracing::info!(
            pc_id,
            decoded_count,
            "Audio playback stopped: the event channel closed"
        );
    });
}
