//! The view: a solid card in front of the chat while the sign-out card is open. Needs the
//! render plugins.

use bevy::prelude::*;
use bevy::ui::UiTargetCamera;
use bevy::ui_widgets::{Activate, Button};

use super::{CloseSignOut, ConfirmSignOut, SignOutCard, loses_history};
use crate::client_bridge::{AuthState, RecoveryFlow};
use crate::ui::fit::FitToView;
use crate::ui::focus::OpenPanels;
use crate::ui::layout::OVERLAY_Z;
use crate::ui::panel::{Panel, PanelLook, PanelQuad, PanelSpec, spawn_panel_with};
use crate::ui::style::{MUTED_TEXT, SECONDARY_BUTTON, card, rounded};

/// Centred, in front of the other dialogs' depth so it covers the chat.
const PANEL: PanelSpec = PanelSpec {
    pixels: UVec2::new(960, 540),
    world: Vec2::new(1.2, 0.675),
    transform: Transform::from_xyz(0.0, 0.0, OVERLAY_Z + 0.07),
};

/// After the other dialogs' cameras, so its texture is drawn last.
const CAMERA_ORDER: isize = 13;

const TITLE_FONT: f32 = 40.0;
const BODY_FONT: f32 = 28.0;
const HINT_FONT: f32 = 24.0;
/// Solid: the card sits over the busy chat, which would otherwise read through it.
const CARD_FILL: Color = Color::srgb(0.03, 0.05, 0.14);
const SIGN_OUT_BUTTON: Color = Color::srgb(0.78, 0.22, 0.32);
const WARNING_TEXT: Color = Color::srgb(1.0, 0.78, 0.4);

/// The warning shown when signing out loses this device's keys.
pub const HISTORY_WARNING: &str = "This device holds the only keys to your encrypted messages. \
Set up recovery first, or that history will be lost.";

#[derive(Component)]
struct SignOutQuad;

#[derive(Component)]
struct TitleText;

#[derive(Component)]
struct WarningText;

#[derive(Component)]
struct StatusText;

/// The card's title for an account.
#[must_use]
pub fn title(user_id: &str) -> String {
    format!("Sign out of {user_id}?")
}

/// What the card says it is doing, or the hint while it is still asking.
#[must_use]
pub const fn status_line(card: SignOutCard) -> &'static str {
    match card {
        SignOutCard::Asking => "Enter signs out, Escape cancels.",
        SignOutCard::LeavingCall { .. } => "Leaving the call…",
        SignOutCard::Sent => "Signing out…",
    }
}

/// The sign-out card's view. Needs the render plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct SignOutViewPlugin;

impl Plugin for SignOutViewPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, spawn_view)
            .add_systems(Update, (show_text, show_when_open));
    }
}

fn font(size: f32) -> TextFont {
    TextFont {
        font: FontSource::sans_serif(),
        font_size: FontSize::Px(size),
        ..default()
    }
}

fn button(label: &str, color: Color) -> impl Bundle {
    (
        Button,
        rounded(
            Node {
                padding: UiRect::axes(px(28), px(14)),
                ..default()
            },
            14.0,
        ),
        BackgroundColor(color),
        children![(Text::new(label), font(30.0))],
    )
}

fn spawn_view(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let Panel { ui_camera, quad } = spawn_panel_with(
        &mut commands,
        &mut images,
        &mut meshes,
        &mut materials,
        PANEL,
        CAMERA_ORDER,
        PanelLook::Glass,
    );
    commands
        .entity(quad)
        .insert((SignOutQuad, FitToView(PANEL), Visibility::Hidden));
    let root = commands
        .spawn((
            card(Node {
                width: percent(100),
                height: percent(100),
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                padding: px(36).all(),
                row_gap: px(18),
                ..default()
            }),
            UiTargetCamera(ui_camera),
        ))
        .insert(BackgroundColor(CARD_FILL))
        .id();
    commands.entity(root).with_children(|root| {
        root.spawn((Text::new(""), font(TITLE_FONT), TitleText));
        root.spawn((
            Text::new(HISTORY_WARNING),
            font(BODY_FONT),
            TextColor(WARNING_TEXT),
            Node {
                max_width: px(860),
                ..default()
            },
            WarningText,
        ));
        root.spawn(Node {
            column_gap: px(16),
            margin: px(6).top(),
            ..default()
        })
        .with_children(|row| {
            row.spawn(button("Sign out", SIGN_OUT_BUTTON)).observe(
                |_: On<Activate>, mut confirms: MessageWriter<ConfirmSignOut>| {
                    confirms.write(ConfirmSignOut);
                },
            );
            row.spawn(button("Cancel", SECONDARY_BUTTON)).observe(
                |_: On<Activate>,
                 card: Res<SignOutCard>,
                 mut closes: MessageWriter<CloseSignOut>| {
                    if *card == SignOutCard::Asking {
                        closes.write(CloseSignOut);
                    }
                },
            );
        });
        root.spawn((
            Text::new(status_line(SignOutCard::Asking)),
            font(HINT_FONT),
            TextColor(MUTED_TEXT),
            StatusText,
        ));
    });
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value, clippy::type_complexity)]
fn show_text(
    auth: Res<AuthState>,
    card: Res<SignOutCard>,
    recovery: Option<Res<RecoveryFlow>>,
    mut titles: Query<&mut Text, (With<TitleText>, Without<StatusText>)>,
    mut statuses: Query<&mut Text, (With<StatusText>, Without<TitleText>)>,
    mut warnings: Query<&mut Visibility, With<WarningText>>,
) {
    let recovery_changed = recovery.as_ref().is_some_and(Res::is_changed);
    if !(auth.is_changed() || card.is_changed() || recovery_changed) {
        return;
    }
    if let AuthState::SignedIn(info) = &*auth {
        let wanted = title(&info.user_id);
        for mut text in &mut titles {
            if text.0 != wanted {
                text.0.clone_from(&wanted);
            }
        }
    }
    let status = status_line(*card);
    for mut text in &mut statuses {
        if text.0 != status {
            status.clone_into(&mut text.0);
        }
    }
    let warn = loses_history(recovery.as_ref().and_then(|flow| flow.status.as_ref()));
    let wanted = if warn {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    };
    for mut visibility in &mut warnings {
        if *visibility != wanted {
            *visibility = wanted;
        }
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_when_open(
    auth: Res<AuthState>,
    panels: Res<OpenPanels>,
    mut quads: Query<&mut Visibility, (With<SignOutQuad>, With<PanelQuad>)>,
) {
    let shown = panels.sign_out && !matches!(*auth, AuthState::SignedOut);
    let wanted = if shown {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    };
    for mut visibility in &mut quads {
        if *visibility != wanted {
            *visibility = wanted;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn the_card_names_the_account_and_says_what_it_is_doing() {
        assert_eq!(title("@me:example.org"), "Sign out of @me:example.org?");
        assert_eq!(
            status_line(SignOutCard::Asking),
            "Enter signs out, Escape cancels."
        );
        assert_eq!(
            status_line(SignOutCard::LeavingCall {
                since: Duration::ZERO
            }),
            "Leaving the call…"
        );
        assert_eq!(status_line(SignOutCard::Sent), "Signing out…");
    }
}
