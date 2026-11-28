//! "Follow active tab": with the toggle on, a share of an application's audio moves to whichever
//! of that application's streams is playing, without publishing the track again. Off by default
//! and remembered while the app runs. Headless over the platform fakes.
#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use elementium_app::call::controls::{CallControlRequest, CallControls, ScreenBackends};
use elementium_app::call::session::{CallSession, CallSessionConfig, MembershipPort};
use elementium_app::call::state::ReconnectPolicy;
use elementium_app::share::indicator::AudioIndicator;
use elementium_matrixrtc::membership_send::SendError;
use elementium_matrixrtc::sfu_grant::{
    GrantRequest, Jwt, SfuGrant as GrantReply, SfuGrantError, SfuGrantProvider,
};
use elementium_platform::call_media::{TrackId, TrackKind};
use elementium_platform::capture::{AudioFrameSink, CaptureHandle, VideoFrameSink};
use elementium_platform::fake::{FakeAudioDevices, FakeCallMedia, FakeCamera, FakeScreenCapture};
use elementium_platform::{
    AudioScope, BoxFuture, ShareAudioBackend, ShareAudioCaps, ShareAudioError, ShareSource,
    StreamActivity,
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

const BROWSER: &str = "pid-7";

fn tab(name: &str, stream: &str) -> AudioScope {
    AudioScope::Application {
        name: name.to_owned(),
        stream: Some(stream.to_owned()),
    }
}

fn shown(name: &str, stream: &str) -> AudioIndicator {
    AudioIndicator::Application {
        name: name.to_owned(),
        stream: Some(stream.to_owned()),
    }
}

/// A browser whose second tab is picked for the share. Records every capture it starts and
/// stops; what plays, and whether the next capture opens, can be changed between ticks.
#[derive(Default)]
struct Browser {
    started: Mutex<Vec<AudioScope>>,
    stopped: Arc<Mutex<Vec<AudioScope>>>,
    activity: Mutex<Vec<StreamActivity>>,
    refuse_next: Mutex<bool>,
}

impl Browser {
    fn play(&self, streams: &[(&AudioScope, bool)]) {
        *self.activity.lock().unwrap() = streams
            .iter()
            .map(|(scope, playing)| StreamActivity {
                scope: (*scope).clone(),
                application: BROWSER.to_owned(),
                playing: *playing,
            })
            .collect();
    }

    fn started(&self) -> Vec<AudioScope> {
        self.started.lock().unwrap().clone()
    }

    fn stopped(&self) -> Vec<AudioScope> {
        self.stopped.lock().unwrap().clone()
    }
}

impl ShareAudioBackend for Browser {
    fn capabilities(&self) -> ShareAudioCaps {
        ShareAudioCaps {
            application: true,
            system_mix: false,
        }
    }

    fn scope_for(&self, _source: &ShareSource) -> AudioScope {
        tab("Tab two", "12")
    }

    fn choices(&self, _source: &ShareSource) -> Vec<AudioScope> {
        vec![tab("Tab one", "11"), tab("Tab two", "12")]
    }

    fn stream_activity(&self, _source: &ShareSource) -> Vec<StreamActivity> {
        self.activity.lock().unwrap().clone()
    }

    fn start(
        &self,
        scope: AudioScope,
        _sink: AudioFrameSink,
    ) -> BoxFuture<'_, Result<CaptureHandle, ShareAudioError>> {
        let refused = std::mem::take(&mut *self.refuse_next.lock().unwrap());
        let stopped = Arc::clone(&self.stopped);
        Box::pin(async move {
            if refused {
                return Err(ShareAudioError::PermissionDenied);
            }
            self.started.lock().unwrap().push(scope.clone());
            Ok(CaptureHandle::new(move || {
                stopped.lock().unwrap().push(scope);
                Ok(())
            }))
        })
    }
}

async fn sharing() -> (Session, Controls, Arc<Browser>) {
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
    let backend = Arc::new(Browser::default());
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
    request(
        &mut session,
        &mut controls,
        CallControlRequest::StartScreenShare,
    )
    .await;
    (session, controls, backend)
}

async fn request(session: &mut Session, controls: &mut Controls, request: CallControlRequest) {
    controls
        .apply(session, request, Duration::ZERO)
        .await
        .unwrap();
}

async fn follow(session: &mut Session, controls: &mut Controls, on: bool) {
    request(
        session,
        controls,
        CallControlRequest::SetFollowActiveTab(on),
    )
    .await;
}

/// One call-loop tick a second from `from` to `to` inclusive; whether any of them moved the share.
async fn ticks(controls: &mut Controls, from: u64, to: u64) -> bool {
    let mut moved = false;
    for second in from..=to {
        moved |= controls
            .follow_share_audio(Duration::from_secs(second))
            .await;
    }
    moved
}

fn audio_shown(controls: &Controls) -> AudioIndicator {
    controls.status().screen_indicator.unwrap().audio
}

fn audio_tracks(session: &Session) -> Vec<TrackId> {
    session
        .published()
        .iter()
        .filter(|(kind, _)| *kind == TrackKind::ScreenAudio)
        .map(|(_, id)| id.clone())
        .collect()
}

#[tokio::test]
async fn follow_is_off_by_default_and_a_new_tab_does_not_take_the_share() {
    let (_session, mut controls, backend) = sharing().await;
    assert!(!controls.status().follow_active_tab);
    let (one, two) = (tab("Tab one", "11"), tab("Tab two", "12"));

    backend.play(&[(&one, false), (&two, true)]);
    ticks(&mut controls, 0, 1).await;
    backend.play(&[(&one, true), (&two, true)]);

    assert!(!ticks(&mut controls, 2, 10).await);
    assert_eq!(backend.started(), [two]);
    assert_eq!(audio_shown(&controls), shown("Tab two", "12"));
}

#[tokio::test]
async fn a_tab_that_starts_playing_takes_the_share_in_the_same_track() {
    let (mut session, mut controls, backend) = sharing().await;
    follow(&mut session, &mut controls, true).await;
    let tracks = audio_tracks(&session);
    let (two, three) = (tab("Tab two", "12"), tab("Tab three", "13"));

    backend.play(&[(&two, true)]);
    assert!(!ticks(&mut controls, 0, 1).await);
    backend.play(&[(&two, true), (&three, true)]);

    assert!(ticks(&mut controls, 2, 3).await);
    assert_eq!(backend.started(), [two.clone(), three.clone()]);
    assert_eq!(backend.stopped(), [two]);
    assert_eq!(audio_shown(&controls), shown("Tab three", "13"));
    assert_eq!(
        audio_tracks(&session),
        tracks,
        "the track is not published again"
    );
    assert!(
        controls.status().screen_audio_choices.contains(&three),
        "the new tab is offered too"
    );
}

#[tokio::test]
async fn a_tab_that_will_not_capture_leaves_the_old_one_playing() {
    let (mut session, mut controls, backend) = sharing().await;
    follow(&mut session, &mut controls, true).await;
    let (one, two) = (tab("Tab one", "11"), tab("Tab two", "12"));
    backend.play(&[(&one, false), (&two, true)]);
    ticks(&mut controls, 0, 1).await;
    *backend.refuse_next.lock().unwrap() = true;
    backend.play(&[(&one, true), (&two, true)]);

    assert!(!ticks(&mut controls, 2, 3).await);
    assert_eq!(backend.started(), [two]);
    assert!(backend.stopped().is_empty());
    assert_eq!(audio_shown(&controls), shown("Tab two", "12"));
    assert_eq!(audio_tracks(&session).len(), 1);
}

#[tokio::test]
async fn turning_follow_off_stops_the_share_moving() {
    let (mut session, mut controls, backend) = sharing().await;
    follow(&mut session, &mut controls, true).await;
    let (one, two) = (tab("Tab one", "11"), tab("Tab two", "12"));
    backend.play(&[(&one, false), (&two, true)]);
    ticks(&mut controls, 0, 1).await;
    follow(&mut session, &mut controls, false).await;
    backend.play(&[(&one, true), (&two, true)]);

    assert!(!ticks(&mut controls, 2, 10).await);
    assert_eq!(audio_shown(&controls), shown("Tab two", "12"));
}

#[tokio::test]
async fn follow_is_remembered_after_the_share_ends() {
    let (mut session, mut controls, _backend) = sharing().await;
    follow(&mut session, &mut controls, true).await;

    request(
        &mut session,
        &mut controls,
        CallControlRequest::StopScreenShare,
    )
    .await;

    assert!(controls.status().follow_active_tab);
}
