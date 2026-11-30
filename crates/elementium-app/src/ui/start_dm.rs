//! The start-chat dialog: one field for the other person's Matrix user id.
//!
//! Anything can open it with [`OpenStartDmRequested`]; Ctrl+Shift+P does too, and so does the
//! rail's "+" while People is selected. While it is open it holds the keyboard
//! ([`FocusStop::is_start_dm`]): Tab walks the field and the buttons, Enter in the field or on
//! "Start chat" starts the chat, and Escape or "Cancel" closes it. The chat, new or already
//! there, opens and the dialog closes; a refused one leaves the dialog and its text as they
//! were, with the reason.

mod view;

use bevy::input_focus::{FocusCause, InputFocus};
use bevy::prelude::*;
use bevy::text::EditableText;

use crate::client_bridge::{AuthState, StartDmFlow, StartDmRequested};
use crate::ui::focus::{FocusSet, FocusStop, GateStops, OpenPanels, UiFocus};

pub use view::StartDmViewPlugin;

/// Marks the dialog's user id field.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct StartDmField;

/// Ask for the dialog to open. Ignored while signed out, while the passphrase prompt is up, or
/// while the create-room dialog is open.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct OpenStartDmRequested;

/// Ask for the dialog's user id to be sent: the button, or Enter.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct SubmitStartDm;

/// Ask for the dialog to close without starting anything.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct CancelStartDm;

/// What is wrong with the form. Shown under it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum StartDmFormError {
    #[error("Enter the user id of the person to chat with, like @name:example.org.")]
    MissingUserId,
}

/// The dialog's own problem, if any. Server failures are in [`StartDmFlow`].
#[derive(Resource, Debug, Default, Clone, PartialEq, Eq)]
pub struct StartDmForm {
    pub error: Option<StartDmFormError>,
}

/// Check the form and build the request. The homeserver side checks the id's shape.
///
/// # Errors
/// [`StartDmFormError::MissingUserId`] when the field is blank.
pub fn validate(user_id: &str) -> Result<StartDmRequested, StartDmFormError> {
    let user_id = user_id.trim();
    if user_id.is_empty() {
        return Err(StartDmFormError::MissingUserId);
    }
    Ok(StartDmRequested {
        user_id: user_id.to_owned(),
    })
}

/// The dialog's logic. No rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct StartDmPlugin;

impl Plugin for StartDmPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<OpenStartDmRequested>()
            .add_message::<SubmitStartDm>()
            .add_message::<CancelStartDm>()
            .init_resource::<StartDmForm>()
            .add_systems(
                Update,
                (
                    (shortcut_and_escape, open_dialog).chain().before(FocusSet),
                    (handle_keys, submit, cancel, close_when_started)
                        .chain()
                        .after(FocusSet),
                ),
            );
    }
}

fn clear_fields(fields: &mut Query<(Entity, &mut EditableText), With<StartDmField>>) {
    for (_, mut input) in fields.iter_mut() {
        input.clear();
    }
}

fn close(
    panels: &mut OpenPanels,
    focus: &mut UiFocus,
    input: &mut InputFocus,
    form: &mut StartDmForm,
    fields: &mut Query<(Entity, &mut EditableText), With<StartDmField>>,
) {
    panels.start_dm = false;
    *form = StartDmForm::default();
    clear_fields(fields);
    if focus.stop.is_start_dm() {
        focus.stop = FocusStop::RoomList;
        input.clear();
    }
}

/// Ctrl+Shift+P opens or closes the dialog; Escape closes it. Runs before the focus model so
/// Escape's move to the room list lands on a screen without the dialog.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn shortcut_and_escape(
    keys: Option<Res<ButtonInput<KeyCode>>>,
    panels: Res<OpenPanels>,
    mut open: MessageWriter<OpenStartDmRequested>,
    mut cancel: MessageWriter<CancelStartDm>,
) {
    let Some(keys) = keys else {
        return;
    };
    let ctrl = keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]);
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let toggle = ctrl && shift && keys.just_pressed(KeyCode::KeyP);
    if panels.start_dm && (toggle || keys.just_pressed(KeyCode::Escape)) {
        cancel.write(CancelStartDm);
    } else if toggle {
        open.write(OpenStartDmRequested);
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]
fn open_dialog(
    mut requests: MessageReader<OpenStartDmRequested>,
    auth: Res<AuthState>,
    mut panels: ResMut<OpenPanels>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
    mut form: ResMut<StartDmForm>,
    mut flow: ResMut<StartDmFlow>,
    mut fields: Query<(Entity, &mut EditableText), With<StartDmField>>,
) {
    if requests.read().count() == 0
        || panels.start_dm
        || panels.create_room
        || panels.device_picker
        || panels.sign_out
        || panels.delete_confirm
        || panels.image_viewer
        || panels.emoji_picker
    {
        return;
    }
    if !matches!(*auth, AuthState::SignedIn(_)) || panels.gate != GateStops::Open {
        return;
    }
    panels.start_dm = true;
    *form = StartDmForm::default();
    if !flow.busy {
        flow.error = None;
        flow.started = None;
    }
    clear_fields(&mut fields);
    focus.stop = FocusStop::StartDmUserId;
    match fields.iter().next() {
        Some((entity, _)) => input.set(entity, FocusCause::Navigated),
        None => input.clear(),
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn handle_keys(
    keys: Option<Res<ButtonInput<KeyCode>>>,
    focus: Res<UiFocus>,
    mut submit: MessageWriter<SubmitStartDm>,
    mut cancel: MessageWriter<CancelStartDm>,
) {
    let Some(keys) = keys else {
        return;
    };
    let enter = keys.just_pressed(KeyCode::Enter);
    let press = enter || keys.just_pressed(KeyCode::Space);
    match focus.stop {
        FocusStop::StartDmUserId if enter => {
            submit.write(SubmitStartDm);
        }
        FocusStop::StartDmSubmit if press => {
            submit.write(SubmitStartDm);
        }
        FocusStop::StartDmCancel if press => {
            cancel.write(CancelStartDm);
        }
        _ => {}
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "start_dm.submit", skip_all)]
fn submit(
    mut submits: MessageReader<SubmitStartDm>,
    panels: Res<OpenPanels>,
    flow: Res<StartDmFlow>,
    mut form: ResMut<StartDmForm>,
    fields: Query<(Entity, &mut EditableText), With<StartDmField>>,
    mut requests: MessageWriter<StartDmRequested>,
) {
    if submits.read().count() == 0 || !panels.start_dm || flow.busy {
        return;
    }
    let user_id = fields
        .iter()
        .next()
        .map(|(_, input)| input.value().to_string())
        .unwrap_or_default();
    match validate(&user_id) {
        Ok(request) => {
            form.error = None;
            requests.write(request);
        }
        Err(error) => form.error = Some(error),
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn cancel(
    mut cancels: MessageReader<CancelStartDm>,
    mut panels: ResMut<OpenPanels>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
    mut form: ResMut<StartDmForm>,
    mut fields: Query<(Entity, &mut EditableText), With<StartDmField>>,
) {
    if cancels.read().count() == 0 || !panels.start_dm {
        return;
    }
    close(&mut panels, &mut focus, &mut input, &mut form, &mut fields);
}

/// The bridge opens the chat once it is started; the dialog's work is done.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn close_when_started(
    flow: Res<StartDmFlow>,
    mut panels: ResMut<OpenPanels>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
    mut form: ResMut<StartDmForm>,
    mut fields: Query<(Entity, &mut EditableText), With<StartDmField>>,
) {
    if !panels.start_dm || !flow.is_changed() || flow.started.is_none() {
        return;
    }
    close(&mut panels, &mut focus, &mut input, &mut form, &mut fields);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_trims_and_needs_a_user_id() {
        assert_eq!(validate("   "), Err(StartDmFormError::MissingUserId));
        assert_eq!(
            validate(" @friend:example.org "),
            Ok(StartDmRequested {
                user_id: "@friend:example.org".into(),
            })
        );
    }
}
