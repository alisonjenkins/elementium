//! Share sources that hand over video and audio already encoded.
//!
//! A captured share hands the app raw pictures and the app encodes them. Some sources have
//! already paid for the encode: OBS streaming its program output over WHIP (spec 012) sends
//! H.264 and Opus. Re-encoding that would cost exactly what the feature exists to save, so
//! such a source yields encoded frames that go to the call's
//! [`MediaWriter`](crate::MediaWriter) as they are.

use elementium_types::PlaintextMedia;

use crate::call_media::TrackKind;
use crate::codec::VideoCodec;
use crate::{BoxFuture, MaybeSend, MaybeSync};

/// One encoded frame of a share: Annex B H.264 access unit for video, one Opus packet for
/// audio.
#[derive(Debug)]
pub struct EncodedMedia {
    /// [`TrackKind::Screen`] or [`TrackKind::ScreenAudio`].
    pub track: TrackKind,
    /// Whether a decoder can start here. Always `false` for audio.
    pub keyframe: bool,
    pub data: PlaintextMedia,
}

/// Why an encoded source stopped delivering.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EncodedShareEnd {
    /// The far end said it was done (OBS pressed "Stop Streaming").
    #[error("the source stopped sending")]
    SourceStopped,
    /// The media connection to the source dropped.
    #[error("the connection to the source was lost")]
    ConnectionLost,
    /// Nothing arrived for too long.
    #[error("the source sent nothing for {seconds} s")]
    NoMedia { seconds: u64 },
    /// The source sent something a call cannot carry as is; `reason` says what, in words a
    /// user can act on (for example "B-frames are on").
    #[error("the source's stream cannot be shared: {reason}")]
    Unsupported { reason: String },
    /// This side stopped it.
    #[error("the share was stopped")]
    Stopped,
}

/// A share source whose frames arrive encoded.
pub trait EncodedShareSource: MaybeSend + MaybeSync {
    /// The codec of the video it delivers.
    fn video_codec(&self) -> VideoCodec;

    /// The coded picture size, once the first keyframe has said; `None` before.
    fn size(&self) -> Option<(u32, u32)>;

    /// The next frame, or `None` once the source has ended; [`Self::end_reason`] then says
    /// why. Frames come in the order they are to be sent.
    fn next(&self) -> BoxFuture<'_, Option<EncodedMedia>>;

    /// Ask the source for a keyframe. Cheap and never blocks: asks close together coalesce.
    fn request_keyframe(&self);

    /// Why the source ended, once [`Self::next`] has returned `None`.
    fn end_reason(&self) -> Option<EncodedShareEnd>;

    /// Stop the source and release what it holds (sockets, threads). Idempotent.
    fn stop(&self) -> BoxFuture<'_, ()>;
}

/// An encoded share source could not be opened.
#[derive(Debug, thiserror::Error)]
pub enum EncodedShareOpenError {
    /// The feature is switched off in settings.
    #[error("sharing from this source is turned off in settings")]
    Disabled,
    /// It needs a secret the user has not made yet (OBS's stream key).
    #[error("it is not set up yet; make a stream key in settings first")]
    NotSetUp,
    /// The port it listens on is taken or not allowed.
    #[error("port {port} cannot be used; pick another in settings")]
    PortUnavailable {
        port: u16,
        #[source]
        source: crate::BoxError,
    },
    /// Anything else the platform could not do.
    #[error("the source could not be opened")]
    Platform(#[source] crate::BoxError),
}

/// Opens an [`EncodedShareSource`] when the user asks to share from it. Linux: OBS over WHIP.
pub trait EncodedShareProvider: MaybeSend + MaybeSync {
    /// What the user is told they are sharing ("OBS").
    fn name(&self) -> &str;

    /// Start listening for the source. It is live once it delivers frames.
    ///
    /// # Errors
    /// [`EncodedShareOpenError`] when it is turned off or cannot listen.
    fn open(
        &self,
    ) -> BoxFuture<'_, Result<std::sync::Arc<dyn EncodedShareSource>, EncodedShareOpenError>>;
}

#[cfg(test)]
mod tests {
    use elementium_types::PlaintextMedia;

    use super::{EncodedMedia, EncodedShareEnd, EncodedShareSource};
    use crate::call_media::TrackKind;
    use crate::fake::FakeEncodedShareSource;

    fn frame(track: TrackKind, keyframe: bool, byte: u8) -> EncodedMedia {
        EncodedMedia {
            track,
            keyframe,
            data: PlaintextMedia::from_encoder(vec![byte]),
        }
    }

    /// The fake replays its frames in order, then ends with the reason it was given.
    #[test]
    fn the_fake_replays_then_ends_with_its_reason() {
        let source = FakeEncodedShareSource::new(
            vec![
                frame(TrackKind::Screen, true, 1),
                frame(TrackKind::ScreenAudio, false, 2),
            ],
            EncodedShareEnd::SourceStopped,
        );
        let first = futures_executor::block_on(source.next());
        assert!(matches!(
            first,
            Some(EncodedMedia {
                track: TrackKind::Screen,
                keyframe: true,
                ..
            })
        ));
        let second = futures_executor::block_on(source.next());
        assert!(matches!(
            second,
            Some(EncodedMedia {
                track: TrackKind::ScreenAudio,
                ..
            })
        ));
        assert_eq!(source.end_reason(), None, "not ended until next says so");
        assert!(futures_executor::block_on(source.next()).is_none());
        assert_eq!(source.end_reason(), Some(EncodedShareEnd::SourceStopped));
    }

    /// Keyframe asks are counted, so a test can show they reach the source.
    #[test]
    fn the_fake_counts_keyframe_requests() {
        let source = FakeEncodedShareSource::new(Vec::new(), EncodedShareEnd::Stopped);
        source.request_keyframe();
        source.request_keyframe();
        assert_eq!(source.keyframe_requests(), 2);
    }

    /// Stopping ends it at once with `Stopped`, whatever frames were left.
    #[test]
    fn stopping_the_fake_ends_it() {
        let source = FakeEncodedShareSource::new(
            vec![frame(TrackKind::Screen, true, 1)],
            EncodedShareEnd::SourceStopped,
        );
        futures_executor::block_on(source.stop());
        assert!(futures_executor::block_on(source.next()).is_none());
        assert_eq!(source.end_reason(), Some(EncodedShareEnd::Stopped));
    }
}
