//! The view: draws the panel on a texture-backed quad. Needs the render plugins.

use bevy::input_focus::{AutoFocus, InputFocus};
use bevy::prelude::*;
use bevy::text::{EditableText, TextCursorStyle};
use bevy::ui::UiTargetCamera;
use bevy::ui_widgets::{Activate, Button, TextInput};

use super::{SignInField, SignInFormError, SubmitSignIn, SubmitSso, mask};
use crate::client_bridge::{AuthState, SignInError};
use crate::ui::fit::FitToView;
use crate::ui::focus::{FocusStop, UiFocus};
use crate::ui::focus_ring::{focus_on, ring};
use crate::ui::layout;
use crate::ui::panel::{
    Panel, PanelLook, PanelQuad, PanelSpec, ensure_scene_camera, spawn_panel_with,
};
use crate::ui::passphrase::PassphraseGate;
use crate::ui::style::{FIELD_BACKGROUND, PRIMARY_BUTTON, SECONDARY_BUTTON, card, rounded};

const PANEL: PanelSpec = layout::SIGN_IN;

const FIELD_FONT: f32 = 30.0;
const LABEL_COLOR: Color = Color::srgb(0.75, 0.78, 0.9);

const ERROR_COLOR: Color = Color::srgb(1.0, 0.55, 0.5);

/// The overlay that shows bullets for the field of this kind. Only the password's is filled.
#[derive(Component)]
struct MaskFor(SignInField);

#[derive(Component)]
struct ErrorText;

/// The form's UI root.
#[derive(Component)]
struct FormRoot;

#[derive(Component)]
struct SignInQuad;

/// Where the last signed-in homeserver is remembered, so the form offers it again after a
/// sign-out. `None` (the default, as in tests and previews) offers [`DEFAULT_SERVER`].
#[derive(Resource, Debug, Clone, Default)]
pub struct RememberedServer(pub Option<crate::session_meta::SessionMetaFile>);

/// The server the form offers when none is remembered.
pub const DEFAULT_SERVER: &str = "https://matrix.org";

/// The server field's starting value: the remembered server, else [`DEFAULT_SERVER`].
#[must_use]
pub fn initial_server(remembered: &RememberedServer) -> String {
    remembered
        .0
        .as_ref()
        .and_then(crate::session_meta::SessionMetaFile::last_homeserver)
        .unwrap_or_else(|| DEFAULT_SERVER.to_owned())
}

/// The sign-in panel's view. Needs the render plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct SignInViewPlugin;

impl Plugin for SignInViewPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<RememberedServer>()
            .add_systems(Startup, (ensure_scene_camera, spawn_view).chain())
            .add_systems(
                Update,
                (
                    focus_first_field,
                    remove_form_when_signed_in,
                    restore_form_when_signed_out,
                    mask_password,
                    show_error,
                    show_only_when_signed_out,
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

fn field(label: &str, kind: SignInField, initial: &str) -> impl Bundle {
    let masked = kind == SignInField::Password;
    let text_color = if masked {
        // The bullets next to it carry the text; the real characters stay invisible.
        Color::NONE
    } else {
        Color::WHITE
    };
    (
        Node {
            flex_direction: FlexDirection::Column,
            row_gap: px(6),
            ..default()
        },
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
                        EditableText::new(initial),
                        TextLayout::no_wrap(),
                        font(FIELD_FONT),
                        TextColor(text_color),
                        TextCursorStyle::default(),
                        kind,
                    ),
                    // Only the password's overlay is ever filled in (with bullets).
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

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn spawn_view(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    remembered: Res<RememberedServer>,
) {
    let Panel { ui_camera, quad } = spawn_panel_with(
        &mut commands,
        &mut images,
        &mut meshes,
        &mut materials,
        PANEL,
        0,
        PanelLook::Glass,
    );
    commands.entity(quad).insert((SignInQuad, FitToView(PANEL)));
    commands.insert_resource(FormCamera(ui_camera));
    spawn_form(&mut commands, ui_camera, &initial_server(&remembered));
}

/// The camera the sign-in panel's UI draws through, so a form spawned later lands on the panel.
#[derive(Resource, Clone, Copy)]
struct FormCamera(Entity);

/// The form, drawn on the sign-in panel through `ui_camera`.
fn spawn_form(commands: &mut Commands, ui_camera: Entity, server: &str) {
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
            FormRoot,
        ))
        .id();
    commands.entity(root).with_children(|root| {
        root.spawn((Text::new("Sign in to Matrix"), font(40.0)));
        root.spawn(field(
            "Server",
            SignInField::Homeserver,
            server,
        ));
        root.spawn(field("User name", SignInField::Username, ""));
        root.spawn(field("Password", SignInField::Password, ""));
        root.spawn(Node {
            column_gap: px(16),
            margin: px(6).top(),
            ..default()
        })
        .with_children(|row| {
            row.spawn((
                button("Sign in", PRIMARY_BUTTON),
                ring(FocusStop::SignInButton),
            ))
            .observe(
                |_: On<Activate>,
                 mut submit: MessageWriter<SubmitSignIn>,
                 mut focus: ResMut<UiFocus>,
                 mut input: ResMut<InputFocus>| {
                    focus_on(&mut focus, &mut input, FocusStop::SignInButton);
                    submit.write(SubmitSignIn);
                },
            );
            // Beside the password button: the server field is all this one needs.
            row.spawn((
                button("Sign in with SSO", SECONDARY_BUTTON),
                ring(FocusStop::SignInSsoButton),
            ))
            .observe(
                |_: On<Activate>,
                 mut submit: MessageWriter<SubmitSso>,
                 mut focus: ResMut<UiFocus>,
                 mut input: ResMut<InputFocus>| {
                    focus_on(&mut focus, &mut input, FocusStop::SignInSsoButton);
                    submit.write(SubmitSso);
                },
            );
        });
        root.spawn((Text::new(""), font(24.0), TextColor(ERROR_COLOR), ErrorText));
    });
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn mask_password(
    fields: Query<(&SignInField, &EditableText)>,
    mut overlays: Query<(&MaskFor, &mut Text)>,
) {
    let chars = fields
        .iter()
        .find(|(field, _)| **field == SignInField::Password)
        .map_or(0, |(_, input)| input.value().to_string().chars().count());
    let wanted = mask(chars);
    for (kind, mut bullets) in &mut overlays {
        if kind.0 == SignInField::Password && bullets.0 != wanted {
            bullets.0.clone_from(&wanted);
        }
    }
}

/// The first field takes focus when it appears, so typing works at once.
fn focus_first_field(
    mut commands: Commands,
    fields: Query<(Entity, &SignInField), Added<SignInField>>,
) {
    for (entity, kind) in &fields {
        if *kind == SignInField::Homeserver {
            commands.entity(entity).insert(AutoFocus);
        }
    }
}

/// Once signed in the form is gone, so its fields stop taking the keyboard.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn remove_form_when_signed_in(
    mut commands: Commands,
    auth: Res<AuthState>,
    roots: Query<Entity, With<FormRoot>>,
    focus: Option<ResMut<InputFocus>>,
) {
    if !matches!(*auth, AuthState::SignedIn(_)) || roots.is_empty() {
        return;
    }
    for root in &roots {
        commands.entity(root).despawn();
    }
    if let Some(mut focus) = focus {
        focus.clear();
    }
}

/// After signing out the form comes back, empty but for the last server signed in to. Without
/// this the panel stayed blank until a restart.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn restore_form_when_signed_out(
    mut commands: Commands,
    auth: Res<AuthState>,
    camera: Option<Res<FormCamera>>,
    roots: Query<(), With<FormRoot>>,
    remembered: Res<RememberedServer>,
) {
    if !matches!(*auth, AuthState::SignedOut) || !roots.is_empty() {
        return;
    }
    if let Some(camera) = camera {
        spawn_form(&mut commands, camera.0, &initial_server(&remembered));
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_error(
    form: Res<SignInFormError>,
    server: Res<SignInError>,
    mut text: Single<&mut Text, With<ErrorText>>,
) {
    let wanted = form.0.map_or_else(
        || {
            server
                .0
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default()
        },
        |error| error.to_string(),
    );
    if text.0 != wanted {
        text.0 = wanted;
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_only_when_signed_out(
    auth: Res<AuthState>,
    gate: Option<Res<PassphraseGate>>,
    mut quads: Query<&mut Visibility, (With<SignInQuad>, With<PanelQuad>)>,
) {
    let shut = gate.is_some_and(|gate| !gate.0.is_open());
    let wanted = if shut || matches!(*auth, AuthState::SignedIn(_)) {
        Visibility::Hidden
    } else {
        Visibility::Inherited
    };
    for mut visibility in &mut quads {
        if *visibility != wanted {
            *visibility = wanted;
        }
    }
}
