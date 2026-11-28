//! The bridge for read receipts: while a room is open and the app has focus, its latest event
//! is marked read, so the room's unread counts clear in the room list.

use bevy::prelude::*;
use elementium_client::{EventRef, ItemBody, TimelineItem};

use super::{AuthState, BridgeSet, ClientHandle, TimelineState};
use crate::client_port::ClientPortError;
use crate::runtime::AsyncBridge;

/// Where marking the open room read stands.
#[derive(Resource, Debug, Default)]
pub struct ReadReceiptState {
    /// The room this state is about; it starts afresh whenever another room opens.
    pub room_id: Option<String>,
    /// The latest event a receipt was asked for, so the same one is not sent twice.
    pub marked: Option<String>,
    /// A receipt is with the homeserver; the next waits until it finishes.
    pub sending: bool,
    pub error: Option<ClientPortError>,
}

/// The read receipt bridge's systems. Run after [`BridgeSet`].
#[derive(Debug, Default, Clone, Copy)]
pub struct ReadReceiptBridgePlugin;

impl Plugin for ReadReceiptBridgePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ReadReceiptState>()
            .add_systems(Update, mark_open_room_read.after(BridgeSet));
    }
}

/// The event id of the newest event in `items` that the homeserver knows about.
#[must_use]
pub fn latest_remote_event(items: &[TimelineItem]) -> Option<&str> {
    items.iter().rev().find_map(|item| match &item.body {
        ItemBody::Event(event) => match &event.event_ref {
            EventRef::Remote { event_id } => Some(event_id.as_str()),
            EventRef::LocalEcho { .. } => None,
        },
        _ => None,
    })
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "client_bridge.mark_read", skip_all)]
fn mark_open_room_read(
    auth: Res<AuthState>,
    timeline: Res<TimelineState>,
    windows: Query<&Window>,
    mut receipts: ResMut<ReadReceiptState>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
) {
    let signed_in = matches!(*auth, AuthState::SignedIn(_));
    let room_id = timeline.room_id.as_ref().filter(|_| signed_in);
    if receipts.room_id.as_ref() != room_id {
        *receipts = ReadReceiptState {
            room_id: room_id.cloned(),
            ..ReadReceiptState::default()
        };
    }
    let Some(room_id) = room_id else {
        return;
    };
    // Messages that arrive while the app is in the background stay unread until it is back.
    let seen = windows.is_empty() || windows.iter().any(|window| window.focused);
    let Some(latest) = latest_remote_event(&timeline.items) else {
        return;
    };
    if !seen || receipts.sending || receipts.marked.as_deref() == Some(latest) {
        return;
    }
    receipts.sending = true;
    receipts.marked = Some(latest.to_owned());
    let asked_for = room_id.clone();
    bridge.spawn(
        client.0.mark_read(room_id.clone()),
        move |result, world: &mut World| {
            let mut receipts = world.resource_mut::<ReadReceiptState>();
            if receipts.room_id.as_deref() != Some(asked_for.as_str()) {
                return;
            }
            receipts.sending = false;
            match result {
                Ok(()) => receipts.error = None,
                Err(error) => {
                    tracing::warn!(room_id = %asked_for, %error, cause = ?std::error::Error::source(&error), "room not marked read");
                    receipts.error = Some(error);
                }
            }
        },
    );
}
