//! The bridge between async work and Bevy's schedule.
//!
//! Bevy systems are synchronous; Matrix, LiveKit and the media pipeline are async. A system
//! hands a future to [`AsyncBridge::spawn`] and names a callback; the future runs on the
//! async executor, and when it finishes its result waits in a channel until
//! [`apply_completions`] runs the callback on the Bevy side with `&mut World`.
//!
//! Native builds own a tokio runtime. The browser build has no tokio; it runs the future on
//! the page's event loop with `wasm_bindgen_futures::spawn_local`. That `cfg` lives here for
//! now; T055 moves every platform `cfg` into `platform.rs`.

use std::future::Future;
use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver, Sender};

use bevy::prelude::*;

/// Runs on the Bevy side with the finished future's result.
type Completion = Box<dyn FnOnce(&mut World) + Send>;

/// Owns the async executor and the channel its results come back on.
#[derive(Resource)]
pub struct AsyncBridge {
    #[cfg(not(target_arch = "wasm32"))]
    runtime: Option<tokio::runtime::Runtime>,
    sender: Sender<Completion>,
    receiver: Mutex<Receiver<Completion>>,
}

/// The async executor could not be started.
#[derive(Debug, thiserror::Error)]
#[error("could not start the async runtime")]
pub struct RuntimeError(#[source] std::io::Error);

impl AsyncBridge {
    /// Start the executor.
    ///
    /// # Errors
    /// Returns an error if the operating system refuses the runtime's threads.
    pub fn new() -> Result<Self, RuntimeError> {
        let (sender, receiver) = mpsc::channel();
        Ok(Self {
            #[cfg(not(target_arch = "wasm32"))]
            runtime: Some(
                tokio::runtime::Builder::new_multi_thread()
                    .thread_name("elementium-async")
                    .enable_all()
                    .build()
                    .map_err(RuntimeError)?,
            ),
            sender,
            receiver: Mutex::new(receiver),
        })
    }

    /// Run `future` on the executor, then `on_done(result, world)` on the Bevy side during
    /// the next [`apply_completions`] after it finishes.
    pub fn spawn<T, F>(&self, future: F, on_done: impl FnOnce(T, &mut World) + Send + 'static)
    where
        T: Send + 'static,
        F: Future<Output = T> + Send + 'static,
    {
        let sender = self.sender.clone();
        let task = async move {
            let result = future.await;
            let completion: Completion = Box::new(move |world| on_done(result, world));
            // The receiver lives as long as the bridge; a closed channel means the app is
            // shutting down and nobody is left to hear the result.
            drop(sender.send(completion));
        };
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(runtime) = &self.runtime {
            runtime.spawn(task);
        }
        #[cfg(target_arch = "wasm32")]
        wasm_bindgen_futures::spawn_local(task);
    }

    fn drain(&self) -> Vec<Completion> {
        // A poisoned lock only means another system panicked mid-drain; the queue is intact.
        let receiver = self
            .receiver
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        receiver.try_iter().collect()
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for AsyncBridge {
    fn drop(&mut self) {
        // Do not block app exit on tasks that are still waiting on the network.
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

/// Run every completion that has arrived since the last frame.
pub fn apply_completions(world: &mut World) {
    let Some(bridge) = world.get_resource::<AsyncBridge>() else {
        return;
    };
    for completion in bridge.drain() {
        completion(world);
    }
}

/// Registers [`AsyncBridge`] and the system that delivers its results.
pub struct RuntimePlugin;

impl Plugin for RuntimePlugin {
    fn build(&self, app: &mut App) {
        match AsyncBridge::new() {
            Ok(bridge) => {
                app.insert_resource(bridge);
                // STUB (red): completions are not applied yet.
            }
            Err(error) => tracing::error!(%error, "async bridge unavailable"),
        }
    }
}
