//! The fallback for a share that arrives in a codec the call will not take (spec 012).
//!
//! Its video is decoded and the pictures go to the screen sink, where the call's screen encoder
//! encodes them in a codec the call allows, on hardware when the probe found it. The audio is
//! Opus, which every call takes, so it still goes to the transport as it is.
//!
//! Decoding goes through the platform's [`VideoDecoderFactory`], the seam the spec 010 decoder
//! sandbox wraps, so this path is sandboxed wherever remote shares are. The pump runs on its
//! own thread: a software decode of a 1080p picture would stall an async executor.

use std::sync::{Arc, Mutex, PoisonError};

use elementium_platform::BoxFuture;
use elementium_platform::call_media::{MediaWriter, TrackKind, WriteError};
use elementium_platform::capture::VideoFrameSink;
use elementium_platform::codec::{EncodedFrame, VideoDecoder};
use elementium_platform::encoded_share::{EncodedShareEnd, EncodedShareSource};
use futures_util::future::{AbortHandle, Abortable};

use super::feed::ShareFeed;
use super::publish::{ShareEnd, ShareStopError};

/// Feeds the screen sink from an [`EncodedShareSource`] through a decoder.
pub struct TranscodeFeed {
    source: Arc<dyn EncodedShareSource>,
    abort: AbortHandle,
    ended: Arc<Mutex<Option<EncodedShareEnd>>>,
}

impl std::fmt::Debug for TranscodeFeed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TranscodeFeed")
            .field("ended", &self.ended)
            .finish_non_exhaustive()
    }
}

/// Where a transcoding share's media goes.
pub struct TranscodeOutputs {
    /// The decoded pictures, to the call's screen encoder.
    pub video: VideoFrameSink,
    /// The audio, unchanged, to the transport.
    pub writer: Arc<dyn MediaWriter>,
}

impl TranscodeFeed {
    /// The feed and the pump that drives it. The caller runs the pump where blocking is fine
    /// ([`Self::spawn_thread`]); stopping the feed ends it.
    #[must_use]
    pub fn start(
        source: Arc<dyn EncodedShareSource>,
        decoder: Box<dyn VideoDecoder>,
        outputs: TranscodeOutputs,
    ) -> (Self, BoxFuture<'static, ()>) {
        let ended = Arc::new(Mutex::new(None));
        let (abort, registration) = AbortHandle::new_pair();
        let pump = Abortable::new(
            pump(Arc::clone(&source), decoder, outputs, Arc::clone(&ended)),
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

    /// Run `pump` to its end on a thread of its own.
    ///
    /// # Errors
    /// The OS refused the thread; nothing runs.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn spawn_thread(pump: BoxFuture<'static, ()>) -> std::io::Result<()> {
        std::thread::Builder::new()
            .name("share-transcode".to_owned())
            .spawn(move || bevy::tasks::block_on(pump))
            .map(drop)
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
    mut decoder: Box<dyn VideoDecoder>,
    outputs: TranscodeOutputs,
    ended: Arc<Mutex<Option<EncodedShareEnd>>>,
) {
    let (mut pictures, mut failures): (u64, u64) = (0, 0);
    // A decoder can start only on a keyframe, and after a failed picture it needs the next one.
    let mut awaiting_keyframe = true;
    source.request_keyframe();
    let mut timestamp_us: u64 = 0;
    while let Some(media) = source.next().await {
        match media.track {
            TrackKind::Screen => {
                awaiting_keyframe &= !media.keyframe;
                if awaiting_keyframe {
                    continue;
                }
                let frame = EncodedFrame {
                    data: media.data.as_bytes().to_vec(),
                    keyframe: media.keyframe,
                    timestamp_us,
                };
                // Pictures are stamped as they arrive; the encoder only needs them in order.
                timestamp_us = timestamp_us.saturating_add(1);
                match decoder.decode(&frame) {
                    Ok(picture) => {
                        pictures = pictures.saturating_add(1);
                        (outputs.video)(picture.into());
                    }
                    Err(error) => {
                        failures = failures.saturating_add(1);
                        tracing::debug!(%error, "a shared picture did not decode; waiting for a keyframe");
                        awaiting_keyframe = true;
                        source.request_keyframe();
                    }
                }
            }
            TrackKind::ScreenAudio => match outputs.writer.write(media.track, media.data) {
                Ok(()) | Err(WriteError::Full | WriteError::Unsupported { .. }) => {}
                Err(WriteError::Closed) => break,
            },
            TrackKind::Camera | TrackKind::Microphone => {}
        }
    }
    let reason = source
        .end_reason()
        .unwrap_or(EncodedShareEnd::ConnectionLost);
    tracing::info!(%reason, pictures, failures, "transcoded share ended");
    ended
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_or_insert(reason);
}

impl ShareFeed for TranscodeFeed {
    fn label(&self) -> &'static str {
        "transcode"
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
        super::passthrough::encoded_end_notice(&self.end_reason()?)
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
    use std::sync::{Arc, Mutex};

    use elementium_platform::VideoDecoderFactory as _;
    use elementium_platform::call_media::{
        CallMediaBackend as _, MediaSession as _, SfuGrant, TrackKind,
    };
    use elementium_platform::codec::{DecoderConfig, DecoderError, VideoCodec};
    use elementium_platform::encoded_share::{EncodedMedia, EncodedShareEnd};
    use elementium_platform::fake::{
        FakeCallMedia, FakeEncodedShareSource, FakeVideoDecoderFactory,
    };
    use elementium_types::{PlaintextMedia, VideoPicture};

    use super::{TranscodeFeed, TranscodeOutputs};
    use crate::share::feed::ShareFeed as _;
    use crate::share::publish::ShareEnd;

    fn frame(track: TrackKind, keyframe: bool, len: usize) -> EncodedMedia {
        EncodedMedia {
            track,
            keyframe,
            data: PlaintextMedia::from_encoder(vec![7; len]),
        }
    }

    struct Run {
        media: FakeCallMedia,
        pictures: Arc<Mutex<Vec<VideoPicture>>>,
        decoders: FakeVideoDecoderFactory,
    }

    impl Run {
        fn new() -> Self {
            Self {
                media: FakeCallMedia::default(),
                pictures: Arc::new(Mutex::new(Vec::new())),
                decoders: FakeVideoDecoderFactory::default(),
            }
        }

        /// Run `source` through a transcode feed to its end; the feed is returned.
        fn through(&self, source: Arc<FakeEncodedShareSource>) -> Option<TranscodeFeed> {
            let session = bevy::tasks::block_on(self.media.connect(SfuGrant {
                url: "wss://sfu.invalid".to_owned(),
                token: "t".to_owned(),
            }));
            let writer = session.ok().and_then(|s| s.media_writer())?;
            let decoder = self
                .decoders
                .create_decoder(DecoderConfig {
                    codec: VideoCodec::H264,
                })
                .ok()?;
            let pictures = Arc::clone(&self.pictures);
            let outputs = TranscodeOutputs {
                video: Arc::new(move |picture| {
                    if let Ok(mut pictures) = pictures.lock() {
                        pictures.push(picture);
                    }
                }),
                writer,
            };
            let (feed, pump) = TranscodeFeed::start(source, decoder, outputs);
            bevy::tasks::block_on(pump);
            Some(feed)
        }

        fn pictures(&self) -> usize {
            self.pictures.lock().map_or(0, |p| p.len())
        }
    }

    /// Video becomes pictures for the screen encoder; audio still goes to the call as it is.
    #[test]
    fn video_is_decoded_for_the_encoder_and_audio_passes_through() {
        let run = Run::new();
        let source = Arc::new(FakeEncodedShareSource::new(
            vec![
                frame(TrackKind::Screen, false, 5),
                frame(TrackKind::Screen, true, 1500),
                frame(TrackKind::ScreenAudio, false, 80),
                frame(TrackKind::Screen, false, 300),
            ],
            EncodedShareEnd::SourceStopped,
        ));
        let feed = run.through(source);
        assert!(feed.is_some(), "the fake session has a writer");
        assert_eq!(
            run.pictures(),
            2,
            "the picture before the keyframe is skipped"
        );
        assert_eq!(run.media.written(), vec![(TrackKind::ScreenAudio, 80)]);
        assert_eq!(feed.and_then(|f| f.ended()), Some(ShareEnd::SourceGone));
    }

    /// A picture that fails to decode asks the source for a keyframe and skips until it comes.
    #[test]
    fn a_failed_picture_waits_for_the_next_keyframe() {
        let run = Run::new();
        run.decoders.decode.set(DecoderError::Decode {
            source: "corrupt".into(),
        });
        let source = Arc::new(FakeEncodedShareSource::new(
            vec![
                frame(TrackKind::Screen, true, 10),
                frame(TrackKind::Screen, false, 10),
                frame(TrackKind::Screen, true, 10),
            ],
            EncodedShareEnd::SourceStopped,
        ));
        let _feed = run.through(Arc::clone(&source));
        assert_eq!(run.pictures(), 1, "only the second keyframe decodes");
        assert_eq!(
            source.keyframe_requests(),
            2,
            "one at the start, one after the failure"
        );
    }

    /// Stopping ends the pump and the source, and reads as the user's stop.
    #[test]
    fn stopping_stops_the_source() {
        let run = Run::new();
        let source = Arc::new(FakeEncodedShareSource::open());
        let session = bevy::tasks::block_on(run.media.connect(SfuGrant {
            url: "wss://sfu.invalid".to_owned(),
            token: "t".to_owned(),
        }));
        let writer = session.ok().and_then(|s| s.media_writer());
        let decoder = run
            .decoders
            .create_decoder(DecoderConfig {
                codec: VideoCodec::H264,
            })
            .ok();
        let (Some(writer), Some(decoder)) = (writer, decoder) else {
            return;
        };
        let outputs = TranscodeOutputs {
            video: Arc::new(|_picture| {}),
            writer,
        };
        let (feed, pump) = TranscodeFeed::start(
            Arc::<FakeEncodedShareSource>::clone(&source),
            decoder,
            outputs,
        );
        let feed: Box<dyn crate::share::feed::ShareFeed> = Box::new(feed);
        assert!(bevy::tasks::block_on(feed.stop()).is_ok());
        bevy::tasks::block_on(pump);
        assert_eq!(
            elementium_platform::encoded_share::EncodedShareSource::end_reason(&*source),
            Some(EncodedShareEnd::Stopped)
        );
    }
}
