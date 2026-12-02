//! Screen sharing (US2).

use bevy::prelude::*;

pub mod audio;
pub mod feed;
pub mod follow;
pub mod indicator;
pub mod passthrough;
pub mod picker;
pub mod preview;
pub mod publish;
pub mod transcode;

/// Registers the share resources and systems. The systems arrive with US2.
pub struct SharePlugin;

impl Plugin for SharePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<indicator::ShareIndicatorState>();
    }
}
