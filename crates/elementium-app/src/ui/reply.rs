//! Replying to one message in the room.
//!
//! A message's Reply button asks for a [`ReplyRequested`]. That sets the [`ReplyDraft`],
//! which the composer shows as a "Replying to ..." pill and sends with its next message.
//! The pill's close button, or Escape in the composer, drops the draft. So does moving to
//! another room or into a thread, where the draft's message is not shown.

use bevy::input_focus::{FocusCause, InputFocus};
use bevy::prelude::*;

use crate::client_bridge::{BridgeSet, RoomOpenState, ThreadState};
use crate::ui::composer::ComposerInput;
use crate::ui::focus::{FocusSet, FocusStop, UiFocus};
use crate::ui::timeline::{TimelineRow, TimelineView, preview};

/// How much of the replied-to message the pill shows, in characters.
const LABEL_CHARS: usize = 60;

/// Ask to start a reply to a message of the open room.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub struct ReplyRequested {
    pub event_id: String,
}

/// Ask to drop the reply being written.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct CancelReply;

/// The message the composer's next send answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub room_id: String,
    pub event_id: String,
    /// What the pill says, such as "Replying to Alice: lunch?".
    pub label: String,
}

/// The reply being written, if any.
#[derive(Resource, Debug, Default, PartialEq, Eq)]
pub struct ReplyDraft(pub Option<Reply>);

/// What the pill says for a reply to `row`.
#[must_use]
pub fn reply_label(row: &TimelineRow) -> String {
    format!(
        "Replying to {}: {}",
        row.sender,
        preview(&row.body, LABEL_CHARS)
    )
}

/// Starting, cancelling and dropping replies. No rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct ReplyPlugin;

impl Plugin for ReplyPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<ReplyRequested>()
            .add_message::<CancelReply>()
            .init_resource::<ReplyDraft>()
            .add_systems(
                Update,
                (
                    escape_cancels.run_if(resource_exists::<ButtonInput<KeyCode>>),
                    (start_reply, cancel_reply, drop_when_out_of_view).chain(),
                )
                    .chain()
                    .after(BridgeSet)
                    .before(FocusSet),
            );
    }
}

/// Escape in the composer drops the draft and stays in the composer. Without a draft it
/// goes on to the focus model, which moves to the room list.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn escape_cancels(
    mut keys: ResMut<ButtonInput<KeyCode>>,
    focus: Res<UiFocus>,
    draft: Res<ReplyDraft>,
    mut cancel: MessageWriter<CancelReply>,
) {
    if draft.0.is_some()
        && focus.stop == FocusStop::Composer
        && keys.clear_just_pressed(KeyCode::Escape)
    {
        cancel.write(CancelReply);
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]
#[tracing::instrument(name = "reply.start", skip_all)]
fn start_reply(
    mut requests: MessageReader<ReplyRequested>,
    open: Res<RoomOpenState>,
    thread: Res<ThreadState>,
    view: Res<TimelineView>,
    mut draft: ResMut<ReplyDraft>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
    composers: Query<Entity, With<ComposerInput>>,
) {
    let Some(request) = requests.read().last() else {
        return;
    };
    let RoomOpenState::Open(room) = &*open else {
        return;
    };
    if thread.open.is_some() {
        return;
    }
    let Some(row) = view
        .rows
        .iter()
        .find(|row| row.event_id.as_deref() == Some(request.event_id.as_str()))
    else {
        tracing::warn!(event_id = %request.event_id, "reply asked for a message not shown");
        return;
    };
    draft.0 = Some(Reply {
        room_id: room.room_id.clone(),
        event_id: request.event_id.clone(),
        label: reply_label(row),
    });
    focus.stop = FocusStop::Composer;
    if let Some(composer) = composers.iter().next() {
        input.set(composer, FocusCause::Navigated);
    }
}

fn cancel_reply(mut cancels: MessageReader<CancelReply>, mut draft: ResMut<ReplyDraft>) {
    if cancels.read().count() > 0 && draft.0.is_some() {
        draft.0 = None;
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn drop_when_out_of_view(
    open: Res<RoomOpenState>,
    thread: Res<ThreadState>,
    mut draft: ResMut<ReplyDraft>,
) {
    let Some(reply) = &draft.0 else {
        return;
    };
    let same_room = matches!(&*open, RoomOpenState::Open(room) if room.room_id == reply.room_id);
    if !same_room || thread.open.is_some() {
        draft.0 = None;
    }
}
