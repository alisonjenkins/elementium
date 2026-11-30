//! The account page: who is signed in, the recovery key, and signing out. Its buttons open the
//! existing recovery panel and sign-out card, which take over from the settings screen.

use bevy::prelude::*;
use elementium_client::RecoveryStatus;

use crate::client_bridge::{AuthState, RecoveryFlow};
use crate::settings::{
    AppSettingsExt, Edit, PageInfo, Row, SettingEdited, SettingsPages, publish_rows,
};
use crate::ui::recovery::OpenRecoveryRequested;
use crate::ui::sign_out::OpenSignOutRequested;

/// The page's place in the list: first.
pub const PAGE: PageInfo = PageInfo {
    id: "account",
    title: "Account",
    order: 10,
};

/// The rows for `auth` and the recovery state.
#[must_use]
pub fn rows(auth: &AuthState, recovery: Option<&RecoveryFlow>) -> Vec<Row> {
    let user = match auth {
        AuthState::SignedIn(info) => info.user_id.clone(),
        AuthState::SignedOut | AuthState::SigningIn | AuthState::SigningOut => String::new(),
    };
    let recovery_status = match recovery.and_then(|flow| flow.status.as_ref()) {
        Some(status) if status.recovery == RecoveryStatus::Enabled => "Set up",
        Some(status) if status.recovery == RecoveryStatus::Incomplete => "Incomplete",
        Some(_) => "Not set up",
        None => "Checking…",
    };
    vec![
        Row::value("user", "Signed in as", user),
        Row::value("recovery", "Recovery key", recovery_status)
            .hint("Keeps your encrypted history if this device is lost. Ctrl+Alt+Shift+R.")
            .action("open-recovery", "Manage…"),
        Row::note("sign-out", "Sign out of this device")
            .hint("Leaves any call first. Ctrl+Alt+Shift+O.")
            .action("sign-out", "Sign out…"),
    ]
}

/// The account page.
#[derive(Debug, Default, Clone, Copy)]
pub struct AccountPagePlugin;

impl Plugin for AccountPagePlugin {
    fn build(&self, app: &mut App) {
        app.add_settings_page(PAGE)
            .add_message::<OpenRecoveryRequested>()
            .add_message::<OpenSignOutRequested>()
            .add_systems(Update, (publish, act));
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn publish(
    auth: Res<AuthState>,
    recovery: Option<Res<RecoveryFlow>>,
    mut pages: ResMut<SettingsPages>,
) {
    let recovery_changed = recovery.as_ref().is_some_and(Res::is_changed);
    if !(auth.is_changed() || recovery_changed || pages.is_added()) {
        return;
    }
    publish_rows(&mut pages, PAGE.id, rows(&auth, recovery.as_deref()));
}

fn act(
    mut edits: MessageReader<SettingEdited>,
    mut recovery: MessageWriter<OpenRecoveryRequested>,
    mut sign_out: MessageWriter<OpenSignOutRequested>,
) {
    for edit in edits.read().filter(|edit| edit.page == PAGE.id) {
        match edit.edit {
            Edit::Action("open-recovery") => {
                recovery.write(OpenRecoveryRequested);
            }
            Edit::Action("sign-out") => {
                sign_out.write(OpenSignOutRequested);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, reason = "tests index lists they just built")]
mod tests {
    use super::*;
    use crate::client_port::AccountInfo;
    use crate::settings::Control;

    #[test]
    fn the_page_names_the_account_and_says_whether_recovery_is_set_up() {
        let auth = AuthState::SignedIn(AccountInfo {
            user_id: "@ali:example.org".to_owned(),
            session_id: elementium_types::CorrelationId::new(),
        });
        let rows = rows(&auth, None);
        assert_eq!(
            rows[0].control,
            Control::Value("@ali:example.org".to_owned())
        );
        assert_eq!(rows[1].control, Control::Value("Checking…".to_owned()));
        assert_eq!(rows[1].actions[0].id, "open-recovery");
        assert_eq!(rows[2].actions[0].id, "sign-out");
    }
}
