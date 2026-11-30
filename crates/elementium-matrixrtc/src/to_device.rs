//! The one to-device port this crate talks through, in the style of [`crate::http::HttpPort`].
//!
//! The crate hands over the event type, the target user and device, and the JSON content. The
//! adapter in `elementium-client` Olm-encrypts and sends it with `matrix-sdk`; the crate never
//! sees an Olm session. Decided overnight, review.

use std::fmt;
use std::future::Future;

use elementium_platform::{MaybeSend, MaybeSync};

/// One encrypted to-device message for one recipient device.
#[derive(Clone, PartialEq, Eq)]
pub struct ToDeviceMessage {
    pub event_type: String,
    pub user_id: String,
    pub device_id: String,
    /// May hold secrets (call keys). Never printed by `Debug`.
    pub content: serde_json::Value,
}

impl fmt::Debug for ToDeviceMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ToDeviceMessage")
            .field("event_type", &self.event_type)
            .field("user_id", &self.user_id)
            .field("device_id", &self.device_id)
            .field("content", &"<redacted>")
            .finish()
    }
}

/// One to-device message that arrived, already decrypted. The sender is the Olm-authenticated
/// device, never a claim from the content.
#[derive(Clone, PartialEq, Eq)]
pub struct ReceivedToDevice {
    pub event_type: String,
    pub user_id: String,
    pub device_id: String,
    /// May hold secrets (call keys). Never printed by `Debug`.
    pub content: serde_json::Value,
}

impl fmt::Debug for ReceivedToDevice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReceivedToDevice")
            .field("event_type", &self.event_type)
            .field("user_id", &self.user_id)
            .field("device_id", &self.device_id)
            .field("content", &"<redacted>")
            .finish()
    }
}

/// The message was not handed to the homeserver (no Olm session, device unknown, transport).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("to-device send failed: {reason}")]
pub struct ToDeviceError {
    /// A reason without content. The adapter must not put message content here.
    pub reason: String,
}

/// Encrypts and sends one to-device message.
pub trait ToDevicePort: MaybeSync {
    /// # Errors
    /// [`ToDeviceError`] when the message was not sent.
    fn send(
        &self,
        message: ToDeviceMessage,
    ) -> impl Future<Output = Result<(), ToDeviceError>> + MaybeSend;
}
