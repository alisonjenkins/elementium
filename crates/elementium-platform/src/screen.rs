//! Enumerate and capture monitors and windows.

use crate::capture::{CaptureHandle, VideoFrameSink};
use crate::{BoxError, BoxFuture, MaybeSend, MaybeSync};

/// What this implementation can capture. A platform with no capture reports all `false`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScreenCaptureCaps {
    pub monitors: bool,
    pub windows: bool,
    /// The picker can offer the audio of the shared application.
    pub app_audio: bool,
}

/// What the picker may offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PickRequest {
    pub monitors: bool,
    pub windows: bool,
}

/// A monitor or window chosen to share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShareSource {
    Monitor { id: String, name: String },
    Window { id: String, title: String },
}

/// The picker produced no source.
#[derive(Debug, thiserror::Error)]
pub enum PickError {
    #[error("the user closed the picker without choosing a source")]
    Cancelled,
    #[error("the platform denied screen capture permission")]
    PermissionDenied,
    #[error("this platform cannot capture the requested kinds of source")]
    Unsupported,
    #[error("the platform picker failed")]
    Picker {
        #[source]
        source: BoxError,
    },
}

/// Capture did not start.
#[derive(Debug, thiserror::Error)]
pub enum CaptureStartError {
    #[error("the user cancelled the capture prompt")]
    Cancelled,
    #[error("the platform denied screen capture permission")]
    PermissionDenied,
    #[error("the source {source_id} no longer exists")]
    SourceGone { source_id: String },
    #[error("this platform cannot capture this kind of source")]
    Unsupported,
    #[error("the capture backend failed to start")]
    Backend {
        #[source]
        source: BoxError,
    },
}

/// Screen capture for one platform.
///
/// Linux: the `XDG` `ScreenCast` portal over `PipeWire`, and X11. Web: `getDisplayMedia`.
/// Steam Frame: none, `capabilities()` reports nothing available.
pub trait ScreenCaptureBackend: MaybeSend + MaybeSync {
    fn capabilities(&self) -> ScreenCaptureCaps;

    /// Ask the platform picker for a source.
    ///
    /// # Errors
    ///
    /// [`PickError::Cancelled`] and [`PickError::PermissionDenied`] when the user or the
    /// platform declines; never an `Ok` with nothing chosen.
    fn pick(&self, request: PickRequest) -> BoxFuture<'_, Result<ShareSource, PickError>>;

    /// Start delivering frames of `source` to `sink`.
    ///
    /// # Errors
    ///
    /// [`CaptureStartError`], with `Cancelled` and `PermissionDenied` for refusals.
    fn start(
        &self,
        source: ShareSource,
        sink: VideoFrameSink,
    ) -> BoxFuture<'_, Result<CaptureHandle, CaptureStartError>>;
}
