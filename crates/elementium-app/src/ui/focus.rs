//! One focus model for the whole interface (T084, FR-005).
//!
//! [`UiFocus`] names the one place keys go: a sign-in field, the room list, the timeline or
//! the composer. Tab and Shift+Tab walk the places that exist right now, Escape returns to
//! the room list, and clicking a text field moves the model to it. The two text-field kinds
//! also need Bevy's own [`InputFocus`], so the model sets it to match. Panels read
//! [`UiFocus`] to decide whether a key is theirs; none of them looks at `InputFocus`.
//!
//! Ctrl+Shift+D asks for the diagnostics to be saved ([`SaveDiagnostics`]).

use bevy::input_focus::{FocusCause, InputFocus};
use bevy::prelude::*;

use crate::client_bridge::{AuthState, BridgeSet, RoomOpenState};
use crate::ui::composer::ComposerInput;
use crate::ui::create_room::CreateRoomField;
use crate::ui::emoji_picker::EmojiSearchField;
use crate::ui::passphrase::PassphraseField;
use crate::ui::recovery::RecoveryInput;
use crate::ui::save_diagnostics::SaveDiagnostics;
use crate::ui::sign_in::SignInField;
use crate::ui::start_dm::StartDmField;

/// A place keys can go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusStop {
    Homeserver,
    Username,
    Password,
    /// The sign-in form's "Sign in" button.
    SignInButton,
    /// The sign-in form's "Sign in with SSO" button.
    SignInSsoButton,
    RoomList,
    Timeline,
    Composer,
    /// The verification panel, while it is open.
    Verification,
    /// The recovery panel, while it is open: its text field has the keyboard.
    Recovery,
    /// The passphrase prompt's passphrase field, while the secret store is shut.
    Passphrase,
    /// The passphrase prompt's repeat field, shown when a new passphrase is chosen.
    PassphraseConfirm,
    /// The passphrase prompt's main button ("Save passphrase" or "Unlock").
    PassphraseSubmit,
    /// The passphrase prompt's "Forget saved sign-in" button.
    PassphraseForget,
    /// The passphrase prompt's "Try again" button, shown when the storage is out of reach.
    PassphraseRetry,
    /// The create-room dialog's name field, while the dialog is open.
    CreateRoomName,
    CreateRoomTopic,
    /// The create-room dialog's private or public switch.
    CreateRoomPrivacy,
    /// The create-room dialog's "Create room" button.
    CreateRoomSubmit,
    CreateRoomCancel,
    /// The invite card's "Accept" button, while an invited room is open.
    InviteAccept,
    InviteDecline,
    /// The start-chat dialog's user id field, while the dialog is open.
    StartDmUserId,
    /// The start-chat dialog's "Start chat" button.
    StartDmSubmit,
    StartDmCancel,
    /// The room switcher, while it is open: arrows pick a room and Enter opens it.
    RoomSwitcher,
    /// The device picker, while it is open: arrows pick a microphone or camera and Enter
    /// switches to it.
    DevicePicker,
    /// The sign-out card, while it is open: Enter signs out and Escape keeps the session.
    SignOut,
    /// The delete card, while it is open: Enter deletes the message and Escape keeps it.
    DeleteConfirm,
    /// The emoji picker's search field, while the picker is open: typing searches, the arrows
    /// move the highlight and Enter reacts with it.
    EmojiPicker,
    /// The call bar's "Follow tab" button, while the bar shows it.
    FollowTab,
    /// The image viewer, while it is open: the arrows step through the pictures, Escape
    /// closes it.
    ImageViewer,
    /// The settings screen, while it is open: it moves the keyboard over its pages itself.
    Settings,
}

impl FocusStop {
    /// Any stop of the sign-in form: a field or a button.
    #[must_use]
    pub const fn is_sign_in(self) -> bool {
        self.is_sign_in_field() || self.is_sign_in_button()
    }

    /// One of the sign-in text fields: Bevy's `InputFocus` sits on it.
    #[must_use]
    pub const fn is_sign_in_field(self) -> bool {
        matches!(self, Self::Homeserver | Self::Username | Self::Password)
    }

    /// One of the sign-in buttons: no text field has the keyboard.
    #[must_use]
    pub const fn is_sign_in_button(self) -> bool {
        matches!(self, Self::SignInButton | Self::SignInSsoButton)
    }

    /// Any stop of the create-room dialog.
    #[must_use]
    pub const fn is_create_room(self) -> bool {
        matches!(
            self,
            Self::CreateRoomName
                | Self::CreateRoomTopic
                | Self::CreateRoomPrivacy
                | Self::CreateRoomSubmit
                | Self::CreateRoomCancel
        )
    }

    /// Any stop of the start-chat dialog.
    #[must_use]
    pub const fn is_start_dm(self) -> bool {
        matches!(
            self,
            Self::StartDmUserId | Self::StartDmSubmit | Self::StartDmCancel
        )
    }

    const fn create_room_field(self) -> Option<CreateRoomField> {
        match self {
            Self::CreateRoomName => Some(CreateRoomField::Name),
            Self::CreateRoomTopic => Some(CreateRoomField::Topic),
            _ => None,
        }
    }

    const fn of_create_room_field(field: CreateRoomField) -> Self {
        match field {
            CreateRoomField::Name => Self::CreateRoomName,
            CreateRoomField::Topic => Self::CreateRoomTopic,
        }
    }

    const fn sign_in_field(self) -> Option<SignInField> {
        match self {
            Self::Homeserver => Some(SignInField::Homeserver),
            Self::Username => Some(SignInField::Username),
            Self::Password => Some(SignInField::Password),
            Self::SignInButton
            | Self::SignInSsoButton
            | Self::RoomList
            | Self::Timeline
            | Self::Composer
            | Self::Verification
            | Self::Recovery
            | Self::Passphrase
            | Self::PassphraseConfirm
            | Self::PassphraseSubmit
            | Self::PassphraseForget
            | Self::PassphraseRetry
            | Self::CreateRoomName
            | Self::CreateRoomTopic
            | Self::CreateRoomPrivacy
            | Self::CreateRoomSubmit
            | Self::CreateRoomCancel
            | Self::InviteAccept
            | Self::InviteDecline
            | Self::StartDmUserId
            | Self::StartDmSubmit
            | Self::StartDmCancel
            | Self::RoomSwitcher
            | Self::DevicePicker
            | Self::SignOut
            | Self::DeleteConfirm
            | Self::EmojiPicker
            | Self::FollowTab
            | Self::ImageViewer
            | Self::Settings => None,
        }
    }

    const fn of_passphrase_field(field: PassphraseField) -> Self {
        match field {
            PassphraseField::Passphrase => Self::Passphrase,
            PassphraseField::Confirm => Self::PassphraseConfirm,
        }
    }

    const fn of_field(field: SignInField) -> Self {
        match field {
            SignInField::Homeserver => Self::Homeserver,
            SignInField::Username => Self::Username,
            SignInField::Password => Self::Password,
        }
    }
}

/// Where keys go now.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiFocus {
    pub stop: FocusStop,
}

impl Default for UiFocus {
    fn default() -> Self {
        Self {
            stop: FocusStop::Homeserver,
        }
    }
}

/// Runs the focus model. Systems that read [`UiFocus`] run after this.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct FocusSet;

/// What the passphrase prompt leaves of the focus model. While the secret store is shut,
/// nothing else may take keys.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum GateStops {
    /// No prompt, or the store is open: the stops are the chat's.
    #[default]
    Open,
    /// The prompt is up but has nothing to type in or press.
    Closed,
    /// The prompt offers only its "Try again" button.
    Retry,
    /// The prompt asks for one passphrase.
    Passphrase,
    /// The prompt asks for a new passphrase twice.
    PassphraseAndConfirm,
}

/// Which of the optional panels are open. An open panel is a stop; a closed one is not.
// Each panel opens and closes on its own; several can be open at once.
#[allow(clippy::struct_excessive_bools)]
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct OpenPanels {
    pub verification: bool,
    pub recovery: bool,
    /// The create-room dialog. While it is open it is the only thing that takes keys.
    pub create_room: bool,
    /// The invite card of an invited room the user has open.
    pub invite: bool,
    /// The start-chat dialog. While it is open it is the only thing that takes keys.
    pub start_dm: bool,
    /// The room switcher. While it is open it is the only thing that takes keys.
    pub room_switcher: bool,
    /// The call's device picker. While it is open it is the only thing that takes keys.
    pub device_picker: bool,
    /// The sign-out card. While it is open it is the only thing that takes keys.
    pub sign_out: bool,
    /// The card asking before a message is deleted. While it is open it is the only thing
    /// that takes keys.
    pub delete_confirm: bool,
    /// The emoji picker. While it is open it is the only thing that takes keys.
    pub emoji_picker: bool,
    /// The image viewer. While it is open it is the only thing that takes keys.
    pub image_viewer: bool,
    /// The settings screen. While it is open it is the only thing that takes keys.
    pub settings: bool,
    /// A call has taken the room list's side of the screen, so Tab and Escape pass it by.
    pub room_list_hidden: bool,
    /// The call bar shows its "Follow tab" button.
    pub follow_tab: bool,
    pub gate: GateStops,
}

/// The stops Tab walks, in order. The timeline and the composer exist once a room is open.
#[must_use]
pub const fn stops(signed_in: bool, room_open: bool) -> &'static [FocusStop] {
    use FocusStop::{
        Composer, Homeserver, Password, RoomList, SignInButton, SignInSsoButton, Timeline, Username,
    };
    match (signed_in, room_open) {
        (false, _) => &[
            Homeserver,
            Username,
            Password,
            SignInButton,
            SignInSsoButton,
        ],
        (true, false) => &[RoomList],
        (true, true) => &[RoomList, Timeline, Composer],
    }
}

/// [`stops`] plus the open panels, which only exist while signed in.
#[must_use]
pub fn stops_with(signed_in: bool, room_open: bool, panels: OpenPanels) -> Vec<FocusStop> {
    match panels.gate {
        GateStops::Open => {}
        GateStops::Closed => return Vec::new(),
        GateStops::Retry => return vec![FocusStop::PassphraseRetry],
        GateStops::Passphrase => {
            return vec![
                FocusStop::Passphrase,
                FocusStop::PassphraseSubmit,
                FocusStop::PassphraseForget,
            ];
        }
        GateStops::PassphraseAndConfirm => {
            return vec![
                FocusStop::Passphrase,
                FocusStop::PassphraseConfirm,
                FocusStop::PassphraseSubmit,
            ];
        }
    }
    if signed_in && panels.create_room {
        return vec![
            FocusStop::CreateRoomName,
            FocusStop::CreateRoomTopic,
            FocusStop::CreateRoomPrivacy,
            FocusStop::CreateRoomSubmit,
            FocusStop::CreateRoomCancel,
        ];
    }
    if signed_in && panels.start_dm {
        return vec![
            FocusStop::StartDmUserId,
            FocusStop::StartDmSubmit,
            FocusStop::StartDmCancel,
        ];
    }
    if signed_in && panels.room_switcher {
        return vec![FocusStop::RoomSwitcher];
    }
    if signed_in && panels.device_picker {
        return vec![FocusStop::DevicePicker];
    }
    if signed_in && panels.sign_out {
        return vec![FocusStop::SignOut];
    }
    if signed_in && panels.delete_confirm {
        return vec![FocusStop::DeleteConfirm];
    }
    if signed_in && panels.emoji_picker {
        return vec![FocusStop::EmojiPicker];
    }
    if signed_in && panels.image_viewer {
        return vec![FocusStop::ImageViewer];
    }
    if signed_in && panels.settings {
        return vec![FocusStop::Settings];
    }
    let mut all = stops(signed_in, room_open).to_vec();
    if panels.room_list_hidden {
        all.retain(|stop| *stop != FocusStop::RoomList);
    }
    if signed_in {
        if panels.invite {
            all.extend([FocusStop::InviteAccept, FocusStop::InviteDecline]);
        }
        if panels.verification {
            all.push(FocusStop::Verification);
        }
        if panels.recovery {
            all.push(FocusStop::Recovery);
        }
        if panels.follow_tab {
            all.push(FocusStop::FollowTab);
        }
    }
    all
}

/// The stop after `current` (or before it, when `backwards`), wrapping around. A `current`
/// that is not a stop now starts at the first (or last) one.
#[must_use]
pub fn step(current: FocusStop, signed_in: bool, room_open: bool, backwards: bool) -> FocusStop {
    step_with(
        current,
        signed_in,
        room_open,
        OpenPanels::default(),
        backwards,
    )
}

/// [`step`] over [`stops_with`].
#[must_use]
pub fn step_with(
    current: FocusStop,
    signed_in: bool,
    room_open: bool,
    panels: OpenPanels,
    backwards: bool,
) -> FocusStop {
    let all = stops_with(signed_in, room_open, panels);
    let last = all.len().saturating_sub(1);
    let index = all.iter().position(|stop| *stop == current);
    let next = match (index, backwards) {
        (None | Some(0), true) => last,
        (None, false) => 0,
        (Some(index), false) if index >= last => 0,
        (Some(index), false) => index.saturating_add(1),
        (Some(index), true) => index.saturating_sub(1),
    };
    all.get(next).copied().unwrap_or(current)
}

/// The stop `current` must give way to when the screen changed under it, or `current`.
#[must_use]
pub fn settle(current: FocusStop, signed_in: bool, room_open: bool) -> FocusStop {
    settle_with(current, signed_in, room_open, OpenPanels::default())
}

/// [`settle`] over [`stops_with`].
#[must_use]
pub fn settle_with(
    current: FocusStop,
    signed_in: bool,
    room_open: bool,
    panels: OpenPanels,
) -> FocusStop {
    let all = stops_with(signed_in, room_open, panels);
    if all.is_empty() || all.contains(&current) {
        current
    } else if signed_in && all.contains(&FocusStop::RoomList) {
        FocusStop::RoomList
    } else {
        all.first().copied().unwrap_or(FocusStop::Homeserver)
    }
}

/// The focus model's systems. No rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct FocusPlugin;

impl Plugin for FocusPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<UiFocus>()
            .init_resource::<OpenPanels>()
            .init_resource::<InputFocus>()
            .add_message::<SaveDiagnostics>()
            .add_systems(
                Update,
                (update_focus.in_set(FocusSet), diagnostics_shortcut)
                    .after(BridgeSet)
                    .run_if(resource_exists::<ButtonInput<KeyCode>>),
            );
    }
}

fn shift(keys: &ButtonInput<KeyCode>) -> bool {
    keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight)
}

fn ctrl(keys: &ButtonInput<KeyCode>) -> bool {
    keys.pressed(KeyCode::ControlLeft) || keys.pressed(KeyCode::ControlRight)
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]
fn update_focus(
    keys: Res<ButtonInput<KeyCode>>,
    auth: Res<AuthState>,
    open: Res<RoomOpenState>,
    panels: Res<OpenPanels>,
    mut ui: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
    fields: Query<(Entity, &SignInField)>,
    composers: Query<Entity, With<ComposerInput>>,
    recovery_inputs: Query<Entity, With<RecoveryInput>>,
    passphrase_inputs: Query<(Entity, &PassphraseField)>,
    create_room_fields: Query<(Entity, &CreateRoomField)>,
    start_dm_fields: Query<Entity, With<StartDmField>>,
    emoji_fields: Query<Entity, With<EmojiSearchField>>,
) {
    let signed_in = matches!(*auth, AuthState::SignedIn(_));
    let room_open = matches!(*open, RoomOpenState::Open(_));
    let tab = keys.just_pressed(KeyCode::Tab);
    let escape = keys.just_pressed(KeyCode::Escape);

    // A click (or auto-focus) put Bevy's focus on a field: follow it. Skipped on a key that
    // moves the model, which decides where focus goes this frame.
    let mut stop = ui.stop;
    let mut moved = false;
    if !tab && !escape && input.is_changed() {
        let clicked = input.get().and_then(|entity| {
            fields
                .get(entity)
                .map(|(_, field)| FocusStop::of_field(*field))
                .ok()
                .or_else(|| {
                    passphrase_inputs
                        .get(entity)
                        .map(|(_, field)| FocusStop::of_passphrase_field(*field))
                        .ok()
                })
                .or_else(|| {
                    create_room_fields
                        .get(entity)
                        .map(|(_, field)| FocusStop::of_create_room_field(*field))
                        .ok()
                })
                .or_else(|| {
                    start_dm_fields
                        .contains(entity)
                        .then_some(FocusStop::StartDmUserId)
                })
                .or_else(|| {
                    emoji_fields
                        .contains(entity)
                        .then_some(FocusStop::EmojiPicker)
                })
                .or_else(|| composers.contains(entity).then_some(FocusStop::Composer))
                .or_else(|| {
                    recovery_inputs
                        .contains(entity)
                        .then_some(FocusStop::Recovery)
                })
        });
        match clicked {
            Some(clicked) => stop = clicked,
            // A click off every field (the composer's padding, a message, the window) clears
            // Bevy's focus; put it back on the model's field so the next key still lands.
            None => moved = true,
        }
    }
    if tab {
        stop = step_with(
            settle_with(stop, signed_in, room_open, *panels),
            signed_in,
            room_open,
            *panels,
            shift(&keys),
        );
        moved = true;
    } else if escape && signed_in {
        stop = FocusStop::RoomList;
        moved = true;
    }
    stop = settle_with(stop, signed_in, room_open, *panels);
    moved |= stop != ui.stop;
    if stop != ui.stop {
        ui.stop = stop;
    }
    if !moved {
        return;
    }
    let target = match stop {
        FocusStop::Composer => composers.iter().next(),
        FocusStop::Recovery => recovery_inputs.iter().next(),
        FocusStop::StartDmUserId => start_dm_fields.iter().next(),
        FocusStop::EmojiPicker => emoji_fields.iter().next(),
        FocusStop::Passphrase | FocusStop::PassphraseConfirm => {
            passphrase_inputs.iter().find_map(|(entity, field)| {
                (FocusStop::of_passphrase_field(*field) == stop).then_some(entity)
            })
        }
        FocusStop::CreateRoomName | FocusStop::CreateRoomTopic => {
            create_room_fields.iter().find_map(|(entity, field)| {
                (stop.create_room_field() == Some(*field)).then_some(entity)
            })
        }
        _ => stop.sign_in_field().and_then(|wanted| {
            fields
                .iter()
                .find_map(|(entity, field)| (*field == wanted).then_some(entity))
        }),
    };
    // Writing only on a real change keeps the click-away re-target above from firing again.
    match target {
        Some(entity) if input.get() != Some(entity) => input.set(entity, FocusCause::Navigated),
        None if input.get().is_some() => input.clear(),
        _ => {}
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn diagnostics_shortcut(keys: Res<ButtonInput<KeyCode>>, mut save: MessageWriter<SaveDiagnostics>) {
    if ctrl(&keys) && shift(&keys) && keys.just_pressed(KeyCode::KeyD) {
        save.write(SaveDiagnostics);
    }
}
