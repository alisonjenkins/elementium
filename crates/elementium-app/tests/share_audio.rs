//! Share audio publishes only what the indicator shows, never the app's own call audio, and
//! only after the indicator is on screen (T124, FR-020).
#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use elementium_app::call::session::{CallSession, CallSessionConfig, MembershipPort};
use elementium_app::call::state::ReconnectPolicy;
use elementium_app::share::audio::{self, ShareAudioStartError, report_scope};
use elementium_app::share::indicator::{ShareIndicator, ShareIndicatorState};
use elementium_app::share::publish::{ScreenShare, ShareEnd};
use elementium_matrixrtc::membership_send::SendError;
use elementium_matrixrtc::sfu_grant::{
    GrantRequest, Jwt, SfuGrant as GrantReply, SfuGrantError, SfuGrantProvider,
};
use elementium_platform::call_media::{
    AudioTrackSource, OutboundAudioStats, TrackKind, TransportStats,
};
use elementium_platform::fake::{FakeCallMedia, FakeScreenCapture, FakeShareAudio};
use elementium_platform::{
    AudioFrameSink, AudioScope, BoxFuture, CaptureHandle, ShareAudioBackend, ShareAudioCaps,
    ShareAudioError, ShareSource, VideoFrameSink,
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

async fn joined() -> Session {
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
    session.join(Duration::ZERO).await.unwrap();
    session
}

/// Records every scope the app asked the backend to capture.
struct Recording {
    inner: FakeShareAudio,
    started: Mutex<Vec<AudioScope>>,
}

impl Recording {
    fn with_caps(application: bool, system_mix: bool) -> Self {
        Self {
            inner: FakeShareAudio {
                caps: ShareAudioCaps {
                    application,
                    system_mix,
                },
                ..FakeShareAudio::default()
            },
            started: Mutex::new(Vec::new()),
        }
    }

    fn started(&self) -> Vec<AudioScope> {
        self.started.lock().unwrap().clone()
    }
}

impl ShareAudioBackend for Recording {
    fn capabilities(&self) -> ShareAudioCaps {
        self.inner.capabilities()
    }

    fn scope_for(&self, source: &ShareSource) -> AudioScope {
        self.inner.scope_for(source)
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

fn window() -> ShareSource {
    ShareSource::Window {
        id: "w1".to_owned(),
        title: "Terminal".to_owned(),
    }
}

fn monitor() -> ShareSource {
    ShareSource::Monitor {
        id: "m1".to_owned(),
        name: "DP-1".to_owned(),
    }
}

fn shown(backend: &Recording, source: &ShareSource) -> ShareIndicatorState {
    let mut state = ShareIndicatorState::default();
    state.show(ShareIndicator::for_share(
        source.clone(),
        backend.scope_for(source),
    ));
    state
}

fn counting_sink() -> (AudioFrameSink, Arc<AtomicUsize>) {
    let frames = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&frames);
    let sink: AudioFrameSink = Arc::new(move |_frame| {
        counter.fetch_add(1, Ordering::SeqCst);
    });
    (sink, frames)
}

fn screen_audio_published(session: &Session) -> bool {
    session
        .published()
        .iter()
        .any(|(kind, _)| *kind == TrackKind::ScreenAudio)
}

#[tokio::test]
async fn nothing_is_captured_or_published_before_the_indicator_is_shown() {
    let backend = Recording::with_caps(true, true);
    let mut session = joined().await;
    let state = ShareIndicatorState::default();
    let (sink, frames) = counting_sink();

    let started = audio::start(&backend, &mut session, &state, sink).await;

    assert!(
        matches!(started, Err(ShareAudioStartError::IndicatorNotShown)),
        "got {started:?}"
    );
    assert!(backend.started().is_empty(), "nothing was captured");
    assert_eq!(frames.load(Ordering::SeqCst), 0);
    assert!(!screen_audio_published(&session));
}

#[tokio::test]
async fn application_audio_publishes_once_the_indicator_shows_it() {
    let backend = Recording::with_caps(true, true);
    let mut session = joined().await;
    let state = shown(&backend, &window());
    let (sink, frames) = counting_sink();

    let share_audio = audio::start(&backend, &mut session, &state, sink)
        .await
        .unwrap()
        .expect("a window carries application audio");

    let scope = AudioScope::Application {
        name: "Terminal".to_owned(),
        stream: None,
    };
    assert_eq!(share_audio.scope(), &scope);
    assert_eq!(backend.started(), [scope], "the shown scope was captured");
    assert_eq!(frames.load(Ordering::SeqCst), 1);
    assert!(screen_audio_published(&session));
}

#[tokio::test]
async fn the_desktop_mix_is_never_asked_for_when_the_backend_cannot_keep_our_output_out() {
    let backend = Recording::with_caps(false, false);
    let mut session = joined().await;
    let mut state = ShareIndicatorState::default();
    // A caller that showed "all system sound" the backend does not offer.
    state.show(ShareIndicator::for_share(monitor(), AudioScope::SystemMix));
    let (sink, _frames) = counting_sink();

    let started = audio::start(&backend, &mut session, &state, sink).await;

    assert!(
        matches!(
            started,
            Err(ShareAudioStartError::ScopeNotOffered {
                scope: AudioScope::SystemMix
            })
        ),
        "got {started:?}"
    );
    assert!(backend.started().is_empty());
    assert!(!screen_audio_published(&session));
}

#[tokio::test]
async fn a_desktop_mix_the_backend_offers_is_captured_after_the_user_was_told() {
    let backend = Recording::with_caps(false, true);
    let mut session = joined().await;
    let state = shown(&backend, &monitor());
    let (sink, _frames) = counting_sink();

    let share_audio = audio::start(&backend, &mut session, &state, sink)
        .await
        .unwrap()
        .expect("a monitor carries the desktop mix");

    assert_eq!(share_audio.scope(), &AudioScope::SystemMix);
    assert_eq!(backend.started(), [AudioScope::SystemMix]);
}

#[tokio::test]
async fn a_share_with_no_audio_publishes_no_audio_track() {
    let backend = Recording::with_caps(false, false);
    let mut session = joined().await;
    let state = shown(&backend, &window());
    let (sink, _frames) = counting_sink();

    let started = audio::start(&backend, &mut session, &state, sink)
        .await
        .unwrap();

    assert!(started.is_none());
    assert!(backend.started().is_empty());
    assert!(!screen_audio_published(&session));
}

#[tokio::test]
async fn a_refused_capture_publishes_nothing() {
    let backend = Recording::with_caps(true, true);
    backend.inner.start.set(ShareAudioError::PermissionDenied);
    let mut session = joined().await;
    let state = shown(&backend, &window());
    let (sink, _frames) = counting_sink();

    let started = audio::start(&backend, &mut session, &state, sink).await;

    assert!(
        matches!(
            started,
            Err(ShareAudioStartError::Capture {
                source: ShareAudioError::PermissionDenied,
                ..
            })
        ),
        "got {started:?}"
    );
    assert!(!screen_audio_published(&session));
}

#[tokio::test]
async fn stopping_unpublishes_the_audio_track() {
    let backend = Recording::with_caps(true, true);
    let mut session = joined().await;
    let state = shown(&backend, &window());
    let (sink, _frames) = counting_sink();
    let share_audio = audio::start(&backend, &mut session, &state, sink)
        .await
        .unwrap()
        .unwrap();

    share_audio.stop(&mut session).await.unwrap();

    assert!(!screen_audio_published(&session));
    assert!(
        session
            .published()
            .iter()
            .any(|(kind, _)| *kind == TrackKind::Microphone),
        "the microphone is untouched"
    );
}

#[tokio::test]
async fn ending_the_share_stops_its_audio_with_it() {
    let backend = Recording::with_caps(true, true);
    let mut session = joined().await;
    let state = shown(&backend, &window());
    let screen = FakeScreenCapture::default();
    let video_sink: VideoFrameSink = Arc::new(|_frame| {});
    let mut share = ScreenShare::start(&screen, &mut session, window(), video_sink)
        .await
        .unwrap();
    let (sink, _frames) = counting_sink();
    let share_audio = audio::start(&backend, &mut session, &state, sink)
        .await
        .unwrap()
        .unwrap();
    share.attach_audio(share_audio);
    assert!(share.audio().is_some());
    assert!(screen_audio_published(&session));

    screen.source_end.signal();
    let reason = share.poll_end().unwrap();
    assert_eq!(reason, ShareEnd::SourceGone);
    share.stop(&mut session, reason).await.unwrap();

    assert!(!screen_audio_published(&session));
    assert!(
        session
            .published()
            .iter()
            .all(|(kind, _)| !matches!(kind, TrackKind::Screen | TrackKind::ScreenAudio)),
        "no share track is left"
    );
}

const fn audio_stats(source: AudioTrackSource) -> OutboundAudioStats {
    OutboundAudioStats {
        frames_captured: 10,
        frames_encoded: 10,
        encrypt_failures: 0,
        write_failures: 0,
        source,
        audio_scope: None,
        capture_overruns: 0,
    }
}

#[test]
fn the_scope_is_reported_on_screen_audio_only() {
    let mut stats = TransportStats {
        outbound_audio: vec![
            audio_stats(AudioTrackSource::Microphone),
            audio_stats(AudioTrackSource::ScreenAudio),
        ],
        ..TransportStats::default()
    };

    report_scope(&mut stats, &AudioScope::SystemMix);

    assert_eq!(stats.outbound_audio[0].audio_scope, None);
    assert_eq!(
        stats.outbound_audio[1].audio_scope,
        Some(AudioScope::SystemMix)
    );
}
