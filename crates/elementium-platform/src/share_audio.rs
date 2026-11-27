//! Capture the audio that goes with a screen share.

use crate::capture::{AudioFrameSink, CaptureHandle};
use crate::screen::ShareSource;
use crate::{BoxError, BoxFuture, MaybeSend, MaybeSync};

/// What audio this implementation can capture alongside a share.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ShareAudioCaps {
    /// Audio of the shared application only.
    pub application: bool,
    /// Everything the desktop plays, minus Elementium's own output.
    pub system_mix: bool,
}

/// What a share would carry, decided before anything is published (FR-020).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioScope {
    /// Only this application's audio.
    Application {
        /// What the user is told is shared.
        name: String,
        /// The backend's key for one stream of that application, when it has several (one per
        /// browser tab, say). `None`: the backend picks by `name`.
        stream: Option<String>,
    },
    /// The whole desktop mix.
    SystemMix,
    /// The share carries no audio. Starting capture with this scope is refused.
    NoAudio,
}

/// Share audio did not start.
#[derive(Debug, thiserror::Error)]
pub enum ShareAudioError {
    #[error("the user cancelled the audio capture prompt")]
    Cancelled,
    #[error("the platform denied audio capture permission")]
    PermissionDenied,
    #[error("this platform cannot capture audio with scope {scope:?}")]
    ScopeUnavailable { scope: AudioScope },
    #[error("the audio capture backend failed")]
    Backend {
        #[source]
        source: BoxError,
    },
}

/// Audio capture for a share. Implementations must exclude Elementium's own playback from
/// the capture, or the far end hears itself.
pub trait ShareAudioBackend: MaybeSend + MaybeSync {
    fn capabilities(&self) -> ShareAudioCaps;

    /// The scope sharing `source` would carry. Asked before anything is published.
    fn scope_for(&self, source: &ShareSource) -> AudioScope;

    /// The scopes the user may switch the share of `source` to while it runs, besides
    /// [`AudioScope::NoAudio`], which is always offered. Each must pass the caps check, and
    /// none may carry Elementium's own playback. Empty when there is nothing to choose.
    fn choices(&self, _source: &ShareSource) -> Vec<AudioScope> {
        Vec::new()
    }

    /// Start delivering audio of `scope` to `sink`.
    ///
    /// # Errors
    ///
    /// [`ShareAudioError`], with `Cancelled` and `PermissionDenied` for refusals and
    /// `ScopeUnavailable` when the platform cannot capture that scope.
    fn start(
        &self,
        scope: AudioScope,
        sink: AudioFrameSink,
    ) -> BoxFuture<'_, Result<CaptureHandle, ShareAudioError>>;
}
