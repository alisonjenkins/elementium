//! The invite card's keys: Enter or Space on "Accept" or "Decline" answers the invite.
//!
//! While an invited room is open, its two buttons are focus stops after the room list. The
//! card itself is drawn by the timeline panel.

use bevy::prelude::*;

use super::focus::{FocusSet, FocusStop, OpenPanels, UiFocus};
use crate::client_bridge::{AnswerInviteRequested, BridgeSet, RoomOpenState};

/// The invite card's systems. No rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct InvitePlugin;

impl Plugin for InvitePlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Update,
            (
                show_the_card_stops.after(BridgeSet).before(FocusSet),
                answer_from_the_keyboard.after(FocusSet),
            ),
        );
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_the_card_stops(open: Res<RoomOpenState>, mut panels: ResMut<OpenPanels>) {
    let invite = matches!(*open, RoomOpenState::Invited { .. });
    if panels.invite != invite {
        panels.invite = invite;
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn answer_from_the_keyboard(
    keys: Option<Res<ButtonInput<KeyCode>>>,
    focus: Res<UiFocus>,
    open: Res<RoomOpenState>,
    mut answer: MessageWriter<AnswerInviteRequested>,
) {
    let Some(keys) = keys else {
        return;
    };
    let RoomOpenState::Invited { room_id } = &*open else {
        return;
    };
    if !keys.any_just_pressed([KeyCode::Enter, KeyCode::Space]) {
        return;
    }
    let accept = match focus.stop {
        FocusStop::InviteAccept => true,
        FocusStop::InviteDecline => false,
        _ => return,
    };
    answer.write(AnswerInviteRequested {
        room_id: room_id.clone(),
        accept,
    });
}
