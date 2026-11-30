//! The bridge for typing notices: the composer writes [`SetTypingRequested`] as this account
//! starts and stops typing, and [`TypingState`] holds who else is typing in the open room.

use bevy::prelude::*;

use super::{AuthState, BridgeSet, ClientHandle, TimelineState};
use crate::client_port::ClientPortError;
use crate::runtime::AsyncBridge;

/// Tell the open room `room_id` whether this account is typing.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub struct SetTypingRequested {
    pub room_id: String,
    pub typing: bool,
}

/// Who else is typing in the open room.
#[derive(Resource, Debug, Default)]
pub struct TypingState {
    /// The room this state is about; it starts afresh whenever another room opens.
    pub room_id: Option<String>,
    /// Display names, in the order the homeserver gave them.
    pub others: Vec<String>,
    /// The last notice that could not be sent. A notice is a hint, so nothing retries it.
    pub error: Option<ClientPortError>,
}

/// The typing bridge's systems. Run after [`BridgeSet`].
#[derive(Debug, Default, Clone, Copy)]
pub struct TypingBridgePlugin;

impl Plugin for TypingBridgePlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<SetTypingRequested>()
            .init_resource::<TypingState>()
            .add_systems(
                Update,
                (follow_open_room, take_typing_updates, send_typing)
                    .chain()
                    .after(BridgeSet),
            );
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn follow_open_room(
    auth: Res<AuthState>,
    timeline: Res<TimelineState>,
    mut typing: ResMut<TypingState>,
) {
    let signed_in = matches!(*auth, AuthState::SignedIn(_));
    let room_id = timeline.room_id.as_ref().filter(|_| signed_in);
    if typing.room_id.as_ref() != room_id {
        *typing = TypingState {
            room_id: room_id.cloned(),
            ..TypingState::default()
        };
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn take_typing_updates(client: Res<ClientHandle>, mut typing: ResMut<TypingState>) {
    while let Some(update) = client.0.poll_typing() {
        if typing.room_id.as_deref() != Some(update.room_id.as_str()) {
            continue;
        }
        if typing.others != update.names {
            typing.others = update.names;
        }
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn send_typing(
    mut requests: MessageReader<SetTypingRequested>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
) {
    for SetTypingRequested { room_id, typing } in requests.read().cloned() {
        let asked_for = room_id.clone();
        bridge.spawn(
            client.0.set_typing(room_id, typing),
            move |result, world: &mut World| {
                let mut state = world.resource_mut::<TypingState>();
                match result {
                    Ok(()) => {
                        if state.room_id.as_deref() == Some(asked_for.as_str()) {
                            state.error = None;
                        }
                    }
                    Err(error) => {
                        tracing::debug!(room_id = %asked_for, typing, %error, "typing notice not sent");
                        if state.room_id.as_deref() == Some(asked_for.as_str()) {
                            state.error = Some(error);
                        }
                    }
                }
            },
        );
    }
}
