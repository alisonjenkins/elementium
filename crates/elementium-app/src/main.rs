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
    // The E2EE worker only wants this module's transform exports.
    if platform::in_worker() {
        return AppExit::Success;
    }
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
    let sounds = backends.sounds;
    #[cfg(target_os = "linux")]
    let (client_secrets, obs_secrets) = elementium_app::obs::share_secrets(backends.secrets);
    #[cfg(not(target_os = "linux"))]
    let client_secrets = backends.secrets;
    let client = match platform::real_client(client_secrets) {
        Ok(client) => client,
        Err(error) => {
            tracing::error!(%error, "cannot start");
            explain(
                "Photon cannot sign in on this system",
                &error.to_string(),
            );
            drop(logging);
            return AppExit::Error(NonZeroU8::MIN);
        }
    };

    let handle = client.handle;
    let mut app = App::new();
    app.add_plugins(platform::default_plugins(&logging));
    // The sign-in form offers the last server signed in to, which outlives a sign-out.
    app.insert_resource(elementium_app::ui::sign_in::RememberedServer(
        platform::default_session_meta_path()
            .map(elementium_app::session_meta::SessionMetaFile::new),
    ));
    assembly::add_call_plugins(&mut app);
    app.add_plugins(elementium_app::xr::XrPlugin);
    elementium_app::network::NetworkPlugin::install(&mut app, platform::network_watch());
    // Decided overnight, review: only a `fake` build runs calls over the fakes. A real Linux
    // build joins over the signed-in client, and so does the browser, on the client's own
    // thread; other targets have no media back-end yet and keep the builder that fails the call
    // with a reason.
    #[cfg(feature = "fake")]
    app.add_plugins(elementium_app::call::owner::CallOwnerPlugin::new(
        elementium_app::call::owner::fake::FakeCallBuilder,
    ));
    // Sharing from OBS: its settings page, and the provider each call opens when asked.
    #[cfg(target_os = "linux")]
    // A `fake` build runs calls over the fakes, which share nothing from OBS.
    #[cfg_attr(feature = "fake", allow(unused_variables))]
    let obs = elementium_app::obs::install(&mut app, obs_secrets);
    #[cfg(all(not(feature = "fake"), target_os = "linux"))]
    app.add_plugins(elementium_app::call::owner::CallOwnerPlugin::new(
        elementium_app::call::real::RealCallBuilder::new(handle.port()).with_stream_provider(obs),
    ));
    #[cfg(all(not(feature = "fake"), target_arch = "wasm32"))]
    app.add_plugins(elementium_app::call::owner::CallOwnerPlugin::new(
        client.calls,
    ));
    #[cfg(all(
        not(feature = "fake"),
        not(target_os = "linux"),
        not(target_arch = "wasm32")
    ))]
    app.add_plugins(elementium_app::call::owner::CallOwnerPlugin::new(
        elementium_app::call::owner::UnwiredCallBuilder,
    ));
    // The join hint says whether the open room already has a call. A `fake` build has no
    // homeserver to read it from and keeps the default "start a call".
    #[cfg(all(not(feature = "fake"), not(target_arch = "wasm32")))]
    app.add_plugins(
        elementium_app::call::presence_feed::CallPresencePlugin::new(
            elementium_app::call::presence_feed::ClientPresence::new(handle.port()),
        ),
    );
    // Sound effects, where the platform can play them.
    if let Some(sounds) = sounds {
        app.insert_resource(sounds);
    }
    // Where the secret store needs a passphrase, the app asks for it before anything else.
    if let Some(vault) = vault {
        app.insert_resource(VaultHandle(vault));
    }
    // What the user chose on the settings screen, one file per setting.
    app.insert_resource(elementium_app::settings::SettingsDir(
        elementium_app::platform::default_settings_dir(),
    ));
    // The panel sizes the user dragged and whether they hid the room list.
    app.insert_resource(elementium_app::ui::panel_sizes::PanelPrefsFile(
        elementium_app::platform::default_panel_prefs_path(),
    ));
    // The emoji last reacted with from the picker, offered first next time.
    app.insert_resource(elementium_app::ui::emoji_picker::RecentEmojiFile(
        elementium_app::platform::default_recent_emoji_path(),
    ));
    assembly::build(
        &mut app,
        handle,
        logging.diagnostics(),
        logging.call_lines(),
    );
    let exit = app.run();

    // Dropping flushes the log file's background writer.
    drop(logging);
    exit
}
