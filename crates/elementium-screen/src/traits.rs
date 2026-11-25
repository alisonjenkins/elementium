use elementium_platform::{CaptureStartError, CaptureStopError, PickError};
use elementium_types::{CaptureSource, I420Frame};

/// Platform-agnostic screen capture trait.
pub trait ScreenCapturer: Send {
    /// List available capture sources (monitors and windows).
    ///
    /// # Errors
    ///
    /// [`PickError`] if the platform capture backend fails to enumerate sources.
    fn sources(&self) -> Result<Vec<CaptureSource>, PickError>;

    /// Start capturing from the given source. Returns frames via the callback.
    ///
    /// # Errors
    ///
    /// [`CaptureStartError`] if the capture session fails to start: `SourceGone` for an id
    /// that names nothing, `Cancelled` and `PermissionDenied` when the portal declines.
    fn start(
        &mut self,
        source_id: &str,
        callback: Box<dyn Fn(I420Frame) + Send>,
    ) -> Result<(), CaptureStartError>;

    /// Stop the current capture session.
    ///
    /// # Errors
    ///
    /// [`CaptureStopError`] if the capture session fails to stop cleanly.
    fn stop(&mut self) -> Result<(), CaptureStopError>;
}
