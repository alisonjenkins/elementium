//! Elementium app entry point.

mod ui;

use bevy::prelude::*;

fn main() -> AppExit {
    App::new()
        .add_plugins(DefaultPlugins)
        .add_plugins(ui::plugin)
        .run()
}
