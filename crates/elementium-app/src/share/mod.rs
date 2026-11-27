//! Screen sharing (US2).

use bevy::prelude::*;

pub mod picker;

/// Registers the share resources and systems. The systems arrive with US2.
pub struct SharePlugin;

impl Plugin for SharePlugin {
    fn build(&self, _app: &mut App) {}
}
