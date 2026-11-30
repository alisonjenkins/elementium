//! User mentions: the room's members to pick from, and the message content that mentions them.
//!
//! A mention follows the spec's [user mentions]: the person's name stays in the plain `body`,
//! the `formatted_body` links that name to `https://matrix.to/#/<user id>` (which other clients
//! show as a pill), and `m.mentions.user_ids` lists who is meant, which is what notifies them.
//! Every message carries `m.mentions`, empty when it mentions nobody, so servers know this
//! client marks mentions on purpose and do not guess them from the words of the body.
//!
//! [user mentions]: https://spec.matrix.org/v1.17/client-server-api/#user-and-room-mentions

use std::fmt::Write as _;

use matrix_sdk::RoomMemberships;
use matrix_sdk::ruma::events::Mentions;
use matrix_sdk::ruma::events::room::message::RoomMessageEventContentWithoutRelation;
use matrix_sdk::ruma::{OwnedUserId, RoomId, UserId};

use crate::SignedIn;

/// One person mentioned in a message: whom, and where their name sits in the body, as a byte
/// range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mention {
    pub user_id: String,
    pub start: usize,
    pub end: usize,
}

/// A joined member of a room, to offer when the user types `@`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomMember {
    pub user_id: String,
    /// The name they set in this room, if any.
    pub display_name: Option<String>,
    /// Their picture's `mxc://` URI, if they set one. Profile pictures are never encrypted.
    pub avatar: Option<String>,
}

/// Why a room's members were not read.
#[derive(Debug, thiserror::Error)]
pub enum MembersError {
    #[error("{room_id} is not a room this account knows")]
    UnknownRoom { room_id: String },
    #[error("the room's members could not be loaded")]
    Load(#[source] matrix_sdk::Error),
}

/// The joined members of `room_id`. The first call for a room may fetch them from the server;
/// later ones come from the store, kept current by sync.
///
/// # Errors
/// [`MembersError::UnknownRoom`] for a room this account does not know;
/// [`MembersError::Load`] when the members cannot be fetched.
#[cfg_attr(
    target_arch = "wasm32",
    allow(
        clippy::future_not_send,
        reason = "matrix-sdk's futures are !Send on wasm32, where everything runs on the one browser thread"
    )
)]
#[tracing::instrument(name = "room.members", skip_all, fields(session_id = %signed_in.session_id))]
pub async fn room_members(
    signed_in: &SignedIn,
    room_id: &str,
) -> Result<Vec<RoomMember>, MembersError> {
    let unknown = || MembersError::UnknownRoom {
        room_id: room_id.to_owned(),
    };
    let id = RoomId::parse(room_id).map_err(|_| unknown())?;
    let room = signed_in.client.get_room(&id).ok_or_else(unknown)?;
    let members = room
        .members(RoomMemberships::JOIN)
        .await
        .map_err(MembersError::Load)?;
    tracing::debug!(count = members.len(), "room members read");
    Ok(members
        .iter()
        .map(|member| RoomMember {
            user_id: member.user_id().to_string(),
            display_name: member.display_name().map(ToOwned::to_owned),
            avatar: member.avatar_url().map(ToString::to_string),
        })
        .collect())
}

/// The content of a text message whose `body` mentions `mentions`.
///
/// With no mentions it is plain text. Mentions whose user id is not valid, whose range does not
/// fit the body, or that overlap an earlier one stay plain text.
#[must_use]
pub fn mention_content(body: &str, mentions: &[Mention]) -> RoomMessageEventContentWithoutRelation {
    let valid = valid_mentions(body, mentions);
    let user_ids = valid.iter().map(|(_, user_id)| user_id.clone());
    let content = if valid.is_empty() {
        RoomMessageEventContentWithoutRelation::text_plain(body)
    } else {
        RoomMessageEventContentWithoutRelation::text_html(body, mention_html(body, &valid))
    };
    content.add_mentions(Mentions::with_user_ids(user_ids))
}

/// The mentions that can be linked, in body order, each with its parsed user id.
fn valid_mentions<'a>(body: &str, mentions: &'a [Mention]) -> Vec<(&'a Mention, OwnedUserId)> {
    let mut sorted: Vec<&Mention> = mentions.iter().collect();
    sorted.sort_by_key(|mention| mention.start);
    let mut valid = Vec::new();
    let mut taken = 0;
    for mention in sorted {
        let fits = mention.start >= taken
            && mention.start < mention.end
            && body.get(mention.start..mention.end).is_some();
        let Ok(user_id) = UserId::parse(mention.user_id.as_str()) else {
            continue;
        };
        if fits {
            taken = mention.end;
            valid.push((mention, user_id));
        }
    }
    valid
}

/// The HTML body: the text escaped, line breaks as `<br>`, each mention a `matrix.to` link.
fn mention_html(body: &str, mentions: &[(&Mention, OwnedUserId)]) -> String {
    let mut html = String::with_capacity(body.len().saturating_mul(2));
    let mut at = 0;
    for (mention, user_id) in mentions {
        push_escaped(&mut html, body.get(at..mention.start).unwrap_or_default());
        let _ = write!(html, "<a href=\"{}\">", user_id.matrix_to_uri());
        push_escaped(
            &mut html,
            body.get(mention.start..mention.end).unwrap_or_default(),
        );
        html.push_str("</a>");
        at = mention.end;
    }
    push_escaped(&mut html, body.get(at..).unwrap_or_default());
    html
}

fn push_escaped(html: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => html.push_str("&amp;"),
            '<' => html.push_str("&lt;"),
            '>' => html.push_str("&gt;"),
            '"' => html.push_str("&quot;"),
            '\'' => html.push_str("&#39;"),
            '\n' => html.push_str("<br>"),
            other => html.push(other),
        }
    }
}
