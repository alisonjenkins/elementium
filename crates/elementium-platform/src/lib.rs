//! Platform back-end traits for Elementium.
//!
//! Every platform-specific capability is a trait here; each platform supplies
//! implementations and the rest of the app depends only on the traits. This crate must not
//! depend on anything platform-specific. See `specs/009-standalone-3d-rewrite/contracts/platform-traits.md`.

// Item names repeat their module (`screen::ScreenCaptureBackend`) because they are re-exported
// flat and read better there.
#![allow(clippy::module_name_repetitions)]

pub mod call_media;
pub mod capture;
pub mod codec;
pub mod devices;
pub mod encoded_share;
#[cfg(feature = "fake")]
pub mod fake;
pub mod local_actor;
pub mod maybe_send;
pub mod network;
pub mod screen;
pub mod secret;
pub mod share_audio;
pub mod sound;
pub mod traced;
pub mod ui_wake;
pub mod window_owner;
pub mod xr;

/// The source carried by an error variant. `Send + Sync` so errors cross threads natively.
pub type BoxError = Box<dyn std::error::Error + Send + Sync>;

pub use call_media::{
    CallMediaBackend, CallMediaCaps, ConnectError, FrameSlot, KeyframeRequests, MediaSession,
    MediaWriter, PublishSpec, SessionError, SfuGrant, TransportStats, WriteError,
};
pub use capture::{AudioFrameSink, CaptureEnd, CaptureHandle, CaptureStopError, VideoFrameSink};
pub use codec::{
    CodecCaps, CodecImpl, DecoderError, EncoderError, VideoDecoderFactory, VideoEncoderFactory,
};
pub use devices::{
    AudioDeviceError, AudioDevices, AudioDevicesCaps, AudioPlayback, CameraBackend, CameraCaps,
    CameraError,
};
pub use maybe_send::{BoxAny, BoxFnOnce, BoxFuture, MaybeSend, MaybeSync, Sink};
pub use network::{NetworkChangeSink, NetworkWatch, NetworkWatchError};
pub use screen::{
    CaptureStartError, PickError, PickRequest, ScreenCaptureBackend, ScreenCaptureCaps, ShareSource,
};
pub use secret::{
    SecretDeleteError, SecretGetError, SecretSetError, SecretStore, SecretStoreCaps,
    SecretStoreKind, SecretValue,
};
pub use share_audio::{
    AudioScope, ShareAudioBackend, ShareAudioCaps, ShareAudioError, StreamActivity,
};
pub use sound::{SoundClip, SoundError, SoundOutput};
pub use traced::Traced;
pub use window_owner::{NoWindowOwner, WindowOwner, WindowOwnerResolver};
pub use xr::{XrCaps, XrError, XrEvent, XrEventSink, XrRuntime};
