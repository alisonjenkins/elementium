//! Sending call membership: build the captured state event, PUT it through [`HttpPort`].
//!
//! Decided overnight, review: pure build functions plus two thin async senders. Only the form
//! Element Call 0.29.0 sent (`org.matrix.msc3401.call.member`, `A[48]`) is ever emitted;
//! `m.call.member` and the msc4143 form are read-only (research R15, contract section 3).
//!
//! Left open: a delayed leave (MSC4140). No capture holds a delayed-event request, so no
//! shape is invented; a leave is only sent explicitly, and an unclean exit relies on the
//! `expires` window.

use crate::http::{HttpError, HttpPort, HttpRequest, Method};
use serde_json::{Value, json};
use std::fmt::Write as _;

/// The one event type we send.
pub const SENT_EVENT_TYPE: &str = "org.matrix.msc3401.call.member";

/// What to put in a join. Everything is supplied by the caller, so the output is deterministic.
#[derive(Debug, Clone, Copy)]
pub struct JoinParams<'a> {
    pub user_id: &'a str,
    pub device_id: &'a str,
    pub livekit_service_url: &'a str,
    /// The `LiveKit` room alias; the capture uses the Matrix room id.
    pub livekit_alias: &'a str,
    /// `m.call.intent`, e.g. `video`.
    pub intent: &'a str,
    pub expires_ms: u64,
}

/// Why a membership send failed. Carries the host and status, never a token or full URL.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SendError {
    #[error("membership send did not reach the homeserver: {0}")]
    Transport(#[from] HttpError),
    #[error("homeserver {host} refused the membership send (status {status})")]
    Status { host: String, status: u16 },
    #[error("homeserver {host} answered the membership send without an event id")]
    InvalidResponse { host: String },
}

/// State key for one device: `_<user id>_<device id>_m.call` (`A[48]`).
#[must_use]
pub fn state_key(user_id: &str, device_id: &str) -> String {
    format!("_{user_id}_{device_id}_m.call")
}

/// The join content, field for field as captured in `A[48]` and `B[48]`.
#[must_use]
pub fn join_content(p: &JoinParams<'_>) -> Value {
    json!({
        "application": "m.call",
        "call_id": "",
        "scope": "m.room",
        "device_id": p.device_id,
        "membershipID": format!("{}:{}", p.user_id, p.device_id),
        "expires": p.expires_ms,
        "m.call.intent": p.intent,
        "focus_active": {"type": "livekit", "focus_selection": "multi_sfu"},
        "foci_preferred": [{
            "type": "livekit",
            "livekit_service_url": p.livekit_service_url,
            "livekit_alias": p.livekit_alias,
        }],
    })
}

/// The leave content: empty, as captured in `A[108]` and `B[70]`.
#[must_use]
pub fn leave_content() -> Value {
    json!({})
}

/// Percent-encodes one URL path segment, keeping RFC 3986 unreserved characters.
fn encode_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            // Writing to a String cannot fail.
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn host_of(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.split(['/', '?']).next().unwrap_or_default().to_owned()
}

/// The authenticated `PUT /_matrix/client/v3/rooms/{room}/state/{type}/{key}` request.
#[must_use]
pub fn state_request(
    homeserver: &str,
    room_id: &str,
    event_type: &str,
    state_key: &str,
    content: Value,
) -> HttpRequest {
    HttpRequest {
        method: Method::Put,
        url: format!(
            "{}/_matrix/client/v3/rooms/{}/state/{}/{}",
            homeserver.trim_end_matches('/'),
            encode_segment(room_id),
            encode_segment(event_type),
            encode_segment(state_key),
        ),
        authenticated: true,
        body: Some(content),
    }
}

/// The authenticated `GET /_matrix/client/v3/rooms/{room}/state` request: every state event of
/// the room, which [`crate::membership::active_members`] reads.
#[must_use]
pub fn room_state_request(homeserver: &str, room_id: &str) -> HttpRequest {
    HttpRequest {
        method: Method::Get,
        url: format!(
            "{}/_matrix/client/v3/rooms/{}/state",
            homeserver.trim_end_matches('/'),
            encode_segment(room_id),
        ),
        authenticated: true,
        body: None,
    }
}

async fn put_state<P: HttpPort>(
    port: &P,
    homeserver: &str,
    room_id: &str,
    state_key: &str,
    content: Value,
    what: &str,
) -> Result<String, SendError> {
    let request = state_request(homeserver, room_id, SENT_EVENT_TYPE, state_key, content);
    let host = host_of(&request.url);
    let response = port.send(request).await?;
    if !(200..300).contains(&response.status) {
        tracing::warn!(%host, status = response.status, what, "membership send refused");
        return Err(SendError::Status {
            host,
            status: response.status,
        });
    }
    let event_id = serde_json::from_slice::<Value>(&response.body)
        .ok()
        .and_then(|v| v.get("event_id").and_then(Value::as_str).map(str::to_owned));
    event_id.map_or_else(
        || {
            tracing::warn!(%host, what, "membership send answered without an event id");
            Err(SendError::InvalidResponse { host: host.clone() })
        },
        |id| {
            tracing::info!(%host, what, "membership sent");
            Ok(id)
        },
    )
}

/// Sends our join and returns the event id.
///
/// # Errors
/// [`SendError`] when the request fails, is refused, or the answer lacks an event id.
pub async fn send_join<P: HttpPort>(
    port: &P,
    homeserver: &str,
    room_id: &str,
    params: &JoinParams<'_>,
) -> Result<String, SendError> {
    put_state(
        port,
        homeserver,
        room_id,
        &state_key(params.user_id, params.device_id),
        join_content(params),
        "join",
    )
    .await
}

/// A renewal of our join: the join content with `created_ts` and a later `expires`.
///
/// `created_ts` is when the join was made, and `p.expires_ms` counts from it. The same content
/// again would be deduplicated by the homeserver, and a new `created_ts` would read as a new
/// join.
#[must_use]
pub fn renewal_content(p: &JoinParams<'_>, created_ts_ms: u64) -> Value {
    let mut content = join_content(p);
    if let Some(fields) = content.as_object_mut() {
        fields.insert("created_ts".to_owned(), json!(created_ts_ms));
    }
    content
}

/// The authenticated `GET /_matrix/client/v3/rooms/{room}/event/{event id}` request.
#[must_use]
pub fn event_request(homeserver: &str, room_id: &str, event_id: &str) -> HttpRequest {
    HttpRequest {
        method: Method::Get,
        url: format!(
            "{}/_matrix/client/v3/rooms/{}/event/{}",
            homeserver.trim_end_matches('/'),
            encode_segment(room_id),
            encode_segment(event_id),
        ),
        authenticated: true,
        body: None,
    }
}

/// When the join `event_id` was made, as peers count it: its `created_ts`, else the time the
/// homeserver stamped on it.
///
/// # Errors
/// [`SendError`] when the read fails or is refused, or the event has neither time.
pub async fn join_created_ts<P: HttpPort>(
    port: &P,
    homeserver: &str,
    room_id: &str,
    event_id: &str,
) -> Result<u64, SendError> {
    let request = event_request(homeserver, room_id, event_id);
    let host = host_of(&request.url);
    let response = port.send(request).await?;
    if !(200..300).contains(&response.status) {
        tracing::warn!(%host, status = response.status, "reading our own join was refused");
        return Err(SendError::Status {
            host,
            status: response.status,
        });
    }
    let event = serde_json::from_slice::<Value>(&response.body).ok();
    let created = event.as_ref().and_then(|event| {
        event
            .pointer("/content/created_ts")
            .and_then(Value::as_u64)
            .or_else(|| event.get("origin_server_ts").and_then(Value::as_u64))
    });
    created.ok_or(SendError::InvalidResponse { host })
}

/// Sends a renewal of our join (see [`renewal_content`]) and returns the event id.
///
/// # Errors
/// [`SendError`] as for [`send_join`].
pub async fn send_renewal<P: HttpPort>(
    port: &P,
    homeserver: &str,
    room_id: &str,
    params: &JoinParams<'_>,
    created_ts_ms: u64,
) -> Result<String, SendError> {
    put_state(
        port,
        homeserver,
        room_id,
        &state_key(params.user_id, params.device_id),
        renewal_content(params, created_ts_ms),
        "renewal",
    )
    .await
}

/// Sends our leave and returns the event id.
///
/// # Errors
/// [`SendError`] as for [`send_join`].
pub async fn send_leave<P: HttpPort>(
    port: &P,
    homeserver: &str,
    room_id: &str,
    user_id: &str,
    device_id: &str,
) -> Result<String, SendError> {
    put_state(
        port,
        homeserver,
        room_id,
        &state_key(user_id, device_id),
        leave_content(),
        "leave",
    )
    .await
}

/// Leaves our own membership if an earlier run left it live, and says whether it did.
///
/// An unclean exit sends no leave, so the old join stays in room state until it expires.
/// A join sent on top of it changes nothing peers can see, and they only send their call keys
/// to a member they see arrive. Leaving first makes the next join a fresh arrival.
///
/// # Errors
/// [`SendError`] when the read or the leave fails. A 404 is not an error: there is no
/// membership to leave.
pub async fn leave_leftover<P: HttpPort>(
    port: &P,
    homeserver: &str,
    room_id: &str,
    user_id: &str,
    device_id: &str,
) -> Result<bool, SendError> {
    let mut request = state_request(
        homeserver,
        room_id,
        SENT_EVENT_TYPE,
        &state_key(user_id, device_id),
        Value::Null,
    );
    request.method = Method::Get;
    request.body = None;
    let host = host_of(&request.url);
    let response = port.send(request).await?;
    if response.status == 404 {
        return Ok(false);
    }
    if !(200..300).contains(&response.status) {
        tracing::warn!(%host, status = response.status, "reading our own membership was refused");
        return Err(SendError::Status {
            host,
            status: response.status,
        });
    }
    let live = serde_json::from_slice::<Value>(&response.body)
        .ok()
        .and_then(|content| content.as_object().map(|fields| !fields.is_empty()))
        .unwrap_or(false);
    if !live {
        return Ok(false);
    }
    tracing::info!(%host, "leaving a membership an earlier run left live");
    send_leave(port, homeserver, room_id, user_id, device_id).await?;
    Ok(true)
}
