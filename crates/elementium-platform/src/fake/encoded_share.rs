//! A scripted [`EncodedShareSource`].

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use futures_channel::mpsc;
use futures_util::StreamExt as _;

use super::lock;
use crate::BoxFuture;
use crate::codec::VideoCodec;
use crate::encoded_share::{EncodedMedia, EncodedShareEnd, EncodedShareSource};

/// Replays scripted frames, then ends with the reason it was told.
///
/// Counts keyframe asks. Like the real source it can end at any point, so code behind the
/// trait has to handle every [`EncodedShareEnd`].
#[derive(Debug)]
pub struct FakeEncodedShareSource {
    codec: VideoCodec,
    size: Mutex<Option<(u32, u32)>>,
    frames: Mutex<mpsc::UnboundedReceiver<EncodedMedia>>,
    feed: Mutex<Option<mpsc::UnboundedSender<EncodedMedia>>>,
    /// The reason given for when the frames run out.
    planned_end: Mutex<Option<EncodedShareEnd>>,
    ended: Mutex<Option<EncodedShareEnd>>,
    keyframe_requests: AtomicU64,
}

impl FakeEncodedShareSource {
    /// A source that delivers `frames` and then ends with `end`. H.264, 1920×1080.
    #[must_use]
    pub fn new(frames: Vec<EncodedMedia>, end: EncodedShareEnd) -> Self {
        let source = Self::open();
        for frame in frames {
            source.push(frame);
        }
        source.finish(end);
        source
    }

    /// A source that stays open until [`Self::finish`] or `stop`, delivering what
    /// [`Self::push`] feeds it. H.264, 1920×1080.
    #[must_use]
    pub fn open() -> Self {
        let (feed, frames) = mpsc::unbounded();
        Self {
            codec: VideoCodec::H264,
            size: Mutex::new(Some((1920, 1080))),
            frames: Mutex::new(frames),
            feed: Mutex::new(Some(feed)),
            planned_end: Mutex::new(None),
            ended: Mutex::new(None),
            keyframe_requests: AtomicU64::new(0),
        }
    }

    /// The size the source reports; `None` models "no keyframe yet".
    #[must_use]
    pub fn with_size(self, size: Option<(u32, u32)>) -> Self {
        *lock(&self.size) = size;
        self
    }

    /// Deliver one more frame. Ignored once finished.
    pub fn push(&self, frame: EncodedMedia) {
        if let Some(feed) = lock(&self.feed).as_ref() {
            // A closed receiver means the source was stopped; the frame is moot.
            let _ = feed.unbounded_send(frame);
        }
    }

    /// The size becomes known, as when the first SPS arrives.
    pub fn set_size(&self, size: (u32, u32)) {
        *lock(&self.size) = Some(size);
    }

    /// Ends the source at once with `end`, whether or not anyone is reading: the stream app
    /// went away before or while it was shared.
    pub fn end(&self, end: EncodedShareEnd) {
        lock(&self.ended).get_or_insert(end.clone());
        self.finish(end);
    }

    /// End after the frames already pushed, with `end`.
    pub fn finish(&self, end: EncodedShareEnd) {
        lock(&self.planned_end).get_or_insert(end);
        lock(&self.feed).take();
    }

    /// How many keyframe asks arrived.
    #[must_use]
    pub fn keyframe_requests(&self) -> u64 {
        self.keyframe_requests.load(Ordering::Relaxed)
    }
}

impl EncodedShareSource for FakeEncodedShareSource {
    fn video_codec(&self) -> VideoCodec {
        self.codec
    }

    fn size(&self) -> Option<(u32, u32)> {
        *lock(&self.size)
    }

    fn next(&self) -> BoxFuture<'_, Option<EncodedMedia>> {
        Box::pin(async move {
            let frame =
                futures_util::future::poll_fn(|cx| lock(&self.frames).poll_next_unpin(cx)).await;
            if frame.is_none() {
                let end = lock(&self.planned_end)
                    .clone()
                    .unwrap_or(EncodedShareEnd::Stopped);
                lock(&self.ended).get_or_insert(end);
            }
            frame
        })
    }

    fn request_keyframe(&self) {
        self.keyframe_requests.fetch_add(1, Ordering::Relaxed);
    }

    fn end_reason(&self) -> Option<EncodedShareEnd> {
        lock(&self.ended).clone()
    }

    fn stop(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            *lock(&self.planned_end) = Some(EncodedShareEnd::Stopped);
            // Ended as soon as it is stopped, as the real source is: nobody may be reading.
            lock(&self.ended).get_or_insert(EncodedShareEnd::Stopped);
            lock(&self.feed).take();
            // Replacing the receiver drops the frames still queued: a stopped share sends
            // nothing more.
            *lock(&self.frames) = mpsc::unbounded().1;
        })
    }
}

/// Hands out one scripted source, or refuses as told.
#[derive(Debug)]
pub struct FakeEncodedShareProvider {
    source: Mutex<Option<std::sync::Arc<FakeEncodedShareSource>>>,
    refusal: Mutex<Option<crate::encoded_share::EncodedShareOpenError>>,
    opened: AtomicU64,
}

impl FakeEncodedShareProvider {
    /// Opens to `source`, once.
    #[must_use]
    pub const fn new(source: std::sync::Arc<FakeEncodedShareSource>) -> Self {
        Self {
            source: Mutex::new(Some(source)),
            refusal: Mutex::new(None),
            opened: AtomicU64::new(0),
        }
    }

    /// Refuses the next open with `error`.
    #[must_use]
    pub const fn refusing(error: crate::encoded_share::EncodedShareOpenError) -> Self {
        Self {
            source: Mutex::new(None),
            refusal: Mutex::new(Some(error)),
            opened: AtomicU64::new(0),
        }
    }

    /// How many times it was opened.
    #[must_use]
    pub fn opened(&self) -> u64 {
        self.opened.load(Ordering::Relaxed)
    }
}

impl crate::encoded_share::EncodedShareProvider for FakeEncodedShareProvider {
    fn name(&self) -> &'static str {
        "OBS"
    }

    fn open(
        &self,
    ) -> BoxFuture<
        '_,
        Result<std::sync::Arc<dyn EncodedShareSource>, crate::encoded_share::EncodedShareOpenError>,
    > {
        self.opened.fetch_add(1, Ordering::Relaxed);
        let refusal = lock(&self.refusal).take();
        let source = lock(&self.source).take();
        Box::pin(async move {
            if let Some(error) = refusal {
                return Err(error);
            }
            source
                .map(|s| -> std::sync::Arc<dyn EncodedShareSource> { s })
                .ok_or_else(|| {
                    crate::encoded_share::EncodedShareOpenError::Platform("already opened".into())
                })
        })
    }
}
