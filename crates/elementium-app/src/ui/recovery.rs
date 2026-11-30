//! The recovery and key backup panel (T083): set up a backup and see its recovery key once,
//! restore from a recovery key or passphrase, and be told plainly when older messages cannot
//! be read.
//!
//! [`view_model`] turns the bridge's [`RecoveryFlow`] into text lines and a short list of
//! actions, with no Bevy in it. The user types in the panel's text field ([`RecoveryInput`]),
//! moves through the actions with Up and Down and picks one with Enter, while the focus model
//! ([`UiFocus`]) is on [`FocusStop::Recovery`] or the field has Bevy's [`InputFocus`]. A click on
//! an action's button picks it too; both arrive as [`RecoveryActionPicked`]. Ctrl+Shift+K opens or closes the panel. It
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
    /// One plain sentence saying where things stand, shown large.
    pub headline: &'static str,
    pub lines: Vec<String>,
    /// The last attempt's failure, shown apart from the status lines.
    pub error: Option<String>,
    pub actions: Vec<RecoveryAction>,
    pub shows_key: bool,
    pub shows_input: bool,
}

/// The action the user has highlighted, as an index into [`RecoveryView::actions`].
#[derive(Resource, Debug, Default, PartialEq, Eq)]
pub struct RecoverySelection(pub usize);

/// Ask for the panel to open, as Ctrl+Shift+K does when it is closed. The settings screen's
/// account page sends it.
#[derive(Message, Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OpenRecoveryRequested;

/// The user picked an action, with Enter or a click on its button.
#[derive(Message, Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecoveryActionPicked(pub RecoveryAction);

const fn headline(flow: &RecoveryFlow) -> &'static str {
    if flow.new_key.is_some() {
        return "Save your new recovery key";
    }
    match flow.busy {
        Some(RecoveryBusy::SettingUp) => return "Setting up key backup",
        Some(RecoveryBusy::Restoring) => return "Restoring your keys",
        None => {}
    }
    let Some(status) = &flow.status else {
        return "Checking your encryption";
    };
    match status.recovery {
        RecoveryStatus::Unknown => "Recovery key",
        RecoveryStatus::Disabled => "Protect your message history",
        RecoveryStatus::Incomplete => "Unlock your message history",
        RecoveryStatus::Enabled => "Your keys are backed up",
    }
}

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
    let error = flow.error.as_ref().map(ToString::to_string);
    let headline = headline(flow);
    if flow.new_key.is_some() {
        lines.push(
            "Your new recovery key is below. Write it down now: it is shown only once.".to_owned(),
        );
        return RecoveryView {
            headline,
            lines,
            error,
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
        headline,
        lines,
        error,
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
        app.init_resource::<RecoverySelection>()
            .add_message::<RecoveryActionPicked>()
            .add_message::<OpenRecoveryRequested>()
            .add_systems(
                Update,
                (
                    (prompt_when_keys_missing, open_panel).before(FocusSet),
                    (reset_selection, handle_keys, perform_picked)
                        .chain()
                        .after(FocusSet),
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
    mut requests: MessageReader<OpenRecoveryRequested>,
) {
    let asked = requests.read().count() > 0;
    if !matches!(*auth, AuthState::SignedIn(_)) {
        return;
    }
    let toggled = keys.is_some_and(|keys| {
        let ctrl = keys.pressed(KeyCode::ControlLeft) || keys.pressed(KeyCode::ControlRight);
        let shift = keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight);
        ctrl && shift && keys.just_pressed(KeyCode::KeyK)
    });
    if !(toggled || (asked && !panels.recovery)) {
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

/// Whether keys are meant for the panel: the focus model is on it, or Bevy's focus is on its
/// field, which is where the typing goes even when a click moved the model elsewhere.
fn panel_has_keys(
    panels: &OpenPanels,
    stop: FocusStop,
    input: &InputFocus,
    fields: &Query<Entity, With<RecoveryInput>>,
) -> bool {
    panels.recovery
        && (stop == FocusStop::Recovery
            || input.get().is_some_and(|entity| fields.contains(entity)))
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]
fn handle_keys(
    keys: Option<Res<ButtonInput<KeyCode>>>,
    flow: Res<RecoveryFlow>,
    panels: Res<OpenPanels>,
    focus: Res<UiFocus>,
    input: Res<InputFocus>,
    fields: Query<Entity, With<RecoveryInput>>,
    mut selection: ResMut<RecoverySelection>,
    mut picked: MessageWriter<RecoveryActionPicked>,
) {
    let Some(keys) = keys else {
        return;
    };
    if !panel_has_keys(&panels, focus.stop, &input, &fields) {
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
    selection.set_if_neq(RecoverySelection(index));
    if !keys.just_pressed(KeyCode::Enter) {
        return;
    }
    if let Some(action) = actions.get(index).copied() {
        picked.write(RecoveryActionPicked(action));
    }
}

/// Does what was picked, from the keyboard or a click. An action the panel does not offer now
/// (a click that raced a change of state) is ignored.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]
fn perform_picked(
    mut picked: MessageReader<RecoveryActionPicked>,
    mut flow: ResMut<RecoveryFlow>,
    mut panels: ResMut<OpenPanels>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
    mut inputs: Query<&mut EditableText, With<RecoveryInput>>,
    mut setup: MessageWriter<SetupRecoveryRequested>,
    mut restore: MessageWriter<RestoreRecoveryRequested>,
) {
    for RecoveryActionPicked(action) in picked.read().copied() {
        if !panels.recovery || !view_model(&flow).actions.contains(&action) {
            continue;
        }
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
}
