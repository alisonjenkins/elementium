//! The room switcher: a card over everything that lists the rooms, for moving between them
//! while a call has the room list's side of the screen. It works out of a call too.
//!
//! Ctrl+Shift+R opens or closes it. While it is open it holds the keyboard
//! ([`FocusStop::RoomSwitcher`]): Up, Down, Home and End move the highlight, Enter opens the
//! highlighted room and closes the card, and Escape closes it without switching. Opening a room
//! leaves any call where it is; the call bar's Ctrl+Shift+J goes back to the call's room.

mod view;

use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use elementium_client::RoomSummary;

use crate::call::CallStatus;
use crate::client_bridge::{AuthState, OpenRoomRequested, RoomOpenState, RoomsState};
use crate::ui::call_bar::{held_call_room, open_room_id};
use crate::ui::focus::{FocusSet, FocusStop, GateStops, OpenPanels, UiFocus};
use crate::ui::room_list::{RoomNav, moved_to, row_label};

pub use view::{RoomSwitcherViewPlugin, window_start};

/// The letter after Ctrl+Shift that opens and closes the switcher.
pub const SWITCHER_KEY: KeyCode = KeyCode::KeyR;

/// Ask for the switcher to open. Ignored while signed out, while the passphrase prompt is up,
/// or while another dialog is open.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct OpenRoomSwitcherRequested;

/// Ask for the switcher to close without switching.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct CloseRoomSwitcher;

/// The room the switcher has highlighted.
#[derive(Resource, Debug, Default, PartialEq, Eq)]
pub struct RoomSwitcher {
    pub selected: Option<String>,
}

/// A row's text: the room list's label, marked when the call is in that room.
#[must_use]
pub fn switcher_label(room: &RoomSummary, call_room: Option<&str>) -> String {
    let label = row_label(room);
    if call_room == Some(room.room_id.as_str()) {
        format!("{label}  (in call)")
    } else {
        label
    }
}

/// What the switcher highlights when it opens: the open room, else the call's room, else the
/// first room.
#[must_use]
pub fn first_selection(
    rooms: &[RoomSummary],
    open: &RoomOpenState,
    call: &CallStatus,
) -> Option<String> {
    let listed = |id: &str| rooms.iter().any(|room| room.room_id == id);
    open_room_id(open)
        .filter(|id| listed(id))
        .or_else(|| held_call_room(call).filter(|id| listed(id)))
        .map(str::to_owned)
        .or_else(|| rooms.first().map(|room| room.room_id.clone()))
}

/// The switcher's logic. No rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct RoomSwitcherPlugin;

impl Plugin for RoomSwitcherPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<OpenRoomSwitcherRequested>()
            .add_message::<CloseRoomSwitcher>()
            .add_message::<OpenRoomRequested>()
            .init_resource::<RoomSwitcher>()
            .init_resource::<CallStatus>()
            .add_systems(
                Update,
                (
                    (shortcut_and_escape, close_switcher, open_switcher)
                        .chain()
                        .before(FocusSet),
                    handle_keys.after(FocusSet),
                ),
            );
    }
}

fn close(panels: &mut OpenPanels, focus: &mut UiFocus, input: &mut InputFocus) {
    panels.room_switcher = false;
    if focus.stop == FocusStop::RoomSwitcher {
        focus.stop = FocusStop::RoomList;
        input.clear();
    }
}

/// Ctrl+Shift+R opens or closes the switcher; Escape closes it. Runs before the focus model so
/// Escape's move lands on a screen without the card.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn shortcut_and_escape(
    keys: Option<Res<ButtonInput<KeyCode>>>,
    panels: Res<OpenPanels>,
    mut open: MessageWriter<OpenRoomSwitcherRequested>,
    mut cancel: MessageWriter<CloseRoomSwitcher>,
) {
    let Some(keys) = keys else {
        return;
    };
    let ctrl = keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]);
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let toggle = ctrl && shift && keys.just_pressed(SWITCHER_KEY);
    if panels.room_switcher && (toggle || keys.just_pressed(KeyCode::Escape)) {
        cancel.write(CloseRoomSwitcher);
    } else if toggle {
        open.write(OpenRoomSwitcherRequested);
    }
}

/// A close request, or signing out under the card, closes it.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn close_switcher(
    mut closes: MessageReader<CloseRoomSwitcher>,
    auth: Res<AuthState>,
    mut panels: ResMut<OpenPanels>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
) {
    let asked = closes.read().count() > 0;
    let signed_out = !matches!(*auth, AuthState::SignedIn(_));
    if panels.room_switcher && (asked || signed_out) {
        close(&mut panels, &mut focus, &mut input);
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]
fn open_switcher(
    mut requests: MessageReader<OpenRoomSwitcherRequested>,
    auth: Res<AuthState>,
    rooms: Res<RoomsState>,
    open: Res<RoomOpenState>,
    call: Res<CallStatus>,
    mut panels: ResMut<OpenPanels>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
    mut switcher: ResMut<RoomSwitcher>,
) {
    if requests.read().count() == 0 || panels.room_switcher {
        return;
    }
    if !matches!(*auth, AuthState::SignedIn(_))
        || panels.gate != GateStops::Open
        || panels.create_room
        || panels.start_dm
        || panels.device_picker
        || panels.sign_out
        || panels.delete_confirm
        || panels.image_viewer
        || panels.emoji_picker
    {
        return;
    }
    panels.room_switcher = true;
    switcher.selected = first_selection(&rooms.rooms, &open, &call);
    focus.stop = FocusStop::RoomSwitcher;
    input.clear();
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "room_switcher.keys", skip_all)]
fn handle_keys(
    keys: Option<Res<ButtonInput<KeyCode>>>,
    rooms: Res<RoomsState>,
    mut panels: ResMut<OpenPanels>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
    mut switcher: ResMut<RoomSwitcher>,
    mut opens: MessageWriter<OpenRoomRequested>,
) {
    let Some(keys) = keys else {
        return;
    };
    if !panels.room_switcher || focus.stop != FocusStop::RoomSwitcher {
        return;
    }
    if keys.just_pressed(KeyCode::Enter) {
        if let Some(room_id) = switcher.selected.clone() {
            tracing::info!(%room_id, "room switched");
            opens.write(OpenRoomRequested { room_id });
        }
        close(&mut panels, &mut focus, &mut input);
        return;
    }
    for (key, nav) in [
        (KeyCode::ArrowUp, RoomNav::Up),
        (KeyCode::ArrowDown, RoomNav::Down),
        (KeyCode::Home, RoomNav::First),
        (KeyCode::End, RoomNav::Last),
    ] {
        if keys.just_pressed(key)
            && let Some(room) = moved_to(&rooms.rooms, switcher.selected.as_deref(), nav)
            && switcher.selected.as_deref() != Some(room.room_id.as_str())
        {
            switcher.selected = Some(room.room_id.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use elementium_client::{Membership, RoomKind, UnreadCounts};

    use super::*;
    use crate::call::state::CallState;

    fn room(id: &str) -> RoomSummary {
        RoomSummary {
            call: Vec::new(),
            avatar: None,
            room_id: id.to_owned(),
            display_name: id.trim_start_matches('!').to_owned(),
            encrypted: true,
            unread: UnreadCounts::default(),
            membership: Membership::Joined,
            kind: RoomKind::Room,
        }
    }

    fn in_call(room_id: &str) -> CallStatus {
        CallStatus {
            room_id: Some(room_id.to_owned()),
            state: CallState::Connected,
            participants: 1,
        }
    }

    #[test]
    fn the_calls_room_is_marked() {
        assert_eq!(switcher_label(&room("!a"), Some("!a")), "a  (in call)");
        assert_eq!(switcher_label(&room("!b"), Some("!a")), "b");
        assert_eq!(switcher_label(&room("!b"), None), "b");
    }

    #[test]
    fn the_first_highlight_is_the_open_room_then_the_call_then_the_top() {
        let rooms = [room("!a"), room("!b"), room("!c")];
        assert_eq!(
            first_selection(
                &rooms,
                &RoomOpenState::Invited {
                    room_id: "!c".into()
                },
                &in_call("!b")
            )
            .as_deref(),
            Some("!c")
        );
        assert_eq!(
            first_selection(&rooms, &RoomOpenState::Idle, &in_call("!b")).as_deref(),
            Some("!b")
        );
        assert_eq!(
            first_selection(&rooms, &RoomOpenState::Idle, &CallStatus::default()).as_deref(),
            Some("!a")
        );
        assert_eq!(
            first_selection(&[], &RoomOpenState::Idle, &CallStatus::default()),
            None
        );
    }
}
