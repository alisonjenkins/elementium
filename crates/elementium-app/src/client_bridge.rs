//! Connects the UI to a [`ClientPort`] without blocking the Bevy thread.
//!
//! The UI writes request [`Message`]s. The systems here hand each one to the
//! [`AsyncBridge`](crate::runtime::AsyncBridge); when the future finishes, its completion
//! updates the state resources ([`AuthState`], [`RoomsState`], [`RoomOpenState`]) that the
//! panels read. Nothing here holds a lock or waits.
//!
//! Secrets: the password travels only inside [`SignInRequested`], whose `Debug` hides it.
//! The system that takes it owns it, moves it into the future, and the port drops (and so
//! zeroes) it as soon as the client has it.

use std::sync::Arc;

use bevy::prelude::*;
use elementium_client::{RoomSummary, apply_diffs};

use crate::client_port::{AccountInfo, ClientPort, ClientPortError, OpenedRoom, PasswordSignIn};
use crate::runtime::AsyncBridge;

/// The port the app talks to. `Send + Sync` because Bevy stores resources across threads.
#[derive(Resource, Clone)]
pub struct ClientHandle(Arc<dyn ClientPort + Send + Sync>);

impl ClientHandle {
    #[must_use]
    pub fn new(port: Arc<dyn ClientPort + Send + Sync>) -> Self {
        Self(port)
    }
}

/// Ask to sign in with a password. Not `Clone`: the password has one owner.
#[derive(Message, Debug)]
pub struct SignInRequested(pub PasswordSignIn);

/// Ask to sign in from the saved session.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct RestoreRequested;

/// Ask to open a room.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub struct OpenRoomRequested {
    pub room_id: String,
}

/// Internal: sign-in finished, load the room list.
#[derive(Message, Debug, Clone, Copy)]
struct LoadRoomList;

/// Where sign-in stands.
#[derive(Resource, Debug, Default)]
pub enum AuthState {
    /// Nobody is signed in; [`SignInError`] says why the latest attempt failed.
    #[default]
    SignedOut,
    SigningIn,
    SignedIn(AccountInfo),
}

/// The text to show under the sign-in form, if the latest attempt failed.
#[derive(Resource, Debug, Default)]
pub struct SignInError(pub Option<ClientPortError>);

/// The room list as the UI sees it.
#[derive(Resource, Debug, Default)]
pub struct RoomsState {
    pub rooms: Vec<RoomSummary>,
    /// The list is open and has delivered its first batch.
    pub loaded: bool,
    pub error: Option<ClientPortError>,
}

/// Where opening a room stands.
#[derive(Resource, Debug, Default)]
pub enum RoomOpenState {
    #[default]
    Idle,
    Opening {
        room_id: String,
    },
    Open(OpenedRoom),
    Failed {
        room_id: String,
        error: ClientPortError,
    },
}

/// Registers the messages, state and systems. Needs [`ClientHandle`] and the
/// [`RuntimePlugin`](crate::runtime::RuntimePlugin).
#[derive(Debug, Default, Clone, Copy)]
pub struct ClientBridgePlugin;

impl Plugin for ClientBridgePlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<SignInRequested>()
            .add_message::<RestoreRequested>()
            .add_message::<OpenRoomRequested>()
            .add_message::<LoadRoomList>()
            .init_resource::<AuthState>()
            .init_resource::<SignInError>()
            .init_resource::<RoomsState>()
            .init_resource::<RoomOpenState>()
            .add_systems(
                Update,
                (
                    handle_sign_in,
                    handle_restore,
                    load_room_list,
                    poll_room_list,
                    handle_open_room,
                )
                    .chain(),
            );
    }
}

fn finish_sign_in(result: Result<AccountInfo, ClientPortError>, world: &mut World) {
    match result {
        Ok(info) => {
            tracing::info!(session_id = %info.session_id, "signed in");
            *world.resource_mut::<AuthState>() = AuthState::SignedIn(info);
            world.resource_mut::<SignInError>().0 = None;
            world.write_message(LoadRoomList);
        }
        Err(error) => {
            tracing::warn!(%error, cause = ?std::error::Error::source(&error), "sign-in failed");
            *world.resource_mut::<AuthState>() = AuthState::SignedOut;
            world.resource_mut::<SignInError>().0 = Some(error);
        }
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "client_bridge.sign_in", skip_all)]
fn handle_sign_in(
    mut requests: ResMut<Messages<SignInRequested>>,
    mut auth: ResMut<AuthState>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
) {
    // Taking the requests out of the queue gives this system their one ownership; the
    // password is moved, never cloned.
    for SignInRequested(request) in requests.drain() {
        if matches!(*auth, AuthState::SigningIn) {
            // One attempt at a time; `request` drops here and its password is zeroed.
            continue;
        }
        *auth = AuthState::SigningIn;
        bridge.spawn(client.0.sign_in_password(request), finish_sign_in);
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "client_bridge.restore", skip_all)]
fn handle_restore(
    mut requests: MessageReader<RestoreRequested>,
    mut auth: ResMut<AuthState>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
) {
    if requests.read().count() == 0 || !matches!(*auth, AuthState::SignedOut) {
        return;
    }
    *auth = AuthState::SigningIn;
    bridge.spawn(client.0.restore_session(), finish_sign_in);
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn load_room_list(
    mut requests: MessageReader<LoadRoomList>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
) {
    if requests.read().count() == 0 {
        return;
    }
    bridge.spawn(client.0.start_room_list(), |result, world: &mut World| {
        if let Err(error) = result {
            tracing::warn!(%error, cause = ?std::error::Error::source(&error), "room list not opened");
            world.resource_mut::<RoomsState>().error = Some(error);
        }
    });
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn poll_room_list(auth: Res<AuthState>, client: Res<ClientHandle>, mut rooms: ResMut<RoomsState>) {
    if !matches!(*auth, AuthState::SignedIn(_)) {
        return;
    }
    while let Some(batch) = client.0.poll_room_list() {
        match apply_diffs(&mut rooms.rooms, batch) {
            Ok(()) => rooms.loaded = true,
            Err(error) => {
                tracing::warn!(%error, "room list diff did not fit; the list may be stale");
                rooms.error = Some(ClientPortError::Failed {
                    operation: "Updating the room list",
                    source: Box::new(error),
                });
            }
        }
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn handle_open_room(
    mut requests: MessageReader<OpenRoomRequested>,
    mut state: ResMut<RoomOpenState>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
) {
    // Only the latest request matters; opening is cheap to redo.
    let Some(request) = requests.read().last() else {
        return;
    };
    let room_id = request.room_id.clone();
    *state = RoomOpenState::Opening {
        room_id: room_id.clone(),
    };
    bridge.spawn(
        client.0.open_room(room_id.clone()),
        move |result, world: &mut World| {
            // A newer request may have replaced this one while it ran.
            let current = matches!(
                world.resource::<RoomOpenState>(),
                RoomOpenState::Opening { room_id: id } if *id == room_id
            );
            if !current {
                return;
            }
            *world.resource_mut::<RoomOpenState>() = match result {
                Ok(opened) => RoomOpenState::Open(opened),
                Err(error) => {
                    tracing::warn!(%error, %room_id, "room not opened");
                    RoomOpenState::Failed { room_id, error }
                }
            };
        },
    );
}
