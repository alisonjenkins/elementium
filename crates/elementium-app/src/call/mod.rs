//! Call state and the call scene (US1).

pub mod controls;
pub mod diagnostics;
pub mod session;
pub mod state;
pub mod tiles;
pub mod unsupported;

use bevy::prelude::*;

/// Registers the call resources and systems. The systems arrive with US1.
pub struct CallPlugin;

impl Plugin for CallPlugin {
    fn build(&self, _app: &mut App) {}
}
