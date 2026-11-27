//! The in-call control bar: mic, camera, screen share and leave.
//!
//! [`view_model`] turns [`CallStatus`] and [`ControlsStatus`] into the buttons the bar shows,
//! with no Bevy rendering in it, so tests read what the user would read. Every button's state
//! comes from the controls' own status, never from a local guess: a press asks for the opposite
//! of what the status says and the next status shows whether it happened.
//!
//! Decided overnight, review: the bar is driven from the keyboard, as the other panels are
//! (pointing at a quad is not wired up). Ctrl+Shift+M mutes, Ctrl+Shift+C is the camera,
//! Ctrl+Shift+S the screen share and Ctrl+Shift+L leaves. They work whatever has the focus, so a
//! user typing a message can still mute.
//!
//! Decided overnight, review: with a room open and no call, the bar slot shows a join hint and
//! Ctrl+Shift+J sends [`CallJoinRequested`] for that room. It is offered only while the call is
//! `Idle`; whether the room already has a call going is not known to the UI yet.
//!
//! [`CallBarPlugin`] also copies the controls' share indicator into [`ShareIndicatorState`], and
//! keeps a failed share start in [`CallBarNotice`] for [`NOTICE_FOR`].

mod view;

use std::time::Duration;

use bevy::prelude::*;

use crate::call::controls::{CallControlRequest, ControlsStatus};
use crate::call::state::CallState;
use crate::call::{CallJoinRequested, CallStatus};
use crate::client_bridge::RoomOpenState;
use crate::share::indicator::ShareIndicatorState;

pub use view::CallBarViewPlugin;

/// How long a refused or cancelled share start stays on screen. Decided overnight, review: long
/// enough to read one sentence, short enough not to outlive the next try.
pub const NOTICE_FOR: Duration = Duration::from_secs(6);

/// One button of the bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallBarAction {
    Microphone,
    Camera,
    Share,
    Leave,
}

impl CallBarAction {
    pub const ALL: [Self; 4] = [Self::Microphone, Self::Camera, Self::Share, Self::Leave];

    /// The letter after Ctrl+Shift.
    #[must_use]
    pub const fn key(self) -> KeyCode {
        match self {
            Self::Microphone => KeyCode::KeyM,
            Self::Camera => KeyCode::KeyC,
            Self::Share => KeyCode::KeyS,
            Self::Leave => KeyCode::KeyL,
        }
    }

    #[must_use]
    pub const fn shortcut(self) -> &'static str {
        match self {
            Self::Microphone => "Ctrl+Shift+M",
            Self::Camera => "Ctrl+Shift+C",
            Self::Share => "Ctrl+Shift+S",
            Self::Leave => "Ctrl+Shift+L",
        }
    }

    /// The state this button shows, from what the controls report.
    #[must_use]
    pub const fn label(self, controls: &ControlsStatus) -> &'static str {
        match self {
            Self::Microphone if controls.microphone_live => "Mic on",
            Self::Microphone => "Mic off",
            Self::Camera if controls.camera_live => "Camera on",
            Self::Camera => "Camera off",
            Self::Share if controls.screen_live => "Sharing",
            Self::Share => "Share screen",
            Self::Leave => "Leave",
        }
    }

    /// Whether the thing is on. Leave is never lit.
    #[must_use]
    pub const fn active(self, controls: &ControlsStatus) -> bool {
        match self {
            Self::Microphone => controls.microphone_live,
            Self::Camera => controls.camera_live,
            Self::Share => controls.screen_live,
            Self::Leave => false,
        }
    }

    /// What a press asks for: the opposite of what `controls` says is happening.
    #[must_use]
    pub const fn request(self, controls: &ControlsStatus) -> CallControlRequest {
        match self {
            Self::Microphone => CallControlRequest::SetMuted(controls.microphone_live),
            Self::Camera => CallControlRequest::SetCameraOn(!controls.camera_live),
            Self::Share if controls.screen_live => CallControlRequest::StopScreenShare,
            Self::Share => CallControlRequest::StartScreenShare,
            Self::Leave => CallControlRequest::Leave,
        }
    }
}

/// A button as drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ButtonView {
    pub action: CallBarAction,
    pub label: &'static str,
    pub active: bool,
}

/// What the bar shows: its buttons, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallBarView {
    pub buttons: Vec<ButtonView>,
}

/// The bar for the call as it stands, or `None` when there is no call to control. While the call
/// is joining or has failed only Leave is offered: the other controls have nothing to act on.
#[must_use]
pub fn view_model(call: &CallStatus, controls: &ControlsStatus) -> Option<CallBarView> {
    let actions: &[CallBarAction] = match call.state {
        CallState::Idle | CallState::Leaving(_) => return None,
        CallState::Joining(_) | CallState::Failed(_) => &[CallBarAction::Leave],
        CallState::Connected | CallState::Reconnecting { .. } => &CallBarAction::ALL,
    };
    Some(CallBarView {
        buttons: actions
            .iter()
            .map(|&action| ButtonView {
                action,
                label: action.label(controls),
                active: action.active(controls),
            })
            .collect(),
    })
}

/// What the bar slot says when a room is open and there is no call to control.
pub const JOIN_HINT: &str = "Join call (Ctrl+Shift+J)";

/// The letter after Ctrl+Shift that joins the open room's call.
pub const JOIN_KEY: KeyCode = KeyCode::KeyJ;

/// The room a join would go to: the open room, while no call is held.
#[must_use]
pub const fn joinable_room<'a>(call: &CallStatus, room: &'a RoomOpenState) -> Option<&'a str> {
    match (&call.state, room) {
        (CallState::Idle, RoomOpenState::Open(opened)) => Some(opened.room_id.as_str()),
        _ => None,
    }
}

/// The join hint, shown in place of the bar while [`joinable_room`] has a room.
#[must_use]
pub fn join_hint(call: &CallStatus, room: &RoomOpenState) -> Option<&'static str> {
    joinable_room(call, room).map(|_| JOIN_HINT)
}

/// A failed share start, shown for a moment.
#[derive(Resource, Debug, Default)]
pub struct CallBarNotice {
    text: Option<String>,
    remaining: Duration,
}

impl CallBarNotice {
    #[must_use]
    pub fn text(&self) -> Option<&str> {
        self.text.as_deref()
    }
}

/// The bar's logic: shortcuts, the indicator copy and the notice. No rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct CallBarPlugin;

impl Plugin for CallBarPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<CallControlRequest>()
            .add_message::<CallJoinRequested>()
            .init_resource::<RoomOpenState>()
            .init_resource::<CallStatus>()
            .init_resource::<ControlsStatus>()
            .init_resource::<ShareIndicatorState>()
            .init_resource::<CallBarNotice>()
            .add_systems(
                Update,
                (
                    shortcuts.run_if(resource_exists::<ButtonInput<KeyCode>>),
                    join_shortcut.run_if(resource_exists::<ButtonInput<KeyCode>>),
                    sync_indicator,
                    update_notice,
                ),
            );
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn shortcuts(
    keys: Res<ButtonInput<KeyCode>>,
    call: Res<CallStatus>,
    controls: Res<ControlsStatus>,
    mut requests: MessageWriter<CallControlRequest>,
) {
    let held = |left, right| keys.pressed(left) || keys.pressed(right);
    if !(held(KeyCode::ControlLeft, KeyCode::ControlRight)
        && held(KeyCode::ShiftLeft, KeyCode::ShiftRight))
    {
        return;
    }
    let Some(view) = view_model(&call, &controls) else {
        return;
    };
    for button in &view.buttons {
        if keys.just_pressed(button.action.key()) {
            requests.write(button.action.request(&controls));
        }
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn join_shortcut(
    keys: Res<ButtonInput<KeyCode>>,
    call: Res<CallStatus>,
    room: Res<RoomOpenState>,
    mut joins: MessageWriter<CallJoinRequested>,
) {
    let held = |left, right| keys.pressed(left) || keys.pressed(right);
    if !(held(KeyCode::ControlLeft, KeyCode::ControlRight)
        && held(KeyCode::ShiftLeft, KeyCode::ShiftRight)
        && keys.just_pressed(JOIN_KEY))
    {
        return;
    }
    if let Some(room_id) = joinable_room(&call, &room) {
        joins.write(CallJoinRequested {
            room_id: room_id.to_owned(),
        });
    }
}

/// Puts the share the controls report on the indicator the UI draws, and takes it down when the
/// share ends.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn sync_indicator(controls: Res<ControlsStatus>, mut state: ResMut<ShareIndicatorState>) {
    if !controls.is_changed() || state.current() == controls.screen_indicator.as_ref() {
        return;
    }
    match &controls.screen_indicator {
        Some(indicator) => state.show(indicator.clone()),
        None => state.clear(),
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn update_notice(
    controls: Res<ControlsStatus>,
    time: Res<Time>,
    mut notice: ResMut<CallBarNotice>,
    mut seen: Local<Option<String>>,
) {
    if controls.is_changed() && *seen != controls.screen_error {
        seen.clone_from(&controls.screen_error);
        notice.text.clone_from(&controls.screen_error);
        notice.remaining = NOTICE_FOR;
        return;
    }
    if notice.text.is_none() {
        return;
    }
    notice.remaining = notice.remaining.saturating_sub(time.delta());
    if notice.remaining.is_zero() {
        notice.text = None;
    }
}
