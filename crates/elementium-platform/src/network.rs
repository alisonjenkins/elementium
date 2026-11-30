//! Watching the host's network for changes that break open connections.
//!
//! Wi-Fi dropping, a different access point or a VPN coming up gives the host new addresses,
//! and connections opened on the old ones go quiet without ever closing: a long poll or a
//! WebSocket can sit on a dead socket for minutes. The app reconnects as soon as it hears of
//! such a change instead of waiting for every timeout. Each platform tells it through a
//! [`NetworkWatch`]; a platform with none leaves the app to its timeouts.

use crate::BoxAny;

/// Why watching could not start.
#[derive(Debug, thiserror::Error)]
pub enum NetworkWatchError {
    /// The platform refused the watch (for example, no route socket in a sandbox).
    #[error("could not watch the network for changes")]
    Unavailable(#[source] crate::BoxError),
}

/// Called after each change. May run on any thread, so it must only hand the news on.
pub type NetworkChangeSink = std::sync::Arc<dyn Fn() + Send + Sync>;

/// Tells the app when the host's network changed in a way that can break connections.
///
/// That is an address that carries traffic coming or going. Changes nobody's traffic uses
/// (container bridges, loopback, link-local addresses) are not reported.
pub trait NetworkWatch: crate::MaybeSend + crate::MaybeSync {
    /// Starts watching and calls `on_change` after each change. Watching stops when the
    /// returned guard is dropped. The state when watching starts is not a change.
    ///
    /// # Errors
    /// [`NetworkWatchError::Unavailable`] when the platform refuses the watch.
    fn watch(&self, on_change: NetworkChangeSink) -> Result<BoxAny, NetworkWatchError>;
}
