//! The connection banner: says when sync has lost the homeserver, and restarts a sync that
//! failed.
//!
//! An offline sync retries by itself, so the banner only reports it. A sync that stopped with
//! an error is started again, waiting longer after each failure ([`retry_delay`]).

mod view;

use std::time::Duration;

use bevy::prelude::*;
use elementium_client::SyncStatus;

use crate::client_bridge::{AuthState, BridgeSet, ClientHandle};
use crate::runtime::AsyncBridge;

pub use view::SyncBannerViewPlugin;

/// The longest wait between two restarts of a failed sync: long enough not to hammer a
/// homeserver that keeps refusing, short enough that a fixed one is noticed soon.
pub const MAX_RETRY_DELAY: Duration = Duration::from_secs(30);

/// The wait before the first restart; each later one doubles it, up to [`MAX_RETRY_DELAY`].
pub const FIRST_RETRY_DELAY: Duration = Duration::from_secs(1);

/// Where sync stands, as the banner shows it.
#[derive(Resource, Debug, Default, Clone, PartialEq, Eq)]
pub enum SyncConnection {
    /// Syncing, or not signed in: no banner.
    #[default]
    Connected,
    /// The homeserver cannot be reached; sync keeps trying by itself.
    Offline,
    /// Sync stopped with an error; the app starts it again after [`retry_delay`].
    Failed { message: String },
}

/// The restarts of a failed sync.
#[derive(Resource, Debug, Default, Clone, PartialEq, Eq)]
pub struct SyncRetry {
    /// Restarts since sync last worked.
    pub attempt: u32,
    /// When the next restart is due, on the real clock; `None` when none is planned.
    pub due: Option<Duration>,
}

/// How long to wait before restart number `attempt` (counted from 0).
#[must_use]
pub fn retry_delay(attempt: u32) -> Duration {
    1_u32
        .checked_shl(attempt)
        .and_then(|factor| FIRST_RETRY_DELAY.checked_mul(factor))
        .map_or(MAX_RETRY_DELAY, |delay| delay.min(MAX_RETRY_DELAY))
}

/// What the banner says, or `None` when it is hidden.
#[must_use]
pub fn banner_text(connection: &SyncConnection) -> Option<String> {
    match connection {
        SyncConnection::Connected => None,
        SyncConnection::Offline => Some("Can't reach the homeserver. Reconnecting…".to_owned()),
        SyncConnection::Failed { message } => Some(format!("Sync stopped: {message}. Retrying…")),
    }
}

/// Registers the state and the systems. Needs the client bridge.
#[derive(Debug, Default, Clone, Copy)]
pub struct SyncBannerPlugin;

impl Plugin for SyncBannerPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<SyncConnection>()
            .init_resource::<SyncRetry>()
            .add_systems(
                Update,
                (poll_sync_status, restart_failed_sync)
                    .chain()
                    .after(BridgeSet),
            );
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn poll_sync_status(
    auth: Res<AuthState>,
    client: Res<ClientHandle>,
    time: Res<Time<Real>>,
    mut connection: ResMut<SyncConnection>,
    mut retry: ResMut<SyncRetry>,
) {
    if !matches!(*auth, AuthState::SignedIn(_)) {
        connection.set_if_neq(SyncConnection::Connected);
        retry.set_if_neq(SyncRetry::default());
        return;
    }
    while let Some(status) = client.port().poll_sync_status() {
        tracing::info!(?status, "sync status changed");
        match status {
            SyncStatus::Idle | SyncStatus::Running => {
                connection.set_if_neq(SyncConnection::Connected);
                retry.set_if_neq(SyncRetry::default());
            }
            SyncStatus::Offline => {
                connection.set_if_neq(SyncConnection::Offline);
                retry.due = None;
            }
            SyncStatus::Error { message } => {
                connection.set_if_neq(SyncConnection::Failed { message });
                if retry.due.is_none() {
                    retry.due = Some(time.elapsed().saturating_add(retry_delay(retry.attempt)));
                }
            }
        }
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn restart_failed_sync(
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
    time: Res<Time<Real>>,
    connection: Res<SyncConnection>,
    mut retry: ResMut<SyncRetry>,
    next: Option<ResMut<crate::redraw::NextFrame>>,
) {
    if !matches!(*connection, SyncConnection::Failed { .. }) {
        return;
    }
    let now = time.elapsed();
    if let (Some(due), Some(mut next)) = (retry.due, next) {
        // Wake for the retry even if nothing else happens until then.
        next.within(due.saturating_sub(now));
    }
    if retry.due.is_none_or(|due| now < due) {
        return;
    }
    tracing::info!(attempt = retry.attempt, "restarting failed sync");
    bridge.spawn(client.port().restart_sync(), |(), _world: &mut World| {});
    retry.attempt = retry.attempt.saturating_add(1);
    // Still failed after this restart means the next one waits longer.
    retry.due = Some(now.saturating_add(retry_delay(retry.attempt)));
}
