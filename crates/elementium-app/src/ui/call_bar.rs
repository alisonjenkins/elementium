//! The in-call control bar: mic, camera, screen share, the share's audio, following the playing
//! tab and leave.
//!
//! [`view_model`] turns [`CallStatus`] and [`ControlsStatus`] into the buttons the bar shows,
//! with no Bevy rendering in it, so tests read what the user would read. Every button's state
//! comes from the controls' own status, never from a local guess: a press asks for the opposite
//! of what the status says and the next status shows whether it happened.
//!
//! Each button has a [`Shortcut`] in the [`Keymap`]: by default Ctrl+Shift+M mutes, Ctrl+Shift+O
//! is the camera, Ctrl+Shift+E the screen share, Ctrl+Shift+A the share's audio and
//! Ctrl+Shift+H leaves (see below). They work whatever has the focus, so a user typing a
//! message can still mute. A mouse click on a button does the same through [`press_request`],
//! the one function both paths call; see [`CallBarClick`] for how a click reaches the bar.
//!
//! Decided overnight, review: the audio button shows only while a share runs and the controls
//! offer more than "no audio". Each press moves the share to the next entry of
//! `screen_audio_choices`, wrapping, so "no audio" is always one step away. The button says only
//! on or off; the indicator line names what is captured.
//!
//! Decided, review: the "Follow tab" button shows only while the share carries one
//! application's audio, as following only moves between that application's streams.
//! Ctrl+Shift+F toggles it, and while it shows it is a Tab stop that Enter or Space toggles.
//! It is off until turned on and stays as set until the app closes.
//!
//! Decided overnight, review: with a room open and no call, the bar slot shows a join hint and
//! the call shortcut (Ctrl+Shift+H, Slack's huddle key) sends [`CallJoinRequested`] for that room. It is offered only while the call is
//! `Idle`. The hint also says whether the room already has a call going and how many people are
//! in it, from [`CallPresence`]. Clicking the hint joins through [`join_request`], the same gate
//! the shortcut uses.
//!
//! While a call is held and another room is open, the call shortcut and the room header's
//! "Back to call" button open the call's room again through [`back_to_call_request`]. With the
//! call's own room open, or no room, the same shortcut leaves ([`call_shortcut_request`]). The call
//! itself never follows the open room: it stays in its own room until it is left.
//!
//! [`CallBarPlugin`] also copies the controls' share indicator into [`ShareIndicatorState`], and
//! keeps a failed share start in [`CallBarNotice`] for [`NOTICE_FOR`].

mod fade;
mod view;

use std::time::Duration;

use bevy::prelude::*;

use crate::call::controls::{CallControlRequest, ControlsStatus};
use crate::call::members::CallMembers;
use crate::call::presence::{CallPresence, hint_text};
use crate::call::state::CallState;
use crate::call::{CallJoinRequested, CallStatus};
use crate::client_bridge::{OpenRoomRequested, RoomOpenState};
use crate::share::audio::scope_shown;
use crate::share::indicator::{AudioIndicator, ShareIndicatorState, VideoIndicator};
use crate::ui::focus::{FocusSet, FocusStop, OpenPanels, UiFocus};
use crate::ui::keymap::{Keymap, Shortcut};
use elementium_platform::AudioScope;

pub use view::CallBarViewPlugin;

/// How long a refused or cancelled share start stays on screen. Decided overnight, review: long
/// enough to read one sentence, short enough not to outlive the next try.
pub const NOTICE_FOR: Duration = Duration::from_secs(6);

/// The picture on a button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CallIcon {
    Mic,
    MicOff,
    Video,
    VideoOff,
    ScreenShare,
    /// Stop the share this device is sending.
    StopShare,
    /// Share what another app streams (OBS).
    Cast,
    Volume,
    VolumeOff,
    FollowTab,
    Leave,
}

/// How a button is coloured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonTone {
    /// Nothing to draw the eye: a device that is on, or a control at rest.
    Plain,
    /// A microphone or camera that is off, so it reads as off at a glance.
    Off,
    /// Something being sent that the user started, such as a share.
    Lit,
    /// Leave.
    Danger,
}

/// One button of the bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallBarAction {
    Microphone,
    Camera,
    Share,
    /// Share what OBS streams (spec 012). Offered only when the call can take it.
    ShareObs,
    ShareAudio,
    /// "Follow active tab": the share's audio moves to the stream that is playing.
    FollowTab,
    Leave,
}

impl CallBarAction {
    pub const ALL: [Self; 7] = [
        Self::Microphone,
        Self::Camera,
        Self::Share,
        Self::ShareObs,
        Self::ShareAudio,
        Self::FollowTab,
        Self::Leave,
    ];

    /// The keymap entry that presses it. Leave shares the call shortcut with joining.
    #[must_use]
    pub const fn shortcut(self) -> Shortcut {
        match self {
            Self::Microphone => Shortcut::ToggleMicrophone,
            Self::Camera => Shortcut::ToggleCamera,
            Self::Share => Shortcut::ToggleScreenShare,
            Self::ShareObs => Shortcut::ToggleObsShare,
            Self::ShareAudio => Shortcut::ToggleShareAudio,
            Self::FollowTab => Shortcut::FollowActiveTab,
            Self::Leave => Shortcut::JoinOrLeaveCall,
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
            Self::ShareObs if controls.stream_waiting => "Waiting for OBS",
            Self::ShareObs if controls.stream_transcoded => "OBS, re-encoding",
            Self::ShareObs if sharing_stream(controls) => "Sharing OBS",
            Self::ShareObs => "Share OBS",
            Self::ShareAudio if share_audio_on(controls) => "Audio on",
            Self::ShareAudio => "Audio off",
            Self::FollowTab if controls.follow_active_tab => "Following tab",
            Self::FollowTab => "Follow tab",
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
            Self::ShareObs => sharing_stream(controls),
            Self::ShareAudio => share_audio_on(controls),
            Self::FollowTab => controls.follow_active_tab,
            Self::Leave => false,
        }
    }

    /// The picture this button shows, from what the controls report.
    #[must_use]
    pub const fn icon(self, controls: &ControlsStatus) -> CallIcon {
        match self {
            Self::Microphone if controls.microphone_live => CallIcon::Mic,
            Self::Microphone => CallIcon::MicOff,
            Self::Camera if controls.camera_live => CallIcon::Video,
            Self::Camera => CallIcon::VideoOff,
            Self::Share if controls.screen_live => CallIcon::StopShare,
            Self::Share => CallIcon::ScreenShare,
            Self::ShareObs if sharing_stream(controls) => CallIcon::StopShare,
            Self::ShareObs => CallIcon::Cast,
            Self::ShareAudio if share_audio_on(controls) => CallIcon::Volume,
            Self::ShareAudio => CallIcon::VolumeOff,
            Self::FollowTab => CallIcon::FollowTab,
            Self::Leave => CallIcon::Leave,
        }
    }

    /// How this button is coloured, from what the controls report.
    #[must_use]
    pub const fn tone(self, controls: &ControlsStatus) -> ButtonTone {
        match self {
            Self::Leave => ButtonTone::Danger,
            Self::Microphone | Self::Camera if !self.active(controls) => ButtonTone::Off,
            Self::Microphone | Self::Camera => ButtonTone::Plain,
            _ if self.active(controls) => ButtonTone::Lit,
            _ => ButtonTone::Plain,
        }
    }

    /// What a press asks for: the opposite of what `controls` says is happening, or for the
    /// audio button the choice after the one the share carries now.
    #[must_use]
    pub fn request(self, controls: &ControlsStatus) -> CallControlRequest {
        match self {
            Self::Microphone => CallControlRequest::SetMuted(controls.microphone_live),
            Self::Camera => CallControlRequest::SetCameraOn(!controls.camera_live),
            Self::Share if controls.screen_live => CallControlRequest::StopScreenShare,
            Self::Share => CallControlRequest::StartScreenShare,
            Self::ShareObs if sharing_stream(controls) => CallControlRequest::StopScreenShare,
            Self::ShareObs => CallControlRequest::StartStreamShare,
            Self::ShareAudio => CallControlRequest::SetShareAudio(next_share_audio(controls)),
            Self::FollowTab => CallControlRequest::SetFollowActiveTab(!controls.follow_active_tab),
            Self::Leave => CallControlRequest::Leave,
        }
    }
}

/// Whether an OBS share is awaited or running.
const fn sharing_stream(controls: &ControlsStatus) -> bool {
    controls.stream_waiting
        || (controls.screen_live
            && matches!(
                &controls.screen_indicator,
                Some(indicator) if matches!(indicator.video, VideoIndicator::Stream { .. })
            ))
}

/// Whether the share the controls report carries any audio.
const fn share_audio_on(controls: &ControlsStatus) -> bool {
    match &controls.screen_indicator {
        Some(indicator) => !matches!(indicator.audio, AudioIndicator::None),
        None => false,
    }
}

/// The entry of `screen_audio_choices` after the one the share carries, wrapping. "No audio"
/// when there is nothing to choose.
fn next_share_audio(controls: &ControlsStatus) -> AudioScope {
    let choices = &controls.screen_audio_choices;
    let current = controls
        .screen_indicator
        .as_ref()
        .and_then(scope_shown)
        .unwrap_or(AudioScope::NoAudio);
    let after = choices
        .iter()
        .position(|choice| *choice == current)
        .and_then(|at| choices.get(at.checked_add(1)?));
    after
        .or_else(|| choices.first())
        .cloned()
        .unwrap_or(AudioScope::NoAudio)
}

/// Whether the bar offers the audio button: a share runs and there is more than "no audio".
const fn offers_share_audio(controls: &ControlsStatus) -> bool {
    controls.screen_live && controls.screen_audio_choices.len() > 1
}

/// Whether the bar offers the "Follow tab" button: the share carries one application's audio.
const fn offers_follow_tab(controls: &ControlsStatus) -> bool {
    controls.screen_live
        && matches!(
            &controls.screen_indicator,
            Some(indicator) if matches!(indicator.audio, AudioIndicator::Application { .. })
        )
}

/// Whether the bar offers `action` beside what the call allows.
const fn offers(action: CallBarAction, controls: &ControlsStatus) -> bool {
    match action {
        CallBarAction::ShareAudio => offers_share_audio(controls),
        CallBarAction::FollowTab => offers_follow_tab(controls),
        // One share at a time: each share button steps aside while the other is in use.
        CallBarAction::Share => !sharing_stream(controls),
        CallBarAction::ShareObs => {
            controls.stream_offered && (sharing_stream(controls) || !controls.screen_live)
        }
        _ => true,
    }
}

/// A button as drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ButtonView {
    pub action: CallBarAction,
    pub label: &'static str,
    pub active: bool,
    pub icon: CallIcon,
    pub tone: ButtonTone,
}

/// What the bar shows: its buttons, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallBarView {
    pub buttons: Vec<ButtonView>,
}

/// The bar for the call as it stands, or `None` when there is no call to control.
///
/// While the call is joining or has failed only Leave is offered: the other controls have nothing
/// to act on. The audio button shows only while [`offers_share_audio`], and "Follow tab" only
/// while [`offers_follow_tab`].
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
            .filter(|&&action| offers(action, controls))
            .map(|&action| ButtonView {
                action,
                label: action.label(controls),
                active: action.active(controls),
                icon: action.icon(controls),
                tone: action.tone(controls),
            })
            .collect(),
    })
}

/// The room a join would go to: the open room, while no call is held.
///
/// A room whose messages are still loading counts: a call needs the room and its call state,
/// not its timeline, so the button does not wait for the messages.
#[must_use]
pub const fn joinable_room<'a>(call: &CallStatus, room: &'a RoomOpenState) -> Option<&'a str> {
    match (&call.state, room) {
        (CallState::Idle, RoomOpenState::Open(opened)) => Some(opened.room_id.as_str()),
        (CallState::Idle, RoomOpenState::Opening { room_id }) => Some(room_id.as_str()),
        _ => None,
    }
}

/// The room of the call held while another room is open, or `None` when no call is held or its
/// room is the one open.
#[must_use]
pub fn call_elsewhere<'a>(call: &'a CallStatus, room: &RoomOpenState) -> Option<&'a str> {
    let call_room = held_call_room(call)?;
    (open_room_id(room) != Some(call_room)).then_some(call_room)
}

/// The room a call is held in: any state but idle or leaving.
#[must_use]
pub fn held_call_room(call: &CallStatus) -> Option<&str> {
    if matches!(call.state, CallState::Idle | CallState::Leaving(_)) {
        return None;
    }
    call.room_id.as_deref()
}

/// The room on screen, open or on its way, refused or an invite.
#[must_use]
pub const fn open_room_id(room: &RoomOpenState) -> Option<&str> {
    match room {
        RoomOpenState::Open(opened) => Some(opened.room_id.as_str()),
        RoomOpenState::Opening { room_id }
        | RoomOpenState::Failed { room_id, .. }
        | RoomOpenState::Invited { room_id } => Some(room_id.as_str()),
        RoomOpenState::Idle => None,
    }
}

/// Opening the call's room again, while [`call_elsewhere`] has one. The shortcut and the header
/// button both go through this.
#[must_use]
pub fn back_to_call_request(call: &CallStatus, room: &RoomOpenState) -> Option<OpenRoomRequested> {
    call_elsewhere(call, room).map(|room_id| OpenRoomRequested {
        room_id: room_id.to_owned(),
    })
}

/// The join hint, shown in place of the bar while [`joinable_room`] has a room. It says whether
/// that room already has a call going, from `presence`.
#[must_use]
pub fn join_hint(
    call: &CallStatus,
    room: &RoomOpenState,
    presence: &CallPresence,
    keymap: &Keymap,
) -> Option<String> {
    let keys = keymap.label(Shortcut::JoinOrLeaveCall);
    joinable_room(call, room).map(|room_id| hint_text(presence.people_in(room_id), keys.as_deref()))
}

/// The label of the room header's call button, or `None` when it is hidden.
///
/// While [`joinable_room`] has a room: "Join call" when that room already has a call going,
/// else "Start call". While [`call_elsewhere`] has one: "Back to call".
#[must_use]
pub fn join_label(
    call: &CallStatus,
    room: &RoomOpenState,
    presence: &CallPresence,
) -> Option<&'static str> {
    if call_elsewhere(call, room).is_some() {
        return Some("Back to call");
    }
    joinable_room(call, room).map(|room_id| {
        if presence.people_in(room_id) == 0 {
            "Start call"
        } else {
            "Join call"
        }
    })
}

/// What the pointer can hit on the bar slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallBarTarget {
    Button(CallBarAction),
    JoinHint,
}

/// Where each target is drawn, in the panel's pixels (origin top left, as the UI lays out).
/// The view fills it every frame with what is on screen; empty while nothing is shown.
#[derive(Resource, Debug, Default, Clone, PartialEq)]
pub struct CallBarHitAreas(pub Vec<(CallBarTarget, Rect)>);

/// A left click that landed on the bar's panel, as a point in the panel's pixels. The view turns
/// the cursor into this; the logic only ever sees the point.
#[derive(Message, Debug, Clone, Copy, PartialEq)]
pub struct CallBarClick(pub Vec2);

/// The target under `point`, the first listed when areas overlap.
#[must_use]
pub fn hit_test(areas: &CallBarHitAreas, point: Vec2) -> Option<CallBarTarget> {
    areas
        .0
        .iter()
        .find(|(_, rect)| rect.contains(point))
        .map(|(target, _)| *target)
}

/// What pressing `action` asks for, or `None` while the bar does not offer that button. The
/// shortcut and the click both go through this.
#[must_use]
pub fn press_request(
    action: CallBarAction,
    call: &CallStatus,
    controls: &ControlsStatus,
) -> Option<CallControlRequest> {
    view_model(call, controls)?
        .buttons
        .iter()
        .any(|button| button.action == action)
        .then(|| action.request(controls))
}

/// What the call shortcut does now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallShortcut {
    Join(CallJoinRequested),
    /// Another room is open while the call is held: go back to the call's room.
    BackToCall(OpenRoomRequested),
    /// The call's own room is open, or no room is: leave.
    Leave(CallControlRequest),
}

/// What the call shortcut asks for: join the open room's call, go back to the call from another
/// room, or leave it from its own room. `None` while none of those is offered.
#[must_use]
pub fn call_shortcut_request(
    call: &CallStatus,
    room: &RoomOpenState,
    controls: &ControlsStatus,
) -> Option<CallShortcut> {
    if let Some(join) = join_request(call, room) {
        return Some(CallShortcut::Join(join));
    }
    if open_room_id(room).is_some()
        && let Some(back) = back_to_call_request(call, room)
    {
        return Some(CallShortcut::BackToCall(back));
    }
    press_request(CallBarAction::Leave, call, controls).map(CallShortcut::Leave)
}

/// The join the open room allows, or `None` while [`joinable_room`] has no room. The shortcut and
/// the click both go through this.
#[must_use]
pub fn join_request(call: &CallStatus, room: &RoomOpenState) -> Option<CallJoinRequested> {
    joinable_room(call, room).map(|room_id| CallJoinRequested {
        room_id: room_id.to_owned(),
    })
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
            .add_message::<OpenRoomRequested>()
            .init_resource::<RoomOpenState>()
            .init_resource::<CallStatus>()
            .init_resource::<CallPresence>()
            .init_resource::<CallMembers>()
            .init_resource::<ControlsStatus>()
            .init_resource::<ShareIndicatorState>()
            .init_resource::<CallBarNotice>()
            .init_resource::<Keymap>()
            .init_resource::<CallBarHitAreas>()
            .init_resource::<OpenPanels>()
            .init_resource::<UiFocus>()
            .add_message::<CallBarClick>()
            .add_systems(
                Update,
                (
                    shortcuts.run_if(resource_exists::<ButtonInput<KeyCode>>),
                    join_shortcut.run_if(resource_exists::<ButtonInput<KeyCode>>),
                    show_the_follow_stop.before(FocusSet),
                    press_the_focused_button
                        .after(FocusSet)
                        .run_if(resource_exists::<ButtonInput<KeyCode>>),
                    clicks,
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
    keymap: Res<Keymap>,
    call: Res<CallStatus>,
    controls: Res<ControlsStatus>,
    mut requests: MessageWriter<CallControlRequest>,
) {
    for action in CallBarAction::ALL {
        // Leave goes with joining, in `join_shortcut`.
        if action != CallBarAction::Leave
            && keymap.just_pressed(action.shortcut(), &keys)
            && let Some(request) = press_request(action, &call, &controls)
        {
            requests.write(request);
        }
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn join_shortcut(
    keys: Res<ButtonInput<KeyCode>>,
    keymap: Res<Keymap>,
    (call, room, controls): (Res<CallStatus>, Res<RoomOpenState>, Res<ControlsStatus>),
    mut joins: MessageWriter<CallJoinRequested>,
    mut opens: MessageWriter<OpenRoomRequested>,
    mut requests: MessageWriter<CallControlRequest>,
) {
    if !keymap.just_pressed(Shortcut::JoinOrLeaveCall, &keys) {
        return;
    }
    match call_shortcut_request(&call, &room, &controls) {
        Some(CallShortcut::Join(join)) => {
            joins.write(join);
        }
        Some(CallShortcut::BackToCall(back)) => {
            opens.write(back);
        }
        Some(CallShortcut::Leave(leave)) => {
            requests.write(leave);
        }
        None => {}
    }
}

/// "Follow tab" is a Tab stop while the bar offers it.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_the_follow_stop(
    call: Res<CallStatus>,
    controls: Res<ControlsStatus>,
    mut panels: ResMut<OpenPanels>,
) {
    let offered = press_request(CallBarAction::FollowTab, &call, &controls).is_some();
    if panels.follow_tab != offered {
        panels.follow_tab = offered;
    }
}

/// Enter or Space on the focused "Follow tab" button presses it.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn press_the_focused_button(
    keys: Res<ButtonInput<KeyCode>>,
    focus: Res<UiFocus>,
    call: Res<CallStatus>,
    controls: Res<ControlsStatus>,
    mut requests: MessageWriter<CallControlRequest>,
) {
    if focus.stop != FocusStop::FollowTab
        || !keys.any_just_pressed([KeyCode::Enter, KeyCode::Space])
    {
        return;
    }
    if let Some(request) = press_request(CallBarAction::FollowTab, &call, &controls) {
        requests.write(request);
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn clicks(
    mut clicks: MessageReader<CallBarClick>,
    areas: Res<CallBarHitAreas>,
    call: Res<CallStatus>,
    controls: Res<ControlsStatus>,
    room: Res<RoomOpenState>,
    mut requests: MessageWriter<CallControlRequest>,
    mut joins: MessageWriter<CallJoinRequested>,
) {
    for CallBarClick(point) in clicks.read() {
        match hit_test(&areas, *point) {
            Some(CallBarTarget::Button(action)) => {
                if let Some(request) = press_request(action, &call, &controls) {
                    tracing::info!(?action, ?request, "call bar button pressed");
                    requests.write(request);
                }
            }
            Some(CallBarTarget::JoinHint) => {
                if let Some(join) = join_request(&call, &room) {
                    joins.write(join);
                }
            }
            None => {}
        }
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
    next: Option<ResMut<crate::redraw::NextFrame>>,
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
    } else if let Some(mut next) = next {
        // Wake to take the notice down even if nothing else happens.
        next.within(notice.remaining);
    }
}
