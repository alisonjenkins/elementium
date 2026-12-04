//! The one place the app chooses between platforms (constitution VI).
//!
//! Every `cfg(target_os)` and `cfg(target_arch)` in this crate lives in this file;
//! `scripts/check-no-platform-cfg.sh` fails the build if one appears elsewhere. The rest of
//! the app calls the cfg-free types and functions here:
//!
//! - [`PlatformBackends`] builds the platform back-ends for the target, each wrapped in
//!   [`Traced`](elementium_platform::Traced), and leaves a field `None` where the target has none. Callers read
//!   capabilities, never the OS.
//! - [`Executor`] runs the futures the Bevy side hands to the async bridge.
//! - [`init_logging`] and [`default_plugins`] set up the log sink and Bevy's plugin set.
//!
//! Back-ends are Linux-only today; every other target gets `None` until its back-end exists.

use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;

use bevy::app::PluginGroupBuilder;
use bevy::prelude::*;
use elementium_platform::{
    AudioDevices, CallMediaBackend, CameraBackend, MaybeSend, ScreenCaptureBackend, SecretStore,
    ShareAudioBackend, VideoDecoderFactory, VideoEncoderFactory,
};
use elementium_types::CorrelationId;

use crate::ui::passphrase::gate::VaultPort;
use crate::ui::startup_error::GpuProbe;

#[cfg(not(target_arch = "wasm32"))]
#[path = "tracing_setup.rs"]
pub mod tracing_setup;
/// The browser build logs to the console, so it has no file subscriber to configure.
#[cfg(target_arch = "wasm32")]
pub mod tracing_setup {}

/// The browser's client lives on the page's one thread; this hands the UI a `Send` handle to it.
#[cfg(target_arch = "wasm32")]
#[path = "web_client.rs"]
mod web_client;

/// The browser's secret store, opened on first use.
#[cfg(target_arch = "wasm32")]
#[path = "web_secrets.rs"]
mod web_secrets;

/// The platform back-ends the app uses, chosen once at startup.
///
/// A `None` field means this target has no such back-end. Each present back-end is wrapped
/// in [`Traced`](elementium_platform::Traced), so every call opens a span carrying the builder's correlation id.
pub struct PlatformBackends {
    pub screen: Option<Box<dyn ScreenCaptureBackend>>,
    pub share_audio: Option<Box<dyn ShareAudioBackend>>,
    pub audio: Option<Box<dyn AudioDevices>>,
    pub camera: Option<Box<dyn CameraBackend>>,
    pub encoders: Option<Box<dyn VideoEncoderFactory>>,
    pub decoders: Option<Box<dyn VideoDecoderFactory>>,
    pub secrets: Option<Box<dyn SecretStore>>,
    pub call_media: Option<Box<dyn CallMediaBackend>>,
    /// Where sound effects play.
    pub sounds: Option<crate::sounds::SoundBackend>,
    /// The prompt's way to create, unlock or forget `secrets`. `None` where the store needs no
    /// prompt, or where the builder supplied the passphrase.
    pub vault: Option<Arc<dyn VaultPort>>,
}

impl PlatformBackends {
    #[must_use]
    pub fn builder() -> PlatformBackendsBuilder {
        PlatformBackendsBuilder::default()
    }
}

/// Settings for [`PlatformBackends`]; building never opens a device, portal or keyring.
#[derive(Default)]
pub struct PlatformBackendsBuilder {
    correlation_id: Option<CorrelationId>,
    secret_passphrase: Option<String>,
}

impl std::fmt::Debug for PlatformBackendsBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlatformBackendsBuilder")
            .field("correlation_id", &self.correlation_id)
            .field(
                "secret_passphrase",
                &self.secret_passphrase.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

impl PlatformBackendsBuilder {
    /// The id every back-end span carries. A fresh one is generated if none is given.
    #[must_use]
    pub fn correlation_id(mut self, id: CorrelationId) -> Self {
        self.correlation_id = Some(id);
        self
    }

    /// The passphrase that unlocks the secret store's encrypted-file fallback. Without it
    /// only Secret Service can open; where that fails too, the store answers a backend error
    /// carrying the keyring's own cause.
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
    use elementium_platform::Traced;
    use elementium_screen::share::PipewireShareAudio;
    use elementium_screen::wayland::WaylandScreenBackend;
    use elementium_screen::x11::X11ScreenBackend;
    use elementium_webrtc::LiveKitCallMedia;

    let screen: Box<dyn ScreenCaptureBackend> = if wayland_session() {
        // The capture is told what a share is sent at, so a monitor far larger than that is
        // shrunk as it is read instead of converted whole and scaled afterwards.
        let (width, height) = crate::call::media_pipeline::SCREEN_MAX_SIZE;
        Box::new(Traced::new(
            WaylandScreenBackend::with_max_useful_size(width, height),
            id.clone(),
        ))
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
        sounds: Some(crate::sounds::SoundBackend(Arc::new(Traced::new(
            elementium_media::sound_effects::CpalSoundOutput::new(),
            id.clone(),
        )))),
        vault: None,
    }
}

/// The browser's devices, screen share and secret store. The browser encodes and decodes
/// media itself, so there are no codec back-ends.
///
/// Decided overnight, review: without a builder passphrase, the passphrase prompt opens the
/// store through `vault` before sign-in. A builder passphrase skips the prompt, which is how
/// a test drives the browser build without typing.
#[cfg(target_arch = "wasm32")]
fn build_backends(id: &CorrelationId, secret_passphrase: Option<String>) -> PlatformBackends {
    use elementium_platform::Traced;
    use elementium_web::devices::{WebAudioDevices, WebCamera};
    use elementium_web::screen::web_screen_backends;

    let database = format!("{}-secrets", elementium_types::product::DATA_DIR_NAME);
    let (screen, share_audio) = web_screen_backends();
    let prompted = secret_passphrase.is_none();
    let secrets = web_secrets::LazyWebSecrets::new(database, secret_passphrase);
    let vault = prompted.then(|| web_secrets::WebVault::start(secrets.clone()));
    PlatformBackends {
        screen: Some(Box::new(Traced::new(screen, id.clone()))),
        share_audio: Some(Box::new(Traced::new(share_audio, id.clone()))),
        audio: Some(Box::new(Traced::new(WebAudioDevices, id.clone()))),
        camera: Some(Box::new(Traced::new(WebCamera, id.clone()))),
        encoders: None,
        decoders: None,
        secrets: Some(Box::new(Traced::new(secrets, id.clone()))),
        call_media: None,
        sounds: None,
        vault,
    }
}

#[cfg(all(not(target_os = "linux"), not(target_arch = "wasm32")))]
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
        sounds: None,
        vault: None,
    }
}

/// The host's network watch, so sync and calls reconnect as soon as the network changes.
///
/// The browser has none: it reports only a coarse online flag, and its own
/// connections are the browser's to recover.
#[cfg(not(target_arch = "wasm32"))]
#[must_use]
pub fn network_watch() -> Option<Box<dyn elementium_platform::NetworkWatch>> {
    Some(Box::new(elementium_network::OsNetworkWatch))
}

/// The browser has no network watch; see the native one.
#[cfg(target_arch = "wasm32")]
#[must_use]
pub fn network_watch() -> Option<Box<dyn elementium_platform::NetworkWatch>> {
    None
}

/// Whether the desktop session is Wayland, from the two variables session managers set.
#[cfg(target_os = "linux")]
pub(crate) fn wayland_session() -> bool {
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
        /// The keyring failed even after retrying, and with no passphrase there is no encrypted
        /// file to fall back to. Not "locked": the keyring may simply not have answered, and
        /// calling that locked hid the real cause from the log.
        #[error(
            "the system keyring could not be opened and no passphrase is set for the encrypted file"
        )]
        KeyringUnavailable(#[source] SecretStoreError),
        #[error("could not open the platform secret store")]
        Open(#[source] SecretStoreError),
    }

    fn get_error(key: &str, error: OpenError) -> SecretGetError {
        SecretGetError::Backend {
            key: key.to_owned(),
            source: backend(error),
        }
    }

    fn set_error(key: &str, error: OpenError) -> SecretSetError {
        SecretSetError::Backend {
            key: key.to_owned(),
            source: backend(error),
        }
    }

    fn delete_error(key: &str, error: OpenError) -> SecretDeleteError {
        SecretDeleteError::Backend {
            key: key.to_owned(),
            source: backend(error),
        }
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
            let store = match self.passphrase.as_deref() {
                Some(passphrase) => {
                    PlatformSecretStore::open_default(passphrase).map_err(OpenError::Open)?
                }
                // Without a passphrase the encrypted file cannot open; the system keyring can.
                None => PlatformSecretStore::open_secret_service().map_err(|error| {
                    tracing::warn!(%error, "Secret Service unavailable and no passphrase for the encrypted file");
                    OpenError::KeyringUnavailable(error)
                })?,
            };
            let store = Arc::new(store);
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
                    Err(error) => Err(get_error(key, error)),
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
                    Err(error) => Err(set_error(key, error)),
                }
            })
        }

        fn delete<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<(), SecretDeleteError>> {
            Box::pin(async move {
                match self.store() {
                    Ok(store) => store.delete(key).await,
                    Err(error) => Err(delete_error(key, error)),
                }
            })
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn chain(error: &dyn std::error::Error) -> String {
            let mut text = error.to_string();
            let mut source = error.source();
            while let Some(cause) = source {
                text.push_str(": ");
                text.push_str(&cause.to_string());
                source = cause.source();
            }
            text
        }

        /// A keyring that failed to open is a backend failure that keeps its cause, not
        /// "locked": calling it locked sent the log reader after the wrong problem.
        #[test]
        fn a_keyring_that_would_not_open_is_reported_with_its_cause() {
            let unavailable = || OpenError::KeyringUnavailable(SecretStoreError::ProbeMismatch);

            let get = get_error("session", unavailable());
            assert!(matches!(get, SecretGetError::Backend { .. }), "{get:?}");
            assert!(
                chain(&get).contains("probe readback mismatch"),
                "{}",
                chain(&get)
            );

            let set = set_error("session", unavailable());
            assert!(matches!(set, SecretSetError::Backend { .. }), "{set:?}");

            let delete = delete_error("session", unavailable());
            assert!(
                matches!(delete, SecretDeleteError::Backend { .. }),
                "{delete:?}"
            );
        }
    }
}

/// Runs the futures the async bridge is given.
///
/// Native builds own a tokio runtime; the browser build has no tokio and runs each future
/// on the page's event loop.
#[derive(Debug)]
pub struct Executor {
    #[cfg(not(target_arch = "wasm32"))]
    runtime: Option<tokio::runtime::Runtime>,
}

impl Executor {
    /// Start the executor.
    ///
    /// # Errors
    /// Returns an error if the operating system refuses the runtime's threads.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn new() -> std::io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .thread_name("elementium-async")
            // One worker per core (tokio's default) is 32 threads on a big desktop, each with
            // its own malloc arena; Matrix sync and call signalling need a few.
            .worker_threads(ASYNC_WORKERS)
            .enable_all()
            .build()?;
        Ok(Self {
            runtime: Some(runtime),
        })
    }

    /// Start the executor.
    ///
    /// # Errors
    /// Never fails in the browser; the signature matches the native one.
    #[cfg(target_arch = "wasm32")]
    #[allow(clippy::unnecessary_wraps)]
    pub const fn new() -> std::io::Result<Self> {
        Ok(Self {})
    }

    /// Run `task` to completion in the background.
    pub fn spawn(&self, task: impl Future<Output = ()> + MaybeSend + 'static) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(runtime) = &self.runtime {
            runtime.spawn(task);
        }
        #[cfg(target_arch = "wasm32")]
        wasm_bindgen_futures::spawn_local(task);
    }
}

/// What a line server answers with: the reply line (without its newline) for a request line.
pub type LineHandler =
    Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = String> + Send>> + Send + Sync>;

/// The longest request line a line server accepts. A longer one closes the connection.
pub const MAX_LINE_BYTES: u64 = 64 * 1024;

impl Executor {
    /// Listen on `addr` and answer every newline-terminated request line with `handler`'s
    /// reply line, one request and one reply at a time per connection. Returns the address
    /// bound, which differs from `addr` when its port is 0.
    ///
    /// # Errors
    /// The address could not be bound, or this target cannot listen (the browser build).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn serve_lines(
        &self,
        addr: SocketAddr,
        handler: LineHandler,
    ) -> std::io::Result<SocketAddr> {
        let runtime = self.runtime.as_ref().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotConnected, "the executor has stopped")
        })?;
        let listener = std::net::TcpListener::bind(addr)?;
        listener.set_nonblocking(true)?;
        let bound = listener.local_addr()?;
        let _enter = runtime.enter();
        let listener = tokio::net::TcpListener::from_std(listener)?;
        runtime.spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((stream, _peer)) => {
                        tokio::spawn(serve_connection(stream, Arc::clone(&handler)));
                    }
                    Err(error) => {
                        tracing::warn!(%error, "line server stopped accepting");
                        return;
                    }
                }
            }
        });
        Ok(bound)
    }

    /// Listen on `addr`.
    ///
    /// # Errors
    /// Always: the browser cannot listen on a socket.
    #[cfg(target_arch = "wasm32")]
    pub fn serve_lines(
        &self,
        addr: SocketAddr,
        handler: LineHandler,
    ) -> std::io::Result<SocketAddr> {
        drop((addr, handler));
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "the browser build cannot listen on a socket",
        ))
    }
}

#[cfg(not(target_arch = "wasm32"))]
async fn serve_connection(stream: tokio::net::TcpStream, handler: LineHandler) {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use zeroize::Zeroize;

    let (read, mut write) = stream.into_split();
    let mut reader = BufReader::new(read);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let read = (&mut reader)
            .take(MAX_LINE_BYTES.saturating_add(1))
            .read_until(b'\n', &mut buf)
            .await;
        let Ok(count) = read else { break };
        let ended = buf.ends_with(b"\n");
        if count == 0 || (!ended && u64::try_from(count).is_ok_and(|n| n > MAX_LINE_BYTES)) {
            break;
        }
        let line = String::from_utf8_lossy(buf.strip_suffix(b"\n").unwrap_or(&buf)).into_owned();
        // The line may carry a password; do not leave it in the reused buffer.
        buf.zeroize();
        let mut reply = handler(line).await;
        reply.push('\n');
        if write.write_all(reply.as_bytes()).await.is_err() {
            break;
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Executor {
    fn drop(&mut self) {
        // Do not block app exit on tasks that are still waiting on the network.
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

/// True when this module was loaded by the browser build's E2EE worker rather than a page.
///
/// The worker reuses the application's wasm module, which runs `main` as it loads.
#[must_use]
#[cfg_attr(
    not(target_arch = "wasm32"),
    allow(
        clippy::missing_const_for_fn,
        reason = "the browser body asks the page"
    )
)]
pub fn in_worker() -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        elementium_web::e2ee_worker::in_worker()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        false
    }
}

/// Ask the system for a GPU adapter, as Bevy's renderer will, before Bevy starts.
///
/// The browser build cannot probe synchronously; it reports [`GpuProbe::Unchecked`].
#[must_use]
#[cfg_attr(
    target_arch = "wasm32",
    allow(
        clippy::missing_const_for_fn,
        reason = "the native body probes the adapter, so only the browser body is const-able"
    )
)]
pub fn probe_gpu() -> GpuProbe {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        bevy::tasks::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .map_or(GpuProbe::NotFound, |adapter| {
                let info = adapter.get_info();
                GpuProbe::Found {
                    adapter_name: info.name,
                    software: info.device_type == wgpu::DeviceType::Cpu,
                }
            })
    }
    #[cfg(target_arch = "wasm32")]
    {
        GpuProbe::Unchecked
    }
}

/// Create a new file that only its owner can read, failing if `path` already exists.
///
/// Unix sets mode 0600 at creation, so the content is never readable by others, not even
/// briefly. Other targets use their default permissions.
///
/// # Errors
/// Returns the operating system's error, for example when the directory is missing.
pub fn create_private_file(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

/// Where "Save diagnostics" writes by default, or `None` where the target has no file system
/// to write to (the browser build downloads instead).
#[must_use]
#[cfg_attr(
    target_arch = "wasm32",
    allow(
        clippy::missing_const_for_fn,
        reason = "the native body reads the data directory, so only the browser body is const-able"
    )
)]
pub fn default_diagnostics_dir() -> Option<std::path::PathBuf> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        dirs::data_dir().map(|dir| {
            dir.join(elementium_types::product::DATA_DIR_NAME)
                .join("diagnostics")
        })
    }
    #[cfg(target_arch = "wasm32")]
    {
        None
    }
}

/// Lines kept for "Save diagnostics" (FR-026).
#[cfg(not(target_arch = "wasm32"))]
const DIAGNOSTICS_LINES: usize = 2_000;

/// The log sink the app installed before Bevy started. Dropping it flushes the log file.
pub struct Logging {
    #[cfg(not(target_arch = "wasm32"))]
    tracing: Option<tracing_setup::Tracing>,
}

// Gives the field-less browser `Logging` drop glue, so main's explicit `drop(logging)` (which
// flushes the native log file) is not a `drop_non_drop` there.
#[cfg(target_arch = "wasm32")]
impl Drop for Logging {
    fn drop(&mut self) {}
}

impl Logging {
    /// The recent redacted log lines, for "Save diagnostics". `None` when the app runs on
    /// Bevy's own logger, which keeps no buffer.
    #[must_use]
    #[cfg_attr(
        target_arch = "wasm32",
        allow(
            clippy::missing_const_for_fn,
            reason = "the native body clones the buffer, so only the browser body is const-able"
        )
    )]
    pub fn diagnostics(&self) -> Option<crate::diagnostics_buffer::DiagnosticsBuffer> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.tracing
                .as_ref()
                .map(|tracing| tracing.diagnostics().clone())
        }
        #[cfg(target_arch = "wasm32")]
        {
            None
        }
    }
}

impl Logging {
    /// The recent calls' diagnostics lines, for "Save diagnostics". Empty when the app runs
    /// on Bevy's own logger, which keeps none.
    #[must_use]
    pub fn call_lines(&self) -> crate::diagnostics_export::CallDiagnosticsLines {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.tracing.as_ref().map_or_else(
                crate::diagnostics_export::CallDiagnosticsLines::default,
                |tracing| tracing.call_lines().clone(),
            )
        }
        #[cfg(target_arch = "wasm32")]
        {
            crate::diagnostics_export::CallDiagnosticsLines::default()
        }
    }
}

/// Install the redacting subscriber before Bevy starts, so nothing logs unredacted.
///
/// If it cannot be set up the app runs with Bevy's own logger, which is a degraded state,
/// not a reason to refuse to start. The browser build always uses Bevy's logger.
#[must_use]
#[cfg_attr(
    target_arch = "wasm32",
    allow(
        clippy::missing_const_for_fn,
        reason = "the native body sets up tracing, so only the browser body is const-able"
    )
)]
pub fn init_logging() -> Logging {
    #[cfg(not(target_arch = "wasm32"))]
    {
        Logging {
            tracing: init_tracing(),
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        Logging {}
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn init_tracing() -> Option<tracing_setup::Tracing> {
    use tracing_setup::{TracingConfig, init};

    let log_path = dirs::data_dir()?
        .join(elementium_types::product::DATA_DIR_NAME)
        .join("logs")
        .join("elementium.log");
    // `RUST_LOG` overrides the default without a rebuild. Bevy's renderer is chatty below warn.
    let filter = std::env::var("RUST_LOG").unwrap_or_else(|_| "info,wgpu=warn,naga=warn".into());
    let config = TracingConfig {
        log_path,
        buffer_capacity: DIAGNOSTICS_LINES,
        filter,
    };
    match init(&config) {
        Ok(tracing) => Some(tracing),
        Err(error) => {
            eprintln!("logging disabled, using Bevy's logger: {error}");
            None
        }
    }
}

/// Bevy's default plugins, without its own logger when [`init_logging`] installed one.
#[must_use]
pub fn default_plugins(logging: &Logging) -> PluginGroupBuilder {
    #[cfg(not(target_arch = "wasm32"))]
    if logging.tracing.is_some() {
        return DefaultPlugins
            .build()
            .set(task_pools())
            .set(desktop_windows())
            .disable::<bevy::log::LogPlugin>()
            .add(emoji_font::EmojiFontPlugin);
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = logging;
        DefaultPlugins
            .build()
            .set(WindowPlugin {
                primary_window: Some(Window {
                    title: "Photon".into(),
                    // Bevy's default canvas is a fixed 1280x720; the page wants it to fill the tab.
                    fit_canvas_to_parent: true,
                    ..default()
                }),
                ..default()
            })
            .add(web_fonts::WebFontsPlugin)
            .add(emoji_font::EmojiFontPlugin)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        DefaultPlugins
            .build()
            .set(task_pools())
            .set(desktop_windows())
            .add(emoji_font::EmojiFontPlugin)
    }
}

/// The desktop's windows: closing the main window quits, even while a screen share is popped
/// out into a window of its own (which Bevy's default would keep running).
#[cfg(not(target_arch = "wasm32"))]
fn desktop_windows() -> WindowPlugin {
    WindowPlugin {
        exit_condition: bevy::window::ExitCondition::OnPrimaryClosed,
        ..default()
    }
}

/// Worker threads of the async runtime.
#[cfg(not(target_arch = "wasm32"))]
const ASYNC_WORKERS: usize = 4;

/// Bevy's task pools. Its default is a thread per core, which suits a game; a chat client that
/// draws only on change needs a few, and each idle thread still costs memory and wake-ups.
#[cfg(not(target_arch = "wasm32"))]
fn task_pools() -> bevy::app::TaskPoolPlugin {
    bevy::app::TaskPoolPlugin {
        task_pool_options: bevy::app::TaskPoolOptions {
            max_total_threads: 4,
            ..default()
        },
    }
}

#[path = "emoji_font.rs"]
mod emoji_font;

/// The browser has no system fonts, so the page ships its own and the app registers them as the
/// sans-serif family that every `FontSource::sans_serif()` in the UI resolves to.
///
/// `just web-build` puts the files under `assets/fonts/`, next to the page. Latin comes first so
/// accents come from Noto Sans; Noto Sans CJK JP follows for kana and Han.
#[cfg(target_arch = "wasm32")]
mod web_fonts {
    use bevy::prelude::*;
    use bevy::text::{Font, FontCx, GenericFontFamily};

    /// File name under `assets/fonts/` and the family name inside it, in fallback order.
    const SHIPPED: [(&str, &str); 2] = [
        ("NotoSans-Regular.subset.ttf", "Noto Sans"),
        ("NotoSansCJKjp-Regular.subset.otf", "Noto Sans CJK JP"),
    ];

    /// Colour emoji, loaded with the rest but not waited for: at ~10 MB it lands after the text
    /// fonts, and `emoji_font` points the emoji generic at it once it has.
    const EMOJI: &str = "NotoColorEmoji.ttf";

    /// Holds the handles for good: dropping one unloads its font and clears the collection.
    #[derive(Resource)]
    struct Shipped {
        _keep_alive: Vec<Handle<Font>>,
    }

    pub struct WebFontsPlugin;

    impl Plugin for WebFontsPlugin {
        fn build(&self, app: &mut App) {
            app.add_systems(Startup, load)
                .add_systems(Update, set_generic);
        }
    }

    #[allow(
        clippy::needless_pass_by_value,
        reason = "Bevy system parameters are taken by value"
    )]
    fn load(mut commands: Commands, assets: Res<AssetServer>) {
        let handles = SHIPPED
            .iter()
            .map(|(file, _)| *file)
            .chain(std::iter::once(EMOJI))
            .map(|file| assets.load(format!("fonts/{file}")))
            .collect();
        commands.insert_resource(Shipped {
            _keep_alive: handles,
        });
    }

    /// Bevy registers a loaded font with the collection a frame later, so keep asking until both
    /// families are there, then point the sans-serif generic at them and stop.
    fn set_generic(
        mut done: Local<bool>,
        mut font_cx: ResMut<FontCx>,
        mut fonts: Query<&mut TextFont>,
    ) {
        if *done {
            return;
        }
        let ids: Vec<_> = SHIPPED
            .iter()
            .filter_map(|(_, family)| font_cx.collection.family_id(family))
            .collect();
        if ids.len() < SHIPPED.len() {
            return;
        }
        font_cx
            .collection
            .set_generic_families(GenericFontFamily::SansSerif.into(), ids.into_iter());
        super::emoji_font::relayout_all_text(&mut fonts);
        tracing::info!("shipped fonts set as sans-serif");
        *done = true;
    }
}

/// The real Matrix client: the UI's handle, and on the browser the call builder that shares its
/// thread.
pub struct RealClient {
    pub handle: crate::client_bridge::ClientHandle,
    /// The browser's calls run on the client's own thread, so they come from the same client.
    #[cfg(target_arch = "wasm32")]
    pub calls: crate::call::web::WebCallBuilder,
}

/// The real Matrix client over this target's secret store.
///
/// The browser's client is not `Send`, which Bevy's resources require, so there it stays on
/// the page's thread and the handle talks to it over a channel (`web_client.rs`).
///
/// # Errors
/// [`SetupError`] when the target lacks a secret store or data directory.
pub fn real_client(
    secrets: Option<Box<dyn SecretStore>>,
) -> Result<RealClient, crate::assembly::SetupError> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        crate::assembly::real_port(secrets).map(|port| RealClient {
            handle: crate::client_bridge::ClientHandle::new(std::sync::Arc::new(port)),
        })
    }
    #[cfg(target_arch = "wasm32")]
    {
        crate::assembly::real_port(secrets).map(|port| {
            let port = web_client::WebClientPort::start(port);
            let calls = port.call_builder();
            RealClient {
                handle: crate::client_bridge::ClientHandle::new(std::sync::Arc::new(port)),
                calls,
            }
        })
    }
}

/// A command that shows a message dialog, as data so the choice can be tested.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialogCommand {
    pub program: &'static str,
    pub args: Vec<String>,
}

/// The commands to try, in order, to show `title` and `body` in a dialog window. Empty where
/// this target has none, which leaves the terminal and the log as the only places to say it.
#[must_use]
#[cfg_attr(
    target_arch = "wasm32",
    allow(
        clippy::missing_const_for_fn,
        reason = "the Linux body allocates, so only the other bodies are const-able"
    )
)]
pub fn dialog_commands(title: &str, body: &str) -> Vec<DialogCommand> {
    #[cfg(target_os = "linux")]
    {
        // Each tool gets the text as separate arguments, never through a shell.
        vec![
            DialogCommand {
                program: "zenity",
                args: vec![
                    "--error".to_owned(),
                    "--no-markup".to_owned(),
                    "--title".to_owned(),
                    title.to_owned(),
                    "--text".to_owned(),
                    body.to_owned(),
                ],
            },
            DialogCommand {
                program: "kdialog",
                args: vec![
                    "--title".to_owned(),
                    title.to_owned(),
                    "--error".to_owned(),
                    body.to_owned(),
                ],
            },
        ]
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (title, body);
        Vec::new()
    }
}

/// Tell the user why the app cannot start, in a window if the system has a way to show one.
///
/// Without a GPU adapter Bevy cannot draw anything, so a dialog from the system is the only
/// window the user can get. Returns whether a dialog was shown; the caller prints to the
/// terminal regardless.
#[must_use]
#[cfg_attr(
    target_arch = "wasm32",
    allow(
        clippy::missing_const_for_fn,
        reason = "the native body spawns the dialog tool, so only the browser body is const-able"
    )
)]
pub fn show_startup_dialog(title: &str, body: &str) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    for command in dialog_commands(title, body) {
        match std::process::Command::new(command.program)
            .args(&command.args)
            .status()
        {
            Ok(_) => return true,
            Err(source) => {
                tracing::debug!(program = command.program, %source, "dialog tool not usable");
            }
        }
    }
    #[cfg(target_arch = "wasm32")]
    let _ = (title, body);
    false
}

/// Which key is "Ctrl" in the app's shortcuts: Command on Apple systems, Control elsewhere.
///
/// The browser build reads Control even on a Mac for now; telling a Mac browser apart needs the
/// page's user agent.
#[must_use]
pub const fn modifier_style() -> crate::ui::keymap::ModifierStyle {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    let style = crate::ui::keymap::ModifierStyle::Mac;
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    let style = crate::ui::keymap::ModifierStyle::Pc;
    style
}

/// Open `url` in the user's web browser and return without waiting for them.
///
/// # Errors
/// The operating system's error when no opener exists or it fails; targets without one report
/// [`std::io::ErrorKind::Unsupported`].
pub fn open_in_browser(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    let opener = Some("xdg-open");
    #[cfg(target_os = "macos")]
    let opener = Some("open");
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let opener: Option<&str> = None;
    let Some(program) = opener else {
        return Err(std::io::Error::from(std::io::ErrorKind::Unsupported));
    };
    // The URL is one argument, never a shell string.
    let status = std::process::Command::new(program).arg(url).status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "{program} exited with {status}"
        )))
    }
}

/// Where the client keeps its local store, or `None` where the target gives no data directory.
#[must_use]
pub fn default_store_location() -> Option<elementium_client::StoreLocation> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        dirs::data_dir().map(|dir| {
            dir.join(elementium_types::product::DATA_DIR_NAME)
                .join("store")
        })
    }
    #[cfg(target_arch = "wasm32")]
    {
        Some(elementium_types::product::DATA_DIR_NAME.to_owned())
    }
}

/// Where the signed-in account's non-secret metadata is kept: a file natively, a
/// `localStorage` key of the same name in the browser.
#[must_use]
#[cfg_attr(
    target_arch = "wasm32",
    allow(
        clippy::missing_const_for_fn,
        reason = "the native body reads the data directory, so only the browser body is const-able"
    )
)]
pub fn default_session_meta_path() -> Option<std::path::PathBuf> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        dirs::data_dir().map(|dir| {
            dir.join(elementium_types::product::DATA_DIR_NAME)
                .join("session.json")
        })
    }
    #[cfg(target_arch = "wasm32")]
    {
        Some(std::path::PathBuf::from(format!(
            "{}/session.json",
            elementium_types::product::DATA_DIR_NAME
        )))
    }
}

/// Where the chat's panel sizes are kept, beside the session metadata.
///
/// A file natively and a `localStorage` key of the same name in the browser. Read and written with
/// [`read_session_meta`] and [`write_session_meta`].
#[must_use]
pub fn default_panel_prefs_path() -> Option<std::path::PathBuf> {
    default_session_meta_path().map(|path| path.with_file_name("panels.json"))
}

/// Where the settings screen's choices are kept: one `settings-<key>.json` each, beside the
/// session metadata ([`crate::settings::store`]).
#[must_use]
pub fn default_settings_dir() -> Option<std::path::PathBuf> {
    default_session_meta_path().and_then(|path| path.parent().map(std::path::Path::to_path_buf))
}

/// Where the emoji picker keeps the recently used emoji, beside the panel sizes.
#[must_use]
pub fn default_recent_emoji_path() -> Option<std::path::PathBuf> {
    default_session_meta_path().map(|path| path.with_file_name("recent_emoji.json"))
}

/// Waits `duration` on this target's timer: tokio natively, `setTimeout` in the browser.
pub async fn sleep(duration: std::time::Duration) {
    #[cfg(not(target_arch = "wasm32"))]
    tokio::time::sleep(duration).await;
    #[cfg(target_arch = "wasm32")]
    elementium_web::time::sleep_ms(u32::try_from(duration.as_millis()).unwrap_or(u32::MAX)).await;
}

/// Milliseconds since the Unix epoch. `SystemTime::now` panics in the browser.
#[must_use]
pub fn unix_now_ms() -> u64 {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| {
                u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
            })
    }
    #[cfg(target_arch = "wasm32")]
    {
        whole_ms(elementium_web::time::unix_ms())
    }
}

/// The clock a call's key exchange stamps rotations with and waits on.
#[must_use]
pub fn call_clock() -> Arc<dyn crate::call::keys::KeyClock> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        Arc::new(crate::call::keys::TokioClock::new())
    }
    #[cfg(target_arch = "wasm32")]
    {
        Arc::new(BrowserClock)
    }
}

/// [`crate::call::keys::KeyClock`] over `performance.now()` and `setTimeout`.
#[cfg(target_arch = "wasm32")]
#[derive(Debug, Clone, Copy)]
struct BrowserClock;

#[cfg(target_arch = "wasm32")]
impl crate::call::keys::KeyClock for BrowserClock {
    fn now_ms(&self) -> u64 {
        whole_ms(elementium_web::time::monotonic_ms())
    }

    fn sleep(&self, ms: u64) -> elementium_platform::BoxFuture<'static, ()> {
        Box::pin(sleep(std::time::Duration::from_millis(ms)))
    }
}

/// A JavaScript millisecond count as whole milliseconds; negative or NaN reads as 0.
#[cfg(target_arch = "wasm32")]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::as_conversions,
    reason = "a saturating float-to-int cast is the intent; milliseconds fit u64 for ages"
)]
const fn whole_ms(ms: f64) -> u64 {
    ms as u64
}

/// The saved session metadata at `path`, or `None` when nothing was saved.
///
/// # Errors
/// The read error when the saved bytes exist but cannot be read.
pub fn read_session_meta(path: &std::path::Path) -> std::io::Result<Option<Vec<u8>>> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        match std::fs::read(path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        local_storage()?
            .get_item(&path.to_string_lossy())
            .map(|value| value.map(String::into_bytes))
            .map_err(|error| js_error("read", &error))
    }
}

/// Save `bytes` as the session metadata at `path`, replacing what was there.
///
/// # Errors
/// The write error when the bytes cannot be stored.
pub fn write_session_meta(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // Write beside the file and rename over it, so a crash never leaves half a file.
        let mut temporary = path.to_path_buf().into_os_string();
        temporary.push(".tmp");
        let temporary = std::path::PathBuf::from(temporary);
        std::fs::write(&temporary, bytes)?;
        std::fs::rename(&temporary, path)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let text = std::str::from_utf8(bytes)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        local_storage()?
            .set_item(&path.to_string_lossy(), text)
            .map_err(|error| js_error("write", &error))
    }
}

/// Forget the session metadata at `path`. Succeeds when there is none.
///
/// # Errors
/// The removal error when saved bytes exist and cannot be removed.
pub fn remove_session_meta(path: &std::path::Path) -> std::io::Result<()> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        match std::fs::remove_file(path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        local_storage()?
            .remove_item(&path.to_string_lossy())
            .map_err(|error| js_error("remove", &error))
    }
}

#[cfg(target_arch = "wasm32")]
fn local_storage() -> std::io::Result<web_sys::Storage> {
    web_sys::window()
        .and_then(|window| window.local_storage().ok().flatten())
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "this page has no localStorage",
            )
        })
}

#[cfg(target_arch = "wasm32")]
fn js_error(operation: &str, error: &web_sys::wasm_bindgen::JsValue) -> std::io::Error {
    std::io::Error::other(format!("localStorage {operation} failed: {error:?}"))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::{dialog_commands, is_wayland_session};

    #[test]
    #[allow(clippy::expect_used)]
    fn the_dialog_shows_the_title_and_the_whole_explanation_without_a_shell() {
        let commands = dialog_commands("Title here", "line one\nline two");
        let first = commands.first().expect("a dialog tool is tried first");
        assert_eq!(first.program, "zenity");
        assert!(first.args.iter().any(|arg| arg == "Title here"));
        assert!(first.args.iter().any(|arg| arg.contains("line two")));
        let programs: Vec<_> = commands.iter().map(|c| c.program).collect();
        assert_eq!(programs, ["zenity", "kdialog"]);
    }

    #[test]
    fn a_wayland_session_is_named_by_either_variable() {
        assert!(is_wayland_session("wayland", ""));
        assert!(is_wayland_session("", "wayland-0"));
        assert!(!is_wayland_session("x11", ""));
    }
}
