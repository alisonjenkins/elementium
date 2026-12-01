//! Starting a share from a stream another app sends already encoded (spec 012): OBS over WHIP.
//!
//! [`StreamShares`] holds the platform's [`EncodedShareProvider`] and, between the user's ask
//! and the stream's first picture, the source it opened. The screen track is published only
//! once the source knows its picture size (after the first SPS), so receivers never see a
//! blank tile; [`StreamShares::poll_start`] runs on the call's tick to catch that moment. The
//! pump that moves frames to the call is handed to a spawner so the module carries no
//! executor of its own; the default spawner is Bevy's I/O pool.
//!
//! When the call will not take the stream's codec, and a decoder factory was given
//! ([`StreamShares::with_transcoder`]), the share falls back to decoding the stream into the
//! call's screen encoder ([`crate::share::transcode`]); the pump then runs on its own thread.

use std::sync::Arc;

use elementium_platform::BoxFuture;
use elementium_platform::VideoDecoderFactory;
use elementium_platform::call_media::{MediaWriter, SessionError};
use elementium_platform::capture::VideoFrameSink;
use elementium_platform::codec::{DecoderConfig, DecoderError};
use elementium_platform::encoded_share::{
    EncodedShareEnd, EncodedShareOpenError, EncodedShareProvider, EncodedShareSource,
};

use crate::call::session::CallSessionError;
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

/// The stream provider and the source waiting for its first picture.
pub struct StreamShares {
    provider: Arc<dyn EncodedShareProvider>,
    spawn: SpawnPump,
    pending: Option<Arc<dyn EncodedShareSource>>,
    transcoder: Option<Transcoder>,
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
            transcoder: None,
        }
    }

    /// Fall back to decoding with `decoders` and re-encoding when the call refuses the
    /// stream's codec.
    #[must_use]
    pub fn with_transcoder(mut self, decoders: Arc<dyn VideoDecoderFactory>) -> Self {
        self.transcoder = Some(Transcoder { decoders });
        self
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

    /// A source is open and has not sent a picture yet.
    #[must_use]
    pub const fn waiting(&self) -> bool {
        self.pending.is_some()
    }

    /// Open the source and wait for it. Nothing to do while one already waits.
    ///
    /// # Errors
    /// [`EncodedShareOpenError`] when the provider is turned off or cannot listen.
    pub async fn open(&mut self) -> Result<(), EncodedShareOpenError> {
        if self.pending.is_none() {
            self.pending = Some(self.provider.open().await?);
        }
        Ok(())
    }

    /// Stop the waiting source, if any, so nothing is left listening.
    pub async fn cancel(&mut self) {
        if let Some(source) = self.pending.take() {
            source.stop().await;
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
            return StreamStep::Ended(end);
        }
        let (Some(size), Some(writer)) = (source.size(), writer) else {
            return StreamStep::Waiting;
        };
        let source = Arc::clone(source);
        self.pending = None;
        let refused = match ScreenShare::start_encoded(
            transport,
            Arc::clone(&source),
            size,
            Arc::clone(&writer),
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
