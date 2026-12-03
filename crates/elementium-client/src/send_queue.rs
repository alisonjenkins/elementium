//! Keeps the SDK's send queue moving after a send failed for a passing reason.
//!
//! After a recoverable error (the network dropped, or the homeserver kept answering 5xx or
//! 429 through the SDK's own retries) the SDK disables that room's send queue and leaves it
//! to the application to enable it again; until then nothing queued in the room is sent.
//! [`SendQueueWatch`] is that application side: it enables the stalled rooms again when sync
//! is back, or, while sync never stopped, after a growing wait.

use std::collections::BTreeSet;
use std::time::Duration;

use elementium_platform::BoxFuture;
use futures_util::{FutureExt as _, pin_mut, select};
use matrix_sdk::Client;
use matrix_sdk::ruma::OwnedRoomId;
use matrix_sdk::send_queue::{RoomSendQueueUpdate, SendQueueRoomError, SendQueueUpdate};
use tokio::sync::broadcast;

use crate::rooms::{TaskGuard, spawn_guarded};
use crate::{CorrelationId, SyncStatus, SyncStatusReceiver};

/// The first wait before a stalled room is tried again while sync is running.
const FIRST_RETRY: Duration = Duration::from_secs(2);
/// The longest wait between two tries.
const LONGEST_RETRY: Duration = Duration::from_mins(1);

/// How long to wait before the next try: doubles from [`FIRST_RETRY`] to [`LONGEST_RETRY`]
/// while tries keep failing, and starts over once something is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RetryDelay(Duration);

impl Default for RetryDelay {
    fn default() -> Self {
        Self(FIRST_RETRY)
    }
}

impl RetryDelay {
    /// The wait before the next try. The one after it is twice as long, up to the limit.
    fn take(&mut self) -> Duration {
        let wait = self.0;
        self.0 = wait.saturating_mul(2).min(LONGEST_RETRY);
        wait
    }

    /// Sending works again: the next failure waits the short first delay.
    fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Re-enables room send queues the SDK disabled after a recoverable error. Dropping it stops
/// the background task.
#[derive(Debug)]
pub struct SendQueueWatch {
    _task: TaskGuard,
}

impl SendQueueWatch {
    /// Start watching `client`'s send queue; the logs carry `session_id`. `sync_status` says
    /// when the homeserver is reachable again.
    #[must_use]
    pub fn start(
        client: &Client,
        sync_status: SyncStatusReceiver,
        session_id: &CorrelationId,
    ) -> Self {
        // Subscribed here, not inside the task: an error before the task first runs counts.
        let errors = client.send_queue().subscribe_errors();
        let updates = client.send_queue().subscribe();
        let task = spawn_guarded(follow(
            client.clone(),
            errors,
            updates,
            sync_status,
            session_id.clone(),
        ));
        Self { _task: task }
    }
}

/// What the watch waits for.
enum Event {
    /// A room's queue failed to send, or the error channel lagged or closed.
    Error(Result<SendQueueRoomError, broadcast::error::RecvError>),
    /// Something was sent: the homeserver takes sends again.
    Sent,
    /// A send queue update that says nothing about the homeserver.
    OtherUpdate,
    /// Sync's status changed.
    SyncChanged,
    /// Sync or the send queue is gone for good: the session is ending.
    Gone,
    /// The wait before the next try is over.
    RetryDue,
}

/// The rooms whose queue the SDK disabled, waiting to be enabled again.
#[derive(Debug, Default)]
struct Stalled {
    rooms: BTreeSet<OwnedRoomId>,
    /// Errors were missed, so any room may be stalled.
    any: bool,
}

/// What a send queue update means to the watch.
const fn classify(update: &Result<SendQueueUpdate, broadcast::error::RecvError>) -> Event {
    match update {
        Ok(SendQueueUpdate {
            update: RoomSendQueueUpdate::SentEvent { .. },
            ..
        }) => Event::Sent,
        Err(broadcast::error::RecvError::Closed) => Event::Gone,
        Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => Event::OtherUpdate,
    }
}

async fn next_event(
    errors: &mut broadcast::Receiver<SendQueueRoomError>,
    updates: &mut broadcast::Receiver<SendQueueUpdate>,
    sync_status: &mut SyncStatusReceiver,
    retry: &mut Option<BoxFuture<'static, ()>>,
) -> Event {
    let error = errors.recv().fuse();
    let update = updates.recv().fuse();
    let sync = sync_status.changed().fuse();
    let due = async {
        match retry.as_mut() {
            Some(wait) => wait.await,
            None => std::future::pending().await,
        }
    }
    .fuse();
    pin_mut!(error, update, sync, due);
    select! {
        error = error => Event::Error(error),
        update = update => classify(&update),
        changed = sync => {
            if changed.is_ok() {
                Event::SyncChanged
            } else {
                Event::Gone
            }
        }
        () = due => Event::RetryDue,
    }
}

async fn follow(
    client: Client,
    mut errors: broadcast::Receiver<SendQueueRoomError>,
    mut updates: broadcast::Receiver<SendQueueUpdate>,
    mut sync_status: SyncStatusReceiver,
    session_id: CorrelationId,
) {
    let mut stalled = Stalled::default();
    let mut delay = RetryDelay::default();
    // The wait before the next try. It runs only while rooms are stalled and sync is
    // running, when nothing else will say that the homeserver answers again.
    let mut retry: Option<BoxFuture<'static, ()>> = None;
    loop {
        let event = next_event(&mut errors, &mut updates, &mut sync_status, &mut retry).await;
        let running = *sync_status.borrow() == SyncStatus::Running;
        match event {
            Event::Error(Ok(error)) if error.is_recoverable => {
                tracing::warn!(
                    %session_id,
                    room_id = %error.room_id,
                    error = %error.error,
                    "sending failed for now; the room's queue waits to be tried again"
                );
                stalled.rooms.insert(error.room_id);
            }
            // The message shows as failed in the timeline, and the SDK holds the room's later
            // messages behind it until it is retried or removed: enabling the queue again
            // would not move it.
            Event::Error(Ok(error)) => {
                tracing::warn!(
                    %session_id,
                    room_id = %error.room_id,
                    error = %error.error,
                    "sending failed for good"
                );
            }
            Event::Error(Err(broadcast::error::RecvError::Lagged(missed))) => {
                tracing::warn!(%session_id, missed, "send errors were missed; every room is tried again");
                stalled.any = true;
            }
            Event::Error(Err(broadcast::error::RecvError::Closed)) | Event::Gone => return,
            Event::Sent => delay.reset(),
            Event::OtherUpdate => {}
            Event::SyncChanged => {
                if running {
                    delay.reset();
                    resume(&client, &mut stalled, &session_id).await;
                }
            }
            Event::RetryDue => {
                retry = None;
                resume(&client, &mut stalled, &session_id).await;
            }
        }
        if !running || (stalled.rooms.is_empty() && !stalled.any) {
            // While sync is down, its return is the signal; with nothing stalled there is
            // nothing to wait for. Either way no timer runs.
            retry = None;
        } else if retry.is_none() {
            retry = Some(Box::pin(matrix_sdk::sleep::sleep(delay.take())));
        }
    }
}

/// Enable the stalled rooms' queues again; the SDK then sends what they hold, in order.
async fn resume(client: &Client, stalled: &mut Stalled, session_id: &CorrelationId) {
    if stalled.rooms.is_empty() && !stalled.any {
        return;
    }
    tracing::info!(
        %session_id,
        rooms = stalled.rooms.len(),
        every_room = stalled.any,
        "trying stalled send queues again"
    );
    let rooms = std::mem::take(&mut stalled.rooms);
    if std::mem::take(&mut stalled.any) {
        client.send_queue().set_enabled(true).await;
        return;
    }
    for room_id in rooms {
        if let Some(room) = client.get_room(&room_id) {
            room.send_queue().set_enabled(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_retry_delay_doubles_up_to_its_limit_and_starts_over_after_a_reset() {
        let mut delay = RetryDelay::default();
        let waits: Vec<u64> = (0..7).map(|_| delay.take().as_secs()).collect();
        assert_eq!(waits, [2, 4, 8, 16, 32, 60, 60]);
        delay.reset();
        assert_eq!(delay.take(), FIRST_RETRY);
    }
}
