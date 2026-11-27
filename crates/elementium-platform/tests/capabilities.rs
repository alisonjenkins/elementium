//! Pins what each fake and value type reports, so a wrong or defaulted capability is caught.
//! Every capability is set to a value that differs from `Default`, so a `Default::default()`
//! body cannot pass. constitution III.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use elementium_platform::call_media::FrameKey;
use elementium_platform::codec::{CodecCaps, VideoCodec};
use elementium_platform::fake::{
    FakeAudioDevices, FakeCallMedia, FakeCamera, FakeScreenCapture, FakeShareAudio,
    FakeVideoDecoderFactory, FakeVideoEncoderFactory, FakeXr,
};
use elementium_platform::*;

#[test]
fn frame_key_exposes_the_bytes_it_was_built_from() {
    let key = FrameKey::new(vec![9, 8, 7, 6]);
    assert_eq!(key.expose(), &[9, 8, 7, 6]);
}

#[test]
fn capture_handle_drop_runs_the_stop_action_once() {
    let stops = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&stops);
    let handle = CaptureHandle::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
    assert_eq!(stops.load(Ordering::SeqCst), 0, "stop ran before drop");
    drop(handle);
    assert_eq!(stops.load(Ordering::SeqCst), 1, "drop did not stop");
}

#[test]
fn capture_handle_stop_runs_the_action_once_and_drop_does_not_repeat_it() {
    let stops = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&stops);
    let handle = CaptureHandle::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
    handle.stop().unwrap();
    assert_eq!(stops.load(Ordering::SeqCst), 1);
}

#[test]
fn capture_handle_drop_with_failing_stop_does_not_panic() {
    let handle = CaptureHandle::new(|| {
        Err(CaptureStopError::Backend {
            source: "boom".into(),
        })
    });
    drop(handle);
}

#[test]
fn codec_caps_supports_a_codec_in_either_list() {
    let hardware_only = CodecCaps {
        hardware: vec![VideoCodec::H264],
        software: Vec::new(),
    };
    assert!(hardware_only.supports(VideoCodec::H264));
    assert!(!hardware_only.supports(VideoCodec::Vp8));

    let software_only = CodecCaps {
        hardware: Vec::new(),
        software: vec![VideoCodec::Vp8],
    };
    assert!(software_only.supports(VideoCodec::Vp8));
    assert!(!software_only.supports(VideoCodec::H264));

    assert!(!CodecCaps::default().supports(VideoCodec::Vp8));
}

#[test]
fn screen_capture_reports_its_configured_caps() {
    let fake = FakeScreenCapture {
        caps: ScreenCaptureCaps {
            monitors: false,
            windows: true,
            app_audio: false,
        },
        ..FakeScreenCapture::default()
    };
    assert_eq!(
        ScreenCaptureBackend::capabilities(&fake),
        ScreenCaptureCaps {
            monitors: false,
            windows: true,
            app_audio: false,
        }
    );
}

#[test]
fn share_audio_reports_its_configured_caps() {
    let fake = FakeShareAudio {
        caps: ShareAudioCaps {
            application: false,
            system_mix: true,
        },
        ..FakeShareAudio::default()
    };
    assert_eq!(
        ShareAudioBackend::capabilities(&fake),
        ShareAudioCaps {
            application: false,
            system_mix: true,
        }
    );
}

#[test]
fn share_audio_window_gets_application_scope_only_when_supported() {
    let window = ShareSource::Window {
        id: "w".to_owned(),
        title: "Game".to_owned(),
    };

    let supported = FakeShareAudio {
        caps: ShareAudioCaps {
            application: true,
            system_mix: false,
        },
        ..FakeShareAudio::default()
    };
    assert_eq!(
        supported.scope_for(&window),
        AudioScope::Application {
            name: "Game".to_owned(),
            stream: None
        }
    );

    let unsupported = FakeShareAudio {
        caps: ShareAudioCaps {
            application: false,
            system_mix: true,
        },
        ..FakeShareAudio::default()
    };
    assert_eq!(unsupported.scope_for(&window), AudioScope::NoAudio);
}

#[test]
fn share_audio_monitor_gets_system_mix_only_when_supported() {
    let monitor = ShareSource::Monitor {
        id: "m".to_owned(),
        name: "Screen".to_owned(),
    };

    let supported = FakeShareAudio {
        caps: ShareAudioCaps {
            application: false,
            system_mix: true,
        },
        ..FakeShareAudio::default()
    };
    assert_eq!(supported.scope_for(&monitor), AudioScope::SystemMix);

    let unsupported = FakeShareAudio {
        caps: ShareAudioCaps {
            application: true,
            system_mix: false,
        },
        ..FakeShareAudio::default()
    };
    assert_eq!(unsupported.scope_for(&monitor), AudioScope::NoAudio);
}

#[test]
fn audio_devices_report_their_configured_caps() {
    let fake = FakeAudioDevices {
        caps: AudioDevicesCaps {
            input: false,
            output: true,
            select_output: false,
        },
        ..FakeAudioDevices::default()
    };
    assert_eq!(
        AudioDevices::capabilities(&fake),
        AudioDevicesCaps {
            input: false,
            output: true,
            select_output: false,
        }
    );
}

#[test]
fn camera_reports_its_configured_caps() {
    let fake = FakeCamera {
        caps: CameraCaps { available: true },
        ..FakeCamera::default()
    };
    assert_eq!(
        CameraBackend::capabilities(&fake),
        CameraCaps { available: true }
    );
}

#[test]
fn encoder_and_decoder_factories_report_software_vp8_and_h264() {
    let expected = CodecCaps {
        hardware: Vec::new(),
        software: vec![VideoCodec::Vp8, VideoCodec::H264],
    };
    assert_eq!(
        VideoEncoderFactory::capabilities(&FakeVideoEncoderFactory::default()),
        expected
    );
    assert_eq!(
        VideoDecoderFactory::capabilities(&FakeVideoDecoderFactory::default()),
        expected
    );
}

#[test]
fn call_media_reports_e2ee_and_screen_share() {
    assert_eq!(
        CallMediaBackend::capabilities(&FakeCallMedia::default()),
        CallMediaCaps {
            frame_e2ee: true,
            screen_share: true,
        }
    );
}

#[test]
fn xr_reports_its_configured_caps() {
    let mut fake = FakeXr::default();
    fake.caps = XrCaps { immersive: true };
    assert_eq!(XrRuntime::capabilities(&fake), XrCaps { immersive: true });
}

#[test]
fn capture_handle_stop_reports_a_failing_backend() {
    let handle = CaptureHandle::new(|| {
        Err(CaptureStopError::Backend {
            source: "boom".into(),
        })
    });
    assert!(
        matches!(handle.stop(), Err(CaptureStopError::Backend { .. })),
        "stop hid the backend failure"
    );
}
