//! `CallSession` against the fakes: join, publish, subscribe and leave through
//! `CallMediaBackend`, and that leaving lets go of the camera and microphone (T107).
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::unwrap_used
)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use elementium_app::call::session::{
    CallSession, CallSessionConfig, CallSessionError, LeaveFailure, MembershipPort,
};
use elementium_app::call::state::{CallError, CallState, LeaveStep, ReconnectPolicy};
use elementium_matrixrtc::membership_send::SendError;
use elementium_matrixrtc::sfu_grant::{
    GrantRequest, Jwt, SfuGrant as GrantReply, SfuGrantError, SfuGrantProvider,
};
use elementium_platform::BoxFuture;
use elementium_platform::call_media::{
    CallMediaBackend, CallMediaCaps, ConnectError, FrameKey, FrameSlot, MediaSession,
    ParticipantId, SessionError, SfuGrant, TrackId, TrackKind, TransportStats,
};
use elementium_platform::fake::FakeCallMedia;

const NOW: Duration = Duration::ZERO;

/// What the spy saw, shared with the test.
#[derive(Debug, Default)]
struct Log {
    calls: Mutex<Vec<String>>,
    unpublish_attempts: Mutex<Vec<TrackId>>,
    /// Publishes and key installs on media sessions, in order.
    media_calls: Mutex<Vec<String>>,
    /// Set when the media session is dropped: capture is released.
    session_dropped: AtomicBool,
}

impl Log {
    fn note(&self, call: impl Into<String>) {
        self.calls.lock().unwrap().push(call.into());
    }

    fn note_media(&self, call: String) {
        self.media_calls.lock().unwrap().push(call);
    }

    fn media_calls(&self) -> Vec<String> {
        self.media_calls.lock().unwrap().clone()
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    fn count(&self, call: &str) -> usize {
        self.calls().iter().filter(|c| *c == call).count()
    }
}

/// The platform fake, wrapped to record unpublishes and to notice the session being dropped.
#[derive(Clone)]
struct SpyBackend {
    fake: Arc<FakeCallMedia>,
    log: Arc<Log>,
}

impl CallMediaBackend for SpyBackend {
    fn capabilities(&self) -> CallMediaCaps {
        self.fake.capabilities()
    }

    fn connect(&self, sfu: SfuGrant) -> BoxFuture<'_, Result<Box<dyn MediaSession>, ConnectError>> {
        self.log.note("connect");
        let log = Arc::clone(&self.log);
        let connecting = self.fake.connect(sfu);
        Box::pin(async move {
            let inner = connecting.await?;
            let session: Box<dyn MediaSession> = Box::new(SpySession { inner, log });
            Ok(session)
        })
    }
}

struct SpySession {
    inner: Box<dyn MediaSession>,
    log: Arc<Log>,
}

impl Drop for SpySession {
    fn drop(&mut self) {
        self.log.session_dropped.store(true, Ordering::SeqCst);
    }
}

impl MediaSession for SpySession {
    fn publish(&self, track: TrackKind) -> BoxFuture<'_, Result<TrackId, SessionError>> {
        self.log.note_media(format!("publish {track:?}"));
        self.inner.publish(track)
    }

    fn publish_with(
        &self,
        track: TrackKind,
        spec: elementium_platform::call_media::PublishSpec,
    ) -> BoxFuture<'_, Result<TrackId, SessionError>> {
        self.log.note_media(format!("publish_with {track:?}"));
        self.inner.publish_with(track, spec)
    }

    fn unpublish(&self, track_id: TrackId) -> BoxFuture<'_, Result<(), SessionError>> {
        self.log
            .unpublish_attempts
            .lock()
            .unwrap()
            .push(track_id.clone());
        self.inner.unpublish(track_id)
    }

    fn subscribe(
        &self,
        participant: ParticipantId,
        track: TrackKind,
    ) -> BoxFuture<'_, Result<TrackId, SessionError>> {
        self.inner.subscribe(participant, track)
    }

    fn set_frame_key(
        &self,
        participant: ParticipantId,
        index: u8,
        key: FrameKey,
    ) -> Result<(), SessionError> {
        self.log
            .note_media(format!("set_frame_key {} {index}", participant.device_id));
        self.inner.set_frame_key(participant, index, key)
    }

    fn stats(&self) -> TransportStats {
        self.inner.stats()
    }

    fn camera_senders(&self) -> Option<Vec<ParticipantId>> {
        self.inner.camera_senders()
    }
}

struct Grants {
    reply: Result<GrantReply, SfuGrantError>,
    log: Arc<Log>,
}

impl SfuGrantProvider for Grants {
    async fn grant(&self, _request: &GrantRequest) -> Result<GrantReply, SfuGrantError> {
        self.log.note("grant");
        self.reply.clone()
    }
}

struct Membership {
    join: Mutex<Option<SendError>>,
    leave: Mutex<Option<SendError>>,
    log: Arc<Log>,
}

impl MembershipPort for Membership {
    async fn send_join(&self) -> Result<(), SendError> {
        self.log.note("send_join");
        self.join.lock().unwrap().take().map_or(Ok(()), Err)
    }

    async fn send_leave(&self) -> Result<(), SendError> {
        self.log.note("send_leave");
        self.leave.lock().unwrap().take().map_or(Ok(()), Err)
    }
}

struct Rig {
    fake: Arc<FakeCallMedia>,
    log: Arc<Log>,
}

type Session = CallSession<SpyBackend, Grants, Membership>;

fn refused() -> SendError {
    SendError::Status {
        host: "hs.example.test".to_owned(),
        status: 500,
    }
}

fn rig_with(
    reply: Result<GrantReply, SfuGrantError>,
    join: Option<SendError>,
    leave: Option<SendError>,
) -> (Session, Rig) {
    let fake = Arc::new(FakeCallMedia::default());
    let log = Arc::new(Log::default());
    let session = CallSession::new(
        SpyBackend {
            fake: Arc::clone(&fake),
            log: Arc::clone(&log),
        },
        Grants {
            reply,
            log: Arc::clone(&log),
        },
        Membership {
            join: Mutex::new(join),
            leave: Mutex::new(leave),
            log: Arc::clone(&log),
        },
        CallSessionConfig {
            grant_request: GrantRequest {
                room_id: "!room:example.test".to_owned(),
                device_id: "DEVICE".to_owned(),
            },
            publish: vec![TrackKind::Camera, TrackKind::Microphone],
            reconnect: ReconnectPolicy::default(),
        },
    );
    (session, Rig { fake, log })
}

fn rig() -> (Session, Rig) {
    rig_with(
        Ok(GrantReply {
            url: "wss://sfu.example.test".to_owned(),
            jwt: Jwt::new("jwt-for-tests".to_owned()),
        }),
        None,
        None,
    )
}

fn alice() -> ParticipantId {
    ParticipantId {
        user_id: "@alice:example.test".to_owned(),
        device_id: "ALICEDEV".to_owned(),
    }
}

#[tokio::test]
async fn join_reaches_connected_and_publishes_the_requested_tracks() {
    let (mut session, rig) = rig();

    let report = session.join(NOW).await.unwrap();

    assert_eq!(session.state(), &CallState::Connected);
    let kinds: Vec<_> = report.published.iter().map(|(kind, _)| *kind).collect();
    assert_eq!(kinds, [TrackKind::Camera, TrackKind::Microphone]);
    assert!(report.publish_failed.is_empty());
    assert_eq!(session.published(), report.published.as_slice());
    assert_eq!(rig.log.calls(), ["send_join", "grant", "connect"]);
}

#[tokio::test]
async fn our_camera_shows_from_its_local_preview_when_the_transport_has_no_slot_for_it() {
    let (session, _rig) = rig();
    let preview = FrameSlot::default();
    let mut session = session.with_local_preview(TrackKind::Camera, preview.clone());
    assert!(
        session
            .frame_slot(&TrackId("video-camera".to_owned()))
            .is_none()
    );

    session.join(NOW).await.unwrap();

    let id = |kind| {
        session
            .published()
            .iter()
            .find(|(k, _)| *k == kind)
            .map(|(_, id)| id.clone())
            .unwrap()
    };
    let camera = session.frame_slot(&id(TrackKind::Camera)).unwrap();
    assert!(camera.is_same_slot(&preview));
    assert!(session.frame_slot(&id(TrackKind::Microphone)).is_none());
}

#[tokio::test]
async fn a_refused_track_does_not_end_the_call() {
    let (mut session, rig) = rig();
    rig.fake.session.set(SessionError::Unsupported {
        track: TrackKind::Camera,
    });

    let report = session.join(NOW).await.unwrap();

    assert_eq!(session.state(), &CallState::Connected);
    assert_eq!(report.published.len(), 1);
    assert_eq!(report.published[0].0, TrackKind::Microphone);
    assert!(matches!(
        report.publish_failed.as_slice(),
        [(
            TrackKind::Camera,
            SessionError::Unsupported {
                track: TrackKind::Camera
            }
        )]
    ));
}

#[tokio::test]
async fn subscribe_needs_a_connection_then_records_the_track() {
    let (mut session, _rig) = rig();
    let early = session.subscribe(alice(), TrackKind::Camera).await;
    assert!(matches!(early, Err(CallSessionError::NotConnected { .. })));

    session.join(NOW).await.unwrap();
    let track_id = session.subscribe(alice(), TrackKind::Camera).await.unwrap();

    assert_eq!(
        session.subscribed(),
        [(alice(), TrackKind::Camera, track_id)]
    );
}

#[tokio::test]
async fn leave_unpublishes_every_track_and_releases_the_session() {
    let (mut session, rig) = rig();
    let report = session.join(NOW).await.unwrap();
    session.subscribe(alice(), TrackKind::Camera).await.unwrap();
    assert!(!rig.log.session_dropped.load(Ordering::SeqCst));

    let left = session.leave(NOW).await.unwrap();

    assert_eq!(session.state(), &CallState::Idle);
    assert!(left.failures.is_empty(), "{:?}", left.failures);
    let published_ids: Vec<_> = report.published.iter().map(|(_, id)| id.clone()).collect();
    assert_eq!(*rig.log.unpublish_attempts.lock().unwrap(), published_ids);
    assert!(rig.log.session_dropped.load(Ordering::SeqCst));
    assert_eq!(rig.log.count("send_leave"), 1);
    assert!(session.published().is_empty());
    assert!(session.subscribed().is_empty());
}

#[tokio::test]
async fn a_failing_unpublish_still_ends_idle_and_releases_the_session() {
    let (mut session, rig) = rig();
    session.join(NOW).await.unwrap();
    rig.fake.session.set(SessionError::Closed);

    let left = session.leave(NOW).await.unwrap();

    assert_eq!(session.state(), &CallState::Idle);
    assert_eq!(left.failures.len(), 1);
    assert_eq!(
        left.failures[0].step,
        LeaveStep::Media,
        "{:?}",
        left.failures
    );
    assert!(
        left.failures[0].reason.contains("Camera"),
        "the reason names the track: {}",
        left.failures[0].reason
    );
    assert_eq!(
        rig.log.unpublish_attempts.lock().unwrap().len(),
        2,
        "one failure does not skip the other track"
    );
    assert!(rig.log.session_dropped.load(Ordering::SeqCst));
}

#[tokio::test]
async fn a_failing_membership_removal_still_releases_media_and_ends_idle() {
    let (mut session, rig) = rig_with(
        Ok(GrantReply {
            url: "wss://sfu.example.test".to_owned(),
            jwt: Jwt::new("jwt-for-tests".to_owned()),
        }),
        None,
        Some(refused()),
    );
    session.join(NOW).await.unwrap();

    let left = session.leave(NOW).await.unwrap();

    assert_eq!(session.state(), &CallState::Idle);
    assert!(matches!(
        left.failures.as_slice(),
        [LeaveFailure {
            step: LeaveStep::Membership,
            reason
        }] if reason.contains("hs.example.test")
    ));
    assert!(rig.log.session_dropped.load(Ordering::SeqCst));
    assert_eq!(rig.log.count("send_leave"), 1, "not retried");
}

#[tokio::test]
async fn a_failing_connect_fails_the_call_and_leave_still_cleans_up() {
    let (mut session, rig) = rig();
    rig.fake.connect.set(ConnectError::Unauthorized);

    let error = session.join(NOW).await.unwrap_err();

    assert!(
        matches!(
            &error,
            CallSessionError::JoinFailed(CallError::SfuUnreachable { reason })
                if reason.contains("rejected the grant")
        ),
        "{error:?}"
    );
    assert!(matches!(session.state(), CallState::Failed(_)));
    assert!(session.published().is_empty());

    let left = session.leave(NOW).await.unwrap();
    assert_eq!(session.state(), &CallState::Idle);
    assert!(left.failures.is_empty());
    assert_eq!(rig.log.count("send_leave"), 1, "our join event is removed");
}

#[tokio::test]
async fn a_failed_membership_send_stops_the_join_before_the_grant() {
    let (mut session, rig) = rig_with(
        Ok(GrantReply {
            url: "wss://sfu.example.test".to_owned(),
            jwt: Jwt::new("jwt-for-tests".to_owned()),
        }),
        Some(refused()),
        None,
    );

    let error = session.join(NOW).await.unwrap_err();

    assert!(matches!(
        error,
        CallSessionError::JoinFailed(CallError::MembershipNotSent { .. })
    ));
    assert_eq!(rig.log.calls(), ["send_join"]);
}

#[tokio::test]
async fn a_refused_grant_never_reaches_the_sfu() {
    let (mut session, rig) = rig_with(Err(SfuGrantError::NotAdvertised), None, None);

    let error = session.join(NOW).await.unwrap_err();

    assert!(matches!(
        error,
        CallSessionError::JoinFailed(CallError::JwtRefused { .. })
    ));
    assert_eq!(rig.log.count("connect"), 0);
}

#[tokio::test]
async fn join_and_leave_are_refused_in_the_wrong_state() {
    let (mut session, _rig) = rig();
    assert!(matches!(
        session.leave(NOW).await,
        Err(CallSessionError::InvalidState {
            operation: "leave",
            ..
        })
    ));

    session.join(NOW).await.unwrap();
    assert!(matches!(
        session.join(NOW).await,
        Err(CallSessionError::InvalidState {
            operation: "join",
            ..
        })
    ));
    assert_eq!(session.state(), &CallState::Connected);
}

#[tokio::test]
async fn a_track_can_be_unpublished_and_published_again_mid_call() {
    let (mut session, _rig) = rig();
    session.join(NOW).await.unwrap();

    session.unpublish(TrackKind::Microphone).await.unwrap();
    assert_eq!(session.state(), &CallState::Connected);
    let kinds: Vec<_> = session.published().iter().map(|(k, _)| *k).collect();
    assert_eq!(kinds, [TrackKind::Camera]);

    let id = session.publish(TrackKind::Microphone).await.unwrap();
    assert!(
        session
            .published()
            .contains(&(TrackKind::Microphone, id.clone()))
    );
    assert_eq!(
        session.publish(TrackKind::Microphone).await.unwrap(),
        id,
        "publishing a published kind is idempotent"
    );
    session.unpublish(TrackKind::Screen).await.unwrap();
}

#[tokio::test]
async fn publishing_needs_a_connection_and_a_refusal_keeps_the_list() {
    let (mut session, rig) = rig();
    let early = session.publish(TrackKind::Microphone).await;
    assert!(matches!(early, Err(CallSessionError::NoMedia { .. })));

    session.join(NOW).await.unwrap();
    rig.fake.session.set(SessionError::Closed);
    let refused = session.unpublish(TrackKind::Camera).await;
    assert!(matches!(refused, Err(CallSessionError::Unpublish { .. })));
    assert_eq!(session.published().len(), 2);
}

#[tokio::test]
async fn a_frame_key_needs_a_connection_and_a_refusal_is_reported() {
    let (mut session, rig) = rig();
    let early = session.set_frame_key(alice(), 0, FrameKey::new(vec![1; 16]));
    assert!(matches!(
        early,
        Err(CallSessionError::KeyNotConnected { .. })
    ));

    session.join(NOW).await.unwrap();
    session
        .set_frame_key(alice(), 0, FrameKey::new(vec![1; 16]))
        .unwrap();

    rig.fake.session.set(SessionError::KeyRejected { index: 2 });
    let refused = session.set_frame_key(alice(), 2, FrameKey::new(vec![1; 16]));
    assert!(matches!(
        refused,
        Err(CallSessionError::FrameKey {
            index: 2,
            source: SessionError::KeyRejected { index: 2 },
            ..
        })
    ));
}

#[tokio::test]
async fn the_initial_own_key_is_installed_before_the_first_publish() {
    let (mut session, rig) = rig();
    session.set_initial_frame_key(alice(), 0, FrameKey::new(vec![1; 16]));

    session.join(NOW).await.unwrap();

    assert_eq!(
        rig.log.media_calls(),
        [
            "set_frame_key ALICEDEV 0",
            "publish Camera",
            "publish Microphone"
        ]
    );
}

#[tokio::test]
async fn a_join_without_keys_publishes_without_installing_any() {
    let (mut session, rig) = rig();

    session.join(NOW).await.unwrap();

    assert_eq!(
        rig.log.media_calls(),
        ["publish Camera", "publish Microphone"]
    );
}

/// A share that arrives encoded (OBS) dictates its codec and size; the transport is asked for
/// exactly that, and a codec the call does not allow comes back as the transport's refusal so
/// the caller can transcode instead.
#[tokio::test]
async fn a_dictated_codec_reaches_the_transport_or_is_refused_by_it() {
    use elementium_platform::call_media::PublishSpec;
    use elementium_platform::codec::VideoCodec;
    let (mut session, rig) = rig();
    session.join(NOW).await.unwrap();
    let spec = PublishSpec {
        codec: Some(VideoCodec::H264),
        size: Some((1920, 1080)),
    };

    session.publish_with(TrackKind::Screen, spec).await.unwrap();
    assert_eq!(
        rig.fake.publish_specs().last(),
        Some(&(TrackKind::Screen, spec))
    );

    session.unpublish(TrackKind::Screen).await.unwrap();
    rig.fake.allow_codecs(vec![VideoCodec::Vp8]);
    let refused = session.publish_with(TrackKind::Screen, spec).await;
    assert!(
        matches!(
            refused,
            Err(CallSessionError::Publish {
                source: SessionError::CodecNotAllowed {
                    codec: VideoCodec::H264
                },
                ..
            })
        ),
        "{refused:?}"
    );
}
