//! Frame E2EE for the browser: one encoded frame in, one encoded frame out, in the
//! `elementium-e2ee` wire framing.
//!
//! This is the codec the transform worker (T149) calls per frame; it does not touch
//! `RTCRtpScriptTransform` or `createEncodedStreams` itself.
//!
//! Decided overnight, review: this compiles `elementium-e2ee` to wasm32 and calls it,
//! rather than reimplementing the framing over `SubtleCrypto`. One implementation means
//! native and web cannot drift apart on the trailer, the AAD or the H.264 escaping, and
//! `SubtleCrypto` is async, which a per-frame transform cannot afford.
//!
//! Keys and frame bytes are never logged and never appear in an error.

use elementium_e2ee::{E2eeContext, E2eeError};
use elementium_types::{PlaintextMedia, WireMedia};

pub use elementium_e2ee::{E2eeOptions, MediaKind};

/// Why a frame could not be encrypted or decrypted.
#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    /// No usable key: no local identity or key for encryption, or no key for the sender
    /// when decrypting. The caller decides whether to drop the frame; it is never sent or
    /// passed on in the clear by this module.
    #[error("no key available for this frame")]
    NoKey,
    /// A key was held but the frame was malformed or failed authentication.
    #[error("frame did not decrypt")]
    Decrypt(#[from] E2eeError),
}

/// Encrypts the local participant's frames and decrypts remote participants' frames.
pub struct FrameCodec {
    ctx: E2eeContext,
}

impl FrameCodec {
    #[must_use]
    pub fn new(options: E2eeOptions) -> Self {
        Self {
            ctx: E2eeContext::new(options),
        }
    }

    /// Name the local participant; [`Self::encrypt`] uses that participant's current key.
    pub fn set_local_identity(&self, identity: &str) {
        self.ctx.set_local_identity(identity);
    }

    /// Install `key` for `participant` at `key_index`, and make it that participant's
    /// current key.
    pub fn set_key(&self, participant: &str, key_index: u8, key: &[u8]) {
        self.ctx.set_key(participant, key_index, key);
    }

    /// Frame and encrypt one outbound frame with the local participant's current key.
    ///
    /// # Errors
    ///
    /// [`FrameError::NoKey`] when there is no local identity or key yet.
    pub fn encrypt(&self, frame: &[u8], kind: MediaKind) -> Result<Vec<u8>, FrameError> {
        self.ctx
            .encrypt_frame(&PlaintextMedia::from_encoder(frame.to_vec()), kind)
            .map(|wire| wire.as_bytes().to_vec())
            .ok_or(FrameError::NoKey)
    }

    /// Decrypt one inbound frame from `participant`, using the key index in its trailer.
    ///
    /// # Errors
    ///
    /// [`FrameError::NoKey`] when nothing is known for `participant`;
    /// [`FrameError::Decrypt`] when the frame is malformed or the key does not open it.
    pub fn decrypt(
        &self,
        frame: &[u8],
        participant: &str,
        kind: MediaKind,
    ) -> Result<Vec<u8>, FrameError> {
        self.ctx
            .decrypt_frame(&WireMedia::from_network(frame.to_vec()), participant, kind)?
            .map(|plain| plain.as_bytes().to_vec())
            .ok_or(FrameError::NoKey)
    }
}
