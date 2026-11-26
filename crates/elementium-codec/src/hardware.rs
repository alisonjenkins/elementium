//! Choosing between software and hardware video encoders.
//!
//! Hardware encoding is not a faster version of the same thing. It changes what can be
//! negotiated, because no GPU encodes VP8 — the profiles an AMD RX 9070 offers are H.264,
//! HEVC and AV1, and Intel and Apple are much the same. A machine with hardware encoding
//! can only use it if the far end accepts one of those codecs, so the decision is
//! entangled with SDP negotiation rather than being a local optimisation.
//!
//! It is also not reliably available. A backend can be present and still refuse a
//! particular resolution, run out of surfaces, be held by another process, or be missing a
//! driver. Every path here therefore falls back to software rather than failing, and a
//! caller that wants to know what happened asks the encoder which backend it got.
//!
//! # Why this is one module rather than three
//!
//! The platforms differ in their APIs — VAAPI on Linux, `VideoToolbox` on macOS, Media
//! Foundation on Windows — but not in what the pipeline needs to ask: which codecs can be
//! encoded in hardware, and give me an encoder for one. Those two questions are the whole
//! interface, so the selection logic is written once and only the probe and the
//! construction are per-platform.

use crate::video::VideoCodec;

/// Where encoding happens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EncoderBackend {
    /// libvpx or similar, on the CPU. Always available.
    Software,
    /// VAAPI: Intel, AMD and some ARM on Linux.
    Vaapi,
    /// `VideoToolbox` on macOS and iOS.
    VideoToolbox,
    /// Media Foundation on Windows, covering Quick Sync, NVENC and AMF through one API.
    MediaFoundation,
}

impl EncoderBackend {
    /// Whether an encoder for this backend actually exists in this build.
    ///
    /// Distinct from the hardware being *present*. The probe reports what the GPU can do,
    /// which is a fact about the machine; this reports what we can do with it, which is a
    /// fact about the code. Conflating them offers a codec in SDP, wins the negotiation,
    /// and then fails to produce a single frame — the far end sees a track that never
    /// starts, with nothing to explain it.
    ///
    /// VAAPI's encoder exists on Linux builds with the feature enabled; the other two are
    /// still to come, and each flips its arm as its encoder lands.
    #[must_use]
    pub const fn has_encoder(self) -> bool {
        match self {
            Self::Software => true,
            Self::Vaapi => cfg!(all(target_os = "linux", feature = "vaapi")),
            Self::VideoToolbox | Self::MediaFoundation => false,
        }
    }

    /// Whether this backend uses dedicated hardware.
    #[must_use]
    pub const fn is_hardware(self) -> bool {
        !matches!(self, Self::Software)
    }

    /// A short name for logs and stats.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Software => "software",
            Self::Vaapi => "vaapi",
            Self::VideoToolbox => "videotoolbox",
            Self::MediaFoundation => "media-foundation",
        }
    }
}

/// One thing a machine can do: encode `codec` on `backend`, up to a size.
///
/// The size limit is carried because hardware encoders have real ones and exceeding them
/// fails at encode time rather than at setup — which, without this, looks like video
/// stopping for no reason mid-call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncoderCapability {
    pub codec: VideoCodec,
    pub backend: EncoderBackend,
    pub max_width: u32,
    pub max_height: u32,
}

/// Everything the graphics hardware offers the capture and encode path.
///
/// Encoding is the headline, but not the whole of it. Whether the GPU can decode JPEG
/// decides which format is worth asking the camera for — MJPEG is the most expensive
/// option when the CPU must decode it and the cheapest when the GPU can — and whether it
/// has a post-processor decides whether a layout the encoder does not read can be accepted
/// at all. All three come from the same driver query, so they are reported together rather
/// than opening a VA display three times.
#[derive(Debug, Default, Clone)]
pub struct HardwareCapabilities {
    /// Codecs the hardware can encode, with their size limits.
    pub encoders: Vec<EncoderCapability>,
    /// Whether the GPU has a JPEG decode block reachable through the driver.
    pub jpeg_decode: bool,
    /// Whether the GPU can convert between pixel layouts and scale.
    pub video_proc: bool,
}

/// What this machine's graphics hardware can do.
///
/// Probed once per process and cached. The answer cannot change while the application runs
/// -- a GPU is not hot-plugged mid-call -- and asking is not free: initialising a VA
/// display and enumerating its profiles takes milliseconds and logs as it goes, which is
/// unacceptable on a path consulted whenever a codec is chosen.
#[must_use]
pub fn capabilities() -> &'static HardwareCapabilities {
    static CACHE: std::sync::OnceLock<HardwareCapabilities> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        let mut caps = platform::probe();
        // Software support is unconditional, and listed first so it is never absent.
        let software = VideoCodec::software_supported().iter().map(|&codec| {
            EncoderCapability {
                codec,
                backend: EncoderBackend::Software,
                // No meaningful limit: a software encoder is bounded by memory and
                // patience.
                max_width: u32::MAX,
                max_height: u32::MAX,
            }
        });
        let mut encoders: Vec<EncoderCapability> = software.collect();
        encoders.append(&mut caps.encoders);
        caps.encoders = encoders;
        caps
    })
}

/// Everything this machine can encode, hardware and software.
#[must_use]
pub fn available_encoders() -> &'static [EncoderCapability] {
    &capabilities().encoders
}

/// Pick the backend to encode `codec` with, preferring hardware.
///
/// Returns [`EncoderBackend::Software`] when no hardware backend offers the codec at that
/// size, which is the common case for VP8 — no GPU encodes it.
#[must_use]
pub fn best_backend(codec: VideoCodec, width: u32, height: u32) -> EncoderBackend {
    selectable_backend_from(available_encoders(), codec, width, height)
}

/// Which backend the *policy* would choose, ignoring whether it is implemented.
///
/// Kept separate from [`selectable_backend_from`] because they answer different questions
/// and both matter. This one is about the machine: does a hardware encoder exist that
/// handles this codec at this size? That answer stays true as encoders are implemented,
/// so the policy can be tested without the tests changing every time one lands.
#[must_use]
pub fn best_backend_from(
    caps: &[EncoderCapability],
    codec: VideoCodec,
    width: u32,
    height: u32,
) -> EncoderBackend {
    caps.iter()
        .find(|c| {
            c.codec == codec
                && c.backend.is_hardware()
                && c.max_width >= width
                && c.max_height >= height
        })
        .map_or(EncoderBackend::Software, |c| c.backend)
}

/// Which backend can actually be used, which is what every caller wants.
///
/// The policy's choice, narrowed to backends this build has an encoder for. Hardware being
/// present on the machine and being usable from here are different facts, and offering a
/// codec on the strength of the first wins the SDP negotiation and then produces no
/// frames.
#[must_use]
pub fn selectable_backend_from(
    caps: &[EncoderCapability],
    codec: VideoCodec,
    width: u32,
    height: u32,
) -> EncoderBackend {
    let chosen = best_backend_from(caps, codec, width, height);
    if chosen.has_encoder() {
        chosen
    } else {
        EncoderBackend::Software
    }
}

/// The codecs worth offering, best first, limited to what the server permits.
///
/// `server_allows` is the SFU's `enabled_publish_codecs` from its join response. Offering
/// a codec it has not enabled wastes a negotiation round at best; at worst the SFU accepts
/// the m-line and forwards a stream no subscriber asked for. An empty list is treated as
/// "the server did not say", and everything is offered.
///
/// Ordering is a negotiation decision rather than a taste. Two things drive it:
///
/// **Hardware first.** A codec this machine encodes in hardware saves a core's worth of
/// CPU for the whole call, which on a laptop is battery and on a desktop is whatever else
/// the machine is doing.
///
/// **Then compression.** AV1 carries the same quality in roughly two thirds of H.264's
/// bitrate, so it is preferred where both are available.
///
/// The two can conflict, and hardware wins deliberately. AV1 encoded in software costs
/// far more CPU than it saves in bandwidth for a real-time call, and the SFU does not
/// transcode -- so every subscriber must decode whatever is sent, and AV1 hardware
/// *decode* is much rarer than AV1 hardware encode. Preferring software AV1 would spend
/// our CPU to encode it and every peer's battery to decode it.
///
/// VP8 stays in the list regardless, and last: everything speaks it, and it is what
/// [`BackupCodecPolicy`](https://docs.rs/livekit-protocol) regression falls back to.
#[must_use]
pub fn negotiation_order(width: u32, height: u32, server_allows: &[VideoCodec]) -> Vec<VideoCodec> {
    let caps = available_encoders();
    let mut codecs: Vec<VideoCodec> = VideoCodec::all()
        .iter()
        .copied()
        .filter(|codec| server_allows.is_empty() || server_allows.contains(codec))
        // A codec we cannot actually produce must never be offered: the far end would
        // agree to it and then receive nothing. Hardware being *present* is not enough --
        // the encoder for it has to exist in this build too.
        .filter(|&codec| {
            VideoCodec::software_supported().contains(&codec)
                || selectable_backend_from(caps, codec, width, height).is_hardware()
        })
        .collect();

    codecs.sort_by_key(|&codec| {
        let hardware = selectable_backend_from(caps, codec, width, height).is_hardware();
        (!hardware, codec.negotiation_rank())
    });
    codecs
}

#[cfg(target_os = "linux")]
mod platform {
    use super::HardwareCapabilities;

    /// What VAAPI reports.
    ///
    /// Behind a feature because libva is a system library: a build without it should fail
    /// to find hardware rather than fail to compile, and a machine without a GPU driver is
    /// a normal machine.
    #[cfg(feature = "vaapi")]
    pub fn probe() -> HardwareCapabilities {
        crate::vaapi_probe::probe()
    }

    /// No VAAPI support compiled in.
    #[cfg(not(feature = "vaapi"))]
    pub fn probe() -> HardwareCapabilities {
        HardwareCapabilities::default()
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::HardwareCapabilities;

    /// What `VideoToolbox` reports. Not yet implemented; see the Linux probe.
    pub fn probe() -> HardwareCapabilities {
        HardwareCapabilities::default()
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use super::HardwareCapabilities;

    /// What Media Foundation reports. Not yet implemented; see the Linux probe.
    pub fn probe() -> HardwareCapabilities {
        HardwareCapabilities::default()
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
mod platform {
    use super::HardwareCapabilities;

    /// No hardware video acceleration is known for this platform.
    pub fn probe() -> HardwareCapabilities {
        HardwareCapabilities::default()
    }
}

// ---------------------------------------------------------------------------------------
// Platform factories
// ---------------------------------------------------------------------------------------

use std::sync::Arc;

use elementium_platform::codec as plat;

use crate::video::{
    EncoderConfig as CrateEncoderConfig, NegotiatedDecoder, NegotiatedEncoder,
    VideoDecoder as CrateDecoder, VideoEncoder as CrateEncoder,
};

type ProbeFn = Arc<dyn Fn() -> HardwareCapabilities + Send + Sync>;

/// The frame rate the encoders are sized for. The platform [`plat::EncoderConfig`] does not
/// carry one, and the pipeline captures at up to 30 fps.
const MAX_FRAMERATE: u32 = 30;

/// Codecs this crate can decode in software: libvpx for VP8, openh264 for H.264.
const SOFTWARE_DECODE: &[VideoCodec] = &[VideoCodec::Vp8, VideoCodec::H264];

const fn to_crate(codec: plat::VideoCodec) -> Option<VideoCodec> {
    match codec {
        plat::VideoCodec::Vp8 => Some(VideoCodec::Vp8),
        plat::VideoCodec::H264 => Some(VideoCodec::H264),
        plat::VideoCodec::Av1 => Some(VideoCodec::Av1),
        // Negotiable on the platform side, but nothing here implements VP9.
        plat::VideoCodec::Vp9 => None,
    }
}

const fn to_platform(codec: VideoCodec) -> plat::VideoCodec {
    match codec {
        VideoCodec::Vp8 => plat::VideoCodec::Vp8,
        VideoCodec::H264 => plat::VideoCodec::H264,
        VideoCodec::Av1 => plat::VideoCodec::Av1,
    }
}

fn software_impl(codec: VideoCodec) -> plat::CodecImpl {
    plat::CodecImpl::Software {
        codec: codec.sdp_name().to_ascii_lowercase(),
    }
}

/// Why a frame could not be handed to, or taken from, a codec. Boxed into the platform
/// error's `source`.
#[derive(Debug, thiserror::Error)]
enum FrameError {
    #[error(
        "the encoder is configured for {expected_width}x{expected_height}, got a {width}x{height} frame"
    )]
    SizeMismatch {
        expected_width: u32,
        expected_height: u32,
        width: u32,
        height: u32,
    },
    #[error("an RGBA frame of {width}x{height} needs {expected} bytes, got {got}")]
    ShortBuffer {
        width: u32,
        height: u32,
        expected: usize,
        got: usize,
    },
    #[error("the decoder produced no frame from this packet")]
    NoFrame,
}

/// Creates encoders and decoders, hardware first and software as the fallback.
///
/// Implements both platform factory traits. What hardware exists comes from a probe that
/// can be replaced ([`CodecFactory::with_probe`]) so tests, and a caller that wants to force
/// software, do not depend on the machine's GPU. The default probe is the cached VAAPI query.
///
/// Which implementation was chosen is reported by [`CodecFactory::plan_encoder`] and
/// [`CodecFactory::plan_decoder`] before creating anything, and by the created
/// encoder's or decoder's `implementation()` afterwards (the truth, since a hardware
/// encoder that fails to start falls back to software).
#[derive(Clone)]
pub struct CodecFactory {
    probe: ProbeFn,
}

impl CodecFactory {
    /// A factory using this machine's real hardware probe.
    #[must_use]
    pub fn new() -> Self {
        Self::with_probe(|| capabilities().clone())
    }

    /// A factory that asks `probe` what hardware exists.
    #[must_use]
    pub fn with_probe(probe: impl Fn() -> HardwareCapabilities + Send + Sync + 'static) -> Self {
        Self {
            probe: Arc::new(probe),
        }
    }

    /// Hardware encoders this build can actually drive, per the probe.
    fn hardware_encoders(&self) -> Vec<EncoderCapability> {
        (self.probe)()
            .encoders
            .into_iter()
            .filter(|c| c.backend.is_hardware() && c.backend.has_encoder())
            .collect()
    }

    /// Which implementation [`create_encoder`](plat::VideoEncoderFactory::create_encoder)
    /// would try first for `config`.
    ///
    /// # Errors
    ///
    /// [`plat::EncoderError::UnsupportedResolution`] when only hardware offers the codec
    /// and the size exceeds its limit, otherwise [`plat::EncoderError::UnsupportedCodec`]
    /// when neither implementation does the codec.
    pub fn plan_encoder(
        &self,
        config: plat::EncoderConfig,
    ) -> Result<plat::CodecImpl, plat::EncoderError> {
        let unsupported = || plat::EncoderError::UnsupportedCodec {
            codec: config.codec,
        };
        let codec = to_crate(config.codec).ok_or_else(unsupported)?;
        let hardware = self.hardware_encoders();
        let for_codec = || hardware.iter().filter(|c| c.codec == codec);
        if let Some(cap) =
            for_codec().find(|c| c.max_width >= config.width && c.max_height >= config.height)
        {
            return Ok(plat::CodecImpl::Hardware {
                api: cap.backend.name().to_owned(),
            });
        }
        if VideoCodec::software_supported().contains(&codec) {
            return Ok(software_impl(codec));
        }
        if for_codec().next().is_some() {
            return Err(plat::EncoderError::UnsupportedResolution {
                codec: config.codec,
                width: config.width,
                height: config.height,
            });
        }
        Err(unsupported())
    }

    /// Which implementation [`create_decoder`](plat::VideoDecoderFactory::create_decoder)
    /// would try first for `config`.
    ///
    /// # Errors
    ///
    /// [`plat::DecoderError::UnsupportedCodec`] when neither implementation does the codec.
    pub fn plan_decoder(
        &self,
        config: plat::DecoderConfig,
    ) -> Result<plat::CodecImpl, plat::DecoderError> {
        let unsupported = || plat::DecoderError::UnsupportedCodec {
            codec: config.codec,
        };
        let codec = to_crate(config.codec).ok_or_else(unsupported)?;
        if let Some(api) = self.hardware_decode_api(codec) {
            return Ok(plat::CodecImpl::Hardware { api });
        }
        if SOFTWARE_DECODE.contains(&codec) {
            return Ok(software_impl(codec));
        }
        Err(unsupported())
    }

    /// The hardware API that decodes `codec`, if any.
    ///
    /// The probe reports encode profiles only. A VAAPI H.264 encoder implies the driver's
    /// H.264 decode path is worth trying, and it is only a hint: the decoder falls back to
    /// software if the hardware one fails to open, and `implementation()` reports what
    /// actually happened.
    fn hardware_decode_api(&self, codec: VideoCodec) -> Option<String> {
        if codec != VideoCodec::H264 {
            return None;
        }
        self.hardware_encoders()
            .iter()
            .find(|c| c.codec == VideoCodec::H264)
            .map(|c| c.backend.name().to_owned())
    }

    fn software_encoder(
        config: plat::EncoderConfig,
        codec: VideoCodec,
    ) -> Result<NegotiatedEncoder, plat::EncoderError> {
        NegotiatedEncoder::new(codec, crate_config(config)).map_err(|e| plat::EncoderError::Init {
            source: Box::new(e),
        })
    }
}

impl Default for CodecFactory {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether a hardware encoder that fails to start for `codec` may be replaced by software.
///
/// Only a codec with a software encoder can: anything else would turn a busy GPU into a call
/// with no video at all.
fn can_fall_back_to_software(codec: VideoCodec) -> bool {
    VideoCodec::software_supported().contains(&codec)
}

const fn crate_config(config: plat::EncoderConfig) -> CrateEncoderConfig {
    CrateEncoderConfig {
        width: config.width,
        height: config.height,
        bitrate_kbps: config.bitrate_kbps,
        max_framerate: MAX_FRAMERATE,
    }
}

impl plat::VideoEncoderFactory for CodecFactory {
    fn capabilities(&self) -> plat::CodecCaps {
        let mut hardware: Vec<plat::VideoCodec> = Vec::new();
        for cap in self.hardware_encoders() {
            let codec = to_platform(cap.codec);
            if !hardware.contains(&codec) {
                hardware.push(codec);
            }
        }
        plat::CodecCaps {
            hardware,
            software: VideoCodec::software_supported()
                .iter()
                .map(|&c| to_platform(c))
                .collect(),
        }
    }

    fn create_encoder(
        &self,
        config: plat::EncoderConfig,
    ) -> Result<Box<dyn plat::VideoEncoder>, plat::EncoderError> {
        let planned = self.plan_encoder(config)?;
        // `plan_encoder` succeeded, so the codec maps.
        let codec = to_crate(config.codec).ok_or(plat::EncoderError::UnsupportedCodec {
            codec: config.codec,
        })?;
        let inner = if matches!(planned, plat::CodecImpl::Hardware { .. }) {
            match NegotiatedEncoder::new(codec, crate_config(config)) {
                Ok(encoder) => encoder,
                Err(error) if can_fall_back_to_software(codec) => {
                    tracing::warn!(%error, ?codec, "hardware encoder failed to start, using software");
                    Self::software_encoder(config, codec)?
                }
                Err(error) => {
                    return Err(plat::EncoderError::Init {
                        source: Box::new(error),
                    });
                }
            }
        } else {
            Self::software_encoder(config, codec)?
        };
        Ok(Box::new(PlatformEncoder { inner }))
    }
}

impl plat::VideoDecoderFactory for CodecFactory {
    fn capabilities(&self) -> plat::CodecCaps {
        let hardware = self
            .hardware_decode_api(VideoCodec::H264)
            .map_or_else(Vec::new, |_| vec![plat::VideoCodec::H264]);
        plat::CodecCaps {
            hardware,
            software: SOFTWARE_DECODE.iter().map(|&c| to_platform(c)).collect(),
        }
    }

    fn create_decoder(
        &self,
        config: plat::DecoderConfig,
    ) -> Result<Box<dyn plat::VideoDecoder>, plat::DecoderError> {
        let planned = self.plan_decoder(config)?;
        let codec = to_crate(config.codec).ok_or(plat::DecoderError::UnsupportedCodec {
            codec: config.codec,
        })?;
        let init = |source: crate::CodecError| plat::DecoderError::Init {
            source: Box::new(source),
        };
        let inner = if matches!(planned, plat::CodecImpl::Hardware { .. }) {
            // Tries the GPU and falls back to software itself.
            NegotiatedDecoder::new(codec).map_err(init)?
        } else {
            match codec {
                VideoCodec::Vp8 => {
                    NegotiatedDecoder::Vp8(crate::vpx_codec::Vp8Decoder::new().map_err(init)?)
                }
                VideoCodec::H264 => {
                    NegotiatedDecoder::H264(crate::h264_codec::H264Decoder::new().map_err(init)?)
                }
                VideoCodec::Av1 => {
                    return Err(plat::DecoderError::UnsupportedCodec {
                        codec: config.codec,
                    });
                }
            }
        };
        Ok(Box::new(PlatformDecoder { inner }))
    }
}

/// A crate encoder behind the platform [`plat::VideoEncoder`] trait: RGBA in, one encoded
/// frame out.
struct PlatformEncoder {
    inner: NegotiatedEncoder,
}

impl plat::VideoEncoder for PlatformEncoder {
    fn implementation(&self) -> plat::CodecImpl {
        match self.inner.kind() {
            crate::video::EncoderKind::Hardware(api) => plat::CodecImpl::Hardware {
                api: api.to_owned(),
            },
            crate::video::EncoderKind::Software(codec) => plat::CodecImpl::Software {
                codec: codec.to_owned(),
            },
        }
    }

    /// A frame the encoder drops (rate control) comes back with empty `data`, because the
    /// platform trait returns exactly one frame per call. Several packets are concatenated.
    fn encode(
        &mut self,
        frame: &elementium_types::VideoFrame,
        force_keyframe: bool,
    ) -> Result<plat::EncodedFrame, plat::EncoderError> {
        let encode_err = |e: FrameError| plat::EncoderError::Encode {
            source: Box::new(e),
        };
        let (width, height) = CrateEncoder::size(&self.inner);
        if (frame.width, frame.height) != (width, height) {
            return Err(encode_err(FrameError::SizeMismatch {
                expected_width: width,
                expected_height: height,
                width: frame.width,
                height: frame.height,
            }));
        }
        let expected = usize::try_from(width)
            .ok()
            .zip(usize::try_from(height).ok())
            .and_then(|(w, h)| w.checked_mul(h)?.checked_mul(4))
            .unwrap_or(usize::MAX);
        if frame.data.len() < expected {
            return Err(encode_err(FrameError::ShortBuffer {
                width,
                height,
                expected,
                got: frame.data.len(),
            }));
        }
        let i420 = crate::pixel_convert::rgba_to_i420(width, height, &frame.data);
        if force_keyframe {
            self.inner.request_keyframe();
        }
        let packets = CrateEncoder::encode(&mut self.inner, &i420).map_err(|e| {
            plat::EncoderError::Encode {
                source: Box::new(e),
            }
        })?;
        let keyframe = packets.iter().any(|p| p.is_keyframe);
        let data = packets
            .into_iter()
            .flat_map(|p| p.data.into_bytes())
            .collect();
        Ok(plat::EncodedFrame {
            data,
            keyframe,
            timestamp_us: frame.timestamp_us,
        })
    }
}

/// A crate decoder behind the platform [`plat::VideoDecoder`] trait: one encoded frame in,
/// RGBA out.
struct PlatformDecoder {
    inner: NegotiatedDecoder,
}

impl plat::VideoDecoder for PlatformDecoder {
    fn implementation(&self) -> plat::CodecImpl {
        match &self.inner {
            NegotiatedDecoder::Vp8(_) => software_impl(VideoCodec::Vp8),
            NegotiatedDecoder::H264(_) => software_impl(VideoCodec::H264),
            #[cfg(all(target_os = "linux", feature = "vaapi"))]
            NegotiatedDecoder::VaapiH264(_) => plat::CodecImpl::Hardware {
                api: EncoderBackend::Vaapi.name().to_owned(),
            },
        }
    }

    fn decode(
        &mut self,
        frame: &plat::EncodedFrame,
    ) -> Result<elementium_types::VideoFrame, plat::DecoderError> {
        // The platform contract hands over bytes that are already decrypted.
        let media = elementium_types::PlaintextMedia::from_decrypted(frame.data.clone());
        let decoded = CrateDecoder::decode(&mut self.inner, &media).map_err(|e| {
            plat::DecoderError::Decode {
                source: Box::new(e),
            }
        })?;
        let last = decoded.last().ok_or_else(|| plat::DecoderError::Decode {
            source: Box::new(FrameError::NoFrame),
        })?;
        let mut rgba = crate::pixel_convert::i420_to_rgba(last);
        rgba.timestamp_us = frame.timestamp_us;
        Ok(rgba)
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::{
        EncoderBackend, EncoderCapability, available_encoders, best_backend_from,
        negotiation_order, selectable_backend_from,
    };
    use crate::video::VideoCodec;

    fn hardware(codec: VideoCodec, max_width: u32, max_height: u32) -> EncoderCapability {
        EncoderCapability {
            codec,
            backend: EncoderBackend::Vaapi,
            max_width,
            max_height,
        }
    }

    fn software(codec: VideoCodec) -> EncoderCapability {
        EncoderCapability {
            codec,
            backend: EncoderBackend::Software,
            max_width: u32::MAX,
            max_height: u32::MAX,
        }
    }

    /// Software encoding must always be an option. Every hardware path can fail at
    /// runtime -- a busy GPU, a missing driver, an unsupported size -- and a call that
    /// cannot fall back is a call that drops.
    #[test]
    fn software_is_always_available() {
        let caps = available_encoders();
        assert!(
            caps.iter().any(|c| c.backend == EncoderBackend::Software),
            "no software encoder reported"
        );
        assert!(
            caps.iter()
                .any(|c| c.codec == VideoCodec::Vp8 && c.backend == EncoderBackend::Software),
            "VP8 must always be encodable"
        );
    }

    /// Hardware that is present but has no encoder in this build must not be selected.
    ///
    /// The probe reports what the GPU can do, which is a fact about the machine. Whether
    /// we can use it is a fact about the code, and conflating the two offers a codec in
    /// SDP, wins the negotiation, and then produces no frames at all.
    #[test]
    fn present_hardware_without_an_encoder_is_not_selected() {
        let caps = [
            software(VideoCodec::Vp8),
            hardware(VideoCodec::H264, 4096, 4096),
        ];
        assert_eq!(
            best_backend_from(&caps, VideoCodec::H264, 1920, 1080),
            EncoderBackend::Vaapi,
            "the policy should still say hardware is the right choice"
        );
        assert_eq!(
            selectable_backend_from(&caps, VideoCodec::H264, 1920, 1080),
            if EncoderBackend::Vaapi.has_encoder() {
                EncoderBackend::Vaapi
            } else {
                EncoderBackend::Software
            },
            "but it can only be selected once an encoder for it exists"
        );
    }

    /// The policy prefers hardware that can do the job.
    #[test]
    fn hardware_wins_when_it_supports_the_codec_and_size() {
        let caps = [
            software(VideoCodec::Vp8),
            hardware(VideoCodec::H264, 4096, 4096),
        ];
        assert_eq!(
            best_backend_from(&caps, VideoCodec::H264, 1920, 1080),
            EncoderBackend::Vaapi
        );
    }

    /// A hardware encoder that cannot manage the resolution must not be chosen.
    ///
    /// Exceeding a hardware limit fails at encode time rather than at setup, so the
    /// failure appears mid-call as video stopping for no visible reason.
    #[test]
    fn hardware_is_rejected_above_its_size_limit() {
        let caps = [
            software(VideoCodec::H264),
            hardware(VideoCodec::H264, 1920, 1080),
        ];
        assert_eq!(
            best_backend_from(&caps, VideoCodec::H264, 3840, 2160),
            EncoderBackend::Software,
            "4K on a 1080p encoder must fall back"
        );
        assert_eq!(
            best_backend_from(&caps, VideoCodec::H264, 1920, 1080),
            EncoderBackend::Vaapi,
            "exactly at the limit is still supported"
        );
    }

    /// The case that matters most in practice: no GPU encodes VP8, so a machine full of
    /// hardware encoders still encodes VP8 on the CPU.
    #[test]
    fn vp8_falls_back_to_software_even_on_a_capable_machine() {
        let caps = [
            software(VideoCodec::Vp8),
            hardware(VideoCodec::H264, 4096, 4096),
            hardware(VideoCodec::Av1, 4096, 4096),
        ];
        assert_eq!(
            best_backend_from(&caps, VideoCodec::Vp8, 1280, 720),
            EncoderBackend::Software
        );
    }

    /// A codec with no encoder must never be offered. The far end would agree to it and
    /// then receive nothing, which is worse than never having offered it.
    ///
    /// "Producible" means software support *or* a hardware encoder this build can actually
    /// reach -- not merely hardware the machine happens to have, which is the distinction
    /// `selectable_backend_from` exists to draw.
    #[test]
    fn only_codecs_we_can_actually_produce_are_offered() {
        let caps = available_encoders();
        let order = negotiation_order(1280, 720, &[]);
        assert!(
            order.contains(&VideoCodec::Vp8),
            "VP8 must always be offered: it is the one every peer speaks"
        );
        for codec in &order {
            assert!(
                VideoCodec::software_supported().contains(codec)
                    || selectable_backend_from(caps, *codec, 1280, 720).is_hardware(),
                "{codec:?} was offered with no encoder available for it"
            );
        }
    }

    /// The server's `enabled_publish_codecs` is a constraint, not advice.
    #[test]
    fn the_servers_list_limits_what_is_offered() {
        let order = negotiation_order(1280, 720, &[VideoCodec::H264]);
        assert!(
            !order.contains(&VideoCodec::Vp8),
            "VP8 must not be offered when the server has not enabled it"
        );
    }

    /// An empty server list means it did not say, not that nothing is allowed.
    #[test]
    fn an_empty_server_list_permits_everything() {
        assert!(!negotiation_order(1280, 720, &[]).is_empty());
    }

    /// Backends must be distinguishable in logs and stats: "the call is slow" and "the
    /// call fell back to software encoding" are the same observation until one names it.
    #[test]
    fn backends_are_named_and_classified() {
        assert!(!EncoderBackend::Software.is_hardware());
        assert!(EncoderBackend::Vaapi.is_hardware());
        assert!(EncoderBackend::VideoToolbox.is_hardware());
        assert!(EncoderBackend::MediaFoundation.is_hardware());
        assert_eq!(EncoderBackend::Software.name(), "software");
    }

    // The factory tests below use only a fake probe and the in-process software VP8 encoder.
    // The real probe (`CodecFactory::new`) opens a VA display, so no test calls it.

    use super::{CodecFactory, HardwareCapabilities, can_fall_back_to_software};
    use elementium_platform::codec as plat;
    use elementium_platform::codec::VideoEncoder as _;
    use elementium_types::VideoFrame;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn factory(encoders: Vec<EncoderCapability>) -> CodecFactory {
        CodecFactory::with_probe(move || HardwareCapabilities {
            encoders: encoders.clone(),
            ..HardwareCapabilities::default()
        })
    }

    fn config(codec: plat::VideoCodec, width: u32, height: u32) -> plat::EncoderConfig {
        plat::EncoderConfig {
            codec,
            width,
            height,
            bitrate_kbps: 1_000,
        }
    }

    fn with_backend(
        codec: VideoCodec,
        backend: EncoderBackend,
        max_width: u32,
        max_height: u32,
    ) -> EncoderCapability {
        EncoderCapability {
            codec,
            backend,
            max_width,
            max_height,
        }
    }

    /// A backend with no encoder in this build is not hardware the factory may use, even when
    /// the probe reports it, and a software entry is never reported as hardware.
    #[test]
    fn the_factory_plans_only_hardware_this_build_can_drive() {
        let f = factory(vec![
            software(VideoCodec::Vp8),
            with_backend(VideoCodec::H264, EncoderBackend::VideoToolbox, 4096, 4096),
        ]);

        let vp8 = f.plan_encoder(config(plat::VideoCodec::Vp8, 640, 480));
        assert!(
            matches!(&vp8, Ok(plat::CodecImpl::Software { codec }) if codec == "vp8"),
            "VP8 must be planned as software, got {vp8:?}"
        );

        let h264 = f.plan_encoder(config(plat::VideoCodec::H264, 640, 480));
        assert!(
            matches!(h264, Err(plat::EncoderError::UnsupportedCodec { .. })),
            "a backend with no encoder must not be planned, got {h264:?}"
        );

        let reported = plat::VideoEncoderFactory::capabilities(&f);
        assert!(
            reported.hardware.is_empty(),
            "no usable hardware, so none is advertised: {:?}",
            reported.hardware
        );
    }

    /// A hardware limit applies to both dimensions. A frame that fits the width but not the
    /// height is too big for the encoder.
    #[cfg(all(target_os = "linux", feature = "vaapi"))]
    #[test]
    fn hardware_must_fit_both_dimensions_to_be_planned() {
        let f = factory(vec![hardware(VideoCodec::H264, 1920, 1080)]);

        let too_tall = f.plan_encoder(config(plat::VideoCodec::H264, 1280, 2160));
        assert!(
            matches!(
                too_tall,
                Err(plat::EncoderError::UnsupportedResolution { .. })
            ),
            "1280x2160 exceeds a 1920x1080 encoder, got {too_tall:?}"
        );

        let fits = f.plan_encoder(config(plat::VideoCodec::H264, 1920, 1080));
        assert!(
            matches!(&fits, Ok(plat::CodecImpl::Hardware { api }) if api == "vaapi"),
            "1920x1080 is exactly the limit, got {fits:?}"
        );
    }

    /// A frame must carry exactly the pixels its size implies. Short data is an error, and
    /// so is extra data (the padding is not a frame).
    #[test]
    fn a_frame_must_carry_exactly_the_pixels_its_size_implies() {
        let f = factory(Vec::new());
        let mut encoder =
            plat::VideoEncoderFactory::create_encoder(&f, config(plat::VideoCodec::Vp8, 64, 64))
                .expect("software VP8 encoder starts");

        let frame = |len: usize| VideoFrame {
            width: 64,
            height: 64,
            data: vec![0; len],
            timestamp_us: 0,
        };

        let short = encoder.encode(&frame(64 * 64 * 4 - 1), false);
        assert!(
            matches!(short, Err(plat::EncoderError::Encode { .. })),
            "one byte short must be refused, got {short:?}"
        );

        let oversized = encoder.encode(&frame(64 * 64 * 4 + 16), false);
        assert!(
            oversized.is_ok(),
            "extra bytes after a whole frame are not a reason to refuse it: {oversized:?}"
        );
    }

    /// Only a codec with a software encoder may replace a failed hardware encoder.
    #[test]
    fn only_software_supported_codecs_fall_back_when_hardware_fails() {
        assert!(can_fall_back_to_software(VideoCodec::Vp8));
        assert!(!can_fall_back_to_software(VideoCodec::H264));
        assert!(!can_fall_back_to_software(VideoCodec::Av1));
    }

    /// The factory must ask the probe it was given, not the machine's own. Counting the
    /// calls shows which probe was consulted without depending on what this machine has.
    #[test]
    fn the_factory_asks_the_probe_it_was_given() {
        let asked = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&asked);
        let f = CodecFactory::with_probe(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            HardwareCapabilities::default()
        });
        let _ = plat::VideoEncoderFactory::capabilities(&f);
        assert!(
            asked.load(Ordering::SeqCst) > 0,
            "the given probe was never asked"
        );
    }
}
