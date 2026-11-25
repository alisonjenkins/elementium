//! The platform codec factories: what they report, and that they fall back to software when
//! VAAPI is absent. VAAPI availability is injected through the factory's probe seam, so none
//! of this depends on the GPU of the machine running it.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects
)]

use elementium_codec::CodecFactory;
use elementium_codec::VideoCodec as CrateCodec;
use elementium_codec::hardware::{EncoderBackend, EncoderCapability, HardwareCapabilities};
use elementium_platform::codec::{
    CodecImpl, DecoderConfig, DecoderError, EncodedFrame, EncoderConfig, EncoderError, VideoCodec,
    VideoDecoderFactory, VideoEncoderFactory,
};
use elementium_types::VideoFrame;

fn no_hardware() -> CodecFactory {
    CodecFactory::with_probe(HardwareCapabilities::default)
}

#[cfg(all(target_os = "linux", feature = "vaapi"))]
fn vaapi_h264() -> CodecFactory {
    CodecFactory::with_probe(|| HardwareCapabilities {
        encoders: vec![EncoderCapability {
            codec: CrateCodec::H264,
            backend: EncoderBackend::Vaapi,
            max_width: 4096,
            max_height: 2160,
        }],
        jpeg_decode: false,
        video_proc: false,
    })
}

const fn enc_config(codec: VideoCodec, width: u32, height: u32) -> EncoderConfig {
    EncoderConfig {
        codec,
        width,
        height,
        bitrate_kbps: 500,
    }
}

fn rgba_frame(width: u32, height: u32) -> VideoFrame {
    let len = usize::try_from(width * height * 4).unwrap();
    VideoFrame {
        width,
        height,
        data: vec![128; len],
        timestamp_us: 7,
    }
}

#[test]
fn without_vaapi_caps_list_only_software() {
    let factory = no_hardware();
    let enc = VideoEncoderFactory::capabilities(&factory);
    assert!(enc.hardware.is_empty());
    assert!(enc.software.contains(&VideoCodec::Vp8));
    let dec = VideoDecoderFactory::capabilities(&factory);
    assert!(dec.hardware.is_empty());
    assert!(dec.software.contains(&VideoCodec::Vp8));
    assert!(dec.software.contains(&VideoCodec::H264));
}

#[test]
fn without_vaapi_the_encoder_is_software_and_works() {
    let factory = no_hardware();
    let mut encoder = factory
        .create_encoder(enc_config(VideoCodec::Vp8, 64, 64))
        .expect("software VP8 is always available");
    assert_eq!(
        encoder.implementation(),
        CodecImpl::Software {
            codec: "vp8".into()
        }
    );
    assert_eq!(encoder.implementation().to_string(), "software:vp8");
    let packet = encoder
        .encode(&rgba_frame(64, 64), true)
        .expect("a matching frame encodes");
    assert!(!packet.data.is_empty());
    assert!(packet.keyframe);
    assert_eq!(packet.timestamp_us, 7);
}

#[test]
fn without_vaapi_h264_encode_is_unsupported_not_a_silent_substitute() {
    let factory = no_hardware();
    let err = factory
        .create_encoder(enc_config(VideoCodec::H264, 64, 64))
        .map(|_| ())
        .expect_err("there is no software H.264 encoder");
    assert!(matches!(
        err,
        EncoderError::UnsupportedCodec {
            codec: VideoCodec::H264
        }
    ));
}

#[test]
fn a_frame_of_the_wrong_size_is_an_encode_error() {
    let factory = no_hardware();
    let mut encoder = factory
        .create_encoder(enc_config(VideoCodec::Vp8, 64, 64))
        .expect("encoder");
    let err = encoder
        .encode(&rgba_frame(32, 32), false)
        .expect_err("size mismatch");
    assert!(matches!(err, EncoderError::Encode { .. }));
}

#[test]
fn without_vaapi_decoders_are_software() {
    let factory = no_hardware();
    for (codec, name) in [(VideoCodec::Vp8, "vp8"), (VideoCodec::H264, "h264")] {
        let decoder = factory
            .create_decoder(DecoderConfig { codec })
            .expect("software decoder");
        assert_eq!(
            decoder.implementation(),
            CodecImpl::Software { codec: name.into() }
        );
    }
    let err = factory
        .create_decoder(DecoderConfig {
            codec: VideoCodec::Av1,
        })
        .map(|_| ())
        .expect_err("no AV1 decoder");
    assert!(matches!(err, DecoderError::UnsupportedCodec { .. }));
}

#[test]
fn vp8_round_trips_through_the_factories() {
    let factory = no_hardware();
    let mut encoder = factory
        .create_encoder(enc_config(VideoCodec::Vp8, 64, 64))
        .expect("encoder");
    let mut decoder = factory
        .create_decoder(DecoderConfig {
            codec: VideoCodec::Vp8,
        })
        .expect("decoder");
    let packet: EncodedFrame = encoder.encode(&rgba_frame(64, 64), true).expect("encode");
    let picture = decoder.decode(&packet).expect("decode");
    assert_eq!((picture.width, picture.height), (64, 64));
    assert_eq!(picture.data.len(), 64 * 64 * 4);
}

#[cfg(all(target_os = "linux", feature = "vaapi"))]
#[test]
fn with_vaapi_caps_and_choice_report_hardware() {
    let factory = vaapi_h264();
    let enc = VideoEncoderFactory::capabilities(&factory);
    assert_eq!(enc.hardware, vec![VideoCodec::H264]);
    assert!(enc.software.contains(&VideoCodec::Vp8));
    assert!(enc.supports(VideoCodec::H264));

    let chosen = factory
        .plan_encoder(enc_config(VideoCodec::H264, 1280, 720))
        .expect("hardware H.264 is planned");
    assert_eq!(
        chosen,
        CodecImpl::Hardware {
            api: "vaapi".into()
        }
    );
    assert_eq!(chosen.to_string(), "hardware:vaapi");

    // Codecs the GPU does not do stay on software even when VAAPI is present.
    assert_eq!(
        factory
            .plan_encoder(enc_config(VideoCodec::Vp8, 1280, 720))
            .expect("vp8"),
        CodecImpl::Software {
            codec: "vp8".into()
        }
    );

    let dec = VideoDecoderFactory::capabilities(&factory);
    assert_eq!(dec.hardware, vec![VideoCodec::H264]);
    assert_eq!(
        factory
            .plan_decoder(DecoderConfig {
                codec: VideoCodec::H264
            })
            .expect("hardware decode planned"),
        CodecImpl::Hardware {
            api: "vaapi".into()
        }
    );
}

#[cfg(all(target_os = "linux", feature = "vaapi"))]
#[test]
fn hardware_too_small_for_the_size_with_no_software_is_a_resolution_error() {
    let factory = vaapi_h264();
    let err = factory
        .plan_encoder(enc_config(VideoCodec::H264, 8192, 4320))
        .expect_err("beyond the hardware limit and no software H.264 encoder");
    assert!(matches!(
        err,
        EncoderError::UnsupportedResolution {
            codec: VideoCodec::H264,
            ..
        }
    ));
}

/// The real probe. It may find a GPU or not; either way the software side must be there,
/// so this cannot fail on a machine without VAAPI.
#[test]
fn the_real_probe_always_offers_software() {
    let factory = CodecFactory::new();
    let enc = VideoEncoderFactory::capabilities(&factory);
    assert!(enc.software.contains(&VideoCodec::Vp8));
    let dec = VideoDecoderFactory::capabilities(&factory);
    assert!(dec.software.contains(&VideoCodec::H264));
}
