//! The bridge between async work and Bevy's schedule.
//!
//! Bevy systems are synchronous; Matrix, `LiveKit` and the media pipeline are async. A system
//! hands a future to [`AsyncBridge::spawn`] and names a callback; the future runs on the
//! async executor, and when it finishes its result waits in a channel until
//! [`apply_completions`] runs the callback on the Bevy side with `&mut World`.
//!
//! The executor is [`platform::Executor`]: a tokio runtime natively, the page's event loop in
//! the browser.

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver, Sender};

use bevy::prelude::*;
use elementium_platform::MaybeSend;

use crate::platform::{Executor, LineHandler};

/// Runs on the Bevy side with the finished future's result.
type Completion = Box<dyn FnOnce(&mut World) + Send>;

/// Owns the async executor and the channel its results come back on.
#[derive(Resource)]
pub struct AsyncBridge {
    executor: Executor,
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
            executor: Executor::new().map_err(RuntimeError)?,
            sender,
            receiver: Mutex::new(receiver),
        })
    }

    /// Run `future` on the executor, then `on_done(result, world)` on the Bevy side during
    /// the next [`apply_completions`] after it finishes.
    pub fn spawn<T, F>(&self, future: F, on_done: impl FnOnce(T, &mut World) + Send + 'static)
    where
        T: Send + 'static,
        F: Future<Output = T> + MaybeSend + 'static,
    {
        let sender = self.sender.clone();
        let task = async move {
            let result = future.await;
            let completion: Completion = Box::new(move |world| on_done(result, world));
            // The receiver lives as long as the bridge; a closed channel means the app is
            // shutting down and nobody is left to hear the result.
            if sender.send(completion).is_ok() {
                // The UI draws only when something changed; this result is a change.
                elementium_platform::ui_wake::request();
            }
        };
        self.executor.spawn(task);
    }

    /// Listen on `addr` for newline-delimited requests, answered by `handler` on the executor.
    /// Returns the address bound.
    ///
    /// # Errors
    /// The address could not be bound, or this target cannot listen.
    pub fn serve_lines(
        &self,
        addr: SocketAddr,
        handler: LineHandler,
    ) -> std::io::Result<SocketAddr> {
        self.executor.serve_lines(addr, handler)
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
                app.insert_resource(bridge)
                    .add_systems(First, apply_completions);
            }
            Err(error) => tracing::error!(%error, "async bridge unavailable"),
        }
    }
}
