//! Elementium app entry point.

mod ui;

#[cfg(not(target_arch = "wasm32"))]
use bevy::log::LogPlugin;
use bevy::prelude::*;

/// Lines kept for "Save diagnostics" (FR-026).
#[cfg(not(target_arch = "wasm32"))]
const DIAGNOSTICS_LINES: usize = 2_000;

/// Install the redacting subscriber before Bevy starts, so nothing logs unredacted.
///
/// Returns `None` if it cannot be set up; the app then runs with Bevy's own logger, which is
/// a degraded state, not a reason to refuse to start.
#[cfg(not(target_arch = "wasm32"))]
fn init_tracing() -> Option<elementium_app::tracing_setup::Tracing> {
    use elementium_app::tracing_setup::{TracingConfig, init};

    let log_path = dirs::data_dir()?
        .join(elementium_types::product::DATA_DIR_NAME)
        .join("logs")
        .join("elementium.log");
    // `RUST_LOG` overrides the default without a rebuild. Bevy's renderer is chatty below warn.
    let filter = std::env::var("RUST_LOG").unwrap_or_else(|_| "info,wgpu=warn,naga=warn".into());
    let config = TracingConfig {
        log_path,
        buffer_capacity: DIAGNOSTICS_LINES,
        filter,
    };
    match init(&config) {
        Ok(tracing) => Some(tracing),
        Err(error) => {
            eprintln!("logging disabled, using Bevy's logger: {error}");
            None
        }
    }
}

fn main() -> AppExit {
    #[cfg(not(target_arch = "wasm32"))]
    let tracing = init_tracing();
    #[cfg(not(target_arch = "wasm32"))]
    let plugins = if tracing.is_some() {
        DefaultPlugins.build().disable::<LogPlugin>()
    } else {
        DefaultPlugins.build()
    };
    #[cfg(target_arch = "wasm32")]
    let plugins = DefaultPlugins.build();

    let exit = App::new()
        .add_plugins(plugins)
        .add_plugins((
            elementium_app::runtime::RuntimePlugin,
            elementium_app::call::CallPlugin,
            elementium_app::share::SharePlugin,
            elementium_app::xr::XrPlugin,
        ))
        .add_plugins(ui::plugin)
        .run();

    // Dropping flushes the log file's background writer.
    #[cfg(not(target_arch = "wasm32"))]
    drop(tracing);
    exit
}
