//! The sharer's own picture of a passthrough share (spec 012).
//!
//! A passthrough share sends OBS's H.264 as it is, so nothing in Photon ever holds a picture
//! of it and the sharer's own tile stayed black. Alison chose a full live preview
//! (2026-12-01): every frame is decoded for the self-view, accepting the decode cost.
//!
//! Decoding goes through the platform's [`VideoDecoderFactory`], the seam the spec 010
//! sandbox wraps, and runs on a thread of its own so a slow decode never holds up the frames
//! going to the call. Frames reach that thread through a short queue; when it falls behind,
//! frames are dropped and it picks up again at the next keyframe, so the preview can stutter
//! but the share cannot.
//!
//! [`VideoDecoderFactory`]: elementium_platform::VideoDecoderFactory

use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

use elementium_platform::call_media::FrameSlot;
use elementium_platform::codec::{EncodedFrame, VideoDecoder};

/// Frames waiting for the decoder. Short: a preview behind by more than this is better off
/// skipping to the next keyframe than catching up.
const QUEUE: usize = 4;

/// Hands a passthrough share's frames to a decoder that draws the sharer's own tile.
#[derive(Debug)]
pub struct SelfPreview {
    frames: SyncSender<EncodedFrame>,
    /// A frame was dropped, so the decoder can make nothing of what follows until a keyframe.
    resync: bool,
    timestamp_us: u64,
}

impl SelfPreview {
    /// Start decoding into `slot` with `decoder`, on a thread of its own. The thread ends when
    /// this is dropped.
    ///
    /// # Errors
    /// The OS refused the thread, or this is the browser, which has none.
    pub fn start(decoder: Box<dyn VideoDecoder>, slot: FrameSlot) -> std::io::Result<Self> {
        let (frames, queue) = sync_channel(QUEUE);
        spawn(move || decode(decoder, &queue, &slot))?;
        Ok(Self {
            frames,
            resync: true,
            timestamp_us: 0,
        })
    }

    /// Offer one video frame. Never waits: a frame the decoder has no room for is dropped.
    pub fn offer(&mut self, data: &[u8], keyframe: bool) {
        self.resync &= !keyframe;
        if self.resync {
            return;
        }
        self.timestamp_us = self.timestamp_us.saturating_add(1);
        let frame = EncodedFrame {
            data: data.to_vec(),
            keyframe,
            timestamp_us: self.timestamp_us,
        };
        // Full: the decoder is behind. Disconnected: it gave up and logged why. Either way
        // nothing it is handed can decode until a keyframe arrives.
        if self.frames.try_send(frame).is_err() {
            self.resync = true;
        }
    }
}

fn decode(mut decoder: Box<dyn VideoDecoder>, queue: &Receiver<EncodedFrame>, slot: &FrameSlot) {
    let (mut pictures, mut failures): (u64, u64) = (0, 0);
    let mut awaiting_keyframe = true;
    while let Ok(frame) = queue.recv() {
        awaiting_keyframe &= !frame.keyframe;
        if awaiting_keyframe {
            continue;
        }
        match decoder.decode(&frame) {
            Ok(picture) => {
                pictures = pictures.saturating_add(1);
                slot.put(picture);
            }
            Err(error) => {
                failures = failures.saturating_add(1);
                tracing::debug!(%error, "a self-view picture did not decode; waiting for a keyframe");
                awaiting_keyframe = true;
            }
        }
    }
    tracing::info!(pictures, failures, "passthrough self-view ended");
}

#[cfg(not(target_arch = "wasm32"))]
fn spawn(work: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("share-self-view".to_owned())
        .spawn(work)
        .map(drop)
}

/// The browser has no threads to decode on; a stream share never gets this far there. No
/// `Send` bound: the browser's decoders are not `Send`, and nothing here crosses a thread.
#[cfg(target_arch = "wasm32")]
fn spawn(work: impl FnOnce() + 'static) -> std::io::Result<()> {
    drop(work);
    Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
}

#[cfg(all(test, feature = "fake"))]
mod tests {
    #![allow(clippy::expect_used)]

    use std::time::Duration;

    use elementium_platform::VideoDecoderFactory as _;
    use elementium_platform::call_media::FrameSlot;
    use elementium_platform::codec::{DecoderConfig, VideoCodec};
    use elementium_platform::fake::FakeVideoDecoderFactory;

    use super::SelfPreview;

    fn wait_for_picture(slot: &FrameSlot) -> bool {
        // A thousand 5 ms waits: five seconds for the decoder thread to answer.
        for _ in 0..1000 {
            if slot.take().is_some() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    fn preview(slot: &FrameSlot) -> SelfPreview {
        let decoder = FakeVideoDecoderFactory::default()
            .create_decoder(DecoderConfig {
                codec: VideoCodec::H264,
            })
            .expect("the fake factory decodes H.264");
        SelfPreview::start(decoder, slot.clone()).expect("a thread starts")
    }

    /// From the first keyframe on, the sharer's own tile gets pictures.
    #[test]
    fn a_keyframe_puts_a_picture_in_the_self_view() {
        let slot = FrameSlot::default();
        let mut preview = preview(&slot);
        preview.offer(&[0, 0, 0, 1, 0x65, 0x88], true);
        assert!(wait_for_picture(&slot), "the self-view got a picture");
    }

    /// Frames before the first keyframe are not decodable and are not offered to the decoder.
    #[test]
    fn nothing_is_shown_before_a_keyframe() {
        let slot = FrameSlot::default();
        let mut preview = preview(&slot);
        preview.offer(&[0, 0, 0, 1, 0x41, 0x9a], false);
        std::thread::sleep(Duration::from_millis(50));
        assert!(slot.take().is_none(), "a delta frame alone shows nothing");
    }
}
