//! Deleting a message this account sent, after asking.
//!
//! An own message's Delete button asks for a [`DeleteRequested`]. That opens the delete card
//! with the message's text, and the card holds the keyboard ([`FocusStop::DeleteConfirm`]):
//! Enter or the card's Delete button deletes it, Escape or Cancel keeps it. Moving to another
//! room or into a thread closes the card without deleting.

mod view;

use bevy::input_focus::InputFocus;
use bevy::prelude::*;

use crate::client_bridge::{
    AuthState, BridgeSet, DeleteMessageRequested, RoomOpenState, ThreadState,
};
use crate::ui::focus::{FocusSet, FocusStop, GateStops, OpenPanels, UiFocus};
use crate::ui::timeline::{TimelineView, preview};

pub use view::DeleteViewPlugin;

/// How much of the message the card shows, in characters.
const PREVIEW_CHARS: usize = 120;

/// Ask to delete this account's message `event_id` in the open room. Opens the card; nothing
/// is deleted until the user confirms.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub struct DeleteRequested {
    pub event_id: String,
}

/// Ask for the card to close and keep the message.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct CancelDelete;

/// The user said yes: delete the message the card shows.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct ConfirmDelete;

/// The message the card asks about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delete {
    pub room_id: String,
    pub event_id: String,
    /// The start of the message's text, as the card shows it.
    pub preview: String,
}

/// The message waiting on the user's answer, if the card is open.
#[derive(Resource, Debug, Default, PartialEq, Eq)]
pub struct PendingDelete(pub Option<Delete>);

/// The card's logic. No rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct DeletePlugin;

impl Plugin for DeletePlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<DeleteRequested>()
            .add_message::<CancelDelete>()
            .add_message::<ConfirmDelete>()
            .add_message::<DeleteMessageRequested>()
            .init_resource::<PendingDelete>()
            .add_systems(
                Update,
                (
                    (escape_cancels, close_card, open_card)
                        .chain()
                        .after(BridgeSet)
                        .before(FocusSet),
                    (enter_confirms, confirm).chain().after(FocusSet),
                ),
            );
    }
}

fn close(
    pending: &mut PendingDelete,
    panels: &mut OpenPanels,
    focus: &mut UiFocus,
    input: &mut InputFocus,
) {
    pending.0 = None;
    panels.delete_confirm = false;
    if focus.stop == FocusStop::DeleteConfirm {
        focus.stop = FocusStop::Timeline;
        input.clear();
    }
}

/// Escape closes the card. It takes the key so the focus model does not also act on it.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn escape_cancels(
    keys: Option<ResMut<ButtonInput<KeyCode>>>,
    panels: Res<OpenPanels>,
    mut cancel: MessageWriter<CancelDelete>,
) {
    let Some(mut keys) = keys else {
        return;
    };
    if panels.delete_confirm && keys.clear_just_pressed(KeyCode::Escape) {
        cancel.write(CancelDelete);
    }
}

/// A cancel, the session ending, another room or a thread each close the card.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]
fn close_card(
    mut cancels: MessageReader<CancelDelete>,
    auth: Res<AuthState>,
    open: Res<RoomOpenState>,
    thread: Res<ThreadState>,
    mut pending: ResMut<PendingDelete>,
    mut panels: ResMut<OpenPanels>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
) {
    let cancelled = cancels.read().count() > 0;
    if !panels.delete_confirm {
        return;
    }
    let signed_in = matches!(*auth, AuthState::SignedIn(_));
    let same_room = pending.0.as_ref().is_some_and(
        |delete| matches!(&*open, RoomOpenState::Open(room) if room.room_id == delete.room_id),
    );
    if cancelled || !signed_in || !same_room || thread.open.is_some() {
        close(&mut pending, &mut panels, &mut focus, &mut input);
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]
#[tracing::instrument(name = "delete.open", skip_all)]
fn open_card(
    mut requests: MessageReader<DeleteRequested>,
    open: Res<RoomOpenState>,
    thread: Res<ThreadState>,
    view: Res<TimelineView>,
    mut pending: ResMut<PendingDelete>,
    mut panels: ResMut<OpenPanels>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
) {
    let Some(request) = requests.read().last() else {
        return;
    };
    let RoomOpenState::Open(room) = &*open else {
        return;
    };
    if thread.open.is_some()
        || panels.gate != GateStops::Open
        || panels.create_room
        || panels.start_dm
        || panels.room_switcher
        || panels.device_picker
        || panels.sign_out
        || panels.emoji_picker
        || panels.image_viewer
    {
        return;
    }
    let Some(row) = view
        .rows
        .iter()
        .find(|row| row.event_id.as_deref() == Some(request.event_id.as_str()))
    else {
        tracing::warn!(event_id = %request.event_id, "delete asked for a message not shown");
        return;
    };
    if !row.deletable {
        tracing::warn!(event_id = %request.event_id, "delete asked for a message that cannot be deleted");
        return;
    }
    pending.0 = Some(Delete {
        room_id: room.room_id.clone(),
        event_id: request.event_id.clone(),
        preview: preview(&row.body, PREVIEW_CHARS),
    });
    panels.delete_confirm = true;
    focus.stop = FocusStop::DeleteConfirm;
    input.clear();
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn enter_confirms(
    keys: Option<Res<ButtonInput<KeyCode>>>,
    panels: Res<OpenPanels>,
    focus: Res<UiFocus>,
    mut confirms: MessageWriter<ConfirmDelete>,
) {
    let Some(keys) = keys else {
        return;
    };
    if panels.delete_confirm
        && focus.stop == FocusStop::DeleteConfirm
        && keys.just_pressed(KeyCode::Enter)
    {
        confirms.write(ConfirmDelete);
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "delete.confirm", skip_all)]
fn confirm(
    mut confirms: MessageReader<ConfirmDelete>,
    mut pending: ResMut<PendingDelete>,
    mut panels: ResMut<OpenPanels>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
    mut deletes: MessageWriter<DeleteMessageRequested>,
) {
    if confirms.read().count() == 0 {
        return;
    }
    let Some(delete) = pending.0.clone() else {
        return;
    };
    tracing::info!(room_id = %delete.room_id, event_id = %delete.event_id, "deleting a message");
    deletes.write(DeleteMessageRequested {
        room_id: delete.room_id,
        event_id: delete.event_id,
    });
    close(&mut pending, &mut panels, &mut focus, &mut input);
}
