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

#[cfg(target_arch = "wasm32")]
pub use browser::{WebAudioDevices, WebCamera};

/// The `getUserMedia` / `enumerateDevices` calls. Wasm32 only; each method is a few lines
/// around a browser call and the pure functions above, so it is checked by building it.
#[cfg(target_arch = "wasm32")]
mod browser {
    // Browser handles are not `Send`, and the platform traits drop that bound on wasm32.
    #![allow(clippy::future_not_send)]

    use elementium_platform::{
        AudioDeviceError, AudioDevices, AudioDevicesCaps, AudioFrameSink, AudioPlayback, BoxFuture,
        CameraBackend, CameraCaps, CameraError, CaptureHandle, VideoFrameSink,
    };
    use elementium_types::{MediaDevice, MediaDeviceKind};
    use js_sys::{Array, Function, Promise, Reflect};
    use wasm_bindgen::{JsCast, JsValue};
    use wasm_bindgen_futures::JsFuture;
    use web_sys::{
        AudioContext, MediaDeviceInfo, MediaDevices, MediaStream, MediaStreamConstraints,
    };

    use super::{
        RawDeviceInfo, audio_caps, audio_error, camera_caps, camera_constraints, camera_error,
        map_devices, microphone_constraints,
    };
    use crate::browser_pump::{
        capture_handle, dom_error_parts, play_audio, pump_audio, pump_video,
    };
    use crate::constraints::{Constraint, StreamRequest};

    /// `navigator.mediaDevices`, which is absent (not just empty) on an insecure origin.
    fn media_devices() -> Option<MediaDevices> {
        let navigator = web_sys::window()?.navigator();
        let value = Reflect::get(&navigator, &JsValue::from_str("mediaDevices")).ok()?;
        if value.is_undefined() || value.is_null() {
            return None;
        }
        value.dyn_into().ok()
    }

    fn can_set_sink() -> bool {
        let name = |text: &str| JsValue::from_str(text);
        Reflect::get(&js_sys::global(), &name("AudioContext"))
            .and_then(|constructor| Reflect::get(&constructor, &name("prototype")))
            .and_then(|prototype| Reflect::has(&prototype, &name("setSinkId")))
            .unwrap_or(false)
    }

    fn kind_text(info: &MediaDeviceInfo) -> &'static str {
        match info.kind() {
            web_sys::MediaDeviceKind::Audioinput => "audioinput",
            web_sys::MediaDeviceKind::Audiooutput => "audiooutput",
            web_sys::MediaDeviceKind::Videoinput => "videoinput",
            _ => "unknown",
        }
    }

    /// Every device the browser lists. Labels are empty until some media permission exists.
    async fn enumerate(devices: &MediaDevices) -> Result<Vec<RawDeviceInfo>, JsValue> {
        let list = JsFuture::from(devices.enumerate_devices()?).await?;
        Ok(Array::from(&list)
            .iter()
            .filter_map(|item| item.dyn_into::<MediaDeviceInfo>().ok())
            .map(|info| RawDeviceInfo {
                device_id: info.device_id(),
                label: info.label(),
                kind: kind_text(&info).to_owned(),
            })
            .collect())
    }

    async fn get_user_media(
        devices: &MediaDevices,
        request: &StreamRequest,
    ) -> Result<MediaStream, JsValue> {
        let constraints = MediaStreamConstraints::new();
        constraints.set_audio(
            &request
                .audio
                .as_ref()
                .map_or(JsValue::FALSE, Constraint::to_js),
        );
        constraints.set_video(
            &request
                .video
                .as_ref()
                .map_or(JsValue::FALSE, Constraint::to_js),
        );
        let stream = JsFuture::from(devices.get_user_media_with_constraints(&constraints)?).await?;
        stream.dyn_into()
    }

    /// Microphones and speakers through `getUserMedia`, `enumerateDevices` and Web Audio.
    #[derive(Debug, Clone, Copy, Default)]
    pub struct WebAudioDevices;

    impl WebAudioDevices {
        #[must_use]
        pub const fn new() -> Self {
            Self
        }

        async fn list(kind: MediaDeviceKind) -> Result<Vec<MediaDevice>, AudioDeviceError> {
            let direction = if kind == MediaDeviceKind::AudioOutput {
                "output"
            } else {
                "input"
            };
            let devices = media_devices().ok_or(AudioDeviceError::Unsupported { direction })?;
            let raw = enumerate(&devices).await.map_err(|error| {
                let (name, message) = dom_error_parts(&error);
                audio_error(&name, &message, None)
            })?;
            Ok(map_devices(&raw, kind))
        }
    }

    impl AudioDevices for WebAudioDevices {
        fn capabilities(&self) -> AudioDevicesCaps {
            audio_caps(media_devices().is_some(), can_set_sink())
        }

        fn list_inputs(&self) -> BoxFuture<'_, Result<Vec<MediaDevice>, AudioDeviceError>> {
            Box::pin(Self::list(MediaDeviceKind::AudioInput))
        }

        fn list_outputs(&self) -> BoxFuture<'_, Result<Vec<MediaDevice>, AudioDeviceError>> {
            Box::pin(Self::list(MediaDeviceKind::AudioOutput))
        }

        fn start_capture(
            &self,
            device_id: Option<String>,
            sink: AudioFrameSink,
        ) -> BoxFuture<'_, Result<CaptureHandle, AudioDeviceError>> {
            Box::pin(async move {
                let failed = |error: JsValue| {
                    let (name, message) = dom_error_parts(&error);
                    audio_error(&name, &message, device_id.as_deref())
                };
                let devices =
                    media_devices().ok_or(AudioDeviceError::Unsupported { direction: "input" })?;
                let request = microphone_constraints(device_id.as_deref());
                let stream = get_user_media(&devices, &request).await.map_err(failed)?;
                let tracks: Vec<_> = stream
                    .get_audio_tracks()
                    .iter()
                    .filter_map(|track| track.dyn_into().ok())
                    .collect();
                let Some(track) = tracks.first() else {
                    return Err(AudioDeviceError::NotFound {
                        device_id: device_id.unwrap_or_else(|| "default".to_owned()),
                    });
                };
                let channels = track_channels(track);
                match pump_audio(track, channels, sink) {
                    Ok(stop) => Ok(capture_handle(tracks, vec![stop])),
                    Err(error) => {
                        // The pump never started; release the microphone.
                        drop(capture_handle(tracks, Vec::new()));
                        Err(failed(error))
                    }
                }
            })
        }

        fn start_playback(
            &self,
            device_id: Option<String>,
        ) -> BoxFuture<'_, Result<AudioPlayback, AudioDeviceError>> {
            Box::pin(async move {
                let failed = |error: JsValue| {
                    let (name, message) = dom_error_parts(&error);
                    audio_error(&name, &message, device_id.as_deref())
                };
                let context = AudioContext::new().map_err(failed)?;
                if let Some(id) = device_id.as_deref().filter(|id| !id.is_empty()) {
                    if !can_set_sink() {
                        return Err(AudioDeviceError::Unsupported {
                            direction: "output",
                        });
                    }
                    set_sink(&context, id).await.map_err(failed)?;
                }
                // Autoplay policy: a context made outside a gesture starts suspended.
                let _ = context.resume().map_err(failed)?;
                let (sink, stop) = play_audio(context);
                Ok(AudioPlayback {
                    sink,
                    handle: CaptureHandle::new(move || {
                        stop();
                        Ok(())
                    }),
                })
            })
        }
    }

    async fn set_sink(context: &AudioContext, id: &str) -> Result<(), JsValue> {
        let function: Function =
            Reflect::get(context, &JsValue::from_str("setSinkId"))?.dyn_into()?;
        let promise: Promise = function
            .call1(context, &JsValue::from_str(id))?
            .dyn_into()?;
        JsFuture::from(promise).await.map(drop)
    }

    fn track_channels(track: &web_sys::MediaStreamTrack) -> u32 {
        // Mono unless the browser says otherwise; a stereo interface reports 2.
        Reflect::get(&track.get_settings(), &JsValue::from_str("channelCount"))
            .ok()
            .and_then(|value| value.as_f64())
            .map_or(1, |count| {
                #[allow(
                    clippy::as_conversions,
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss
                )]
                let channels = count.clamp(1.0, 8.0) as u32;
                channels
            })
    }

    /// Cameras through `getUserMedia` and `enumerateDevices`.
    #[derive(Debug, Clone, Copy, Default)]
    pub struct WebCamera;

    impl WebCamera {
        #[must_use]
        pub const fn new() -> Self {
            Self
        }
    }

    impl CameraBackend for WebCamera {
        fn capabilities(&self) -> CameraCaps {
            camera_caps(media_devices().is_some())
        }

        fn list(&self) -> BoxFuture<'_, Result<Vec<MediaDevice>, CameraError>> {
            Box::pin(async {
                let devices = media_devices().ok_or(CameraError::Unsupported)?;
                let raw = enumerate(&devices).await.map_err(|error| {
                    let (name, message) = dom_error_parts(&error);
                    camera_error(&name, &message, None)
                })?;
                Ok(map_devices(&raw, MediaDeviceKind::VideoInput))
            })
        }

        fn start(
            &self,
            device_id: Option<String>,
            sink: VideoFrameSink,
        ) -> BoxFuture<'_, Result<CaptureHandle, CameraError>> {
            Box::pin(async move {
                let failed = |error: JsValue| {
                    let (name, message) = dom_error_parts(&error);
                    camera_error(&name, &message, device_id.as_deref())
                };
                let devices = media_devices().ok_or(CameraError::Unsupported)?;
                let request = camera_constraints(device_id.as_deref());
                let stream = get_user_media(&devices, &request).await.map_err(failed)?;
                let tracks: Vec<_> = stream
                    .get_video_tracks()
                    .iter()
                    .filter_map(|track| track.dyn_into().ok())
                    .collect();
                let Some(track) = tracks.first() else {
                    return Err(CameraError::NotFound {
                        device_id: device_id.unwrap_or_else(|| "default".to_owned()),
                    });
                };
                match pump_video(track, sink) {
                    Ok(stop) => Ok(capture_handle(tracks, vec![stop])),
                    Err(error) => {
                        drop(capture_handle(tracks, Vec::new()));
                        Err(failed(error))
                    }
                }
            })
        }
    }
}
