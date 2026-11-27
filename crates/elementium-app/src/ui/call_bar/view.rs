//! The view: draws the call bar on a texture-backed quad. Needs the render plugins.

use bevy::prelude::*;
use bevy::ui::{ComputedNode, UiGlobalTransform, UiTargetCamera};
use bevy::window::PrimaryWindow;

use super::{
    CallBarAction, CallBarClick, CallBarHitAreas, CallBarNotice, CallBarTarget, join_hint,
    view_model,
};
use crate::call::CallStatus;
use crate::call::controls::ControlsStatus;
use crate::call::presence::CallPresence;
use crate::client_bridge::RoomOpenState;
use crate::share::indicator::{ShareIndicator, ShareIndicatorState};
use crate::ui::layout;
use crate::ui::panel::{
    Panel, PanelQuad, PanelSpec, ensure_scene_camera, panel_pixel, spawn_panel,
};

const PANEL: PanelSpec = layout::CALL_BAR;

// 20 px lets five buttons and their shortcuts fit the 1280 px bar.
const BUTTON_FONT: f32 = 20.0;
const LINE_FONT: f32 = 20.0;
const OFF: Color = Color::srgb(0.2, 0.2, 0.28);
const ON: Color = Color::srgb(0.18, 0.45, 0.3);
const LEAVE: Color = Color::srgb(0.6, 0.2, 0.2);
const SHARE_LINE: Color = Color::srgb(0.6, 0.72, 1.0);
const JOIN_LINE: Color = Color::srgb(0.7, 0.9, 0.75);
const NOTICE_LINE: Color = Color::srgb(1.0, 0.6, 0.5);

#[derive(Component)]
struct CallBarQuad;

#[derive(Component)]
struct BarButton(CallBarAction);

#[derive(Component)]
struct IndicatorText;

#[derive(Component)]
struct NoticeText;

#[derive(Component)]
struct JoinHintText;

/// The call bar's view. Needs the render plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct CallBarViewPlugin;

impl Plugin for CallBarViewPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, (ensure_scene_camera, spawn_view).chain())
            .add_systems(
                Update,
                (
                    show_buttons,
                    show_lines,
                    show_join_hint,
                    show_when_in_call,
                    (publish_hit_areas, pointer_click).chain(),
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
    let Panel { ui_camera, quad } = spawn_panel(
        &mut commands,
        &mut images,
        &mut meshes,
        &mut materials,
        PANEL,
        5,
    );
    commands
        .entity(quad)
        .insert((CallBarQuad, Visibility::Hidden));
    let root = commands
        .spawn((
            Node {
                width: percent(100),
                height: percent(100),
                flex_direction: FlexDirection::Column,
                padding: px(8).all(),
                row_gap: px(6),
                ..default()
            },
            UiTargetCamera(ui_camera),
        ))
        .id();
    let buttons = commands
        .spawn((
            Node {
                column_gap: px(10),
                ..default()
            },
            ChildOf(root),
        ))
        .id();
    for action in CallBarAction::ALL {
        commands.spawn((
            Node {
                padding: px(6).all(),
                display: Display::None,
                ..default()
            },
            BackgroundColor(OFF),
            BarButton(action),
            ChildOf(buttons),
            children![(Text::new(""), font(BUTTON_FONT))],
        ));
    }
    commands.spawn((
        Node {
            column_gap: px(20),
            ..default()
        },
        ChildOf(root),
        children![
            (
                Text::new(""),
                font(BUTTON_FONT),
                TextColor(JOIN_LINE),
                JoinHintText
            ),
            (
                Text::new(""),
                font(LINE_FONT),
                TextColor(SHARE_LINE),
                IndicatorText
            ),
            (
                Text::new(""),
                font(LINE_FONT),
                TextColor(NOTICE_LINE),
                NoticeText
            ),
        ],
    ));
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_buttons(
    call: Res<CallStatus>,
    controls: Res<ControlsStatus>,
    mut buttons: Query<(&BarButton, &mut Node, &mut BackgroundColor, &Children)>,
    mut texts: Query<&mut Text>,
) {
    if !(call.is_changed() || controls.is_changed()) {
        return;
    }
    let view = view_model(&call, &controls);
    for (button, mut node, mut background, children) in &mut buttons {
        let shown = view
            .as_ref()
            .and_then(|view| view.buttons.iter().find(|b| b.action == button.0));
        node.display = if shown.is_some() {
            Display::Flex
        } else {
            Display::None
        };
        let Some(shown) = shown else {
            continue;
        };
        background.0 = match (shown.action, shown.active) {
            (CallBarAction::Leave, _) => LEAVE,
            (_, true) => ON,
            (_, false) => OFF,
        };
        for child in children {
            if let Ok(mut text) = texts.get_mut(*child) {
                text.0 = format!("{} ({})", shown.label, shown.action.shortcut());
            }
        }
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_lines(
    indicator: Res<ShareIndicatorState>,
    notice: Res<CallBarNotice>,
    mut share: Single<&mut Text, (With<IndicatorText>, Without<NoticeText>)>,
    mut failed: Single<&mut Text, (With<NoticeText>, Without<IndicatorText>)>,
) {
    if indicator.is_changed() {
        share.0 = indicator
            .current()
            .map(ShareIndicator::text)
            .unwrap_or_default();
    }
    if notice.is_changed() {
        notice.text().unwrap_or_default().clone_into(&mut failed.0);
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_join_hint(
    call: Res<CallStatus>,
    room: Res<RoomOpenState>,
    presence: Res<CallPresence>,
    mut hint: Single<&mut Text, With<JoinHintText>>,
) {
    if call.is_changed() || room.is_changed() || presence.is_changed() {
        join_hint(&call, &room, &presence)
            .unwrap_or_default()
            .clone_into(&mut hint.0);
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_when_in_call(
    call: Res<CallStatus>,
    room: Res<RoomOpenState>,
    presence: Res<CallPresence>,
    controls: Res<ControlsStatus>,
    mut quads: Query<&mut Visibility, (With<CallBarQuad>, With<PanelQuad>)>,
) {
    let wanted =
        if view_model(&call, &controls).is_some() || join_hint(&call, &room, &presence).is_some() {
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

/// Where the buttons and the join hint are drawn, from the UI layout. Hidden nodes and an empty
/// hint are left out, so a click on blank bar does nothing.
fn publish_hit_areas(
    quads: Query<&Visibility, With<CallBarQuad>>,
    buttons: Query<(&BarButton, &Node, &ComputedNode, &UiGlobalTransform)>,
    hint: Query<(&Text, &ComputedNode, &UiGlobalTransform), With<JoinHintText>>,
    mut areas: ResMut<CallBarHitAreas>,
) {
    let shown = quads
        .iter()
        .any(|visibility| *visibility != Visibility::Hidden);
    let mut found = Vec::new();
    if shown {
        let rect = |computed: &ComputedNode, transform: &UiGlobalTransform| {
            Rect::from_center_size(transform.translation, computed.size())
        };
        for (button, node, computed, transform) in &buttons {
            if node.display != Display::None {
                found.push((CallBarTarget::Button(button.0), rect(computed, transform)));
            }
        }
        for (text, computed, transform) in &hint {
            if !text.0.is_empty() {
                found.push((CallBarTarget::JoinHint, rect(computed, transform)));
            }
        }
    }
    if areas.0 != found {
        areas.0 = found;
    }
}

/// Turns a left click on the bar's quad into a [`CallBarClick`]: the cursor's ray, cut with the
/// quad's plane, in the panel's pixels.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn pointer_click(
    mouse: Res<ButtonInput<MouseButton>>,
    window: Query<&Window, With<PrimaryWindow>>,
    camera: Query<(&Camera, &GlobalTransform), With<Camera3d>>,
    mut clicks: MessageWriter<CallBarClick>,
) {
    if !mouse.just_pressed(MouseButton::Left) {
        return;
    }
    let (Ok(window), Ok((camera, transform))) = (window.single(), camera.single()) else {
        return;
    };
    let Some(cursor) = window.cursor_position() else {
        return;
    };
    let Ok(ray) = camera.viewport_to_world(transform, cursor) else {
        return;
    };
    if let Some(point) = panel_pixel(&PANEL, ray) {
        clicks.write(CallBarClick(point));
    }
}
