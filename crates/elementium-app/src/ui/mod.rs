//! UI systems. The rebuild-time check (quickstart §2) touches this file.

use bevy::prelude::*;

pub mod room_list;
pub mod save_diagnostics;
pub mod sign_in;
pub mod startup_error;

use crate::client_bridge::ClientBridgePlugin;
use room_list::RoomListPlugin;
use sign_in::SignInPlugin;

/// The chat screens' logic: the client bridge, the sign-in form and the room list, with no
/// rendering. Headless tests add this; it needs a `ClientHandle` and the `RuntimePlugin`.
#[derive(Debug, Default, Clone, Copy)]
pub struct ChatLogicPlugin;

impl Plugin for ChatLogicPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins((ClientBridgePlugin, SignInPlugin, RoomListPlugin));
    }
}

/// Window clear colour.
pub const BACKGROUND: Color = Color::srgb(0.08, 0.08, 0.12);

/// Registers the UI systems.
pub fn plugin(app: &mut App) {
    app.insert_resource(ClearColor(BACKGROUND));
}
