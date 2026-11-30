//! Reconnecting when the host's network changes.
//!
//! Wi-Fi dropping or coming back, or a VPN going up or down, leaves the sync request and the
//! call's SFU connection on a network that is gone. They say nothing: a long poll or a socket
//! on a dead route only fails when a timeout runs out, which for a call meant half a minute
//! of silence and then no retry at all. The platform's [`NetworkWatch`] says when the network
//! changed; once it has settled for [`SETTLE`], sync starts again over the new network and
//! the call is told, which reconnects it (see `CallEvent::NetworkChanged`).
//!
//! Event driven: nothing runs until the watch reports a change and wakes the UI.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use bevy::prelude::*;
use elementium_platform::{BoxAny, NetworkWatch};

use crate::call::controls::CallControlRequest;
use crate::client_bridge::{AuthState, BridgeSet, ClientHandle};
use crate::runtime::AsyncBridge;

/// How long the network must stay unchanged before the app acts.
///
/// A switch arrives as a burst
/// (an address goes, a route moves, the new address comes); reconnecting halfway through
/// would only have to be done again.
pub const SETTLE: Duration = Duration::from_secs(1);

/// Watches the platform's network and reconnects sync and the call after a change.
///
/// Without a watch (a platform that has none, or one the OS refused) it does nothing, and recovery is
/// left to timeouts.
///
/// Not a [`Plugin`]: a plugin must be `Send + Sync`, and the browser's watch is neither, so
/// the watch is handed straight to the app instead of being held by a plugin.
pub struct NetworkPlugin;

impl NetworkPlugin {
    /// Adds the reconnect logic to `app` and starts `watch`, if there is one.
    pub fn install(app: &mut App, watch: Option<Box<dyn NetworkWatch>>) {
        let changes = NetworkChanges::default();
        if let Some(watch) = watch {
            match watch.watch(changes.sink()) {
                Ok(guard) => {
                    tracing::info!("watching the network for changes");
                    app.insert_non_send(WatchGuard(guard));
                }
                Err(error) => tracing::warn!(
                    %error,
                    cause = ?std::error::Error::source(&error),
                    "cannot watch the network; reconnecting after a change waits for timeouts"
                ),
            }
        }
        app.insert_resource(changes)
            .add_message::<CallControlRequest>()
            .add_systems(Update, react_to_network_change.after(BridgeSet));
    }
}

/// Network changes heard and not yet acted on.
#[derive(Resource, Debug, Default)]
pub struct NetworkChanges {
    /// Bumped by the watch, from its own thread, on each change.
    heard: Arc<AtomicU64>,
    /// The count already seen by [`react_to_network_change`].
    seen: u64,
    /// When the app acts, on the real clock, if the network stays put until then.
    due: Option<Duration>,
    /// How many times the app has acted, for tests and the log.
    pub acted: u64,
}

impl NetworkChanges {
    /// What a watch calls on a change: count it and wake the UI to look.
    #[must_use]
    pub fn sink(&self) -> elementium_platform::NetworkChangeSink {
        let heard = Arc::clone(&self.heard);
        Arc::new(move || {
            heard.fetch_add(1, Ordering::AcqRel);
            elementium_platform::ui_wake::request();
        })
    }
}

/// Keeps the watch alive for as long as the app runs.
///
/// Not `Send` on the browser, so kept as a non-send resource.
struct WatchGuard(#[allow(dead_code, reason = "held only to keep the watch running")] BoxAny);

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn react_to_network_change(
    time: Res<Time<Real>>,
    mut changes: ResMut<NetworkChanges>,
    auth: Option<Res<AuthState>>,
    client: Option<Res<ClientHandle>>,
    bridge: Option<Res<AsyncBridge>>,
    mut calls: MessageWriter<CallControlRequest>,
    next: Option<ResMut<crate::redraw::NextFrame>>,
) {
    let now = time.elapsed();
    let heard = changes.heard.load(Ordering::Acquire);
    if heard != changes.seen {
        changes.seen = heard;
        changes.due = Some(now.saturating_add(SETTLE));
    }
    let Some(due) = changes.due else {
        return;
    };
    if now < due {
        if let Some(mut next) = next {
            // Wake to act even if nothing else happens until then.
            next.within(due.saturating_sub(now));
        }
        return;
    }
    changes.due = None;
    changes.acted = changes.acted.saturating_add(1);
    let signed_in = auth.is_some_and(|auth| matches!(*auth, AuthState::SignedIn(_)));
    tracing::info!(
        signed_in,
        "the network settled after a change; reconnecting"
    );
    if signed_in && let (Some(client), Some(bridge)) = (client, bridge) {
        bridge.spawn(client.port().restart_sync(), |(), _world: &mut World| {});
    }
    // Reaches the call only while there is one; otherwise it is dropped.
    calls.write(CallControlRequest::NetworkChanged);
}
