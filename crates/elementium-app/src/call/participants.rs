//! Who else is in the call, read from the room's call membership state events.
//!
//! Decided overnight, review: the feed reads the memberships sync has stored
//! ([`CallMemberSource`], the account's member watch in the app) and reads again only when sync
//! delivers a membership event or when the first membership it counted expires. Nothing is asked
//! of the homeserver, and nothing runs while nobody joins, leaves or lapses.

use std::time::Duration;

use elementium_client::CallMemberWatch;
use elementium_matrixrtc::membership::{Membership, StateEvent, active_members};
use elementium_platform::call_media::ParticipantId;
use elementium_platform::{BoxFuture, MaybeSend, MaybeSync};
use futures_util::future::{Either, select};
use serde_json::Value;

use super::owner::ParticipantsPort;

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
    /// Each SFU identity the others may join under, with whose it is. Sorted.
    pub identities: Vec<(String, ParticipantId)>,
}

/// The other devices in the call at `now_ms`, from the room's membership state events. `own` is
/// left out.
#[must_use]
pub fn participants_from(events: &[Value], now_ms: u64, own: &ParticipantId) -> InCall {
    let state: Vec<StateEvent<'_>> = events.iter().filter_map(state_event).collect();
    let mut next_expiry_ms = None;
    let mut others = Vec::new();
    let mut identities = Vec::new();
    for member in active_members(&state, now_ms).members {
        let expiry = member.expires_at_ms();
        let backend_identities = member.backend_identities();
        let Membership {
            user_id, device_id, ..
        } = member;
        let participant = ParticipantId { user_id, device_id };
        if participant == *own {
            continue;
        }
        identities.extend(
            backend_identities
                .into_iter()
                .map(|identity| (identity, participant.clone())),
        );
        next_expiry_ms = match (next_expiry_ms, expiry) {
            (Some(soonest), Some(expiry)) => Some(u64::min(soonest, expiry)),
            (soonest, expiry) => soonest.or(expiry),
        };
        others.push(participant);
    }
    others.sort_by(|a, b| (&a.user_id, &a.device_id).cmp(&(&b.user_id, &b.device_id)));
    others.dedup();
    identities.sort_by(|a, b| a.0.cmp(&b.0));
    identities.dedup();
    InCall {
        others,
        next_expiry_ms,
        identities,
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

    fn identities(&self) -> BoxFuture<'_, Vec<(String, ParticipantId)>> {
        Box::pin(async move {
            match self.read().await {
                Ok(in_call) => in_call.identities,
                Err(error) => {
                    tracing::warn!(%error, "reading the members' SFU identities failed");
                    Vec::new()
                }
            }
        })
    }
}
