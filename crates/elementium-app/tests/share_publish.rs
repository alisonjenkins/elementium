//! A share publishes the screen video track, and ends when the user stops it or the shared
//! window closes (T123). The call stays up either way.
#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use elementium_app::call::session::{CallSession, CallSessionConfig, MembershipPort};
use elementium_app::call::state::{CallState, ReconnectPolicy};
use elementium_app::share::publish::{ScreenShare, ShareEnd, ShareStartError, ShareStopError};
use elementium_matrixrtc::membership_send::SendError;
use elementium_matrixrtc::sfu_grant::{
    GrantRequest, Jwt, SfuGrant as GrantReply, SfuGrantError, SfuGrantProvider,
};
use elementium_platform::call_media::{SessionError, TrackKind};
use elementium_platform::fake::{FakeCallMedia, FakeScreenCapture};
use elementium_platform::{CaptureStartError, ShareSource, VideoFrameSink};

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

type Session = CallSession<FakeCallMedia, Grants, Membership>;

async fn joined(media: FakeCallMedia) -> Session {
    let mut session = CallSession::new(
        media,
        Grants,
        Membership,
        CallSessionConfig {
            grant_request: GrantRequest {
                room_id: "!room:example.test".to_owned(),
                device_id: "DEVICE".to_owned(),
            },
            publish: vec![TrackKind::Microphone],
            reconnect: ReconnectPolicy::default(),
        },
    );
    session.join(Duration::ZERO).await.unwrap();
    session
}

fn window() -> ShareSource {
    ShareSource::Window {
        id: "w1".to_owned(),
        title: "Terminal".to_owned(),
    }
}

fn counting_sink() -> (VideoFrameSink, Arc<AtomicUsize>) {
    let frames = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&frames);
    let sink: VideoFrameSink = Arc::new(move |_frame| {
        counter.fetch_add(1, Ordering::SeqCst);
    });
    (sink, frames)
}

fn screen_track(session: &Session) -> Option<&elementium_platform::call_media::TrackId> {
    session
        .published()
        .iter()
        .find(|(kind, _)| *kind == TrackKind::Screen)
        .map(|(_, id)| id)
}

#[tokio::test]
async fn starting_a_share_captures_the_source_and_publishes_the_screen_track() {
    let mut session = joined(FakeCallMedia::default()).await;
    let screen = FakeScreenCapture::default();
    let (sink, frames) = counting_sink();

    let share = ScreenShare::start(&screen, &mut session, window(), sink)
        .await
        .unwrap();

    assert_eq!(frames.load(Ordering::SeqCst), 1, "capture delivered frames");
    assert_eq!(screen_track(&session), Some(share.track_id()));
    assert_eq!(share.source(), Some(&window()));
    assert_eq!(share.poll_end(), None);
    assert!(
        session
            .published()
            .iter()
            .any(|(kind, _)| *kind == TrackKind::Microphone),
        "the microphone is untouched"
    );
}

#[tokio::test]
async fn the_user_stopping_unpublishes_the_screen_track_and_keeps_the_call_up() {
    let mut session = joined(FakeCallMedia::default()).await;
    let screen = FakeScreenCapture::default();
    let (sink, _frames) = counting_sink();
    let share = ScreenShare::start(&screen, &mut session, window(), sink)
        .await
        .unwrap();

    share
        .stop(&mut session, ShareEnd::UserStopped)
        .await
        .unwrap();

    assert_eq!(screen_track(&session), None);
    assert_eq!(session.state(), &CallState::Connected);
    assert!(
        session
            .published()
            .iter()
            .any(|(kind, _)| *kind == TrackKind::Microphone),
        "the microphone is untouched"
    );
}

#[tokio::test]
async fn the_shared_window_closing_ends_the_share() {
    let mut session = joined(FakeCallMedia::default()).await;
    let screen = FakeScreenCapture::default();
    let (sink, _frames) = counting_sink();
    let share = ScreenShare::start(&screen, &mut session, window(), sink)
        .await
        .unwrap();
    assert_eq!(share.poll_end(), None);

    screen.source_end.signal();

    let reason = share.poll_end().expect("the source is gone");
    assert_eq!(reason, ShareEnd::SourceGone);
    share.stop(&mut session, reason).await.unwrap();
    assert_eq!(screen_track(&session), None);
    assert_eq!(session.state(), &CallState::Connected);
}

#[tokio::test]
async fn a_refused_capture_publishes_nothing() {
    let mut session = joined(FakeCallMedia::default()).await;
    let screen = FakeScreenCapture::default();
    screen.start.set(CaptureStartError::PermissionDenied);
    let (sink, _frames) = counting_sink();

    let started = ScreenShare::start(&screen, &mut session, window(), sink).await;

    assert!(
        matches!(
            started,
            Err(ShareStartError::Capture(
                CaptureStartError::PermissionDenied
            ))
        ),
        "got {started:?}"
    );
    assert_eq!(screen_track(&session), None);
}

#[tokio::test]
async fn a_refused_publish_is_an_error_and_leaves_no_track() {
    let media = FakeCallMedia::default();
    let script = Arc::clone(&media.session);
    let mut session = joined(media).await;
    let screen = FakeScreenCapture::default();
    let (sink, _frames) = counting_sink();
    // The fake consumes this on the next session call, which is the screen publish.
    script.set(SessionError::Closed);

    let started = ScreenShare::start(&screen, &mut session, window(), sink).await;

    assert!(
        matches!(started, Err(ShareStartError::Publish(_))),
        "got {started:?}"
    );
    assert_eq!(screen_track(&session), None);
}

#[tokio::test]
async fn a_refused_unpublish_is_reported_and_the_track_stays_listed() {
    let media = FakeCallMedia::default();
    let script = Arc::clone(&media.session);
    let mut session = joined(media).await;
    let screen = FakeScreenCapture::default();
    let (sink, _frames) = counting_sink();
    let share = ScreenShare::start(&screen, &mut session, window(), sink)
        .await
        .unwrap();
    script.set(SessionError::Closed);

    let stopped = share.stop(&mut session, ShareEnd::UserStopped).await;

    assert!(
        matches!(stopped, Err(ShareStopError::Unpublish(_))),
        "got {stopped:?}"
    );
    assert!(screen_track(&session).is_some());
}
