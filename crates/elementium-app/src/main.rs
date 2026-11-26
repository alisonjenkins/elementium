//! Elementium app entry point.

mod ui;

use bevy::prelude::*;
use elementium_app::platform;

fn main() -> AppExit {
    let logging = platform::init_logging();

    let exit = App::new()
        .add_plugins(platform::default_plugins(&logging))
        .add_plugins((
            elementium_app::runtime::RuntimePlugin,
            elementium_app::call::CallPlugin,
            elementium_app::share::SharePlugin,
            elementium_app::xr::XrPlugin,
        ))
        .add_plugins(ui::plugin)
        .run();

    // Dropping flushes the log file's background writer.
    drop(logging);
    exit
}
