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
use elementium_types::PlaintextMedia;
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

/// How many video frames the pump holds for a track that cannot send yet. A track is ready
/// well inside a second of being published; this is two seconds at 60 frames a second, and
/// fewer than the transport's write queue takes at once.
const HELD_FRAMES_MAX: usize = 120;

/// Video held for a track that cannot send yet: the newest keyframe and what follows it.
#[derive(Default)]
struct Held(Vec<PlaintextMedia>);

impl Held {
    /// Hold `frame`; a keyframe replaces what was held, which no receiver needs any more.
    /// `false` when there are already too many to catch up from: they are all dropped, and
    /// the stream has to start again on a new keyframe.
    fn keep(&mut self, frame: PlaintextMedia, keyframe: bool) -> bool {
        if keyframe {
            self.0.clear();
        }
        if self.0.len() >= HELD_FRAMES_MAX {
            self.0.clear();
            return false;
        }
        self.0.push(frame);
        true
    }

    /// Write what was held, oldest first, counting each into `written`. Nothing is left
    /// held afterwards, whatever happened.
    fn send(&mut self, writer: &dyn MediaWriter, written: &mut u64) -> Result<(), WriteError> {
        if !self.0.is_empty() {
            tracing::info!(
                frames = self.0.len(),
                "the screen track is ready; sending the frames held for it"
            );
        }
        let mut frames = self.0.drain(..);
        frames.try_for_each(|frame| {
            writer.write(TrackKind::Screen, frame)?;
            *written = written.saturating_add(1);
            Ok(())
        })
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
    // Publishing returns before the far end has answered the track's section, and a frame
    // written in between is lost with nothing said. OBS may not make another keyframe for
    // seconds, so the newest one and what follows it are held until the track can send.
    let mut ready = false;
    let mut held = Held::default();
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
            if !ready {
                ready = writer.video_ready(TrackKind::Screen);
            }
            if !ready {
                if !held.keep(media.data, media.keyframe) {
                    tracing::warn!(
                        "the screen track is still not ready; the frames held for it are given up"
                    );
                    awaiting_keyframe = true;
                    source.request_keyframe();
                }
                continue;
            }
            match held.send(writer.as_ref(), &mut written) {
                Ok(()) => {}
                Err(WriteError::Closed) => break,
                Err(WriteError::Full | WriteError::Unsupported { .. }) => {
                    // A held frame was lost: what follows is broken until the next keyframe.
                    source.request_keyframe();
                    awaiting_keyframe = !media.keyframe;
                    if awaiting_keyframe {
                        continue;
                    }
                }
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
        CallMediaBackend as _, MediaSession as _, MediaWriter, SfuGrant, TrackKind,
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

    /// The writer of a session on `media`.
    fn writer_of(media: &FakeCallMedia) -> Option<Arc<dyn MediaWriter>> {
        bevy::tasks::block_on(media.connect(grant()))
            .ok()
            .and_then(|session| session.media_writer())
    }

    /// Publishing returns before the far end has answered the track's section, and a frame
    /// written in between is lost. The share's first keyframe must not be that frame: a
    /// receiver handed the frames after it and no keyframe shows grey until OBS's next one.
    #[test]
    fn the_first_keyframe_waits_for_the_track_to_be_ready() {
        let media = FakeCallMedia::default();
        media.screen_not_ready_for(2);
        let writer = writer_of(&media);
        assert!(writer.is_some(), "the fake session has a writer");
        let Some(writer) = writer else { return };
        let source = Arc::new(FakeEncodedShareSource::new(
            vec![
                frame(TrackKind::Screen, true, 1000),
                frame(TrackKind::Screen, false, 11),
                frame(TrackKind::Screen, false, 12),
                frame(TrackKind::Screen, false, 13),
            ],
            EncodedShareEnd::SourceStopped,
        ));
        let (_feed, pump) = PassthroughFeed::start(source, writer, None);
        bevy::tasks::block_on(pump);
        assert_eq!(
            media.written(),
            vec![
                (TrackKind::Screen, 1000),
                (TrackKind::Screen, 11),
                (TrackKind::Screen, 12),
                (TrackKind::Screen, 13)
            ],
            "the keyframe first, then every frame that builds on it"
        );
    }

    /// A newer keyframe replaces what was held: nothing before it is of use to a receiver.
    #[test]
    fn a_newer_keyframe_replaces_the_held_frames() {
        let media = FakeCallMedia::default();
        media.screen_not_ready_for(3);
        let writer = writer_of(&media);
        assert!(writer.is_some(), "the fake session has a writer");
        let Some(writer) = writer else { return };
        let source = Arc::new(FakeEncodedShareSource::new(
            vec![
                frame(TrackKind::Screen, true, 1000),
                frame(TrackKind::Screen, false, 11),
                frame(TrackKind::Screen, true, 2000),
                frame(TrackKind::Screen, false, 21),
            ],
            EncodedShareEnd::SourceStopped,
        ));
        let (_feed, pump) = PassthroughFeed::start(source, writer, None);
        bevy::tasks::block_on(pump);
        assert_eq!(
            media.written(),
            vec![(TrackKind::Screen, 2000), (TrackKind::Screen, 21)]
        );
    }

    /// A track that stays unready for longer than the pump will hold frames for: the held
    /// frames go, the source is asked for a new keyframe, and nothing is sent before one.
    #[test]
    fn a_track_unready_for_too_long_starts_again_on_a_new_keyframe() {
        let media = FakeCallMedia::default();
        // The keyframe and one delta more than fit beside it.
        let unready = super::HELD_FRAMES_MAX.saturating_add(1);
        media.screen_not_ready_for(u64::try_from(unready).unwrap_or(u64::MAX));
        let writer = writer_of(&media);
        assert!(writer.is_some(), "the fake session has a writer");
        let Some(writer) = writer else { return };
        let mut frames = vec![frame(TrackKind::Screen, true, 1000)];
        frames.extend((0..unready).map(|_| frame(TrackKind::Screen, false, 10)));
        frames.push(frame(TrackKind::Screen, true, 2000));
        frames.push(frame(TrackKind::Screen, false, 21));
        let source = Arc::new(FakeEncodedShareSource::new(
            frames,
            EncodedShareEnd::SourceStopped,
        ));
        let (_feed, pump) =
            PassthroughFeed::start(Arc::<FakeEncodedShareSource>::clone(&source), writer, None);
        bevy::tasks::block_on(pump);
        assert_eq!(
            media.written(),
            vec![(TrackKind::Screen, 2000), (TrackKind::Screen, 21)]
        );
        assert_eq!(
            source.keyframe_requests(),
            2,
            "one at the start, one when the held frames were given up"
        );
    }

    /// Audio does not wait for the screen track.
    #[test]
    fn audio_is_not_held_with_the_video() {
        let media = FakeCallMedia::default();
        media.screen_not_ready_for(1);
        let writer = writer_of(&media);
        assert!(writer.is_some(), "the fake session has a writer");
        let Some(writer) = writer else { return };
        let source = Arc::new(FakeEncodedShareSource::new(
            vec![
                frame(TrackKind::Screen, true, 1000),
                frame(TrackKind::ScreenAudio, false, 80),
                frame(TrackKind::Screen, false, 11),
            ],
            EncodedShareEnd::SourceStopped,
        ));
        let (_feed, pump) = PassthroughFeed::start(source, writer, None);
        bevy::tasks::block_on(pump);
        assert_eq!(
            media.written(),
            vec![
                (TrackKind::ScreenAudio, 80),
                (TrackKind::Screen, 1000),
                (TrackKind::Screen, 11)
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
