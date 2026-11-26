//! The room list panel (T079): rooms with their names and unread counts, navigable by
//! keyboard (FR-005). Choosing a room sends an [`OpenRoomRequested`].
//!
//! The selection is a room id, not an index, so it follows a room when the list reorders and
//! is dropped when the room goes away. The logic ([`RoomListPlugin`]) has no rendering; the
//! view ([`RoomListViewPlugin`]) draws rows on a texture-backed panel.
//!
//! Key handling applies when no text field has input focus. The focus track (T084) decides
//! how focus moves between panels; until then this is the default.

mod view;

use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::text::EditableText;
use elementium_client::RoomSummary;

use crate::client_bridge::{AuthState, OpenRoomRequested, RoomsState};

pub use view::RoomListViewPlugin;

/// A keyboard action on the room list.
#[derive(Message, Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoomNav {
    Up,
    Down,
    First,
    Last,
    /// Open the selected room.
    Activate,
}

/// The room the user has highlighted.
#[derive(Resource, Debug, Default, PartialEq, Eq)]
pub struct RoomSelection {
    pub room_id: Option<String>,
}

/// The text of one row: the name, then the unread count when there is one.
#[must_use]
pub fn row_label(room: &RoomSummary) -> String {
    let unread = room.unread.notifications;
    if unread == 0 {
        room.display_name.clone()
    } else if room.unread.highlights > 0 {
        format!("{}  ({unread} unread, mentioned)", room.display_name)
    } else {
        format!("{}  ({unread} unread)", room.display_name)
    }
}

/// The room `nav` moves the selection to, or `None` when the list is empty or `nav` is
/// [`RoomNav::Activate`]. Moving past either end stops there.
#[must_use]
pub fn moved_to<'a>(
    rooms: &'a [RoomSummary],
    selected: Option<&str>,
    nav: RoomNav,
) -> Option<&'a RoomSummary> {
    let current = selected.and_then(|id| rooms.iter().position(|room| room.room_id == id));
    let last = rooms.len().checked_sub(1)?;
    let index = match (nav, current) {
        (RoomNav::Activate, _) => return None,
        (RoomNav::First, _) | (RoomNav::Down, None) => 0,
        (RoomNav::Last, _) | (RoomNav::Up, None) => last,
        (RoomNav::Down, Some(index)) => index.saturating_add(1).min(last),
        (RoomNav::Up, Some(index)) => index.saturating_sub(1),
    };
    rooms.get(index)
}

/// The room list logic: key mapping and navigation. No rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct RoomListPlugin;

impl Plugin for RoomListPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<RoomNav>()
            .init_resource::<RoomSelection>()
            .add_systems(
                Update,
                (
                    keys_to_nav.run_if(resource_exists::<ButtonInput<KeyCode>>),
                    navigate,
                )
                    .chain(),
            );
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn keys_to_nav(
    keys: Res<ButtonInput<KeyCode>>,
    focus: Option<Res<InputFocus>>,
    inputs: Query<(), With<EditableText>>,
    auth: Res<AuthState>,
    mut nav: MessageWriter<RoomNav>,
) {
    if !matches!(*auth, AuthState::SignedIn(_)) {
        return;
    }
    // A focused text field keeps its keys.
    let typing = focus
        .and_then(|focus| focus.get())
        .is_some_and(|entity| inputs.contains(entity));
    if typing {
        return;
    }
    for (key, action) in [
        (KeyCode::ArrowUp, RoomNav::Up),
        (KeyCode::ArrowDown, RoomNav::Down),
        (KeyCode::Home, RoomNav::First),
        (KeyCode::End, RoomNav::Last),
        (KeyCode::Enter, RoomNav::Activate),
    ] {
        if keys.just_pressed(key) {
            nav.write(action);
        }
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn navigate(
    mut nav: MessageReader<RoomNav>,
    rooms: Res<RoomsState>,
    mut selection: ResMut<RoomSelection>,
    mut open: MessageWriter<OpenRoomRequested>,
) {
    // A room that left the list cannot stay selected.
    if let Some(id) = &selection.room_id
        && !rooms.rooms.iter().any(|room| room.room_id == *id)
    {
        selection.room_id = None;
    }
    for action in nav.read() {
        if *action == RoomNav::Activate {
            if let Some(id) = selection.room_id.clone() {
                open.write(OpenRoomRequested { room_id: id });
            }
        } else if let Some(room) = moved_to(&rooms.rooms, selection.room_id.as_deref(), *action) {
            selection.room_id = Some(room.room_id.clone());
        }
    }
}
