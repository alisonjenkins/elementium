//! Reading call membership from room state events.
//!
//! Pure functions: parsing takes the event fields and an injected `now`, never reads a clock
//! and never does I/O. Every shape in `contracts/matrixrtc-wire.md` section 3 is read here;
//! sending is in [`crate::membership_send`]. Decided overnight, review: one [`Membership`]
//! type for all four event types, with the wire form kept in [`Membership::form`].

use base64::Engine as _;
use serde_json::Value;
use sha2::{Digest as _, Sha256};

/// Lifetime assumed when a legacy membership carries no `expires`: four hours, the value the
/// capture shows Element Call 0.29.0 sending (`A[48]`).
pub const DEFAULT_EXPIRES_MS: u64 = 14_400_000;

const LEGACY_TYPE: &str = "org.matrix.msc3401.call.member";
const LEGACY_UNPREFIXED_TYPE: &str = "m.call.member";
const RTC_TYPE: &str = "org.matrix.msc4143.rtc.member";
const RTC_STABLE_TYPE: &str = "m.rtc.member";
const SLOT_TYPE: &str = "org.matrix.msc4143.rtc.slot";

/// Every event type a membership can arrive as, so a reader can fetch just these from a store.
pub const MEMBERSHIP_EVENT_TYPES: [&str; 4] = [
    LEGACY_TYPE,
    LEGACY_UNPREFIXED_TYPE,
    RTC_TYPE,
    RTC_STABLE_TYPE,
];
const LIVEKIT: &str = "livekit";

/// Which event type a membership arrived as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    /// `org.matrix.msc3401.call.member`, the form Element Call 0.29.0 sends.
    Msc3401CallMember,
    /// `m.call.member`.
    CallMember,
    /// `org.matrix.msc4143.rtc.member` (sticky, MSC4354).
    Msc4143RtcMember,
    /// `m.rtc.member`.
    RtcMember,
}

impl Form {
    fn from_event_type(event_type: &str) -> Option<Self> {
        match event_type {
            LEGACY_TYPE => Some(Self::Msc3401CallMember),
            LEGACY_UNPREFIXED_TYPE => Some(Self::CallMember),
            RTC_TYPE => Some(Self::Msc4143RtcMember),
            RTC_STABLE_TYPE => Some(Self::RtcMember),
            _ => None,
        }
    }

    const fn is_legacy(self) -> bool {
        matches!(self, Self::Msc3401CallMember | Self::CallMember)
    }
}

/// The fields of a room state event that membership reading needs.
#[derive(Debug, Clone, Copy)]
pub struct StateEvent<'a> {
    pub event_type: &'a str,
    pub state_key: &'a str,
    /// The authoritative user id: the membership belongs to the sender, whatever the content
    /// claims.
    pub sender: &'a str,
    pub origin_server_ts: u64,
    pub content: &'a Value,
}

/// One advertised way to reach the call's media server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transport {
    /// The `type` field, e.g. `livekit`.
    pub kind: String,
    pub service_url: Option<String>,
    pub alias: Option<String>,
    /// The SFU itself (`url`): a client that names it joins `LiveKit` under a hashed
    /// identity, see [`rtc_identity`].
    pub url: Option<String>,
}

/// One device's membership in the call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Membership {
    pub user_id: String,
    pub device_id: String,
    pub state_key: String,
    pub form: Form,
    /// `created_ts` from the content when present, else the event's `origin_server_ts`.
    pub created_ts_ms: u64,
    /// Lifetime from `created_ts_ms`. `None` for the sticky forms: the homeserver expires
    /// those, the content carries no lifetime.
    pub expires_ms: Option<u64>,
    pub intent: Option<String>,
    pub transports: Vec<Transport>,
    /// `membershipID` (legacy forms) or `member.id` (sticky forms), when sent.
    pub member_id: Option<String>,
}

impl Membership {
    /// The instant this membership lapses, if its content says so.
    #[must_use]
    pub fn expires_at_ms(&self) -> Option<u64> {
        self.expires_ms
            .map(|life| self.created_ts_ms.saturating_add(life))
    }

    /// Expired at `now_ms`. The expiry instant itself counts as expired: a membership is
    /// live for `[created, created + expires)`. Decided overnight, review.
    #[must_use]
    pub fn is_expired(&self, now_ms: u64) -> bool {
        self.expires_at_ms().is_some_and(|end| now_ms >= end)
    }

    /// The first `livekit` transport, the only kind we can join.
    #[must_use]
    pub fn livekit_transport(&self) -> Option<&Transport> {
        self.transports.iter().find(|t| t.kind == LIVEKIT)
    }

    /// The `LiveKit` identities this device may join under, by the matrix-js-sdk rule
    /// (`CallMembership.ts`): a `livekit` transport with a `url` means the hashed
    /// [`rtc_identity`], one with a `livekit_service_url` means `user:device`. Newer
    /// `lk-jwt-service` gives that second kind a hashed [`legacy_rtc_identity`] instead, so
    /// it is offered too.
    #[must_use]
    pub fn backend_identities(&self) -> Vec<String> {
        let plain = format!("{}:{}", self.user_id, self.device_id);
        let livekit = || self.transports.iter().filter(|t| t.kind == LIVEKIT);
        let mut identities = Vec::new();
        if livekit().any(|t| t.url.is_some()) {
            let member_id = match self.form {
                Form::Msc3401CallMember | Form::CallMember => {
                    self.member_id.as_deref().unwrap_or(&plain)
                }
                Form::Msc4143RtcMember | Form::RtcMember => {
                    self.member_id.as_deref().unwrap_or_default()
                }
            };
            identities.push(rtc_identity(&self.user_id, member_id));
        }
        if livekit().any(|t| t.service_url.is_some()) {
            identities.push(legacy_rtc_identity(&self.user_id, &self.device_id, &plain));
            if let Some(member_id) = self.member_id.as_deref().filter(|id| *id != plain) {
                identities.push(legacy_rtc_identity(
                    &self.user_id,
                    &self.device_id,
                    member_id,
                ));
            }
            identities.push(plain);
        }
        identities
    }
}

/// The `LiveKit` identity `lk-jwt-service` gives a client on its legacy endpoint.
///
/// Unpadded base64 of the SHA-256 of `[user_id, device_id, member_id]`. The member id the client sent is not in its membership event, so callers try both
/// `membershipID` and the `user:device` default.
#[must_use]
pub fn legacy_rtc_identity(user_id: &str, device_id: &str, member_id: &str) -> String {
    let json = Value::from(vec![user_id, device_id, member_id]).to_string();
    base64::engine::general_purpose::STANDARD_NO_PAD.encode(Sha256::digest(json.as_bytes()))
}

/// The pseudonymous `LiveKit` identity of MSC4195: unpadded base64 of the SHA-256 of the
/// JSON array `[user_id, member_id]`.
#[must_use]
pub fn rtc_identity(user_id: &str, member_id: &str) -> String {
    let json = Value::from(vec![user_id, member_id]).to_string();
    base64::engine::general_purpose::STANDARD_NO_PAD.encode(Sha256::digest(json.as_bytes()))
}

/// What one member state event says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Parsed {
    Joined(Membership),
    /// Empty content: the device left.
    Left,
}

/// An event that cannot be read as membership.
///
/// Decided overnight, review: malformed content is a typed error from [`parse_member_event`], and [`active_members`] logs it at warn and
/// counts it instead of failing the whole room.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MembershipError {
    #[error("{event_type} is not a membership event type")]
    UnsupportedType { event_type: String },
    #[error("malformed {event_type} content: {reason}")]
    Malformed { event_type: String, reason: String },
}

fn malformed(event_type: &str, reason: &str) -> MembershipError {
    MembershipError::Malformed {
        event_type: event_type.to_owned(),
        reason: reason.to_owned(),
    }
}

fn is_empty_content(content: &Value) -> bool {
    content.as_object().is_some_and(serde_json::Map::is_empty)
}

fn str_field(obj: &Value, key: &str) -> Option<String> {
    obj.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// An optional unsigned integer field: absent is `Ok(None)`, a wrong type is an error.
fn opt_u64(ev: &StateEvent<'_>, key: &str) -> Result<Option<u64>, MembershipError> {
    ev.content.get(key).map_or(Ok(None), |v| {
        v.as_u64()
            .map(Some)
            .ok_or_else(|| malformed(ev.event_type, &format!("{key} is not an unsigned integer")))
    })
}

fn transports(list: Option<&Value>) -> Vec<Transport> {
    list.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|t| {
            Some(Transport {
                kind: str_field(t, "type")?,
                service_url: str_field(t, "livekit_service_url"),
                alias: str_field(t, "livekit_alias"),
                url: str_field(t, "url"),
            })
        })
        .collect()
}

/// Reads one membership state event.
///
/// The legacy shape follows the capture (`A[75]`). The `rtc.member` shape follows the MSC4143
/// text and is unverified against any capture (contract section 3, "left open").
///
/// # Errors
/// [`MembershipError::UnsupportedType`] for a non-membership event type,
/// [`MembershipError::Malformed`] when required content is missing or has the wrong type.
pub fn parse_member_event(ev: &StateEvent<'_>) -> Result<Parsed, MembershipError> {
    let form =
        Form::from_event_type(ev.event_type).ok_or_else(|| MembershipError::UnsupportedType {
            event_type: ev.event_type.to_owned(),
        })?;
    if is_empty_content(ev.content) {
        return Ok(Parsed::Left);
    }
    if !ev.content.is_object() {
        return Err(malformed(ev.event_type, "content is not an object"));
    }

    let (device_id, member_id, created_ts_ms, expires_ms, intent, transports) = if form.is_legacy()
    {
        if let Some(app) = ev.content.get("application").and_then(Value::as_str)
            && app != "m.call"
        {
            return Err(malformed(ev.event_type, "application is not m.call"));
        }
        let device_id = str_field(ev.content, "device_id")
            .ok_or_else(|| malformed(ev.event_type, "device_id missing"))?;
        let created = opt_u64(ev, "created_ts")?.unwrap_or(ev.origin_server_ts);
        let expires = opt_u64(ev, "expires")?.unwrap_or(DEFAULT_EXPIRES_MS);
        (
            device_id,
            str_field(ev.content, "membershipID"),
            created,
            Some(expires),
            str_field(ev.content, "m.call.intent"),
            transports(ev.content.get("foci_preferred")),
        )
    } else {
        let member = ev.content.get("member");
        let device_id = member
            .and_then(|m| str_field(m, "claimed_device_id"))
            .ok_or_else(|| malformed(ev.event_type, "member.claimed_device_id missing"))?;
        (
            device_id,
            member.and_then(|m| str_field(m, "id")),
            ev.origin_server_ts,
            None,
            None,
            transports(ev.content.get("rtc_transports")),
        )
    };

    Ok(Parsed::Joined(Membership {
        user_id: ev.sender.to_owned(),
        device_id,
        state_key: ev.state_key.to_owned(),
        form,
        created_ts_ms,
        expires_ms,
        intent,
        transports,
        member_id,
    }))
}

/// How many events [`active_members`] ignored, by reason (contract section 3, Validation).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IgnoredCounts {
    pub expired: usize,
    pub no_livekit_focus: usize,
    pub malformed: usize,
}

/// The live memberships among some state events, plus what was ignored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveMembers {
    pub members: Vec<Membership>,
    pub ignored: IgnoredCounts,
}

/// The memberships live at `now_ms`.
///
/// Leaves, expired memberships, memberships without a
/// `livekit` transport and malformed events are left out; the last three are counted. Events
/// of other types are skipped without counting.
#[must_use]
pub fn active_members(events: &[StateEvent<'_>], now_ms: u64) -> ActiveMembers {
    let mut members = Vec::new();
    let mut ignored = IgnoredCounts::default();
    for ev in events {
        if Form::from_event_type(ev.event_type).is_none() {
            continue;
        }
        match parse_member_event(ev) {
            Err(e) => {
                tracing::warn!(event_type = ev.event_type, error = %e, "ignoring malformed membership");
                ignored.malformed = ignored.malformed.saturating_add(1);
            }
            Ok(Parsed::Left) => {}
            Ok(Parsed::Joined(m)) if m.is_expired(now_ms) => {
                ignored.expired = ignored.expired.saturating_add(1);
            }
            Ok(Parsed::Joined(m)) if m.livekit_transport().is_none() => {
                ignored.no_livekit_focus = ignored.no_livekit_focus.saturating_add(1);
            }
            Ok(Parsed::Joined(m)) => members.push(m),
        }
    }
    tracing::debug!(
        members = members.len(),
        expired = ignored.expired,
        no_livekit_focus = ignored.no_livekit_focus,
        malformed = ignored.malformed,
        "evaluated call membership"
    );
    ActiveMembers { members, ignored }
}

/// An open call slot (`org.matrix.msc4143.rtc.slot` state).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slot {
    /// The state key, e.g. `m.call#ROOM`.
    pub slot_id: String,
    /// `application.type`.
    pub application: String,
}

/// Reads a slot state event; empty content means the slot is closed (`None`). The shape is
/// from the MSC text: no capture holds a slot.
///
/// # Errors
/// [`MembershipError::UnsupportedType`] for another event type,
/// [`MembershipError::Malformed`] when `application.type` is missing.
pub fn parse_slot_event(ev: &StateEvent<'_>) -> Result<Option<Slot>, MembershipError> {
    if ev.event_type != SLOT_TYPE {
        return Err(MembershipError::UnsupportedType {
            event_type: ev.event_type.to_owned(),
        });
    }
    if is_empty_content(ev.content) {
        return Ok(None);
    }
    let application = ev
        .content
        .get("application")
        .and_then(|a| str_field(a, "type"))
        .ok_or_else(|| malformed(ev.event_type, "application.type missing"))?;
    Ok(Some(Slot {
        slot_id: ev.state_key.to_owned(),
        application,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listed_type_is_read_as_a_membership() {
        for event_type in MEMBERSHIP_EVENT_TYPES {
            assert!(Form::from_event_type(event_type).is_some(), "{event_type}");
        }
    }
}
