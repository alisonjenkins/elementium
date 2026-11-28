//! In-call controls, headless, against the platform fakes: mute, camera, device change and
//! leave, driven by `CallControlRequest` messages through a Bevy `App` (T100, controls half).
//! No real microphone or camera is ever opened.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::unwrap_used
)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bevy::prelude::*;
use elementium_app::call::controls::{
    CallControlRequest, CallControls, ControlsError, ControlsPlugin, ControlsStatus,
};
use elementium_app::call::session::{CallSession, CallSessionConfig, LeaveReport, MembershipPort};
use elementium_app::call::state::{CallState, ReconnectPolicy};
use elementium_matrixrtc::membership_send::SendError;
use elementium_matrixrtc::sfu_grant::{
    GrantRequest, Jwt, SfuGrant as GrantReply, SfuGrantError, SfuGrantProvider,
};
use elementium_platform::BoxFuture;
use elementium_platform::call_media::{
    CallMediaBackend, CallMediaCaps, ConnectError, MediaSession, SessionError, SfuGrant, TrackKind,
};
use elementium_platform::capture::{AudioFrameSink, CaptureHandle, VideoFrameSink};
use elementium_platform::devices::{
    AudioDeviceError, AudioDevices, AudioDevicesCaps, AudioPlayback, CameraBackend, CameraCaps,
    CameraError,
};
use elementium_platform::fake::{FakeAudioDevices, FakeCallMedia, FakeCamera};
use elementium_types::MediaDevice;

const NOW: Duration = Duration::ZERO;

/// What the spy devices saw. A capture is live while it was started and not yet stopped.
#[derive(Debug, Default)]
struct Log {
    mic_started: Mutex<Vec<Option<String>>>,
    camera_started: Mutex<Vec<Option<String>>>,
    mic_stopped: AtomicUsize,
    camera_stopped: AtomicUsize,
    audio_frames: AtomicUsize,
    video_frames: AtomicUsize,
}

impl Log {
    fn mic_live(&self) -> usize {
        self.mic_started.lock().unwrap().len() - self.mic_stopped.load(Ordering::SeqCst)
    }

    fn camera_live(&self) -> usize {
        self.camera_started.lock().unwrap().len() - self.camera_stopped.load(Ordering::SeqCst)
    }

    fn mic_devices(&self) -> Vec<Option<String>> {
        self.mic_started.lock().unwrap().clone()
    }

    fn camera_devices(&self) -> Vec<Option<String>> {
        self.camera_started.lock().unwrap().clone()
    }
}

/// The platform fake, recording each start and each stop of its captures.
struct SpyAudio {
    fake: Arc<FakeAudioDevices>,
    log: Arc<Log>,
}

impl AudioDevices for SpyAudio {
    fn capabilities(&self) -> AudioDevicesCaps {
        self.fake.capabilities()
    }

    fn list_inputs(&self) -> BoxFuture<'_, Result<Vec<MediaDevice>, AudioDeviceError>> {
        self.fake.list_inputs()
    }

    fn list_outputs(&self) -> BoxFuture<'_, Result<Vec<MediaDevice>, AudioDeviceError>> {
        self.fake.list_outputs()
    }

    fn start_capture(
        &self,
        device_id: Option<String>,
        sink: AudioFrameSink,
    ) -> BoxFuture<'_, Result<CaptureHandle, AudioDeviceError>> {
        let log = Arc::clone(&self.log);
        let starting = self.fake.start_capture(device_id.clone(), sink);
        Box::pin(async move {
            let handle = starting.await?;
            log.mic_started.lock().unwrap().push(device_id);
            Ok(CaptureHandle::new(move || {
                log.mic_stopped.fetch_add(1, Ordering::SeqCst);
                handle.stop()
            }))
        })
    }

    fn start_playback(
        &self,
        device_id: Option<String>,
    ) -> BoxFuture<'_, Result<AudioPlayback, AudioDeviceError>> {
        self.fake.start_playback(device_id)
    }
}

struct SpyCamera {
    fake: Arc<FakeCamera>,
    log: Arc<Log>,
}

impl CameraBackend for SpyCamera {
    fn capabilities(&self) -> CameraCaps {
        self.fake.capabilities()
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<MediaDevice>, CameraError>> {
        self.fake.list()
    }

    fn start(
        &self,
        device_id: Option<String>,
        sink: VideoFrameSink,
    ) -> BoxFuture<'_, Result<CaptureHandle, CameraError>> {
        let log = Arc::clone(&self.log);
        let starting = self.fake.start(device_id.clone(), sink);
        Box::pin(async move {
            let handle = starting.await?;
            log.camera_started.lock().unwrap().push(device_id);
            Ok(CaptureHandle::new(move || {
                log.camera_stopped.fetch_add(1, Ordering::SeqCst);
                handle.stop()
            }))
        })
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

/// Lets the test keep a handle on the fake backend the session owns.
struct SharedMedia(Arc<FakeCallMedia>);

impl CallMediaBackend for SharedMedia {
    fn capabilities(&self) -> CallMediaCaps {
        self.0.capabilities()
    }

    fn connect(&self, sfu: SfuGrant) -> BoxFuture<'_, Result<Box<dyn MediaSession>, ConnectError>> {
        self.0.connect(sfu)
    }
}

type Session = CallSession<SharedMedia, Grants, Membership>;
type Controls = CallControls<SpyAudio, SpyCamera>;

/// The call and its controls, plus what happened to each request.
/// A `NonSend` resource: a running capture is `Send` but not `Sync`.
struct Harness {
    runtime: tokio::runtime::Runtime,
    session: Session,
    controls: Controls,
    errors: Vec<ControlsError>,
    left: Option<LeaveReport>,
}

/// What the test keeps hold of: the fakes to script and the spy log.
struct Rig {
    log: Arc<Log>,
    media: Arc<FakeCallMedia>,
    audio: Arc<FakeAudioDevices>,
    camera: Arc<FakeCamera>,
}

/// Applies each request message to the call, as the app's call scene will.
fn drive(
    mut requests: MessageReader<CallControlRequest>,
    mut harness: NonSendMut<Harness>,
    mut status: ResMut<ControlsStatus>,
) {
    let harness = &mut *harness;
    for request in requests.read() {
        let outcome = harness.runtime.block_on(harness.controls.apply(
            &mut harness.session,
            request.clone(),
            NOW,
        ));
        match outcome {
            Ok(Some(report)) => harness.left = Some(report),
            Ok(None) => {}
            Err(error) => harness.errors.push(error),
        }
    }
    *status = harness.controls.status();
}

/// A joined call (camera and microphone published) with capture running for both.
fn joined_call() -> (App, Rig) {
    let log = Arc::new(Log::default());
    let media = Arc::new(FakeCallMedia::default());
    let audio = Arc::new(FakeAudioDevices::default());
    let camera = Arc::new(FakeCamera::default());
    let frames = Arc::clone(&log);
    let audio_sink: AudioFrameSink = Arc::new(move |_frame| {
        frames.audio_frames.fetch_add(1, Ordering::SeqCst);
    });
    let frames = Arc::clone(&log);
    let video_sink: VideoFrameSink = Arc::new(move |_frame| {
        frames.video_frames.fetch_add(1, Ordering::SeqCst);
    });
    let controls = CallControls::new(
        SpyAudio {
            fake: Arc::clone(&audio),
            log: Arc::clone(&log),
        },
        SpyCamera {
            fake: Arc::clone(&camera),
            log: Arc::clone(&log),
        },
        audio_sink,
        video_sink,
    );
    let mut session = CallSession::new(
        SharedMedia(Arc::clone(&media)),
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
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    runtime.block_on(session.join(NOW)).unwrap();
    let mut harness = Harness {
        runtime,
        session,
        controls,
        errors: Vec::new(),
        left: None,
    };
    harness
        .runtime
        .block_on(harness.controls.begin(&mut harness.session))
        .unwrap();

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, ControlsPlugin))
        .add_systems(Update, drive);
    app.world_mut().insert_non_send(harness);
    app.update();
    (
        app,
        Rig {
            log,
            media,
            audio,
            camera,
        },
    )
}

fn send(app: &mut App, request: CallControlRequest) {
    app.world_mut().write_message(request);
    app.update();
}

fn harness(app: &App) -> &Harness {
    app.world().non_send::<Harness>()
}

fn status(app: &App) -> ControlsStatus {
    app.world().resource::<ControlsStatus>().clone()
}

fn published(app: &App) -> Vec<TrackKind> {
    let mut kinds: Vec<_> = harness(app)
        .session
        .published()
        .iter()
        .map(|(kind, _)| *kind)
        .collect();
    kinds.sort_by_key(|kind| format!("{kind:?}"));
    kinds
}

fn track_id(app: &App, kind: TrackKind) -> String {
    harness(app)
        .session
        .published()
        .iter()
        .find(|(k, _)| *k == kind)
        .map(|(_, id)| id.0.clone())
        .expect("track is published")
}

#[test]
fn a_joined_call_starts_with_microphone_and_camera_live() {
    let (app, rig) = joined_call();

    let shown = status(&app);
    assert!(shown.microphone_live && shown.camera_live);
    assert_eq!((rig.log.mic_live(), rig.log.camera_live()), (1, 1));
    assert_eq!(published(&app), [TrackKind::Camera, TrackKind::Microphone]);
    assert_eq!(rig.log.audio_frames.load(Ordering::SeqCst), 1);
    assert_eq!(rig.log.video_frames.load(Ordering::SeqCst), 1);
}

#[test]
fn muting_stops_the_microphone_and_its_track_without_ending_the_call() {
    let (mut app, rig) = joined_call();

    send(&mut app, CallControlRequest::SetMuted(true));

    assert!(!status(&app).microphone_live);
    assert_eq!(rig.log.mic_live(), 0, "the microphone is released");
    assert_eq!(published(&app), [TrackKind::Camera]);
    assert_eq!(harness(&app).session.state(), &CallState::Connected);
    assert!(status(&app).camera_live, "mute leaves the camera alone");
    assert!(harness(&app).errors.is_empty());
}

#[test]
fn unmuting_captures_and_publishes_again() {
    let (mut app, rig) = joined_call();
    send(&mut app, CallControlRequest::SetMuted(true));

    send(&mut app, CallControlRequest::SetMuted(false));

    assert!(status(&app).microphone_live);
    assert_eq!(rig.log.mic_live(), 1);
    assert_eq!(published(&app), [TrackKind::Camera, TrackKind::Microphone]);
    assert_eq!(rig.log.audio_frames.load(Ordering::SeqCst), 2);
}

#[test]
fn muting_twice_is_harmless() {
    let (mut app, rig) = joined_call();

    send(&mut app, CallControlRequest::SetMuted(true));
    send(&mut app, CallControlRequest::SetMuted(true));

    assert_eq!(rig.log.mic_live(), 0);
    assert_eq!(rig.log.mic_stopped.load(Ordering::SeqCst), 1);
    assert!(harness(&app).errors.is_empty());
}

#[test]
fn a_transport_that_refuses_the_unpublish_still_stops_the_audio() {
    let (mut app, rig) = joined_call();
    rig.media.session.set(SessionError::Closed);

    send(&mut app, CallControlRequest::SetMuted(true));

    assert_eq!(
        rig.log.mic_live(),
        0,
        "audio stops even if the SFU call fails"
    );
    assert!(!status(&app).microphone_live);
    assert!(matches!(
        harness(&app).errors.as_slice(),
        [ControlsError::Session {
            operation: "unpublish",
            track: TrackKind::Microphone,
            ..
        }]
    ));
}

#[test]
fn turning_the_camera_off_and_on_releases_and_reopens_it() {
    let (mut app, rig) = joined_call();

    send(&mut app, CallControlRequest::SetCameraOn(false));
    assert!(!status(&app).camera_live);
    assert_eq!(rig.log.camera_live(), 0, "the camera is released");
    assert_eq!(published(&app), [TrackKind::Microphone]);
    assert_eq!(harness(&app).session.state(), &CallState::Connected);

    send(&mut app, CallControlRequest::SetCameraOn(true));
    assert!(status(&app).camera_live);
    assert_eq!(rig.log.camera_live(), 1);
    assert_eq!(published(&app), [TrackKind::Camera, TrackKind::Microphone]);
    assert_eq!(rig.log.video_frames.load(Ordering::SeqCst), 2);
}

#[test]
fn a_camera_that_will_not_open_leaves_the_call_without_video() {
    let (mut app, rig) = joined_call();
    send(&mut app, CallControlRequest::SetCameraOn(false));
    rig.camera.start.set(CameraError::PermissionDenied);

    send(&mut app, CallControlRequest::SetCameraOn(true));

    assert!(!status(&app).camera_live);
    assert_eq!(published(&app), [TrackKind::Microphone]);
    assert!(matches!(
        harness(&app).errors.as_slice(),
        [ControlsError::Camera {
            source: CameraError::PermissionDenied,
            ..
        }]
    ));
}

#[test]
fn changing_the_microphone_switches_capture_and_republishes() {
    let (mut app, rig) = joined_call();
    let before = track_id(&app, TrackKind::Microphone);

    send(
        &mut app,
        CallControlRequest::ChangeMicrophone(Some("usb-mic".to_owned())),
    );

    assert_eq!(rig.log.mic_devices(), [None, Some("usb-mic".to_owned())]);
    assert_eq!(rig.log.mic_live(), 1, "the old capture is stopped");
    assert_eq!(status(&app).microphone_device.as_deref(), Some("usb-mic"));
    assert!(status(&app).microphone_live);
    assert_ne!(track_id(&app, TrackKind::Microphone), before, "republished");
    assert_eq!(published(&app).len(), 2, "one track per kind");
    assert!(harness(&app).errors.is_empty());
}

#[test]
fn changing_the_camera_switches_capture_and_republishes() {
    let (mut app, rig) = joined_call();
    let before = track_id(&app, TrackKind::Camera);

    send(
        &mut app,
        CallControlRequest::ChangeCamera(Some("usb-cam".to_owned())),
    );

    assert_eq!(rig.log.camera_devices(), [None, Some("usb-cam".to_owned())]);
    assert_eq!(rig.log.camera_live(), 1);
    assert_eq!(status(&app).camera_device.as_deref(), Some("usb-cam"));
    assert_ne!(track_id(&app, TrackKind::Camera), before);
    assert_eq!(published(&app).len(), 2);
}

#[test]
fn a_device_that_will_not_open_keeps_the_old_one_running() {
    let (mut app, rig) = joined_call();
    let before = track_id(&app, TrackKind::Microphone);
    rig.audio.capture.set(AudioDeviceError::NotFound {
        device_id: "gone".to_owned(),
    });

    send(
        &mut app,
        CallControlRequest::ChangeMicrophone(Some("gone".to_owned())),
    );

    assert_eq!(rig.log.mic_live(), 1, "the old microphone still captures");
    assert!(status(&app).microphone_live);
    assert_eq!(status(&app).microphone_device, None);
    assert_eq!(track_id(&app, TrackKind::Microphone), before);
    assert!(matches!(
        harness(&app).errors.as_slice(),
        [ControlsError::Microphone {
            source: AudioDeviceError::NotFound { .. },
            ..
        }]
    ));
}

#[test]
fn a_device_chosen_while_muted_is_used_on_unmute() {
    let (mut app, rig) = joined_call();
    send(&mut app, CallControlRequest::SetMuted(true));

    send(
        &mut app,
        CallControlRequest::ChangeMicrophone(Some("usb-mic".to_owned())),
    );
    assert_eq!(rig.log.mic_live(), 0, "choosing a device does not unmute");
    assert_eq!(status(&app).microphone_device.as_deref(), Some("usb-mic"));

    send(&mut app, CallControlRequest::SetMuted(false));
    assert_eq!(rig.log.mic_devices(), [None, Some("usb-mic".to_owned())]);
    assert!(status(&app).microphone_live);
}

#[test]
fn leaving_releases_both_devices_and_ends_the_call() {
    let (mut app, rig) = joined_call();

    send(&mut app, CallControlRequest::Leave);

    assert_eq!(harness(&app).session.state(), &CallState::Idle);
    assert_eq!((rig.log.mic_live(), rig.log.camera_live()), (0, 0));
    assert_eq!(status(&app), ControlsStatus::default());
    assert!(harness(&app).session.published().is_empty());
    let report = harness(&app).left.as_ref().expect("leave reported");
    assert!(report.failures.is_empty(), "{:?}", report.failures);
}

#[test]
fn leaving_with_the_microphone_muted_still_releases_the_camera() {
    let (mut app, rig) = joined_call();
    send(&mut app, CallControlRequest::SetMuted(true));

    send(&mut app, CallControlRequest::Leave);

    assert_eq!((rig.log.mic_live(), rig.log.camera_live()), (0, 0));
    assert_eq!(harness(&app).session.state(), &CallState::Idle);
}

#[test]
fn leaving_twice_reports_the_second_as_an_error_and_keeps_devices_released() {
    let (mut app, rig) = joined_call();
    send(&mut app, CallControlRequest::Leave);

    send(&mut app, CallControlRequest::Leave);

    assert!(matches!(
        harness(&app).errors.as_slice(),
        [ControlsError::Leave(_)]
    ));
    assert_eq!((rig.log.mic_live(), rig.log.camera_live()), (0, 0));
}

fn ids(devices: &[MediaDevice]) -> Vec<&str> {
    devices.iter().map(|device| device.id.as_str()).collect()
}

#[test]
fn listing_devices_shows_the_microphones_and_cameras_to_pick_from() {
    let (mut app, _rig) = joined_call();
    assert!(
        status(&app).microphones.is_empty(),
        "not listed until asked"
    );

    send(&mut app, CallControlRequest::ListDevices);

    assert_eq!(ids(&status(&app).microphones), ["fake-mic"]);
    assert_eq!(ids(&status(&app).cameras), ["fake-cam"]);
    assert!(harness(&app).errors.is_empty());
}

#[test]
fn a_list_that_is_refused_leaves_only_that_kind_empty_and_the_call_up() {
    let (mut app, rig) = joined_call();
    rig.audio.list.set(AudioDeviceError::PermissionDenied);

    send(&mut app, CallControlRequest::ListDevices);

    assert!(status(&app).microphones.is_empty());
    assert_eq!(ids(&status(&app).cameras), ["fake-cam"]);
    assert!(status(&app).microphone_live, "the running capture is kept");
    assert_eq!(harness(&app).session.state(), &CallState::Connected);
}
