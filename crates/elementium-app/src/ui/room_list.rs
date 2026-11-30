//! The room list panel (T079): rooms with their names and unread counts, navigable by
//! keyboard (FR-005). Choosing a room sends an [`OpenRoomRequested`].
//!
//! The selection is a room id, not an index, so it follows a room when the list reorders and
//! is dropped when the room goes away. The logic ([`RoomListPlugin`]) has no rendering; the
//! view ([`RoomListViewPlugin`]) draws rows on a texture-backed panel.
//!
//! The spaces rail ([`rail`]) picks which rooms the list shows: People (direct messages),
//! Home, or one space. Up and Down walk that slice; Ctrl+Up and Ctrl+Down walk the rail.
//!
//! Keys apply while the focus model ([`UiFocus`]) is on the room list.

pub mod rail;
mod view;

use bevy::prelude::*;
use elementium_client::RoomSummary;

use crate::call::CallStatus;
use crate::call::controls::ControlsStatus;
use crate::client_bridge::{AuthState, OpenRoomRequested, RoomsState};
use crate::ui::call_bar::view_model;
use crate::ui::fit::PlacedChat;
use crate::ui::focus::{FocusSet, FocusStop, OpenPanels, UiFocus};
use rail::{RailSelection, rail_entries, rail_moved, visible_rooms};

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
    /// Show the rail entry above the current one.
    RailUp,
    /// Show the rail entry below the current one.
    RailDown,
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

/// Whether the room list shows: while signed in, and in a call only when the window keeps room
/// for it beside the stage.
#[must_use]
pub const fn room_list_shown(signed_in: bool, in_call: bool, room_beside_call: bool) -> bool {
    signed_in && (!in_call || room_beside_call)
}

/// The names listed under a room with a call going: each person's display name, or the
/// local part of their id when they have none. Empty when no call is going.
#[must_use]
pub fn call_names(room: &RoomSummary) -> Vec<String> {
    room.call
        .iter()
        .map(|member| {
            member.display_name.clone().unwrap_or_else(|| {
                let id = member.user_id.trim_start_matches('@');
                id.split_once(':').map_or(id, |(local, _)| local).to_owned()
            })
        })
        .collect()
}

/// The room `nav` moves the selection to, or `None` when the list is empty or `nav` is
/// [`RoomNav::Activate`] or a rail move. Moving past either end stops there.
#[must_use]
pub fn moved_to<'a, R: std::borrow::Borrow<RoomSummary>>(
    rooms: &'a [R],
    selected: Option<&str>,
    nav: RoomNav,
) -> Option<&'a RoomSummary> {
    let current = selected.and_then(|id| rooms.iter().position(|room| room.borrow().room_id == id));
    let last = rooms.len().checked_sub(1)?;
    let index = match (nav, current) {
        (RoomNav::Activate | RoomNav::RailUp | RoomNav::RailDown, _) => return None,
        (RoomNav::First, _) | (RoomNav::Down, None) => 0,
        (RoomNav::Last, _) | (RoomNav::Up, None) => last,
        (RoomNav::Down, Some(index)) => index.saturating_add(1).min(last),
        (RoomNav::Up, Some(index)) => index.saturating_sub(1),
    };
    rooms.get(index).map(std::borrow::Borrow::borrow)
}

/// The room list logic: key mapping and navigation. No rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct RoomListPlugin;

impl Plugin for RoomListPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<RoomNav>()
            .init_resource::<RoomSelection>()
            .init_resource::<RailSelection>()
            .init_resource::<CallStatus>()
            .init_resource::<ControlsStatus>()
            .init_resource::<OpenPanels>()
            .add_systems(
                Update,
                (
                    hide_in_a_call.before(FocusSet),
                    (
                        keys_to_nav.run_if(resource_exists::<ButtonInput<KeyCode>>),
                        navigate,
                    )
                        .chain()
                        .after(FocusSet),
                ),
            );
    }
}

/// The call bar's call takes the room list's side of the screen, or the user hid it; its stop
/// goes with it.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn hide_in_a_call(
    call: Res<CallStatus>,
    controls: Res<ControlsStatus>,
    placed: Option<Res<PlacedChat>>,
    mut panels: ResMut<OpenPanels>,
) {
    // The user can hide it too.
    let hidden = view_model(&call, &controls).is_some()
        || placed.is_some_and(|placed| !placed.0.rooms_shown);
    if panels.room_list_hidden != hidden {
        panels.room_list_hidden = hidden;
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn keys_to_nav(
    keys: Res<ButtonInput<KeyCode>>,
    focus: Res<UiFocus>,
    auth: Res<AuthState>,
    mut nav: MessageWriter<RoomNav>,
) {
    if !matches!(*auth, AuthState::SignedIn(_)) || focus.stop != FocusStop::RoomList {
        return;
    }
    let ctrl = keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]);
    let (up, down) = if ctrl {
        (RoomNav::RailUp, RoomNav::RailDown)
    } else {
        (RoomNav::Up, RoomNav::Down)
    };
    for (key, action) in [
        (KeyCode::ArrowUp, up),
        (KeyCode::ArrowDown, down),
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
    mut rail: ResMut<RailSelection>,
    mut selection: ResMut<RoomSelection>,
    mut open: MessageWriter<OpenRoomRequested>,
) {
    for action in nav.read() {
        match action {
            RoomNav::RailUp | RoomNav::RailDown => {
                let down = *action == RoomNav::RailDown;
                let next = rail_moved(&rail_entries(&rooms.rooms), &rail.entry, down);
                rail.set_if_neq(RailSelection { entry: next });
            }
            RoomNav::Activate => {
                if let Some(id) = selection.room_id.clone() {
                    open.write(OpenRoomRequested { room_id: id });
                }
            }
            RoomNav::Up | RoomNav::Down | RoomNav::First | RoomNav::Last => {
                keep_in_view(&rooms, &mut rail, &mut selection);
                let visible = visible_rooms(&rooms.rooms, &rail.entry);
                if let Some(room) = moved_to(&visible, selection.room_id.as_deref(), *action) {
                    selection.room_id = Some(room.room_id.clone());
                }
            }
        }
    }
    keep_in_view(&rooms, &mut rail, &mut selection);
}

/// A space that left the rail falls back to Home, and a room the shown entry no longer holds
/// cannot stay selected. Writes only on a change, so change detection stays quiet.
fn keep_in_view(
    rooms: &RoomsState,
    rail: &mut ResMut<RailSelection>,
    selection: &mut ResMut<RoomSelection>,
) {
    if !rail_entries(&rooms.rooms).contains(&rail.entry) {
        rail.entry = rail::RailEntry::Home;
    }
    if let Some(id) = &selection.room_id
        && !visible_rooms(&rooms.rooms, &rail.entry)
            .iter()
            .any(|room| room.room_id == *id)
    {
        selection.room_id = None;
    }
}

#[cfg(test)]
mod tests {
    use super::room_list_shown;

    #[test]
    fn the_room_list_stays_beside_a_call_when_the_window_has_room() {
        assert!(room_list_shown(true, false, false));
        assert!(room_list_shown(true, true, true));
        assert!(!room_list_shown(true, true, false));
        assert!(!room_list_shown(false, false, true));
    }
}
