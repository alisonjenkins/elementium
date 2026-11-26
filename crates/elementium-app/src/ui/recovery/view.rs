//! The view: draws the recovery panel on a texture-backed quad. Needs the render plugins.
//!
//! Bevy's text widget has no password mode, so, as in the sign-in form, the field's own text is
//! drawn transparent and bullets are shown beside it.

use bevy::prelude::*;
use bevy::text::{EditableText, TextCursorStyle};
use bevy::ui::UiTargetCamera;
use bevy::ui_widgets::TextInput;

use super::{RecoveryInput, RecoverySelection, view_model};
use crate::client_bridge::{AuthState, RecoveryFlow};
use crate::ui::focus::OpenPanels;
use crate::ui::panel::{Panel, PanelQuad, PanelSpec, ensure_scene_camera, spawn_panel};
use crate::ui::sign_in::mask;

const PANEL: PanelSpec = PanelSpec {
    pixels: UVec2::new(800, 800),
    world: Vec2::new(0.9, 0.9),
    transform: Transform::from_xyz(0.3, -0.1, 0.45),
};

const TITLE_FONT: f32 = 34.0;
const BODY_FONT: f32 = 26.0;
const HINT_FONT: f32 = 20.0;
const HINT_COLOR: Color = Color::srgb(0.6, 0.72, 1.0);
const FIELD_BACKGROUND: Color = Color::srgb(0.16, 0.17, 0.24);

#[derive(Component)]
struct BodyText;

#[derive(Component)]
struct ActionsText;

#[derive(Component)]
struct KeyText;

#[derive(Component)]
struct MaskText;

#[derive(Component)]
struct InputBox;

#[derive(Component)]
struct RecoveryQuad;

type BodyFilter = (With<BodyText>, Without<ActionsText>, Without<KeyText>);
type ActionsFilter = (With<ActionsText>, Without<BodyText>, Without<KeyText>);
type KeyFilter = (With<KeyText>, Without<BodyText>, Without<ActionsText>);

/// The recovery panel's view. Needs the render plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct RecoveryViewPlugin;

impl Plugin for RecoveryViewPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, (ensure_scene_camera, spawn_view).chain())
            .add_systems(Update, (show_text, show_key, mask_input, show_when_open));
    }
}

fn font(size: f32) -> TextFont {
    TextFont {
        font: FontSource::sans_serif(),
        font_size: FontSize::Px(size),
        ..default()
    }
}

fn spawn_view(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let Panel { ui_camera, quad } = spawn_panel(
        &mut commands,
        &mut images,
        &mut meshes,
        &mut materials,
        PANEL,
        4,
    );
    commands
        .entity(quad)
        .insert((RecoveryQuad, Visibility::Hidden));
    commands.spawn((
        Node {
            width: percent(100),
            height: percent(100),
            flex_direction: FlexDirection::Column,
            padding: px(20).all(),
            row_gap: px(16),
            ..default()
        },
        UiTargetCamera(ui_camera),
        children![
            (Text::new("Recovery key and key backup"), font(TITLE_FONT)),
            (Text::new(""), font(BODY_FONT), BodyText),
            (Text::new(""), font(BODY_FONT), KeyText),
            (
                Node {
                    width: percent(100),
                    padding: px(10).all(),
                    display: Display::None,
                    ..default()
                },
                BackgroundColor(FIELD_BACKGROUND),
                InputBox,
                children![
                    (
                        Node {
                            width: percent(100),
                            ..default()
                        },
                        TextInput,
                        EditableText::new(""),
                        TextLayout::no_wrap(),
                        font(BODY_FONT),
                        TextColor(Color::NONE),
                        TextCursorStyle::default(),
                        RecoveryInput,
                    ),
                    (
                        Text::new(""),
                        font(BODY_FONT),
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(10),
                            top: px(10),
                            ..default()
                        },
                        MaskText,
                    ),
                ],
            ),
            (Text::new(""), font(BODY_FONT), ActionsText),
            (
                Text::new(
                    "Type a key or passphrase above. Up and Down choose, Enter picks, \
                     Tab moves to the next panel."
                ),
                font(HINT_FONT),
                TextColor(HINT_COLOR)
            ),
        ],
    ));
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_text(
    flow: Res<RecoveryFlow>,
    selection: Res<RecoverySelection>,
    mut body: Single<&mut Text, BodyFilter>,
    mut actions: Single<&mut Text, ActionsFilter>,
    mut input_box: Single<&mut Node, With<InputBox>>,
) {
    if !(flow.is_changed() || selection.is_changed()) {
        return;
    }
    let view = view_model(&flow);
    body.0 = view.lines.join("\n");
    actions.0 = view
        .actions
        .iter()
        .enumerate()
        .map(|(index, action)| {
            let marker = if index == selection.0 { ">" } else { " " };
            format!("{marker} {}", action.label())
        })
        .collect::<Vec<_>>()
        .join("\n");
    input_box.display = if view.shows_input {
        Display::Flex
    } else {
        Display::None
    };
}

/// The new key is on screen only while the flow holds it; the text is replaced with nothing
/// the frame the user dismisses it.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_key(flow: Res<RecoveryFlow>, mut text: Single<&mut Text, KeyFilter>) {
    if !flow.is_changed() {
        return;
    }
    match &flow.new_key {
        Some(key) => key.expose().clone_into(&mut text.0),
        None if !text.0.is_empty() => text.0.clear(),
        None => {}
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn mask_input(
    inputs: Query<&EditableText, With<RecoveryInput>>,
    mut overlay: Single<&mut Text, With<MaskText>>,
) {
    let chars = inputs
        .iter()
        .next()
        .map_or(0, |input| input.value().to_string().chars().count());
    let wanted = mask(chars);
    if overlay.0 != wanted {
        overlay.0 = wanted;
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_when_open(
    auth: Res<AuthState>,
    panels: Res<OpenPanels>,
    mut quads: Query<&mut Visibility, (With<RecoveryQuad>, With<PanelQuad>)>,
) {
    let shown = panels.recovery && matches!(*auth, AuthState::SignedIn(_));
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
