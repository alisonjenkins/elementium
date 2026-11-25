//! Map what the `XDG` desktop portal answered onto the platform error enums.
//!
//! Pure functions over [`ashpd::Error`], so the mapping is testable with no D-Bus session.
//!
//! What counts as what:
//!
//! - The user closing the picker is `Cancelled`: `ResponseError::Cancelled` (response code 1)
//!   or the D-Bus `Cancelled` error.
//! - The portal refusing the application is `PermissionDenied`: the D-Bus `NotAllowed` error.
//! - No `ScreenCast` portal on the bus is `Unsupported`: this desktop cannot capture at all.
//! - Everything else, including `ResponseError::Other` (the interaction "ended in some other
//!   way", which the portal does not say is a refusal), is a backend failure that keeps the
//!   original error as its source.

use ashpd::PortalError;
use ashpd::desktop::ResponseError;
use elementium_platform::{CaptureStartError, PickError};

/// What a portal error means, before it is put into one of the two enums.
enum Meaning {
    Cancelled,
    Denied,
    NoPortal,
    Other(ashpd::Error),
}

fn classify(error: ashpd::Error) -> Meaning {
    match error {
        ashpd::Error::Response(ResponseError::Cancelled)
        | ashpd::Error::Portal(PortalError::Cancelled(_)) => Meaning::Cancelled,
        ashpd::Error::Portal(PortalError::NotAllowed(_)) => Meaning::Denied,
        ashpd::Error::PortalNotFound(_) => Meaning::NoPortal,
        other => Meaning::Other(other),
    }
}

/// Why the portal did not hand over a source while picking.
#[must_use]
pub fn pick_error(error: ashpd::Error) -> PickError {
    match classify(error) {
        Meaning::Cancelled => PickError::Cancelled,
        Meaning::Denied => PickError::PermissionDenied,
        Meaning::NoPortal => PickError::Unsupported,
        Meaning::Other(error) => PickError::Picker {
            source: Box::new(error),
        },
    }
}

/// Why the portal did not start a capture.
#[must_use]
pub fn start_error(error: ashpd::Error) -> CaptureStartError {
    match classify(error) {
        Meaning::Cancelled => CaptureStartError::Cancelled,
        Meaning::Denied => CaptureStartError::PermissionDenied,
        Meaning::NoPortal => CaptureStartError::Unsupported,
        Meaning::Other(error) => CaptureStartError::Backend {
            source: Box::new(error),
        },
    }
}
