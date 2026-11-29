//! Who else is in the call, read from the room's call membership state events.
//!
//! Decided overnight, review: the feed polls `GET .../rooms/{room}/state` through the same
//! [`HttpPort`] the call joins with, instead of watching the SDK's sync. The SDK keeps room state
//! for the sync service, but a poll needs no second path into it and is testable with a scripted
//! port. The cost is up to [`POLL_INTERVAL`] of delay before a joiner is subscribed to, and one
//! full-state request per poll. A sync-driven feed can replace it behind [`ParticipantsPort`].

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use elementium_matrixrtc::http::{HttpPort, HttpResponse};
use elementium_matrixrtc::membership::{StateEvent, active_members};
use elementium_matrixrtc::membership_send::room_state_request;
use elementium_platform::BoxFuture;
use elementium_platform::call_media::ParticipantId;
use serde_json::Value;

use super::owner::ParticipantsPort;

/// How long the feed waits between two reads of the room state. A person joining a call can wait
/// this long to be heard; the homeserver is not asked more often.
pub const POLL_INTERVAL: Duration = Duration::from_secs(5);

/// Why one read of the room state gave nothing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StateReadError {
    #[error("the request for the room state did not complete: {0}")]
    Request(String),
    #[error("the homeserver answered the room state request with status {0}")]
    Status(u16),
    #[error("the room state was not a JSON list of events")]
    NotAnEventList,
}

/// The other devices in the call at `now_ms`, from the body of a room state response. Sorted, so
/// two reads of the same room compare equal. `own` is left out.
///
/// # Errors
/// [`StateReadError::NotAnEventList`] when `body` is not a JSON array.
pub fn participants_in(
    body: &[u8],
    now_ms: u64,
    own: &ParticipantId,
) -> Result<Vec<ParticipantId>, StateReadError> {
    let Ok(Value::Array(events)) = serde_json::from_slice::<Value>(body) else {
        return Err(StateReadError::NotAnEventList);
    };
    let state: Vec<StateEvent<'_>> = events.iter().filter_map(state_event).collect();
    let mut others: Vec<ParticipantId> = active_members(&state, now_ms)
        .members
        .into_iter()
        .map(|member| ParticipantId {
            user_id: member.user_id,
            device_id: member.device_id,
        })
        .filter(|participant| participant != own)
        .collect();
    others.sort_by(|a, b| (&a.user_id, &a.device_id).cmp(&(&b.user_id, &b.device_id)));
    others.dedup();
    Ok(others)
}

/// One event as the membership reader wants it. An event missing a field is skipped: the
/// homeserver always sends them, so only a broken one lacks them.
fn state_event(event: &Value) -> Option<StateEvent<'_>> {
    Some(StateEvent {
        event_type: event.get("type")?.as_str()?,
        state_key: event.get("state_key")?.as_str()?,
        sender: event.get("sender")?.as_str()?,
        origin_server_ts: event.get("origin_server_ts")?.as_u64()?,
        content: event.get("content")?,
    })
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}

/// [`ParticipantsPort`] over the room state, read through an [`HttpPort`].
#[derive(Debug, Clone)]
pub struct RoomStateParticipants<P> {
    pub port: P,
    pub homeserver: String,
    pub room_id: String,
    /// This device, left out of the answer.
    pub own: ParticipantId,
    pub poll_interval: Duration,
}

impl<P: HttpPort> RoomStateParticipants<P> {
    /// The other devices in the room's call right now.
    ///
    /// # Errors
    /// [`StateReadError`] when the request fails, is refused, or is not an event list.
    pub async fn read(&self) -> Result<Vec<ParticipantId>, StateReadError> {
        let HttpResponse { status, body } = self
            .port
            .send(room_state_request(&self.homeserver, &self.room_id))
            .await
            .map_err(|error| StateReadError::Request(error.to_string()))?;
        if !(200..300).contains(&status) {
            return Err(StateReadError::Status(status));
        }
        participants_in(&body, now_ms(), &self.own)
    }
}

impl<P: HttpPort + elementium_platform::MaybeSend> ParticipantsPort for RoomStateParticipants<P> {
    fn changed<'a>(&'a self, known: &'a [ParticipantId]) -> BoxFuture<'a, Vec<ParticipantId>> {
        Box::pin(async move {
            let mut warned = false;
            loop {
                match self.read().await {
                    Ok(now_in_call) if now_in_call != known => return now_in_call,
                    Ok(_) => warned = false,
                    // A failing homeserver would otherwise fill the log at the poll rate.
                    Err(error) if !warned => {
                        tracing::warn!(%error, "reading the call participants failed; retrying");
                        warned = true;
                    }
                    Err(_) => {}
                }
                tokio::time::sleep(self.poll_interval).await;
            }
        })
    }
}
