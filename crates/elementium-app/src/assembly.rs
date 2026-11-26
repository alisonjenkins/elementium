//! Puts the chat app together, so `main` only chooses what the platform provides.
//!
//! [`build_logic`] adds everything that needs no window: the async bridge, the client handle
//! and the chat screens' logic, plus the start-up restore of the saved session. [`build`] adds
//! the views, the scene and Save diagnostics on top. Headless tests run the first with
//! `MinimalPlugins`; `main` runs the second with Bevy's default plugins.

use bevy::prelude::*;
use elementium_client::StoreLocation;
use elementium_platform::SecretStore;

use crate::client_bridge::ClientHandle;
use crate::client_port::RealPort;
use crate::diagnostics_buffer::DiagnosticsBuffer;
use crate::platform::PlatformBackends;
use crate::session_meta::SessionMetaFile;

/// Why the real client cannot be built on this system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SetupError {
    #[error("This system has no secure place to keep your sign-in, so Elementium cannot sign in.")]
    NoSecretStore,
    #[error("This system has no place to keep Elementium's data.")]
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
    let _ = (secrets, store, session_file);
    Err(SetupError::NoDataDir)
}

/// Build the real client from the platform's back-ends and default locations.
///
/// # Errors
/// [`SetupError`] when the platform has no secret store or data directory.
pub fn real_port(backends: PlatformBackends) -> Result<RealPort, SetupError> {
    real_port_from(
        backends.secrets,
        crate::platform::default_store_location(),
        crate::platform::default_session_meta_path().map(SessionMetaFile::new),
    )
}

/// Everything that needs no window or GPU.
pub fn build_logic(app: &mut App, handle: ClientHandle) {
    let _ = (app, handle);
}

/// The whole app on top of Bevy's default plugins: [`build_logic`], the views, the 3D scene
/// and, given a buffer, Save diagnostics.
pub fn build(app: &mut App, handle: ClientHandle, diagnostics: Option<DiagnosticsBuffer>) {
    let _ = (app, handle, diagnostics);
}

/// The light over the panels.
pub fn spawn_light(mut commands: Commands) {
    let _ = &mut commands;
}
