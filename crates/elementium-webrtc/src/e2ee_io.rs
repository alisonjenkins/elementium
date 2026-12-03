//! Shared E2EE encrypt/decrypt-or-drop logic for inbound/outbound `PcEvent`s.
//!
//! Both the native peer-connection I/O loop (`engine.rs`) and the `LiveKit` SFU transport
//! (`livekit/transport.rs`) need identical fail-closed framing around
//! [`E2eeContext::encrypt_frame`]/[`E2eeContext::decrypt_frame_any`]. This used to be
//! duplicated in both files; when the inbound fail-open bug (playing back still-encrypted
//! bytes on decrypt failure instead of dropping the frame) was fixed in one copy, the other
//! silently kept the bug. Living in one place means there's only one implementation to get
//! right and keep right.

use elementium_e2ee::{E2eeContext, MediaKind as E2eeMediaKind};

use elementium_types::{PlaintextMedia, WireMedia};

use crate::peer_connection::{PcEvent, WirePcEvent};
use crate::video_pipeline::{DecryptFailure, PcDiagnostics};

/// Whether a connection encrypts media with E2EE, or deliberately does not.
///
/// Replaces the previous `Option<E2eeContext>` used at connection-setup boundaries
/// (`Transport::new_with_e2ee`, `LiveKitRoom::connect`, `WebRtcEngine::e2ee`). `None` let
/// "unencrypted" happen by omission -- a caller that simply forgot to wire up E2EE (as
/// `commands/livekit.rs` did until this was found) type-checked identically to one that
/// deliberately chose no encryption. Naming the unencrypted state forces every call site to
/// write `ExplicitlyUnencrypted` on purpose; a forgotten wire-up is a compile error instead
/// of a silent security gap.
#[derive(Clone, Default)]
pub enum EncryptionPolicy {
    /// No E2EE: media is sent/received as-is (still protected by DTLS-SRTP transport
    /// encryption, but not by the app-layer E2EE key).
    #[default]
    ExplicitlyUnencrypted,
    /// E2EE active with the given context.
    Encrypted(E2eeContext),
}

impl EncryptionPolicy {
    /// Borrow the active `E2eeContext`, or `None` if explicitly unencrypted.
    #[must_use]
    pub const fn as_context(&self) -> Option<&E2eeContext> {
        match self {
            Self::Encrypted(ctx) => Some(ctx),
            Self::ExplicitlyUnencrypted => None,
        }
    }
}

/// How E2EE should frame a video frame of this codec.
///
/// `None` for AV1: livekit's frame cryptor refuses it outright (`av1 is not yet supported
/// for end to end encryption`), so there is no framing an Element Call peer could undo. No
/// AV1 frame can reach here today either -- the encoder for it does not exist -- but saying
/// so in the type is better than a mapping that quietly picks VP8's rules for it.
pub(crate) const fn video_media_kind(codec: elementium_codec::VideoCodec) -> Option<E2eeMediaKind> {
    match codec {
        elementium_codec::VideoCodec::Vp8 => Some(E2eeMediaKind::VideoVp8),
        elementium_codec::VideoCodec::H264 => Some(E2eeMediaKind::VideoH264),
        elementium_codec::VideoCodec::Av1 => None,
    }
}

/// Encrypt an outbound frame if E2EE is active, or drop it with a warning if encryption is
/// configured but fails -- fail-closed, never sends plaintext when E2EE is supposed to be
/// protecting the frame.
pub(crate) fn encrypt_or_drop(
    e2ee: Option<&E2eeContext>,
    data: PlaintextMedia,
    kind: E2eeMediaKind,
    label: &str,
) -> Option<WireMedia> {
    note_outbound_video_framing(&data, kind);
    let Some(ctx) = e2ee else {
        // Deliberate unencrypted send: named at the call into `WireMedia` so a forgotten
        // key can never silently become "shipped plaintext" -- it has to be written down.
        return Some(WireMedia::deliberately_unencrypted(data));
    };
    ctx.encrypt_frame(&data, kind).map_or_else(
        || {
            report_encrypt_failure(label);
            None
        },
        Some,
    )
}

/// How many outbound video frames pass between framing reports.
///
/// At 30fps this is one line every ten seconds -- enough to see the mix of key and delta
/// framing over a whole call without the log becoming the call.
const VIDEO_FRAMING_REPORT_EVERY: u64 = 300;

/// Record, throttled, how the outbound path is about to frame a video frame for E2EE.
///
/// Exists because a framing disagreement with the receiver is invisible from this side:
/// every counter stays healthy, encryption succeeds, and only the far end sees the
/// authentication failures. The frame type and computed clear-header size logged here are
/// the sender's half of that comparison -- lengths and types only, never contents.
fn note_outbound_video_framing(data: &PlaintextMedia, kind: E2eeMediaKind) {
    static FRAMES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if kind == E2eeMediaKind::Audio {
        return;
    }
    let n = FRAMES
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        .saturating_add(1);
    if n != 1 && !n.is_multiple_of(VIDEO_FRAMING_REPORT_EVERY) {
        return;
    }
    let bytes = data.as_bytes();
    tracing::info!(
        frame = n,
        frame_len = bytes.len(),
        header_size = elementium_e2ee::unencrypted_header_size(bytes, kind),
        // VP8 frame tag bit 0 (RFC 6386 §9.1): 0 = key frame. Read here the same way the
        // framing itself reads it, so the two can never disagree in the log.
        keyframe = bytes.first().is_some_and(|b| b & 0x01 == 0),
        media_kind = ?kind,
        "outbound video framing"
    );
}

/// Audio frames held while end-to-end encryption is still coming up.
///
/// One second at 20ms a frame. Enough to cover the gap measured in a real call -- 420ms
/// between the first captured frame and a context that could encrypt it -- with room to
/// spare, and small enough that a call where encryption never becomes possible holds a
/// second of audio and no more.
const STARTUP_HOLD_FRAMES: usize = 50;

/// Holds outbound audio across the moment end-to-end encryption becomes possible.
///
/// A call starts capturing before the SFU has said who we are and before the first key
/// arrives, and until both are true no frame can be encrypted. Those frames used to be
/// dropped: 21 of them in a measured call, 420ms of audio, which is the front of whatever
/// the user said first.
///
/// Holding is bounded to the startup window by construction rather than by a timer: once
/// one frame has encrypted successfully, encryption is possible, and any later failure is
/// a real failure that must still drop. So this can never turn a broken call into a
/// growing backlog.
///
/// Safe because the outbound RTP timestamp comes from a frame counter, not from the clock
/// at write time -- see `write_audio`. Released frames therefore carry the timestamps they
/// would have had, and arrive as one small burst that a jitter buffer absorbs, rather than
/// as audio claiming to be from the wrong moment.
///
/// Audio only. A held video frame is worse than a dropped one: it is large, it is stale by
/// the time it is released, and the next keyframe supersedes it anyway.
#[derive(Debug, Default)]
pub(crate) struct StartupHold {
    held: std::collections::VecDeque<PlaintextMedia>,
    /// Set once a frame has encrypted, after which nothing is held.
    encrypting: bool,
    /// Frames given up because the hold was full before encryption became possible.
    overflowed: u64,
}

impl StartupHold {
    /// Encrypt an outbound audio frame, releasing anything held once that becomes possible.
    ///
    /// Returns the frames to write, in order: everything held, then this one.
    pub(crate) fn encrypt_audio(
        &mut self,
        e2ee: Option<&E2eeContext>,
        data: PlaintextMedia,
    ) -> Vec<WireMedia> {
        let Some(ctx) = e2ee else {
            return vec![WireMedia::deliberately_unencrypted(data)];
        };
        let Some(encrypted) = ctx.encrypt_frame(&data, E2eeMediaKind::Audio) else {
            if self.encrypting {
                // Encryption has worked before, so this is a fault rather than a start-up
                // race, and holding it would only delay the loss.
                report_encrypt_failure("audio");
            } else if self.held.len() >= STARTUP_HOLD_FRAMES {
                self.held.pop_front();
                self.overflowed = self.overflowed.saturating_add(1);
                self.held.push_back(data);
                report_hold_overflow(self.overflowed);
            } else {
                self.held.push_back(data);
            }
            return Vec::new();
        };

        if self.held.is_empty() {
            self.encrypting = true;
            return vec![encrypted];
        }

        let waiting = self.held.len();
        let mut out = Vec::with_capacity(waiting.saturating_add(1));
        for frame in std::mem::take(&mut self.held) {
            if let Some(wire) = ctx.encrypt_frame(&frame, E2eeMediaKind::Audio) {
                out.push(wire);
            }
        }
        tracing::info!(
            released = out.len(),
            held = waiting,
            overflowed = self.overflowed,
            "E2EE became possible; releasing the audio held while it came up"
        );
        self.encrypting = true;
        out.push(encrypted);
        out
    }
}

/// Report a full hold, throttled: it fills at fifty frames a second once it starts.
fn report_hold_overflow(overflowed: u64) {
    if overflowed == 1 || overflowed.is_multiple_of(ENCRYPT_FAILURE_REPORT_EVERY) {
        tracing::warn!(
            overflowed,
            held_frames = STARTUP_HOLD_FRAMES,
            "E2EE has not become possible within a second of audio; dropping the oldest held              frames"
        );
    }
}

/// How many dropped frames pass between reports once the first few are past.
///
/// A failure here is per frame: fifty audio frames a second, indefinitely. One real call
/// wrote this warning 44,743 times, which buried every other line in the log at exactly
/// the moment the log was the only way to find out what was wrong. The first few are what
/// tell you it started; a running count is what tells you it never stopped.
const ENCRYPT_FAILURE_REPORT_EVERY: u64 = 500;

/// Report a frame that could not be encrypted, without flooding the log.
fn report_encrypt_failure(label: &str) {
    static FAILURES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let count = FAILURES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if count < 3 || count.is_multiple_of(ENCRYPT_FAILURE_REPORT_EVERY) {
        tracing::warn!(
            reason = "e2ee_encrypt_failed",
            label,
            dropped_so_far = count.saturating_add(1),
            "Dropping outbound frame: E2EE encryption failed"
        );
    }
}

/// Carry a non-media event across the encryption boundary unchanged.
///
/// Non-media variants carry no payload. Written out explicitly rather than via a catch-all:
/// the payload type differs on each side, so the compiler forces every variant to be
/// considered whenever one is added.
fn passthrough(event: WirePcEvent) -> Option<PcEvent> {
    match event {
        PcEvent::IceConnectionStateChange(s) => Some(PcEvent::IceConnectionStateChange(s)),
        PcEvent::ConnectionStateChange(s) => Some(PcEvent::ConnectionStateChange(s)),
        PcEvent::IceCandidate(c) => Some(PcEvent::IceCandidate(c)),
        PcEvent::IceGatheringComplete => Some(PcEvent::IceGatheringComplete),
        PcEvent::KeyframeRequested { mid } => Some(PcEvent::KeyframeRequested { mid }),
        PcEvent::Connected => Some(PcEvent::Connected),
        PcEvent::RemoteTrackAdded {
            mid,
            kind,
            stream_id,
        } => Some(PcEvent::RemoteTrackAdded {
            mid,
            kind,
            stream_id,
        }),
        PcEvent::EgressStats {
            mid,
            loss,
            rtt_ms,
            packets,
            nacks,
        } => Some(PcEvent::EgressStats {
            mid,
            loss,
            rtt_ms,
            packets,
            nacks,
        }),
        PcEvent::AudioData { .. } | PcEvent::VideoData { .. } => None,
    }
}

/// Attempt to decrypt an inbound audio/video event if E2EE is active.
///
/// Uses `decrypt_frame_from_stream`, which tries all known participant keys, since the SFU
/// does not say which participant sent a frame -- but tries the one that last decrypted the
/// same `mid` first, so a healthy call spends one key attempt per frame, not one per
/// participant.
///
/// Returns `None` to drop the event (E2EE active but decryption failed) rather than passing
/// through still-encrypted/undecryptable bytes as if they were valid media -- feeding
/// ciphertext straight to the Opus/VP8 decoder produces garbage output (audible as noise),
/// which is worse than silently dropping the frame.
pub(crate) fn maybe_decrypt_event(
    event: WirePcEvent,
    e2ee: Option<&E2eeContext>,
    diagnostics: &PcDiagnostics,
) -> Option<PcEvent> {
    let Some(ctx) = e2ee else {
        // No E2EE context: media is passed through byte-for-byte. That is correct only if
        // the *remote* is also sending unencrypted. If the remote is encrypting (as
        // Element Call / MatrixRTC does by default), this hands raw ciphertext to the
        // Opus/VP8 decoder -- and libopus turns that into noise rather than an error, so
        // it surfaces as unexplained "digital screeching" with a clean-looking log.
        // Warned once per process (not per frame) so the condition is impossible to miss
        // without drowning the log at 50 frames/sec.
        return match event {
            PcEvent::AudioData {
                mid,
                data,
                contiguous,
            } => {
                static WARNED: std::sync::Once = std::sync::Once::new();
                WARNED.call_once(|| {
                    tracing::warn!(
                        "Inbound audio is being passed through WITHOUT decryption (no E2EE key \
                         configured). If the remote peer is encrypting, the decoder is being fed \
                         ciphertext and will output noise."
                    );
                });
                Some(PcEvent::AudioData {
                    mid,
                    data: PlaintextMedia::assume_peer_sends_unencrypted(data),
                    contiguous,
                })
            }
            PcEvent::VideoData { mid, data, codec, contiguous } => {
                let track = diagnostics.inbound(&mid);
                track.record_received();
                track.record_decrypted();
                Some(PcEvent::VideoData {
                    mid,
                    data: PlaintextMedia::assume_peer_sends_unencrypted(data),
                    codec,
                    contiguous,
                })
            }
            other => passthrough(other),
        };
    };

    match event {
        PcEvent::AudioData {
            mid,
            data,
            contiguous,
        } => {
            match ctx.decrypt_frame_from_stream(&data, E2eeMediaKind::Audio, &mid) {
                Ok(Some(decrypted)) => Some(PcEvent::AudioData {
                    mid,
                    data: decrypted,
                    contiguous,
                }),
                Ok(None) => None,
                Err(e) => {
                    // Throttled: one real call produced hundreds of identical lines, which
                    // buries the events either side of it. The interesting fact was never
                    // the count but that it happened at all, and which key index the sender
                    // used -- which `decrypt_frame_any` reports on its own throttle.
                    if should_report_drop() {
                        tracing::warn!(
                            %mid,
                            reason = %e,
                            "E2EE dropping inbound audio frame: decrypt failed"
                        );
                    }
                    None
                }
            }
        }
        PcEvent::VideoData { mid, data, codec, contiguous } => {
            let track = diagnostics.inbound(&mid);
            track.record_received();
            // The framing has to match the codec that was sent, not the one we usually
            // send. VP8 and H.264 size their clear-text header differently and H.264
            // RBSP-escapes its ciphertext, so decrypting an H.264 frame as VP8 authenticates
            // against the wrong bytes and fails every time -- at the receiver only, which is
            // precisely the failure the sending side cannot see.
            let Some(kind) = video_media_kind(codec) else {
                if should_report_drop() {
                    tracing::warn!(
                        %mid,
                        ?codec,
                        "E2EE dropping inbound video frame: no framing defined for this codec"
                    );
                }
                return None;
            };
            match ctx.decrypt_frame_from_stream(&data, kind, &mid) {
                Ok(Some(decrypted)) => {
                    track.record_decrypted();
                    Some(PcEvent::VideoData { mid, data: decrypted, codec, contiguous })
                }
                Ok(None) => {
                    track.record_decrypt_failure(DecryptFailure::NoKey);
                    None
                }
                Err(e) => {
                    track.record_decrypt_failure(DecryptFailure::BadKey);
                    // Throttled: one real call produced hundreds of identical lines, which
                    // buries the events either side of it. The interesting fact was never
                    // the count but that it happened at all, and which key index the sender
                    // used -- which `decrypt_frame_any` reports on its own throttle.
                    if should_report_drop() {
                        tracing::warn!(
                            %mid,
                            reason = %e,
                            "E2EE dropping inbound video frame: decrypt failed"
                        );
                    }
                    None
                }
            }
        }
        other => passthrough(other),
    }
}

/// Whether this dropped frame is worth a line in the log.
///
/// The first always is: the transition from working to not is the moment worth seeing.
/// After that every 500th, which at roughly 50 frames a second per stream is one line every
/// ten seconds -- enough to show the fault persisting, little enough to read past.
fn should_report_drop() -> bool {
    static DROPPED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = DROPPED
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        .saturating_add(1);
    n == 1 || n.is_multiple_of(500)
}

#[cfg(test)]
mod tests {
    use elementium_e2ee::E2eeOptions;
    use elementium_observability_test::LogCapture;

    use super::*;

    /// The default `EncryptionPolicy` must be the explicit unencrypted variant, not a bare
    /// absence -- this is the whole point of the type: a connection wired up without
    /// deliberately choosing a policy gets a named, greppable "unencrypted" state instead
    /// of silently defaulting through an `Option::None`.
    #[test]
    fn default_policy_is_explicitly_unencrypted() {
        assert!(matches!(
            EncryptionPolicy::default(),
            EncryptionPolicy::ExplicitlyUnencrypted
        ));
        assert!(EncryptionPolicy::default().as_context().is_none());
    }

    #[test]
    #[allow(clippy::expect_used)]
    fn encrypted_policy_exposes_its_context() {
        let ctx = E2eeContext::new(E2eeOptions::default());
        let policy = EncryptionPolicy::Encrypted(ctx);
        assert!(policy.as_context().is_some());
    }

    /// Regression test for the outbound fail-open E2EE bug: when a frame can't be encrypted
    /// (e.g. no key set for the local participant), `encrypt_or_drop` must drop it rather
    /// than let it through as plaintext, and must emit a structured "frame dropped" warning
    /// with a `reason` field so the drop is visible in logs, not just inferred from an
    /// absent return value.
    #[test]
    #[allow(clippy::expect_used)]
    fn encrypt_or_drop_emits_structured_warning_when_no_key_set() {
        // No key set for any participant -> encrypt_frame returns None.
        let ctx = E2eeContext::new(E2eeOptions::default());
        let capture = LogCapture::new();

        let result = capture.run(|| {
            encrypt_or_drop(
                Some(&ctx),
                PlaintextMedia::from_encoder(b"plaintext-frame".to_vec()),
                E2eeMediaKind::Audio,
                "audio",
            )
        });

        // Fail closed: the frame must be dropped, never sent as plaintext.
        assert!(result.is_none());

        let event = capture
            .find_event("Dropping outbound frame")
            .expect("a structured 'frame dropped' warning should have been emitted");
        assert_eq!(event.level, tracing::Level::WARN);
        assert!(event.field("reason").is_some());
        assert_eq!(event.field("label"), Some("audio"));
    }

    /// The startup race this exists for: audio captured before a key arrives must still be
    /// sent, not discarded. A measured call lost 420ms of speech to it.
    #[test]
    fn audio_captured_before_the_key_arrives_is_released_once_it_lands() {
        let ctx = E2eeContext::new(E2eeOptions::default());
        ctx.set_local_identity("alice");
        let mut hold = StartupHold::default();

        for i in 0..5_u8 {
            let out = hold.encrypt_audio(Some(&ctx), PlaintextMedia::from_encoder(vec![i; 40]));
            assert!(out.is_empty(), "nothing can be sent before there is a key");
        }

        ctx.set_key("alice", 0, &[9_u8; 16]);
        let out = hold.encrypt_audio(Some(&ctx), PlaintextMedia::from_encoder(vec![99; 40]));
        assert_eq!(
            out.len(),
            6,
            "the five held frames and this one must all be sent, in order"
        );
    }

    /// Once encryption has worked, a later failure is a fault and must not be buffered:
    /// holding it would turn a broken call into a growing backlog of stale audio.
    #[test]
    fn a_failure_after_encryption_started_is_dropped_not_held() {
        let ctx = E2eeContext::new(E2eeOptions::default());
        ctx.set_local_identity("alice");
        ctx.set_key("alice", 0, &[9_u8; 16]);
        let mut hold = StartupHold::default();

        assert_eq!(
            hold.encrypt_audio(Some(&ctx), PlaintextMedia::from_encoder(vec![1; 40]))
                .len(),
            1
        );

        // A context that can no longer encrypt: a fresh one with no key at all.
        let broken = E2eeContext::new(E2eeOptions::default());
        let out = hold.encrypt_audio(Some(&broken), PlaintextMedia::from_encoder(vec![2; 40]));
        assert!(out.is_empty(), "the frame is dropped");
        // And nothing accumulated: the next success releases only itself.
        assert_eq!(
            hold.encrypt_audio(Some(&ctx), PlaintextMedia::from_encoder(vec![3; 40]))
                .len(),
            1,
            "a dropped frame must not reappear later"
        );
    }

    /// A call where encryption never becomes possible must not grow without bound.
    #[test]
    fn the_hold_is_bounded() {
        let ctx = E2eeContext::new(E2eeOptions::default());
        ctx.set_local_identity("alice");
        let mut hold = StartupHold::default();
        for i in 0..(STARTUP_HOLD_FRAMES + 25) {
            let byte = u8::try_from(i % 250).unwrap_or(0);
            assert!(
                hold.encrypt_audio(Some(&ctx), PlaintextMedia::from_encoder(vec![byte; 40]))
                    .is_empty()
            );
        }

        ctx.set_key("alice", 0, &[9_u8; 16]);
        let out = hold.encrypt_audio(Some(&ctx), PlaintextMedia::from_encoder(vec![7; 40]));
        assert_eq!(
            out.len(),
            STARTUP_HOLD_FRAMES + 1,
            "a second of audio is kept and no more"
        );
    }

    /// Sanity check: when no E2EE context is configured at all, `encrypt_or_drop` passes the
    /// frame through unmodified and emits no drop warning.
    #[test]
    fn encrypt_or_drop_passes_through_when_no_e2ee_configured() {
        let capture = LogCapture::new();
        let result = capture.run(|| {
            encrypt_or_drop(
                None,
                PlaintextMedia::from_encoder(b"plaintext-frame".to_vec()),
                E2eeMediaKind::Audio,
                "audio",
            )
        });
        assert_eq!(
            result.map(WireMedia::into_bytes),
            Some(b"plaintext-frame".to_vec())
        );
        assert!(capture.find_event("Dropping outbound frame").is_none());
    }

    /// Regression test for the INBOUND fail-open E2EE bug (the actual root cause of a
    /// real-world "digital screeching" audio report): when an inbound frame can't be
    /// decrypted (e.g. no participant keys known at all), `maybe_decrypt_event` must drop
    /// the event rather than passing the still-encrypted bytes through as if they were valid
    /// media -- feeding ciphertext to an Opus/VP8 decoder produces audible garbage, not a
    /// clean error. This exact bug existed independently in two separate, duplicated
    /// implementations (`engine.rs` and `livekit/transport.rs`) before both were unified to
    /// call this shared function.
    #[test]
    #[allow(clippy::expect_used)]
    fn maybe_decrypt_event_drops_audio_when_no_keys_known() {
        let ctx = E2eeContext::new(E2eeOptions::default());
        let capture = LogCapture::new();

        let result = capture.run(|| {
            maybe_decrypt_event(
                PcEvent::AudioData {
                    mid: "1".to_string(),
                    data: WireMedia::from_network(b"ciphertext-looking-bytes".to_vec()),
                    contiguous: true,
                },
                Some(&ctx),
                &PcDiagnostics::default(),
            )
        });

        // Fail closed: the event must be dropped, never forwarded as if it were decrypted.
        assert!(result.is_none());
    }

    /// Positive path: with a correctly configured key, `maybe_decrypt_event` returns the
    /// real decrypted plaintext, not the still-encrypted input.
    #[test]
    #[allow(clippy::expect_used, clippy::panic)]
    fn maybe_decrypt_event_decrypts_with_known_key() {
        let sender = E2eeContext::new(E2eeOptions::default());
        sender.set_local_identity("alice");
        sender.set_key("alice", 0, b"test-key-material-1234567890abc");
        let plaintext = b"hello-from-alice";
        let encrypted = sender
            .encrypt_frame(
                &PlaintextMedia::from_encoder(plaintext.to_vec()),
                elementium_e2ee::MediaKind::Audio,
            )
            .expect("encrypt should succeed with a key set");

        let receiver = E2eeContext::new(E2eeOptions::default());
        receiver.set_key("alice", 0, b"test-key-material-1234567890abc");

        let result = maybe_decrypt_event(
            PcEvent::AudioData {
                mid: "1".to_string(),
                data: encrypted,
                contiguous: true,
            },
            Some(&receiver),
            &PcDiagnostics::default(),
        );
        let PcEvent::AudioData {
            data: decrypted, ..
        } = result.expect("decrypt should succeed")
        else {
            panic!("expected AudioData variant");
        };
        assert_eq!(decrypted.as_bytes(), plaintext);
    }

    /// Sanity check: when no E2EE context is configured, events pass through unmodified.
    #[test]
    #[allow(clippy::expect_used, clippy::panic)]
    fn maybe_decrypt_event_passes_through_when_no_e2ee_configured() {
        let event = PcEvent::AudioData {
            mid: "1".to_string(),
            data: WireMedia::from_network(b"raw-unencrypted-opus".to_vec()),
            contiguous: true,
        };
        let result = maybe_decrypt_event(event, None, &PcDiagnostics::default());
        let PcEvent::AudioData { data, .. } = result.expect("no-op passthrough should return Some")
        else {
            panic!("expected AudioData variant");
        };
        assert_eq!(data.as_bytes(), b"raw-unencrypted-opus");
    }

    fn video_frame(mid: &str, data: WireMedia) -> WirePcEvent {
        WirePcEvent::VideoData {
            mid: mid.to_string(),
            data,
            codec: elementium_codec::VideoCodec::Vp8,
            contiguous: true,
        }
    }

    /// A VP8 key frame is 10 bytes of clear header then payload.
    fn vp8_plaintext() -> PlaintextMedia {
        PlaintextMedia::from_encoder([&[0x10_u8; 10][..], b"payload-bytes"].concat())
    }

    #[test]
    #[allow(clippy::expect_used)]
    fn inbound_video_is_counted_received_and_decrypted_with_the_right_key() {
        let sender = E2eeContext::new(E2eeOptions::default());
        sender.set_local_identity("alice");
        sender.set_key("alice", 0, b"test-key-material-1234567890abc");
        let encrypted = sender
            .encrypt_frame(&vp8_plaintext(), elementium_e2ee::MediaKind::VideoVp8)
            .expect("encrypt");
        let receiver = E2eeContext::new(E2eeOptions::default());
        receiver.set_key("alice", 0, b"test-key-material-1234567890abc");
        let diagnostics = PcDiagnostics::default();

        let out = maybe_decrypt_event(video_frame("3", encrypted), Some(&receiver), &diagnostics);

        assert!(out.is_some());
        let s = diagnostics.inbound("3").snapshot();
        assert_eq!((s.frames_received, s.frames_decrypted), (1, 1));
        assert_eq!(
            (s.decrypt_failures_no_key, s.decrypt_failures_bad_key),
            (0, 0)
        );
    }

    #[test]
    #[allow(clippy::expect_used)]
    fn a_frame_with_no_key_known_is_a_no_key_failure() {
        let sender = E2eeContext::new(E2eeOptions::default());
        sender.set_local_identity("alice");
        sender.set_key("alice", 0, b"test-key-material-1234567890abc");
        let encrypted = sender
            .encrypt_frame(&vp8_plaintext(), elementium_e2ee::MediaKind::VideoVp8)
            .expect("encrypt");
        let receiver = E2eeContext::new(E2eeOptions::default());
        let diagnostics = PcDiagnostics::default();

        let out = maybe_decrypt_event(video_frame("3", encrypted), Some(&receiver), &diagnostics);

        assert!(out.is_none());
        let s = diagnostics.inbound("3").snapshot();
        assert_eq!((s.frames_received, s.frames_decrypted), (1, 0));
        assert_eq!(
            (s.decrypt_failures_no_key, s.decrypt_failures_bad_key),
            (1, 0)
        );
    }

    #[test]
    #[allow(clippy::expect_used)]
    fn a_frame_under_the_wrong_key_is_a_bad_key_failure() {
        let sender = E2eeContext::new(E2eeOptions::default());
        sender.set_local_identity("alice");
        sender.set_key("alice", 0, b"test-key-material-1234567890abc");
        let encrypted = sender
            .encrypt_frame(&vp8_plaintext(), elementium_e2ee::MediaKind::VideoVp8)
            .expect("encrypt");
        let receiver = E2eeContext::new(E2eeOptions::default());
        receiver.set_key("alice", 0, b"a-completely-different-key-12345");
        let diagnostics = PcDiagnostics::default();

        let out = maybe_decrypt_event(video_frame("3", encrypted), Some(&receiver), &diagnostics);

        assert!(out.is_none());
        let s = diagnostics.inbound("3").snapshot();
        assert_eq!((s.frames_received, s.frames_decrypted), (1, 0));
        assert_eq!(
            (s.decrypt_failures_no_key, s.decrypt_failures_bad_key),
            (0, 1)
        );
    }

    #[test]
    fn unencrypted_inbound_video_counts_as_received_and_decrypted() {
        let diagnostics = PcDiagnostics::default();
        let frame = video_frame("5", WireMedia::from_network(b"raw".to_vec()));

        let out = maybe_decrypt_event(frame, None, &diagnostics);

        assert!(out.is_some());
        let s = diagnostics.inbound("5").snapshot();
        assert_eq!((s.frames_received, s.frames_decrypted), (1, 1));
    }

    #[test]
    fn inbound_audio_is_not_counted_as_video() {
        let diagnostics = PcDiagnostics::default();
        let audio = WirePcEvent::AudioData {
            mid: "1".to_string(),
            data: WireMedia::from_network(b"raw".to_vec()),
            contiguous: true,
        };
        let _ = maybe_decrypt_event(audio, None, &diagnostics);
        assert!(diagnostics.inbound_snapshots().is_empty());
    }
}
