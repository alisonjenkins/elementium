//! Changing the text of a message this account sent.
//!
//! An own message's Edit button asks for an [`EditRequested`]. That sets the [`EditDraft`]
//! and puts the message's text in the composer, which shows an "Editing ..." pill and sends
//! its next text as the new version. The pill's close button, or Escape in the composer,
//! drops the draft and empties the composer. So does starting a reply, or moving to another
//! room or into a thread.

use bevy::input_focus::{FocusCause, InputFocus};
use bevy::prelude::*;
use bevy::text::{EditableText, TextEdit};

use crate::client_bridge::{BridgeSet, RoomOpenState, ThreadState};
use crate::ui::composer::ComposerInput;
use crate::ui::focus::{FocusSet, FocusStop, UiFocus};
use crate::ui::reply::{CancelReply, ReplyRequested};
use crate::ui::timeline::{TimelineView, preview};

/// How much of the edited message the pill shows, in characters.
const LABEL_CHARS: usize = 60;

/// Ask to start editing this account's message `event_id` in the open room.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub struct EditRequested {
    pub event_id: String,
}

/// Ask to stop editing and empty the composer.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct CancelEdit;

/// The message the composer's next send replaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub room_id: String,
    pub event_id: String,
    /// What the pill says, such as "Editing: lunch at 12?".
    pub label: String,
}

/// The edit being written, if any.
#[derive(Resource, Debug, Default, PartialEq, Eq)]
pub struct EditDraft(pub Option<Edit>);

/// Starting, cancelling and dropping edits. No rendering; the composer sends them.
#[derive(Debug, Default, Clone, Copy)]
pub struct EditPlugin;

impl Plugin for EditPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<EditRequested>()
            .add_message::<CancelEdit>()
            .init_resource::<EditDraft>()
            .add_systems(
                Update,
                (
                    escape_cancels.run_if(resource_exists::<ButtonInput<KeyCode>>),
                    (start_edit, cancel_edit, drop_when_out_of_view).chain(),
                )
                    .chain()
                    .after(BridgeSet)
                    .before(FocusSet),
            );
    }
}

/// Escape in the composer drops the draft and stays in the composer.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn escape_cancels(
    mut keys: ResMut<ButtonInput<KeyCode>>,
    focus: Res<UiFocus>,
    draft: Res<EditDraft>,
    mut cancel: MessageWriter<CancelEdit>,
) {
    if draft.0.is_some()
        && focus.stop == FocusStop::Composer
        && keys.clear_just_pressed(KeyCode::Escape)
    {
        cancel.write(CancelEdit);
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]
#[tracing::instrument(name = "edit.start", skip_all)]
fn start_edit(
    mut requests: MessageReader<EditRequested>,
    open: Res<RoomOpenState>,
    thread: Res<ThreadState>,
    view: Res<TimelineView>,
    mut draft: ResMut<EditDraft>,
    mut cancel_reply: MessageWriter<CancelReply>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
    mut composers: Query<(Entity, &mut EditableText), With<ComposerInput>>,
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
        tracing::warn!(event_id = %request.event_id, "edit asked for a message not shown");
        return;
    };
    if !row.editable {
        tracing::warn!(event_id = %request.event_id, "edit asked for a message that cannot be edited");
        return;
    }
    draft.0 = Some(Edit {
        room_id: room.room_id.clone(),
        event_id: request.event_id.clone(),
        label: format!("Editing: {}", preview(&row.body, LABEL_CHARS)),
    });
    cancel_reply.write(CancelReply);
    focus.stop = FocusStop::Composer;
    if let Some((composer, mut text)) = composers.iter_mut().next() {
        text.clear();
        text.editor_mut().set_text(&row.body);
        text.queue_edit(TextEdit::TextEnd(false));
        input.set(composer, FocusCause::Navigated);
    }
}

fn cancel_edit(
    mut cancels: MessageReader<CancelEdit>,
    mut draft: ResMut<EditDraft>,
    mut composers: Query<&mut EditableText, With<ComposerInput>>,
) {
    if cancels.read().count() == 0 || draft.0.is_none() {
        return;
    }
    draft.0 = None;
    for mut text in &mut composers {
        text.clear();
    }
}

/// A reply, another room or a thread each leave the edited message behind. Text the user
/// typed stays in the composer; only the draft goes.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn drop_when_out_of_view(
    mut replies: MessageReader<ReplyRequested>,
    open: Res<RoomOpenState>,
    thread: Res<ThreadState>,
    mut draft: ResMut<EditDraft>,
) {
    let replying = replies.read().count() > 0;
    let Some(edit) = &draft.0 else {
        return;
    };
    let same_room = matches!(&*open, RoomOpenState::Open(room) if room.room_id == edit.room_id);
    if replying || !same_room || thread.open.is_some() {
        draft.0 = None;
    }
}
