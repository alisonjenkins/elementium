//! Frames a capture delivers reach the transport's writer, encoded: the microphone as Opus on
//! the microphone track, the camera as VP8 on the camera track (the media pipeline, T117).
//! Headless over the platform fakes: no device, socket or output is opened.
#![cfg(target_os = "linux")]
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use elementium_app::call::controls::{
    CallControlRequest, CallControls, ControlsError, MediaTap, ScreenBackends,
};
use elementium_app::call::media_pipeline::MediaPipeline;
use elementium_app::call::session::{CallSession, CallSessionConfig, MembershipPort};
use elementium_app::call::state::ReconnectPolicy;
use elementium_app::share::indicator::AudioIndicator;
use elementium_app::share::publish::ScreenShare;
use elementium_matrixrtc::membership_send::SendError;
use elementium_matrixrtc::sfu_grant::{
    GrantRequest, Jwt, SfuGrant as GrantReply, SfuGrantError, SfuGrantProvider,
};
use elementium_platform::BoxFuture;
use elementium_platform::call_media::{
    AudioTrackSource, CallMediaBackend, CallMediaCaps, ConnectError, MediaSession, SfuGrant,
    TrackKind, TransportStats, VideoTrackSource,
};
use elementium_platform::capture::{AudioFrameSink, CaptureHandle, VideoFrameSink};
use elementium_platform::devices::{
    AudioDeviceError, AudioDevices, AudioDevicesCaps, AudioPlayback, CameraBackend, CameraCaps,
    CameraError,
};
use elementium_platform::fake::{
    FakeAudioDevices, FakeCallMedia, FakeScreenCapture, FakeShareAudio,
};
use elementium_platform::{
    PickError, ScreenCaptureBackend, ShareAudioBackend, ShareAudioError, ShareSource,
};
use elementium_types::{AudioFrame, MediaDevice, VideoFrame};

/// The fake transport, shared so the test can read what was written to it.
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

/// A microphone that delivers two 10 ms buffers (one 20 ms Opus frame) as soon as it starts.
struct Microphone(FakeAudioDevices);

impl AudioDevices for Microphone {
    fn capabilities(&self) -> AudioDevicesCaps {
        self.0.capabilities()
    }

    fn list_inputs(&self) -> BoxFuture<'_, Result<Vec<MediaDevice>, AudioDeviceError>> {
        self.0.list_inputs()
    }

    fn list_outputs(&self) -> BoxFuture<'_, Result<Vec<MediaDevice>, AudioDeviceError>> {
        self.0.list_outputs()
    }

    fn start_capture(
        &self,
        _device_id: Option<String>,
        sink: AudioFrameSink,
    ) -> BoxFuture<'_, Result<CaptureHandle, AudioDeviceError>> {
        Box::pin(async move {
            for _ in 0..2 {
                sink(AudioFrame {
                    sample_rate: 48_000,
                    channels: 1,
                    data: vec![0.25; 480],
                    timestamp_us: 0,
                });
            }
            Ok(CaptureHandle::new(|| Ok(())))
        })
    }

    fn start_playback(
        &self,
        device_id: Option<String>,
    ) -> BoxFuture<'_, Result<AudioPlayback, AudioDeviceError>> {
        self.0.start_playback(device_id)
    }
}

/// A camera that delivers one 64x48 picture as soon as it starts.
struct Camera;

impl CameraBackend for Camera {
    fn capabilities(&self) -> CameraCaps {
        CameraCaps { available: true }
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<MediaDevice>, CameraError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn start(
        &self,
        _device_id: Option<String>,
        sink: VideoFrameSink,
    ) -> BoxFuture<'_, Result<CaptureHandle, CameraError>> {
        Box::pin(async move {
            sink(
                VideoFrame {
                    width: 64,
                    height: 48,
                    data: vec![0x80; 64 * 48 * 4],
                    timestamp_us: 0,
                }
                .into(),
            );
            Ok(CaptureHandle::new(|| Ok(())))
        })
    }
}

fn wait_for(what: &str, done: impl Fn() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[tokio::test]
async fn captured_frames_are_encoded_and_written_to_the_transport() {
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
            publish: vec![TrackKind::Camera, TrackKind::Microphone],
            reconnect: ReconnectPolicy::default(),
        },
    );
    let pipeline = Arc::new(MediaPipeline::start().expect("encoder threads"));
    let mut controls = CallControls::new(
        Microphone(FakeAudioDevices::default()),
        Camera,
        pipeline.audio_sink(),
        pipeline.video_sink(),
    )
    .with_media_tap(pipeline);

    session.join(Duration::ZERO).await.unwrap();
    controls.begin(&mut session).await.unwrap();

    wait_for("an encoded frame of each track", || {
        let written = fake.written();
        written.iter().any(|(t, _)| *t == TrackKind::Microphone)
            && written.iter().any(|(t, _)| *t == TrackKind::Camera)
    });
    let written = fake.written();
    assert!(
        written.iter().all(|(track, bytes)| *bytes > 0
            && matches!(track, TrackKind::Microphone | TrackKind::Camera)),
        "empty or foreign frames: {written:?}"
    );

    let mut stats = TransportStats::default();
    controls.add_media_stats(&mut stats);
    let audio = stats.outbound_audio.first().expect("an audio line");
    assert_eq!(audio.frames_captured, 2, "two 10 ms buffers captured");
    assert_eq!(audio.frames_encoded, 1, "one 20 ms Opus frame out of them");
    let video = stats.outbound_video.first().expect("a video line");
    assert_eq!(video.frames_captured, 1);
    assert!(video.frames_encoded >= 1 && video.keyframes_encoded >= 1);
    assert_eq!(audio.write_failures + video.write_failures, 0);
}

#[tokio::test]
async fn a_share_whose_source_ends_is_sent_then_unpublished_and_reported() {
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
    let pipeline = Arc::new(MediaPipeline::start().expect("encoder threads"));
    let tap: Arc<dyn MediaTap> = Arc::<MediaPipeline>::clone(&pipeline);
    let mut controls = CallControls::new(
        Microphone(FakeAudioDevices::default()),
        Camera,
        pipeline.audio_sink(),
        pipeline.video_sink(),
    )
    .with_screen_sinks(pipeline.screen_sink(), pipeline.screen_audio_sink())
    .with_media_tap(tap);
    session.join(Duration::ZERO).await.unwrap();
    controls.sync_media(&session);

    let screen = FakeScreenCapture::default();
    let (video, _audio) = controls.screen_sinks().expect("the call has screen sinks");
    let source = ShareSource::Window {
        id: "w1".to_owned(),
        title: "Window".to_owned(),
    };
    let share = ScreenShare::start(&screen, &mut session, source, video)
        .await
        .unwrap();
    assert!(controls.adopt_share(share).is_none());
    assert!(controls.status().screen_live);
    wait_for("an encoded screen frame", || {
        fake.written().iter().any(|(t, _)| *t == TrackKind::Screen)
    });

    assert!(!controls.end_share_if_gone(&mut session).await);
    assert!(
        controls.status().screen_live,
        "a live source keeps the share"
    );

    screen.source_end.signal();
    assert!(controls.end_share_if_gone(&mut session).await);
    assert!(!controls.status().screen_live);
    assert!(
        session
            .published()
            .iter()
            .all(|(kind, _)| *kind != TrackKind::Screen),
        "the screen track is unpublished"
    );
    assert!(!controls.end_share_if_gone(&mut session).await);
}

#[tokio::test]
async fn screen_share_frames_are_written_under_the_screen_track_keys() {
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
            publish: vec![TrackKind::Screen, TrackKind::ScreenAudio],
            reconnect: ReconnectPolicy::default(),
        },
    );
    let pipeline = Arc::new(MediaPipeline::start().expect("encoder threads"));
    session.join(Duration::ZERO).await.unwrap();
    pipeline.bind(session.media_writer());

    (pipeline.screen_sink())(
        VideoFrame {
            width: 128,
            height: 96,
            data: vec![0x40; 128 * 96 * 4],
            timestamp_us: 0,
        }
        .into(),
    );
    (pipeline.screen_audio_sink())(AudioFrame {
        sample_rate: 48_000,
        channels: 2,
        data: vec![0.25; 960 * 2],
        timestamp_us: 0,
    });

    wait_for("an encoded frame of each screen track", || {
        let written = fake.written();
        written.iter().any(|(t, _)| *t == TrackKind::Screen)
            && written.iter().any(|(t, _)| *t == TrackKind::ScreenAudio)
    });
    let written = fake.written();
    assert!(
        written.iter().all(|(track, bytes)| *bytes > 0
            && matches!(track, TrackKind::Screen | TrackKind::ScreenAudio)),
        "empty or foreign frames: {written:?}"
    );

    let mut stats = TransportStats::default();
    pipeline.add_stats(&mut stats);
    let video = stats.outbound_video.first().expect("a video line");
    assert_eq!(video.track, VideoTrackSource::Screen);
    assert!(video.keyframes_encoded >= 1);
    let audio = stats.outbound_audio.first().expect("an audio line");
    assert_eq!(audio.source, AudioTrackSource::ScreenAudio);
    assert_eq!(audio.frames_encoded, 1);
}

/// A joined session with no tracks, and controls with a pipeline's screen sinks and the fake
/// screen backends, ready for the user to ask for a share.
async fn sharing_ready() -> (
    Arc<FakeCallMedia>,
    CallSession<SharedFake, Grants, Membership>,
    CallControls<Microphone, Camera>,
    Arc<FakeScreenCapture>,
) {
    sharing_ready_with(Arc::new(FakeShareAudio::default())).await
}

async fn sharing_ready_with(
    share_audio: Arc<dyn ShareAudioBackend>,
) -> (
    Arc<FakeCallMedia>,
    CallSession<SharedFake, Grants, Membership>,
    CallControls<Microphone, Camera>,
    Arc<FakeScreenCapture>,
) {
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
    let pipeline = Arc::new(MediaPipeline::start().expect("encoder threads"));
    let screen = Arc::new(FakeScreenCapture::default());
    let capture: Arc<dyn ScreenCaptureBackend> = Arc::<FakeScreenCapture>::clone(&screen);
    let backends = ScreenBackends {
        capture,
        audio: share_audio,
    };
    let controls = CallControls::new(
        Microphone(FakeAudioDevices::default()),
        Camera,
        pipeline.audio_sink(),
        pipeline.video_sink(),
    )
    .with_screen_sinks(pipeline.screen_sink(), pipeline.screen_audio_sink())
    .with_screen_backends(backends)
    .with_media_tap(pipeline);
    session.join(Duration::ZERO).await.unwrap();
    controls.sync_media(&session);
    (fake, session, controls, screen)
}

fn published(session: &CallSession<SharedFake, Grants, Membership>, track: TrackKind) -> bool {
    session.published().iter().any(|(kind, _)| *kind == track)
}

#[tokio::test]
async fn asking_for_a_share_publishes_the_screen_and_its_audio_and_asking_to_stop_ends_both() {
    let (fake, mut session, mut controls, _screen) = sharing_ready().await;

    let report = controls
        .apply(
            &mut session,
            CallControlRequest::StartScreenShare,
            Duration::ZERO,
        )
        .await
        .unwrap();
    assert!(report.is_none());
    let status = controls.status();
    assert!(status.screen_live);
    assert_eq!(status.screen_error, None);
    assert!(
        status.screen_indicator.is_some(),
        "the user is told what is shared"
    );
    assert!(published(&session, TrackKind::Screen));
    assert!(published(&session, TrackKind::ScreenAudio));
    wait_for("an encoded screen frame", || {
        fake.written().iter().any(|(t, _)| *t == TrackKind::Screen)
    });

    controls
        .apply(
            &mut session,
            CallControlRequest::StopScreenShare,
            Duration::ZERO,
        )
        .await
        .unwrap();
    let status = controls.status();
    assert!(!status.screen_live);
    assert_eq!(status.screen_indicator, None);
    assert!(!published(&session, TrackKind::Screen));
    assert!(!published(&session, TrackKind::ScreenAudio));
}

#[tokio::test]
async fn a_share_whose_audio_fails_to_start_says_no_audio() {
    let share_audio = Arc::new(FakeShareAudio::default());
    share_audio.start.set(ShareAudioError::PermissionDenied);
    let (_fake, mut session, mut controls, _screen) = sharing_ready_with(share_audio).await;

    controls
        .apply(
            &mut session,
            CallControlRequest::StartScreenShare,
            Duration::ZERO,
        )
        .await
        .unwrap();
    let status = controls.status();
    assert!(status.screen_live, "the picture still goes out");
    assert!(published(&session, TrackKind::Screen));
    assert!(!published(&session, TrackKind::ScreenAudio));
    let indicator = status.screen_indicator.expect("the share is indicated");
    assert_eq!(indicator.audio, AudioIndicator::None);
    assert!(
        indicator.text().ends_with("no audio"),
        "{}",
        indicator.text()
    );
}

#[tokio::test]
async fn a_cancelled_picker_starts_nothing_and_says_why() {
    let (_fake, mut session, mut controls, screen) = sharing_ready().await;
    screen.pick.set(PickError::Cancelled);

    let result = controls
        .apply(
            &mut session,
            CallControlRequest::StartScreenShare,
            Duration::ZERO,
        )
        .await;
    assert!(matches!(result, Err(ControlsError::ScreenCancelled)));
    let status = controls.status();
    assert!(!status.screen_live);
    assert!(
        status
            .screen_error
            .as_deref()
            .is_some_and(|text| text.contains("closed the screen picker")),
        "the status says why: {:?}",
        status.screen_error
    );
    assert!(!published(&session, TrackKind::Screen));

    controls
        .apply(
            &mut session,
            CallControlRequest::StartScreenShare,
            Duration::ZERO,
        )
        .await
        .unwrap();
    assert_eq!(
        controls.status().screen_error,
        None,
        "a new start clears it"
    );
}

#[tokio::test]
async fn a_share_without_audio_backends_or_sinks_is_unavailable() {
    let fake = Arc::new(FakeCallMedia::default());
    let mut session = CallSession::new(
        SharedFake(fake),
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
    let pipeline = MediaPipeline::start().expect("encoder threads");
    let mut controls = CallControls::new(
        Microphone(FakeAudioDevices::default()),
        Camera,
        pipeline.audio_sink(),
        pipeline.video_sink(),
    );
    session.join(Duration::ZERO).await.unwrap();
    let result = controls
        .apply(
            &mut session,
            CallControlRequest::StartScreenShare,
            Duration::ZERO,
        )
        .await;
    assert!(matches!(result, Err(ControlsError::ScreenUnavailable)));
}
