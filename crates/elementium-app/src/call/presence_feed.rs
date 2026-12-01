//! Keeps [`CallPresence`] current for the open room.
//!
//! Decided overnight, review: while a room is open the feed watches the room's call memberships
//! as sync stores them, through [`PresenceFeed`], the same feed the running call uses
//! ([`super::participants::SyncParticipants`]). It reads again when sync delivers a membership
//! event, so a join or a leave (an emptied event) shows as soon as it syncs, and when the first
//! membership it counted expires, so a member who stopped refreshing drops out on time. One watch
//! runs per open room; opening another room, or closing the room, stops it.
//!
//! A failed read keeps the last count. A store blip should not flip the hint to "start a call";
//! the next good read replaces it.

use std::sync::{Arc, Mutex, PoisonError};

use bevy::prelude::*;
use elementium_platform::call_media::ParticipantId;
use futures_util::future::{AbortHandle, abortable};

use super::participants::{CallMemberSource, SyncParticipants};
use super::presence::{CallPresence, people};
use crate::client_bridge::RoomOpenState;
use crate::client_port::ClientPort;
use crate::runtime::AsyncBridge;

/// The participants feed of one room, over any membership source.
pub type RoomParticipants = SyncParticipants<Box<dyn CallMemberSource>>;

/// Watches who is in the call of a room.
pub trait PresenceFeed: Send + Sync + 'static {
    /// The participants feed of `room_id`, this device left out.
    ///
    /// # Errors
    /// Why the room cannot be watched, such as no signed-in account.
    fn watch(&self, room_id: &str) -> Result<RoomParticipants, String>;
}

/// [`PresenceFeed`] over the signed-in client's synced room state.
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
    fn watch(&self, room_id: &str) -> Result<RoomParticipants, String> {
        let account = self
            .port
            .call_account()
            .map_err(|error| error.to_string())?;
        Ok(SyncParticipants {
            source: Box::new(account.member_watch(room_id)),
            own: ParticipantId {
                user_id: account.user_id,
                device_id: account.device_id,
            },
        })
    }
}

/// One reading handed from the watch task to the Bevy side.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Reading {
    room_id: String,
    people: usize,
}

type Slot = Arc<Mutex<Option<Reading>>>;

/// The watch task of the open room. Dropping it stops the task.
struct Watcher {
    room_id: String,
    task: AbortHandle,
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Resource)]
struct PresenceWatch {
    feed: Arc<dyn PresenceFeed>,
    slot: Slot,
    active: Option<Watcher>,
}

/// Registers [`CallPresence`] and the systems that keep it current. Add
/// [`crate::runtime::RuntimePlugin`] too: without the async bridge nothing is watched.
pub struct CallPresencePlugin {
    feed: Arc<dyn PresenceFeed>,
}

impl CallPresencePlugin {
    #[must_use]
    pub fn new(feed: impl PresenceFeed) -> Self {
        Self {
            feed: Arc::new(feed),
        }
    }
}

impl Plugin for CallPresencePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<CallPresence>()
            .init_resource::<RoomOpenState>()
            .insert_resource(PresenceWatch {
                feed: Arc::clone(&self.feed),
                slot: Slot::default(),
                active: None,
            })
            .add_systems(Update, (follow_room, publish).chain());
    }
}

/// Writes each change in `room_id`'s call to `slot`, until it is aborted.
async fn watch(participants: RoomParticipants, room_id: String, slot: Slot) {
    let mut known = participants.next(None).await;
    loop {
        let reading = Reading {
            room_id: room_id.clone(),
            people: people(&known),
        };
        // Only a different reading is worth a frame.
        let changed = {
            let mut held = slot.lock().unwrap_or_else(PoisonError::into_inner);
            let changed = held.as_ref() != Some(&reading);
            if changed {
                *held = Some(reading);
            }
            changed
        };
        if changed {
            elementium_platform::ui_wake::request();
        }
        known = participants.next(Some(&known)).await;
    }
}

#[allow(clippy::needless_pass_by_value)]
fn follow_room(
    room: Res<RoomOpenState>,
    mut watching: ResMut<PresenceWatch>,
    mut presence: ResMut<CallPresence>,
    bridge: Option<Res<AsyncBridge>>,
) {
    // A room still loading its messages counts: the call button shows by then, and needs to
    // say whether a call is going. Its watch carries on once the room has opened.
    let wanted = match &*room {
        RoomOpenState::Open(opened) => Some(opened.room_id.as_str()),
        RoomOpenState::Opening { room_id } => Some(room_id.as_str()),
        _ => None,
    };
    if watching.active.as_ref().map(|w| w.room_id.as_str()) == wanted {
        return;
    }
    // Dropping the old watcher stops it.
    watching.active = None;
    *watching.slot.lock().unwrap_or_else(PoisonError::into_inner) = None;
    if *presence != CallPresence::default() {
        *presence = CallPresence::default();
    }
    let Some(room_id) = wanted else { return };
    let Some(bridge) = bridge.as_deref() else {
        tracing::warn!(%room_id, "not watching the room's call: the async bridge is not running");
        return;
    };
    let participants = match watching.feed.watch(room_id) {
        Ok(participants) => participants,
        Err(error) => {
            tracing::warn!(%error, %room_id, "not watching the room's call");
            return;
        }
    };
    let (task, handle) = abortable(watch(
        participants,
        room_id.to_owned(),
        Arc::clone(&watching.slot),
    ));
    bridge.spawn(task, |_, _| {});
    watching.active = Some(Watcher {
        room_id: room_id.to_owned(),
        task: handle,
    });
}

#[allow(clippy::needless_pass_by_value)]
fn publish(watching: Res<PresenceWatch>, mut presence: ResMut<CallPresence>) {
    let reading = watching
        .slot
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let Some(reading) = reading else { return };
    let current = watching.active.as_ref().map(|w| w.room_id.as_str());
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
