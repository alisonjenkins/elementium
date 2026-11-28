//! The bridge for answering a room invite: the invite card writes [`AnswerInviteRequested`]
//! and reads [`InviteFlow`]. An accepted invite opens the room; a declined one closes it.

use bevy::prelude::*;
use elementium_client::Membership;

use super::{AuthState, BridgeSet, ClientHandle, OpenRoomRequested, RoomOpenState, RoomsState};
use crate::client_port::ClientPortError;
use crate::runtime::AsyncBridge;

/// Join (`accept`) or turn down the invite to `room_id`.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub struct AnswerInviteRequested {
    pub room_id: String,
    pub accept: bool,
}

/// Where answering an invite stands.
#[derive(Resource, Debug, Default)]
pub struct InviteFlow {
    /// An answer is with the homeserver; further answers are ignored until it finishes.
    pub busy: bool,
    /// The answer in flight joins the room.
    pub accepting: bool,
    pub error: Option<ClientPortError>,
}

/// The invite bridge's systems. Run after [`BridgeSet`].
#[derive(Debug, Default, Clone, Copy)]
pub struct InviteBridgePlugin;

impl Plugin for InviteBridgePlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<AnswerInviteRequested>()
            .init_resource::<InviteFlow>()
            .add_systems(
                Update,
                (reset_on_sign_out, handle_answer, follow_membership)
                    .chain()
                    .after(BridgeSet),
            );
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn reset_on_sign_out(auth: Res<AuthState>, mut flow: ResMut<InviteFlow>) {
    if auth.is_changed() && !matches!(*auth, AuthState::SignedIn(_)) {
        *flow = InviteFlow::default();
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "client_bridge.answer_invite", skip_all)]
fn handle_answer(
    mut requests: MessageReader<AnswerInviteRequested>,
    mut flow: ResMut<InviteFlow>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
) {
    let Some(AnswerInviteRequested { room_id, accept }) = requests.read().last().cloned() else {
        return;
    };
    if flow.busy {
        return;
    }
    flow.busy = true;
    flow.accepting = accept;
    flow.error = None;
    let answer = if accept {
        client.0.accept_invite(room_id.clone())
    } else {
        client.0.decline_invite(room_id.clone())
    };
    bridge.spawn(answer, move |result, world: &mut World| {
        world.resource_mut::<InviteFlow>().busy = false;
        if let Err(error) = result {
            tracing::warn!(%error, cause = ?std::error::Error::source(&error), %room_id, accept, "invite not answered");
            world.resource_mut::<InviteFlow>().error = Some(error);
            return;
        }
        tracing::info!(%room_id, accept, "invite answered");
        if accept {
            // The room list reports the join on a later sync; until then the room would still
            // read as invited and open as an invite again.
            if let Some(room) = world
                .resource_mut::<RoomsState>()
                .rooms
                .iter_mut()
                .find(|room| room.room_id == room_id)
            {
                room.membership = Membership::Joined;
            }
        } else if matches!(
            world.resource::<RoomOpenState>(),
            RoomOpenState::Invited { room_id: open } if *open == room_id
        ) {
            *world.resource_mut::<RoomOpenState>() = RoomOpenState::Idle;
        }
    });
}

/// An open invite that was answered, here or on another device, becomes the room or goes away.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn follow_membership(
    rooms: Res<RoomsState>,
    mut state: ResMut<RoomOpenState>,
    mut flow: ResMut<InviteFlow>,
    mut open: MessageWriter<OpenRoomRequested>,
) {
    // An error belongs to the invite it was about.
    if state.is_changed() && flow.error.is_some() {
        flow.error = None;
    }
    let RoomOpenState::Invited { room_id } = &*state else {
        return;
    };
    if !rooms.loaded {
        return;
    }
    match rooms.rooms.iter().find(|room| room.room_id == *room_id) {
        Some(room) if room.membership == Membership::Invited => {}
        Some(_) => {
            open.write(OpenRoomRequested {
                room_id: room_id.clone(),
            });
        }
        None => *state = RoomOpenState::Idle,
    }
}
