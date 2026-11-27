//! Attaching the frame transform to `RTCRtpSender`s and `RTCRtpReceiver`s (wasm32 only).
//!
//! Prefers `RTCRtpScriptTransform` (the transform runs in a worker), falls back to
//! `createEncodedStreams()` (Chromium's legacy insertable streams, on the page's thread), and
//! otherwise reports [`AttachError::Unsupported`]. Detection is by feature, not user agent.
//! A frame that fails to encrypt or decrypt is dropped and counted, see [`DropCounters`].

use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

use wasm_bindgen::prelude::*;
use web_sys::{RtcRtpReceiver, RtcRtpSender};

use crate::e2ee::{
    Direction, DropCounters, E2eeOptions, FrameCodec, FrameTransform, MediaKind, glue,
    process_js_frame,
};
use crate::e2ee_worker::{DropReport, KeyBytes, TransformOptions, WorkerCommand};

/// How frames reach the transform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransformPath {
    /// `RTCRtpScriptTransform`: the transform runs in a worker.
    ScriptTransform,
    /// `createEncodedStreams()`: the transform runs on the page's thread. The peer connection
    /// must have been created with `encodedInsertableStreams: true`.
    EncodedStreams,
}

#[derive(Debug, thiserror::Error)]
pub enum AttachError {
    /// Neither API exists. The caller should tell the user end-to-end encrypted media is
    /// unavailable here and must not carry on with unencrypted media.
    #[error(
        "this browser supports neither RTCRtpScriptTransform nor insertable streams, so \
         end-to-end encrypted media is unavailable"
    )]
    Unsupported,
    #[error("could not start the E2EE worker: {0}")]
    WorkerStart(String),
    #[error("could not attach the E2EE transform: {0}")]
    Attach(String),
}

/// The best available path.
///
/// # Errors
///
/// [`AttachError::Unsupported`] when the browser has neither API.
pub fn detect_path() -> Result<TransformPath, AttachError> {
    if glue::script_transform_supported() {
        Ok(TransformPath::ScriptTransform)
    } else if glue::encoded_streams_supported() {
        Ok(TransformPath::EncodedStreams)
    } else {
        Err(AttachError::Unsupported)
    }
}

enum Backend {
    Worker {
        worker: JsValue,
        _on_message: Closure<dyn FnMut(JsValue)>,
    },
    Local {
        codec: Rc<FrameCodec>,
    },
}

/// One call's frame E2EE: the keys, the transform path and the drop counters.
pub struct E2eeSession {
    path: TransformPath,
    backend: Backend,
    counters: Arc<DropCounters>,
    worker_error: Rc<RefCell<Option<String>>>,
}

impl fmt::Debug for E2eeSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("E2eeSession")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl Drop for E2eeSession {
    fn drop(&mut self) {
        if let Backend::Worker { worker, .. } = &self.backend {
            glue::terminate_worker(worker);
        }
    }
}

impl E2eeSession {
    /// Start a session on the best available path.
    ///
    /// # Errors
    ///
    /// [`AttachError::Unsupported`] when the browser has neither API;
    /// [`AttachError::WorkerStart`] when the worker could not be created.
    pub fn new(options: E2eeOptions) -> Result<Self, AttachError> {
        Self::with_path(detect_path()?, options)
    }

    /// Start a session on `path`, which must be one [`detect_path`] could return.
    ///
    /// Decided overnight, review: `options` configure only the page-thread path; the worker
    /// uses the defaults until a ratchet-configuration message exists.
    ///
    /// # Errors
    ///
    /// [`AttachError::WorkerStart`] when the worker could not be created.
    pub fn with_path(path: TransformPath, options: E2eeOptions) -> Result<Self, AttachError> {
        let counters = Arc::new(DropCounters::default());
        let worker_error = Rc::new(RefCell::new(None));
        let backend = match path {
            TransformPath::EncodedStreams => Backend::Local {
                codec: Rc::new(FrameCodec::new(options)),
            },
            TransformPath::ScriptTransform => {
                let on_counts = Arc::clone(&counters);
                let on_error = Rc::clone(&worker_error);
                let on_message = Closure::<dyn FnMut(JsValue)>::new(move |data: JsValue| {
                    if let Some(report) = DropReport::from_js(&data) {
                        on_counts.set(report.decrypt_failures, report.encrypt_failures);
                    } else if let Some(message) = js_sys::Reflect::get(&data, &"message".into())
                        .ok()
                        .and_then(|m| m.as_string())
                    {
                        tracing::error!(%message, "E2EE worker failed");
                        *on_error.borrow_mut() = Some(message);
                    }
                });
                let glue_url = glue::GLUE_URL.with(Clone::clone);
                let worker =
                    glue::spawn_worker(&glue_url, &wasm_bindgen::module(), on_message.as_ref())
                        .map_err(|e| AttachError::WorkerStart(format!("{e:?}")))?;
                Backend::Worker {
                    worker,
                    _on_message: on_message,
                }
            }
        };
        Ok(Self {
            path,
            backend,
            counters,
            worker_error,
        })
    }

    #[must_use]
    pub const fn path(&self) -> TransformPath {
        self.path
    }

    /// Frames dropped so far; the stats code reads this.
    #[must_use]
    pub fn counters(&self) -> Arc<DropCounters> {
        Arc::clone(&self.counters)
    }

    /// Inbound frames dropped because they did not decrypt.
    #[must_use]
    pub fn decrypt_failures(&self) -> u64 {
        self.counters.decrypt_failures()
    }

    /// The worker's last failure (it could not load, say), if any. Frames stay blocked while
    /// it is set: nothing is sent or shown unencrypted.
    #[must_use]
    pub fn worker_error(&self) -> Option<String> {
        self.worker_error.borrow().clone()
    }

    pub fn set_local_identity(&self, identity: &str) {
        self.send(&WorkerCommand::SetLocalIdentity {
            identity: identity.into(),
        });
    }

    pub fn set_key(&self, participant: &str, key_index: u8, key: &[u8]) {
        self.send(&WorkerCommand::SetKey {
            participant: participant.into(),
            key_index,
            key: KeyBytes::new(key),
        });
    }

    fn send(&self, command: &WorkerCommand) {
        match &self.backend {
            Backend::Worker { worker, .. } => glue::post_to_worker(worker, &command.to_js()),
            Backend::Local { codec } => command.apply(codec),
        }
    }

    /// Encrypt everything `sender` sends. Call before the first frame is produced.
    ///
    /// # Errors
    ///
    /// [`AttachError::Attach`] when the browser refuses the transform.
    pub fn attach_sender(&self, sender: &RtcRtpSender, kind: MediaKind) -> Result<(), AttachError> {
        self.attach(
            sender.as_ref(),
            TransformOptions {
                direction: Direction::Send,
                kind,
            },
        )
    }

    /// Decrypt everything `receiver` receives as `participant`'s frames.
    ///
    /// # Errors
    ///
    /// [`AttachError::Attach`] when the browser refuses the transform.
    pub fn attach_receiver(
        &self,
        receiver: &RtcRtpReceiver,
        participant: &str,
        kind: MediaKind,
    ) -> Result<(), AttachError> {
        self.attach(
            receiver.as_ref(),
            TransformOptions {
                direction: Direction::Receive {
                    participant: participant.into(),
                },
                kind,
            },
        )
    }

    fn attach(&self, rtp: &JsValue, options: TransformOptions) -> Result<(), AttachError> {
        let describe = |e: JsValue| AttachError::Attach(format!("{e:?}"));
        match &self.backend {
            Backend::Worker { worker, .. } => {
                glue::set_script_transform(rtp, worker, &options.to_js()).map_err(describe)
            }
            Backend::Local { codec } => {
                let streams = glue::create_encoded_streams(rtp).map_err(describe)?;
                let transform = FrameTransform::new(
                    Rc::clone(codec),
                    options.direction,
                    options.kind,
                    Arc::clone(&self.counters),
                );
                let on_frame =
                    Closure::<dyn FnMut(JsValue, JsValue)>::new(move |frame, controller| {
                        process_js_frame(&transform, &frame, &controller);
                    });
                glue::pipe_through(
                    &glue::streams_readable(&streams),
                    &glue::streams_writable(&streams),
                    on_frame.as_ref(),
                );
                // The stream runs for the life of the track and has no owner to drop it.
                on_frame.forget();
                Ok(())
            }
        }
    }
}
