//! Publishing the screen video track and ending the share (T123, T126).
//!
//! [`ScreenShare::start`] captures the chosen source, then publishes the `Screen` track on the
//! call, in that order: a refused capture permission leaves the call untouched. The share ends
//! when the user stops it ([`ShareEnd::UserStopped`]) or when the backend reports the source gone
//! ([`ShareEnd::SourceGone`], polled with [`ScreenShare::poll_end`]); either way [`ScreenShare::stop`]
//! stops the capture and unpublishes the track, and the call stays up.
//!
//! Every step opens a span carrying the call's correlation id and, once there is one, the
//! transport id of the screen track.

use std::future::Future;

use elementium_matrixrtc::sfu_grant::SfuGrantProvider;
use std::sync::Arc;

use elementium_platform::call_media::{
    CallMediaBackend, MediaWriter, PublishSpec, TrackId, TrackKind,
};
use elementium_platform::encoded_share::EncodedShareSource;
use elementium_platform::{
    BoxFuture, CaptureStartError, CaptureStopError, ScreenCaptureBackend, ShareSource,
    VideoFrameSink,
};
use elementium_types::CorrelationId;
use thiserror::Error;
use tracing::Instrument as _;

use super::audio::{ShareAudio, ShareAudioStopError};
use super::feed::{CapturedFeed, ShareFeed};
use crate::call::session::{CallSession, CallSessionError, MembershipPort};

/// The part of a call a share needs: publish and unpublish a track, and the call's id for
/// correlation. [`CallSession`] is the implementation; a test can use its own.
pub trait ShareTransport {
    fn call_id(&self) -> &CorrelationId;

    /// # Errors
    /// [`CallSessionError`] when the call has no media or the transport refuses.
    fn publish(
        &mut self,
        track: TrackKind,
    ) -> impl Future<Output = Result<TrackId, CallSessionError>>;

    /// Publish with a dictated codec and size (a share that arrives encoded).
    ///
    /// # Errors
    /// [`CallSessionError`] as [`Self::publish`], including a codec the call does not allow.
    fn publish_with(
        &mut self,
        track: TrackKind,
        spec: PublishSpec,
    ) -> impl Future<Output = Result<TrackId, CallSessionError>>;

    /// # Errors
    /// [`CallSessionError`] when the call has no media or the transport refuses.
    fn unpublish(&mut self, track: TrackKind)
    -> impl Future<Output = Result<(), CallSessionError>>;
}

impl<M, G, S> ShareTransport for CallSession<M, G, S>
where
    M: CallMediaBackend,
    G: SfuGrantProvider,
    S: MembershipPort,
{
    fn call_id(&self) -> &CorrelationId {
        Self::call_id(self)
    }

    fn publish(
        &mut self,
        track: TrackKind,
    ) -> impl Future<Output = Result<TrackId, CallSessionError>> {
        Self::publish(self, track)
    }

    fn publish_with(
        &mut self,
        track: TrackKind,
        spec: PublishSpec,
    ) -> impl Future<Output = Result<TrackId, CallSessionError>> {
        Self::publish_with(self, track, spec)
    }

    fn unpublish(
        &mut self,
        track: TrackKind,
    ) -> impl Future<Output = Result<(), CallSessionError>> {
        Self::unpublish(self, track)
    }
}

/// Why a share ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareEnd {
    /// The user pressed stop.
    UserStopped,
    /// The shared window closed or the monitor went away.
    SourceGone,
    /// A reconnect could not publish the screen track again.
    ReconnectLost,
}

impl ShareEnd {
    const fn label(self) -> &'static str {
        match self {
            Self::UserStopped => "user_stopped",
            Self::SourceGone => "source_gone",
            Self::ReconnectLost => "reconnect_lost",
        }
    }
}

/// A share did not start. The call is unchanged and nothing keeps capturing.
#[derive(Debug, Error)]
pub enum ShareStartError {
    #[error("capturing the shared source failed")]
    Capture(#[source] CaptureStartError),
    #[error("publishing the screen track failed")]
    Publish(#[source] CallSessionError),
}

/// A share did not stop cleanly. The capture and the track are both gone either way as far as
/// the app can tell; this reports what the backend or transport said.
#[derive(Debug, Error)]
pub enum ShareStopError {
    #[error("stopping the share audio failed")]
    Audio(#[source] ShareAudioStopError),
    #[error("unpublishing the screen track failed")]
    Unpublish(#[source] CallSessionError),
    #[error("stopping the screen capture failed")]
    Capture(#[source] CaptureStopError),
}

/// A screen share that is capturing and published.
#[derive(Debug)]
pub struct ScreenShare {
    /// The captured monitor or window; `None` for a share that arrives encoded.
    source: Option<ShareSource>,
    /// Published alongside the picture by the share itself (an encoded stream's own audio),
    /// unlike [`ShareAudio`], which the controls start from a backend.
    own_audio: bool,
    track_id: TrackId,
    feed: Box<dyn ShareFeed>,
    call_id: String,
    audio: Option<ShareAudio>,
}

impl ScreenShare {
    /// Capture `source`, delivering frames to `sink`, and publish the screen track.
    ///
    /// # Errors
    ///
    /// [`ShareStartError::Capture`] when the backend refuses, before anything is published;
    /// [`ShareStartError::Publish`] when the transport refuses, after which the capture is
    /// stopped.
    pub async fn start<B, T>(
        backend: &B,
        transport: &mut T,
        source: ShareSource,
        sink: VideoFrameSink,
    ) -> Result<Self, ShareStartError>
    where
        B: ScreenCaptureBackend + ?Sized,
        T: ShareTransport,
    {
        let call_id = transport.call_id().to_string();
        let span = tracing::info_span!(
            "share.start",
            call_id = %call_id,
            source_kind = source_kind(&source),
            track_id = tracing::field::Empty,
        );
        let started = Self::start_in(backend, transport, source, sink, call_id, &span)
            .instrument(span.clone())
            .await;
        if let Err(error) = &started {
            span.in_scope(|| tracing::warn!(%error, "share did not start"));
        }
        started
    }

    async fn start_in<B, T>(
        backend: &B,
        transport: &mut T,
        source: ShareSource,
        sink: VideoFrameSink,
        call_id: String,
        span: &tracing::Span,
    ) -> Result<Self, ShareStartError>
    where
        B: ScreenCaptureBackend + ?Sized,
        T: ShareTransport,
    {
        let capture = backend
            .start(source.clone(), sink)
            .await
            .map_err(ShareStartError::Capture)?;
        // On a failed publish `capture` drops here, which stops it.
        let track_id = transport
            .publish(TrackKind::Screen)
            .await
            .map_err(ShareStartError::Publish)?;
        span.record("track_id", track_id.0.as_str());
        tracing::info!("screen track published");
        Ok(Self {
            source: Some(source),
            own_audio: false,
            track_id,
            feed: Box::new(CapturedFeed::new(capture)),
            call_id,
            audio: None,
        })
    }

    /// Publish a share whose frames arrive encoded: the screen track in the source's codec at
    /// `size`, the share-audio track for its audio, then a [`PassthroughFeed`] that writes
    /// what arrives to `writer`. Returns the share and the pump the caller must spawn.
    ///
    /// # Errors
    /// [`ShareStartError::Publish`] when the transport refuses the screen track; a codec the
    /// call does not allow comes back as that refusal, for the caller to transcode instead.
    /// Nothing stays published after an error.
    ///
    /// [`PassthroughFeed`]: super::passthrough::PassthroughFeed
    pub async fn start_encoded<T: ShareTransport>(
        transport: &mut T,
        source: Arc<dyn EncodedShareSource>,
        size: (u32, u32),
        writer: Arc<dyn MediaWriter>,
        preview: Option<super::preview::SelfPreview>,
    ) -> Result<(Self, BoxFuture<'static, ()>), ShareStartError> {
        let call_id = transport.call_id().to_string();
        let span = tracing::info_span!(
            "share.start",
            call_id = %call_id,
            source_kind = "stream",
            track_id = tracing::field::Empty,
        );
        let spec = PublishSpec {
            codec: Some(source.video_codec()),
            size: Some(size),
        };
        let track_id = transport
            .publish_with(TrackKind::Screen, spec)
            .instrument(span.clone())
            .await
            .map_err(ShareStartError::Publish)?;
        span.record("track_id", track_id.0.as_str());
        let own_audio = match transport
            .publish(TrackKind::ScreenAudio)
            .instrument(span.clone())
            .await
        {
            Ok(_) => true,
            Err(error) => {
                span.in_scope(|| tracing::warn!(%error, "the stream goes on without its audio"));
                false
            }
        };
        span.in_scope(|| tracing::info!(width = size.0, height = size.1, "stream share published"));
        let (feed, pump) = super::passthrough::PassthroughFeed::start(source, writer, preview);
        let share = Self {
            source: None,
            own_audio,
            track_id,
            feed: Box::new(feed),
            call_id,
            audio: None,
        };
        Ok((share, pump))
    }

    /// The fallback for [`Self::start_encoded`] when the call refuses the source's codec:
    /// publish the screen track in whatever codec the call chooses, at `size`, and the share
    /// audio, then decode the source's video into `outputs.video` for the call's screen encoder
    /// while its audio still goes to `outputs.writer` as it is. Returns the share and the pump,
    /// which decodes, so the caller runs it off the async executor.
    ///
    /// # Errors
    /// [`ShareStartError::Publish`] when the transport refuses the screen track. Nothing stays
    /// published after an error.
    pub async fn start_transcoded<T: ShareTransport>(
        transport: &mut T,
        source: Arc<dyn EncodedShareSource>,
        size: (u32, u32),
        decoder: Box<dyn elementium_platform::codec::VideoDecoder>,
        outputs: super::transcode::TranscodeOutputs,
    ) -> Result<(Self, BoxFuture<'static, ()>), ShareStartError> {
        let call_id = transport.call_id().to_string();
        let span = tracing::info_span!(
            "share.start",
            call_id = %call_id,
            source_kind = "stream-transcode",
            track_id = tracing::field::Empty,
        );
        let spec = PublishSpec {
            codec: None,
            size: Some(size),
        };
        let track_id = transport
            .publish_with(TrackKind::Screen, spec)
            .instrument(span.clone())
            .await
            .map_err(ShareStartError::Publish)?;
        span.record("track_id", track_id.0.as_str());
        let own_audio = match transport
            .publish(TrackKind::ScreenAudio)
            .instrument(span.clone())
            .await
        {
            Ok(_) => true,
            Err(error) => {
                span.in_scope(|| tracing::warn!(%error, "the stream goes on without its audio"));
                false
            }
        };
        span.in_scope(|| {
            tracing::info!(
                width = size.0,
                height = size.1,
                "stream share published, transcoding: the call refused its codec"
            );
        });
        let (feed, pump) = super::transcode::TranscodeFeed::start(source, decoder, outputs);
        let share = Self {
            source: None,
            own_audio,
            track_id,
            feed: Box::new(feed),
            call_id,
            audio: None,
        };
        Ok((share, pump))
    }

    /// Tie the share's audio to the share: [`Self::stop`] stops it too.
    pub fn attach_audio(&mut self, audio: ShareAudio) {
        self.audio = Some(audio);
    }

    /// Stop the share's audio alone and leave the picture running. Nothing to do without audio.
    ///
    /// # Errors
    /// [`ShareAudioStopError`] as [`ShareAudio::stop`].
    pub async fn stop_audio<T: ShareTransport>(
        &mut self,
        transport: &mut T,
    ) -> Result<(), ShareAudioStopError> {
        match self.audio.take() {
            Some(audio) => audio.stop(transport).await,
            None => Ok(()),
        }
    }

    #[must_use]
    pub const fn audio(&self) -> Option<&ShareAudio> {
        self.audio.as_ref()
    }

    pub const fn audio_mut(&mut self) -> Option<&mut ShareAudio> {
        self.audio.as_mut()
    }

    /// The captured monitor or window; `None` for a share that arrives encoded.
    #[must_use]
    pub const fn source(&self) -> Option<&ShareSource> {
        self.source.as_ref()
    }

    /// Which kind of feed keeps the picture going: "captured", "passthrough"...
    #[must_use]
    pub fn feed_label(&self) -> &'static str {
        self.feed.label()
    }

    #[must_use]
    pub const fn track_id(&self) -> &TrackId {
        &self.track_id
    }

    /// `Some` once the source has ended by itself (for a capture, `SourceGone`). The caller
    /// then calls [`Self::stop`]; polling does not end anything itself.
    #[must_use]
    pub fn poll_end(&self) -> Option<ShareEnd> {
        self.feed.ended()
    }

    /// What to tell the user about an end [`Self::poll_end`] reported, when the source ended
    /// for a reason they can act on.
    #[must_use]
    pub fn end_notice(&self) -> Option<String> {
        self.feed.end_notice()
    }

    /// End the share: stop capturing and unpublish the screen track. Both are attempted; the
    /// first failure is returned.
    ///
    /// # Errors
    ///
    /// [`ShareStopError`] when the transport refuses the unpublish or the backend cannot stop
    /// cleanly.
    pub async fn stop<T: ShareTransport>(
        self,
        transport: &mut T,
        reason: ShareEnd,
    ) -> Result<(), ShareStopError> {
        let span = tracing::info_span!(
            "share.stop",
            call_id = %self.call_id,
            track_id = %self.track_id.0,
            reason = reason.label(),
        );
        async {
            let audio = match self.audio {
                Some(audio) => audio.stop(transport).await,
                None => Ok(()),
            };
            if self.own_audio
                && let Err(error) = transport.unpublish(TrackKind::ScreenAudio).await
            {
                tracing::warn!(%error, "the stream's audio track did not unpublish");
            }
            let captured = self.feed.stop().await;
            let unpublished = transport.unpublish(TrackKind::Screen).await;
            if let Err(error) = &audio {
                tracing::warn!(%error, "share audio did not stop cleanly");
            }
            if let Err(error) = &captured {
                tracing::warn!(%error, "the share's source did not stop cleanly");
            }
            if let Err(error) = &unpublished {
                tracing::warn!(%error, "screen track did not unpublish");
            }
            audio.map_err(ShareStopError::Audio)?;
            unpublished.map_err(ShareStopError::Unpublish)?;
            captured?;
            tracing::info!("share stopped");
            Ok(())
        }
        .instrument(span)
        .await
    }
}

const fn source_kind(source: &ShareSource) -> &'static str {
    match source {
        ShareSource::Monitor { .. } => "monitor",
        ShareSource::Window { .. } => "window",
    }
}
