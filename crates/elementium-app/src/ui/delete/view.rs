//! The view: a solid card in front of the chat while the delete card is open. Needs the render
//! plugins.

use bevy::prelude::*;
use bevy::ui::UiTargetCamera;
use bevy::ui_widgets::{Activate, Button};

use super::{CancelDelete, ConfirmDelete, PendingDelete};
use crate::ui::fit::FitToView;
use crate::ui::focus::OpenPanels;
use crate::ui::layout::OVERLAY_Z;
use crate::ui::panel::{Panel, PanelLook, PanelQuad, PanelSpec, spawn_panel_with};
use crate::ui::style::{MUTED_TEXT, SECONDARY_BUTTON, card, rounded};

/// Centred, in front of the other dialogs' depth so it covers the chat.
const PANEL: PanelSpec = PanelSpec {
    pixels: UVec2::new(960, 480),
    world: Vec2::new(1.2, 0.6),
    transform: Transform::from_xyz(0.0, 0.0, OVERLAY_Z + 0.08),
};

/// After the other dialogs' cameras, so its texture is drawn last.
const CAMERA_ORDER: isize = 15;

const TITLE_FONT: f32 = 40.0;
const BODY_FONT: f32 = 28.0;
const HINT_FONT: f32 = 24.0;
/// Solid: the card sits over the busy chat, which would otherwise read through it.
const CARD_FILL: Color = Color::srgb(0.03, 0.05, 0.14);
const DELETE_BUTTON: Color = Color::srgb(0.78, 0.22, 0.32);

/// The card's title.
pub const TITLE: &str = "Delete this message?";
/// The line under the buttons.
pub const HINT: &str = "Enter deletes, Escape cancels. Deleting cannot be undone.";

#[derive(Component)]
struct DeleteQuad;

#[derive(Component)]
struct PreviewText;

/// The delete card's view. Needs the render plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct DeleteViewPlugin;

impl Plugin for DeleteViewPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, spawn_view)
            .add_systems(Update, (show_preview, show_when_open));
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
        .insert((DeleteQuad, FitToView(PANEL), Visibility::Hidden));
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
        root.spawn((Text::new(TITLE), font(TITLE_FONT)));
        root.spawn((
            Text::new(""),
            font(BODY_FONT),
            TextColor(MUTED_TEXT),
            Node {
                max_width: px(860),
                ..default()
            },
            PreviewText,
        ));
        root.spawn(Node {
            column_gap: px(16),
            margin: px(6).top(),
            ..default()
        })
        .with_children(|row| {
            row.spawn(button("Delete", DELETE_BUTTON)).observe(
                |_: On<Activate>, mut confirms: MessageWriter<ConfirmDelete>| {
                    confirms.write(ConfirmDelete);
                },
            );
            row.spawn(button("Cancel", SECONDARY_BUTTON)).observe(
                |_: On<Activate>, mut cancels: MessageWriter<CancelDelete>| {
                    cancels.write(CancelDelete);
                },
            );
        });
        root.spawn((Text::new(HINT), font(HINT_FONT), TextColor(MUTED_TEXT)));
    });
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_preview(pending: Res<PendingDelete>, mut previews: Query<&mut Text, With<PreviewText>>) {
    if !pending.is_changed() {
        return;
    }
    let Some(delete) = &pending.0 else {
        return;
    };
    for mut text in &mut previews {
        if text.0 != delete.preview {
            text.0.clone_from(&delete.preview);
        }
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_when_open(
    panels: Res<OpenPanels>,
    mut quads: Query<&mut Visibility, (With<DeleteQuad>, With<PanelQuad>)>,
) {
    let wanted = if panels.delete_confirm {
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
