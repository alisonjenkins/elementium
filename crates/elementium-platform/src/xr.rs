//! Headset session lifecycle and tracking events.
//!
//! Thin on purpose: rendering goes through the engine's `OpenXR` plugin. This trait exists so
//! call and session code can react to "headset removed" without depending on the XR crate.

use crate::{BoxError, BoxFuture, MaybeSend, MaybeSync, Sink};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct XrCaps {
    /// A headset runtime is present. `false` on a desktop without one.
    pub immersive: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XrEvent {
    SessionStarted,
    SessionEnded,
    TrackingLost,
    TrackingRestored,
    HeadsetRemoved,
}

pub type XrEventSink = Sink<XrEvent>;

#[derive(Debug, thiserror::Error)]
pub enum XrError {
    #[error("no headset runtime is available")]
    NotAvailable,
    #[error("the user declined to start the headset session")]
    Declined,
    #[error("a headset session is already running")]
    AlreadyRunning,
    #[error("no headset session is running")]
    NotRunning,
    #[error("the headset runtime failed")]
    Runtime {
        #[source]
        source: BoxError,
    },
}

pub trait XrRuntime: MaybeSend + MaybeSync {
    fn capabilities(&self) -> XrCaps;

    /// Start a session.
    ///
    /// # Errors
    ///
    /// [`XrError::NotAvailable`], [`XrError::Declined`] or [`XrError::AlreadyRunning`].
    fn begin_session(&self) -> BoxFuture<'_, Result<(), XrError>>;

    /// End the running session.
    ///
    /// # Errors
    ///
    /// [`XrError::NotRunning`] when there is none.
    fn end_session(&self) -> BoxFuture<'_, Result<(), XrError>>;

    /// Deliver session and tracking events to `sink` from now on.
    ///
    /// # Errors
    ///
    /// [`XrError::NotAvailable`] when the platform has no headset runtime.
    fn subscribe(&self, sink: XrEventSink) -> Result<(), XrError>;
}
