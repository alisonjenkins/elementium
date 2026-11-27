//! Microphone, speaker and camera over `getUserMedia` and `enumerateDevices`.
//!
//! Everything that decides something is a pure function here (constraints, enumeration
//! mapping, error mapping, caps) and is tested natively. The JS-facing backends are in the
//! wasm32-only `browser` module and are thin: they call the browser and feed these functions.

use elementium_platform::{AudioDeviceError, AudioDevicesCaps, BoxError, CameraCaps, CameraError};
use elementium_types::{MediaDevice, MediaDeviceKind};

use crate::constraints::{Constraint, StreamRequest};

/// What `MediaDeviceInfo` carries, copied out so mapping needs no browser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawDeviceInfo {
    /// Empty before the user has granted any media permission.
    pub device_id: String,
    /// Empty before the user has granted any media permission.
    pub label: String,
    /// `audioinput`, `audiooutput` or `videoinput`.
    pub kind: String,
}

const fn kind_name(kind: MediaDeviceKind) -> &'static str {
    match kind {
        MediaDeviceKind::AudioInput => "audioinput",
        MediaDeviceKind::AudioOutput => "audiooutput",
        MediaDeviceKind::VideoInput => "videoinput",
    }
}

const fn placeholder_prefix(kind: MediaDeviceKind) -> &'static str {
    match kind {
        MediaDeviceKind::AudioInput => "Microphone",
        MediaDeviceKind::AudioOutput => "Speaker",
        MediaDeviceKind::VideoInput => "Camera",
    }
}

/// The devices of `kind` among `raw`, in the browser's order.
///
/// Before permission the browser reports empty labels (and, in Chromium, empty ids). Such a
/// device is listed with a numbered placeholder label so the user still sees that it exists;
/// an empty id later selects the browser default, see [`device_constraint`].
#[must_use]
pub fn map_devices(raw: &[RawDeviceInfo], kind: MediaDeviceKind) -> Vec<MediaDevice> {
    raw.iter()
        .filter(|device| device.kind == kind_name(kind))
        .enumerate()
        .map(|(index, device)| MediaDevice {
            id: device.device_id.clone(),
            label: if device.label.is_empty() {
                format!("{} {}", placeholder_prefix(kind), index.saturating_add(1))
            } else {
                device.label.clone()
            },
            kind,
        })
        .collect()
}

/// `{ exact: id }` for a real id, nothing for `None` or an empty id.
fn device_constraint(device_id: Option<&str>) -> Option<Constraint> {
    device_id.filter(|id| !id.is_empty()).map(Constraint::exact)
}

// decided overnight, review: voice-call processing on, and a 720p30 preference for video.
// Both are `ideal`, so a camera that cannot do it still opens.
const CAMERA_WIDTH: f64 = 1280.0;
const CAMERA_HEIGHT: f64 = 720.0;
const CAMERA_FRAME_RATE: f64 = 30.0;

/// Ask for a microphone: `device_id`, or the browser default.
#[must_use]
pub fn microphone_constraints(device_id: Option<&str>) -> StreamRequest {
    let mut entries = Vec::new();
    if let Some(device) = device_constraint(device_id) {
        entries.push(("deviceId", device));
    }
    entries.push(("echoCancellation", Constraint::Bool(true)));
    entries.push(("noiseSuppression", Constraint::Bool(true)));
    entries.push(("autoGainControl", Constraint::Bool(true)));
    StreamRequest {
        audio: Some(Constraint::Map(entries)),
        video: None,
    }
}

/// Ask for a camera: `device_id`, or the browser default.
#[must_use]
pub fn camera_constraints(device_id: Option<&str>) -> StreamRequest {
    let mut entries = Vec::new();
    if let Some(device) = device_constraint(device_id) {
        entries.push(("deviceId", device));
    }
    entries.push(("width", Constraint::ideal(CAMERA_WIDTH)));
    entries.push(("height", Constraint::ideal(CAMERA_HEIGHT)));
    entries.push(("frameRate", Constraint::ideal(CAMERA_FRAME_RATE)));
    StreamRequest {
        audio: None,
        video: Some(Constraint::Map(entries)),
    }
}

/// How a failed `getUserMedia` / `getDisplayMedia` reads, by `DOMException` name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaFailure {
    PermissionDenied,
    NotFound,
    Busy,
    Other,
}

/// Classify a `DOMException` name. Legacy names are included.
#[must_use]
pub fn classify_dom_error(name: &str) -> MediaFailure {
    match name {
        "NotAllowedError" | "SecurityError" | "PermissionDeniedError" => {
            MediaFailure::PermissionDenied
        }
        "NotFoundError" | "OverconstrainedError" | "DevicesNotFoundError" => MediaFailure::NotFound,
        "NotReadableError" | "AbortError" | "TrackStartError" => MediaFailure::Busy,
        _ => MediaFailure::Other,
    }
}

fn backend_source(name: &str, message: &str) -> BoxError {
    BoxError::from(format!("{name}: {message}"))
}

fn id_or_default(device_id: Option<&str>) -> String {
    device_id
        .filter(|id| !id.is_empty())
        .unwrap_or("default")
        .to_owned()
}

/// The audio error a failed `getUserMedia` stands for.
#[must_use]
pub fn audio_error(name: &str, message: &str, device_id: Option<&str>) -> AudioDeviceError {
    match classify_dom_error(name) {
        MediaFailure::PermissionDenied => AudioDeviceError::PermissionDenied,
        MediaFailure::NotFound => AudioDeviceError::NotFound {
            device_id: id_or_default(device_id),
        },
        MediaFailure::Busy => AudioDeviceError::Busy {
            device_id: id_or_default(device_id),
        },
        MediaFailure::Other => AudioDeviceError::Backend {
            source: backend_source(name, message),
        },
    }
}

/// The camera error a failed `getUserMedia` stands for.
#[must_use]
pub fn camera_error(name: &str, message: &str, device_id: Option<&str>) -> CameraError {
    match classify_dom_error(name) {
        MediaFailure::PermissionDenied => CameraError::PermissionDenied,
        MediaFailure::NotFound => CameraError::NotFound {
            device_id: id_or_default(device_id),
        },
        MediaFailure::Busy => CameraError::Busy {
            device_id: id_or_default(device_id),
        },
        MediaFailure::Other => CameraError::Backend {
            source: backend_source(name, message),
        },
    }
}

/// Audio caps: `has_media_devices` is whether `navigator.mediaDevices` exists (it does not on
/// an insecure origin), `can_set_sink` whether the browser can route output to a chosen device.
#[must_use]
pub const fn audio_caps(has_media_devices: bool, can_set_sink: bool) -> AudioDevicesCaps {
    AudioDevicesCaps {
        input: has_media_devices,
        output: has_media_devices,
        select_output: has_media_devices && can_set_sink,
    }
}

/// Camera caps; see [`audio_caps`] for `has_media_devices`.
#[must_use]
pub const fn camera_caps(has_media_devices: bool) -> CameraCaps {
    CameraCaps {
        available: has_media_devices,
    }
}
