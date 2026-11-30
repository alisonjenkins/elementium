//! The call memberships of one room, read from the SDK's store and woken by sync.
//!
//! Decided overnight, review: a room event handler for state events wakes the reader, and the
//! reader then reads the store. The SDK runs handlers after a sync response is saved, so the
//! store already holds the event that woke it. Nothing is asked of the homeserver.
//!
//! Known gap: a sticky `org.matrix.msc4143.rtc.member` event is not room state, so it reaches
//! neither the store's state nor this reader. The homeserver's room state, read before this
//! existed, had the same gap.

use elementium_matrixrtc::membership::MEMBERSHIP_EVENT_TYPES;
use futures_channel::mpsc::{UnboundedReceiver, unbounded};
use futures_util::StreamExt;
use matrix_sdk::Client;
use matrix_sdk::deserialized_responses::RawAnySyncOrStrippedState;
use matrix_sdk::event_handler::EventHandlerDropGuard;
use matrix_sdk::ruma::events::{AnySyncStateEvent, StateEventType};
use matrix_sdk::ruma::serde::Raw;
use matrix_sdk::ruma::{OwnedRoomId, RoomId};
use serde_json::Value;
use tokio::sync::Mutex;

/// Why the call memberships could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CallMemberReadError {
    #[error("the room id {0:?} is not valid")]
    BadRoomId(String),
    #[error("reading the room's call memberships from the store failed: {0}")]
    Store(String),
}

/// The call membership state events of one room, and a wake for each sync that changes them.
/// Drop it to stop watching.
pub struct CallMemberWatch {
    client: Client,
    room_id: Result<OwnedRoomId, CallMemberReadError>,
    wakes: Mutex<UnboundedReceiver<()>>,
    _handler: Option<EventHandlerDropGuard>,
}

impl std::fmt::Debug for CallMemberWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallMemberWatch")
            .field("room_id", &self.room_id)
            .finish_non_exhaustive()
    }
}

impl CallMemberWatch {
    /// Starts watching `room_id`. Memberships that sync delivers from now on wake
    /// [`Self::changed`]; those already in the store are in the first [`Self::events`].
    #[must_use]
    pub fn start(client: &Client, room_id: &str) -> Self {
        let (wake, wakes) = unbounded();
        let room_id =
            RoomId::parse(room_id).map_err(|_| CallMemberReadError::BadRoomId(room_id.to_owned()));
        let handler = room_id.as_ref().ok().map(|room_id| {
            let handle =
                client.add_room_event_handler(room_id, move |raw: Raw<AnySyncStateEvent>| {
                    let wake = wake.clone();
                    async move {
                        if is_membership(&raw) {
                            // The watch was dropped; its handler goes with it.
                            let _ = wake.unbounded_send(());
                        }
                    }
                });
            client.event_handler_drop_guard(handle)
        });
        Self {
            client: client.clone(),
            room_id,
            wakes: Mutex::new(wakes),
            _handler: handler,
        }
    }

    /// The room's call membership state events in the store, as JSON (`type`, `state_key`,
    /// `sender`, `origin_server_ts`, `content`). A room the client does not know has none.
    ///
    /// # Errors
    /// [`CallMemberReadError`] when the room id is not valid or the store cannot be read.
    pub async fn events(&self) -> Result<Vec<Value>, CallMemberReadError> {
        let room_id = self.room_id.as_ref().map_err(Clone::clone)?;
        let Some(room) = self.client.get_room(room_id) else {
            return Ok(Vec::new());
        };
        let mut events = Vec::new();
        for event_type in store_types() {
            let stored = room
                .get_state_events(event_type)
                .await
                .map_err(|error| CallMemberReadError::Store(error.to_string()))?;
            events.extend(stored.iter().filter_map(as_json));
        }
        Ok(events)
    }

    /// Waits for the next sync that carries a call membership event for the room. Several that
    /// arrived since the last call count as one. `false` once no more can come.
    pub async fn changed(&self) -> bool {
        let mut wakes = self.wakes.lock().await;
        if wakes.next().await.is_none() {
            return false;
        }
        while wakes.try_recv().is_ok() {}
        true
    }
}

/// The store keys to read. Ruma reads `m.call.member` as an alias of the MSC3401 type, so the
/// store keeps both under one key; asking for each would return those events twice.
fn store_types() -> Vec<StateEventType> {
    let mut types: Vec<StateEventType> = Vec::new();
    for event_type in MEMBERSHIP_EVENT_TYPES.map(StateEventType::from) {
        if !types.contains(&event_type) {
            types.push(event_type);
        }
    }
    types
}

fn is_membership(raw: &Raw<AnySyncStateEvent>) -> bool {
    matches!(
        raw.get_field::<String>("type"),
        Ok(Some(event_type)) if MEMBERSHIP_EVENT_TYPES.contains(&event_type.as_str())
    )
}

/// A joined or left room's event as JSON. An invite's stripped state carries no membership.
fn as_json(stored: &RawAnySyncOrStrippedState) -> Option<Value> {
    match stored {
        RawAnySyncOrStrippedState::Sync(raw) => serde_json::from_str(raw.json().get()).ok(),
        RawAnySyncOrStrippedState::Stripped(_) => None,
    }
}
