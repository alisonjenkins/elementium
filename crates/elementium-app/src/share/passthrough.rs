//! A share whose frames arrive encoded and go to the transport as they are (spec 012).
//!
//! The pump reads [`EncodedMedia`] from the source and writes it through the call's
//! [`MediaWriter`]: no decode, no encode, no copy beyond moving the buffer. A receiver's
//! keyframe ask on the screen track is passed back to the source (OBS gets a PLI). The pump is
//! a plain future the caller spawns on whatever executor it has; stopping the feed aborts it.
//!
//! With a [`SelfPreview`], each video frame is also offered to it for the sharer's own tile;
//! it decodes on its own thread and drops what it cannot keep up with.

use std::sync::{Arc, Mutex, PoisonError};

use elementium_platform::BoxFuture;
use elementium_platform::call_media::{MediaWriter, TrackKind, WriteError};
use elementium_platform::encoded_share::{EncodedShareEnd, EncodedShareSource};
use futures_util::future::{AbortHandle, Abortable};

use super::feed::ShareFeed;
use super::preview::SelfPreview;
use super::publish::{ShareEnd, ShareStopError};

/// Feeds a published screen track from an [`EncodedShareSource`].
pub struct PassthroughFeed {
    source: Arc<dyn EncodedShareSource>,
    abort: AbortHandle,
    ended: Arc<Mutex<Option<EncodedShareEnd>>>,
}

impl std::fmt::Debug for PassthroughFeed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PassthroughFeed")
            .field("ended", &self.ended)
            .finish_non_exhaustive()
    }
}

impl PassthroughFeed {
    /// The feed and the pump that drives it. The caller spawns the pump; the feed stops it.
    #[must_use]
    pub fn start(
        source: Arc<dyn EncodedShareSource>,
        writer: Arc<dyn MediaWriter>,
        preview: Option<SelfPreview>,
    ) -> (Self, BoxFuture<'static, ()>) {
        let ended = Arc::new(Mutex::new(None));
        let (abort, registration) = AbortHandle::new_pair();
        let pump = Abortable::new(
            pump(Arc::clone(&source), writer, preview, Arc::clone(&ended)),
            registration,
        );
        let feed = Self {
            source,
            abort,
            ended,
        };
        (
            feed,
            Box::pin(async move {
                // Aborted is the normal end of a stopped share.
                let _ = pump.await;
            }),
        )
    }

    /// Why the source ended, once it has.
    #[must_use]
    pub fn end_reason(&self) -> Option<EncodedShareEnd> {
        self.ended
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

async fn pump(
    source: Arc<dyn EncodedShareSource>,
    writer: Arc<dyn MediaWriter>,
    mut preview: Option<SelfPreview>,
    ended: Arc<Mutex<Option<EncodedShareEnd>>>,
) {
    let mut written: u64 = 0;
    // The track was published after frames began to queue; a receiver can start only on a
    // keyframe, so video waits for one and asks for it at once rather than at OBS's interval.
    let mut awaiting_keyframe = true;
    source.request_keyframe();
    while let Some(media) = source.next().await {
        let video = media.track == TrackKind::Screen;
        if video && writer.take_keyframe_request(TrackKind::Screen) {
            source.request_keyframe();
        }
        if video {
            awaiting_keyframe &= !media.keyframe;
            if awaiting_keyframe {
                continue;
            }
            if let Some(preview) = preview.as_mut() {
                preview.offer(media.data.as_bytes(), media.keyframe);
            }
        }
        match writer.write(media.track, media.data) {
            Ok(()) => written = written.saturating_add(1),
            Err(WriteError::Full) if video => {
                // A lost video frame breaks the ones after it until the next keyframe.
                awaiting_keyframe = true;
                source.request_keyframe();
            }
            Err(WriteError::Full | WriteError::Unsupported { .. }) => {}
            Err(WriteError::Closed) => break,
        }
    }
    let reason = source
        .end_reason()
        .unwrap_or(EncodedShareEnd::ConnectionLost);
    tracing::info!(%reason, written, "encoded share ended");
    ended
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_or_insert(reason);
}

/// What the user is told about an encoded source's end, when it is something to act on: the
/// stream became one a call cannot carry, or stopped arriving. Stopping, on either side,
/// needs no telling.
pub(super) fn encoded_end_notice(end: &EncodedShareEnd) -> Option<String> {
    match end {
        EncodedShareEnd::Unsupported { .. } | EncodedShareEnd::NoMedia { .. } => {
            Some(end.to_string())
        }
        EncodedShareEnd::Stopped
        | EncodedShareEnd::SourceStopped
        | EncodedShareEnd::ConnectionLost => None,
    }
}

impl ShareFeed for PassthroughFeed {
    fn label(&self) -> &'static str {
        "passthrough"
    }

    fn ended(&self) -> Option<ShareEnd> {
        self.end_reason().map(|reason| match reason {
            EncodedShareEnd::Stopped => ShareEnd::UserStopped,
            EncodedShareEnd::SourceStopped
            | EncodedShareEnd::ConnectionLost
            | EncodedShareEnd::NoMedia { .. }
            | EncodedShareEnd::Unsupported { .. } => ShareEnd::SourceGone,
        })
    }

    fn end_notice(&self) -> Option<String> {
        encoded_end_notice(&self.end_reason()?)
    }

    fn stop(self: Box<Self>) -> BoxFuture<'static, Result<(), ShareStopError>> {
        Box::pin(async move {
            self.abort.abort();
            self.source.stop().await;
            Ok(())
        })
    }
}

#[cfg(all(test, feature = "fake"))]
mod tests {
    use std::sync::Arc;

    use elementium_platform::call_media::{
        CallMediaBackend as _, MediaSession as _, SfuGrant, TrackKind,
    };
    use elementium_platform::encoded_share::{EncodedMedia, EncodedShareEnd};
    use elementium_platform::fake::{FakeCallMedia, FakeEncodedShareSource};
    use elementium_types::PlaintextMedia;

    use super::PassthroughFeed;
    use crate::share::feed::ShareFeed as _;
    use crate::share::publish::ShareEnd;

    fn frame(track: TrackKind, keyframe: bool, len: usize) -> EncodedMedia {
        EncodedMedia {
            track,
            keyframe,
            data: PlaintextMedia::from_encoder(vec![7; len]),
        }
    }

    fn grant() -> SfuGrant {
        SfuGrant {
            url: "wss://sfu.invalid".to_owned(),
            token: "t".to_owned(),
        }
    }

    /// Every frame reaches the writer on its own track, unchanged in size, and the share ends
    /// as the source did.
    #[test]
    fn frames_go_to_the_writer_as_they_are() {
        let media = FakeCallMedia::default();
        let session = bevy::tasks::block_on(media.connect(grant()));
        let writer = session.ok().and_then(|s| s.media_writer());
        assert!(writer.is_some(), "the fake session has a writer");
        let Some(writer) = writer else { return };
        let source = Arc::new(FakeEncodedShareSource::new(
            vec![
                frame(TrackKind::Screen, true, 1500),
                frame(TrackKind::ScreenAudio, false, 80),
                frame(TrackKind::Screen, false, 300),
            ],
            EncodedShareEnd::SourceStopped,
        ));
        let (feed, pump) = PassthroughFeed::start(source, writer, None);
        bevy::tasks::block_on(pump);
        assert_eq!(
            media.written(),
            vec![
                (TrackKind::Screen, 1500),
                (TrackKind::ScreenAudio, 80),
                (TrackKind::Screen, 300)
            ]
        );
        assert_eq!(feed.ended(), Some(ShareEnd::SourceGone));
    }

    /// Video queued before the first keyframe is useless to a receiver and is not sent.
    #[test]
    fn video_before_the_first_keyframe_is_held_back() {
        let media = FakeCallMedia::default();
        let session = bevy::tasks::block_on(media.connect(grant()));
        let writer = session.ok().and_then(|s| s.media_writer());
        assert!(writer.is_some(), "the fake session has a writer");
        let Some(writer) = writer else { return };
        let source = Arc::new(FakeEncodedShareSource::new(
            vec![
                frame(TrackKind::Screen, false, 1),
                frame(TrackKind::ScreenAudio, false, 2),
                frame(TrackKind::Screen, true, 3),
                frame(TrackKind::Screen, false, 4),
            ],
            EncodedShareEnd::SourceStopped,
        ));
        let (_feed, pump) = PassthroughFeed::start(source, writer, None);
        bevy::tasks::block_on(pump);
        assert_eq!(
            media.written(),
            vec![
                (TrackKind::ScreenAudio, 2),
                (TrackKind::Screen, 3),
                (TrackKind::Screen, 4)
            ]
        );
    }

    /// A receiver's keyframe ask on the screen track reaches the source.
    #[test]
    fn a_keyframe_ask_reaches_the_source() {
        let media = FakeCallMedia::default();
        let session = bevy::tasks::block_on(media.connect(grant()));
        let writer = session.ok().and_then(|s| s.media_writer());
        assert!(writer.is_some(), "the fake session has a writer");
        let Some(writer) = writer else { return };
        let source = Arc::new(FakeEncodedShareSource::new(
            vec![
                frame(TrackKind::Screen, true, 10),
                frame(TrackKind::Screen, false, 10),
            ],
            EncodedShareEnd::SourceStopped,
        ));
        media.request_keyframe(TrackKind::Screen);
        let (_feed, pump) =
            PassthroughFeed::start(Arc::<FakeEncodedShareSource>::clone(&source), writer, None);
        bevy::tasks::block_on(pump);
        assert_eq!(
            source.keyframe_requests(),
            2,
            "one at the start, one for the receiver"
        );
    }

    /// A source that ends because its stream became unshareable says why, in the source's
    /// words; one that just stopped has nothing to say.
    #[test]
    fn an_unshareable_stream_ends_with_a_notice() {
        let media = FakeCallMedia::default();
        let session = bevy::tasks::block_on(media.connect(grant()));
        let writer = session.ok().and_then(|s| s.media_writer());
        assert!(writer.is_some(), "the fake session has a writer");
        let Some(writer) = writer else { return };
        let source = Arc::new(FakeEncodedShareSource::new(
            vec![frame(TrackKind::Screen, true, 10)],
            EncodedShareEnd::Unsupported {
                reason: "B-frames are on".to_owned(),
            },
        ));
        let (feed, pump) = PassthroughFeed::start(source, writer, None);
        bevy::tasks::block_on(pump);
        assert_eq!(feed.ended(), Some(ShareEnd::SourceGone));
        assert_eq!(
            feed.end_notice().as_deref(),
            Some("the source's stream cannot be shared: B-frames are on")
        );
        assert_eq!(
            super::encoded_end_notice(&EncodedShareEnd::SourceStopped),
            None
        );
    }

    /// Stopping ends the pump and the source, and reads as the user's stop.
    #[test]
    fn stopping_stops_the_source() {
        let media = FakeCallMedia::default();
        let session = bevy::tasks::block_on(media.connect(grant()));
        let writer = session.ok().and_then(|s| s.media_writer());
        assert!(writer.is_some(), "the fake session has a writer");
        let Some(writer) = writer else { return };
        let source = Arc::new(FakeEncodedShareSource::open());
        let (feed, pump) =
            PassthroughFeed::start(Arc::<FakeEncodedShareSource>::clone(&source), writer, None);
        let feed: Box<dyn crate::share::feed::ShareFeed> = Box::new(feed);
        assert!(bevy::tasks::block_on(feed.stop()).is_ok());
        bevy::tasks::block_on(pump);
        assert_eq!(
            elementium_platform::encoded_share::EncodedShareSource::end_reason(&*source),
            Some(EncodedShareEnd::Stopped)
        );
    }
}
