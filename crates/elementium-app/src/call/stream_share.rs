//! Starting a share from a stream another app sends already encoded (spec 012): OBS over WHIP.
//!
//! [`StreamShares`] holds the platform's [`EncodedShareProvider`] and, between the user's ask
//! and the stream's first picture, the source it opened. The screen track is published only
//! once the source knows its picture size (after the first SPS), so receivers never see a
//! blank tile; [`StreamShares::poll_start`] runs on the call's tick to catch that moment. The
//! pump that moves frames to the call is handed to a spawner so the module carries no
//! executor of its own; the default spawner is Bevy's I/O pool.

use std::sync::Arc;

use elementium_platform::BoxFuture;
use elementium_platform::call_media::MediaWriter;
use elementium_platform::encoded_share::{
    EncodedShareEnd, EncodedShareOpenError, EncodedShareProvider, EncodedShareSource,
};

use crate::share::publish::{ScreenShare, ShareStartError, ShareTransport};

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
    /// The call refused the share; the source is stopped.
    Failed(ShareStartError),
}

/// The stream provider and the source waiting for its first picture.
pub struct StreamShares {
    provider: Arc<dyn EncodedShareProvider>,
    spawn: SpawnPump,
    pending: Option<Arc<dyn EncodedShareSource>>,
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
        }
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
    pub async fn poll_start<T: ShareTransport>(
        &mut self,
        transport: &mut T,
        writer: Option<Arc<dyn MediaWriter>>,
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
        match ScreenShare::start_encoded(transport, Arc::clone(&source), size, writer).await {
            Ok((share, pump)) => {
                (self.spawn)(pump);
                StreamStep::Started(share)
            }
            Err(error) => {
                source.stop().await;
                StreamStep::Failed(error)
            }
        }
    }
}
