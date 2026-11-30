//! The create-room dialog: a name, an optional topic, and private or public.
//!
//! Anything can open it with [`OpenCreateRoomRequested`]; Ctrl+Shift+N does too. While it is
//! open it holds the keyboard ([`FocusStop::is_create_room`]): Tab walks its fields and
//! buttons, Enter in a field or on "Create room" creates the room, Space or the arrows on the
//! privacy switch flip it, and Escape or "Cancel" closes it. A created room opens and the
//! dialog closes; a refused one leaves the dialog and its text as they were, with the reason.

mod view;

use bevy::input_focus::{FocusCause, InputFocus};
use bevy::prelude::*;
use bevy::text::EditableText;
use elementium_client::{NewRoom, RoomPrivacy};

use crate::client_bridge::{AuthState, CreateRoomFlow, CreateRoomRequested};
use crate::ui::focus::{FocusSet, FocusStop, GateStops, OpenPanels, UiFocus};

pub use view::CreateRoomViewPlugin;

/// Which of the dialog's text fields an `EditableText` is.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreateRoomField {
    Name,
    Topic,
}

/// Ask for the dialog to open. Ignored while signed out or while the passphrase prompt is up.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct OpenCreateRoomRequested;

/// Ask for the dialog's form to be sent: the button, or Enter.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct SubmitCreateRoom;

/// Ask for the dialog to close without creating anything.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct CancelCreateRoom;

/// What is wrong with the form. Shown under it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CreateRoomFormError {
    #[error("Give the room a name.")]
    MissingName,
}

/// The dialog's own state: the privacy switch and the form's problem, if any. Server
/// failures are in [`CreateRoomFlow`].
#[derive(Resource, Debug, Default, Clone, PartialEq, Eq)]
pub struct CreateRoomForm {
    pub privacy: RoomPrivacy,
    pub error: Option<CreateRoomFormError>,
}

/// Check the form and build the request.
///
/// # Errors
/// [`CreateRoomFormError::MissingName`] when the name is blank.
pub fn validate(
    name: &str,
    topic: &str,
    privacy: RoomPrivacy,
) -> Result<NewRoom, CreateRoomFormError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(CreateRoomFormError::MissingName);
    }
    Ok(NewRoom {
        name: name.to_owned(),
        topic: topic.trim().to_owned(),
        privacy,
        invite: Vec::new(),
    })
}

/// The privacy switch's other setting.
#[must_use]
pub const fn flipped(privacy: RoomPrivacy) -> RoomPrivacy {
    match privacy {
        RoomPrivacy::Private => RoomPrivacy::Public,
        RoomPrivacy::Public => RoomPrivacy::Private,
    }
}

/// The dialog's logic. No rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct CreateRoomPlugin;

impl Plugin for CreateRoomPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<OpenCreateRoomRequested>()
            .add_message::<SubmitCreateRoom>()
            .add_message::<CancelCreateRoom>()
            .init_resource::<CreateRoomForm>()
            .add_systems(
                Update,
                (
                    (shortcut_and_escape, open_dialog).chain().before(FocusSet),
                    (handle_keys, submit, cancel, close_when_created)
                        .chain()
                        .after(FocusSet),
                ),
            );
    }
}

fn clear_fields(fields: &mut Query<(Entity, &CreateRoomField, &mut EditableText)>) {
    for (_, _, mut input) in fields.iter_mut() {
        input.clear();
    }
}

fn close(
    panels: &mut OpenPanels,
    focus: &mut UiFocus,
    input: &mut InputFocus,
    form: &mut CreateRoomForm,
    fields: &mut Query<(Entity, &CreateRoomField, &mut EditableText)>,
) {
    panels.create_room = false;
    *form = CreateRoomForm::default();
    clear_fields(fields);
    if focus.stop.is_create_room() {
        focus.stop = FocusStop::RoomList;
        input.clear();
    }
}

/// Ctrl+Shift+N opens or closes the dialog; Escape closes it. Runs before the focus model so
/// Escape's move to the room list lands on a screen without the dialog.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn shortcut_and_escape(
    keys: Option<Res<ButtonInput<KeyCode>>>,
    panels: Res<OpenPanels>,
    mut open: MessageWriter<OpenCreateRoomRequested>,
    mut cancel: MessageWriter<CancelCreateRoom>,
) {
    let Some(keys) = keys else {
        return;
    };
    let ctrl = keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]);
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let toggle = ctrl && shift && keys.just_pressed(KeyCode::KeyN);
    if panels.create_room && (toggle || keys.just_pressed(KeyCode::Escape)) {
        cancel.write(CancelCreateRoom);
    } else if toggle {
        open.write(OpenCreateRoomRequested);
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]
fn open_dialog(
    mut requests: MessageReader<OpenCreateRoomRequested>,
    auth: Res<AuthState>,
    mut panels: ResMut<OpenPanels>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
    mut form: ResMut<CreateRoomForm>,
    mut flow: ResMut<CreateRoomFlow>,
    mut fields: Query<(Entity, &CreateRoomField, &mut EditableText)>,
) {
    if requests.read().count() == 0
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
    if !matches!(*auth, AuthState::SignedIn(_)) || panels.gate != GateStops::Open {
        return;
    }
    panels.create_room = true;
    *form = CreateRoomForm::default();
    if !flow.busy {
        flow.error = None;
        flow.created = None;
    }
    clear_fields(&mut fields);
    focus.stop = FocusStop::CreateRoomName;
    match fields
        .iter()
        .find_map(|(entity, field, _)| (*field == CreateRoomField::Name).then_some(entity))
    {
        Some(entity) => input.set(entity, FocusCause::Navigated),
        None => input.clear(),
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn handle_keys(
    keys: Option<Res<ButtonInput<KeyCode>>>,
    focus: Res<UiFocus>,
    mut form: ResMut<CreateRoomForm>,
    mut submit: MessageWriter<SubmitCreateRoom>,
    mut cancel: MessageWriter<CancelCreateRoom>,
) {
    let Some(keys) = keys else {
        return;
    };
    let enter = keys.just_pressed(KeyCode::Enter);
    let press = enter || keys.just_pressed(KeyCode::Space);
    match focus.stop {
        FocusStop::CreateRoomName | FocusStop::CreateRoomTopic if enter => {
            submit.write(SubmitCreateRoom);
        }
        FocusStop::CreateRoomSubmit if press => {
            submit.write(SubmitCreateRoom);
        }
        FocusStop::CreateRoomCancel if press => {
            cancel.write(CancelCreateRoom);
        }
        FocusStop::CreateRoomPrivacy
            if press || keys.any_just_pressed([KeyCode::ArrowLeft, KeyCode::ArrowRight]) =>
        {
            form.privacy = flipped(form.privacy);
        }
        _ => {}
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "create_room.submit", skip_all)]
fn submit(
    mut submits: MessageReader<SubmitCreateRoom>,
    panels: Res<OpenPanels>,
    flow: Res<CreateRoomFlow>,
    mut form: ResMut<CreateRoomForm>,
    fields: Query<(Entity, &CreateRoomField, &mut EditableText)>,
    mut requests: MessageWriter<CreateRoomRequested>,
) {
    if submits.read().count() == 0 || !panels.create_room || flow.busy {
        return;
    }
    let mut name = String::new();
    let mut topic = String::new();
    for (_, field, input) in &fields {
        match field {
            CreateRoomField::Name => name = input.value().to_string(),
            CreateRoomField::Topic => topic = input.value().to_string(),
        }
    }
    match validate(&name, &topic, form.privacy) {
        Ok(room) => {
            form.error = None;
            requests.write(CreateRoomRequested(room));
        }
        Err(error) => form.error = Some(error),
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn cancel(
    mut cancels: MessageReader<CancelCreateRoom>,
    mut panels: ResMut<OpenPanels>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
    mut form: ResMut<CreateRoomForm>,
    mut fields: Query<(Entity, &CreateRoomField, &mut EditableText)>,
) {
    if cancels.read().count() == 0 || !panels.create_room {
        return;
    }
    close(&mut panels, &mut focus, &mut input, &mut form, &mut fields);
}

/// A created room is opened by the bridge; the dialog's work is done.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn close_when_created(
    flow: Res<CreateRoomFlow>,
    mut panels: ResMut<OpenPanels>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
    mut form: ResMut<CreateRoomForm>,
    mut fields: Query<(Entity, &CreateRoomField, &mut EditableText)>,
) {
    if !panels.create_room || !flow.is_changed() || flow.created.is_none() {
        return;
    }
    close(&mut panels, &mut focus, &mut input, &mut form, &mut fields);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_trims_and_needs_a_name() {
        assert_eq!(
            validate("  ", "topic", RoomPrivacy::Private),
            Err(CreateRoomFormError::MissingName)
        );
        assert_eq!(
            validate(" Plans ", " Next ", RoomPrivacy::Public),
            Ok(NewRoom {
                name: "Plans".into(),
                topic: "Next".into(),
                privacy: RoomPrivacy::Public,
                invite: Vec::new(),
            })
        );
    }

    #[test]
    fn flipping_twice_is_where_it_started() {
        assert_eq!(flipped(RoomPrivacy::Private), RoomPrivacy::Public);
        assert_eq!(flipped(flipped(RoomPrivacy::Private)), RoomPrivacy::Private);
    }
}
