//! The verification panel (T082): start verifying this session, answer a request from another
//! session or user, compare emoji, and see how it ended.
//!
//! [`view_model`] turns the bridge's [`VerificationFlow`] into text lines and a short list of
//! actions, with no Bevy in it, so tests read what the user would read. The user moves
//! through the actions with Up and Down and picks one with Enter, while the focus model
//! ([`UiFocus`]) is on [`FocusStop::Verification`]. Ctrl+Shift+E opens or closes the panel;
//! an incoming request opens it by itself.
//!
//! Emoji comparison is the only method offered. A QR code the other side asks for is
//! reported as text: this build has no QR drawing.

mod view;

use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use elementium_client::{RoomKind, VerificationState};

use crate::client_bridge::{
    AuthState, RoomOpenState, RoomsState, StartVerificationRequested, VerificationCommandRequested,
    VerificationFlow, VerificationSession,
};
use crate::client_port::VerificationCommand;
use crate::ui::focus::{FocusSet, FocusStop, OpenPanels, UiFocus};

pub use view::VerificationViewPlugin;

/// Something the user can do in the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerificationAction {
    /// Verify the other person in the open direct message.
    VerifyPerson,
    Start,
    Accept,
    CompareEmoji,
    NoMatch,
    Match,
    Cancel,
    Close,
}

impl VerificationAction {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::VerifyPerson => "Verify this person",
            Self::Start => "Start verification",
            Self::Accept => "Accept",
            Self::CompareEmoji => "Compare emoji",
            Self::NoMatch => "They don't match",
            Self::Match => "They match",
            Self::Cancel => "Cancel verification",
            Self::Close => "Close",
        }
    }
}

/// What the panel shows.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct VerificationView {
    pub lines: Vec<String>,
    /// In the order Up and Down walk them. The first is the one Enter picks at first, so a
    /// step that cannot be undone is never first.
    pub actions: Vec<VerificationAction>,
}

/// The action the user has highlighted, as an index into [`VerificationView::actions`].
#[derive(Resource, Debug, Default, PartialEq, Eq)]
pub struct VerificationSelection(pub usize);

fn who(session: &VerificationSession) -> String {
    if session.is_self {
        "your other session".to_owned()
    } else {
        session.other_user_id.clone()
    }
}

fn session_view(session: &VerificationSession) -> VerificationView {
    use VerificationAction::{Accept, Cancel, Close, CompareEmoji, Match, NoMatch, Start};
    let who = who(session);
    let (lines, actions) =
        match &session.state {
            VerificationState::Requested if session.we_started => (
                vec![format!("Waiting for {who} to accept.")],
                vec![Cancel, Close],
            ),
            VerificationState::Requested => (
                vec![format!("{who} wants to verify with you.")],
                vec![Accept, Cancel, Close],
            ),
            VerificationState::Ready { sas: true, .. } => (
                vec![format!("Both sides are ready. Compare emoji with {who}.")],
                vec![CompareEmoji, Cancel, Close],
            ),
            VerificationState::Ready { .. } => (
                vec!["Neither side offers a comparison this build can do.".to_owned()],
                vec![Cancel, Close],
            ),
            VerificationState::Waiting => (
                vec!["Setting up the comparison...".to_owned()],
                vec![Cancel, Close],
            ),
            VerificationState::ShowingEmoji(pairs) => {
                let mut lines = vec![format!(
                    "Check that {who} shows the same seven emoji, in this order."
                )];
                lines.extend(pairs.iter().enumerate().map(|(n, (symbol, name))| {
                    format!("{}   {symbol}   {name}", n.saturating_add(1))
                }));
                (lines, vec![NoMatch, Match, Cancel, Close])
            }
            VerificationState::ShowingDecimals(numbers) => (
                vec![
                    format!("Check that {who} shows the same three numbers."),
                    numbers
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join("   "),
                ],
                vec![NoMatch, Match, Cancel, Close],
            ),
            VerificationState::ShowingQr(_) => (
                vec![format!(
                    "A QR code is ready for {who} to scan, but this build cannot draw it. \
                 Cancel and compare emoji instead."
                )],
                vec![Cancel, Close],
            ),
            VerificationState::QrScanned => (
                vec![format!("{who} scanned the code. Confirm to finish.")],
                vec![Cancel, Match, Close],
            ),
            VerificationState::Confirmed => (
                vec![format!("Waiting for {who} to confirm.")],
                vec![Cancel, Close],
            ),
            VerificationState::Done if session.is_self => (
                vec!["This session is verified.".to_owned()],
                vec![Start, Close],
            ),
            VerificationState::Done => (vec![format!("{who} is verified.")], vec![Start, Close]),
            VerificationState::Cancelled { reason, by_us } => {
                let by = if *by_us {
                    "You cancelled".to_owned()
                } else {
                    format!("{who} cancelled")
                };
                (
                    vec![format!("{by} the verification: {reason}")],
                    vec![Start, Close],
                )
            }
        };
    VerificationView { lines, actions }
}

/// The other person in the open direct message, whom the panel can offer to verify.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectPerson {
    pub room_id: String,
    pub name: String,
}

/// The person to offer, when the open room is a direct message.
#[must_use]
pub fn direct_person(open: &RoomOpenState, rooms: &RoomsState) -> Option<DirectPerson> {
    let RoomOpenState::Open(opened) = open else {
        return None;
    };
    rooms
        .rooms
        .iter()
        .find(|room| room.room_id == opened.room_id && room.kind == RoomKind::Direct)
        .map(|room| DirectPerson {
            room_id: room.room_id.clone(),
            name: room.display_name.clone(),
        })
}

/// What to show for `flow`, with no direct message open.
#[must_use]
pub fn view_model(flow: &VerificationFlow) -> VerificationView {
    view_model_with(flow, None)
}

/// What to show for `flow`, offering to verify `person` when a direct message is open.
#[must_use]
pub fn view_model_with(flow: &VerificationFlow, person: Option<&DirectPerson>) -> VerificationView {
    let asked = person.filter(|person| flow.starting_room.as_ref() == Some(&person.room_id));
    let mut view = match &flow.session {
        Some(session) => session_view(session),
        None if flow.starting => {
            let line = match (&flow.starting_room, asked) {
                (Some(_), Some(person)) => format!("Waiting for {} to answer...", person.name),
                (Some(_), None) => "Waiting for them to answer...".to_owned(),
                (None, _) => "Waiting for your other sessions to answer...".to_owned(),
            };
            VerificationView {
                lines: vec![line],
                actions: vec![VerificationAction::Close],
            }
        }
        None => {
            let mut lines = vec![
                "Verify this session so your other sessions trust it.".to_owned(),
                "Accept the request in one of your other signed-in sessions.".to_owned(),
            ];
            if let Some(person) = person {
                lines.insert(
                    0,
                    format!("Verify {} to be sure who you are talking to.", person.name),
                );
            }
            VerificationView {
                lines,
                actions: vec![VerificationAction::Start, VerificationAction::Close],
            }
        }
    };
    if person.is_some() && view.actions.contains(&VerificationAction::Start) {
        view.actions.insert(0, VerificationAction::VerifyPerson);
    }
    if let Some(error) = &flow.error {
        view.lines.push(error.to_string());
    }
    view
}

/// A request from someone else that waits for an answer.
fn incoming_pending(flow: &VerificationFlow) -> bool {
    flow.session.as_ref().is_some_and(|session| {
        !session.we_started && matches!(session.state, VerificationState::Requested)
    })
}

/// The command a panel action stands for, or `None` for the ones that are not commands.
const fn command_for(action: VerificationAction) -> Option<VerificationCommand> {
    match action {
        VerificationAction::Accept => Some(VerificationCommand::Accept),
        VerificationAction::CompareEmoji => Some(VerificationCommand::StartSas),
        VerificationAction::NoMatch => Some(VerificationCommand::Mismatch),
        VerificationAction::Match => Some(VerificationCommand::Confirm),
        VerificationAction::Cancel => Some(VerificationCommand::Cancel),
        VerificationAction::VerifyPerson
        | VerificationAction::Start
        | VerificationAction::Close => None,
    }
}

/// The panel's logic: keys and messages. No rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct VerificationPlugin;

impl Plugin for VerificationPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<VerificationSelection>().add_systems(
            Update,
            (
                open_panel.before(FocusSet),
                (reset_selection, handle_keys).chain().after(FocusSet),
            ),
        );
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn open_panel(
    keys: Option<Res<ButtonInput<KeyCode>>>,
    auth: Res<AuthState>,
    flow: Res<VerificationFlow>,
    mut panels: ResMut<OpenPanels>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
    mut was_pending: Local<bool>,
) {
    if !matches!(*auth, AuthState::SignedIn(_)) {
        return;
    }
    let pending = incoming_pending(&flow);
    let arrived = pending && !*was_pending;
    *was_pending = pending;
    let shortcut = keys.is_some_and(|keys| {
        let ctrl = keys.pressed(KeyCode::ControlLeft) || keys.pressed(KeyCode::ControlRight);
        let shift = keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight);
        ctrl && shift && keys.just_pressed(KeyCode::KeyE)
    });
    if shortcut && panels.verification {
        panels.verification = false;
        if focus.stop == FocusStop::Verification {
            focus.stop = FocusStop::RoomList;
        }
    } else if shortcut || arrived {
        panels.verification = true;
        focus.stop = FocusStop::Verification;
        // No text field takes the keys while the panel has them.
        input.clear();
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn reset_selection(
    flow: Res<VerificationFlow>,
    open: Res<RoomOpenState>,
    rooms: Res<RoomsState>,
    mut selection: ResMut<VerificationSelection>,
    mut last: Local<Vec<VerificationAction>>,
) {
    let actions = view_model_with(&flow, direct_person(&open, &rooms).as_ref()).actions;
    if actions != *last {
        selection.0 = 0;
        *last = actions;
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]
fn handle_keys(
    keys: Option<Res<ButtonInput<KeyCode>>>,
    flow: Res<VerificationFlow>,
    open: Res<RoomOpenState>,
    rooms: Res<RoomsState>,
    mut selection: ResMut<VerificationSelection>,
    mut panels: ResMut<OpenPanels>,
    mut focus: ResMut<UiFocus>,
    mut start: MessageWriter<StartVerificationRequested>,
    mut command: MessageWriter<VerificationCommandRequested>,
) {
    let Some(keys) = keys else {
        return;
    };
    if focus.stop != FocusStop::Verification {
        return;
    }
    let person = direct_person(&open, &rooms);
    let actions = view_model_with(&flow, person.as_ref()).actions;
    let count = actions.len();
    if count == 0 {
        return;
    }
    let mut index = selection.0.min(count.saturating_sub(1));
    if keys.just_pressed(KeyCode::ArrowDown) {
        index = index.saturating_add(1).checked_rem(count).unwrap_or(0);
    } else if keys.just_pressed(KeyCode::ArrowUp) {
        index = index
            .checked_sub(1)
            .unwrap_or_else(|| count.saturating_sub(1));
    }
    selection.0 = index;
    if !keys.just_pressed(KeyCode::Enter) {
        return;
    }
    let Some(action) = actions.get(index).copied() else {
        return;
    };
    match action {
        VerificationAction::VerifyPerson => {
            start.write(StartVerificationRequested {
                direct_room: person.map(|person| person.room_id),
            });
        }
        VerificationAction::Start => {
            start.write(StartVerificationRequested::default());
        }
        VerificationAction::Close => {
            panels.verification = false;
            focus.stop = FocusStop::RoomList;
        }
        other => {
            if let Some(wanted) = command_for(other) {
                command.write(VerificationCommandRequested(wanted));
            }
        }
    }
}
