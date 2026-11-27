//! A cancelled share picker starts no share and leaves the call as it was (T119).
#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::time::Duration;

use elementium_app::call::session::{CallSession, CallSessionConfig, MembershipPort};
use elementium_app::call::state::{CallState, ReconnectPolicy};
use elementium_app::share::picker::{PickOutcome, SharePickError, pick_source};
use elementium_matrixrtc::membership_send::SendError;
use elementium_matrixrtc::sfu_grant::{
    GrantRequest, Jwt, SfuGrant as GrantReply, SfuGrantError, SfuGrantProvider,
};
use elementium_platform::call_media::TrackKind;
use elementium_platform::fake::{FakeCallMedia, FakeScreenCapture};
use elementium_platform::{CaptureStartError, PickError, ScreenCaptureCaps, ShareSource};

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

async fn joined_call() -> Session {
    let mut session = CallSession::new(
        FakeCallMedia::default(),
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
    session.join(Duration::ZERO).await.expect("join");
    session
}

#[tokio::test]
async fn a_cancelled_pick_starts_no_share_and_leaves_the_call_unchanged() {
    let session = joined_call().await;
    let state_before = session.state().clone();
    let published_before = session.published().to_vec();
    let screen = FakeScreenCapture::default();
    screen.pick.set(PickError::Cancelled);
    // A start that would fail loudly if the picker ever reached it.
    screen.start.set(CaptureStartError::Unsupported);

    let outcome = pick_source(&screen).await.expect("cancel is not an error");

    assert_eq!(outcome, PickOutcome::Cancelled);
    assert_eq!(session.state(), &state_before);
    assert_eq!(session.state(), &CallState::Connected);
    assert_eq!(session.published(), published_before.as_slice());
    assert!(
        session
            .published()
            .iter()
            .all(|(kind, _)| !matches!(kind, TrackKind::Screen | TrackKind::ScreenAudio)),
        "no screen track after a cancelled pick"
    );
}

#[tokio::test]
async fn the_picker_stays_usable_after_a_cancel() {
    let screen = FakeScreenCapture::default();
    screen.pick.set(PickError::Cancelled);

    assert_eq!(pick_source(&screen).await.unwrap(), PickOutcome::Cancelled);
    let second = pick_source(&screen).await.unwrap();

    assert!(matches!(
        second,
        PickOutcome::Chosen(ShareSource::Window { .. })
    ));
}

#[tokio::test]
async fn a_platform_refusal_is_an_error_not_a_cancel() {
    let screen = FakeScreenCapture::default();
    screen.pick.set(PickError::PermissionDenied);

    let error = pick_source(&screen).await.unwrap_err();

    assert!(matches!(
        error,
        SharePickError::Pick(PickError::PermissionDenied)
    ));
}

#[tokio::test]
async fn a_backend_that_captures_nothing_is_not_asked() {
    let screen = FakeScreenCapture {
        caps: ScreenCaptureCaps::default(),
        ..FakeScreenCapture::default()
    };
    // Would surface as a Pick error if the picker called through.
    screen.pick.set(PickError::PermissionDenied);

    let error = pick_source(&screen).await.unwrap_err();

    assert!(matches!(error, SharePickError::NothingToShare));
}
