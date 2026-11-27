//! Telling the share layer that what a backend captures has gone away.

use elementium_platform::CaptureEnd;

/// Why a backend decided its source ended by itself. Never carries a window title or id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    /// The X server no longer lists the captured window.
    WindowDestroyed,
    /// Capture kept failing for long enough that it will not recover.
    SustainedCaptureFailure,
    /// The `PipeWire` stream entered its error state, or dropped back to `Unconnected`.
    StreamFailed,
    /// The portal ended the `ScreenCast` session (the user chose "stop sharing").
    PortalSessionClosed,
}

impl EndReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WindowDestroyed => "window_destroyed",
            Self::SustainedCaptureFailure => "sustained_capture_failure",
            Self::StreamFailed => "stream_failed",
            Self::PortalSessionClosed => "portal_session_closed",
        }
    }
}

/// Raise `end` and record why.
pub fn signal(end: &CaptureEnd, reason: EndReason) {
    tracing::info!(reason = reason.as_str(), "capture source ended");
    end.signal();
}
