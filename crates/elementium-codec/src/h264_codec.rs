//! Software H.264 decode, so a peer publishing H.264 is a picture rather than a black tile.
//!
//! The encoder side has had a VAAPI H.264 path for a while. The decoder side knew only VP8,
//! so `NegotiatedDecoder::new(VideoCodec::H264)` returned "no decoder available for H264 on
//! this build" and the track was received, decrypted, and thrown away.
//!
//! **Software, deliberately, even though the VAAPI plumbing already exists here.** Decode is
//! the side that must not fail: a machine with no GPU driver, or a driver that encodes H.264
//! but does not decode it, still has to show the picture. A decoder available only where the
//! encoder is would leave exactly the black tile this removes, on exactly the machines least
//! able to diagnose it.

use elementium_types::media::{I420Frame, PlaintextMedia};
use openh264::decoder::Decoder;
use openh264::formats::YUVSource;
use openh264::nal_units;

use crate::codec_error::{Codec, CodecError, CodecErrorKind};
use crate::video::{EncodedFrame, VideoCodec, VideoDecoder, VideoEncoder};

/// An H.264 decoder.
pub struct H264Decoder {
    inner: Decoder,
    /// Set once the first frame has been produced, to log the geometry exactly once.
    reported: bool,
}

impl H264Decoder {
    /// Create a new H.264 decoder.
    ///
    /// # Errors
    ///
    /// Returns [`CodecError`] if openh264 fails to initialise.
    pub fn new() -> Result<Self, CodecError> {
        let inner = Decoder::new()
            .map_err(|e| CodecError::new(Codec::H264Software, CodecErrorKind::Openh264(e)))?;
        Ok(Self {
            inner,
            reported: false,
        })
    }

    /// Decode one packet, returning whatever frames it completed.
    ///
    /// # Errors
    ///
    /// Returns an error if the packet cannot be split into NAL units at all. A packet that
    /// merely fails to complete a picture is not an error -- see below.
    pub fn decode(&mut self, data: &PlaintextMedia) -> Result<Vec<I420Frame>, CodecError> {
        let bytes = data.as_bytes();
        if bytes.is_empty() {
            return Ok(Vec::new());
        }

        let mut frames = Vec::new();
        // Fed one NAL unit at a time rather than as a whole access unit. openh264's
        // `decode` expects a single NAL and returns `Ok(None)` until it has enough to emit
        // a picture, which is also what makes parameter sets (SPS/PPS) arriving in their own
        // packets work without special-casing them.
        for nal in nal_units(bytes) {
            match self.inner.decode(nal) {
                Ok(Some(yuv)) => {
                    let (width, height) = yuv.dimensions();
                    let (pic_w, pic_h) = (
                        u32::try_from(width).map_err(|source| {
                            CodecError::new(
                                Codec::H264Software,
                                CodecErrorKind::ImplausibleGeometry {
                                    field: "width",
                                    source,
                                },
                            )
                        })?,
                        u32::try_from(height).map_err(|source| {
                            CodecError::new(
                                Codec::H264Software,
                                CodecErrorKind::ImplausibleGeometry {
                                    field: "height",
                                    source,
                                },
                            )
                        })?,
                    );
                    if !self.reported {
                        self.reported = true;
                        tracing::info!(
                            width = pic_w,
                            height = pic_h,
                            "H264 decoder produced its first frame"
                        );
                    }
                    // Copied row by row, honouring openh264's strides.
                    //
                    // Its planes are padded: the stride is the allocation's width, which is
                    // wider than the picture. Handing those slices straight to
                    // `from_planes`, which packs rows at exactly `width`, skews every row
                    // after the first by the padding -- a picture that is the right size,
                    // the right colours and the wrong shape. Found by decoding the same
                    // stream in hardware and comparing, which is the only reason it was
                    // ever noticed: the frame looked entirely plausible on its own.
                    let (y_stride, u_stride, v_stride) = yuv.strides();
                    let packed = |plane: &[u8], stride: usize, width: usize, rows: usize| {
                        let mut out = Vec::with_capacity(width.saturating_mul(rows));
                        for row in 0..rows {
                            let start = row.saturating_mul(stride);
                            match plane.get(start..start.saturating_add(width)) {
                                Some(line) => out.extend_from_slice(line),
                                None => return None,
                            }
                        }
                        Some(out)
                    };
                    let (cw, ch) = (width.div_ceil(2), height.div_ceil(2));
                    let (Some(luma), Some(chroma_b), Some(chroma_r)) = (
                        packed(yuv.y(), y_stride, width, height),
                        packed(yuv.u(), u_stride, cw, ch),
                        packed(yuv.v(), v_stride, cw, ch),
                    ) else {
                        return Err(CodecError::new(
                            Codec::H264Software,
                            CodecErrorKind::PlaneStrideMismatch,
                        ));
                    };
                    let frame = I420Frame::from_planes(
                        pic_w, pic_h, &luma, &chroma_b, &chroma_r,
                        // Zero, as the VP8 decoder does. A decoded frame's presentation
                        // time comes from the RTP timestamp on the receive path, not from
                        // the codec, and inventing one here would put a second, disagreeing
                        // clock into the pipeline.
                        0,
                    )
                    .ok_or_else(|| {
                        CodecError::new(
                            Codec::H264Software,
                            CodecErrorKind::GeometryMismatch {
                                width: pic_w,
                                height: pic_h,
                            },
                        )
                    })?;
                    frames.push(frame);
                }
                // No picture yet. Normal: a frame spans several NAL units, and parameter
                // sets produce none at all. Treating this as an error would make every
                // healthy stream look broken.
                Ok(None) => {}
                Err(e) => {
                    // Logged and skipped rather than returned. A single corrupt NAL unit
                    // must not stop the stream: the next keyframe recovers it, and failing
                    // the whole packet would tear down a call over one lost packet.
                    tracing::debug!(
                        nal_len = nal.len(),
                        error = %e,
                        "H264 decode: skipping a NAL unit the decoder rejected"
                    );
                }
            }
        }
        Ok(frames)
    }
}

impl VideoDecoder for H264Decoder {
    fn codec(&self) -> VideoCodec {
        VideoCodec::H264
    }

    fn decode(&mut self, data: &PlaintextMedia) -> Result<Vec<I420Frame>, CodecError> {
        Self::decode(self, data)
    }
}

/// Software H.264, for when the GPU encoder that was planned cannot start.
///
/// A track's codec is fixed when it is published: the SFU registers it and every subscriber
/// expects that codec on the wire. So when calls send H.264 because the machine has a VAAPI
/// encoder, a VAAPI failure later (a driver that refuses a size, a GPU reset) must not mean
/// switching to VP8, which no subscriber of this track can decode. It means H.264 from the
/// CPU instead: the same codec, the same Constrained Baseline profile, more CPU.
///
/// openh264 is C++, but what it reads here is the user's own captured picture, never media
/// from another participant, and only through the crate's safe API.
pub struct H264Encoder {
    inner: openh264::encoder::Encoder,
    width: u32,
    height: u32,
    keyframe_wanted: bool,
    pts: i64,
}

impl H264Encoder {
    /// An encoder for `width` x `height` at about `bitrate_kbps`.
    ///
    /// # Errors
    ///
    /// Returns [`CodecError`] when a side is zero or odd (4:2:0 needs even sides), or when
    /// openh264 fails to initialise.
    pub fn new(
        width: u32,
        height: u32,
        bitrate_kbps: u32,
        max_framerate: u32,
    ) -> Result<Self, CodecError> {
        use openh264::encoder::{
            BitRate, EncoderConfig, FrameRate, Profile, RateControlMode, UsageType,
        };
        if width == 0 || height == 0 || !width.is_multiple_of(2) || !height.is_multiple_of(2) {
            return Err(CodecError::new(
                Codec::H264Software,
                CodecErrorKind::GeometryMismatch { width, height },
            ));
        }
        let config = EncoderConfig::new()
            .bitrate(BitRate::from_bps(bitrate_kbps.saturating_mul(1000)))
            .max_frame_rate(FrameRate::from_hz(f32::from(
                u16::try_from(max_framerate.max(1)).unwrap_or(u16::MAX),
            )))
            .usage_type(UsageType::CameraVideoRealTime)
            .rate_control_mode(RateControlMode::Bitrate)
            // What every browser and Element Call decode, and what the VAAPI path sends.
            .profile(Profile::Baseline)
            .skip_frames(true);
        let inner = openh264::encoder::Encoder::with_api_config(
            openh264::OpenH264API::from_source(),
            config,
        )
        .map_err(|e| CodecError::new(Codec::H264Software, CodecErrorKind::Openh264(e)))?;
        Ok(Self {
            inner,
            width,
            height,
            keyframe_wanted: true,
            pts: 0,
        })
    }

    /// Encode one picture.
    ///
    /// # Errors
    ///
    /// [`CodecErrorKind::SizeMismatch`] when `frame` is not the configured size, or the
    /// openh264 error when it refuses the picture.
    pub fn encode(&mut self, frame: &I420Frame) -> Result<Vec<EncodedFrame>, CodecError> {
        if (frame.width(), frame.height()) != (self.width, self.height) {
            return Err(CodecError::new(
                Codec::H264Software,
                CodecErrorKind::SizeMismatch {
                    expected: (self.width, self.height),
                    actual: (frame.width(), frame.height()),
                },
            ));
        }
        if std::mem::take(&mut self.keyframe_wanted) {
            self.inner.force_intra_frame();
        }
        let stream = self
            .inner
            .encode(&Planes(frame))
            .map_err(|e| CodecError::new(Codec::H264Software, CodecErrorKind::Openh264(e)))?;
        let is_keyframe = matches!(
            stream.frame_type(),
            openh264::encoder::FrameType::IDR | openh264::encoder::FrameType::I
        );
        let data = stream.to_vec();
        let pts = self.pts;
        self.pts = self.pts.saturating_add(1);
        if data.is_empty() {
            // Rate control skipped the picture.
            return Ok(Vec::new());
        }
        Ok(vec![EncodedFrame {
            data: PlaintextMedia::from_encoder(data),
            is_keyframe,
            pts,
        }])
    }
}

impl VideoEncoder for H264Encoder {
    fn codec(&self) -> VideoCodec {
        VideoCodec::H264
    }

    fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn encode(&mut self, frame: &I420Frame) -> Result<Vec<EncodedFrame>, CodecError> {
        Self::encode(self, frame)
    }

    fn request_keyframe(&mut self) {
        self.keyframe_wanted = true;
    }

    fn set_bitrate(&mut self, _kbps: u32) -> Result<(), CodecError> {
        // openh264's safe API fixes the rate at creation; the pipeline does not retarget.
        Ok(())
    }
}

/// An [`I420Frame`] as openh264 reads it, strides and all, without copying the planes.
struct Planes<'a>(&'a I420Frame);

impl YUVSource for Planes<'_> {
    fn dimensions(&self) -> (usize, usize) {
        (
            usize::try_from(self.0.width()).unwrap_or(0),
            usize::try_from(self.0.height()).unwrap_or(0),
        )
    }

    fn strides(&self) -> (usize, usize, usize) {
        (self.0.y_stride(), self.0.uv_stride(), self.0.uv_stride())
    }

    fn y(&self) -> &[u8] {
        self.0.y()
    }

    fn u(&self) -> &[u8] {
        self.0.u()
    }

    fn v(&self) -> &[u8] {
        self.0.v()
    }
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests {
    use super::{H264Decoder, H264Encoder};
    use crate::video::{EncodedFrame, VideoCodec, VideoDecoder, VideoEncoder};
    use elementium_types::media::{I420Frame, PlaintextMedia};

    fn packet(bytes: &[u8]) -> PlaintextMedia {
        PlaintextMedia::from_decrypted(bytes.to_vec())
    }

    #[test]
    fn it_reports_the_codec_it_decodes() {
        let d = H264Decoder::new().expect("decoder");
        assert_eq!(VideoDecoder::codec(&d), VideoCodec::H264);
    }

    /// An empty packet is not an error and must not reach the decoder.
    #[test]
    fn an_empty_packet_produces_nothing() {
        let mut d = H264Decoder::new().expect("decoder");
        let out = d
            .decode(&packet(&[]))
            .expect("empty packet is not an error");
        assert!(out.is_empty());
    }

    /// A packet that completes no picture is the normal case, not a failure.
    ///
    /// This is the distinction that matters most in this file: if "no frame yet" were an
    /// error, every healthy stream would report an error on most of its packets, and the
    /// real errors would be unreadable among them.
    #[test]
    fn a_packet_that_completes_no_picture_is_not_an_error() {
        let mut d = H264Decoder::new().expect("decoder");
        // A NAL unit with a valid start code whose payload completes nothing.
        let out = d
            .decode(&packet(&[0, 0, 0, 1, 0x67, 0x42, 0x00, 0x0a]))
            .expect("an incomplete picture is not an error");
        assert!(out.is_empty());
    }

    /// Garbage must be survivable. A corrupt NAL unit loses a frame, not the call.
    #[test]
    fn a_rejected_nal_unit_does_not_fail_the_packet() {
        let mut d = H264Decoder::new().expect("decoder");
        let out = d
            .decode(&packet(&[0, 0, 0, 1, 0xff, 0xff, 0xff, 0xff, 0xff]))
            .expect("a corrupt NAL unit must not fail the whole packet");
        assert!(out.is_empty());
    }

    /// 64x48 with a checkerboard, on padded strides so the encoder reads strides, not widths.
    fn padded_picture() -> I420Frame {
        let (w, h, ys, uvs) = (64usize, 48usize, 80usize, 48usize);
        let mut data = vec![128u8; ys * h + uvs * (h / 2) * 2];
        for row in 0..h {
            for col in 0..w {
                data[row * ys + col] = if (col / 8 + row / 8) % 2 == 0 {
                    220
                } else {
                    30
                };
            }
        }
        I420Frame::from_padded(64, 48, data, ys, uvs, 0).expect("fixture")
    }

    fn decode_all(decoder: &mut H264Decoder, packets: &[EncodedFrame]) -> Vec<I420Frame> {
        packets
            .iter()
            .flat_map(|p| decoder.decode(&p.data).expect("decode"))
            .collect()
    }

    #[test]
    fn the_software_encoder_makes_pictures_the_decoder_shows() {
        let mut encoder = H264Encoder::new(64, 48, 300, 30).expect("encoder");
        assert_eq!(VideoEncoder::codec(&encoder), VideoCodec::H264);
        let mut decoder = H264Decoder::new().expect("decoder");
        let first = VideoEncoder::encode(&mut encoder, &padded_picture()).expect("encode");
        assert!(
            first.first().is_some_and(|p| p.is_keyframe),
            "starts on a keyframe"
        );
        let mut shown = decode_all(&mut decoder, &first);
        for _ in 0..3 {
            let next = VideoEncoder::encode(&mut encoder, &padded_picture()).expect("encode");
            shown.extend(decode_all(&mut decoder, &next));
        }
        assert!(!shown.is_empty(), "no picture came back");
        for frame in &shown {
            assert_eq!((frame.width(), frame.height()), (64, 48));
            // The checkerboard survives: a dark and a light square.
            let (dark, light) = (frame.y()[8], frame.y()[0]);
            assert!(light > 150 && dark < 100, "light {light} dark {dark}");
        }
    }

    #[test]
    fn a_keyframe_request_is_honoured() {
        let mut encoder = H264Encoder::new(64, 48, 300, 30).expect("encoder");
        for _ in 0..3 {
            VideoEncoder::encode(&mut encoder, &padded_picture()).expect("encode");
        }
        encoder.request_keyframe();
        let out = VideoEncoder::encode(&mut encoder, &padded_picture()).expect("encode");
        assert!(out.first().is_some_and(|p| p.is_keyframe));
    }

    #[test]
    fn odd_or_empty_sizes_and_wrong_pictures_are_refused() {
        assert!(H264Encoder::new(0, 48, 300, 30).is_err());
        assert!(H264Encoder::new(63, 48, 300, 30).is_err());
        assert!(H264Encoder::new(64, 47, 300, 30).is_err());
        let mut encoder = H264Encoder::new(32, 32, 300, 30).expect("encoder");
        assert!(VideoEncoder::encode(&mut encoder, &padded_picture()).is_err());
    }
}

/// Round trip against a real encoder, which is the only test that proves a picture arrives.
///
/// Every other test in this file asserts a *negative* -- an empty packet, a NAL unit that
/// completes nothing, garbage. All of them would pass against a decoder that always returned
/// no frames, which is precisely the black tile this decoder exists to remove.
#[cfg(all(test, target_os = "linux", feature = "vaapi"))]
#[allow(
    clippy::expect_used,
    clippy::arithmetic_side_effects,
    clippy::as_conversions
)]
mod roundtrip_tests {
    use super::H264Decoder;
    use crate::video::VideoEncoder;
    use elementium_types::media::I420Frame;

    const WIDTH: u32 = 320;
    const HEIGHT: u32 = 240;

    /// A frame with structure, not a flat colour: a flat frame survives almost any bug.
    fn test_frame() -> I420Frame {
        let (cols, rows) = (WIDTH as usize, HEIGHT as usize);
        let mut luma = vec![0u8; cols * rows];
        for (i, px) in luma.iter_mut().enumerate() {
            let (col, row) = (i % cols, i / cols);
            *px = if (col / 16 + row / 16) % 2 == 0 {
                200
            } else {
                40
            };
        }
        let chroma_b = vec![110u8; (cols / 2) * (rows / 2)];
        let chroma_r = vec![140u8; (cols / 2) * (rows / 2)];
        I420Frame::from_planes(WIDTH, HEIGHT, &luma, &chroma_b, &chroma_r, 0)
            .expect("fixture frame")
    }

    #[test]
    fn a_frame_from_the_hardware_encoder_decodes_back_to_a_picture() {
        let Ok(mut encoder) = crate::vaapi::H264Encoder::new(WIDTH, HEIGHT, 1_000) else {
            eprintln!("skipping: no VAAPI H.264 encoder on this machine");
            return;
        };
        let mut decoder = H264Decoder::new().expect("decoder");

        // Several frames: the first carries the parameter sets, and a decoder that only
        // works on frame one is a decoder that shows one picture and then freezes.
        let mut pictures = 0;
        for _ in 0..3 {
            let packets = VideoEncoder::encode(&mut encoder, &test_frame()).expect("encode");
            for packet in packets {
                let frames = decoder.decode(&packet.data).expect("decode");
                for frame in frames {
                    assert_eq!(frame.width(), WIDTH, "decoded width must match");
                    assert_eq!(frame.height(), HEIGHT, "decoded height must match");
                    pictures += 1;
                }
            }
        }
        assert!(
            pictures > 0,
            "the encoder produced packets but the decoder produced no picture"
        );
    }
}
