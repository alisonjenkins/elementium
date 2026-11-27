//! Pure logic of the web microphone and camera backends: constraints, enumeration mapping,
//! error mapping and caps. Nothing here, native or wasm, calls `getUserMedia` or
//! `enumerateDevices`; the JS-facing parts are not covered.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use elementium_platform::{AudioDeviceError, AudioDevicesCaps, CameraCaps, CameraError};
use elementium_types::MediaDeviceKind;
use elementium_web::constraints::Constraint;
use elementium_web::devices::{
    RawDeviceInfo, audio_caps, audio_error, camera_caps, camera_constraints, camera_error,
    map_devices, microphone_constraints,
};

#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};

#[cfg(target_arch = "wasm32")]
wasm_bindgen_test_configure!(run_in_browser);

fn raw(id: &str, label: &str, kind: &str) -> RawDeviceInfo {
    RawDeviceInfo {
        device_id: id.to_owned(),
        label: label.to_owned(),
        kind: kind.to_owned(),
    }
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn enumeration_keeps_only_the_wanted_kind_in_order() {
    let all = [
        raw("m1", "USB mic", "audioinput"),
        raw("c1", "Webcam", "videoinput"),
        raw("s1", "Speakers", "audiooutput"),
        raw("m2", "Headset", "audioinput"),
    ];
    let inputs = map_devices(&all, MediaDeviceKind::AudioInput);
    assert_eq!(
        inputs.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(),
        ["m1", "m2"]
    );
    assert!(inputs.iter().all(|d| d.kind == MediaDeviceKind::AudioInput));
    assert_eq!(inputs.first().unwrap().label, "USB mic");
    assert_eq!(map_devices(&all, MediaDeviceKind::VideoInput).len(), 1);
    assert_eq!(map_devices(&all, MediaDeviceKind::AudioOutput).len(), 1);
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn empty_labels_before_permission_get_numbered_placeholders_per_kind() {
    let all = [
        raw("", "", "audioinput"),
        raw("", "", "videoinput"),
        raw("", "", "audioinput"),
        raw("", "", "audiooutput"),
    ];
    let mics = map_devices(&all, MediaDeviceKind::AudioInput);
    assert_eq!(mics.first().unwrap().label, "Microphone 1");
    assert_eq!(mics.get(1).unwrap().label, "Microphone 2");
    assert_eq!(
        map_devices(&all, MediaDeviceKind::VideoInput)
            .first()
            .unwrap()
            .label,
        "Camera 1"
    );
    assert_eq!(
        map_devices(&all, MediaDeviceKind::AudioOutput)
            .first()
            .unwrap()
            .label,
        "Speaker 1"
    );
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn unknown_device_kinds_are_ignored() {
    let all = [raw("x", "Thing", "somethingnew")];
    assert!(map_devices(&all, MediaDeviceKind::AudioInput).is_empty());
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn microphone_request_pins_the_device_and_asks_for_no_video() {
    let request = microphone_constraints(Some("m2"));
    assert!(request.video.is_none());
    let audio = request.audio.unwrap();
    let device = audio.get("deviceId").unwrap();
    assert_eq!(
        device.get("exact"),
        Some(&Constraint::Text("m2".to_owned()))
    );
    assert_eq!(audio.get("echoCancellation"), Some(&Constraint::Bool(true)));
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn microphone_request_without_a_device_leaves_the_choice_to_the_browser() {
    let audio = microphone_constraints(None).audio.unwrap();
    assert!(audio.get("deviceId").is_none());
    // An id the browser reported empty (before permission) is not a device either.
    let audio = microphone_constraints(Some("")).audio.unwrap();
    assert!(audio.get("deviceId").is_none());
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn camera_request_pins_the_device_and_asks_for_no_audio() {
    let request = camera_constraints(Some("c1"));
    assert!(request.audio.is_none());
    let video = request.video.unwrap();
    assert_eq!(
        video.get("deviceId").unwrap().get("exact"),
        Some(&Constraint::Text("c1".to_owned()))
    );
    assert!(video.get("width").is_some());
    assert!(video.get("frameRate").is_some());
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn dom_error_names_map_to_audio_errors() {
    assert!(matches!(
        audio_error("NotAllowedError", "", Some("m1")),
        AudioDeviceError::PermissionDenied
    ));
    assert!(matches!(
        audio_error("SecurityError", "", None),
        AudioDeviceError::PermissionDenied
    ));
    assert!(matches!(
        audio_error("NotFoundError", "", Some("m1")),
        AudioDeviceError::NotFound { device_id } if device_id == "m1"
    ));
    assert!(matches!(
        audio_error("OverconstrainedError", "", Some("m1")),
        AudioDeviceError::NotFound { device_id } if device_id == "m1"
    ));
    assert!(matches!(
        audio_error("NotReadableError", "", Some("m1")),
        AudioDeviceError::Busy { device_id } if device_id == "m1"
    ));
    assert!(matches!(
        audio_error("AbortError", "", None),
        AudioDeviceError::Busy { device_id } if device_id == "default"
    ));
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn unrecognised_dom_errors_keep_their_name_and_message() {
    let AudioDeviceError::Backend { source } = audio_error("TypeError", "no constraints", None)
    else {
        panic!("expected Backend");
    };
    let text = source.to_string();
    assert!(
        text.contains("TypeError") && text.contains("no constraints"),
        "{text}"
    );
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn dom_error_names_map_to_camera_errors() {
    assert!(matches!(
        camera_error("NotAllowedError", "", Some("c1")),
        CameraError::PermissionDenied
    ));
    assert!(matches!(
        camera_error("NotFoundError", "", Some("c1")),
        CameraError::NotFound { device_id } if device_id == "c1"
    ));
    assert!(matches!(
        camera_error("NotReadableError", "", None),
        CameraError::Busy { device_id } if device_id == "default"
    ));
    assert!(matches!(
        camera_error("WeirdError", "x", None),
        CameraError::Backend { .. }
    ));
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn caps_follow_what_the_browser_offers() {
    assert_eq!(
        audio_caps(true, true),
        AudioDevicesCaps {
            input: true,
            output: true,
            select_output: true
        }
    );
    assert!(!audio_caps(true, false).select_output);
    assert_eq!(audio_caps(false, true), AudioDevicesCaps::default());
    assert_eq!(camera_caps(true), CameraCaps { available: true });
    assert_eq!(camera_caps(false), CameraCaps { available: false });
}
