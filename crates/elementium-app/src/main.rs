//! Elementium app entry point.

use std::num::NonZeroU8;

use bevy::prelude::*;
use elementium_app::platform::{PlatformBackends, show_startup_dialog};
use elementium_app::ui::passphrase::VaultHandle;
use elementium_app::ui::startup_error::check_gpu;
use elementium_app::{assembly, platform};

/// Say why the app cannot start where the user can see it: a dialog when the system has one,
/// and always the terminal and the log.
fn explain(title: &str, body: &str) {
    eprintln!("{title}\n{body}");
    let shown = show_startup_dialog(title, body);
    tracing::info!(shown, "start-up explanation");
}

fn main() -> AppExit {
    let logging = platform::init_logging();

    // Bevy panics when it finds no adapter, which would look like a crash. Say why instead.
    let probe = platform::probe_gpu();
    if let Err(error) = check_gpu(&probe) {
        tracing::error!(%error, ?probe, "cannot start");
        explain(error.title(), error.explanation());
        drop(logging);
        return AppExit::Error(NonZeroU8::MIN);
    }

    let builder = PlatformBackends::builder();
    #[cfg(feature = "test-control")]
    let builder = match elementium_app::test_control::secret_passphrase_from_env() {
        Some(passphrase) => builder.secret_passphrase(passphrase),
        None => builder,
    };
    let backends = builder.build();
    let vault = backends.vault;
    let handle = match platform::real_client_handle(backends.secrets) {
        Ok(handle) => handle,
        Err(error) => {
            tracing::error!(%error, "cannot start");
            explain(
                "Elementium cannot sign in on this system",
                &error.to_string(),
            );
            drop(logging);
            return AppExit::Error(NonZeroU8::MIN);
        }
    };

    let mut app = App::new();
    app.add_plugins(platform::default_plugins(&logging))
        .add_plugins((
            elementium_app::call::CallPlugin,
            elementium_app::share::SharePlugin,
            elementium_app::xr::XrPlugin,
        ));
    // Decided overnight, review: only a `fake` build runs calls over the fakes. A real Linux
    // build joins over the signed-in client; other targets have no media back-end yet and keep
    // the builder that fails the call with a reason.
    #[cfg(feature = "fake")]
    app.add_plugins(elementium_app::call::owner::CallOwnerPlugin::new(
        elementium_app::call::owner::fake::FakeCallBuilder,
    ));
    #[cfg(all(not(feature = "fake"), target_os = "linux"))]
    app.add_plugins(elementium_app::call::owner::CallOwnerPlugin::new(
        elementium_app::call::real::RealCallBuilder::new(handle.port()),
    ));
    #[cfg(all(not(feature = "fake"), not(target_os = "linux")))]
    app.add_plugins(elementium_app::call::owner::CallOwnerPlugin::new(
        elementium_app::call::owner::UnwiredCallBuilder,
    ));
    // Where the secret store needs a passphrase, the app asks for it before anything else.
    if let Some(vault) = vault {
        app.insert_resource(VaultHandle(vault));
    }
    assembly::build(&mut app, handle, logging.diagnostics());
    let exit = app.run();

    // Dropping flushes the log file's background writer.
    drop(logging);
    exit
}
