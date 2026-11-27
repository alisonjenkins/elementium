//! A reconnect puts a live screen share back (video and audio) on the new media session, sends
//! nothing for a call that is not sharing, and ends the share, saying so, when the video track
//! cannot be published again. Headless over the platform fakes.
#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::sync::Arc;
use std::time::Duration;

use elementium_app::call::controls::{CallControlRequest, CallControls, ScreenBackends};
use elementium_app::call::session::{CallSession, CallSessionConfig, MembershipPort};
use elementium_app::call::state::{CallState, ReconnectPolicy};
use elementium_matrixrtc::membership_send::SendError;
use elementium_matrixrtc::sfu_grant::{
    GrantRequest, Jwt, SfuGrant as GrantReply, SfuGrantError, SfuGrantProvider,
};
use elementium_platform::BoxFuture;
use elementium_platform::call_media::{
    CallMediaBackend, CallMediaCaps, ConnectError, MediaSession, SessionError, SfuGrant, TrackKind,
};
use elementium_platform::capture::{AudioFrameSink, VideoFrameSink};
use elementium_platform::fake::{
    FakeAudioDevices, FakeCallMedia, FakeCamera, FakeScreenCapture, FakeShareAudio,
};

/// The fake transport, shared so the test can script it after the session owns it.
struct SharedFake(Arc<FakeCallMedia>);

impl CallMediaBackend for SharedFake {
    fn capabilities(&self) -> CallMediaCaps {
        self.0.capabilities()
    }

    fn connect(&self, sfu: SfuGrant) -> BoxFuture<'_, Result<Box<dyn MediaSession>, ConnectError>> {
        self.0.connect(sfu)
    }
}

struct Grants;

impl SfuGrantProvider for Grants {
    async fn grant(&self, _request: &GrantRequest) -> Result<GrantReply, SfuGrantError> {
        Ok(GrantReply {
            url: "wss://sfu.example.test".to_owned(),
            jwt: Jwt::new("jwt-for-tests".to_owned()),
        })
    }
}

struct Membership;

impl MembershipPort for Membership {
    async fn send_join(&self) -> Result<(), SendError> {
        Ok(())
    }

    async fn send_leave(&self) -> Result<(), SendError> {
        Ok(())
    }
}

type Session = CallSession<SharedFake, Grants, Membership>;
type Controls = CallControls<FakeAudioDevices, FakeCamera>;

/// A connected call that publishes nothing by itself, and controls able to share.
async fn call() -> (Arc<FakeCallMedia>, Session, Controls) {
    let fake = Arc::new(FakeCallMedia::default());
    let mut session = CallSession::new(
        SharedFake(Arc::clone(&fake)),
        Grants,
        Membership,
        CallSessionConfig {
            grant_request: GrantRequest {
                room_id: "!room:example.test".to_owned(),
                device_id: "DEVICE".to_owned(),
            },
            publish: vec![],
            reconnect: ReconnectPolicy::default(),
        },
    );
    let audio_sink: AudioFrameSink = Arc::new(|_frame| {});
    let video_sink: VideoFrameSink = Arc::new(|_frame| {});
    let screen_audio: AudioFrameSink = Arc::new(|_frame| {});
    let screen_video: VideoFrameSink = Arc::new(|_frame| {});
    let controls = CallControls::new(
        FakeAudioDevices::default(),
        FakeCamera::default(),
        audio_sink,
        video_sink,
    )
    .with_screen_sinks(screen_video, screen_audio)
    .with_screen_backends(ScreenBackends {
        capture: Arc::new(FakeScreenCapture::default()),
        audio: Arc::new(FakeShareAudio::default()),
    });
    session.join(Duration::ZERO).await.unwrap();
    (fake, session, controls)
}

async fn share(session: &mut Session, controls: &mut Controls) {
    controls
        .apply(
            session,
            CallControlRequest::StartScreenShare,
            Duration::ZERO,
        )
        .await
        .unwrap();
    assert!(controls.status().screen_live);
}

async fn reconnect(session: &mut Session, controls: &mut Controls) {
    session.signalling_lost(Duration::ZERO).await.unwrap();
    assert_eq!(session.state(), &CallState::Connected);
    controls.end_share_if_not_restored(session).await;
}

fn kinds(session: &Session) -> Vec<TrackKind> {
    let mut kinds: Vec<_> = session.published().iter().map(|(kind, _)| *kind).collect();
    kinds.sort_by_key(|kind| format!("{kind:?}"));
    kinds
}

#[tokio::test]
async fn a_reconnect_publishes_the_screen_video_and_audio_again_and_the_share_stays_live() {
    let (_fake, mut session, mut controls) = call().await;
    share(&mut session, &mut controls).await;
    assert_eq!(kinds(&session), [TrackKind::Screen, TrackKind::ScreenAudio]);

    reconnect(&mut session, &mut controls).await;

    assert_eq!(kinds(&session), [TrackKind::Screen, TrackKind::ScreenAudio]);
    let status = controls.status();
    assert!(status.screen_live);
    assert!(status.screen_indicator.is_some());
    assert_eq!(status.screen_error, None);
}

#[tokio::test]
async fn a_reconnect_without_a_share_publishes_no_screen_track() {
    let (_fake, mut session, mut controls) = call().await;

    reconnect(&mut session, &mut controls).await;

    assert!(kinds(&session).is_empty());
    let status = controls.status();
    assert!(!status.screen_live);
    assert_eq!(status.screen_error, None);
}

#[tokio::test]
async fn a_share_whose_video_cannot_be_published_again_ends_and_says_so() {
    let (fake, mut session, mut controls) = call().await;
    share(&mut session, &mut controls).await;

    fake.session.set(SessionError::Unsupported {
        track: TrackKind::Screen,
    });
    reconnect(&mut session, &mut controls).await;

    let status = controls.status();
    assert!(!status.screen_live, "the share is not claimed any more");
    assert_eq!(status.screen_indicator, None);
    assert!(
        status
            .screen_error
            .is_some_and(|error| error.contains("ended")),
        "the user is told the share ended"
    );
    assert!(
        kinds(&session).is_empty(),
        "no half-share is left on the call"
    );
    assert_eq!(session.state(), &CallState::Connected);
}

/// The link drops and the first attempt fails, so the call waits in `Reconnecting`.
async fn lose_connection(fake: &FakeCallMedia, session: &mut Session) {
    fake.connect.set(ConnectError::Unauthorized);
    session.signalling_lost(Duration::ZERO).await.unwrap();
    assert!(matches!(session.state(), CallState::Reconnecting { .. }));
}

/// Time passes beyond the back-off, so the next attempt runs and succeeds.
async fn recover(session: &mut Session, controls: &mut Controls) {
    session.tick(Duration::from_mins(1)).await.unwrap();
    assert_eq!(session.state(), &CallState::Connected);
    controls.end_share_if_not_restored(session).await;
}

async fn request(session: &mut Session, controls: &mut Controls, request: CallControlRequest) {
    controls
        .apply(session, request, Duration::ZERO)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_share_stopped_while_reconnecting_is_not_published_when_the_call_recovers() {
    let (fake, mut session, mut controls) = call().await;
    share(&mut session, &mut controls).await;
    lose_connection(&fake, &mut session).await;

    request(
        &mut session,
        &mut controls,
        CallControlRequest::StopScreenShare,
    )
    .await;
    recover(&mut session, &mut controls).await;

    assert!(kinds(&session).is_empty(), "nothing of the share returns");
    let status = controls.status();
    assert!(!status.screen_live);
    assert_eq!(status.screen_indicator, None);
}

#[tokio::test]
async fn a_share_stopped_and_started_again_while_reconnecting_is_published_once() {
    let (fake, mut session, mut controls) = call().await;
    share(&mut session, &mut controls).await;
    lose_connection(&fake, &mut session).await;

    request(
        &mut session,
        &mut controls,
        CallControlRequest::StopScreenShare,
    )
    .await;
    share(&mut session, &mut controls).await;
    recover(&mut session, &mut controls).await;

    assert_eq!(kinds(&session), [TrackKind::Screen, TrackKind::ScreenAudio]);
    assert!(controls.status().screen_live);
}

#[tokio::test]
async fn a_microphone_muted_while_reconnecting_is_not_published_when_the_call_recovers() {
    let (fake, mut session, mut controls) = call().await;
    request(
        &mut session,
        &mut controls,
        CallControlRequest::SetMuted(false),
    )
    .await;
    assert_eq!(kinds(&session), [TrackKind::Microphone]);
    lose_connection(&fake, &mut session).await;

    request(
        &mut session,
        &mut controls,
        CallControlRequest::SetMuted(true),
    )
    .await;
    recover(&mut session, &mut controls).await;

    assert!(kinds(&session).is_empty());
    assert!(!controls.status().microphone_live);
}

#[tokio::test]
async fn a_camera_turned_off_while_reconnecting_is_not_published_when_the_call_recovers() {
    let (fake, mut session, mut controls) = call().await;
    request(
        &mut session,
        &mut controls,
        CallControlRequest::SetCameraOn(true),
    )
    .await;
    assert_eq!(kinds(&session), [TrackKind::Camera]);
    lose_connection(&fake, &mut session).await;

    request(
        &mut session,
        &mut controls,
        CallControlRequest::SetCameraOn(false),
    )
    .await;
    recover(&mut session, &mut controls).await;

    assert!(kinds(&session).is_empty());
    assert!(!controls.status().camera_live);
}
