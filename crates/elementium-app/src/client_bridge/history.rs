//! The bridge for loading older history into the open room: the timeline view writes
//! [`LoadOlderRequested`] when it is scrolled near the top, and reads [`HistoryState`]. The
//! older items reach [`TimelineState`] as ordinary timeline diffs.

use bevy::prelude::*;

use super::{AuthState, BridgeSet, ClientHandle, OpenRoomRequested, RoomOpenState};
use crate::client_port::ClientPortError;
use crate::runtime::AsyncBridge;

/// Ask for older history in the open room `room_id`.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub struct LoadOlderRequested {
    pub room_id: String,
}

/// Where loading older history in the open room stands.
#[derive(Resource, Debug, Default)]
pub struct HistoryState {
    /// The room this state is about; it starts afresh whenever another room opens.
    pub room_id: Option<String>,
    /// A request is with the homeserver; further requests are ignored until it finishes.
    pub loading: bool,
    /// The start of the room is loaded; further requests are ignored.
    pub reached_start: bool,
    pub error: Option<ClientPortError>,
}

/// The history bridge's systems. Run after [`BridgeSet`].
#[derive(Debug, Default, Clone, Copy)]
pub struct HistoryBridgePlugin;

impl Plugin for HistoryBridgePlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<LoadOlderRequested>()
            .init_resource::<HistoryState>()
            .add_systems(
                Update,
                (follow_open_room, handle_load_older)
                    .chain()
                    .after(BridgeSet),
            );
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn follow_open_room(
    mut opened: MessageReader<OpenRoomRequested>,
    auth: Res<AuthState>,
    open: Res<RoomOpenState>,
    mut history: ResMut<HistoryState>,
) {
    // Opening the same room again builds a fresh timeline, with its history unloaded.
    let reopened = opened.read().count() > 0;
    let signed_in = matches!(*auth, AuthState::SignedIn(_));
    // Only once the room is open: while it is still opening the client has no timeline to
    // page back in, so a request (the empty view is "near the top") fails as an unknown room
    // and is not asked again until the reader scrolls. At startup that left the room showing
    // only what the next sync brought, many seconds later.
    let room_id = match &*open {
        RoomOpenState::Open(opened) if signed_in => Some(&opened.room_id),
        _ => None,
    };
    if reopened || history.room_id.as_ref() != room_id {
        *history = HistoryState {
            room_id: room_id.cloned(),
            ..HistoryState::default()
        };
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "client_bridge.load_older", skip_all)]
fn handle_load_older(
    mut requests: MessageReader<LoadOlderRequested>,
    mut history: ResMut<HistoryState>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
) {
    let Some(LoadOlderRequested { room_id }) = requests.read().last().cloned() else {
        return;
    };
    if history.room_id.as_deref() != Some(room_id.as_str()) {
        tracing::debug!(%room_id, "older history asked for a room that is not open");
        return;
    }
    if history.loading || history.reached_start {
        return;
    }
    history.loading = true;
    history.error = None;
    let asked_for = room_id.clone();
    bridge.spawn(
        client.0.paginate_back(room_id),
        move |result, world: &mut World| {
            let mut history = world.resource_mut::<HistoryState>();
            if history.room_id.as_deref() != Some(asked_for.as_str()) {
                return;
            }
            history.loading = false;
            match result {
                Ok(reached_start) => {
                    tracing::debug!(room_id = %asked_for, reached_start, "older history loaded");
                    history.reached_start = reached_start;
                }
                Err(error) => {
                    tracing::warn!(room_id = %asked_for, %error, cause = ?std::error::Error::source(&error), "older history not loaded");
                    history.error = Some(error);
                }
            }
        },
    );
}
