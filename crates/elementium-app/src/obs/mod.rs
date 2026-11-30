//! Sharing what OBS makes (spec 012): OBS streams over WHIP to an endpoint on this machine,
//! and the call carries its H.264 and Opus as the screen share and its audio, unchanged.
//!
//! [`ObsWhipShared`] holds what the user chose (on or off, the port, the stream key) where both
//! the settings page and the call can reach it: the page writes it, and the provider reads it
//! each time a share is asked for, so a change applies to the next share without a restart.
//! The provider (`provider`) is native only, Linux for now: a browser page cannot listen on a
//! port.

#[cfg(target_os = "linux")]
pub mod provider;

use std::sync::{Arc, Mutex, PoisonError};

use bevy::prelude::*;

/// The port OBS is told to stream to unless the user picks another.
pub const DEFAULT_PORT: u16 = 8189;

/// The secret OBS presents as its bearer token. `Debug` never shows it.
#[derive(Clone, PartialEq, Eq)]
pub struct StreamKey(String);

impl StreamKey {
    /// Wrap a key the caller generated and keeps in the secret store.
    #[must_use]
    pub const fn from_secret(secret: String) -> Self {
        Self(secret)
    }

    /// The key itself, to give the endpoint or show the user to copy.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for StreamKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StreamKey(<redacted>)")
    }
}

/// What the user chose for sharing from OBS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObsWhipConfig {
    /// On by default; the user can turn it off.
    pub enabled: bool,
    /// The loopback port the endpoint listens on while a share waits or runs.
    pub port: u16,
    /// `None` until the settings page has made one.
    pub key: Option<StreamKey>,
}

impl Default for ObsWhipConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            port: DEFAULT_PORT,
            key: None,
        }
    }
}

/// [`ObsWhipConfig`], shared between the settings page and the calls that read it.
#[derive(Resource, Debug, Clone, Default)]
pub struct ObsWhipShared(Arc<Mutex<ObsWhipConfig>>);

impl ObsWhipShared {
    /// The config as it is now.
    #[must_use]
    pub fn get(&self) -> ObsWhipConfig {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Replace the config; the next share asked for uses it.
    pub fn set(&self, config: ObsWhipConfig) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = config;
    }
}

#[cfg(test)]
mod tests {
    use super::{ObsWhipConfig, ObsWhipShared, StreamKey};

    #[test]
    fn on_by_default_on_the_default_port_with_no_key() {
        let config = ObsWhipConfig::default();
        assert!(config.enabled);
        assert_eq!(config.port, 8189);
        assert_eq!(config.key, None);
    }

    #[test]
    fn a_change_is_seen_by_every_holder() {
        let page = ObsWhipShared::default();
        let call = page.clone();
        page.set(ObsWhipConfig {
            enabled: false,
            ..ObsWhipConfig::default()
        });
        assert!(!call.get().enabled);
    }

    #[test]
    fn the_key_never_reaches_debug_output() {
        let config = ObsWhipConfig {
            key: Some(StreamKey::from_secret("hunter2-secret".to_owned())),
            ..ObsWhipConfig::default()
        };
        assert!(!format!("{config:?}").contains("hunter2"));
    }
}
