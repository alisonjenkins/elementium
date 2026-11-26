//! UI systems. The rebuild-time check (quickstart §2) touches this file.

use bevy::prelude::*;

pub mod save_diagnostics;
pub mod startup_error;

/// Window clear colour.
pub const BACKGROUND: Color = Color::srgb(0.08, 0.08, 0.12);

/// Registers the UI systems.
pub fn plugin(app: &mut App) {
    app.insert_resource(ClearColor(BACKGROUND));
}
