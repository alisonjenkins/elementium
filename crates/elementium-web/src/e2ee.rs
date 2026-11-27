//! Frame E2EE for the browser: one encoded frame in, one encoded frame out, in the
//! `elementium-e2ee` wire framing.
//!
//! [`FrameCodec`] is the bare codec. [`FrameTransform`] adds the per-frame policy the
//! transform streams apply: a frame that cannot be processed is dropped and counted,
//! never passed on in the clear or as ciphertext.
//!
//! Decided overnight, review: this compiles `elementium-e2ee` to wasm32 and calls it,
//! rather than reimplementing the framing over `SubtleCrypto`. One implementation means
//! native and web cannot drift apart on the trailer, the AAD or the H.264 escaping, and
//! `SubtleCrypto` is async, which a per-frame transform cannot afford.
//!
//! Keys and frame bytes are never logged and never appear in an error.

use std::fmt;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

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

/// Bindings to `e2ee_glue.js`.
#[cfg(target_arch = "wasm32")]
pub(crate) mod glue {
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen(module = "/src/e2ee_glue.js")]
    extern "C" {
        #[wasm_bindgen(js_name = postToMain)]
        pub fn post_to_main(message: &JsValue);

        #[wasm_bindgen(js_name = pipeThrough)]
        pub fn pipe_through(readable: &JsValue, writable: &JsValue, on_frame: &JsValue);

        #[wasm_bindgen(js_name = frameData)]
        pub fn frame_data(frame: &JsValue) -> js_sys::Uint8Array;

        #[wasm_bindgen(js_name = enqueueFrame)]
        pub fn enqueue_frame(controller: &JsValue, frame: &JsValue, bytes: &[u8]);

        #[wasm_bindgen(js_name = scriptTransformSupported)]
        pub fn script_transform_supported() -> bool;

        #[wasm_bindgen(js_name = encodedStreamsSupported)]
        pub fn encoded_streams_supported() -> bool;

        #[wasm_bindgen(js_name = spawnWorker, catch)]
        pub fn spawn_worker(
            glue_url: &str,
            wasm_module: &JsValue,
            on_message: &JsValue,
        ) -> Result<JsValue, JsValue>;

        #[wasm_bindgen(js_name = postToWorker)]
        pub fn post_to_worker(worker: &JsValue, message: &JsValue);

        #[wasm_bindgen(js_name = terminateWorker)]
        pub fn terminate_worker(worker: &JsValue);

        #[wasm_bindgen(js_name = setScriptTransform, catch)]
        pub fn set_script_transform(
            rtp_object: &JsValue,
            worker: &JsValue,
            options: &JsValue,
        ) -> Result<(), JsValue>;

        #[wasm_bindgen(js_name = createEncodedStreams, catch)]
        pub fn create_encoded_streams(rtp_object: &JsValue) -> Result<JsValue, JsValue>;

        #[wasm_bindgen(js_name = streamsReadable)]
        pub fn streams_readable(streams: &JsValue) -> JsValue;

        #[wasm_bindgen(js_name = streamsWritable)]
        pub fn streams_writable(streams: &JsValue) -> JsValue;
    }

    #[wasm_bindgen]
    extern "C" {
        /// URL of this module's own JS glue, which a worker imports to load the same wasm.
        #[wasm_bindgen(thread_local_v2, js_namespace = ["import", "meta"], js_name = url)]
        pub static GLUE_URL: String;
    }
}

/// Run one `RTCEncodedAudioFrame` / `RTCEncodedVideoFrame` through `transform`: forward it with
/// its payload replaced, or drop it. Returns whether the frame was forwarded.
#[cfg(target_arch = "wasm32")]
pub(crate) fn process_js_frame(
    transform: &FrameTransform,
    frame: &wasm_bindgen::JsValue,
    controller: &wasm_bindgen::JsValue,
) -> bool {
    let payload = glue::frame_data(frame).to_vec();
    transform.process(&payload).is_some_and(|out| {
        glue::enqueue_frame(controller, frame, &out);
        true
    })
}

// Manual impl: the context holds key material, which must not reach a log or a panic message.
impl fmt::Debug for FrameCodec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FrameCodec").finish_non_exhaustive()
    }
}

/// Which way a [`FrameTransform`] runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Direction {
    /// Encrypt outbound frames with the local participant's key.
    Send,
    /// Decrypt inbound frames as `participant`'s.
    Receive { participant: String },
}

/// Frames dropped by a transform, shared with whoever reports stats.
#[derive(Debug, Default)]
pub struct DropCounters {
    decrypt_failures: AtomicU64,
    encrypt_failures: AtomicU64,
}

impl DropCounters {
    /// Inbound frames dropped because they did not decrypt or no key was held.
    #[must_use]
    pub fn decrypt_failures(&self) -> u64 {
        self.decrypt_failures.load(Ordering::Relaxed)
    }

    /// Outbound frames dropped because no key was held (never sent in the clear).
    #[must_use]
    pub fn encrypt_failures(&self) -> u64 {
        self.encrypt_failures.load(Ordering::Relaxed)
    }

    /// Overwrite both counts; the main thread uses this to mirror a worker's totals.
    pub fn set(&self, decrypt_failures: u64, encrypt_failures: u64) {
        self.decrypt_failures
            .store(decrypt_failures, Ordering::Relaxed);
        self.encrypt_failures
            .store(encrypt_failures, Ordering::Relaxed);
    }
}

/// One direction of one media stream: what a transform stream does to each frame.
pub struct FrameTransform {
    codec: Rc<FrameCodec>,
    direction: Direction,
    kind: MediaKind,
    counters: Arc<DropCounters>,
}

impl fmt::Debug for FrameTransform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FrameTransform")
            .field("direction", &self.direction)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl FrameTransform {
    #[must_use]
    pub const fn new(
        codec: Rc<FrameCodec>,
        direction: Direction,
        kind: MediaKind,
        counters: Arc<DropCounters>,
    ) -> Self {
        Self {
            codec,
            direction,
            kind,
            counters,
        }
    }

    /// The bytes to forward for `frame`, or `None` to drop it (and count the drop).
    #[must_use]
    pub fn process(&self, frame: &[u8]) -> Option<Vec<u8>> {
        match &self.direction {
            Direction::Send => self.codec.encrypt(frame, self.kind).ok().or_else(|| {
                self.counters
                    .encrypt_failures
                    .fetch_add(1, Ordering::Relaxed);
                None
            }),
            Direction::Receive { participant } => self
                .codec
                .decrypt(frame, participant, self.kind)
                .ok()
                .or_else(|| {
                    self.counters
                        .decrypt_failures
                        .fetch_add(1, Ordering::Relaxed);
                    None
                }),
        }
    }
}
