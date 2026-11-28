//! Creating a room: what the user chose, turned into the homeserver's `createRoom` request.
//!
//! A private room is invite-only and end-to-end encrypted from its first event. A public room
//! is open to anyone, listed in the server's room directory and not encrypted, since anyone
//! may read it.

use matrix_sdk::ruma::api::client::room::Visibility;
use matrix_sdk::ruma::api::client::room::create_room::v3::{Request, RoomPreset};
use matrix_sdk::ruma::events::InitialStateEvent;
use matrix_sdk::ruma::events::room::encryption::RoomEncryptionEventContent;
use matrix_sdk::ruma::{IdParseError, OwnedUserId, UserId};

use crate::SignedIn;

/// Who can find and join a new room.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RoomPrivacy {
    /// Invite only, end-to-end encrypted.
    #[default]
    Private,
    /// Anyone can join; listed in the room directory; not encrypted.
    Public,
}

/// The room the user asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewRoom {
    pub name: String,
    /// Blank for none.
    pub topic: String,
    pub privacy: RoomPrivacy,
    /// Matrix user ids to invite, such as `@alice:example.org`.
    pub invite: Vec<String>,
}

/// Why a room was not created.
#[derive(Debug, thiserror::Error)]
pub enum CreateRoomError {
    #[error("{user_id} is not a Matrix user id")]
    InvalidUserId {
        user_id: String,
        #[source]
        source: IdParseError,
    },
    #[error("the homeserver did not create the room")]
    Request {
        #[source]
        source: matrix_sdk::Error,
    },
}

fn blank_to_none(text: &str) -> Option<String> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// The `createRoom` request for `room`.
///
/// # Errors
/// [`CreateRoomError::InvalidUserId`] for an invitee that is not a user id.
pub fn request(room: &NewRoom) -> Result<Request, CreateRoomError> {
    let invite = room
        .invite
        .iter()
        .map(|user_id| {
            UserId::parse(user_id.trim()).map_err(|source| CreateRoomError::InvalidUserId {
                user_id: user_id.clone(),
                source,
            })
        })
        .collect::<Result<Vec<OwnedUserId>, _>>()?;
    let mut request = Request::new();
    request.name = blank_to_none(&room.name);
    request.topic = blank_to_none(&room.topic);
    request.invite = invite;
    match room.privacy {
        RoomPrivacy::Private => {
            request.preset = Some(RoomPreset::PrivateChat);
            request.visibility = Visibility::Private;
            request.initial_state = vec![
                InitialStateEvent::with_empty_state_key(
                    RoomEncryptionEventContent::with_recommended_defaults(),
                )
                .to_raw_any(),
            ];
        }
        RoomPrivacy::Public => {
            request.preset = Some(RoomPreset::PublicChat);
            request.visibility = Visibility::Public;
        }
    }
    Ok(request)
}

/// Create `room` on the signed-in account's homeserver and return its id. The creator is joined; the room
/// reaches the room list with the next sync.
///
/// # Errors
/// [`CreateRoomError::InvalidUserId`] for a bad invitee, before anything is sent;
/// [`CreateRoomError::Request`] when the homeserver refuses or cannot be reached.
#[cfg_attr(
    target_arch = "wasm32",
    allow(
        clippy::future_not_send,
        reason = "matrix-sdk's futures are !Send on wasm32, where everything runs on the one browser thread"
    )
)]
#[tracing::instrument(
    name = "room.create",
    skip_all,
    fields(session_id = %signed_in.session_id, privacy = ?room.privacy, invites = room.invite.len())
)]
pub async fn create_room(signed_in: &SignedIn, room: &NewRoom) -> Result<String, CreateRoomError> {
    let request = request(room)?;
    let created = signed_in
        .client
        .create_room(request)
        .await
        .map_err(|source| CreateRoomError::Request { source })?;
    let room_id = created.room_id().to_string();
    tracing::info!(%room_id, "room created");
    Ok(room_id)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::indexing_slicing)]

    use super::*;

    fn named(name: &str, privacy: RoomPrivacy) -> NewRoom {
        NewRoom {
            name: name.to_owned(),
            privacy,
            ..NewRoom::default()
        }
    }

    #[test]
    fn a_private_room_is_invite_only_and_encrypted_from_the_start() {
        let request = request(&named("Team", RoomPrivacy::Private)).expect("valid");
        assert_eq!(request.preset, Some(RoomPreset::PrivateChat));
        assert_eq!(request.visibility, Visibility::Private);
        assert_eq!(request.initial_state.len(), 1);
        let event = request.initial_state[0].json().get();
        assert!(event.contains("m.room.encryption"), "{event}");
        assert!(event.contains("m.megolm.v1.aes-sha2"), "{event}");
    }

    #[test]
    fn a_public_room_is_listed_and_not_encrypted() {
        let request = request(&named("Lobby", RoomPrivacy::Public)).expect("valid");
        assert_eq!(request.preset, Some(RoomPreset::PublicChat));
        assert_eq!(request.visibility, Visibility::Public);
        assert!(request.initial_state.is_empty());
    }

    #[test]
    fn name_and_topic_are_trimmed_and_blank_ones_are_left_out() {
        let room = NewRoom {
            name: "  Team  ".into(),
            topic: "   ".into(),
            ..NewRoom::default()
        };
        let built = request(&room).expect("valid");
        assert_eq!(built.name.as_deref(), Some("Team"));
        assert_eq!(built.topic, None);
        let room = NewRoom {
            topic: " Plans ".into(),
            ..room
        };
        assert_eq!(
            request(&room).expect("valid").topic.as_deref(),
            Some("Plans")
        );
    }

    #[test]
    fn invitees_are_parsed_as_user_ids() {
        let room = NewRoom {
            invite: vec![" @alice:example.org ".into()],
            ..NewRoom::default()
        };
        let request = request(&room).expect("valid");
        assert_eq!(request.invite.len(), 1);
        assert_eq!(request.invite[0].as_str(), "@alice:example.org");
    }

    #[test]
    fn a_bad_invitee_is_rejected_before_anything_is_sent() {
        let room = NewRoom {
            invite: vec!["alice".into()],
            ..NewRoom::default()
        };
        let error = request(&room).expect_err("not a user id");
        assert!(
            matches!(&error, CreateRoomError::InvalidUserId { user_id, .. } if user_id == "alice"),
            "{error:?}"
        );
    }
}
