//! The bridge for creating a room: the dialog writes [`CreateRoomRequested`] and reads
//! [`CreateRoomFlow`]. A room that is created is opened straight away.

use bevy::prelude::*;
use elementium_client::NewRoom;

use super::{AuthState, BridgeSet, ClientHandle, OpenRoomRequested};
use crate::client_port::ClientPortError;
use crate::runtime::AsyncBridge;

/// Ask to create a room.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub struct CreateRoomRequested(pub NewRoom);

/// Where creating a room stands.
#[derive(Resource, Debug, Default)]
pub struct CreateRoomFlow {
    /// A request is with the homeserver; further requests are ignored until it finishes.
    pub busy: bool,
    pub error: Option<ClientPortError>,
    /// The room the last request created. The dialog clears it when it opens.
    pub created: Option<String>,
}

/// The create-room bridge's systems. Run after [`BridgeSet`].
#[derive(Debug, Default, Clone, Copy)]
pub struct CreateRoomBridgePlugin;

impl Plugin for CreateRoomBridgePlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<CreateRoomRequested>()
            .init_resource::<CreateRoomFlow>()
            .add_systems(
                Update,
                (reset_on_sign_out, handle_create_room)
                    .chain()
                    .after(BridgeSet),
            );
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn reset_on_sign_out(auth: Res<AuthState>, mut flow: ResMut<CreateRoomFlow>) {
    if auth.is_changed() && !matches!(*auth, AuthState::SignedIn(_)) {
        *flow = CreateRoomFlow::default();
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "client_bridge.create_room", skip_all)]
fn handle_create_room(
    mut requests: MessageReader<CreateRoomRequested>,
    mut flow: ResMut<CreateRoomFlow>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
) {
    let Some(CreateRoomRequested(room)) = requests.read().last().cloned() else {
        return;
    };
    if flow.busy {
        return;
    }
    flow.busy = true;
    flow.error = None;
    flow.created = None;
    bridge.spawn(client.0.create_room(room), |result, world: &mut World| {
        let mut flow = world.resource_mut::<CreateRoomFlow>();
        flow.busy = false;
        match result {
            Ok(room_id) => {
                tracing::info!(%room_id, "room created");
                flow.created = Some(room_id.clone());
                world.write_message(OpenRoomRequested { room_id });
            }
            Err(error) => {
                tracing::warn!(%error, cause = ?std::error::Error::source(&error), "room not created");
                flow.error = Some(error);
            }
        }
    });
}
