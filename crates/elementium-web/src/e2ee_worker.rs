//! The E2EE transform worker: the messages it accepts, and, on wasm32, the entry points
//! its JS bootstrap (`e2ee_glue.js`) calls.
//!
//! The main thread owns no keys in the worker path: it posts [`WorkerCommand`]s and the
//! worker applies them to its one [`FrameCodec`]. The worker answers with [`DropReport`]s.
//! Key bytes are zeroised on drop, redacted in `Debug`, and never put in an error.

use std::fmt;

use zeroize::Zeroizing;

use crate::e2ee::{Direction, FrameCodec, MediaKind};

/// Key bytes that cannot be printed.
#[derive(Clone, PartialEq, Eq)]
pub struct KeyBytes(Zeroizing<Vec<u8>>);

impl KeyBytes {
    #[must_use]
    pub fn new(bytes: &[u8]) -> Self {
        Self(Zeroizing::new(bytes.to_vec()))
    }

    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for KeyBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "KeyBytes(<redacted, {} bytes>)", self.0.len())
    }
}

/// Main thread to worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerCommand {
    SetLocalIdentity {
        identity: String,
    },
    SetKey {
        participant: String,
        key_index: u8,
        key: KeyBytes,
    },
}

impl WorkerCommand {
    /// Apply this command to `codec`.
    pub fn apply(&self, codec: &FrameCodec) {
        match self {
            Self::SetLocalIdentity { identity } => codec.set_local_identity(identity),
            Self::SetKey {
                participant,
                key_index,
                key,
            } => codec.set_key(participant, *key_index, key.as_slice()),
        }
    }
}

/// Worker to main thread: the worker's running totals of dropped frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DropReport {
    pub decrypt_failures: u64,
    pub encrypt_failures: u64,
}

/// What a transformer in the worker should do, carried as the `RTCRtpScriptTransform` options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransformOptions {
    pub direction: Direction,
    pub kind: MediaKind,
}

#[cfg(target_arch = "wasm32")]
pub use wire::{e2ee_worker_message, e2ee_worker_transform};

/// True inside the E2EE worker, or any context that is not a page's window.
///
/// The worker loads the application's own wasm module, and initialising it runs the binary's
/// `main`. `main` must return straight away here, or it starts Bevy, whose windowing panics
/// outside a window and leaves the module trapped before the worker can transform a frame.
#[cfg(target_arch = "wasm32")]
#[must_use]
pub fn in_worker() -> bool {
    web_sys::window().is_none()
}

#[cfg(target_arch = "wasm32")]
mod wire {
    use std::rc::Rc;
    use std::sync::Arc;

    use js_sys::{Object, Reflect, Uint8Array};
    use wasm_bindgen::prelude::*;

    use super::{DropReport, KeyBytes, TransformOptions, WorkerCommand};
    use crate::e2ee::{
        Direction, DropCounters, E2eeOptions, FrameCodec, FrameTransform, MediaKind, glue,
        process_js_frame,
    };

    const fn kind_name(kind: MediaKind) -> &'static str {
        match kind {
            MediaKind::Audio => "audio",
            MediaKind::VideoVp8 => "vp8",
            MediaKind::VideoH264 => "h264",
        }
    }

    fn parse_kind(name: &str) -> Option<MediaKind> {
        match name {
            "audio" => Some(MediaKind::Audio),
            "vp8" => Some(MediaKind::VideoVp8),
            "h264" => Some(MediaKind::VideoH264),
            _ => None,
        }
    }

    /// A message or option object did not have the expected shape. Carries no values: they may
    /// be key bytes.
    #[derive(Debug, thiserror::Error)]
    #[error("malformed E2EE worker message: {0}")]
    pub struct Malformed(&'static str);

    fn get(obj: &JsValue, key: &'static str) -> Result<JsValue, Malformed> {
        Reflect::get(obj, &JsValue::from_str(key)).map_err(|_| Malformed(key))
    }

    fn get_string(obj: &JsValue, key: &'static str) -> Result<String, Malformed> {
        get(obj, key)?.as_string().ok_or(Malformed(key))
    }

    fn set(obj: &Object, key: &str, value: &JsValue) {
        // Setting a plain property on a fresh object cannot fail.
        let _ = Reflect::set(obj, &JsValue::from_str(key), value);
    }

    impl WorkerCommand {
        #[must_use]
        pub fn to_js(&self) -> JsValue {
            let obj = Object::new();
            match self {
                Self::SetLocalIdentity { identity } => {
                    set(&obj, "type", &"set_local_identity".into());
                    set(&obj, "identity", &identity.into());
                }
                Self::SetKey {
                    participant,
                    key_index,
                    key,
                } => {
                    set(&obj, "type", &"set_key".into());
                    set(&obj, "participant", &participant.into());
                    set(&obj, "keyIndex", &JsValue::from(u64::from(*key_index)));
                    set(&obj, "key", &Uint8Array::from(key.as_slice()).into());
                }
            }
            obj.into()
        }

        /// # Errors
        ///
        /// [`Malformed`] when `value` is not a command this module posts.
        pub fn from_js(value: &JsValue) -> Result<Self, Malformed> {
            match get_string(value, "type")?.as_str() {
                "set_local_identity" => Ok(Self::SetLocalIdentity {
                    identity: get_string(value, "identity")?,
                }),
                "set_key" => {
                    let key_index = u64::try_from(get(value, "keyIndex")?)
                        .ok()
                        .and_then(|index| u8::try_from(index).ok())
                        .ok_or(Malformed("keyIndex"))?;
                    let key = get(value, "key")?;
                    let key = key
                        .dyn_into::<Uint8Array>()
                        .map_err(|_| Malformed("key"))?
                        .to_vec();
                    let key = KeyBytes::new(&key);
                    Ok(Self::SetKey {
                        participant: get_string(value, "participant")?,
                        key_index,
                        key,
                    })
                }
                _ => Err(Malformed("type")),
            }
        }
    }

    impl DropReport {
        #[must_use]
        pub fn to_js(self) -> JsValue {
            let obj = Object::new();
            set(&obj, "type", &"drops".into());
            set(&obj, "decrypt", &JsValue::from(self.decrypt_failures));
            set(&obj, "encrypt", &JsValue::from(self.encrypt_failures));
            obj.into()
        }

        /// `None` when `value` is not a drop report.
        #[must_use]
        pub fn from_js(value: &JsValue) -> Option<Self> {
            if get_string(value, "type").ok()?.as_str() != "drops" {
                return None;
            }
            let count = |key: &'static str| u64::try_from(get(value, key).ok()?).ok();
            Some(Self {
                decrypt_failures: count("decrypt")?,
                encrypt_failures: count("encrypt")?,
            })
        }
    }

    impl TransformOptions {
        #[must_use]
        pub fn to_js(&self) -> JsValue {
            let obj = Object::new();
            match &self.direction {
                Direction::Send => set(&obj, "direction", &"send".into()),
                Direction::Receive { participant } => {
                    set(&obj, "direction", &"receive".into());
                    set(&obj, "participant", &participant.into());
                }
            }
            set(&obj, "kind", &kind_name(self.kind).into());
            obj.into()
        }

        /// # Errors
        ///
        /// [`Malformed`] when `value` is not options this module built.
        pub fn from_js(value: &JsValue) -> Result<Self, Malformed> {
            let direction = match get_string(value, "direction")?.as_str() {
                "send" => Direction::Send,
                "receive" => Direction::Receive {
                    participant: get_string(value, "participant")?,
                },
                _ => return Err(Malformed("direction")),
            };
            let kind = parse_kind(&get_string(value, "kind")?).ok_or(Malformed("kind"))?;
            Ok(Self { direction, kind })
        }
    }

    /// Everything one worker holds: the codec all its transformers share.
    struct WorkerState {
        codec: Rc<FrameCodec>,
        counters: Arc<DropCounters>,
    }

    thread_local! {
        // Decided overnight, review: default ratchet options; the main thread does not
        // configure the worker's ratcheting yet.
        static STATE: WorkerState = WorkerState {
            codec: Rc::new(FrameCodec::new(E2eeOptions::default())),
            counters: Arc::new(DropCounters::default()),
        };
    }

    /// Called by the bootstrap for every `postMessage` from the main thread.
    #[wasm_bindgen]
    pub fn e2ee_worker_message(data: &JsValue) {
        match WorkerCommand::from_js(data) {
            Ok(command) => STATE.with(|state| command.apply(&state.codec)),
            Err(error) => tracing::warn!(%error, "ignoring unreadable E2EE worker command"),
        }
    }

    /// Called by the bootstrap for every `rtctransform` event.
    #[wasm_bindgen]
    pub fn e2ee_worker_transform(transformer: &JsValue) {
        let streams = (|| {
            let options = TransformOptions::from_js(&get(transformer, "options")?)?;
            Ok::<_, Malformed>((
                options,
                get(transformer, "readable")?,
                get(transformer, "writable")?,
            ))
        })();
        let (options, readable, writable) = match streams {
            Ok(parts) => parts,
            Err(error) => {
                tracing::warn!(%error, "ignoring E2EE transformer with unreadable options");
                return;
            }
        };
        let (transform, counters) = STATE.with(|state| {
            (
                FrameTransform::new(
                    Rc::clone(&state.codec),
                    options.direction,
                    options.kind,
                    Arc::clone(&state.counters),
                ),
                Arc::clone(&state.counters),
            )
        });
        let on_frame = Closure::<dyn FnMut(JsValue, JsValue)>::new(move |frame, controller| {
            if !process_js_frame(&transform, &frame, &controller) {
                glue::post_to_main(
                    &DropReport {
                        decrypt_failures: counters.decrypt_failures(),
                        encrypt_failures: counters.encrypt_failures(),
                    }
                    .to_js(),
                );
            }
        });
        glue::pipe_through(&readable, &writable, on_frame.as_ref());
        // The stream runs for the life of the track and has no owner to drop the closure.
        on_frame.forget();
    }
}
