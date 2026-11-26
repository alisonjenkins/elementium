//! The one place the app chooses between platforms (constitution VI).
//!
//! Every `cfg(target_os)` and `cfg(target_arch)` in this crate belongs in this file;
//! `scripts/check-no-platform-cfg.sh` fails if one appears elsewhere.
//!
//! [`PlatformBackends`] builds the platform back-ends for the target, each wrapped in
//! [`Traced`], and leaves a field `None` where the target has none. Callers read
//! capabilities, never the OS.
//!
//! Back-ends are Linux-only today; every other target gets `None` until its back-end exists.

use elementium_platform::{
    AudioDevices, CallMediaBackend, CameraBackend, ScreenCaptureBackend, SecretStore,
    ShareAudioBackend, Traced, VideoDecoderFactory, VideoEncoderFactory,
};
use elementium_types::CorrelationId;

/// The platform back-ends the app uses, chosen once at startup.
///
/// A `None` field means this target has no such back-end. Each present back-end is wrapped
/// in [`Traced`], so every call opens a span carrying the builder's correlation id.
pub struct PlatformBackends {
    pub screen: Option<Box<dyn ScreenCaptureBackend>>,
    pub share_audio: Option<Box<dyn ShareAudioBackend>>,
    pub audio: Option<Box<dyn AudioDevices>>,
    pub camera: Option<Box<dyn CameraBackend>>,
    pub encoders: Option<Box<dyn VideoEncoderFactory>>,
    pub decoders: Option<Box<dyn VideoDecoderFactory>>,
    pub secrets: Option<Box<dyn SecretStore>>,
    pub call_media: Option<Box<dyn CallMediaBackend>>,
}

impl PlatformBackends {
    #[must_use]
    pub fn builder() -> PlatformBackendsBuilder {
        PlatformBackendsBuilder::default()
    }
}

/// Settings for [`PlatformBackends`]; building never opens a device, portal or keyring.
#[derive(Debug, Default)]
pub struct PlatformBackendsBuilder {
    correlation_id: Option<CorrelationId>,
    secret_passphrase: Option<String>,
}

impl PlatformBackendsBuilder {
    /// The id every back-end span carries. A fresh one is generated if none is given.
    #[must_use]
    pub fn correlation_id(mut self, id: CorrelationId) -> Self {
        self.correlation_id = Some(id);
        self
    }

    /// The passphrase that unlocks the secret store's encrypted-file fallback. Without it
    /// the store answers `Locked` rather than opening.
    #[must_use]
    pub fn secret_passphrase(mut self, passphrase: String) -> Self {
        self.secret_passphrase = Some(passphrase);
        self
    }

    #[must_use]
    pub fn build(self) -> PlatformBackends {
        let id = self.correlation_id.unwrap_or_default();
        build_backends(&id, self.secret_passphrase)
    }
}

#[cfg(target_os = "linux")]
fn build_backends(id: &CorrelationId, secret_passphrase: Option<String>) -> PlatformBackends {
    use elementium_codec::CodecFactory;
    use elementium_media::camera::PipewireCameraBackend;
    use elementium_media::device_enumeration::CpalAudioDevices;
    use elementium_screen::share::PipewireShareAudio;
    use elementium_screen::wayland::WaylandScreenBackend;
    use elementium_screen::x11::X11ScreenBackend;
    use elementium_webrtc::LiveKitCallMedia;

    let screen: Box<dyn ScreenCaptureBackend> = if wayland_session() {
        Box::new(Traced::new(WaylandScreenBackend::default(), id.clone()))
    } else {
        Box::new(Traced::new(X11ScreenBackend, id.clone()))
    };
    PlatformBackends {
        screen: Some(screen),
        share_audio: Some(Box::new(Traced::new(PipewireShareAudio::new(), id.clone()))),
        audio: Some(Box::new(Traced::new(CpalAudioDevices, id.clone()))),
        camera: Some(Box::new(Traced::new(PipewireCameraBackend, id.clone()))),
        encoders: Some(Box::new(Traced::new(CodecFactory::new(), id.clone()))),
        decoders: Some(Box::new(Traced::new(CodecFactory::new(), id.clone()))),
        secrets: Some(Box::new(Traced::new(
            lazy_secrets::LazySecretStore::new(secret_passphrase),
            id.clone(),
        ))),
        call_media: Some(Box::new(Traced::new(
            LiveKitCallMedia::default(),
            id.clone(),
        ))),
    }
}

#[cfg(not(target_os = "linux"))]
fn build_backends(_id: &CorrelationId, _secret_passphrase: Option<String>) -> PlatformBackends {
    PlatformBackends {
        screen: None,
        share_audio: None,
        audio: None,
        camera: None,
        encoders: None,
        decoders: None,
        secrets: None,
        call_media: None,
    }
}

/// Whether the desktop session is Wayland, from the two variables session managers set.
#[cfg(target_os = "linux")]
fn wayland_session() -> bool {
    let session_type = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
    let display = std::env::var("WAYLAND_DISPLAY").unwrap_or_default();
    is_wayland_session(&session_type, &display)
}

#[cfg(target_os = "linux")]
fn is_wayland_session(session_type: &str, wayland_display: &str) -> bool {
    session_type == "wayland" || !wayland_display.is_empty()
}

/// A secret store that opens the keyring (or the encrypted file) on first use, not at build.
#[cfg(target_os = "linux")]
mod lazy_secrets {
    use std::sync::{Arc, Mutex, PoisonError};

    use elementium_keyring::PlatformSecretStore;
    use elementium_keyring::error::SecretStoreError;
    use elementium_platform::{
        BoxError, BoxFuture, SecretStore,
        secret::{
            SecretDeleteError, SecretGetError, SecretSetError, SecretStoreCaps, SecretStoreKind,
            SecretValue,
        },
    };

    /// Why the store could not be opened.
    #[derive(Debug, thiserror::Error)]
    enum OpenError {
        #[error("no passphrase was configured for the secret store")]
        NoPassphrase,
        #[error("could not open the platform secret store")]
        Open(#[source] SecretStoreError),
    }

    pub struct LazySecretStore {
        passphrase: Option<String>,
        opened: Mutex<Option<Arc<PlatformSecretStore>>>,
    }

    impl LazySecretStore {
        pub const fn new(passphrase: Option<String>) -> Self {
            Self {
                passphrase,
                opened: Mutex::new(None),
            }
        }

        /// The open store, opening it now if this is the first use. A failed open is not
        /// remembered, so the next call tries again.
        // The lock is held across the open on purpose: two first calls must not both open the
        // keyring.
        #[allow(clippy::significant_drop_tightening)]
        fn store(&self) -> Result<Arc<PlatformSecretStore>, OpenError> {
            let mut slot = self.opened.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(store) = slot.as_ref() {
                return Ok(Arc::clone(store));
            }
            let passphrase = self.passphrase.as_deref().ok_or(OpenError::NoPassphrase)?;
            let store =
                Arc::new(PlatformSecretStore::open_default(passphrase).map_err(OpenError::Open)?);
            *slot = Some(Arc::clone(&store));
            Ok(store)
        }

        fn opened(&self) -> Option<Arc<PlatformSecretStore>> {
            self.opened
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }
    }

    fn backend(error: OpenError) -> BoxError {
        Box::new(error)
    }

    impl SecretStore for LazySecretStore {
        fn capabilities(&self) -> SecretStoreCaps {
            SecretStoreCaps { persistent: true }
        }

        /// The open store's kind; before the first use, the preferred one (Secret Service),
        /// because finding out would open the keyring.
        fn kind(&self) -> SecretStoreKind {
            self.opened()
                .map_or(SecretStoreKind::SecretService, |store| store.kind())
        }

        fn get<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<SecretValue, SecretGetError>> {
            Box::pin(async move {
                match self.store() {
                    Ok(store) => store.get(key).await,
                    Err(OpenError::NoPassphrase) => Err(SecretGetError::Locked),
                    Err(error) => Err(SecretGetError::Backend {
                        key: key.to_owned(),
                        source: backend(error),
                    }),
                }
            })
        }

        fn set<'a>(
            &'a self,
            key: &'a str,
            value: SecretValue,
        ) -> BoxFuture<'a, Result<(), SecretSetError>> {
            Box::pin(async move {
                match self.store() {
                    Ok(store) => store.set(key, value).await,
                    Err(OpenError::NoPassphrase) => Err(SecretSetError::Locked),
                    Err(error) => Err(SecretSetError::Backend {
                        key: key.to_owned(),
                        source: backend(error),
                    }),
                }
            })
        }

        fn delete<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<(), SecretDeleteError>> {
            Box::pin(async move {
                match self.store() {
                    Ok(store) => store.delete(key).await,
                    Err(OpenError::NoPassphrase) => Err(SecretDeleteError::Locked),
                    Err(error) => Err(SecretDeleteError::Backend {
                        key: key.to_owned(),
                        source: backend(error),
                    }),
                }
            })
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::is_wayland_session;

    #[test]
    fn a_wayland_session_is_named_by_either_variable() {
        assert!(is_wayland_session("wayland", ""));
        assert!(is_wayland_session("", "wayland-0"));
        assert!(!is_wayland_session("x11", ""));
    }
}
