//! Elementium app entry point.

use std::num::NonZeroU8;

use bevy::prelude::*;
use elementium_app::ui::save_diagnostics::SaveDiagnosticsPlugin;
use elementium_app::ui::startup_error::check_gpu;
use elementium_app::{platform, ui};

fn main() -> AppExit {
    let logging = platform::init_logging();

    // Bevy panics when it finds no adapter, which would look like a crash. Say why instead.
    let probe = platform::probe_gpu();
    if let Err(error) = check_gpu(&probe) {
        tracing::error!(%error, ?probe, "cannot start");
        eprintln!("{}\n{}", error.title(), error.explanation());
        drop(logging);
        return AppExit::Error(NonZeroU8::MIN);
    }

    let mut app = App::new();
    app.add_plugins(platform::default_plugins(&logging))
        .add_plugins((
            elementium_app::runtime::RuntimePlugin,
            elementium_app::call::CallPlugin,
            elementium_app::share::SharePlugin,
            elementium_app::xr::XrPlugin,
        ))
        .add_plugins(ui::plugin);
    if let Some(buffer) = logging.diagnostics() {
        app.add_plugins(SaveDiagnosticsPlugin::new(buffer));
    }
    let exit = app.run();

    // Dropping flushes the log file's background writer.
    drop(logging);
    exit
}
