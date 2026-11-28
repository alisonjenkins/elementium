//! The bridge for starting a direct message: the dialog writes [`StartDmRequested`] and reads
//! [`StartDmFlow`]. The direct message, new or already there, is opened straight away.

use bevy::prelude::*;

use super::{AuthState, BridgeSet, ClientHandle, OpenRoomRequested};
use crate::client_port::ClientPortError;
use crate::runtime::AsyncBridge;

/// Ask to open a direct message with the Matrix user `user_id`.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub struct StartDmRequested {
    pub user_id: String,
}

/// Where starting a direct message stands.
#[derive(Resource, Debug, Default)]
pub struct StartDmFlow {
    /// A request is with the homeserver; further requests are ignored until it finishes.
    pub busy: bool,
    pub error: Option<ClientPortError>,
    /// The room the last request opened. The dialog clears it when it opens.
    pub started: Option<String>,
}

/// The direct-message bridge's systems. Run after [`BridgeSet`].
#[derive(Debug, Default, Clone, Copy)]
pub struct StartDmBridgePlugin;

impl Plugin for StartDmBridgePlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<StartDmRequested>()
            .init_resource::<StartDmFlow>()
            .add_systems(
                Update,
                (reset_on_sign_out, handle_start_dm)
                    .chain()
                    .after(BridgeSet),
            );
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn reset_on_sign_out(auth: Res<AuthState>, mut flow: ResMut<StartDmFlow>) {
    if auth.is_changed() && !matches!(*auth, AuthState::SignedIn(_)) {
        *flow = StartDmFlow::default();
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "client_bridge.start_dm", skip_all)]
fn handle_start_dm(
    mut requests: MessageReader<StartDmRequested>,
    mut flow: ResMut<StartDmFlow>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
) {
    let Some(StartDmRequested { user_id }) = requests.read().last().cloned() else {
        return;
    };
    if flow.busy {
        return;
    }
    flow.busy = true;
    flow.error = None;
    flow.started = None;
    bridge.spawn(client.0.start_dm(user_id), |result, world: &mut World| {
        let mut flow = world.resource_mut::<StartDmFlow>();
        flow.busy = false;
        match result {
            Ok(room_id) => {
                tracing::info!(%room_id, "direct message opened");
                flow.started = Some(room_id.clone());
                world.write_message(OpenRoomRequested { room_id });
            }
            Err(error) => {
                tracing::warn!(%error, cause = ?std::error::Error::source(&error), "direct message not started");
                flow.error = Some(error);
            }
        }
    });
}
