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

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};

use elementium_matrixrtc::keys::EVENT_TYPE;
use elementium_matrixrtc::to_device::{
    ReceivedToDevice, ToDeviceError, ToDeviceMessage, ToDevicePort,
};
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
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

/// How many call key events the inbox keeps for calls not joined yet. A peer sends one per key
/// it rotates to each device in the call, so this covers several calls' worth of rotations.
const BACKLOG_LIMIT: usize = 64;

/// The decrypted call key events this device receives, kept from sign-in on.
///
/// A peer that sees this device's membership sends its key at once, and may never send it again.
/// When this device's membership is still live from a run that ended without leaving, the peer
/// sends its key during the first sync, before this run joins the call. A feed started at join
/// would never see it and every frame from that peer stays undecryptable, so the inbox starts
/// before the first sync and replays what it kept to each new [`CallKeyFeed`] for that room.
#[derive(Clone)]
pub struct CallKeyInbox {
    shared: Arc<Mutex<Shared>>,
    _handler: Arc<EventHandlerDropGuard>,
}

impl std::fmt::Debug for CallKeyInbox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallKeyInbox").finish_non_exhaustive()
    }
}

#[derive(Default)]
struct Shared {
    backlog: VecDeque<ReceivedToDevice>,
    subscribers: Vec<Subscriber>,
    next_id: u64,
}

struct Subscriber {
    id: u64,
    room_id: String,
    sender: UnboundedSender<ReceivedToDevice>,
}

fn room_of(event: &ReceivedToDevice) -> Option<&str> {
    event.content.get("room_id").and_then(Value::as_str)
}

impl Shared {
    /// Keeps `event` and hands it to every feed for its room.
    fn receive(&mut self, event: ReceivedToDevice) {
        let room = room_of(&event).map(str::to_owned);
        let mut delivered = false;
        self.subscribers.retain(|subscriber| {
            if room.as_deref() != Some(subscriber.room_id.as_str()) {
                return true;
            }
            let sent = subscriber.sender.unbounded_send(event.clone()).is_ok();
            delivered |= sent;
            sent
        });
        if !delivered {
            tracing::info!(
                sender = %event.user_id,
                device_id = %event.device_id,
                "kept a call key that arrived with no call open for its room"
            );
        }
        if self.backlog.len() >= BACKLOG_LIMIT {
            self.backlog.pop_front();
        }
        self.backlog.push_back(event);
    }

    /// A new feed for `room_id`, already holding what was kept for that room.
    fn subscribe(&mut self, room_id: &str) -> (u64, UnboundedReceiver<ReceivedToDevice>) {
        let (sender, events) = unbounded();
        for event in self
            .backlog
            .iter()
            .filter(|event| room_of(event) == Some(room_id))
        {
            // The receiver is still in hand here, so the send cannot fail.
            let _ = sender.unbounded_send(event.clone());
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        self.subscribers.push(Subscriber {
            id,
            room_id: room_id.to_owned(),
            sender,
        });
        (id, events)
    }
}

impl CallKeyInbox {
    /// Starts keeping call key events. Start it before the client's first sync; events that
    /// arrive before it exists are not seen. Dropping every clone and feed stops it.
    #[must_use]
    #[cfg_attr(
        target_arch = "wasm32",
        allow(
            clippy::arc_with_non_send_sync,
            reason = "the SDK's handler guard is !Send in the browser, which has one thread"
        )
    )]
    pub fn start(client: &Client) -> Self {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let into = Arc::clone(&shared);
        let handle = client.add_event_handler(
            move |raw: Raw<AnyToDeviceEvent>, info: Option<EncryptionInfo>| {
                let into = Arc::clone(&into);
                async move {
                    if let Some(received) = call_key(&raw, info) {
                        into.lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .receive(received);
                    }
                }
            },
        );
        Self {
            shared,
            _handler: Arc::new(client.event_handler_drop_guard(handle)),
        }
    }

    /// The call key events for `room_id`: those kept so far, oldest first, then each new one.
    #[must_use]
    pub fn feed(&self, room_id: &str) -> CallKeyFeed {
        let (id, events) = self
            .shared
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .subscribe(room_id);
        CallKeyFeed {
            events,
            guard: FeedGuard {
                id,
                inbox: self.clone(),
            },
        }
    }
}

/// A decrypted call key event, or `None` for any other event or one that cannot be trusted.
fn call_key(raw: &Raw<AnyToDeviceEvent>, info: Option<EncryptionInfo>) -> Option<ReceivedToDevice> {
    let event_type = raw.get_field::<String>("type").ok().flatten();
    if event_type.as_deref() != Some(EVENT_TYPE) {
        return None;
    }
    let Some(info) = info else {
        tracing::warn!("dropped a call key event that was not encrypted");
        return None;
    };
    let Some(device_id) = info.sender_device else {
        tracing::warn!("dropped a call key event from an unknown device");
        return None;
    };
    let Ok(Some(content)) = raw.get_field::<Value>("content") else {
        tracing::warn!("dropped a call key event with no content");
        return None;
    };
    Some(ReceivedToDevice {
        event_type: EVENT_TYPE.to_owned(),
        user_id: info.sender.to_string(),
        device_id: device_id.to_string(),
        content,
    })
}

/// One call's call key events, from a [`CallKeyInbox`].
pub struct CallKeyFeed {
    pub events: UnboundedReceiver<ReceivedToDevice>,
    guard: FeedGuard,
}

impl std::fmt::Debug for CallKeyFeed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallKeyFeed").finish_non_exhaustive()
    }
}

/// Keeps a [`CallKeyFeed`] fed while it is held.
pub struct FeedGuard {
    id: u64,
    inbox: CallKeyInbox,
}

impl Drop for FeedGuard {
    fn drop(&mut self) {
        self.inbox
            .shared
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .subscribers
            .retain(|subscriber| subscriber.id != self.id);
    }
}

impl std::fmt::Debug for FeedGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FeedGuard").finish_non_exhaustive()
    }
}

impl CallKeyFeed {
    /// The event stream and the guard that keeps it fed, for a holder that stores them apart.
    #[must_use]
    pub fn into_parts(self) -> (UnboundedReceiver<ReceivedToDevice>, FeedGuard) {
        (self.events, self.guard)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

    use super::*;

    fn key(room_id: &str, index: usize) -> ReceivedToDevice {
        ReceivedToDevice {
            event_type: EVENT_TYPE.to_owned(),
            user_id: "@alice:example.org".to_owned(),
            device_id: "4L1C3".to_owned(),
            content: serde_json::json!({"room_id": room_id, "media_key": {"index": index}}),
        }
    }

    #[test]
    fn the_backlog_keeps_only_the_newest_events() {
        let mut shared = Shared::default();
        for index in 0..=BACKLOG_LIMIT {
            shared.receive(key("!call:example.org", index));
        }

        let (_, mut events) = shared.subscribe("!call:example.org");

        let first = events.try_recv().expect("kept");
        assert_eq!(
            first.content["media_key"]["index"], 1,
            "the oldest was let go"
        );
        let mut kept = 1;
        while events.try_recv().is_ok() {
            kept += 1;
        }
        assert_eq!(kept, BACKLOG_LIMIT);
    }

    #[test]
    fn a_feed_gets_the_backlog_then_live_events_in_order() {
        let mut shared = Shared::default();
        shared.receive(key("!call:example.org", 0));
        let (_, mut events) = shared.subscribe("!call:example.org");
        shared.receive(key("!call:example.org", 1));

        assert_eq!(events.try_recv().unwrap().content["media_key"]["index"], 0);
        assert_eq!(events.try_recv().unwrap().content["media_key"]["index"], 1);
        assert!(events.try_recv().is_err());
    }
}
