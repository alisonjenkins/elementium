//! The view: draws the prompt on a texture-backed quad, in the sign-in form's style. Needs the
//! render plugins.
//!
//! Bevy's text widget has no password mode, so, as in the sign-in form, each field's own text
//! is drawn transparent and bullets are shown over it.

use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::text::{EditableText, TextCursorStyle};
use bevy::ui::UiTargetCamera;
use bevy::ui_widgets::{Activate, Button, TextInput};

use super::{
    ForgetSavedSession, PassphraseField, PassphraseGate, PromptFields, RetryVault,
    SubmitPassphrase, view_model,
};
use crate::ui::fit::FitToView;
use crate::ui::focus::{FocusStop, UiFocus};
use crate::ui::focus_ring::{focus_on, ring};
use crate::ui::layout;
use crate::ui::panel::{
    Panel, PanelLook, PanelQuad, PanelSpec, ensure_scene_camera, spawn_panel_with,
};
use crate::ui::sign_in::mask;
use crate::ui::style::{FIELD_BACKGROUND, PRIMARY_BUTTON, SECONDARY_BUTTON, card, rounded};

const PANEL: PanelSpec = layout::PASSPHRASE;

/// After the chat panels' cameras (0 to 4), so its own camera is distinct.
const CAMERA_ORDER: isize = 5;

const FIELD_FONT: f32 = 30.0;
const LABEL_COLOR: Color = Color::srgb(0.75, 0.78, 0.9);
const ERROR_COLOR: Color = Color::srgb(1.0, 0.55, 0.5);
const PRIMARY: Color = PRIMARY_BUTTON;
const SECONDARY: Color = SECONDARY_BUTTON;

/// A piece of the prompt that follows the view model.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Title,
    Body,
    Error,
    /// The label on the main button.
    SubmitLabel,
    PassphraseBox,
    ConfirmBox,
    SubmitButton,
    ForgetButton,
    RetryButton,
}

/// The bullets drawn over the field of this kind.
#[derive(Component)]
struct MaskFor(PassphraseField);

#[derive(Component)]
struct PassphraseQuad;

/// The prompt's view. Needs the render plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct PassphraseViewPlugin;

impl Plugin for PassphraseViewPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, (ensure_scene_camera, spawn_view).chain())
            .add_systems(Update, (show_prompt, mask_fields, show_while_shut));
    }
}

fn font(size: f32) -> TextFont {
    TextFont {
        font: FontSource::sans_serif(),
        font_size: FontSize::Px(size),
        ..default()
    }
}

fn field(label: &str, kind: PassphraseField, part: Part) -> impl Bundle {
    (
        Node {
            flex_direction: FlexDirection::Column,
            row_gap: px(6),
            ..default()
        },
        part,
        children![
            (Text::new(label), font(24.0), TextColor(LABEL_COLOR)),
            (
                rounded(
                    Node {
                        width: px(780),
                        padding: px(10).all(),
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
                        // The bullets carry the text; the real characters stay invisible.
                        TextColor(Color::NONE),
                        TextCursorStyle::default(),
                        kind,
                    ),
                    (
                        Text::new(""),
                        font(FIELD_FONT),
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(10),
                            top: px(10),
                            ..default()
                        },
                        MaskFor(kind),
                    ),
                ],
            ),
        ],
    )
}

fn button(label: &str, color: Color, part: Part, stop: FocusStop) -> impl Bundle {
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
        part,
        ring(stop),
        children![(Text::new(label), font(30.0))],
    )
}

fn spawn_buttons(root: &mut ChildSpawnerCommands) {
    root.spawn((
        Button,
        rounded(
            Node {
                padding: UiRect::axes(px(28), px(14)),
                ..default()
            },
            14.0,
        ),
        BackgroundColor(PRIMARY),
        Part::SubmitButton,
        ring(FocusStop::PassphraseSubmit),
        children![(Text::new("Unlock"), font(30.0), Part::SubmitLabel)],
    ))
    .observe(
        |_: On<Activate>,
         mut submit: MessageWriter<SubmitPassphrase>,
         mut focus: ResMut<UiFocus>,
         mut input: ResMut<InputFocus>| {
            focus_on(&mut focus, &mut input, FocusStop::PassphraseSubmit);
            submit.write(SubmitPassphrase);
        },
    );
    root.spawn(button(
        "Forget saved sign-in",
        SECONDARY,
        Part::ForgetButton,
        FocusStop::PassphraseForget,
    ))
    .observe(
        |_: On<Activate>,
         mut forget: MessageWriter<ForgetSavedSession>,
         mut focus: ResMut<UiFocus>,
         mut input: ResMut<InputFocus>| {
            focus_on(&mut focus, &mut input, FocusStop::PassphraseForget);
            forget.write(ForgetSavedSession);
        },
    );
    root.spawn(button(
        "Try again",
        PRIMARY,
        Part::RetryButton,
        FocusStop::PassphraseRetry,
    ))
    .observe(
        |_: On<Activate>,
         mut retry: MessageWriter<RetryVault>,
         mut focus: ResMut<UiFocus>,
         mut input: ResMut<InputFocus>| {
            focus_on(&mut focus, &mut input, FocusStop::PassphraseRetry);
            retry.write(RetryVault);
        },
    );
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
        .insert((PassphraseQuad, FitToView(PANEL), Visibility::Hidden));
    let root = commands
        .spawn((
            card(Node {
                width: percent(100),
                height: percent(100),
                flex_direction: FlexDirection::Column,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                row_gap: px(20),
                ..default()
            }),
            UiTargetCamera(ui_camera),
        ))
        .id();
    commands.entity(root).with_children(|root| {
        root.spawn((Text::new(""), font(40.0), Part::Title));
        root.spawn((
            Text::new(""),
            font(24.0),
            TextColor(LABEL_COLOR),
            Part::Body,
        ));
        root.spawn(field(
            "Passphrase",
            PassphraseField::Passphrase,
            Part::PassphraseBox,
        ));
        root.spawn(field(
            "Repeat the passphrase",
            PassphraseField::Confirm,
            Part::ConfirmBox,
        ));
        spawn_buttons(root);
        root.spawn((
            Text::new(""),
            font(24.0),
            TextColor(ERROR_COLOR),
            Part::Error,
        ));
    });
}

/// Fill the prompt's texts and show the parts the view model asks for.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_prompt(
    gate: Option<Res<PassphraseGate>>,
    mut texts: Query<(&Part, &mut Text)>,
    mut nodes: Query<(&Part, &mut Node)>,
) {
    let Some(gate) = gate else { return };
    let shown = view_model(&gate.0);
    for (part, mut text) in &mut texts {
        let wanted = match part {
            Part::Title => shown.title,
            Part::Body => shown.body,
            Part::Error => shown.error.as_str(),
            Part::SubmitLabel => shown.submit.unwrap_or_default(),
            _ => continue,
        };
        if text.0 != wanted {
            wanted.clone_into(&mut text.0);
        }
    }
    for (part, mut node) in &mut nodes {
        let visible = match part {
            Part::PassphraseBox => shown.fields != PromptFields::None,
            Part::ConfirmBox => shown.fields == PromptFields::PassphraseAndConfirm,
            Part::SubmitButton => shown.submit.is_some(),
            Part::ForgetButton => shown.offers_forget,
            Part::RetryButton => shown.offers_retry,
            _ => continue,
        };
        let wanted = if visible {
            Display::Flex
        } else {
            Display::None
        };
        if node.display != wanted {
            node.display = wanted;
        }
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn mask_fields(
    fields: Query<(&PassphraseField, &EditableText)>,
    mut overlays: Query<(&MaskFor, &mut Text)>,
) {
    for (kind, mut bullets) in &mut overlays {
        let chars = fields
            .iter()
            .find(|(field, _)| **field == kind.0)
            .map_or(0, |(_, input)| input.value().to_string().chars().count());
        let wanted = mask(chars);
        if bullets.0 != wanted {
            bullets.0 = wanted;
        }
    }
}

/// The prompt is on screen exactly while the store is shut.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_while_shut(
    gate: Option<Res<PassphraseGate>>,
    mut quads: Query<&mut Visibility, (With<PassphraseQuad>, With<PanelQuad>)>,
) {
    let shut = gate.is_some_and(|gate| !gate.0.is_open());
    let wanted = if shut {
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
