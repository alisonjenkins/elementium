//! A fake told to refuse returns the refusal variant, never an empty `Ok` (contract rule 6,
//! constitution III). One test per trait. Each also checks the fake succeeds with real data
//! once the refusal is spent, so "refused" is not just "always fails".

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::block_on;
use elementium_platform::call_media::{FrameKey, ParticipantId, TrackId, TrackKind};
use elementium_platform::codec::{DecoderConfig, EncoderConfig, VideoCodec};
use elementium_platform::fake::{
    FakeAudioDevices, FakeCallMedia, FakeCamera, FakeScreenCapture, FakeSecretStore,
    FakeShareAudio, FakeVideoDecoderFactory, FakeVideoEncoderFactory, FakeXr,
};
use elementium_platform::*;
use elementium_types::VideoFrame;

fn video_sink(count: &Arc<AtomicUsize>) -> VideoFrameSink {
    let count = Arc::clone(count);
    Arc::new(move |_frame| {
        count.fetch_add(1, Ordering::SeqCst);
    })
}

fn audio_sink(count: &Arc<AtomicUsize>) -> AudioFrameSink {
    let count = Arc::clone(count);
    Arc::new(move |_frame| {
        count.fetch_add(1, Ordering::SeqCst);
    })
}

fn frame() -> VideoFrame {
    VideoFrame {
        width: 2,
        height: 2,
        data: vec![0; 16],
        timestamp_us: 7,
    }
}

const fn pick_any() -> PickRequest {
    PickRequest {
        monitors: true,
        windows: true,
    }
}

#[test]
fn screen_capture_refuses_pick_and_start() {
    let fake = FakeScreenCapture::default();
    fake.pick.set(PickError::Cancelled);
    let picked = block_on(fake.pick(pick_any()));
    assert!(
        matches!(picked, Err(PickError::Cancelled)),
        "got {picked:?}"
    );

    fake.pick.set(PickError::PermissionDenied);
    let picked = block_on(fake.pick(pick_any()));
    assert!(
        matches!(picked, Err(PickError::PermissionDenied)),
        "got {picked:?}"
    );

    let source = block_on(fake.pick(pick_any())).unwrap();
    let frames = Arc::new(AtomicUsize::new(0));
    fake.start.set(CaptureStartError::PermissionDenied);
    let started = block_on(fake.start(source.clone(), video_sink(&frames)));
    assert!(
        matches!(started, Err(CaptureStartError::PermissionDenied)),
        "got {started:?}"
    );
    assert_eq!(
        frames.load(Ordering::SeqCst),
        0,
        "a refused start delivered frames"
    );

    block_on(fake.start(source, video_sink(&frames))).unwrap();
    assert_eq!(frames.load(Ordering::SeqCst), 1);
}

#[test]
fn screen_capture_reports_its_source_ending() {
    let fake = FakeScreenCapture::default();
    let frames = Arc::new(AtomicUsize::new(0));
    let source = ShareSource::Window {
        id: "w".to_owned(),
        title: "t".to_owned(),
    };
    let handle = block_on(fake.start(source, video_sink(&frames))).expect("start");
    assert!(!handle.source_ended());

    fake.source_end.signal();

    assert!(handle.source_ended());
}

#[test]
fn a_handle_without_an_end_flag_never_reports_the_source_gone() {
    assert!(!CaptureHandle::new(|| Ok(())).source_ended());
}

#[test]
fn screen_capture_without_capability_says_unsupported() {
    let fake = FakeScreenCapture {
        caps: ScreenCaptureCaps::default(),
        ..FakeScreenCapture::default()
    };
    let picked = block_on(fake.pick(pick_any()));
    assert!(
        matches!(picked, Err(PickError::Unsupported)),
        "got {picked:?}"
    );
}

#[test]
fn share_audio_refuses_and_rejects_no_audio_scope() {
    let fake = FakeShareAudio::default();
    let frames = Arc::new(AtomicUsize::new(0));

    fake.start.set(ShareAudioError::PermissionDenied);
    let started = block_on(fake.start(AudioScope::SystemMix, audio_sink(&frames)));
    assert!(
        matches!(started, Err(ShareAudioError::PermissionDenied)),
        "got {started:?}"
    );

    let started = block_on(fake.start(AudioScope::NoAudio, audio_sink(&frames)));
    assert!(
        matches!(started, Err(ShareAudioError::ScopeUnavailable { .. })),
        "got {started:?}"
    );
    assert_eq!(frames.load(Ordering::SeqCst), 0);

    block_on(fake.start(AudioScope::SystemMix, audio_sink(&frames))).unwrap();
    assert_eq!(frames.load(Ordering::SeqCst), 1);
}

#[test]
fn audio_devices_refuse_list_capture_and_playback() {
    let fake = FakeAudioDevices::default();
    let frames = Arc::new(AtomicUsize::new(0));

    fake.list.set(AudioDeviceError::PermissionDenied);
    let listed = block_on(fake.list_inputs());
    assert!(
        matches!(listed, Err(AudioDeviceError::PermissionDenied)),
        "got {listed:?}"
    );
    assert!(!block_on(fake.list_inputs()).unwrap().is_empty());

    fake.capture.set(AudioDeviceError::Busy {
        device_id: "fake-mic".to_owned(),
    });
    let started = block_on(fake.start_capture(None, audio_sink(&frames)));
    assert!(
        matches!(started, Err(AudioDeviceError::Busy { .. })),
        "got {started:?}"
    );
    assert_eq!(frames.load(Ordering::SeqCst), 0);

    fake.playback.set(AudioDeviceError::Unsupported {
        direction: "output",
    });
    let playback = block_on(fake.start_playback(None));
    assert!(
        matches!(playback, Err(AudioDeviceError::Unsupported { .. })),
        "got {playback:?}"
    );
    block_on(fake.start_playback(None)).unwrap();
}

#[test]
fn camera_refuses_list_and_start() {
    let fake = FakeCamera::default();
    let frames = Arc::new(AtomicUsize::new(0));

    fake.list.set(CameraError::PermissionDenied);
    let listed = block_on(fake.list());
    assert!(
        matches!(listed, Err(CameraError::PermissionDenied)),
        "got {listed:?}"
    );
    assert!(!block_on(fake.list()).unwrap().is_empty());

    fake.start.set(CameraError::PermissionDenied);
    let started = block_on(fake.start(None, video_sink(&frames)));
    assert!(
        matches!(started, Err(CameraError::PermissionDenied)),
        "got {started:?}"
    );
    assert_eq!(frames.load(Ordering::SeqCst), 0);

    block_on(fake.start(None, video_sink(&frames))).unwrap();
    assert_eq!(frames.load(Ordering::SeqCst), 1);
}

#[test]
fn encoder_factory_refuses_create_and_encode() {
    let fake = FakeVideoEncoderFactory::default();
    let config = EncoderConfig {
        codec: VideoCodec::Vp8,
        width: 2,
        height: 2,
        bitrate_kbps: 100,
    };

    fake.create.set(EncoderError::UnsupportedResolution {
        codec: VideoCodec::Vp8,
        width: 2,
        height: 2,
    });
    let created = fake.create_encoder(config);
    assert!(matches!(
        created,
        Err(EncoderError::UnsupportedResolution { .. })
    ));

    let unsupported = fake.create_encoder(EncoderConfig {
        codec: VideoCodec::Av1,
        ..config
    });
    assert!(matches!(
        unsupported,
        Err(EncoderError::UnsupportedCodec { .. })
    ));

    let mut encoder = fake.create_encoder(config).unwrap();
    fake.encode.set(EncoderError::Encode {
        source: "boom".into(),
    });
    let refused = encoder.encode(&frame(), false);
    assert!(
        matches!(refused, Err(EncoderError::Encode { .. })),
        "got {refused:?}"
    );
    let first = encoder.encode(&frame(), false).unwrap();
    assert!(first.keyframe && !first.data.is_empty());
    assert_eq!(encoder.implementation().to_string(), "software:fake");
}

#[test]
fn decoder_factory_refuses_create_and_decode() {
    let fake = FakeVideoDecoderFactory::default();
    let config = DecoderConfig {
        codec: VideoCodec::H264,
    };

    fake.create.set(DecoderError::Init {
        source: "no device".into(),
    });
    assert!(matches!(
        fake.create_decoder(config),
        Err(DecoderError::Init { .. })
    ));

    let mut decoder = fake.create_decoder(config).unwrap();
    let input = elementium_platform::codec::EncodedFrame {
        data: vec![1],
        keyframe: true,
        timestamp_us: 9,
    };
    fake.decode.set(DecoderError::Decode {
        source: "corrupt".into(),
    });
    let refused = decoder.decode(&input);
    assert!(
        matches!(refused, Err(DecoderError::Decode { .. })),
        "got {refused:?}"
    );
    let output = decoder.decode(&input).unwrap();
    assert!(!output.data.is_empty());
    assert_eq!(output.timestamp_us, 9);
}

fn grant() -> SfuGrant {
    SfuGrant {
        url: "wss://sfu.example".to_owned(),
        token: "secret".to_owned(),
    }
}

fn participant() -> ParticipantId {
    ParticipantId {
        user_id: "@a:example".to_owned(),
        device_id: "DEV".to_owned(),
    }
}

#[test]
fn call_media_refuses_connect_and_session_operations() {
    let fake = FakeCallMedia::default();

    fake.connect.set(ConnectError::Unauthorized);
    assert!(matches!(
        block_on(fake.connect(grant())),
        Err(ConnectError::Unauthorized)
    ));

    let session = block_on(fake.connect(grant())).ok().unwrap();

    fake.session.set(SessionError::Unsupported {
        track: TrackKind::Screen,
    });
    let published = block_on(session.publish(TrackKind::Screen));
    assert!(
        matches!(published, Err(SessionError::Unsupported { .. })),
        "got {published:?}"
    );

    let track = block_on(session.publish(TrackKind::Camera)).unwrap();
    let unknown = block_on(session.unpublish(TrackId("nope".to_owned())));
    assert!(
        matches!(unknown, Err(SessionError::TrackNotFound { .. })),
        "got {unknown:?}"
    );
    block_on(session.unpublish(track)).unwrap();

    fake.session.set(SessionError::KeyRejected { index: 3 });
    let keyed = session.set_frame_key(participant(), 3, FrameKey::new(vec![1; 16]));
    assert!(
        matches!(keyed, Err(SessionError::KeyRejected { index: 3 })),
        "got {keyed:?}"
    );
    session
        .set_frame_key(participant(), 3, FrameKey::new(vec![1; 16]))
        .unwrap();
    assert_eq!(session.stats().call.keys_received, 1);
}

#[test]
fn secret_store_refuses_and_reports_missing_keys() {
    let fake = FakeSecretStore::default();

    fake.set.set(SecretSetError::Locked);
    let stored = block_on(fake.set("k", SecretValue::new(vec![1])));
    assert!(
        matches!(stored, Err(SecretSetError::Locked)),
        "got {stored:?}"
    );

    let missing = block_on(fake.get("k"));
    assert!(
        matches!(missing, Err(SecretGetError::NotFound { .. })),
        "got {missing:?}"
    );

    block_on(fake.set("k", SecretValue::new(vec![1, 2]))).unwrap();
    fake.get.set(SecretGetError::PermissionDenied);
    let read = block_on(fake.get("k"));
    assert!(
        matches!(read, Err(SecretGetError::PermissionDenied)),
        "got {read:?}"
    );
    assert_eq!(block_on(fake.get("k")).unwrap().expose(), &[1, 2]);

    fake.delete.set(SecretDeleteError::Locked);
    let deleted = block_on(fake.delete("k"));
    assert!(
        matches!(deleted, Err(SecretDeleteError::Locked)),
        "got {deleted:?}"
    );
    block_on(fake.delete("k")).unwrap();
    let again = block_on(fake.delete("k"));
    assert!(
        matches!(again, Err(SecretDeleteError::NotFound { .. })),
        "got {again:?}"
    );
}

#[test]
fn xr_refuses_and_delivers_events() {
    let fake = FakeXr::default();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink: XrEventSink = {
        let seen = Arc::clone(&seen);
        Arc::new(move |event| seen.lock().unwrap().push(event))
    };

    fake.subscribe.set(XrError::NotAvailable);
    assert!(matches!(
        fake.subscribe(Arc::clone(&sink)),
        Err(XrError::NotAvailable)
    ));
    fake.subscribe(sink).unwrap();

    fake.begin.set(XrError::Declined);
    let begun = block_on(fake.begin_session());
    assert!(matches!(begun, Err(XrError::Declined)), "got {begun:?}");
    assert!(
        seen.lock().unwrap().is_empty(),
        "a refused session emitted events"
    );

    block_on(fake.begin_session()).unwrap();
    let again = block_on(fake.begin_session());
    assert!(
        matches!(again, Err(XrError::AlreadyRunning)),
        "got {again:?}"
    );
    fake.emit(XrEvent::TrackingLost);
    block_on(fake.end_session()).unwrap();
    assert_eq!(
        *seen.lock().unwrap(),
        [
            XrEvent::SessionStarted,
            XrEvent::TrackingLost,
            XrEvent::SessionEnded
        ]
    );

    let ended = block_on(fake.end_session());
    assert!(matches!(ended, Err(XrError::NotRunning)), "got {ended:?}");
}

#[test]
fn connected_fake_session_reports_connected_state() {
    let fake = FakeCallMedia::default();
    let session = block_on(fake.connect(grant())).ok().unwrap();
    assert_eq!(
        session.stats().call.state,
        elementium_platform::call_media::CallState::Connected
    );
}

fn frame_of(shade: u8) -> elementium_types::VideoFrame {
    elementium_types::VideoFrame {
        width: 1,
        height: 1,
        data: vec![shade; 4],
        timestamp_us: 0,
    }
}

#[test]
fn call_media_frames_reach_the_slot_of_their_track_and_only_the_newest_is_kept() {
    let fake = FakeCallMedia::default();
    let session = block_on(fake.connect(grant())).ok().unwrap();
    let track = block_on(session.publish(TrackKind::Camera)).unwrap();
    let slot = session
        .frame_slot(&track)
        .expect("a slot for a handed-out track");

    assert!(slot.take().is_none(), "no frame before one is pushed");
    assert!(fake.push_frame(&track, frame_of(1)));
    assert!(fake.push_frame(&track, frame_of(2)));
    assert!(
        matches!(slot.take(), Some(elementium_types::VideoPicture::Rgba(f)) if f.data == vec![2; 4])
    );
    assert!(slot.take().is_none(), "a frame is taken once");

    let unknown = TrackId("nope".to_owned());
    assert!(!fake.push_frame(&unknown, frame_of(3)));
    assert!(session.frame_slot(&unknown).is_none());
}

#[test]
fn call_media_writer_records_what_is_written_per_track() {
    let fake = FakeCallMedia::default();
    let session = block_on(fake.connect(grant())).ok().unwrap();
    let writer = session.media_writer().expect("the fake takes frames");

    let media = |bytes: Vec<u8>| elementium_types::PlaintextMedia::from_encoder(bytes);
    writer
        .write(TrackKind::Microphone, media(vec![1, 2, 3]))
        .unwrap();
    writer.write(TrackKind::Camera, media(vec![9; 40])).unwrap();

    assert_eq!(
        fake.written(),
        vec![(TrackKind::Microphone, 3), (TrackKind::Camera, 40)]
    );
}
