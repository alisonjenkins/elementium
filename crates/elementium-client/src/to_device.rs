//! The `ToDevicePort` the call key exchange sends through, and the feed of call key events that
//! arrive, over the signed-in client.
//!
//! Decided overnight, review: the send goes through `Client::send_encrypted_to_device` (the
//! SDK's `experimental-send-custom-to-device` feature), which Olm-encrypts for exactly the
//! requested device and never sends plaintext. A device the SDK does not know is a failed send,
//! never a plaintext or all-devices fallback. Native only, like [`crate::http`].
//!
//! Decided overnight, review: the feed takes only events the SDK decrypted. A to-device event
//! that arrived in the clear (a homeserver or another user injecting one) is dropped, because
//! the sender of a plaintext event is not authenticated and a call key must not come from there.

use std::collections::BTreeMap;

use elementium_matrixrtc::keys::EVENT_TYPE;
use elementium_matrixrtc::to_device::{ToDeviceError, ToDeviceMessage, ToDevicePort};
use futures_channel::mpsc::{UnboundedReceiver, unbounded};
use matrix_sdk::Client;
use matrix_sdk::deserialized_responses::EncryptionInfo;
use matrix_sdk::event_handler::EventHandlerDropGuard;
use matrix_sdk::ruma::events::{AnyToDeviceEvent, ToDeviceEventType};
use matrix_sdk::ruma::serde::Raw;
use matrix_sdk::ruma::to_device::DeviceIdOrAllDevices;
use matrix_sdk::ruma::{OwnedDeviceId, OwnedUserId};
use serde_json::Value;

/// Sends one Olm-encrypted to-device message per call with the SDK.
#[derive(Clone)]
pub struct ClientToDevice {
    client: Client,
}

impl std::fmt::Debug for ClientToDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientToDevice").finish_non_exhaustive()
    }
}

impl ClientToDevice {
    #[must_use]
    pub const fn new(client: Client) -> Self {
        Self { client }
    }
}

fn refused(reason: &str) -> ToDeviceError {
    ToDeviceError {
        reason: reason.to_owned(),
    }
}

impl ToDevicePort for ClientToDevice {
    async fn send(&self, message: ToDeviceMessage) -> Result<(), ToDeviceError> {
        let user_id = OwnedUserId::try_from(message.user_id.as_str())
            .map_err(|_| refused("the recipient user id is not valid"))?;
        let device_id = OwnedDeviceId::from(message.device_id.as_str());
        let content = Raw::new(&message.content)
            .map_err(|_| refused("the content is not valid JSON"))?
            .cast_unchecked();
        let recipients =
            BTreeMap::from([(user_id, vec![DeviceIdOrAllDevices::DeviceId(device_id)])]);
        let failed = self
            .client
            .send_encrypted_to_device(
                &ToDeviceEventType::from(message.event_type.as_str()),
                recipients,
                content,
            )
            .await
            // The SDK's error text can name the homeserver; the port's contract allows no content.
            .map_err(|_| refused("the encrypted send failed"))?;
        if failed.values().any(|devices| !devices.is_empty()) {
            return Err(refused("the device is unknown or could not be reached"));
        }
        Ok(())
    }
}

/// One decrypted call key event. `user_id` and `device_id` are the Olm-authenticated sender.
pub struct ReceivedToDevice {
    pub event_type: String,
    pub user_id: String,
    pub device_id: String,
    /// Holds a key. Never printed by `Debug`.
    pub content: Value,
}

impl std::fmt::Debug for ReceivedToDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReceivedToDevice")
            .field("event_type", &self.event_type)
            .field("user_id", &self.user_id)
            .field("device_id", &self.device_id)
            .field("content", &"<redacted>")
            .finish()
    }
}

/// The decrypted `io.element.call.encryption_keys` events this client receives, until dropped.
pub struct CallKeyFeed {
    pub events: UnboundedReceiver<ReceivedToDevice>,
    _handler: EventHandlerDropGuard,
}

impl std::fmt::Debug for CallKeyFeed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallKeyFeed").finish_non_exhaustive()
    }
}

impl CallKeyFeed {
    /// Starts listening. Drop the feed to stop; events that arrive before it exists are not seen.
    #[must_use]
    pub fn start(client: &Client) -> Self {
        let (sender, events) = unbounded();
        let handle = client.add_event_handler(
            move |raw: Raw<AnyToDeviceEvent>, info: Option<EncryptionInfo>| {
                let sender = sender.clone();
                async move {
                    let event_type = raw.get_field::<String>("type").ok().flatten();
                    if event_type.as_deref() != Some(EVENT_TYPE) {
                        return;
                    }
                    let Some(info) = info else {
                        tracing::warn!("dropped a call key event that was not encrypted");
                        return;
                    };
                    let Some(device_id) = info.sender_device else {
                        tracing::warn!("dropped a call key event from an unknown device");
                        return;
                    };
                    let Ok(Some(content)) = raw.get_field::<Value>("content") else {
                        tracing::warn!("dropped a call key event with no content");
                        return;
                    };
                    let received = ReceivedToDevice {
                        event_type: EVENT_TYPE.to_owned(),
                        user_id: info.sender.to_string(),
                        device_id: device_id.to_string(),
                        content,
                    };
                    if sender.unbounded_send(received).is_err() {
                        tracing::debug!("a call key event arrived after the call ended");
                    }
                }
            },
        );
        Self {
            events,
            _handler: client.event_handler_drop_guard(handle),
        }
    }
}
