//! The recovery and key backup panel (T083).

use bevy::prelude::*;

use crate::client_bridge::RecoveryFlow;

/// Marks the panel's text field, where the user types a recovery key or passphrase.
#[derive(Component, Debug, Clone, Copy, Default)]
pub struct RecoveryInput;

/// Something the user can do in the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryAction {
    SetUp,
    Restore,
    Done,
    Close,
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

#[must_use]
pub fn view_model(_flow: &RecoveryFlow) -> RecoveryView {
    RecoveryView::default()
}

/// The panel's logic: keys and messages. No rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct RecoveryPlugin;

impl Plugin for RecoveryPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<RecoverySelection>();
    }
}
