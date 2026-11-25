//! Map what the `XDG` desktop portal answered onto the platform error enums.
//!
//! Pure functions over [`ashpd::Error`], so the mapping is testable with no D-Bus session.

use elementium_platform::{CaptureStartError, PickError};

/// Why the portal did not hand over a source while picking.
#[must_use]
pub fn pick_error(error: ashpd::Error) -> PickError {
    PickError::Picker {
        source: Box::new(error),
    }
}

/// Why the portal did not start a capture.
#[must_use]
pub fn start_error(error: ashpd::Error) -> CaptureStartError {
    CaptureStartError::Backend {
        source: Box::new(error),
    }
}
