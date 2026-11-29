//! Who else is in the call, read from the room's call membership state events.
//!
//! Decided overnight, review: the feed polls `GET .../rooms/{room}/state` through the same
//! [`HttpPort`] the call joins with, instead of watching the SDK's sync. The SDK keeps room state
//! for the sync service, but a poll needs no second path into it and is testable with a scripted
//! port. The cost is up to [`POLL_INTERVAL`] of delay before a joiner is subscribed to, and one
//! full-state request per poll. A sync-driven feed can replace it behind [`ParticipantsPort`].

use std::time::Duration;

use elementium_client::CallMemberWatch;
use elementium_matrixrtc::http::{HttpPort, HttpResponse};
use elementium_matrixrtc::membership::{Membership, StateEvent, active_members};
use elementium_matrixrtc::membership_send::room_state_request;
use elementium_platform::call_media::ParticipantId;
use elementium_platform::{BoxFuture, MaybeSend, MaybeSync};
use futures_util::future::{Either, select};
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
        participants_in(&body, crate::platform::unix_now_ms(), &self.own)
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
                crate::platform::sleep(self.poll_interval).await;
            }
        })
    }
}

/// Where a feed reads a room's call membership state events, and hears that they changed.
pub trait CallMemberSource: MaybeSend + MaybeSync {
    /// The room's call membership state events, as JSON.
    fn events(&self) -> BoxFuture<'_, Result<Vec<Value>, String>>;

    /// Resolves when the events may have changed. `false` once they never will.
    fn changed(&self) -> BoxFuture<'_, bool>;
}

impl<S: CallMemberSource + ?Sized> CallMemberSource for Box<S> {
    fn events(&self) -> BoxFuture<'_, Result<Vec<Value>, String>> {
        (**self).events()
    }

    fn changed(&self) -> BoxFuture<'_, bool> {
        (**self).changed()
    }
}

impl<S: CallMemberSource + ?Sized> CallMemberSource for &S {
    fn events(&self) -> BoxFuture<'_, Result<Vec<Value>, String>> {
        (**self).events()
    }

    fn changed(&self) -> BoxFuture<'_, bool> {
        (**self).changed()
    }
}

impl CallMemberSource for CallMemberWatch {
    fn events(&self) -> BoxFuture<'_, Result<Vec<Value>, String>> {
        Box::pin(async move { Self::events(self).await.map_err(|error| error.to_string()) })
    }

    fn changed(&self) -> BoxFuture<'_, bool> {
        Box::pin(Self::changed(self))
    }
}

/// Who else is in the call at one instant, and when the first of them expires.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InCall {
    /// Sorted, so two reads of the same room compare equal.
    pub others: Vec<ParticipantId>,
    /// The earliest expiry among `others`, in Unix milliseconds. `None` when none expires.
    pub next_expiry_ms: Option<u64>,
}

/// The other devices in the call at `now_ms`, from the room's membership state events. `own` is
/// left out.
#[must_use]
pub fn participants_from(events: &[Value], now_ms: u64, own: &ParticipantId) -> InCall {
    let state: Vec<StateEvent<'_>> = events.iter().filter_map(state_event).collect();
    let mut next_expiry_ms = None;
    let mut others = Vec::new();
    for member in active_members(&state, now_ms).members {
        let expiry = member.expires_at_ms();
        let Membership {
            user_id, device_id, ..
        } = member;
        let participant = ParticipantId { user_id, device_id };
        if participant == *own {
            continue;
        }
        next_expiry_ms = match (next_expiry_ms, expiry) {
            (Some(soonest), Some(expiry)) => Some(u64::min(soonest, expiry)),
            (soonest, expiry) => soonest.or(expiry),
        };
        others.push(participant);
    }
    others.sort_by(|a, b| (&a.user_id, &a.device_id).cmp(&(&b.user_id, &b.device_id)));
    others.dedup();
    InCall {
        others,
        next_expiry_ms,
    }
}

/// [`ParticipantsPort`] over the room's call memberships as sync stores them.
///
/// Decided overnight, review: the feed reads again when sync delivers a membership event, and
/// when the first membership it counted expires. The expiry is a deadline set from the events,
/// not a poll: a membership that lapses sends nothing, so without it a member who crashed would
/// stay until the next event.
#[derive(Debug, Clone)]
pub struct SyncParticipants<S> {
    pub source: S,
    /// This device, left out of the answer.
    pub own: ParticipantId,
}

impl<S: CallMemberSource> SyncParticipants<S> {
    /// The others in the call right now.
    ///
    /// # Errors
    /// The source's reason when its events cannot be read.
    pub async fn read(&self) -> Result<InCall, String> {
        let events = self.source.events().await?;
        Ok(participants_from(
            &events,
            crate::platform::unix_now_ms(),
            &self.own,
        ))
    }

    /// The others in the call once they differ from `known`. With no `known`, the first read
    /// that succeeds.
    ///
    /// A read that fails waits for the next membership event, or the last deadline it had.
    pub async fn next(&self, known: Option<&[ParticipantId]>) -> Vec<ParticipantId> {
        let mut warned = false;
        let mut deadline_ms = None;
        loop {
            match self.read().await {
                Ok(in_call) if known != Some(in_call.others.as_slice()) => return in_call.others,
                Ok(in_call) => {
                    warned = false;
                    deadline_ms = in_call.next_expiry_ms;
                }
                // Every membership event would otherwise log the same failure.
                Err(error) if !warned => {
                    tracing::warn!(%error, "reading the call participants failed; waiting for the next change");
                    warned = true;
                }
                Err(_) => {}
            }
            self.wait(deadline_ms).await;
        }
    }

    /// Until the source reports a change or `deadline_ms` passes, whichever is first.
    async fn wait(&self, deadline_ms: Option<u64>) {
        let changed = self.source.changed();
        let Some(deadline_ms) = deadline_ms else {
            if !changed.await {
                // Nothing will change and nothing expires: there is never another answer.
                std::future::pending::<()>().await;
            }
            return;
        };
        let until = deadline_ms.saturating_sub(crate::platform::unix_now_ms());
        let expiry = Box::pin(crate::platform::sleep(Duration::from_millis(until)));
        if let Either::Left((false, expiry)) = select(changed, expiry).await {
            expiry.await;
        }
    }
}

impl<S: CallMemberSource> ParticipantsPort for SyncParticipants<S> {
    fn changed<'a>(&'a self, known: &'a [ParticipantId]) -> BoxFuture<'a, Vec<ParticipantId>> {
        Box::pin(self.next(Some(known)))
    }
}
