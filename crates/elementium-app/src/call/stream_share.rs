//! Starting a share from a stream another app sends already encoded (spec 012): OBS over WHIP.
//!
//! [`StreamShares`] holds the platform's [`EncodedShareProvider`] and, between the user's ask
//! and the stream's first picture, the source it opened. The screen track is published only
//! once the source knows its picture size (after the first SPS), so receivers never see a
//! blank tile; [`StreamShares::poll_start`] runs on the call's tick to catch that moment. The
//! pump that moves frames to the call is handed to a spawner so the module carries no
//! executor of its own; the default spawner is Bevy's I/O pool.
//!
//! While the call is up and nothing is shared, [`StreamShares::standby`] keeps the source open
//! so OBS can connect before or after the user asks; its frames are thrown away until the ask
//! ([`StreamShares::open`]), so nothing goes out until then. Withdrawing the ask
//! ([`StreamShares::withdraw`]) goes back to standby; [`StreamShares::cancel`] stops listening.
//!
//! When the call will not take the stream's codec, and a decoder factory was given
//! ([`StreamShares::with_transcoder`]), the share falls back to decoding the stream into the
//! call's screen encoder ([`crate::share::transcode`]); the pump then runs on its own thread.
//!
//! With [`StreamShares::with_self_view`], a passthrough share is also decoded for the sharer's
//! own tile ([`crate::share::preview`]), which a transcoded share gets from its encoder anyway.

use std::sync::Arc;

use elementium_platform::BoxFuture;
use elementium_platform::VideoDecoderFactory;
use elementium_platform::call_media::{FrameSlot, MediaWriter, SessionError};
use elementium_platform::capture::VideoFrameSink;
use elementium_platform::codec::{DecoderConfig, DecoderError, VideoCodec};
use elementium_platform::encoded_share::{
    EncodedShareEnd, EncodedShareOpenError, EncodedShareProvider, EncodedShareSource,
};

use futures_util::future::{AbortHandle, Abortable};

use crate::call::session::CallSessionError;
use crate::share::preview::SelfPreview;
use crate::share::publish::{ScreenShare, ShareStartError, ShareTransport};
use crate::share::transcode::TranscodeOutputs;

/// Runs a stream share's pump to its end, detached. The pump stops itself when the share
/// stops.
#[cfg(not(target_arch = "wasm32"))]
pub type SpawnPump = Arc<dyn Fn(BoxFuture<'static, ()>) + Send + Sync>;
/// Runs a stream share's pump to its end, detached. The pump stops itself when the share
/// stops.
#[cfg(target_arch = "wasm32")]
pub type SpawnPump = Arc<dyn Fn(BoxFuture<'static, ()>)>;

/// What a tick found for a stream share that was asked for.
pub enum StreamStep {
    /// Nothing is waiting.
    Idle,
    /// The source has no picture yet, or the call no transport to write to.
    Waiting,
    /// Published, and its pump spawned.
    Started(ScreenShare),
    /// The source ended before it sent a picture.
    Ended(EncodedShareEnd),
    /// The call refused the share and no fallback could take it; the source is stopped.
    Failed(StreamStartError),
}

/// Why a stream share that had its first picture did not go live.
#[derive(Debug, thiserror::Error)]
pub enum StreamStartError {
    #[error("the call refused the share")]
    Start(#[source] ShareStartError),
    #[error("the call will not take the stream's codec, and no decoder for it could start")]
    Decoder(#[source] DecoderError),
    #[error("the call will not take the stream's codec, and the transcoding thread did not start")]
    Thread(#[source] std::io::Error),
}

/// What the fallback needs: a decoder factory, and where decoded pictures go.
struct Transcoder {
    decoders: Arc<dyn VideoDecoderFactory>,
}

/// The stream provider and the open source: on standby, or asked for and waiting for its
/// first picture.
pub struct StreamShares {
    provider: Arc<dyn EncodedShareProvider>,
    spawn: SpawnPump,
    pending: Option<Arc<dyn EncodedShareSource>>,
    /// The user asked for the open source to be shared.
    asked: bool,
    /// Stops the running drain, which every ask, withdrawal and cancel does: a drain waits
    /// inside the source for its next frame, and must not be the one to take it afterwards.
    draining: Option<AbortHandle>,
    /// Why standby could not open last time, so it is logged once, not every tick.
    standby_error: Option<String>,
    transcoder: Option<Transcoder>,
    /// The sharer's own screen tile, which a passthrough share decodes into.
    self_view: Option<FrameSlot>,
}

impl std::fmt::Debug for StreamShares {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamShares")
            .field("provider", &self.provider.name())
            .field("waiting", &self.waiting())
            .finish_non_exhaustive()
    }
}

impl StreamShares {
    /// Shares from `provider`, with pumps spawned on Bevy's I/O pool.
    #[must_use]
    pub fn new(provider: Arc<dyn EncodedShareProvider>) -> Self {
        Self {
            provider,
            spawn: Arc::new(|pump| {
                bevy::tasks::IoTaskPool::get_or_init(bevy::tasks::TaskPool::default)
                    .spawn(pump)
                    .detach();
            }),
            pending: None,
            asked: false,
            draining: None,
            standby_error: None,
            transcoder: None,
            self_view: None,
        }
    }

    /// Fall back to decoding with `decoders` and re-encoding when the call refuses the
    /// stream's codec.
    #[must_use]
    pub fn with_transcoder(mut self, decoders: Arc<dyn VideoDecoderFactory>) -> Self {
        self.transcoder = Some(Transcoder { decoders });
        self
    }

    /// Show a passthrough share in `slot`, the sharer's own screen tile, by decoding it with
    /// the transcoder's decoders. Needs [`Self::with_transcoder`]; without a decoder the tile
    /// stays empty and the share is unaffected.
    #[must_use]
    pub fn with_self_view(mut self, slot: FrameSlot) -> Self {
        self.self_view = Some(slot);
        self
    }

    /// The decoder for the sharer's own tile, if there is somewhere to show it and a decoder
    /// will start. A preview that cannot start is logged and skipped: it never stops a share.
    fn self_preview(&self, codec: VideoCodec) -> Option<SelfPreview> {
        let slot = self.self_view.clone()?;
        let decoders = &self.transcoder.as_ref()?.decoders;
        let started = decoders
            .create_decoder(DecoderConfig { codec })
            .map_err(|error| error.to_string())
            .and_then(|decoder| {
                SelfPreview::start(decoder, slot).map_err(|error| error.to_string())
            });
        started
            .inspect_err(|error| {
                tracing::warn!(%error, "no self-view for this share; it is sent all the same");
            })
            .ok()
    }

    /// Spawn pumps with `spawn` instead.
    #[must_use]
    pub fn with_spawner(mut self, spawn: SpawnPump) -> Self {
        self.spawn = spawn;
        self
    }

    /// What the user is told they share ("OBS").
    #[must_use]
    pub fn name(&self) -> &str {
        self.provider.name()
    }

    /// The user asked to share the stream and it has not sent a picture yet.
    #[must_use]
    pub const fn waiting(&self) -> bool {
        self.asked && self.pending.is_some()
    }

    /// A source is open, asked for or on standby.
    #[must_use]
    pub const fn listening(&self) -> bool {
        self.pending.is_some()
    }

    /// Ask for the stream to be shared: open the source unless standby already has, and wait
    /// for its first picture. Nothing to do while one already waits.
    ///
    /// # Errors
    /// [`EncodedShareOpenError`] when the provider is turned off or cannot listen.
    pub async fn open(&mut self) -> Result<(), EncodedShareOpenError> {
        if self.pending.is_none() {
            self.pending = Some(self.provider.open().await?);
        }
        self.asked = true;
        // The drain stops, so the share's pump gets the frames from here on.
        self.stop_drain();
        Ok(())
    }

    /// Keep a source open without sharing it, so the stream can connect before the user asks.
    /// What it sends is thrown away. Nothing to do while one is open; a provider that will not
    /// open (turned off, not set up, port taken) is tried again on the next call.
    pub async fn standby(&mut self) {
        if self.pending.is_some() {
            return;
        }
        match self.provider.open().await {
            Ok(source) => {
                self.standby_error = None;
                tracing::info!(
                    provider = self.provider.name(),
                    "listening for a stream share"
                );
                self.asked = false;
                self.pending = Some(Arc::clone(&source));
                self.drain(source);
            }
            Err(error) => {
                let reason = error.to_string();
                if self.standby_error.as_ref() != Some(&reason) {
                    tracing::info!(%error, provider = self.provider.name(), "not listening for a stream share");
                    self.standby_error = Some(reason);
                }
            }
        }
    }

    /// Take back the ask: the source stays open on standby and nothing goes out.
    pub fn withdraw(&mut self) {
        if !self.asked {
            return;
        }
        self.asked = false;
        if let Some(source) = self.pending.clone() {
            self.drain(source);
        }
    }

    /// Stop the open source, if any, so nothing is left listening.
    pub async fn cancel(&mut self) {
        self.asked = false;
        self.stop_drain();
        if let Some(source) = self.pending.take() {
            source.stop().await;
        }
    }

    /// Throw away what `source` sends until the next ask, withdrawal or new source, so the
    /// stream's queue never backs up (which would ask it for keyframes) while nobody shares it.
    ///
    /// The drain is aborted rather than told to stop after its next frame: it is parked
    /// inside `source.next()`, and when the user asks before the stream starts, the next
    /// frame is the stream's first keyframe, which the share cannot start without.
    fn drain(&mut self, source: Arc<dyn EncodedShareSource>) {
        self.stop_drain();
        let (abort, registration) = AbortHandle::new_pair();
        self.draining = Some(abort);
        let drain = Abortable::new(
            async move { while source.next().await.is_some() {} },
            registration,
        );
        (self.spawn)(Box::pin(async move {
            // Aborted is the normal end of a drain: the source was asked for or closed.
            let _ = drain.await;
        }));
    }

    /// Stop the running drain, if any, before it takes another frame.
    fn stop_drain(&mut self) {
        if let Some(drain) = self.draining.take() {
            drain.abort();
        }
    }

    /// Publish the waiting source once it knows its picture size and the call has a writer.
    /// `screen` is the call's screen encoder input, for the fallback.
    pub async fn poll_start<T: ShareTransport>(
        &mut self,
        transport: &mut T,
        writer: Option<Arc<dyn MediaWriter>>,
        screen: Option<VideoFrameSink>,
    ) -> StreamStep {
        let Some(source) = self.pending.as_ref() else {
            return StreamStep::Idle;
        };
        if let Some(end) = source.end_reason() {
            self.pending = None;
            // On standby the stream came and went unasked: listen again on the next tick.
            return if std::mem::take(&mut self.asked) {
                StreamStep::Ended(end)
            } else {
                StreamStep::Idle
            };
        }
        if !self.asked {
            return StreamStep::Idle;
        }
        let (Some(size), Some(writer)) = (source.size(), writer) else {
            return StreamStep::Waiting;
        };
        let source = Arc::clone(source);
        self.pending = None;
        self.asked = false;
        let preview = self.self_preview(source.video_codec());
        let refused = match ScreenShare::start_encoded(
            transport,
            Arc::clone(&source),
            size,
            Arc::clone(&writer),
            preview,
        )
        .await
        {
            Ok((share, pump)) => {
                (self.spawn)(pump);
                return StreamStep::Started(share);
            }
            Err(error) => error,
        };
        let fallback = match (&self.transcoder, screen) {
            (Some(transcoder), Some(video)) if codec_refused(&refused) => {
                let outputs = TranscodeOutputs { video, writer };
                transcode(transcoder, transport, &source, size, outputs).await
            }
            _ => Err(StreamStartError::Start(refused)),
        };
        match fallback {
            Ok(share) => StreamStep::Started(share),
            Err(error) => {
                source.stop().await;
                StreamStep::Failed(error)
            }
        }
    }
}

/// Whether the call refused the share only for its codec, so transcoding can help.
const fn codec_refused(error: &ShareStartError) -> bool {
    matches!(
        error,
        ShareStartError::Publish(CallSessionError::Publish {
            source: SessionError::CodecNotAllowed { .. },
            ..
        })
    )
}

/// Publish `source` in a codec the call allows, decoding it into `outputs.video`.
async fn transcode<T: ShareTransport>(
    transcoder: &Transcoder,
    transport: &mut T,
    source: &Arc<dyn EncodedShareSource>,
    size: (u32, u32),
    outputs: TranscodeOutputs,
) -> Result<ScreenShare, StreamStartError> {
    let decoder = transcoder
        .decoders
        .create_decoder(DecoderConfig {
            codec: source.video_codec(),
        })
        .map_err(StreamStartError::Decoder)?;
    let (share, pump) =
        ScreenShare::start_transcoded(transport, Arc::clone(source), size, decoder, outputs)
            .await
            .map_err(StreamStartError::Start)?;
    spawn_transcode(pump)?;
    Ok(share)
}

#[cfg(not(target_arch = "wasm32"))]
fn spawn_transcode(pump: BoxFuture<'static, ()>) -> Result<(), StreamStartError> {
    crate::share::transcode::TranscodeFeed::spawn_thread(pump).map_err(StreamStartError::Thread)
}

/// The browser has no threads to decode on; a stream share never gets this far there.
#[cfg(target_arch = "wasm32")]
fn spawn_transcode(pump: BoxFuture<'static, ()>) -> Result<(), StreamStartError> {
    drop(pump);
    Err(StreamStartError::Thread(std::io::Error::from(
        std::io::ErrorKind::Unsupported,
    )))
}
