//! What every capture-style trait hands back: a stop handle and the sinks frames go to.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use elementium_types::{AudioFrame, VideoPicture};

use crate::{BoxError, BoxFnOnce, MaybeSend, Sink};

/// Where a capture backend delivers video frames.
///
/// Frames arrive in the layout they were captured in: I420 where the source gives YUV or the
/// backend converts on capture, RGBA otherwise. The encoder takes I420 directly, so a backend
/// that can produce I420 should.
pub type VideoFrameSink = Sink<VideoPicture>;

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

/// Raised by a backend when what it captures goes away on its own (the shared window
/// closed, the monitor was unplugged, the portal revoked the stream). Clones share the flag.
#[derive(Debug, Clone, Default)]
pub struct CaptureEnd(Arc<AtomicBool>);

impl CaptureEnd {
    /// Report that the source is gone. Safe to call from the backend's capture thread.
    pub fn signal(&self) {
        self.0.store(true, Ordering::Release);
    }

    #[must_use]
    pub fn is_signalled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// A running capture. Dropping it stops the capture; [`CaptureHandle::stop`] stops it and
/// reports whether that worked.
///
/// A stop that fails in `drop` has no caller to return to, so it is logged there rather than
/// discarded (constitution I, `Drop` exception).
pub struct CaptureHandle {
    stop: Option<BoxFnOnce<Result<(), CaptureStopError>>>,
    end: Option<CaptureEnd>,
}

impl CaptureHandle {
    /// Wrap the backend's stop action. It runs at most once.
    pub fn new(stop: impl FnOnce() -> Result<(), CaptureStopError> + MaybeSend + 'static) -> Self {
        Self {
            stop: Some(Box::new(stop)),
            end: None,
        }
    }

    /// Attach the flag the backend raises when the source ends by itself.
    #[must_use]
    pub fn with_end(mut self, end: CaptureEnd) -> Self {
        self.end = Some(end);
        self
    }

    /// Whether the backend reported the source gone. Always `false` for a backend that
    /// never reports it.
    #[must_use]
    pub fn source_ended(&self) -> bool {
        self.end.as_ref().is_some_and(CaptureEnd::is_signalled)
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
            .field("end", &self.end)
            .finish()
    }
}
