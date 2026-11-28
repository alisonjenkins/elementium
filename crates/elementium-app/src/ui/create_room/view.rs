//! The view: a glass card in front of the chat while the dialog is open. Needs the render
//! plugins.

use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::text::{EditableText, TextCursorStyle};
use bevy::ui::UiTargetCamera;
use bevy::ui_widgets::{Activate, Button, TextInput};
use elementium_client::RoomPrivacy;

use super::{CancelCreateRoom, CreateRoomField, CreateRoomForm, SubmitCreateRoom, flipped};
use crate::client_bridge::{AuthState, CreateRoomFlow};
use crate::ui::fit::FitToView;
use crate::ui::focus::{FocusStop, OpenPanels, UiFocus};
use crate::ui::focus_ring::{focus_on, ring};
use crate::ui::layout::OVERLAY_Z;
use crate::ui::panel::{Panel, PanelLook, PanelQuad, PanelSpec, spawn_panel_with};
use crate::ui::style::{
    FIELD_BACKGROUND, MUTED_TEXT, PRIMARY_BUTTON, SECONDARY_BUTTON, SELECTED_ROW, card, rounded,
};

/// Centred, a little in front of the other overlays so it covers them.
const PANEL: PanelSpec = PanelSpec {
    pixels: UVec2::new(960, 760),
    world: Vec2::new(1.2, 0.95),
    transform: Transform::from_xyz(0.0, 0.0, OVERLAY_Z + 0.05),
};

/// After every other panel's camera, so its texture is drawn last.
const CAMERA_ORDER: isize = 9;

const TITLE_FONT: f32 = 40.0;
const FIELD_FONT: f32 = 30.0;
const LABEL_FONT: f32 = 24.0;
const ERROR_COLOR: Color = Color::srgb(1.0, 0.55, 0.5);
/// Solid: the dialog sits over the busy chat, which would otherwise read through it.
const DIALOG_BACKGROUND: Color = Color::srgb(0.03, 0.05, 0.14);

#[derive(Component)]
struct CreateRoomQuad;

/// One half of the privacy switch.
#[derive(Component)]
struct PrivacyOption(RoomPrivacy);

#[derive(Component)]
struct PrivacyHint;

#[derive(Component)]
struct StatusText;

/// The create-room dialog's view. Needs the render plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct CreateRoomViewPlugin;

impl Plugin for CreateRoomViewPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, spawn_view)
            .add_systems(Update, (show_privacy, show_status, show_when_open));
    }
}

fn font(size: f32) -> TextFont {
    TextFont {
        font: FontSource::sans_serif(),
        font_size: FontSize::Px(size),
        ..default()
    }
}

fn field(label: &str, kind: CreateRoomField) -> impl Bundle {
    (
        Node {
            flex_direction: FlexDirection::Column,
            row_gap: px(6),
            ..default()
        },
        children![
            (Text::new(label), font(LABEL_FONT), TextColor(MUTED_TEXT)),
            (
                rounded(
                    Node {
                        width: px(840),
                        padding: px(10).all(),
                        ..default()
                    },
                    10.0,
                ),
                BackgroundColor(FIELD_BACKGROUND),
                children![(
                    Node {
                        width: percent(100),
                        ..default()
                    },
                    TextInput,
                    bevy::input_focus::tab_navigation::TabIndex(0),
                    EditableText::new(""),
                    TextLayout::no_wrap(),
                    font(FIELD_FONT),
                    TextColor(Color::WHITE),
                    TextCursorStyle::default(),
                    kind,
                )],
            ),
        ],
    )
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

fn privacy_option(privacy: RoomPrivacy) -> impl Bundle {
    let label = match privacy {
        RoomPrivacy::Private => "Private",
        RoomPrivacy::Public => "Public",
    };
    (
        rounded(
            Node {
                padding: UiRect::axes(px(24), px(10)),
                ..default()
            },
            10.0,
        ),
        BackgroundColor(Color::NONE),
        PrivacyOption(privacy),
        children![(Text::new(label), font(FIELD_FONT))],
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
        .insert((CreateRoomQuad, FitToView(PANEL), Visibility::Hidden));
    let root = commands
        .spawn((
            card(Node {
                width: percent(100),
                height: percent(100),
                flex_direction: FlexDirection::Column,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                row_gap: px(18),
                ..default()
            }),
            UiTargetCamera(ui_camera),
        ))
        .insert(BackgroundColor(DIALOG_BACKGROUND))
        .id();
    commands.entity(root).with_children(|root| {
        root.spawn((Text::new("Create a room"), font(TITLE_FONT)));
        root.spawn(field("Name", CreateRoomField::Name));
        root.spawn(field("Topic (optional)", CreateRoomField::Topic));
        root.spawn((
            Button,
            rounded(
                Node {
                    padding: px(4).all(),
                    column_gap: px(4),
                    ..default()
                },
                14.0,
            ),
            BackgroundColor(FIELD_BACKGROUND),
            ring(FocusStop::CreateRoomPrivacy),
            children![
                privacy_option(RoomPrivacy::Private),
                privacy_option(RoomPrivacy::Public),
            ],
        ))
        .observe(
            |_: On<Activate>,
             mut form: ResMut<CreateRoomForm>,
             mut focus: ResMut<UiFocus>,
             mut input: ResMut<InputFocus>| {
                focus_on(&mut focus, &mut input, FocusStop::CreateRoomPrivacy);
                form.privacy = flipped(form.privacy);
            },
        );
        root.spawn((
            Text::new(""),
            font(LABEL_FONT),
            TextColor(MUTED_TEXT),
            PrivacyHint,
        ));
        spawn_buttons(root);
        root.spawn((
            Text::new(""),
            font(LABEL_FONT),
            TextColor(ERROR_COLOR),
            StatusText,
        ));
        root.spawn((
            Text::new("Tab moves, Enter creates, Escape cancels."),
            font(LABEL_FONT),
            TextColor(MUTED_TEXT),
        ));
    });
}

fn spawn_buttons(root: &mut ChildSpawnerCommands) {
    root.spawn(Node {
        column_gap: px(16),
        margin: px(6).top(),
        ..default()
    })
    .with_children(|row| {
        row.spawn((
            button("Create room", PRIMARY_BUTTON),
            ring(FocusStop::CreateRoomSubmit),
        ))
        .observe(
            |_: On<Activate>,
             mut submit: MessageWriter<SubmitCreateRoom>,
             mut focus: ResMut<UiFocus>,
             mut input: ResMut<InputFocus>| {
                focus_on(&mut focus, &mut input, FocusStop::CreateRoomSubmit);
                submit.write(SubmitCreateRoom);
            },
        );
        row.spawn((
            button("Cancel", SECONDARY_BUTTON),
            ring(FocusStop::CreateRoomCancel),
        ))
        .observe(
            |_: On<Activate>, mut cancel: MessageWriter<CancelCreateRoom>| {
                cancel.write(CancelCreateRoom);
            },
        );
    });
}

const fn privacy_hint(privacy: RoomPrivacy) -> &'static str {
    match privacy {
        RoomPrivacy::Private => "Invite only. Messages are end-to-end encrypted.",
        RoomPrivacy::Public => "Listed in the room directory: anyone can join. Not encrypted.",
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_privacy(
    form: Res<CreateRoomForm>,
    mut options: Query<(&PrivacyOption, &mut BackgroundColor)>,
    mut hint: Single<&mut Text, With<PrivacyHint>>,
) {
    if !form.is_changed() {
        return;
    }
    for (option, mut fill) in &mut options {
        let wanted = if option.0 == form.privacy {
            SELECTED_ROW
        } else {
            Color::NONE
        };
        if fill.0 != wanted {
            fill.0 = wanted;
        }
    }
    let wanted = privacy_hint(form.privacy);
    if hint.0 != wanted {
        wanted.clone_into(&mut hint.0);
    }
}

/// The line under the buttons: the form's problem, then progress, then the server's refusal.
fn status_line(form: &CreateRoomForm, flow: &CreateRoomFlow) -> String {
    match (form.error, &flow.error) {
        (Some(error), _) => error.to_string(),
        _ if flow.busy => "Creating the room...".to_owned(),
        (None, Some(error)) => error.to_string(),
        (None, None) => String::new(),
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_status(
    form: Res<CreateRoomForm>,
    flow: Res<CreateRoomFlow>,
    mut text: Single<&mut Text, With<StatusText>>,
) {
    let wanted = status_line(&form, &flow);
    if text.0 != wanted {
        text.0 = wanted;
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_when_open(
    auth: Res<AuthState>,
    panels: Res<OpenPanels>,
    mut quads: Query<&mut Visibility, (With<CreateRoomQuad>, With<PanelQuad>)>,
) {
    let shown = panels.create_room && matches!(*auth, AuthState::SignedIn(_));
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
