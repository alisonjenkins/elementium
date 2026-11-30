//! The bridge for verification and recovery: messages the panels write, state they read.
//!
//! Same shape as the rest of the bridge: a request message becomes a future on the
//! [`AsyncBridge`](crate::runtime::AsyncBridge); its completion updates a state resource.
//!
//! Secrets: a recovery key or passphrase travels only as a [`RecoveryKey`] (wiped on drop,
//! `Debug` redacted, not `Clone`). The new key a setup returns sits in
//! [`RecoveryFlow::new_key`] until the user dismisses it; nothing here logs it.

use bevy::prelude::*;
use elementium_client::{EncryptionStatus, RecoveryKey, VerificationState};

use super::{AuthState, BridgeSet, ClientHandle};
use crate::client_port::{ClientPortError, VerificationCommand, VerificationUpdate};
use crate::runtime::AsyncBridge;

/// Start a verification. The default asks this account's other sessions to verify this one.
#[derive(Message, Debug, Clone, Default)]
pub struct StartVerificationRequested {
    /// Verify the other person in this direct message instead.
    pub direct_room: Option<String>,
}

/// Take a step in the running verification.
#[derive(Message, Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerificationCommandRequested(pub VerificationCommand);

/// Re-read the encryption status.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct RefreshEncryptionRequested;

/// Turn on recovery and key backup, optionally behind a passphrase. Not `Clone`.
#[derive(Message, Debug)]
pub struct SetupRecoveryRequested {
    pub passphrase: Option<RecoveryKey>,
}

/// Restore from a recovery key or passphrase. Not `Clone`.
#[derive(Message, Debug)]
pub struct RestoreRecoveryRequested(pub RecoveryKey);

/// A verification the user is in, as the panel shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationSession {
    /// Empty for self-verification.
    pub other_user_id: String,
    pub we_started: bool,
    pub is_self: bool,
    pub state: VerificationState,
}

/// Where verification stands.
#[derive(Resource, Debug, Default)]
pub struct VerificationFlow {
    pub session: Option<VerificationSession>,
    /// The request went out and no flow has begun yet.
    pub starting: bool,
    /// The direct message whose person was asked, while [`Self::starting`].
    pub starting_room: Option<String>,
    /// A step is in flight; further steps wait for it.
    pub busy: bool,
    pub error: Option<ClientPortError>,
}

/// What a recovery operation in flight is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryBusy {
    SettingUp,
    Restoring,
}

/// Where recovery and key backup stand.
#[derive(Resource, Debug, Default)]
pub struct RecoveryFlow {
    /// `None` until the first read finishes.
    pub status: Option<EncryptionStatus>,
    pub busy: Option<RecoveryBusy>,
    /// The key a setup just made. Shown once, then dismissed; `Debug` redacts it.
    pub new_key: Option<RecoveryKey>,
    /// How many restores have succeeded.
    pub restored: u64,
    pub error: Option<ClientPortError>,
}

/// The encryption bridge's systems. Run after [`BridgeSet`].
#[derive(Debug, Default, Clone, Copy)]
pub struct EncryptionBridgePlugin;

impl Plugin for EncryptionBridgePlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<StartVerificationRequested>()
            .add_message::<VerificationCommandRequested>()
            .add_message::<RefreshEncryptionRequested>()
            .add_message::<SetupRecoveryRequested>()
            .add_message::<RestoreRecoveryRequested>()
            .init_resource::<VerificationFlow>()
            .init_resource::<RecoveryFlow>()
            .add_systems(
                Update,
                (
                    refresh_on_sign_in,
                    follow_status,
                    handle_start_verification,
                    handle_verification_command,
                    poll_verification,
                    handle_refresh,
                    handle_setup,
                    handle_restore,
                )
                    .chain()
                    .after(BridgeSet),
            );
    }
}

const fn signed_in(auth: &AuthState) -> bool {
    matches!(auth, AuthState::SignedIn(_))
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn refresh_on_sign_in(
    auth: Res<AuthState>,
    mut was: Local<bool>,
    mut refresh: MessageWriter<RefreshEncryptionRequested>,
    mut verification: ResMut<VerificationFlow>,
    mut recovery: ResMut<RecoveryFlow>,
) {
    let now = signed_in(&auth);
    if now && !*was {
        refresh.write(RefreshEncryptionRequested);
    } else if !now && *was {
        *verification = VerificationFlow::default();
        *recovery = RecoveryFlow::default();
    }
    *was = now;
}

/// Take each status change the client reports. Sign-in reads the status once, often before
/// the SDK has settled it (`Unknown`); a device found missing its keys a moment later must
/// still be prompted.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn follow_status(auth: Res<AuthState>, client: Res<ClientHandle>, mut flow: ResMut<RecoveryFlow>) {
    if !signed_in(&auth) {
        return;
    }
    if let Some(status) = client.0.poll_encryption_status() {
        tracing::info!(?status, "encryption.status");
        flow.status = Some(status);
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "client_bridge.start_verification", skip_all)]
fn handle_start_verification(
    mut requests: MessageReader<StartVerificationRequested>,
    mut flow: ResMut<VerificationFlow>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
) {
    let Some(request) = requests.read().last().cloned() else {
        return;
    };
    if flow.starting {
        return;
    }
    // A running flow keeps going; only a finished one is replaced.
    if flow
        .session
        .as_ref()
        .is_some_and(|session| !session.state.is_terminal())
    {
        return;
    }
    flow.starting = true;
    flow.error = None;
    flow.session = None;
    let started = request.direct_room.as_ref().map_or_else(
        || client.0.start_verification(),
        |room_id| client.0.start_user_verification(room_id.clone()),
    );
    flow.starting_room = request.direct_room;
    bridge.spawn(started, |result, world: &mut World| {
        if let Err(error) = result {
            tracing::warn!(%error, cause = ?std::error::Error::source(&error), "verification not started");
            let mut flow = world.resource_mut::<VerificationFlow>();
            flow.starting = false;
            flow.starting_room = None;
            flow.error = Some(error);
        }
    });
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "client_bridge.verification_command", skip_all)]
fn handle_verification_command(
    mut requests: MessageReader<VerificationCommandRequested>,
    mut flow: ResMut<VerificationFlow>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
) {
    for request in requests.read() {
        if flow.busy || flow.session.is_none() {
            continue;
        }
        flow.busy = true;
        flow.error = None;
        bridge.spawn(
            client.0.verification_command(request.0),
            |result, world: &mut World| {
                let mut flow = world.resource_mut::<VerificationFlow>();
                flow.busy = false;
                if let Err(error) = result {
                    tracing::warn!(%error, cause = ?std::error::Error::source(&error), "verification step failed");
                    flow.error = Some(error);
                }
            },
        );
    }
}

/// QR bytes carry a one-time secret and this build does not draw them, so they are dropped
/// here and only the fact that a code is ready is kept.
fn without_qr_bytes(state: VerificationState) -> VerificationState {
    match state {
        VerificationState::ShowingQr(_) => VerificationState::ShowingQr(Vec::new()),
        other => other,
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn poll_verification(
    auth: Res<AuthState>,
    client: Res<ClientHandle>,
    mut flow: ResMut<VerificationFlow>,
) {
    if !signed_in(&auth) {
        return;
    }
    while let Some(update) = client.0.poll_verification() {
        match update {
            VerificationUpdate::Began {
                other_user_id,
                we_started,
                is_self,
            } => {
                flow.starting = false;
                flow.starting_room = None;
                flow.error = None;
                flow.session = Some(VerificationSession {
                    other_user_id,
                    we_started,
                    is_self,
                    state: VerificationState::Requested,
                });
            }
            VerificationUpdate::State(state) => {
                if let Some(session) = flow.session.as_mut() {
                    session.state = without_qr_bytes(state);
                }
            }
        }
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn handle_refresh(
    mut requests: MessageReader<RefreshEncryptionRequested>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
) {
    if requests.read().count() == 0 {
        return;
    }
    bridge.spawn(
        client.0.encryption_status(),
        |result, world: &mut World| {
            let mut flow = world.resource_mut::<RecoveryFlow>();
            match result {
                Ok(status) => {
                    tracing::info!(?status, "encryption.status");
                    flow.status = Some(status);
                }
                Err(error) => {
                    tracing::warn!(%error, cause = ?std::error::Error::source(&error), "encryption status not read");
                    flow.error = Some(error);
                }
            }
        },
    );
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "client_bridge.setup_recovery", skip_all)]
fn handle_setup(
    mut requests: ResMut<Messages<SetupRecoveryRequested>>,
    mut flow: ResMut<RecoveryFlow>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
) {
    // Drained so each passphrase has one owner and is wiped when the future is done with it.
    for request in requests.drain() {
        if flow.busy.is_some() {
            continue;
        }
        flow.busy = Some(RecoveryBusy::SettingUp);
        flow.error = None;
        bridge.spawn(
            client.0.setup_recovery(request.passphrase),
            |result, world: &mut World| {
                let mut flow = world.resource_mut::<RecoveryFlow>();
                flow.busy = None;
                match result {
                    Ok(key) => {
                        flow.new_key = Some(key);
                        world.write_message(RefreshEncryptionRequested);
                    }
                    Err(error) => {
                        tracing::warn!(%error, cause = ?std::error::Error::source(&error), "key backup not set up");
                        flow.error = Some(error);
                    }
                }
            },
        );
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "client_bridge.restore_recovery", skip_all)]
fn handle_restore(
    mut requests: ResMut<Messages<RestoreRecoveryRequested>>,
    mut flow: ResMut<RecoveryFlow>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
) {
    for RestoreRecoveryRequested(key) in requests.drain() {
        if flow.busy.is_some() {
            continue;
        }
        flow.busy = Some(RecoveryBusy::Restoring);
        flow.error = None;
        bridge.spawn(
            client.0.restore_recovery(key),
            |result, world: &mut World| {
                let mut flow = world.resource_mut::<RecoveryFlow>();
                flow.busy = None;
                match result {
                    Ok(()) => {
                        flow.restored = flow.restored.saturating_add(1);
                        world.write_message(RefreshEncryptionRequested);
                    }
                    Err(error) => {
                        tracing::warn!(%error, cause = ?std::error::Error::source(&error), "restore from recovery key failed");
                        flow.error = Some(error);
                    }
                }
            },
        );
    }
}
