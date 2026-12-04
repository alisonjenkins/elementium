//! The bridge for read receipts: while a room is open and the app has focus, its latest event
//! is marked read, so the room's unread counts clear in the room list.

use std::time::Duration;

use bevy::prelude::*;
use elementium_client::{EventRef, ItemBody, TimelineItem};

use super::{AuthState, BridgeSet, ClientHandle, TimelineState};
use crate::client_port::ClientPortError;
use crate::runtime::AsyncBridge;

/// Where marking the open room read stands.
#[derive(Resource, Debug, Default)]
pub struct ReadReceiptState {
    /// The room this state is about; it starts afresh whenever another room opens.
    pub room_id: Option<String>,
    /// The latest event the homeserver took a receipt for, so the same one is not sent twice.
    /// A receipt that failed is not recorded here: it is sent again after a wait.
    pub marked: Option<String>,
    /// A receipt is with the homeserver; the next waits until it finishes.
    pub sending: bool,
    pub error: Option<ClientPortError>,
    /// Receipts that failed in a row; each one makes the wait before the next try longer.
    pub failures: u32,
    /// When a failed receipt may be tried again, on the real clock; `None` when none failed.
    pub retry_due: Option<Duration>,
}

/// The wait before the first retry of a failed receipt; each later one doubles it, up to
/// [`MAX_RETRY_DELAY`].
const FIRST_RETRY_DELAY: Duration = Duration::from_secs(1);

/// The longest wait between two tries: a homeserver that stays down is asked once a minute.
const MAX_RETRY_DELAY: Duration = Duration::from_mins(1);

/// How long to wait after `failures` failed receipts in a row (counted from 0).
fn retry_delay(failures: u32) -> Duration {
    1_u32
        .checked_shl(failures)
        .and_then(|factor| FIRST_RETRY_DELAY.checked_mul(factor))
        .map_or(MAX_RETRY_DELAY, |delay| delay.min(MAX_RETRY_DELAY))
}

/// The read receipt bridge's systems. Run after [`BridgeSet`].
#[derive(Debug, Default, Clone, Copy)]
pub struct ReadReceiptBridgePlugin;

impl Plugin for ReadReceiptBridgePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ReadReceiptState>()
            .add_systems(Update, mark_open_room_read.after(BridgeSet));
    }
}

/// The event id of the newest event in `items` that the homeserver knows about.
#[must_use]
pub fn latest_remote_event(items: &[TimelineItem]) -> Option<&str> {
    items.iter().rev().find_map(|item| match &item.body {
        ItemBody::Event(event) => match &event.event_ref {
            EventRef::Remote { event_id } => Some(event_id.as_str()),
            EventRef::LocalEcho { .. } => None,
        },
        _ => None,
    })
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]
#[tracing::instrument(name = "client_bridge.mark_read", skip_all)]
fn mark_open_room_read(
    auth: Res<AuthState>,
    timeline: Res<TimelineState>,
    windows: Query<&Window>,
    mut receipts: ResMut<ReadReceiptState>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
    time: Res<Time<Real>>,
    next: Option<ResMut<crate::redraw::NextFrame>>,
) {
    let signed_in = matches!(*auth, AuthState::SignedIn(_));
    let room_id = timeline.room_id.as_ref().filter(|_| signed_in);
    if receipts.room_id.as_ref() != room_id {
        *receipts = ReadReceiptState {
            room_id: room_id.cloned(),
            ..ReadReceiptState::default()
        };
    }
    let Some(room_id) = room_id else {
        return;
    };
    // Messages that arrive while the app is in the background stay unread until it is back.
    let seen = windows.is_empty() || windows.iter().any(|window| window.focused);
    let Some(latest) = latest_remote_event(&timeline.items) else {
        return;
    };
    if !seen || receipts.sending || receipts.marked.as_deref() == Some(latest) {
        return;
    }
    // After a failure the next try waits, so a homeserver that is down is not asked on
    // every frame.
    if let Some(due) = receipts.retry_due {
        let now = time.elapsed();
        if now < due {
            if let Some(mut next) = next {
                // Wake for the retry even if nothing else happens until then.
                next.within(due.saturating_sub(now));
            }
            return;
        }
    }
    receipts.sending = true;
    let asked_for = room_id.clone();
    let event_id = latest.to_owned();
    bridge.spawn(
        client.0.mark_read(room_id.clone()),
        move |result, world: &mut World| {
            let now = world.resource::<Time<Real>>().elapsed();
            let mut receipts = world.resource_mut::<ReadReceiptState>();
            if receipts.room_id.as_deref() != Some(asked_for.as_str()) {
                return;
            }
            receipts.sending = false;
            match result {
                Ok(()) => {
                    // Only now is the event marked: a failed receipt must go out again.
                    receipts.marked = Some(event_id);
                    receipts.error = None;
                    receipts.failures = 0;
                    receipts.retry_due = None;
                }
                Err(error) => {
                    tracing::warn!(room_id = %asked_for, %error, cause = ?std::error::Error::source(&error), "room not marked read");
                    receipts.error = Some(error);
                    receipts.retry_due = Some(now.saturating_add(retry_delay(receipts.failures)));
                    receipts.failures = receipts.failures.saturating_add(1);
                }
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wait_after_a_failed_receipt_doubles_up_to_a_minute() {
        let waits: Vec<u64> = (0..8).map(|n| retry_delay(n).as_secs()).collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 60, 60]);
        assert_eq!(retry_delay(u32::MAX), MAX_RETRY_DELAY);
    }
}
