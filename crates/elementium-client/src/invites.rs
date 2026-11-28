//! Answering an invite: joining the room, or turning the invite down.
//!
//! Both act on a room the client already knows from sync. The room list reports the new
//! membership with the next sync; a declined room drops out of it, since left rooms are not
//! listed.

use matrix_sdk::Room;
use matrix_sdk::ruma::{IdParseError, RoomId};

use crate::SignedIn;

/// Why an invite was not answered.
#[derive(Debug, thiserror::Error)]
pub enum InviteError {
    #[error("{room_id} is not a Matrix room id")]
    InvalidRoomId {
        room_id: String,
        #[source]
        source: IdParseError,
    },
    #[error("{room_id} is not a room this account knows")]
    UnknownRoom { room_id: String },
    #[error("the homeserver did not take the answer to the invite to {room_id}")]
    Request {
        room_id: String,
        #[source]
        source: matrix_sdk::Error,
    },
}

fn room(signed_in: &SignedIn, room_id: &str) -> Result<Room, InviteError> {
    let id = RoomId::parse(room_id).map_err(|source| InviteError::InvalidRoomId {
        room_id: room_id.to_owned(),
        source,
    })?;
    signed_in
        .client
        .get_room(&id)
        .ok_or_else(|| InviteError::UnknownRoom {
            room_id: room_id.to_owned(),
        })
}

/// Accept the invite to `room_id`: join it.
///
/// # Errors
/// [`InviteError::InvalidRoomId`] or [`InviteError::UnknownRoom`] before anything is sent;
/// [`InviteError::Request`] when the homeserver refuses or cannot be reached.
#[cfg_attr(
    target_arch = "wasm32",
    allow(
        clippy::future_not_send,
        reason = "matrix-sdk's futures are !Send on wasm32, where everything runs on the one browser thread"
    )
)]
#[tracing::instrument(name = "room.accept_invite", skip(signed_in), fields(session_id = %signed_in.session_id))]
pub async fn accept_invite(signed_in: &SignedIn, room_id: &str) -> Result<(), InviteError> {
    room(signed_in, room_id)?
        .join()
        .await
        .map_err(|source| InviteError::Request {
            room_id: room_id.to_owned(),
            source,
        })?;
    tracing::info!("invite accepted");
    Ok(())
}

/// Decline the invite to `room_id`: leave the room without joining it.
///
/// # Errors
/// [`InviteError::InvalidRoomId`] or [`InviteError::UnknownRoom`] before anything is sent;
/// [`InviteError::Request`] when the homeserver refuses or cannot be reached.
#[cfg_attr(
    target_arch = "wasm32",
    allow(
        clippy::future_not_send,
        reason = "matrix-sdk's futures are !Send on wasm32, where everything runs on the one browser thread"
    )
)]
#[tracing::instrument(name = "room.decline_invite", skip(signed_in), fields(session_id = %signed_in.session_id))]
pub async fn decline_invite(signed_in: &SignedIn, room_id: &str) -> Result<(), InviteError> {
    room(signed_in, room_id)?
        .leave()
        .await
        .map_err(|source| InviteError::Request {
            room_id: room_id.to_owned(),
            source,
        })?;
    tracing::info!("invite declined");
    Ok(())
}
