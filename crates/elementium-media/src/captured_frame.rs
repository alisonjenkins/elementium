//! A frame as it arrives, which is not always pixels.
//!
//! Capture used to hand over `I420Frame` and nothing else, which meant every MJPEG frame was
//! decoded on the CPU before anything could look at it. That decode is the largest single
//! cost in the application — profiling put it at 37.6% of the capture path — and on a
//! machine whose GPU can decode JPEG it is entirely avoidable, but only if the compressed
//! bytes survive long enough to reach the encoder.
//!
//! So a frame is either decoded pixels or the JPEG it came as, and the consumer decides.
//! An encoder that can take the compressed bytes takes them; anything that needs pixels
//! asks, and pays for the decode at that point.
//!
//! # The preview still costs something
//!
//! The self-view needs pixels whatever the encoder does, so on the accelerated path a
//! frame that reaches the encoder untouched is still decoded for the preview. Two things
//! make that acceptable: the preview is rate-limited well below capture, so at 60fps most
//! frames are never decoded at all, and it is decoded once and halved.

use elementium_types::{I420Frame, VideoFrame};

/// A frame from a capture source.
#[derive(Debug, Clone)]
pub enum CapturedFrame {
    /// Decoded pixels, ready for anything.
    Planar(I420Frame),
    /// One complete baseline JPEG, undecoded.
    ///
    /// Produced when the negotiated encoder can decode it in hardware, or when the
    /// consumer asked for it (`CaptureRequest::deliver_mjpeg`) because it decodes to a
    /// format of its own. Otherwise carrying compressed bytes to a consumer would only move
    /// the decode, not remove it.
    Mjpeg {
        data: Vec<u8>,
        width: u32,
        height: u32,
    },
}

impl CapturedFrame {
    /// The frame's width in pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        match self {
            Self::Planar(frame) => frame.width(),
            Self::Mjpeg { width, .. } => *width,
        }
    }

    /// The frame's height in pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        match self {
            Self::Planar(frame) => frame.height(),
            Self::Mjpeg { height, .. } => *height,
        }
    }

    /// The compressed bytes, if this frame still has them.
    #[must_use]
    pub const fn mjpeg(&self) -> Option<&[u8]> {
        match self {
            Self::Planar(_) => None,
            Self::Mjpeg { data, .. } => Some(data.as_slice()),
        }
    }

    /// The frame as pixels, decoding it if necessary.
    ///
    /// Returns `None` only if the JPEG cannot be decoded, which for a frame that arrived
    /// from a camera means it was truncated or corrupt.
    #[must_use]
    pub fn to_planar(&self) -> Option<I420Frame> {
        match self {
            Self::Planar(frame) => Some(frame.clone()),
            Self::Mjpeg { data, .. } => crate::pipewire_capture::decode_mjpeg_to_i420(data),
        }
    }

    /// The frame as RGBA, decoding a JPEG straight to it.
    ///
    /// For a consumer that wants RGBA: one decode, with no I420 in between to convert.
    /// Returns `None` only if the JPEG cannot be decoded.
    #[must_use]
    pub fn to_rgba(&self) -> Option<VideoFrame> {
        match self {
            Self::Planar(frame) => Some(elementium_codec::pixel_convert::i420_to_rgba(frame)),
            Self::Mjpeg { data, .. } => {
                let (width, height, data) = crate::mjpeg::decode_to_rgba(data)?;
                Some(VideoFrame {
                    width,
                    height,
                    data,
                    timestamp_us: 0,
                })
            }
        }
    }

    /// The frame as pixels at half size, for the self-view.
    ///
    /// Half size because that is what the preview displays. A JPEG is decoded at full size
    /// and then halved, which costs far less than the decode itself.
    #[must_use]
    pub fn to_preview(&self) -> Option<I420Frame> {
        match self {
            Self::Planar(frame) => {
                Some(elementium_codec::halve_i420(frame).unwrap_or_else(|| frame.clone()))
            }
            Self::Mjpeg { data, .. } => crate::pipewire_capture::decode_mjpeg_half_scale(data),
        }
    }
}

impl From<I420Frame> for CapturedFrame {
    fn from(frame: I420Frame) -> Self {
        Self::Planar(frame)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::indexing_slicing, clippy::arithmetic_side_effects)]

    use super::CapturedFrame;
    use jpeg_encoder::{ColorType, Encoder};

    fn red_jpeg(width: u16, height: u16) -> Vec<u8> {
        let pixels = [220_u8, 30, 30].repeat(usize::from(width) * usize::from(height));
        let mut out = Vec::new();
        Encoder::new(&mut out, 90)
            .encode(&pixels, width, height, ColorType::Rgb)
            .expect("encode fixture");
        out
    }

    #[test]
    fn an_mjpeg_frame_decodes_straight_to_rgba() {
        let frame = CapturedFrame::Mjpeg {
            data: red_jpeg(64, 48),
            width: 64,
            height: 48,
        };
        let rgba = frame.to_rgba().expect("decodes");
        assert_eq!((rgba.width, rgba.height), (64, 48));
        assert_eq!(rgba.data.len(), 64 * 48 * 4);
        let px = &rgba.data[(24 * 64 + 32) * 4..][..4];
        assert!(px[0] > 180 && px[1] < 70 && px[2] < 70 && px[3] == 255, "{px:?}");
    }

    #[test]
    fn a_corrupt_mjpeg_frame_gives_none() {
        let frame = CapturedFrame::Mjpeg {
            data: vec![0xFF, 0xD8, 0xFF, 0x00, 1, 2, 3],
            width: 64,
            height: 48,
        };
        assert!(frame.to_rgba().is_none());
    }
}
