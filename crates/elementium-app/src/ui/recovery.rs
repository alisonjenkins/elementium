//! The recovery and key backup panel (T083): set up a backup and see its recovery key once,
//! restore from a recovery key or passphrase, and be told plainly when older messages cannot
//! be read.
//!
//! [`view_model`] turns the bridge's [`RecoveryFlow`] into text lines and a short list of
//! actions, with no Bevy in it. The user types in the panel's text field ([`RecoveryInput`]),
//! moves through the actions with Up and Down and picks one with Enter, while the focus model
//! ([`UiFocus`]) is on [`FocusStop::Recovery`]. Ctrl+Shift+K opens or closes the panel. It
//! also opens by itself, once per sign-in, when this device lacks its keys: without them a new
//! session reads no history, and newer clients send it no new keys until it is verified.
//!
//! Secrets: what the user types becomes a [`RecoveryKey`] and the field is cleared in the same
//! frame, whether or not the attempt later succeeds. The new key never enters the view model;
//! the view reads it from the flow only while it is on screen, and Bevy's text buffers are not
//! wiped when they are replaced, which is a known limit.

mod view;

use bevy::input_focus::{FocusCause, InputFocus};
use bevy::prelude::*;
use bevy::text::EditableText;
use elementium_client::{BackupStatus, OlderHistory, RecoveryKey, RecoveryStatus};

use crate::client_bridge::{
    AuthState, RecoveryBusy, RecoveryFlow, RefreshEncryptionRequested, RestoreRecoveryRequested,
    SetupRecoveryRequested,
};
use crate::client_port::ClientPortError;
use crate::ui::focus::{FocusSet, FocusStop, OpenPanels, UiFocus};

pub use view::RecoveryViewPlugin;

/// Marks the panel's text field, where the user types a recovery key or passphrase.
#[derive(Component, Debug, Clone, Copy, Default)]
pub struct RecoveryInput;

/// Something the user can do in the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryAction {
    /// Turn on key backup. Anything typed in the field becomes its passphrase.
    SetUp,
    /// Restore from the key or passphrase typed in the field.
    Restore,
    /// The new key is written down: stop showing it.
    Done,
    Close,
}

impl RecoveryAction {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::SetUp => "Set up key backup",
            Self::Restore => "Restore from recovery key",
            Self::Done => "I have written the key down",
            Self::Close => "Close",
        }
    }
}

/// What the panel shows. The new recovery key is not in it; the view reads that from
/// [`RecoveryFlow`] while [`RecoveryView::shows_key`] holds.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RecoveryView {
    pub lines: Vec<String>,
    pub actions: Vec<RecoveryAction>,
    pub shows_key: bool,
    pub shows_input: bool,
}

/// The action the user has highlighted, as an index into [`RecoveryView::actions`].
#[derive(Resource, Debug, Default, PartialEq, Eq)]
pub struct RecoverySelection(pub usize);

fn status_lines(status: &elementium_client::EncryptionStatus) -> Vec<String> {
    let recovery = match status.recovery {
        RecoveryStatus::Unknown => "Recovery key: checking.",
        RecoveryStatus::Disabled => "Recovery key: not set up.",
        RecoveryStatus::Incomplete => {
            "Recovery key: set up, but this device lacks the keys. \
             Type your recovery key or passphrase to restore them."
        }
        RecoveryStatus::Enabled => "Recovery key: set up, and this device has the keys.",
    }
    .to_owned();
    let backup = match &status.backup {
        BackupStatus::Disabled => "Key backup: off.".to_owned(),
        BackupStatus::Enabled { version: Some(v) } => format!("Key backup: on (version {v})."),
        BackupStatus::Enabled { version: None } => "Key backup: on.".to_owned(),
        BackupStatus::Restoring { .. } => "Key backup: downloading keys...".to_owned(),
    };
    let history = match status.older_history {
        OlderHistory::Unknown => "Older messages: checking.",
        OlderHistory::Available => "Older messages can be read.",
        OlderHistory::NeedsKey => "Older messages need your recovery key.",
        OlderHistory::Unavailable => {
            "Older messages are unavailable: there is no recovery key or backup for them. \
             New messages are not affected."
        }
    }
    .to_owned();
    vec![recovery, backup, history]
}

/// What to show for `flow`.
#[must_use]
pub fn view_model(flow: &RecoveryFlow) -> RecoveryView {
    let mut lines = flow.status.as_ref().map_or_else(
        || vec!["Checking your encryption status...".to_owned()],
        status_lines,
    );
    match flow.busy {
        Some(RecoveryBusy::SettingUp) => lines.push("Setting up the key backup...".to_owned()),
        Some(RecoveryBusy::Restoring) => lines.push("Restoring keys...".to_owned()),
        None => {}
    }
    if flow.restored > 0 {
        lines.push("Keys restored.".to_owned());
    }
    if let Some(error) = &flow.error {
        lines.push(error.to_string());
    }
    if flow.new_key.is_some() {
        lines.push(
            "Your new recovery key is below. Write it down now: it is shown only once.".to_owned(),
        );
        return RecoveryView {
            lines,
            actions: vec![RecoveryAction::Done],
            shows_key: true,
            shows_input: false,
        };
    }
    let mut actions = if flow.busy.is_some() {
        Vec::new()
    } else {
        match flow.status.as_ref().map(|status| status.recovery) {
            Some(RecoveryStatus::Disabled) => vec![RecoveryAction::SetUp],
            Some(RecoveryStatus::Incomplete) => vec![RecoveryAction::Restore],
            Some(RecoveryStatus::Unknown) => vec![RecoveryAction::Restore, RecoveryAction::SetUp],
            Some(RecoveryStatus::Enabled) | None => Vec::new(),
        }
    };
    let shows_input = !actions.is_empty();
    actions.push(RecoveryAction::Close);
    RecoveryView {
        lines,
        actions,
        shows_key: false,
        shows_input,
    }
}

/// The panel's logic: keys and messages. No rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct RecoveryPlugin;

impl Plugin for RecoveryPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<RecoverySelection>().add_systems(
            Update,
            (
                (prompt_when_keys_missing, open_panel).before(FocusSet),
                (reset_selection, handle_keys).chain().after(FocusSet),
            ),
        );
    }
}

fn clear_inputs(inputs: &mut Query<&mut EditableText, With<RecoveryInput>>) {
    for mut input in inputs.iter_mut() {
        input.clear();
    }
}

/// Whether `flow` says this device lacks the keys its recovery holds.
#[must_use]
pub fn keys_missing(flow: &RecoveryFlow) -> bool {
    flow.status
        .as_ref()
        .is_some_and(|status| status.recovery == RecoveryStatus::Incomplete)
}

/// Open the panel the first time a sign-in finds this device missing its keys.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn prompt_when_keys_missing(
    auth: Res<AuthState>,
    flow: Res<RecoveryFlow>,
    mut panels: ResMut<OpenPanels>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
    entities: Query<Entity, With<RecoveryInput>>,
    mut prompted: Local<bool>,
) {
    if !matches!(*auth, AuthState::SignedIn(_)) {
        *prompted = false;
        return;
    }
    if *prompted || !keys_missing(&flow) {
        return;
    }
    *prompted = true;
    tracing::info!("recovery.prompt: this device lacks its keys; opening the recovery panel");
    if panels.recovery {
        return;
    }
    panels.recovery = true;
    focus.stop = FocusStop::Recovery;
    match entities.iter().next() {
        Some(entity) => input.set(entity, FocusCause::Navigated),
        None => input.clear(),
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]
fn open_panel(
    keys: Option<Res<ButtonInput<KeyCode>>>,
    auth: Res<AuthState>,
    mut panels: ResMut<OpenPanels>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
    entities: Query<Entity, With<RecoveryInput>>,
    mut inputs: Query<&mut EditableText, With<RecoveryInput>>,
    mut refresh: MessageWriter<RefreshEncryptionRequested>,
) {
    let Some(keys) = keys else {
        return;
    };
    if !matches!(*auth, AuthState::SignedIn(_)) {
        return;
    }
    let ctrl = keys.pressed(KeyCode::ControlLeft) || keys.pressed(KeyCode::ControlRight);
    let shift = keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight);
    if !(ctrl && shift && keys.just_pressed(KeyCode::KeyK)) {
        return;
    }
    if panels.recovery {
        panels.recovery = false;
        clear_inputs(&mut inputs);
        if focus.stop == FocusStop::Recovery {
            focus.stop = FocusStop::RoomList;
            input.clear();
        }
    } else {
        panels.recovery = true;
        focus.stop = FocusStop::Recovery;
        match entities.iter().next() {
            Some(entity) => input.set(entity, FocusCause::Navigated),
            None => input.clear(),
        }
        refresh.write(RefreshEncryptionRequested);
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]
fn reset_selection(
    flow: Res<RecoveryFlow>,
    mut selection: ResMut<RecoverySelection>,
    mut last: Local<Vec<RecoveryAction>>,
) {
    let actions = view_model(&flow).actions;
    if actions != *last {
        selection.0 = 0;
        *last = actions;
    }
}

/// What is typed, taken out of the field as a secret, or `None` when it is blank. The field
/// is cleared either way.
fn take_typed(inputs: &mut Query<&mut EditableText, With<RecoveryInput>>) -> Option<RecoveryKey> {
    let mut taken = None;
    for mut input in inputs.iter_mut() {
        let text = input.value().to_string();
        input.clear();
        if !text.trim().is_empty() && taken.is_none() {
            taken = Some(RecoveryKey::new(text));
        }
    }
    taken
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]
fn handle_keys(
    keys: Option<Res<ButtonInput<KeyCode>>>,
    mut flow: ResMut<RecoveryFlow>,
    mut selection: ResMut<RecoverySelection>,
    mut panels: ResMut<OpenPanels>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
    mut inputs: Query<&mut EditableText, With<RecoveryInput>>,
    mut setup: MessageWriter<SetupRecoveryRequested>,
    mut restore: MessageWriter<RestoreRecoveryRequested>,
) {
    let Some(keys) = keys else {
        return;
    };
    if focus.stop != FocusStop::Recovery {
        return;
    }
    let actions = view_model(&flow).actions;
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
        RecoveryAction::SetUp => {
            setup.write(SetupRecoveryRequested {
                passphrase: take_typed(&mut inputs),
            });
        }
        RecoveryAction::Restore => match take_typed(&mut inputs) {
            Some(key) => {
                restore.write(RestoreRecoveryRequested(key));
            }
            None => flow.error = Some(ClientPortError::EmptyRecoveryKey),
        },
        RecoveryAction::Done => flow.new_key = None,
        RecoveryAction::Close => {
            clear_inputs(&mut inputs);
            panels.recovery = false;
            focus.stop = FocusStop::RoomList;
            input.clear();
        }
    }
}
