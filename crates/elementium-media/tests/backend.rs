//! Linux device backends, through their pure mappings only.
//!
//! Nothing here opens a camera, a microphone or a `PipeWire` connection: each test feeds the
//! mapping a result it built by hand and checks what the platform type it becomes.

// Test assertions fail by panicking, and the fixtures index known-length lists.
#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used
)]

use std::error::Error as _;

use elementium_media::camera::PipewireCameraBackend;
use elementium_media::camera::{
    camera_candidates, camera_devices_from_sources, camera_error_from_pipewire,
    resolve_camera_node,
};
use elementium_media::device_enumeration::{CpalAudioDevices, audio_devices_from_names};
use elementium_media::device_holders::DeviceHolder;
use elementium_media::pipewire_nodes::{PipewireError, PipewireVideoSource};
use elementium_platform::{AudioDevices, CameraBackend, CameraError};
use elementium_types::{MediaDevice, MediaDeviceKind};

fn camera(node_id: u32, description: &str) -> PipewireVideoSource {
    PipewireVideoSource {
        node_id,
        name: format!("v4l2_input.test-{node_id}"),
        description: description.to_owned(),
        device_path: Some(format!("/dev/video{node_id}")),
    }
}

fn holder() -> DeviceHolder {
    DeviceHolder {
        device: "/dev/video2".to_owned(),
        pid: 4242,
        process: "electron".to_owned(),
        app: Some("signal".to_owned()),
    }
}

/// `(id, label, kind)` of a device. `MediaDevice` has no `PartialEq`, so compare its fields.
const fn fields(device: &MediaDevice) -> (&str, &str, MediaDeviceKind) {
    (device.id.as_str(), device.label.as_str(), device.kind)
}

#[test]
fn named_microphone_maps_to_an_audio_input_with_its_index_as_id() {
    let devices =
        audio_devices_from_names(MediaDeviceKind::AudioInput, &[Some("USB Mic".to_owned())]);
    assert_eq!(devices.len(), 1);
    assert_eq!(
        fields(&devices[0]),
        ("audio-input-0", "USB Mic", MediaDeviceKind::AudioInput)
    );
}

#[test]
fn unnamed_speaker_is_listed_under_a_label_built_from_its_position() {
    let devices = audio_devices_from_names(
        MediaDeviceKind::AudioOutput,
        &[None, Some("HDMI".to_owned())],
    );
    assert_eq!(devices.len(), 2);
    assert_eq!(
        fields(&devices[0]),
        ("audio-output-0", "Speaker 0", MediaDeviceKind::AudioOutput)
    );
    assert_eq!(
        fields(&devices[1]),
        ("audio-output-1", "HDMI", MediaDeviceKind::AudioOutput)
    );
}

#[test]
fn no_audio_devices_is_an_empty_list() {
    assert!(audio_devices_from_names(MediaDeviceKind::AudioInput, &[]).is_empty());
}

#[test]
fn the_pipewire_camera_backend_reports_cameras_available() {
    // Reporting is a constant: PipeWire is only asked when listing or starting.
    assert!(PipewireCameraBackend.capabilities().available);
}

#[test]
fn the_cpal_audio_backend_offers_input_and_output_but_not_output_choice() {
    // The output player has no device parameter, so `select_output` must stay false.
    let caps = CpalAudioDevices.capabilities();
    assert!(caps.input);
    assert!(caps.output);
    assert!(!caps.select_output);
}

#[test]
fn pipewire_camera_maps_to_a_video_input_with_its_node_in_the_id() {
    let devices = camera_devices_from_sources(&[camera(247, "OBSBOT Tiny 2 Lite (V4L2)")]);
    assert_eq!(devices.len(), 1);
    assert_eq!(
        fields(&devices[0]),
        (
            "video-input-pw-247",
            "OBSBOT Tiny 2 Lite (V4L2)",
            MediaDeviceKind::VideoInput
        )
    );
}

#[test]
fn a_listed_camera_id_resolves_to_its_node() {
    let sources = [camera(247, "A"), camera(301, "B")];
    assert_eq!(
        resolve_camera_node(&sources, Some("video-input-pw-247")).ok(),
        Some(247)
    );
}

#[test]
fn an_unlisted_camera_id_is_not_found_and_names_the_id() {
    let sources = [camera(247, "A")];
    match resolve_camera_node(&sources, Some("video-input-pw-9")) {
        Err(CameraError::NotFound { device_id }) => assert_eq!(device_id, "video-input-pw-9"),
        other => panic!("expected NotFound for an unlisted node, got {other:?}"),
    }
}

#[test]
fn a_v4l2_only_camera_id_does_not_resolve_to_a_pipewire_node() {
    let sources = [camera(247, "A")];
    assert!(matches!(
        resolve_camera_node(&sources, Some("video-input-3")),
        Err(CameraError::NotFound { .. })
    ));
}

#[test]
fn no_camera_id_resolves_to_the_first_listed_camera() {
    let sources = [camera(247, "A"), camera(301, "B")];
    assert_eq!(resolve_camera_node(&sources, None).ok(), Some(247));
}

#[test]
fn the_chosen_camera_is_tried_first_then_every_other_once() {
    let sources = [camera(122, "A"), camera(124, "B"), camera(130, "C")];
    assert_eq!(camera_candidates(&sources, 124), vec![124, 122, 130]);
    assert_eq!(camera_candidates(&sources, 122), vec![122, 124, 130]);
}

#[test]
fn no_camera_id_with_no_cameras_is_not_found() {
    assert!(matches!(
        resolve_camera_node(&[], None),
        Err(CameraError::NotFound { .. })
    ));
}

#[test]
fn a_stream_setup_failure_with_no_holder_is_a_backend_error_that_keeps_its_source() {
    let err = camera_error_from_pipewire(
        "video-input-pw-247",
        PipewireError::StreamSetup {
            reason: "stream connect timed out".to_owned(),
        },
        &[],
    );
    assert!(
        matches!(err, CameraError::Backend { .. }),
        "expected Backend, got {err:?}"
    );
    let source = err.source().expect("Backend must keep its source");
    assert!(source.to_string().contains("timed out"));
}

#[test]
fn a_stream_setup_failure_while_another_process_holds_the_camera_is_busy() {
    let err = camera_error_from_pipewire(
        "video-input-pw-247",
        PipewireError::StreamSetup {
            reason: "stream connect timed out".to_owned(),
        },
        &[holder()],
    );
    match err {
        CameraError::Busy { device_id } => assert_eq!(device_id, "video-input-pw-247"),
        other => panic!("expected Busy, got {other:?}"),
    }
}

#[test]
fn an_init_failure_is_never_busy_even_when_a_holder_is_named() {
    let err = camera_error_from_pipewire(
        "video-input-pw-247",
        PipewireError::Init(pipewire::Error::CreationFailed),
        &[holder()],
    );
    assert!(
        matches!(err, CameraError::Backend { .. }),
        "expected Backend, got {err:?}"
    );
}
