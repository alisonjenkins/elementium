//! The seam between call logic (`MatrixRTC`, keys, participants) and the media transport.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use elementium_types::{PlaintextMedia, VideoPicture};

use crate::codec::{CodecImpl, VideoCodec};
use crate::share_audio::AudioScope;
use crate::{BoxError, BoxFuture, MaybeSend, MaybeSync};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CallMediaCaps {
    /// Frames are end-to-end encrypted with keys from the key ring.
    pub frame_e2ee: bool,
    pub screen_share: bool,
}

/// Where and how to join an SFU. The token is a credential: `Debug` hides it, and `url` must
/// not carry one.
#[derive(Clone, PartialEq, Eq)]
pub struct SfuGrant {
    pub url: String,
    pub token: String,
}

impl fmt::Debug for SfuGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SfuGrant")
            .field("url", &self.url)
            .field("token", &"<redacted>")
            .finish()
    }
}

/// User id and device id. Neither is secret.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ParticipantId {
    pub user_id: String,
    pub device_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TrackKind {
    Camera,
    Screen,
    Microphone,
    ScreenAudio,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TrackId(pub String);

/// A frame-encryption key. `Debug` hides the bytes and the bytes are wiped when the key drops.
#[derive(Clone, PartialEq, Eq)]
pub struct FrameKey(Vec<u8>);

impl Drop for FrameKey {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.0);
    }
}

impl FrameKey {
    #[must_use]
    pub const fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    #[must_use]
    pub fn expose(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for FrameKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FrameKey(<{} bytes>)", self.0.len())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    #[error("the SFU rejected the grant")]
    Unauthorized,
    #[error("could not reach the SFU at {url}")]
    Unreachable {
        url: String,
        #[source]
        source: BoxError,
    },
    #[error("timed out connecting to the SFU at {url}")]
    TimedOut { url: String },
    #[error("the SFU signalling failed")]
    Signalling {
        #[source]
        source: BoxError,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("the session is closed")]
    Closed,
    #[error("no track {track_id:?} in this session")]
    TrackNotFound { track_id: TrackId },
    #[error("no participant {participant:?} in this session")]
    ParticipantNotFound { participant: ParticipantId },
    #[error("this transport cannot carry {track:?}")]
    Unsupported { track: TrackKind },
    #[error("the transport rejected frame key {index}")]
    KeyRejected { index: u8 },
    /// The caller dictated a video codec the SFU does not let this client publish.
    #[error("the call does not allow publishing {codec:?}")]
    CodecNotAllowed { codec: crate::codec::VideoCodec },
    #[error("the transport failed")]
    Transport {
        #[source]
        source: BoxError,
    },
}

/// Which outbound video track the counters describe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoTrackSource {
    Camera,
    Screen,
}

/// Where outbound audio comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioTrackSource {
    Microphone,
    ScreenAudio,
}

/// Counters per outbound video track (contracts/call-diagnostics.md, field for field).
#[derive(Debug, Clone, PartialEq)]
pub struct OutboundVideoStats {
    pub track: VideoTrackSource,
    pub frames_captured: u64,
    pub frames_encoded: u64,
    pub frames_dropped_pacer: u64,
    pub keyframes_encoded: u64,
    pub keyframe_requests_received: u64,
    /// Requests that produced a keyframe within one second.
    pub keyframe_requests_answered: u64,
    pub bitrate_target_kbps: u32,
    pub bitrate_actual_kbps: u32,
    pub encrypt_failures: u64,
    pub write_failures: u64,
    pub encoder_kind: CodecImpl,
    pub fps_sent: f32,
    /// Pictures per second the capture handed over, over the same window. Below `fps_sent`
    /// when a still source's last picture is being repeated.
    pub fps_captured: f32,
    /// `None` until the SFU has sent a receiver report.
    pub packet_loss_pct: Option<f32>,
    /// `None` until the SFU has sent a receiver report.
    pub rtt_ms: Option<f32>,
}

/// Counters per outbound audio track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboundAudioStats {
    pub frames_captured: u64,
    pub frames_encoded: u64,
    pub encrypt_failures: u64,
    pub write_failures: u64,
    pub source: AudioTrackSource,
    /// Set for screen audio only.
    pub audio_scope: Option<AudioScope>,
    /// Capture buffer was full and samples were lost.
    pub capture_overruns: u64,
}

/// Counters per inbound track. The three frame counts let a reader see which stage lost a
/// frame; missing and wrong keys are separate faults.
#[derive(Debug, Clone, PartialEq)]
pub struct InboundTrackStats {
    pub participant: ParticipantId,
    pub frames_received: u64,
    pub frames_decrypted: u64,
    pub frames_decoded: u64,
    pub decrypt_failures_no_key: u64,
    pub decrypt_failures_bad_key: u64,
    pub keyframe_requests_sent: u64,
    /// Video only.
    pub fps_shown: Option<f32>,
    pub jitter_ms: Option<f32>,
    pub packet_loss_pct: Option<f32>,
    /// Audio only: playback ran dry.
    pub playout_underruns: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CallState {
    #[default]
    Connecting,
    Connected,
    Reconnecting,
    Ended,
}

/// Counters per call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CallStats {
    pub state: CallState,
    pub participants: u32,
    pub own_key_index: u8,
    pub key_rotations: u64,
    pub keys_sent: u64,
    pub keys_received: u64,
    pub reconnects: u64,
}

/// Everything one structured diagnostics line reports for a call.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TransportStats {
    pub outbound_video: Vec<OutboundVideoStats>,
    pub outbound_audio: Vec<OutboundAudioStats>,
    pub inbound: Vec<InboundTrackStats>,
    pub call: CallStats,
}

/// The newest decoded frame of one video track.
///
/// The decoder overwrites the slot, so a reader that falls behind loses the stale frames
/// instead of queueing them, and neither side waits on the other for longer than a swap.
/// Clones share the slot.
///
/// The reader also says whether anyone is looking at the pictures ([`FrameSlot::set_watched`]),
/// so a decoder whose only job is this slot can rest while nobody is. A new slot is watched.
#[derive(Debug, Clone, Default)]
pub struct FrameSlot(Arc<SlotInner>);

#[derive(Debug)]
struct SlotInner {
    picture: Mutex<Option<VideoPicture>>,
    /// Cleared while the pictures cannot be seen: no tile shows them, or the window is hidden.
    watched: AtomicBool,
}

impl Default for SlotInner {
    fn default() -> Self {
        Self {
            picture: Mutex::new(None),
            watched: AtomicBool::new(true),
        }
    }
}

impl FrameSlot {
    /// Replace whatever frame is waiting.
    pub fn put(&self, frame: impl Into<VideoPicture>) {
        *self
            .0
            .picture
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(frame.into());
        // The UI draws only when something changed; a new picture is a change.
        crate::ui_wake::request();
    }

    /// Whether both handles are the same slot.
    #[must_use]
    pub fn is_same_slot(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Take the waiting frame, if a new one arrived since the last take.
    #[must_use]
    pub fn take(&self) -> Option<VideoPicture> {
        self.0
            .picture
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    /// Say whether the pictures can be seen now.
    pub fn set_watched(&self, watched: bool) {
        self.0.watched.store(watched, Ordering::Relaxed);
    }

    /// Whether the pictures can be seen now, as the reader last said.
    #[must_use]
    pub fn is_watched(&self) -> bool {
        self.0.watched.load(Ordering::Relaxed)
    }
}

/// Why a participant's media cannot be shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnsupportedReason {
    /// They send a codec this client cannot decode. `codec` is the name they announced.
    Codec { codec: String },
    /// They use an encryption setting this client does not implement. `setting` names it.
    Encryption { setting: String },
}

/// One participant's track that arrived in a form this client cannot show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsupportedMedia {
    pub participant: ParticipantId,
    pub track: TrackKind,
    pub reason: UnsupportedReason,
}

/// Why one encoded frame did not reach the transport.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum WriteError {
    /// The transport's write queue is full; the frame is lost, the caller may carry on.
    #[error("the transport's write queue is full")]
    Full,
    #[error("the session is closed")]
    Closed,
    #[error("this transport cannot write {track:?}")]
    Unsupported { track: TrackKind },
}

/// Where encoded frames of our published tracks go. Cheap to call from any thread and never
/// blocks: a capture thread must not wait on the network.
pub trait MediaWriter: MaybeSend + MaybeSync {
    /// Send one encoded frame of the published `track`. Video is written in the codec the
    /// track was published with.
    ///
    /// # Errors
    ///
    /// [`WriteError::Full`] when the transport is behind, [`WriteError::Closed`] once the
    /// session is gone.
    fn write(&self, track: TrackKind, media: PlaintextMedia) -> Result<(), WriteError>;

    /// Whether a receiver asked for a keyframe of `track` since the last call, clearing the
    /// ask. Requests that arrive close together coalesce into one `true`.
    ///
    /// Transports that never hear a request keep the default, which is always `false`.
    fn take_keyframe_request(&self, _track: TrackKind) -> bool {
        false
    }

    /// Whether a video frame written to `track` now would be sent. Publishing returns once
    /// the track is offered; until the far end answers there is nowhere to send it, and a
    /// frame written in between is accepted by [`Self::write`] and lost. A source that
    /// cannot make a keyframe on demand (OBS) asks, and holds its frames until this is
    /// `true`. Never blocks for longer than a lock.
    ///
    /// Transports that can send as soon as they publish keep the default.
    fn video_ready(&self, _track: TrackKind) -> bool {
        true
    }

    /// Tell the transport the size `track`'s encoder now produces, so what it announces to
    /// the far end matches what it sends. Called from the encoder's thread before frames of
    /// that size are written, repeatedly and with the same value: implementations must
    /// treat a repeat as free and a change as a resize. Never blocks.
    ///
    /// Transports with nothing to announce keep the default, which does nothing.
    fn announce_video_size(&self, _track: TrackKind, _width: u32, _height: u32) {}

    /// The codec `track` was published with, which every frame written to it must be in.
    /// The encoder asks before it starts, so it can only produce what the far end expects.
    ///
    /// Transports that publish only VP8 keep the default.
    fn video_codec(&self, _track: TrackKind) -> VideoCodec {
        VideoCodec::Vp8
    }
}

/// Keyframe asks from receivers (RTCP PLI/FIR), one latch per published video track.
///
/// The transport thread sets a latch; the capture thread that encodes the track takes it.
/// Neither waits on the other, so a burst of asks costs one atomic store each.
#[derive(Debug, Default)]
pub struct KeyframeRequests {
    camera: AtomicBool,
    screen: AtomicBool,
}

impl KeyframeRequests {
    const fn latch(&self, track: TrackKind) -> Option<&AtomicBool> {
        match track {
            TrackKind::Camera => Some(&self.camera),
            TrackKind::Screen => Some(&self.screen),
            TrackKind::Microphone | TrackKind::ScreenAudio => None,
        }
    }

    /// Record that a receiver wants a keyframe of `track`. Returns `false`, recording
    /// nothing, for an audio track: it has no keyframes.
    pub fn request(&self, track: TrackKind) -> bool {
        self.latch(track).is_some_and(|latch| {
            latch.store(true, Ordering::Release);
            true
        })
    }

    /// Whether a request is waiting for `track`; clears it.
    pub fn take(&self, track: TrackKind) -> bool {
        self.latch(track)
            .is_some_and(|latch| latch.swap(false, Ordering::AcqRel))
    }
}

/// How a video track is published, when the caller rather than the transport decides.
///
/// The default leaves both to the transport, which is what every captured source wants: it
/// encodes, so the transport picks what it can encode. A source that arrives already encoded
/// (OBS over WHIP) cannot be re-encoded for free, so it names its codec and coded size.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PublishSpec {
    pub codec: Option<crate::codec::VideoCodec>,
    pub size: Option<(u32, u32)>,
}

impl PublishSpec {
    /// Whether the transport is left to choose everything.
    #[must_use]
    pub const fn is_transport_choice(&self) -> bool {
        self.codec.is_none() && self.size.is_none()
    }
}

/// A joined call's media transport.
pub trait MediaSession: MaybeSend + MaybeSync {
    /// Start sending `track`.
    ///
    /// # Errors
    ///
    /// [`SessionError::Unsupported`] when the transport cannot carry it.
    fn publish(&self, track: TrackKind) -> BoxFuture<'_, Result<TrackId, SessionError>>;

    /// Start sending `track` with the codec and size `spec` dictates.
    ///
    /// Transports that cannot honour a dictated codec keep the default, which publishes as
    /// [`Self::publish`] does when nothing is dictated and refuses otherwise: announcing a
    /// codec the frames are not in would leave every receiver with undecodable video.
    ///
    /// # Errors
    ///
    /// [`SessionError::CodecNotAllowed`] when the codec cannot be published here, and the
    /// errors of [`Self::publish`].
    fn publish_with(
        &self,
        track: TrackKind,
        spec: PublishSpec,
    ) -> BoxFuture<'_, Result<TrackId, SessionError>> {
        match spec.codec {
            Some(codec) => Box::pin(async move { Err(SessionError::CodecNotAllowed { codec }) }),
            None => self.publish(track),
        }
    }

    /// Stop sending a published track.
    ///
    /// # Errors
    ///
    /// [`SessionError::TrackNotFound`] when `track_id` is not published.
    fn unpublish(&self, track_id: TrackId) -> BoxFuture<'_, Result<(), SessionError>>;

    /// Start receiving `track` from `participant`.
    ///
    /// # Errors
    ///
    /// [`SessionError::ParticipantNotFound`] when they are not in the session.
    fn subscribe(
        &self,
        participant: ParticipantId,
        track: TrackKind,
    ) -> BoxFuture<'_, Result<TrackId, SessionError>>;

    /// Install the frame key `participant` uses at `index`, from the key ring.
    ///
    /// # Errors
    ///
    /// [`SessionError::KeyRejected`] when the transport refuses the key.
    fn set_frame_key(
        &self,
        participant: ParticipantId,
        index: u8,
        key: FrameKey,
    ) -> Result<(), SessionError>;

    /// A snapshot of the counters.
    fn stats(&self) -> TransportStats;

    /// Where the decoded frames of the video track `track_id` arrive; `None` when the
    /// transport shows no frames for it.
    fn frame_slot(&self, _track_id: &TrackId) -> Option<FrameSlot> {
        None
    }

    /// Tracks that arrived in a form this client cannot show, since the last call. Each is
    /// returned once.
    fn take_unsupported_media(&self) -> Vec<UnsupportedMedia> {
        Vec::new()
    }

    /// Where encoded frames of published tracks are written. The same writer is returned for
    /// the life of the session; `None` when the transport takes no frames from this client.
    fn media_writer(&self) -> Option<Arc<dyn MediaWriter>> {
        None
    }

    /// The devices the SFU says are speaking now, this one included, in no set order. Empty
    /// when the transport does not report speakers.
    fn active_speakers(&self) -> Vec<ParticipantId> {
        Vec::new()
    }

    /// The other devices publishing a screen share now, in no set order. Empty when the
    /// transport does not report shares.
    fn screen_sharers(&self) -> Vec<ParticipantId> {
        Vec::new()
    }

    /// The other devices sending camera video now, in no set order: a camera turned off,
    /// muted or unpublished, is left out. `None` when the transport cannot tell, so every
    /// camera track is taken as live.
    fn camera_senders(&self) -> Option<Vec<ParticipantId>>;

    /// The other devices sending microphone audio now, in no set order: a microphone muted,
    /// unpublished or never published is left out, so a device missing from the list is
    /// muted. `None` when the transport cannot tell, and then nobody is shown as muted.
    fn microphone_senders(&self) -> Option<Vec<ParticipantId>> {
        None
    }

    /// Play `user_id`'s audio, every device and track of theirs, at `gain` times its level:
    /// 0 is silent, 1 as sent. Until set, a user plays at 1.
    fn set_volume(&self, _user_id: &str, _gain: f32) {}

    /// Whether `user_id`'s screen share is watched, and so its audio heard. Off until turned
    /// on, so a share is heard only once the user chooses to watch it. A transport may also
    /// stop receiving an unwatched share at all.
    fn set_share_audio_heard(&self, _user_id: &str, _heard: bool) {}

    /// Play `user_id`'s screen-share audio at `gain` times its level, apart from their voice:
    /// 0 is silent, 1 as sent. Until set, a share plays at 1 once heard.
    fn set_share_volume(&self, _user_id: &str, _gain: f32) {}

    /// Whether `participant` is in the SFU room now: `Some(false)` once the SFU reports them
    /// gone, `None` when the transport does not track who is present.
    fn on_sfu(&self, _participant: &ParticipantId) -> Option<bool> {
        None
    }

    /// The SFU identities each call member may join under, from their memberships, replacing
    /// any given before. A member whose client joins under a hashed identity (MSC4195) is
    /// found only through this; one joining as `user:device` needs no entry.
    fn set_participant_identities(&self, _identities: Vec<(String, ParticipantId)>) {}
}

impl<T: MediaSession + ?Sized> MediaSession for Box<T> {
    fn publish(&self, track: TrackKind) -> BoxFuture<'_, Result<TrackId, SessionError>> {
        (**self).publish(track)
    }

    fn publish_with(
        &self,
        track: TrackKind,
        spec: PublishSpec,
    ) -> BoxFuture<'_, Result<TrackId, SessionError>> {
        (**self).publish_with(track, spec)
    }

    fn unpublish(&self, track_id: TrackId) -> BoxFuture<'_, Result<(), SessionError>> {
        (**self).unpublish(track_id)
    }

    fn subscribe(
        &self,
        participant: ParticipantId,
        track: TrackKind,
    ) -> BoxFuture<'_, Result<TrackId, SessionError>> {
        (**self).subscribe(participant, track)
    }

    fn set_frame_key(
        &self,
        participant: ParticipantId,
        index: u8,
        key: FrameKey,
    ) -> Result<(), SessionError> {
        (**self).set_frame_key(participant, index, key)
    }

    fn stats(&self) -> TransportStats {
        (**self).stats()
    }

    fn frame_slot(&self, track_id: &TrackId) -> Option<FrameSlot> {
        (**self).frame_slot(track_id)
    }

    fn take_unsupported_media(&self) -> Vec<UnsupportedMedia> {
        (**self).take_unsupported_media()
    }

    fn media_writer(&self) -> Option<Arc<dyn MediaWriter>> {
        (**self).media_writer()
    }

    fn active_speakers(&self) -> Vec<ParticipantId> {
        (**self).active_speakers()
    }

    fn screen_sharers(&self) -> Vec<ParticipantId> {
        (**self).screen_sharers()
    }

    fn camera_senders(&self) -> Option<Vec<ParticipantId>> {
        (**self).camera_senders()
    }

    fn microphone_senders(&self) -> Option<Vec<ParticipantId>> {
        (**self).microphone_senders()
    }

    fn set_volume(&self, user_id: &str, gain: f32) {
        (**self).set_volume(user_id, gain);
    }

    fn set_share_audio_heard(&self, user_id: &str, heard: bool) {
        (**self).set_share_audio_heard(user_id, heard);
    }

    fn set_share_volume(&self, user_id: &str, gain: f32) {
        (**self).set_share_volume(user_id, gain);
    }

    fn on_sfu(&self, participant: &ParticipantId) -> Option<bool> {
        (**self).on_sfu(participant)
    }

    fn set_participant_identities(&self, identities: Vec<(String, ParticipantId)>) {
        (**self).set_participant_identities(identities);
    }
}

pub trait CallMediaBackend: MaybeSend + MaybeSync {
    fn capabilities(&self) -> CallMediaCaps;

    /// Join the SFU described by `sfu`.
    ///
    /// # Errors
    ///
    /// [`ConnectError`]; `Unauthorized` when the SFU rejects the grant.
    fn connect(&self, sfu: SfuGrant) -> BoxFuture<'_, Result<Box<dyn MediaSession>, ConnectError>>;
}

#[cfg(test)]
mod keyframe_request_tests {
    use super::{KeyframeRequests, TrackKind};

    #[test]
    fn a_request_is_taken_once() {
        let requests = KeyframeRequests::default();
        assert!(requests.request(TrackKind::Camera));
        assert!(requests.take(TrackKind::Camera), "the ask is waiting");
        assert!(!requests.take(TrackKind::Camera), "taking cleared it");
    }

    #[test]
    fn requests_that_pile_up_coalesce_into_one() {
        let requests = KeyframeRequests::default();
        requests.request(TrackKind::Screen);
        requests.request(TrackKind::Screen);
        assert!(requests.take(TrackKind::Screen));
        assert!(!requests.take(TrackKind::Screen));
    }

    #[test]
    fn tracks_do_not_share_a_latch() {
        let requests = KeyframeRequests::default();
        requests.request(TrackKind::Camera);
        assert!(!requests.take(TrackKind::Screen));
        assert!(requests.take(TrackKind::Camera));
    }

    #[test]
    fn audio_has_no_keyframes() {
        let requests = KeyframeRequests::default();
        assert!(!requests.request(TrackKind::Microphone));
        assert!(!requests.take(TrackKind::Microphone));
    }
}

#[cfg(test)]
mod publish_spec_tests {
    use super::{
        BoxFuture, FrameKey, MediaSession, ParticipantId, PublishSpec, SessionError, TrackId,
        TrackKind, TransportStats,
    };
    use crate::codec::VideoCodec;

    /// A transport that knows only `publish`, as every transport did before `publish_with`.
    struct PlainTransport;

    impl MediaSession for PlainTransport {
        fn publish(&self, track: TrackKind) -> BoxFuture<'_, Result<TrackId, SessionError>> {
            Box::pin(async move { Ok(TrackId(format!("{track:?}"))) })
        }
        fn unpublish(&self, _: TrackId) -> BoxFuture<'_, Result<(), SessionError>> {
            Box::pin(async { Ok(()) })
        }
        fn subscribe(
            &self,
            participant: ParticipantId,
            _: TrackKind,
        ) -> BoxFuture<'_, Result<TrackId, SessionError>> {
            Box::pin(async move { Err(SessionError::ParticipantNotFound { participant }) })
        }
        fn set_frame_key(&self, _: ParticipantId, _: u8, _: FrameKey) -> Result<(), SessionError> {
            Ok(())
        }
        fn stats(&self) -> TransportStats {
            TransportStats::default()
        }
        fn camera_senders(&self) -> Option<Vec<ParticipantId>> {
            None
        }
    }

    /// Nothing dictated: the old path, unchanged.
    #[test]
    fn a_transport_choice_publishes_as_before() {
        let published = futures_executor::block_on(
            PlainTransport.publish_with(TrackKind::Screen, PublishSpec::default()),
        );
        assert_eq!(published.ok(), Some(TrackId("Screen".to_owned())));
    }

    /// A transport that cannot honour a dictated codec must say so rather than publish in a
    /// codec of its own choosing, or receivers get frames they cannot decode.
    #[test]
    fn a_dictated_codec_is_refused_by_a_transport_that_cannot_honour_it() {
        let spec = PublishSpec {
            codec: Some(VideoCodec::H264),
            size: Some((1920, 1080)),
        };
        let published =
            futures_executor::block_on(PlainTransport.publish_with(TrackKind::Screen, spec));
        assert!(matches!(
            published,
            Err(SessionError::CodecNotAllowed {
                codec: VideoCodec::H264
            })
        ));
    }
}
