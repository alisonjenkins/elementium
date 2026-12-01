//! Publishing the audio that goes with a share (T124, FR-020).
//!
//! Share audio is a track of its own beside the microphone. Two rules shape it:
//!
//! - It starts only from what the indicator is showing. [`start`] reads the scope off
//!   [`ShareIndicatorState`] and refuses while nothing is shown, so the user was told what the
//!   share carries before a sample is captured. A fall-back from application audio to the desktop
//!   mix is therefore the caller's to make: build a new indicator, show it, then start.
//! - It never captures the app's own call audio, or the far end hears itself. Excluding it is
//!   the backend's job (`ShareAudioBackend`: the application scope names one application, and
//!   `system_mix` is documented as the mix minus Elementium's own output). The app refuses a
//!   scope the backend's caps do not list, so a platform that cannot exclude our output never
//!   offers `system_mix` and never gets asked for it.

use elementium_platform::call_media::{AudioTrackSource, TrackId, TrackKind, TransportStats};
use elementium_platform::{
    AudioFrameSink, AudioScope, CaptureHandle, CaptureStopError, ShareAudioBackend, ShareAudioError,
};
use thiserror::Error;
use tracing::Instrument as _;

use super::indicator::{AudioIndicator, ShareIndicator, ShareIndicatorState};
use super::publish::ShareTransport;
use crate::call::session::CallSessionError;

/// Share audio did not start. Nothing is published and nothing keeps capturing.
#[derive(Debug, Error)]
pub enum ShareAudioStartError {
    #[error("the indicator has not been shown, so share audio may not publish yet")]
    IndicatorNotShown,
    #[error("this platform cannot capture {scope:?} share audio without echoing the call")]
    ScopeNotOffered { scope: AudioScope },
    #[error("capturing {scope:?} share audio failed")]
    Capture {
        scope: AudioScope,
        #[source]
        source: ShareAudioError,
    },
    #[error("publishing the share audio track failed")]
    Publish(#[source] CallSessionError),
}

/// Share audio did not stop cleanly. The track and the capture are both gone either way.
#[derive(Debug, Error)]
pub enum ShareAudioStopError {
    #[error("unpublishing the share audio track failed")]
    Unpublish(#[source] CallSessionError),
    #[error("stopping the share audio capture failed")]
    Capture(#[source] CaptureStopError),
}

/// The audio a share carries, published.
#[derive(Debug)]
pub struct ShareAudio {
    track_id: TrackId,
    scope: AudioScope,
    capture: CaptureHandle,
    call_id: String,
}

impl ShareAudio {
    #[must_use]
    pub const fn track_id(&self) -> &TrackId {
        &self.track_id
    }

    #[must_use]
    pub const fn scope(&self) -> &AudioScope {
        &self.scope
    }

    /// Capture `scope` instead, into the same published track, so nothing is negotiated again
    /// and the far end hears at most a short gap. The new capture starts before the old one
    /// stops: a stream that will not open leaves the old one running, and for that moment both
    /// feed `sink`.
    ///
    /// # Errors
    ///
    /// [`ShareAudioStartError::ScopeNotOffered`] and [`ShareAudioStartError::Capture`] as
    /// [`start`]; the old capture goes on.
    pub async fn switch_capture<B>(
        &mut self,
        backend: &B,
        scope: AudioScope,
        sink: AudioFrameSink,
    ) -> Result<(), ShareAudioStartError>
    where
        B: ShareAudioBackend + ?Sized,
    {
        let capture = capture(backend, scope.clone(), sink).await?;
        let old = std::mem::replace(&mut self.capture, capture);
        self.scope = scope;
        if let Err(error) = old.stop() {
            tracing::warn!(%error, "the old share audio capture did not stop cleanly");
        }
        Ok(())
    }

    /// Unpublish the track and stop capturing. Both are attempted; the first failure is
    /// returned.
    ///
    /// # Errors
    ///
    /// [`ShareAudioStopError`] when the transport refuses the unpublish or the backend cannot
    /// stop cleanly.
    pub async fn stop<T: ShareTransport>(
        self,
        transport: &mut T,
    ) -> Result<(), ShareAudioStopError> {
        let span = tracing::info_span!(
            "share.audio.stop",
            call_id = %self.call_id,
            track_id = %self.track_id.0,
            audio_scope = scope_label(&self.scope),
        );
        async {
            let captured = self.capture.stop();
            let unpublished = transport.unpublish(TrackKind::ScreenAudio).await;
            if let Err(error) = &captured {
                tracing::warn!(%error, "share audio capture did not stop cleanly");
            }
            if let Err(error) = &unpublished {
                tracing::warn!(%error, "share audio track did not unpublish");
            }
            unpublished.map_err(ShareAudioStopError::Unpublish)?;
            captured.map_err(ShareAudioStopError::Capture)?;
            tracing::info!("share audio stopped");
            Ok(())
        }
        .instrument(span)
        .await
    }
}

/// The scope the indicator promised, or `None` when it promised no audio.
#[must_use]
pub fn scope_shown(indicator: &ShareIndicator) -> Option<AudioScope> {
    match &indicator.audio {
        AudioIndicator::Application { name, stream } => Some(AudioScope::Application {
            name: name.clone(),
            stream: stream.clone(),
        }),
        AudioIndicator::SystemMix => Some(AudioScope::SystemMix),
        AudioIndicator::Stream { .. } | AudioIndicator::None => None,
    }
}

/// Start capturing and publishing the share audio the indicator is showing, delivering frames
/// to `sink`. `Ok(None)` when the share carries no audio.
///
/// # Errors
///
/// [`ShareAudioStartError::IndicatorNotShown`] before anything is captured while no indicator is
/// on screen; [`ShareAudioStartError::ScopeNotOffered`] when the backend's caps do not list the
/// shown scope; [`ShareAudioStartError::Capture`] and [`ShareAudioStartError::Publish`] for the
/// backend and the transport. A failed publish stops the capture it started.
pub async fn start<B, T>(
    backend: &B,
    transport: &mut T,
    indicator: &ShareIndicatorState,
    sink: AudioFrameSink,
) -> Result<Option<ShareAudio>, ShareAudioStartError>
where
    B: ShareAudioBackend + ?Sized,
    T: ShareTransport,
{
    if !indicator.audio_may_publish() {
        return Err(ShareAudioStartError::IndicatorNotShown);
    }
    let Some(scope) = indicator.current().and_then(scope_shown) else {
        return Ok(None);
    };
    let call_id = transport.call_id().to_string();
    let span = tracing::info_span!(
        "share.audio.start",
        call_id = %call_id,
        audio_scope = scope_label(&scope),
        track_id = tracing::field::Empty,
    );
    let started = start_in(backend, transport, scope, sink, call_id, &span)
        .instrument(span.clone())
        .await;
    if let Err(error) = &started {
        span.in_scope(|| tracing::warn!(%error, "share audio did not start"));
    }
    started.map(Some)
}

async fn start_in<B, T>(
    backend: &B,
    transport: &mut T,
    scope: AudioScope,
    sink: AudioFrameSink,
    call_id: String,
    span: &tracing::Span,
) -> Result<ShareAudio, ShareAudioStartError>
where
    B: ShareAudioBackend + ?Sized,
    T: ShareTransport,
{
    let capture = capture(backend, scope.clone(), sink).await?;
    // On a failed publish `capture` drops here, which stops it.
    let track_id = transport
        .publish(TrackKind::ScreenAudio)
        .await
        .map_err(ShareAudioStartError::Publish)?;
    span.record("track_id", track_id.0.as_str());
    tracing::info!(audio_scope = scope_label(&scope), "share audio published");
    Ok(ShareAudio {
        track_id,
        scope,
        capture,
        call_id,
    })
}

/// Start capturing `scope` when the backend's caps offer it.
async fn capture<B>(
    backend: &B,
    scope: AudioScope,
    sink: AudioFrameSink,
) -> Result<CaptureHandle, ShareAudioStartError>
where
    B: ShareAudioBackend + ?Sized,
{
    let caps = backend.capabilities();
    let offered = match scope {
        AudioScope::Application { .. } => caps.application,
        AudioScope::SystemMix => caps.system_mix,
        AudioScope::NoAudio => false,
    };
    if !offered {
        return Err(ShareAudioStartError::ScopeNotOffered { scope });
    }
    backend
        .start(scope.clone(), sink)
        .await
        .map_err(|source| ShareAudioStartError::Capture { scope, source })
}

/// Fill in the scope on the screen-audio entries of `stats`.
///
/// The transport counts frames but does not know what the share captured, so the share says
/// (contracts/call-diagnostics.md: `audio_scope`, screen audio only).
pub fn report_scope(stats: &mut TransportStats, scope: &AudioScope) {
    for audio in &mut stats.outbound_audio {
        if audio.source == AudioTrackSource::ScreenAudio {
            audio.audio_scope = Some(scope.clone());
        }
    }
}

/// The scope as the span field and the diagnostics line name it.
const fn scope_label(scope: &AudioScope) -> &'static str {
    match scope {
        AudioScope::Application { .. } => "application",
        AudioScope::SystemMix => "system_mix",
        AudioScope::NoAudio => "no_audio",
    }
}
