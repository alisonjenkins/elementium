//! Call state and the call scene (US1).

pub mod controls;
#[cfg(target_os = "linux")]
pub mod devices;
pub mod diagnostics;
pub mod focused;
pub mod keys;
#[cfg(target_os = "linux")]
pub mod media_pipeline;
pub mod members;
pub mod mic_muted;
pub mod owner;
pub mod participants;
pub mod picture;
pub mod pop_out;
pub mod presence;
pub mod presence_feed;
#[cfg(target_os = "linux")]
pub mod real;
pub mod remote;
#[cfg(target_os = "linux")]
pub mod screen;
pub mod session;
pub mod stage;
pub mod state;
pub mod stream_share;
pub mod tiles;
pub mod unsupported;
#[cfg(target_arch = "wasm32")]
pub mod web;
pub mod zoom;

use bevy::prelude::*;

use self::state::CallState;

/// Asks the owner of the call session to join the call in `room_id`. Leaving, muting and
/// the camera are [`controls::CallControlRequest`]s.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub struct CallJoinRequested {
    pub room_id: String,
}

/// Where the call stands, for the UI and the test control. Whatever owns the
/// [`session::CallSession`] writes it after each request it handles.
#[derive(Resource, Debug, Clone, PartialEq, Eq)]
pub struct CallStatus {
    /// The room of the current or last call; `None` before any join.
    pub room_id: Option<String>,
    pub state: CallState,
    /// Remote participants whose tracks are subscribed.
    pub participants: usize,
}

impl Default for CallStatus {
    fn default() -> Self {
        Self {
            room_id: None,
            state: CallState::Idle,
            participants: 0,
        }
    }
}

/// Registers the call resources and systems. The systems arrive with US1.
pub struct CallPlugin;

impl Plugin for CallPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<CallJoinRequested>()
            .init_resource::<CallStatus>();
    }
}
