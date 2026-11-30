//! The view: draws the recovery panel as a glass card on a texture-backed quad. Needs the render
//! plugins.
//!
//! Bevy's text widget has no password mode, so, as in the sign-in form, the field's own text is
//! drawn transparent and bullets are shown over it.

use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::text::{EditableText, TextCursorStyle};
use bevy::ui::UiTargetCamera;
use bevy::ui_widgets::{Activate, Button, TextInput};

use super::{RecoveryAction, RecoveryActionPicked, RecoveryInput, RecoverySelection, view_model};
use crate::client_bridge::{AuthState, RecoveryFlow};
use crate::ui::focus::{FocusStop, OpenPanels, UiFocus};
use crate::ui::layout;
use crate::ui::panel::{
    Panel, PanelLook, PanelQuad, PanelSpec, ensure_scene_camera, spawn_panel_with,
};
use crate::ui::sign_in::mask;
use crate::ui::style::{
    ACCENT, EDGE_COLOR, FIELD_BACKGROUND, MUTED_TEXT, PRIMARY_BUTTON, SECONDARY_BUTTON, card,
    rounded,
};

const PANEL: PanelSpec = layout::RECOVERY;
const CAMERA_ORDER: isize = 4;

const EYEBROW_FONT: f32 = 20.0;
const TITLE_FONT: f32 = 38.0;
const BODY_FONT: f32 = 24.0;
const FIELD_FONT: f32 = 28.0;
const KEY_FONT: f32 = 30.0;
const BUTTON_FONT: f32 = 26.0;
const HINT_FONT: f32 = 19.0;
const ERROR_COLOR: Color = Color::srgb(1.0, 0.55, 0.5);
/// Solid: the panel sits over the busy chat, which would otherwise read through it.
const DIALOG_BACKGROUND: Color = Color::srgb(0.03, 0.05, 0.14);
const CONTENT_WIDTH: f32 = 720.0;

#[derive(Component)]
struct HeadlineText;

#[derive(Component)]
struct DetailsText;

#[derive(Component)]
struct ErrorText;

#[derive(Component)]
struct KeyBox;

#[derive(Component)]
struct KeyText;

#[derive(Component)]
struct FieldLabel;

#[derive(Component)]
struct MaskText;

#[derive(Component)]
struct InputBox;

#[derive(Component)]
struct ActionRow;

/// One action's button; the index is its place in [`super::RecoveryView::actions`].
#[derive(Component)]
struct ActionButton {
    index: usize,
}

#[derive(Component)]
struct RecoveryQuad;

/// The recovery panel's view. Needs the render plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct RecoveryViewPlugin;

impl Plugin for RecoveryViewPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, (ensure_scene_camera, spawn_view).chain())
            .add_systems(
                Update,
                (
                    show_text,
                    (show_buttons, show_selection).chain(),
                    show_key,
                    mask_input,
                    show_when_open,
                ),
            );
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
        .insert((RecoveryQuad, Visibility::Hidden));
    let root = commands
        .spawn((
            card(Node {
                width: percent(100),
                height: percent(100),
                flex_direction: FlexDirection::Column,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                padding: px(32).all(),
                row_gap: px(16),
                ..default()
            }),
            UiTargetCamera(ui_camera),
        ))
        .insert(BackgroundColor(DIALOG_BACKGROUND))
        .id();
    commands.entity(root).with_children(|root| {
        root.spawn((
            Text::new("ENCRYPTION"),
            font(EYEBROW_FONT),
            TextColor(ACCENT),
        ));
        root.spawn((Text::new(""), font(TITLE_FONT), HeadlineText));
        root.spawn((
            Text::new(""),
            font(BODY_FONT),
            TextColor(MUTED_TEXT),
            TextLayout::justify(Justify::Center),
            Node {
                max_width: px(CONTENT_WIDTH),
                ..default()
            },
            DetailsText,
        ));
        root.spawn((
            rounded(
                Node {
                    width: px(CONTENT_WIDTH),
                    padding: px(16).all(),
                    justify_content: JustifyContent::Center,
                    display: Display::None,
                    ..default()
                },
                12.0,
            ),
            BackgroundColor(FIELD_BACKGROUND),
            KeyBox,
            children![(
                Text::new(""),
                TextFont {
                    font: FontSource::monospace(),
                    font_size: FontSize::Px(KEY_FONT),
                    ..default()
                },
                TextLayout::justify(Justify::Center),
                KeyText,
            )],
        ));
        spawn_field(root);
        root.spawn((
            Text::new(""),
            font(BODY_FONT),
            TextColor(ERROR_COLOR),
            ErrorText,
        ));
        root.spawn((
            Node {
                column_gap: px(14),
                row_gap: px(12),
                flex_wrap: FlexWrap::Wrap,
                justify_content: JustifyContent::Center,
                margin: px(6).top(),
                max_width: px(CONTENT_WIDTH),
                ..default()
            },
            ActionRow,
        ));
        root.spawn((
            Text::new("Up and Down choose, Enter picks, Tab moves on, Ctrl+Alt+Shift+R closes."),
            font(HINT_FONT),
            TextColor(MUTED_TEXT),
        ));
    });
}

fn spawn_field(root: &mut ChildSpawnerCommands) {
    root.spawn((
        Node {
            flex_direction: FlexDirection::Column,
            row_gap: px(6),
            display: Display::None,
            ..default()
        },
        InputBox,
    ))
    .with_children(|column| {
        column.spawn((
            Text::new(""),
            font(HINT_FONT),
            TextColor(MUTED_TEXT),
            FieldLabel,
        ));
        column.spawn((
            rounded(
                Node {
                    width: px(CONTENT_WIDTH),
                    padding: px(12).all(),
                    ..default()
                },
                10.0,
            ),
            BackgroundColor(FIELD_BACKGROUND),
            children![
                (
                    Node {
                        width: percent(100),
                        ..default()
                    },
                    TextInput,
                    bevy::input_focus::tab_navigation::TabIndex(0),
                    EditableText::new(""),
                    TextLayout::no_wrap(),
                    font(FIELD_FONT),
                    TextColor(Color::NONE),
                    TextCursorStyle::default(),
                    RecoveryInput,
                ),
                (
                    Text::new(""),
                    font(FIELD_FONT),
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(12),
                        top: px(12),
                        ..default()
                    },
                    MaskText,
                ),
            ],
        ));
    });
}

fn action_button(action: RecoveryAction, index: usize) -> impl Bundle {
    (
        Button,
        rounded(
            Node {
                padding: UiRect::axes(px(26), px(12)),
                ..default()
            },
            14.0,
        ),
        BackgroundColor(SECONDARY_BUTTON),
        ActionButton { index },
        children![(Text::new(action.label()), font(BUTTON_FONT))],
    )
}

/// A click picks the action as Enter would, and gives the panel the keys again.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]
fn picked_by_click(
    activate: On<Activate>,
    buttons: Query<&ActionButton>,
    flow: Res<RecoveryFlow>,
    fields: Query<Entity, With<RecoveryInput>>,
    mut selection: ResMut<RecoverySelection>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
    mut picked: MessageWriter<RecoveryActionPicked>,
) {
    let Ok(button) = buttons.get(activate.event_target()) else {
        return;
    };
    let Some(action) = view_model(&flow).actions.get(button.index).copied() else {
        return;
    };
    selection.set_if_neq(RecoverySelection(button.index));
    focus.stop = FocusStop::Recovery;
    if let Some(field) = fields.iter().next() {
        *input = InputFocus::from_entity(field);
    }
    picked.write(RecoveryActionPicked(action));
}

/// What the flow says, and which field label and boxes show.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value, clippy::type_complexity)]
fn show_text(
    flow: Res<RecoveryFlow>,
    mut texts: ParamSet<(
        Single<&mut Text, With<HeadlineText>>,
        Single<&mut Text, With<DetailsText>>,
        Single<&mut Text, With<ErrorText>>,
        Single<&mut Text, With<FieldLabel>>,
    )>,
    mut boxes: ParamSet<(
        Single<&mut Node, With<InputBox>>,
        Single<&mut Node, With<KeyBox>>,
    )>,
) {
    if !flow.is_changed() {
        return;
    }
    let view = view_model(&flow);
    view.headline.clone_into(&mut texts.p0().0);
    texts.p1().0 = view.lines.join("\n");
    texts.p2().0 = view.error.clone().unwrap_or_default();
    let label = if view.actions.contains(&RecoveryAction::Restore) {
        "Recovery key or passphrase"
    } else {
        "Passphrase (optional)"
    };
    label.clone_into(&mut texts.p3().0);
    boxes.p0().display = shown(view.shows_input);
    boxes.p1().display = shown(view.shows_key);
}

const fn shown(visible: bool) -> Display {
    if visible {
        Display::Flex
    } else {
        Display::None
    }
}

/// One button per action, rebuilt only when the set of actions changes.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_buttons(
    mut commands: Commands,
    flow: Res<RecoveryFlow>,
    row: Single<Entity, With<ActionRow>>,
    mut shown: Local<Option<Vec<RecoveryAction>>>,
) {
    if !flow.is_changed() && shown.is_some() {
        return;
    }
    let actions = view_model(&flow).actions;
    if shown.as_ref() == Some(&actions) {
        return;
    }
    let row = *row;
    commands.entity(row).despawn_children();
    commands.entity(row).with_children(|row| {
        for (index, action) in actions.iter().copied().enumerate() {
            row.spawn(action_button(action, index))
                .observe(picked_by_click);
        }
    });
    *shown = Some(actions);
}

/// The keyboard's choice is the filled, edged button.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_selection(
    selection: Res<RecoverySelection>,
    mut buttons: Query<(&ActionButton, &mut BackgroundColor, &mut BorderColor)>,
) {
    for (button, mut fill, mut edge) in &mut buttons {
        let chosen = button.index == selection.0;
        let wanted_fill = if chosen {
            PRIMARY_BUTTON
        } else {
            SECONDARY_BUTTON
        };
        let wanted_edge = BorderColor::all(if chosen { ACCENT } else { EDGE_COLOR });
        if fill.0 != wanted_fill {
            fill.0 = wanted_fill;
        }
        if *edge != wanted_edge {
            *edge = wanted_edge;
        }
    }
}

/// The new key is on screen only while the flow holds it; the text is replaced with nothing
/// the frame the user dismisses it.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_key(flow: Res<RecoveryFlow>, mut text: Single<&mut Text, With<KeyText>>) {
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
