//! Microphone, speaker and camera enumeration, capture and playback.

use elementium_types::MediaDevice;

use crate::capture::{AudioFrameSink, CaptureHandle, VideoFrameSink};
use crate::{BoxError, BoxFuture, MaybeSend, MaybeSync};

/// What the audio devices of this platform allow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AudioDevicesCaps {
    pub input: bool,
    pub output: bool,
    /// The output device can be chosen; otherwise the system default is used.
    pub select_output: bool,
}

/// An audio device operation failed.
#[derive(Debug, thiserror::Error)]
pub enum AudioDeviceError {
    #[error("the platform denied microphone permission")]
    PermissionDenied,
    #[error("audio device {device_id} was not found")]
    NotFound { device_id: String },
    #[error("audio device {device_id} is in use")]
    Busy { device_id: String },
    #[error("this platform has no audio {direction} device support")]
    Unsupported { direction: &'static str },
    #[error("the audio backend failed")]
    Backend {
        #[source]
        source: BoxError,
    },
}

/// Playback of decoded audio. Frames pushed into `sink` are played; stopping `handle` ends it.
pub struct AudioPlayback {
    pub sink: AudioFrameSink,
    pub handle: CaptureHandle,
}

impl std::fmt::Debug for AudioPlayback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AudioPlayback")
            .field("handle", &self.handle)
            .finish_non_exhaustive()
    }
}

/// Microphone and speaker enumeration, capture and playback.
pub trait AudioDevices: MaybeSend + MaybeSync {
    fn capabilities(&self) -> AudioDevicesCaps;

    /// List input devices.
    ///
    /// # Errors
    ///
    /// [`AudioDeviceError`]; an empty list means there are no devices, a refusal is an error.
    fn list_inputs(&self) -> BoxFuture<'_, Result<Vec<MediaDevice>, AudioDeviceError>>;

    /// List output devices.
    ///
    /// # Errors
    ///
    /// As [`AudioDevices::list_inputs`].
    fn list_outputs(&self) -> BoxFuture<'_, Result<Vec<MediaDevice>, AudioDeviceError>>;

    /// Capture from `device_id` (the default input when `None`) into `sink`.
    ///
    /// # Errors
    ///
    /// [`AudioDeviceError::PermissionDenied`] when the user or platform refuses.
    fn start_capture(
        &self,
        device_id: Option<String>,
        sink: AudioFrameSink,
    ) -> BoxFuture<'_, Result<CaptureHandle, AudioDeviceError>>;

    /// Open `device_id` (the default output when `None`) for playback.
    ///
    /// # Errors
    ///
    /// [`AudioDeviceError`].
    fn start_playback(
        &self,
        device_id: Option<String>,
    ) -> BoxFuture<'_, Result<AudioPlayback, AudioDeviceError>>;
}

/// What the camera support of this platform allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CameraCaps {
    pub available: bool,
}

/// A camera operation failed.
#[derive(Debug, thiserror::Error)]
pub enum CameraError {
    #[error("the platform denied camera permission")]
    PermissionDenied,
    #[error("camera {device_id} was not found")]
    NotFound { device_id: String },
    #[error("camera {device_id} is in use")]
    Busy { device_id: String },
    #[error("this platform has no camera support")]
    Unsupported,
    #[error("the camera backend failed")]
    Backend {
        #[source]
        source: BoxError,
    },
}

/// Camera enumeration and capture.
pub trait CameraBackend: MaybeSend + MaybeSync {
    fn capabilities(&self) -> CameraCaps;

    /// List cameras.
    ///
    /// # Errors
    ///
    /// [`CameraError`]; an empty list means there are no cameras.
    fn list(&self) -> BoxFuture<'_, Result<Vec<MediaDevice>, CameraError>>;

    /// Capture from `device_id` (the default camera when `None`) into `sink`.
    ///
    /// # Errors
    ///
    /// [`CameraError::PermissionDenied`] when the user or platform refuses.
    fn start(
        &self,
        device_id: Option<String>,
        sink: VideoFrameSink,
    ) -> BoxFuture<'_, Result<CaptureHandle, CameraError>>;
}
