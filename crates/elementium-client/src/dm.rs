//! Starting a direct message: the room the account already shares with one user, or a new
//! encrypted one that invites them.

use matrix_sdk::ruma::{IdParseError, OwnedUserId, UserId};

use crate::SignedIn;

/// Why a direct message was not started.
#[derive(Debug, thiserror::Error)]
pub enum StartDmError {
    #[error("{user_id} is not a Matrix user id")]
    InvalidUserId {
        user_id: String,
        #[source]
        source: IdParseError,
    },
    #[error("a direct message needs someone other than yourself")]
    OwnUserId,
    #[error("the homeserver did not create the direct message")]
    Request {
        #[source]
        source: matrix_sdk::Error,
    },
}

/// The user a direct message with `user_id` goes to, refusing the account's own id.
///
/// # Errors
/// [`StartDmError::InvalidUserId`] or [`StartDmError::OwnUserId`].
pub fn dm_target(own: Option<&UserId>, user_id: &str) -> Result<OwnedUserId, StartDmError> {
    let trimmed = user_id.trim();
    let target = UserId::parse(trimmed).map_err(|source| StartDmError::InvalidUserId {
        user_id: trimmed.to_owned(),
        source,
    })?;
    if own == Some(target.as_ref()) {
        return Err(StartDmError::OwnUserId);
    }
    Ok(target)
}

/// Open a direct message with `user_id` and return its room id.
///
/// That is the joined room the account already uses for that user, or a new encrypted one that
/// invites them. A new room reaches the room list with the next sync.
///
/// # Errors
/// [`StartDmError::InvalidUserId`] or [`StartDmError::OwnUserId`] before anything is sent;
/// [`StartDmError::Request`] when the homeserver refuses or cannot be reached.
#[cfg_attr(
    target_arch = "wasm32",
    allow(
        clippy::future_not_send,
        reason = "matrix-sdk's futures are !Send on wasm32, where everything runs on the one browser thread"
    )
)]
#[tracing::instrument(name = "room.start_dm", skip_all, fields(session_id = %signed_in.session_id))]
pub async fn start_dm(signed_in: &SignedIn, user_id: &str) -> Result<String, StartDmError> {
    let client = &signed_in.client;
    let target = dm_target(client.user_id(), user_id)?;
    if let Some(room) = client.get_dm_room(&target) {
        let room_id = room.room_id().to_string();
        tracing::info!(%room_id, "direct message reused");
        return Ok(room_id);
    }
    let room = client
        .create_dm(&target)
        .await
        .map_err(|source| StartDmError::Request { source })?;
    let room_id = room.room_id().to_string();
    tracing::info!(%room_id, "direct message created");
    Ok(room_id)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use super::*;

    fn own() -> OwnedUserId {
        UserId::parse("@me:example.org").expect("valid")
    }

    #[test]
    fn a_user_id_is_trimmed_and_parsed() {
        let target = dm_target(Some(&own()), " @alice:example.org ").expect("valid");
        assert_eq!(target.as_str(), "@alice:example.org");
    }

    #[test]
    fn a_bad_user_id_is_refused() {
        let error = dm_target(Some(&own()), "alice").expect_err("not a user id");
        assert!(
            matches!(&error, StartDmError::InvalidUserId { user_id, .. } if user_id == "alice"),
            "{error:?}"
        );
    }

    #[test]
    fn the_accounts_own_id_is_refused() {
        let error = dm_target(Some(&own()), "@me:example.org").expect_err("own id");
        assert!(matches!(error, StartDmError::OwnUserId), "{error:?}");
    }
}
