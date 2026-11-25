//! What every capture-style trait hands back: a stop handle and the sinks frames go to.

use elementium_types::{AudioFrame, VideoFrame};

use crate::{BoxError, BoxFnOnce, MaybeSend, Sink};

/// Where a capture backend delivers video frames.
pub type VideoFrameSink = Sink<VideoFrame>;

/// Where a capture backend delivers audio frames.
pub type AudioFrameSink = Sink<AudioFrame>;

/// Stopping a capture failed.
#[derive(Debug, thiserror::Error)]
pub enum CaptureStopError {
    #[error("capture backend failed to stop")]
    Backend {
        #[source]
        source: BoxError,
    },
}

/// A running capture. Dropping it stops the capture; [`CaptureHandle::stop`] stops it and
/// reports whether that worked.
///
/// A stop that fails in `drop` has no caller to return to, so it is logged there rather than
/// discarded (constitution I, `Drop` exception).
pub struct CaptureHandle {
    stop: Option<BoxFnOnce<Result<(), CaptureStopError>>>,
}

impl CaptureHandle {
    /// Wrap the backend's stop action. It runs at most once.
    pub fn new(stop: impl FnOnce() -> Result<(), CaptureStopError> + MaybeSend + 'static) -> Self {
        Self {
            stop: Some(Box::new(stop)),
        }
    }

    /// Stop the capture now.
    ///
    /// # Errors
    ///
    /// [`CaptureStopError::Backend`] when the backend could not stop cleanly.
    pub fn stop(mut self) -> Result<(), CaptureStopError> {
        self.stop.take().map_or(Ok(()), |stop| stop())
    }
}

impl Drop for CaptureHandle {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take()
            && let Err(error) = stop()
        {
            tracing::warn!(error = %error, "capture failed to stop on drop");
        }
    }
}

impl std::fmt::Debug for CaptureHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CaptureHandle")
            .field("running", &self.stop.is_some())
            .finish()
    }
}
