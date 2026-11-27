//! Switching a live share's audio: the user is offered "no audio" and the streams the backend
//! lists, the old audio stops before the new one starts, the indicator always says what goes
//! out, and a switch that fails leaves the picture running with no audio. Headless over the
//! platform fakes.
#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use elementium_app::call::controls::{
    CallControlRequest, CallControls, ControlsError, ScreenBackends,
};
use elementium_app::call::session::{CallSession, CallSessionConfig, MembershipPort};
use elementium_app::call::state::ReconnectPolicy;
use elementium_app::share::indicator::AudioIndicator;
use elementium_matrixrtc::membership_send::SendError;
use elementium_matrixrtc::sfu_grant::{
    GrantRequest, Jwt, SfuGrant as GrantReply, SfuGrantError, SfuGrantProvider,
};
use elementium_platform::call_media::TrackKind;
use elementium_platform::capture::{AudioFrameSink, CaptureHandle, VideoFrameSink};
use elementium_platform::fake::{
    FakeAudioDevices, FakeCallMedia, FakeCamera, FakeScreenCapture, FakeShareAudio,
};
use elementium_platform::{
    AudioScope, BoxFuture, ShareAudioBackend, ShareAudioCaps, ShareAudioError, ShareSource,
};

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
type Controls = CallControls<FakeAudioDevices, FakeCamera>;

fn tab(name: &str, stream: &str) -> AudioScope {
    AudioScope::Application {
        name: name.to_owned(),
        stream: Some(stream.to_owned()),
    }
}

/// A window playing two streams, the second picked for the share. Records every capture it
/// starts; the streams it offers can be changed, as a browser does when it replaces a tab's.
struct TwoStreams {
    inner: FakeShareAudio,
    started: Mutex<Vec<AudioScope>>,
    offered: Mutex<Vec<AudioScope>>,
}

impl TwoStreams {
    fn new() -> Self {
        Self {
            inner: FakeShareAudio {
                caps: ShareAudioCaps {
                    application: true,
                    system_mix: false,
                },
                ..FakeShareAudio::default()
            },
            started: Mutex::new(Vec::new()),
            offered: Mutex::new(vec![tab("Tab one", "11"), tab("Tab two", "12")]),
        }
    }

    fn offer(&self, streams: Vec<AudioScope>) {
        *self.offered.lock().unwrap() = streams;
    }

    fn started(&self) -> Vec<AudioScope> {
        self.started.lock().unwrap().clone()
    }
}

impl ShareAudioBackend for TwoStreams {
    fn capabilities(&self) -> ShareAudioCaps {
        self.inner.capabilities()
    }

    fn scope_for(&self, _source: &ShareSource) -> AudioScope {
        tab("Tab two", "12")
    }

    fn choices(&self, _source: &ShareSource) -> Vec<AudioScope> {
        self.offered.lock().unwrap().clone()
    }

    fn start(
        &self,
        scope: AudioScope,
        sink: AudioFrameSink,
    ) -> BoxFuture<'_, Result<CaptureHandle, ShareAudioError>> {
        self.started.lock().unwrap().push(scope.clone());
        self.inner.start(scope, sink)
    }
}

async fn sharing() -> (Session, Controls, Arc<TwoStreams>) {
    let mut session = CallSession::new(
        FakeCallMedia::default(),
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
    let backend = Arc::new(TwoStreams::new());
    let audio: Arc<dyn ShareAudioBackend> = backend.clone();
    let audio_sink: AudioFrameSink = Arc::new(|_frame| {});
    let video_sink: VideoFrameSink = Arc::new(|_frame| {});
    let mut controls = CallControls::new(
        FakeAudioDevices::default(),
        FakeCamera::default(),
        Arc::clone(&audio_sink),
        Arc::clone(&video_sink),
    )
    .with_screen_sinks(video_sink, audio_sink)
    .with_screen_backends(ScreenBackends {
        capture: Arc::new(FakeScreenCapture::default()),
        audio,
    });
    session.join(Duration::ZERO).await.unwrap();
    controls
        .apply(
            &mut session,
            CallControlRequest::StartScreenShare,
            Duration::ZERO,
        )
        .await
        .unwrap();
    (session, controls, backend)
}

async fn switch(
    session: &mut Session,
    controls: &mut Controls,
    scope: AudioScope,
) -> Result<(), ControlsError> {
    controls
        .apply(
            session,
            CallControlRequest::SetShareAudio(scope),
            Duration::ZERO,
        )
        .await
        .map(|_| ())
}

fn audio_shown(controls: &Controls) -> AudioIndicator {
    controls.status().screen_indicator.unwrap().audio
}

fn audio_published(session: &Session) -> bool {
    session
        .published()
        .iter()
        .any(|(kind, _)| *kind == TrackKind::ScreenAudio)
}

#[tokio::test]
async fn a_share_offers_no_audio_first_then_each_stream() {
    let (_session, controls, _backend) = sharing().await;

    assert_eq!(
        controls.status().screen_audio_choices,
        [
            AudioScope::NoAudio,
            tab("Tab one", "11"),
            tab("Tab two", "12")
        ]
    );
}

#[tokio::test]
async fn switching_streams_captures_the_new_one_and_says_so() {
    let (mut session, mut controls, backend) = sharing().await;

    switch(&mut session, &mut controls, tab("Tab one", "11"))
        .await
        .unwrap();

    assert_eq!(
        backend.started(),
        [tab("Tab two", "12"), tab("Tab one", "11")]
    );
    assert_eq!(
        audio_shown(&controls),
        AudioIndicator::Application {
            name: "Tab one".to_owned(),
            stream: Some("11".to_owned()),
        }
    );
    assert!(audio_published(&session));
}

#[tokio::test]
async fn switching_to_no_audio_takes_the_audio_track_down_and_keeps_the_picture() {
    let (mut session, mut controls, _backend) = sharing().await;
    assert!(audio_published(&session));

    switch(&mut session, &mut controls, AudioScope::NoAudio)
        .await
        .unwrap();

    assert!(!audio_published(&session));
    assert_eq!(audio_shown(&controls), AudioIndicator::None);
    assert!(controls.status().screen_live);
}

#[tokio::test]
async fn a_stream_that_was_not_offered_is_refused_and_nothing_changes() {
    let (mut session, mut controls, backend) = sharing().await;

    let refused = switch(&mut session, &mut controls, tab("Elsewhere", "99")).await;

    assert!(matches!(
        refused,
        Err(ControlsError::ShareAudioNotOffered { .. })
    ));
    assert_eq!(backend.started(), [tab("Tab two", "12")]);
    assert!(audio_published(&session));
    assert!(matches!(
        audio_shown(&controls),
        AudioIndicator::Application { .. }
    ));
}

#[tokio::test]
async fn a_switch_that_cannot_capture_leaves_the_share_silent_and_says_why() {
    let (mut session, mut controls, backend) = sharing().await;
    backend.inner.start.set(ShareAudioError::PermissionDenied);

    let failed = switch(&mut session, &mut controls, tab("Tab one", "11")).await;

    assert!(matches!(failed, Err(ControlsError::ShareAudio(_))));
    assert!(!audio_published(&session));
    assert_eq!(audio_shown(&controls), AudioIndicator::None);
    let status = controls.status();
    assert!(status.screen_live);
    assert!(status.screen_error.is_some());
}

#[tokio::test]
async fn a_switch_that_fails_offers_the_streams_playing_now() {
    let (mut session, mut controls, backend) = sharing().await;
    backend.inner.start.set(ShareAudioError::ScopeUnavailable {
        scope: tab("Tab one", "11"),
    });
    backend.offer(vec![tab("Tab one", "21")]);

    let failed = switch(&mut session, &mut controls, tab("Tab one", "11")).await;

    assert!(failed.is_err());
    assert_eq!(
        controls.status().screen_audio_choices,
        [AudioScope::NoAudio, tab("Tab one", "21")]
    );
}

#[tokio::test]
async fn the_choices_go_when_the_share_ends() {
    let (mut session, mut controls, _backend) = sharing().await;

    controls
        .apply(
            &mut session,
            CallControlRequest::StopScreenShare,
            Duration::ZERO,
        )
        .await
        .unwrap();

    assert!(controls.status().screen_audio_choices.is_empty());
}
