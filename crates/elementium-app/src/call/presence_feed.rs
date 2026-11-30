//! Keeps [`CallPresence`] current for the open room.
//!
//! Decided overnight, review: while a room is open the feed polls the room's call membership
//! every [`POLL_INTERVAL`] through [`PresenceFeed`], the same read the running call uses
//! ([`super::participants`]). It reuses that read instead of watching sync, so expiry is applied
//! at each poll against the clock: a member whose `expires` has passed drops out within one
//! interval, and a leave (an emptied event) drops out the same way. One poll task runs per open
//! room; opening another room, or closing the room, stops it.
//!
//! A failed read keeps the last count. A homeserver blip should not flip the hint to "start a
//! call"; the next good read replaces it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bevy::prelude::*;
use elementium_platform::BoxFuture;
use elementium_platform::call_media::ParticipantId;

use super::participants::{POLL_INTERVAL, RoomStateParticipants, StateReadError};
use super::presence::{CallPresence, people};
use crate::client_bridge::RoomOpenState;
use crate::client_port::ClientPort;
use crate::runtime::AsyncBridge;

/// Reads who is in the call of a room.
pub trait PresenceFeed: Send + Sync + 'static {
    /// The other devices in `room_id`'s call right now, this device left out.
    fn read<'a>(
        &'a self,
        room_id: &'a str,
    ) -> BoxFuture<'a, Result<Vec<ParticipantId>, StateReadError>>;
}

/// [`PresenceFeed`] over the signed-in client's room state.
#[derive(Clone)]
pub struct ClientPresence {
    port: Arc<dyn ClientPort + Send + Sync>,
}

impl std::fmt::Debug for ClientPresence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientPresence").finish_non_exhaustive()
    }
}

impl ClientPresence {
    #[must_use]
    pub fn new(port: Arc<dyn ClientPort + Send + Sync>) -> Self {
        Self { port }
    }
}

impl PresenceFeed for ClientPresence {
    fn read<'a>(
        &'a self,
        room_id: &'a str,
    ) -> BoxFuture<'a, Result<Vec<ParticipantId>, StateReadError>> {
        Box::pin(async move {
            let account = self
                .port
                .call_account()
                .map_err(|error| StateReadError::Request(error.to_string()))?;
            RoomStateParticipants {
                port: account.http,
                homeserver: account.homeserver,
                room_id: room_id.to_owned(),
                own: ParticipantId {
                    user_id: account.user_id,
                    device_id: account.device_id,
                },
                poll_interval: POLL_INTERVAL,
            }
            .read()
            .await
        })
    }
}

/// One reading handed from the poll task to the Bevy side.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Reading {
    room_id: String,
    people: usize,
}

type Slot = Arc<Mutex<Option<Reading>>>;

/// The poll task of the open room.
struct Poller {
    room_id: String,
    stop: Arc<AtomicBool>,
}

impl Drop for Poller {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

#[derive(Resource)]
struct PresencePolling {
    feed: Arc<dyn PresenceFeed>,
    interval: Duration,
    slot: Slot,
    active: Option<Poller>,
}

/// Registers [`CallPresence`] and the systems that keep it current. Add
/// [`crate::runtime::RuntimePlugin`] too: without the async bridge nothing is polled.
pub struct CallPresencePlugin {
    feed: Arc<dyn PresenceFeed>,
    interval: Duration,
}

impl CallPresencePlugin {
    #[must_use]
    pub fn new(feed: impl PresenceFeed) -> Self {
        Self {
            feed: Arc::new(feed),
            interval: POLL_INTERVAL,
        }
    }

    /// Polls every `interval` instead of [`POLL_INTERVAL`].
    #[must_use]
    pub const fn with_interval(mut self, interval: Duration) -> Self {
        self.interval = interval;
        self
    }
}

impl Plugin for CallPresencePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<CallPresence>()
            .init_resource::<RoomOpenState>()
            .insert_resource(PresencePolling {
                feed: Arc::clone(&self.feed),
                interval: self.interval,
                slot: Slot::default(),
                active: None,
            })
            .add_systems(Update, (follow_room, publish).chain());
    }
}

/// Polls `room_id` until `stop` is set.
async fn poll(
    feed: Arc<dyn PresenceFeed>,
    room_id: String,
    slot: Slot,
    stop: Arc<AtomicBool>,
    interval: Duration,
) {
    let mut warned = false;
    while !stop.load(Ordering::Acquire) {
        match feed.read(&room_id).await {
            Ok(devices) => {
                warned = false;
                if !stop.load(Ordering::Acquire) {
                    let reading = Reading {
                        room_id: room_id.clone(),
                        people: people(&devices),
                    };
                    let mut held = slot.lock().unwrap_or_else(PoisonError::into_inner);
                    // Only a different reading is worth a frame.
                    if held.as_ref() != Some(&reading) {
                        *held = Some(reading);
                        drop(held);
                        elementium_platform::ui_wake::request();
                    }
                }
            }
            // A failing homeserver would otherwise fill the log at the poll rate.
            Err(error) if !warned => {
                tracing::warn!(%error, %room_id, "reading the room's call members failed; retrying");
                warned = true;
            }
            Err(_) => {}
        }
        tokio::time::sleep(interval).await;
    }
}

#[allow(clippy::needless_pass_by_value)]
fn follow_room(
    room: Res<RoomOpenState>,
    mut polling: ResMut<PresencePolling>,
    mut presence: ResMut<CallPresence>,
    bridge: Option<Res<AsyncBridge>>,
) {
    let wanted = match &*room {
        RoomOpenState::Open(opened) => Some(opened.room_id.as_str()),
        _ => None,
    };
    if polling.active.as_ref().map(|p| p.room_id.as_str()) == wanted {
        return;
    }
    // Dropping the old poller stops it.
    polling.active = None;
    *polling.slot.lock().unwrap_or_else(PoisonError::into_inner) = None;
    if *presence != CallPresence::default() {
        *presence = CallPresence::default();
    }
    let Some(room_id) = wanted else { return };
    let Some(bridge) = bridge.as_deref() else {
        tracing::warn!(%room_id, "not watching the room's call: the async bridge is not running");
        return;
    };
    let stop = Arc::new(AtomicBool::new(false));
    bridge.spawn(
        poll(
            Arc::clone(&polling.feed),
            room_id.to_owned(),
            Arc::clone(&polling.slot),
            Arc::clone(&stop),
            polling.interval,
        ),
        |(), _| {},
    );
    polling.active = Some(Poller {
        room_id: room_id.to_owned(),
        stop,
    });
}

#[allow(clippy::needless_pass_by_value)]
fn publish(polling: Res<PresencePolling>, mut presence: ResMut<CallPresence>) {
    let reading = polling
        .slot
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let Some(reading) = reading else { return };
    let current = polling.active.as_ref().map(|p| p.room_id.as_str());
    if current != Some(reading.room_id.as_str()) {
        return;
    }
    let next = CallPresence {
        room_id: Some(reading.room_id),
        people: reading.people,
    };
    if *presence != next {
        *presence = next;
    }
}
