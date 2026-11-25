//! Video encoders and decoders. Hardware is preferred, software is the fallback, and the
//! factory reports which one it chose so diagnostics can say.

use std::fmt;

use elementium_types::VideoFrame;

use crate::{BoxError, MaybeSend, MaybeSync};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VideoCodec {
    Vp8,
    Vp9,
    H264,
    Av1,
}

/// Which implementation backs an encoder or decoder. Displays as the diagnostics field
/// `encoder_kind`: `hardware:<api>` or `software:<codec>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodecImpl {
    Hardware { api: String },
    Software { codec: String },
}

impl fmt::Display for CodecImpl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Hardware { api } => write!(f, "hardware:{api}"),
            Self::Software { codec } => write!(f, "software:{codec}"),
        }
    }
}

/// What a factory can create.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CodecCaps {
    /// Codecs with a hardware implementation.
    pub hardware: Vec<VideoCodec>,
    /// Codecs with a software implementation.
    pub software: Vec<VideoCodec>,
}

impl CodecCaps {
    #[must_use]
    pub fn supports(&self, codec: VideoCodec) -> bool {
        self.hardware.contains(&codec) || self.software.contains(&codec)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncoderConfig {
    pub codec: VideoCodec,
    pub width: u32,
    pub height: u32,
    pub bitrate_kbps: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecoderConfig {
    pub codec: VideoCodec,
}

/// One encoded frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedFrame {
    pub data: Vec<u8>,
    pub keyframe: bool,
    pub timestamp_us: u64,
}

/// An encoder could not be created or failed to encode.
#[derive(Debug, thiserror::Error)]
pub enum EncoderError {
    #[error("no encoder for {codec:?}")]
    UnsupportedCodec { codec: VideoCodec },
    #[error("encoder for {codec:?} cannot do {width}x{height}")]
    UnsupportedResolution {
        codec: VideoCodec,
        width: u32,
        height: u32,
    },
    #[error("the encoder failed to initialise")]
    Init {
        #[source]
        source: BoxError,
    },
    #[error("the encoder failed on a frame")]
    Encode {
        #[source]
        source: BoxError,
    },
}

/// A decoder could not be created or failed to decode.
#[derive(Debug, thiserror::Error)]
pub enum DecoderError {
    #[error("no decoder for {codec:?}")]
    UnsupportedCodec { codec: VideoCodec },
    #[error("the decoder failed to initialise")]
    Init {
        #[source]
        source: BoxError,
    },
    #[error("the decoder failed on a frame")]
    Decode {
        #[source]
        source: BoxError,
    },
}

pub trait VideoEncoder: MaybeSend {
    /// Which implementation this encoder is.
    fn implementation(&self) -> CodecImpl;

    /// Encode one frame, forcing a keyframe when `force_keyframe`.
    ///
    /// # Errors
    ///
    /// [`EncoderError::Encode`] when the encoder rejects the frame.
    fn encode(
        &mut self,
        frame: &VideoFrame,
        force_keyframe: bool,
    ) -> Result<EncodedFrame, EncoderError>;
}

pub trait VideoDecoder: MaybeSend {
    /// Which implementation this decoder is.
    fn implementation(&self) -> CodecImpl;

    /// Decode one frame.
    ///
    /// # Errors
    ///
    /// [`DecoderError::Decode`] when the data cannot be decoded.
    fn decode(&mut self, frame: &EncodedFrame) -> Result<VideoFrame, DecoderError>;
}

pub trait VideoEncoderFactory: MaybeSend + MaybeSync {
    fn capabilities(&self) -> CodecCaps;

    /// Create an encoder, hardware first with software fallback.
    ///
    /// # Errors
    ///
    /// [`EncoderError::UnsupportedCodec`] or [`EncoderError::UnsupportedResolution`] when
    /// neither implementation can do it.
    fn create_encoder(&self, config: EncoderConfig) -> Result<Box<dyn VideoEncoder>, EncoderError>;
}

pub trait VideoDecoderFactory: MaybeSend + MaybeSync {
    fn capabilities(&self) -> CodecCaps;

    /// Create a decoder, hardware first with software fallback.
    ///
    /// # Errors
    ///
    /// [`DecoderError::UnsupportedCodec`] when neither implementation can do it.
    fn create_decoder(&self, config: DecoderConfig) -> Result<Box<dyn VideoDecoder>, DecoderError>;
}

impl<T: VideoEncoder + ?Sized> VideoEncoder for Box<T> {
    fn implementation(&self) -> CodecImpl {
        (**self).implementation()
    }

    fn encode(
        &mut self,
        frame: &VideoFrame,
        force_keyframe: bool,
    ) -> Result<EncodedFrame, EncoderError> {
        (**self).encode(frame, force_keyframe)
    }
}

impl<T: VideoDecoder + ?Sized> VideoDecoder for Box<T> {
    fn implementation(&self) -> CodecImpl {
        (**self).implementation()
    }

    fn decode(&mut self, frame: &EncodedFrame) -> Result<VideoFrame, DecoderError> {
        (**self).decode(frame)
    }
}
