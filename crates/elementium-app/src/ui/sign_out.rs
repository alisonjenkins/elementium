//! The sign-out card: asks before signing out, and warns when this device holds the only copy
//! of the keys to its encrypted history.
//!
//! Ctrl+Shift+O opens or closes it. While it is open it holds the keyboard
//! ([`FocusStop::SignOut`]): Enter signs out and Escape keeps the session. In a call, the call is
//! left first so the others see this account go.

mod view;

use std::time::Duration;

use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use elementium_client::{BackupStatus, EncryptionStatus, RecoveryStatus};

use crate::call::CallStatus;
use crate::call::controls::CallControlRequest;
use crate::client_bridge::{AuthState, SignOutRequested};
use crate::ui::call_bar::held_call_room;
use crate::ui::focus::{FocusSet, FocusStop, GateStops, OpenPanels, UiFocus};

pub use view::SignOutViewPlugin;

/// The letter after Ctrl+Shift that opens and closes the card. Q would quit the browser.
pub const SIGN_OUT_KEY: KeyCode = KeyCode::KeyO;

/// How long to wait for a call to end before signing out anyway.
pub const LEAVE_CALL_TIMEOUT: Duration = Duration::from_secs(5);

/// Ask for the card to open. Ignored while signed out, while the passphrase prompt is up, or
/// while another dialog is open.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct OpenSignOutRequested;

/// Ask for the card to close and keep the session.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct CloseSignOut;

/// The user said yes: leave any call, then sign out.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct ConfirmSignOut;

/// Where the card stands.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum SignOutCard {
    #[default]
    Asking,
    /// Waiting for the call to end; `since` is the app's elapsed time when it was asked to.
    LeavingCall { since: Duration },
    /// The sign-out request has gone to the client bridge.
    Sent,
}

/// Whether signing out loses this device's encrypted history: true unless recovery is set up
/// and the keys are backed up. Not knowing counts as losing it.
#[must_use]
pub fn loses_history(status: Option<&EncryptionStatus>) -> bool {
    !status.is_some_and(|status| {
        status.recovery == RecoveryStatus::Enabled
            && !matches!(status.backup, BackupStatus::Disabled)
    })
}

/// The card's logic. No rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct SignOutPlugin;

impl Plugin for SignOutPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<OpenSignOutRequested>()
            .add_message::<CloseSignOut>()
            .add_message::<ConfirmSignOut>()
            .add_message::<SignOutRequested>()
            .add_message::<CallControlRequest>()
            .init_resource::<SignOutCard>()
            .init_resource::<CallStatus>()
            .add_systems(
                Update,
                (
                    (shortcut_and_escape, close_card, open_card)
                        .chain()
                        .before(FocusSet),
                    (handle_keys, confirm, finish_leaving_call)
                        .chain()
                        .after(FocusSet),
                ),
            );
    }
}

fn close(panels: &mut OpenPanels, focus: &mut UiFocus, input: &mut InputFocus) {
    panels.sign_out = false;
    if focus.stop == FocusStop::SignOut {
        focus.stop = FocusStop::RoomList;
        input.clear();
    }
}

/// Ctrl+Shift+O opens or closes the card; Escape closes it. Once the user has said yes the card
/// stays until the sign-out ends. Runs before the focus model so Escape's move lands on a
/// screen without the card.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn shortcut_and_escape(
    keys: Option<Res<ButtonInput<KeyCode>>>,
    panels: Res<OpenPanels>,
    card: Res<SignOutCard>,
    mut open: MessageWriter<OpenSignOutRequested>,
    mut cancel: MessageWriter<CloseSignOut>,
) {
    let Some(keys) = keys else {
        return;
    };
    let ctrl = keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]);
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let toggle = ctrl && shift && keys.just_pressed(SIGN_OUT_KEY);
    if panels.sign_out {
        if *card == SignOutCard::Asking && (toggle || keys.just_pressed(KeyCode::Escape)) {
            cancel.write(CloseSignOut);
        }
    } else if toggle {
        open.write(OpenSignOutRequested);
    }
}

/// A close request while asking, or the session ending under the card, closes it.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn close_card(
    mut closes: MessageReader<CloseSignOut>,
    auth: Res<AuthState>,
    card: Res<SignOutCard>,
    mut panels: ResMut<OpenPanels>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
) {
    let asked = closes.read().count() > 0 && *card == SignOutCard::Asking;
    let ended = matches!(*auth, AuthState::SignedOut | AuthState::SigningIn);
    if panels.sign_out && (asked || ended) {
        close(&mut panels, &mut focus, &mut input);
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn open_card(
    mut requests: MessageReader<OpenSignOutRequested>,
    auth: Res<AuthState>,
    mut panels: ResMut<OpenPanels>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
    mut card: ResMut<SignOutCard>,
) {
    if requests.read().count() == 0 || panels.sign_out {
        return;
    }
    if !matches!(*auth, AuthState::SignedIn(_))
        || panels.gate != GateStops::Open
        || panels.create_room
        || panels.start_dm
        || panels.room_switcher
        || panels.device_picker
        || panels.delete_confirm
        || panels.image_viewer
        || panels.emoji_picker
    {
        return;
    }
    panels.sign_out = true;
    *card = SignOutCard::Asking;
    focus.stop = FocusStop::SignOut;
    input.clear();
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn handle_keys(
    keys: Option<Res<ButtonInput<KeyCode>>>,
    panels: Res<OpenPanels>,
    focus: Res<UiFocus>,
    mut confirms: MessageWriter<ConfirmSignOut>,
) {
    let Some(keys) = keys else {
        return;
    };
    if panels.sign_out && focus.stop == FocusStop::SignOut && keys.just_pressed(KeyCode::Enter) {
        confirms.write(ConfirmSignOut);
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "sign_out.confirm", skip_all)]
fn confirm(
    mut confirms: MessageReader<ConfirmSignOut>,
    panels: Res<OpenPanels>,
    call: Res<CallStatus>,
    time: Res<Time>,
    mut card: ResMut<SignOutCard>,
    mut leaves: MessageWriter<CallControlRequest>,
    mut sign_outs: MessageWriter<SignOutRequested>,
) {
    if confirms.read().count() == 0 || !panels.sign_out || *card != SignOutCard::Asking {
        return;
    }
    if let Some(room_id) = held_call_room(&call) {
        tracing::info!(%room_id, "leaving the call before signing out");
        leaves.write(CallControlRequest::Leave);
        *card = SignOutCard::LeavingCall {
            since: time.elapsed(),
        };
    } else {
        sign_outs.write(SignOutRequested);
        *card = SignOutCard::Sent;
    }
}

/// Sign out once the call has ended, or once it has had [`LEAVE_CALL_TIMEOUT`] to.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn finish_leaving_call(
    call: Res<CallStatus>,
    time: Res<Time>,
    mut card: ResMut<SignOutCard>,
    mut sign_outs: MessageWriter<SignOutRequested>,
    next: Option<ResMut<crate::redraw::NextFrame>>,
) {
    let SignOutCard::LeavingCall { since } = *card else {
        return;
    };
    let left = held_call_room(&call).is_none();
    let waited = time.elapsed().saturating_sub(since);
    if let Some(mut next) = next {
        // Sign out on time even if the call never answers.
        next.within(LEAVE_CALL_TIMEOUT.saturating_sub(waited));
    }
    if left || waited >= LEAVE_CALL_TIMEOUT {
        if !left {
            tracing::warn!(?waited, "the call did not end in time; signing out anyway");
        }
        sign_outs.write(SignOutRequested);
        *card = SignOutCard::Sent;
    }
}

#[cfg(test)]
mod tests {
    use elementium_client::OlderHistory;

    use super::*;

    fn status(recovery: RecoveryStatus, backup: BackupStatus) -> EncryptionStatus {
        EncryptionStatus {
            recovery,
            backup,
            older_history: OlderHistory::Unknown,
        }
    }

    #[test]
    fn only_recovery_with_a_backup_keeps_the_history() {
        let backed_up = BackupStatus::Enabled { version: None };
        assert!(!loses_history(Some(&status(
            RecoveryStatus::Enabled,
            backed_up.clone()
        ))));
        assert!(loses_history(Some(&status(
            RecoveryStatus::Enabled,
            BackupStatus::Disabled
        ))));
        assert!(loses_history(Some(&status(
            RecoveryStatus::Disabled,
            backed_up.clone()
        ))));
        assert!(loses_history(Some(&status(
            RecoveryStatus::Incomplete,
            backed_up
        ))));
        assert!(loses_history(None));
    }
}
