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
use crate::ui::save_diagnostics::SaveDiagnostics;
use crate::ui::sign_in::SignInField;

/// A place keys can go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusStop {
    Homeserver,
    Username,
    Password,
    RoomList,
    Timeline,
    Composer,
}

impl FocusStop {
    /// One of the sign-in fields.
    #[must_use]
    pub const fn is_sign_in(self) -> bool {
        matches!(self, Self::Homeserver | Self::Username | Self::Password)
    }

    const fn sign_in_field(self) -> Option<SignInField> {
        match self {
            Self::Homeserver => Some(SignInField::Homeserver),
            Self::Username => Some(SignInField::Username),
            Self::Password => Some(SignInField::Password),
            Self::RoomList | Self::Timeline | Self::Composer => None,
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

/// The stops Tab walks, in order. The timeline and the composer exist once a room is open.
#[must_use]
pub const fn stops(signed_in: bool, room_open: bool) -> &'static [FocusStop] {
    use FocusStop::{Composer, Homeserver, Password, RoomList, Timeline, Username};
    match (signed_in, room_open) {
        (false, _) => &[Homeserver, Username, Password],
        (true, false) => &[RoomList],
        (true, true) => &[RoomList, Timeline, Composer],
    }
}

/// The stop after `current` (or before it, when `backwards`), wrapping around. A `current`
/// that is not a stop now starts at the first (or last) one.
#[must_use]
pub fn step(current: FocusStop, signed_in: bool, room_open: bool, backwards: bool) -> FocusStop {
    let all = stops(signed_in, room_open);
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
    if stops(signed_in, room_open).contains(&current) {
        current
    } else if signed_in {
        FocusStop::RoomList
    } else {
        FocusStop::Homeserver
    }
}

/// The focus model's systems. No rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct FocusPlugin;

impl Plugin for FocusPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<UiFocus>()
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
#[allow(clippy::needless_pass_by_value)]
fn update_focus(
    keys: Res<ButtonInput<KeyCode>>,
    auth: Res<AuthState>,
    open: Res<RoomOpenState>,
    mut ui: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
    fields: Query<(Entity, &SignInField)>,
    composers: Query<Entity, With<ComposerInput>>,
) {
    let signed_in = matches!(*auth, AuthState::SignedIn(_));
    let room_open = matches!(*open, RoomOpenState::Open(_));
    let tab = keys.just_pressed(KeyCode::Tab);
    let escape = keys.just_pressed(KeyCode::Escape);

    // A click (or auto-focus) put Bevy's focus on a field: follow it. Skipped on a key that
    // moves the model, which decides where focus goes this frame.
    let mut stop = ui.stop;
    if !tab && !escape && input.is_changed() {
        let clicked = input.get().and_then(|entity| {
            fields
                .get(entity)
                .map(|(_, field)| FocusStop::of_field(*field))
                .ok()
                .or_else(|| composers.contains(entity).then_some(FocusStop::Composer))
        });
        if let Some(clicked) = clicked {
            stop = clicked;
        }
    }
    let mut moved = false;
    if tab {
        stop = step(
            settle(stop, signed_in, room_open),
            signed_in,
            room_open,
            shift(&keys),
        );
        moved = true;
    } else if escape && signed_in {
        stop = FocusStop::RoomList;
        moved = true;
    }
    stop = settle(stop, signed_in, room_open);
    moved |= stop != ui.stop;
    if stop != ui.stop {
        ui.stop = stop;
    }
    if !moved {
        return;
    }
    let target = match stop {
        FocusStop::Composer => composers.iter().next(),
        _ => stop.sign_in_field().and_then(|wanted| {
            fields
                .iter()
                .find_map(|(entity, field)| (*field == wanted).then_some(entity))
        }),
    };
    match target {
        Some(entity) => input.set(entity, FocusCause::Navigated),
        None => input.clear(),
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn diagnostics_shortcut(keys: Res<ButtonInput<KeyCode>>, mut save: MessageWriter<SaveDiagnostics>) {
    if ctrl(&keys) && shift(&keys) && keys.just_pressed(KeyCode::KeyD) {
        save.write(SaveDiagnostics);
    }
}
