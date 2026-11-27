//! The share picker: what to offer from the backend's caps, and what a pick came to.
//!
//! On platforms where the OS owns the picker (the desktop portal, the browser) the backend's
//! `pick` shows it and reports the user closing it as `PickError::Cancelled`. A cancel is a
//! normal outcome here, not a failure: nothing starts and the call is untouched.

use elementium_platform::{
    PickError, PickRequest, ScreenCaptureBackend, ScreenCaptureCaps, ShareSource,
};

/// What came of asking the user for a source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickOutcome {
    Chosen(ShareSource),
    /// The user closed the picker. No share starts.
    Cancelled,
}

/// The picker could not produce a source for a reason other than the user cancelling.
#[derive(Debug, thiserror::Error)]
pub enum SharePickError {
    #[error("this platform can capture neither monitors nor windows")]
    NothingToShare,
    #[error("the platform picker refused")]
    Pick(#[source] PickError),
}

/// The kinds of source the picker may offer, or `None` when the backend captures nothing.
#[must_use]
pub const fn pick_request(caps: ScreenCaptureCaps) -> Option<PickRequest> {
    if caps.monitors || caps.windows {
        Some(PickRequest {
            monitors: caps.monitors,
            windows: caps.windows,
        })
    } else {
        None
    }
}

/// Ask the user for a monitor or window, offering what `backend` can capture.
///
/// # Errors
///
/// [`SharePickError::NothingToShare`] without asking when the backend captures nothing;
/// [`SharePickError::Pick`] when the platform refuses for any reason but a cancel.
pub async fn pick_source<B>(backend: &B) -> Result<PickOutcome, SharePickError>
where
    B: ScreenCaptureBackend + ?Sized,
{
    let request = pick_request(backend.capabilities()).ok_or(SharePickError::NothingToShare)?;
    match backend.pick(request).await {
        Ok(source) => Ok(PickOutcome::Chosen(source)),
        Err(PickError::Cancelled) => Ok(PickOutcome::Cancelled),
        Err(error) => Err(SharePickError::Pick(error)),
    }
}
