//! Constitution II for a share: starting and stopping it opens and closes spans carrying the
//! call's correlation id and the screen track's id, and the screen tracks report `audio_scope`
//! and the media-health fields (T121).
//!
//! One process-wide capture serves every test here, so each test looks only at spans whose
//! `call_id` it read from its own session.
#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use elementium_app::call::diagnostics::format_line;
use elementium_app::call::session::{CallSession, CallSessionConfig, MembershipPort};
use elementium_app::call::state::ReconnectPolicy;
use elementium_app::share::audio::{self, report_scope};
use elementium_app::share::indicator::{ShareIndicator, ShareIndicatorState};
use elementium_app::share::publish::{ScreenShare, ShareEnd};
use elementium_matrixrtc::membership_send::SendError;
use elementium_matrixrtc::sfu_grant::{
    GrantRequest, Jwt, SfuGrant as GrantReply, SfuGrantError, SfuGrantProvider,
};
use elementium_observability_test::{CapturedSpan, LogCapture};
use elementium_platform::call_media::{
    AudioTrackSource, OutboundAudioStats, OutboundVideoStats, TransportStats, VideoTrackSource,
};
use elementium_platform::codec::CodecImpl;
use elementium_platform::fake::{FakeCallMedia, FakeScreenCapture, FakeShareAudio};
use elementium_platform::{
    AudioFrameSink, AudioScope, ShareAudioBackend, ShareSource, VideoFrameSink,
};

const WINDOW_TITLE: &str = "Quarterly-Secrets-Doc";

fn capture() -> &'static LogCapture {
    static CAPTURE: OnceLock<LogCapture> = OnceLock::new();
    CAPTURE.get_or_init(|| {
        let capture = LogCapture::new();
        capture.install_global();
        capture
    })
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

type Session = CallSession<FakeCallMedia, Grants, Membership>;

async fn joined() -> Session {
    capture();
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
    session.join(Duration::ZERO).await.unwrap();
    session
}

fn window() -> ShareSource {
    ShareSource::Window {
        id: "w1".to_owned(),
        title: WINDOW_TITLE.to_owned(),
    }
}

fn spans_of(name: &str, call_id: &str) -> Vec<CapturedSpan> {
    capture()
        .spans()
        .into_iter()
        .filter(|span| span.name == name && span.field("call_id") == Some(call_id))
        .collect()
}

fn video_sink() -> VideoFrameSink {
    Arc::new(|_frame| {})
}

fn audio_sink() -> AudioFrameSink {
    Arc::new(|_frame| {})
}

#[tokio::test]
async fn starting_and_stopping_a_share_opens_spans_with_the_call_and_track_ids() {
    let mut session = joined().await;
    let call_id = session.call_id().to_string();
    let screen = FakeScreenCapture::default();

    let share = ScreenShare::start(&screen, &mut session, window(), video_sink())
        .await
        .unwrap();
    let track_id = share.track_id().0.clone();

    let starts = spans_of("share.start", &call_id);
    assert_eq!(starts.len(), 1, "one share.start span for call {call_id}");
    assert_eq!(starts[0].field("track_id"), Some(track_id.as_str()));
    assert_eq!(starts[0].field("source_kind"), Some("window"));
    assert_ne!(
        starts[0].field("track_id"),
        Some(call_id.as_str()),
        "a track id is not the call id"
    );

    share
        .stop(&mut session, ShareEnd::UserStopped)
        .await
        .unwrap();

    let stops = spans_of("share.stop", &call_id);
    assert_eq!(stops.len(), 1, "one share.stop span for call {call_id}");
    assert_eq!(stops[0].field("track_id"), Some(track_id.as_str()));
    assert_eq!(stops[0].field("reason"), Some("user_stopped"));
}

#[tokio::test]
async fn a_closed_window_is_recorded_as_the_reason_the_share_ended() {
    let mut session = joined().await;
    let call_id = session.call_id().to_string();
    let screen = FakeScreenCapture::default();
    let share = ScreenShare::start(&screen, &mut session, window(), video_sink())
        .await
        .unwrap();
    screen.source_end.signal();

    let reason = share.poll_end().unwrap();
    share.stop(&mut session, reason).await.unwrap();

    let stops = spans_of("share.stop", &call_id);
    assert_eq!(stops[0].field("reason"), Some("source_gone"));
}

#[tokio::test]
async fn share_audio_spans_carry_the_scope_kind_and_both_ids() {
    let mut session = joined().await;
    let call_id = session.call_id().to_string();
    let backend = FakeShareAudio::default();
    let mut state = ShareIndicatorState::default();
    state.show(ShareIndicator::for_share(
        window(),
        backend.scope_for(&window()),
    ));

    let share_audio = audio::start(&backend, &mut session, &state, audio_sink())
        .await
        .unwrap()
        .unwrap();
    let track_id = share_audio.track_id().0.clone();
    share_audio.stop(&mut session).await.unwrap();

    let starts = spans_of("share.audio.start", &call_id);
    assert_eq!(starts.len(), 1);
    assert_eq!(starts[0].field("audio_scope"), Some("application"));
    assert_eq!(starts[0].field("track_id"), Some(track_id.as_str()));
    let stops = spans_of("share.audio.stop", &call_id);
    assert_eq!(stops.len(), 1);
    assert_eq!(stops[0].field("track_id"), Some(track_id.as_str()));
}

#[tokio::test]
async fn no_share_span_names_the_shared_window() {
    let mut session = joined().await;
    let call_id = session.call_id().to_string();
    let screen = FakeScreenCapture::default();
    let backend = FakeShareAudio::default();
    let mut state = ShareIndicatorState::default();
    state.show(ShareIndicator::for_share(
        window(),
        backend.scope_for(&window()),
    ));

    let share = ScreenShare::start(&screen, &mut session, window(), video_sink())
        .await
        .unwrap();
    let share_audio = audio::start(&backend, &mut session, &state, audio_sink())
        .await
        .unwrap()
        .unwrap();
    share_audio.stop(&mut session).await.unwrap();
    share
        .stop(&mut session, ShareEnd::UserStopped)
        .await
        .unwrap();

    let spans: Vec<_> = capture()
        .spans()
        .into_iter()
        .filter(|span| span.field("call_id") == Some(call_id.as_str()))
        .collect();
    assert!(spans.len() >= 4, "start and stop of video and audio");
    for span in spans {
        for (key, value) in &span.fields {
            assert!(
                !value.contains(WINDOW_TITLE),
                "span {} field {key} names the shared window",
                span.name
            );
        }
    }
}

fn screen_video() -> OutboundVideoStats {
    OutboundVideoStats {
        track: VideoTrackSource::Screen,
        frames_captured: 300,
        frames_encoded: 290,
        frames_dropped_pacer: 4,
        keyframes_encoded: 3,
        keyframe_requests_received: 2,
        keyframe_requests_answered: 2,
        bitrate_target_kbps: 2500,
        bitrate_actual_kbps: 2400,
        encrypt_failures: 0,
        write_failures: 1,
        encoder_kind: CodecImpl::Software {
            codec: "h264".into(),
        },
        fps_sent: 14.9,
        fps_captured: 2.5,
        packet_loss_pct: Some(0.2),
        rtt_ms: Some(31.0),
    }
}

const fn screen_audio() -> OutboundAudioStats {
    OutboundAudioStats {
        frames_captured: 500,
        frames_encoded: 498,
        encrypt_failures: 0,
        write_failures: 0,
        source: AudioTrackSource::ScreenAudio,
        audio_scope: None,
        capture_overruns: 6,
    }
}

#[test]
fn the_screen_tracks_report_the_scope_and_every_media_health_field() {
    // What the transport reports: it counts frames but does not know the share's scope.
    let mut stats = TransportStats {
        outbound_video: vec![screen_video()],
        outbound_audio: vec![screen_audio()],
        ..TransportStats::default()
    };

    report_scope(
        &mut stats,
        &AudioScope::Application {
            name: WINDOW_TITLE.to_owned(),
            stream: None,
        },
    );
    let line = format_line(&stats, false);

    for field in [
        "video_out track=screen",
        "frames_captured=300",
        "frames_encoded=290",
        "frames_dropped_pacer=4",
        "keyframe_requests_answered=2",
        "bitrate_actual_kbps=2400",
        "write_failures=1",
        "fps_sent=14.9",
        "fps_captured=2.5",
        "packet_loss_pct=0.2",
        "rtt_ms=31.0",
        "audio_out source=screen_audio",
        "capture_overruns=6",
        "audio_scope=application",
    ] {
        assert!(line.contains(field), "missing {field} in {line}");
    }
    assert!(
        !line.contains(WINDOW_TITLE),
        "the line names the application: {line}"
    );
}

#[test]
fn a_microphone_track_never_gets_a_scope() {
    let mut stats = TransportStats {
        outbound_audio: vec![OutboundAudioStats {
            source: AudioTrackSource::Microphone,
            ..screen_audio()
        }],
        ..TransportStats::default()
    };

    report_scope(&mut stats, &AudioScope::SystemMix);

    assert!(!format_line(&stats, false).contains("audio_scope"));
}
