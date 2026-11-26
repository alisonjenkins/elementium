//! The verification panel (T082).

use bevy::prelude::*;

use crate::client_bridge::VerificationFlow;

/// Something the user can do in the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerificationAction {
    Start,
    Accept,
    CompareEmoji,
    NoMatch,
    Match,
    Cancel,
    Close,
}

/// What the panel shows.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct VerificationView {
    pub lines: Vec<String>,
    pub actions: Vec<VerificationAction>,
}

/// The action the user has highlighted, as an index into [`VerificationView::actions`].
#[derive(Resource, Debug, Default, PartialEq, Eq)]
pub struct VerificationSelection(pub usize);

#[must_use]
pub fn view_model(_flow: &VerificationFlow) -> VerificationView {
    VerificationView::default()
}

/// The panel's logic: keys and messages. No rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct VerificationPlugin;

impl Plugin for VerificationPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<VerificationSelection>();
    }
}
