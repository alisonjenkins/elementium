//! Puts the chat app together, so `main` only chooses what the platform provides.
//!
//! [`build_logic`] adds everything that needs no window: the async bridge, the client handle
//! and the chat screens' logic, plus the start-up restore of the saved session. [`build`] adds
//! the views, the scene and Save diagnostics on top. Headless tests run the first with
//! `MinimalPlugins`; `main` runs the second with Bevy's default plugins.

use std::sync::Arc;

use bevy::prelude::*;
use elementium_client::StoreLocation;
use elementium_platform::SecretStore;

use crate::client_bridge::{AutoRestoreRequested, ClientHandle};
use crate::client_port::{RealPort, RealPortConfig};
use crate::diagnostics_buffer::DiagnosticsBuffer;
use crate::diagnostics_export::CallDiagnosticsLines;
use crate::notifications::NotificationPlugin;
use crate::runtime::RuntimePlugin;
use crate::session_meta::SessionMetaFile;
use crate::ui::panel::ensure_scene_camera;
use crate::ui::passphrase::VaultHandle;
use crate::ui::save_diagnostics::SaveDiagnosticsPlugin;
use crate::ui::{self, ChatLogicPlugin, ChatViewPlugin};

/// Why the real client cannot be built on this system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SetupError {
    #[error("This system has no secure place to keep your sign-in, so Photon cannot sign in.")]
    NoSecretStore,
    #[error("This system has no place to keep Photon's data.")]
    NoDataDir,
}

/// Build the real client over `secrets`, keeping its store at `store` and the signed-in
/// account's metadata in `session_file`.
///
/// # Errors
/// [`SetupError`] when a needed piece is missing.
pub fn real_port_from(
    secrets: Option<Box<dyn SecretStore>>,
    store: Option<StoreLocation>,
    session_file: Option<SessionMetaFile>,
) -> Result<RealPort, SetupError> {
    let secrets = secrets.ok_or(SetupError::NoSecretStore)?;
    let store = store.ok_or(SetupError::NoDataDir)?;
    Ok(RealPort::new(RealPortConfig {
        secrets: Arc::from(secrets),
        store,
        device_name: elementium_types::product::DISPLAY_NAME.to_owned(),
        session_file,
    }))
}

/// Build the real client over the platform's secret store and default locations.
///
/// # Errors
/// [`SetupError`] when the platform has no secret store or data directory.
pub fn real_port(secrets: Option<Box<dyn SecretStore>>) -> Result<RealPort, SetupError> {
    real_port_from(
        secrets,
        crate::platform::default_store_location(),
        crate::platform::default_session_meta_path().map(SessionMetaFile::new),
    )
}

/// The call and share plugins, as `main` runs them.
///
/// [`crate::call::tiles::TilesPlugin`] and [`crate::call::stage::StagePlugin`] need the image,
/// mesh and material assets, so add the asset and render plugins first.
/// The call owner is added by `main`, which alone knows the back-end.
pub fn add_call_plugins(app: &mut App) {
    app.add_plugins((
        crate::call::CallPlugin,
        crate::call::tiles::TilesPlugin,
        crate::call::stage::StagePlugin,
        crate::share::SharePlugin,
    ));
}

/// Everything that needs no window or GPU.
pub fn build_logic(app: &mut App, handle: ClientHandle) {
    app.add_plugins((
        RuntimePlugin,
        ChatLogicPlugin,
        NotificationPlugin,
        crate::sounds::SoundsPlugin,
    ))
    .insert_resource(handle)
    .add_systems(Startup, restore_saved_session);
}

/// Try the saved session once, as the app starts. With none, the sign-in panel stays.
///
/// Where the secret store needs a passphrase the restore waits for it: the prompt sends the
/// request once the store is open.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn restore_saved_session(
    vault: Option<Res<VaultHandle>>,
    mut requests: MessageWriter<AutoRestoreRequested>,
) {
    if vault.is_none() {
        requests.write(AutoRestoreRequested);
    }
}

/// The whole app on top of Bevy's default plugins: [`build_logic`], the views, the 3D scene
/// and, given a buffer, Save diagnostics with `call_lines` as its call section.
pub fn build(
    app: &mut App,
    handle: ClientHandle,
    diagnostics: Option<DiagnosticsBuffer>,
    call_lines: CallDiagnosticsLines,
) {
    build_logic(app, handle);
    lean_mesh_slabs(app);
    app.add_plugins(ChatViewPlugin)
        .add_plugins(ui::plugin)
        .add_plugins((
            crate::redraw::RedrawPlugin,
            crate::redraw::DrawWhile::<ui::fit::RefreshMaterial>::default(),
        ))
        .add_systems(Startup, (ensure_scene_camera, spawn_light));
    #[cfg(not(target_arch = "wasm32"))]
    app.add_plugins(crate::notifications::DesktopNotificationsPlugin);
    if let Some(buffer) = diagnostics {
        app.add_plugins(SaveDiagnosticsPlugin::new(buffer).with_call_lines(call_lines));
    }
    #[cfg(feature = "test-control")]
    app.add_plugins(crate::test_control::TestControlPlugin::from_env());
}

/// Bevy sizes each mesh slab's bookkeeping for buffers up to 512 MiB, which costs about 4 MB of
/// RAM per slab. The scene is a few quads and spheres, so small slabs hold it all.
fn lean_mesh_slabs(app: &mut App) {
    use bevy::render::RenderApp;
    use bevy::render::mesh::allocator::MeshAllocatorSettings;
    let Some(render) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    let mut settings = MeshAllocatorSettings::default();
    settings.slab_allocator_settings.max_slab_size = 16 * 1024 * 1024;
    settings.slab_allocator_settings.large_threshold = 8 * 1024 * 1024;
    render.insert_resource(settings);
}

/// The light over the panels.
pub fn spawn_light(mut commands: Commands) {
    commands.spawn((
        DirectionalLight::default(),
        Transform::from_xyz(0.0, 1.0, 2.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
}
