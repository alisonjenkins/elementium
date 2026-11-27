//! The view: draws the conversation and the composer on one texture-backed quad. Needs the
//! render plugins.

use bevy::prelude::*;
use bevy::ui::UiTargetCamera;

use super::TimelineView;
use crate::call::CallStatus;
use crate::call::controls::ControlsStatus;
use crate::client_bridge::{AuthState, OutgoingState, RoomOpenState};
use crate::ui::call_bar::view_model;
use crate::ui::composer::{self, composer_notice};
use crate::ui::layout;
use crate::ui::panel::{Panel, PanelQuad, PanelSpec, ensure_scene_camera, spawn_panel};
use crate::ui::save_diagnostics::{SaveDiagnosticsStatus, diagnostics_text};
use crate::ui::wheel_scroll::{max_scroll, scroll_with_wheel};

const PANEL: PanelSpec = layout::TIMELINE;

const TITLE_FONT: f32 = 34.0;
const HEADER_FONT: f32 = 22.0;
const BODY_FONT: f32 = 28.0;
const HEADER_COLOR: Color = Color::srgb(0.6, 0.72, 1.0);
const NOTICE_COLOR: Color = Color::srgb(0.75, 0.78, 0.9);
const ERROR_COLOR: Color = Color::srgb(1.0, 0.55, 0.5);

#[derive(Component)]
struct TimelineRows;

#[derive(Component)]
struct TitleText;

#[derive(Component)]
struct NoticeText;

#[derive(Component)]
struct SendNoticeText;

#[derive(Component)]
struct DiagnosticsText;

#[derive(Component)]
struct TimelineQuad;

/// The node everything in the timeline is laid out in.
#[derive(Component)]
struct TimelineRoot;

/// Space around the timeline's contents, in panel pixels.
const PADDING: f32 = 16.0;

/// The conversation's view. Needs the render plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct TimelineViewPlugin;

impl Plugin for TimelineViewPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, (ensure_scene_camera, spawn_view).chain())
            .add_systems(
                Update,
                (
                    scroll_rows_with_wheel,
                    rebuild_rows,
                    show_title_and_notice,
                    show_send_notice,
                    show_diagnostics_status,
                    show_only_with_a_room,
                    clear_the_call_stage,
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
        2,
    );
    commands
        .entity(quad)
        .insert((TimelineQuad, Visibility::Hidden));
    commands.spawn((
        Node {
            width: percent(100),
            height: percent(100),
            flex_direction: FlexDirection::Column,
            padding: px(PADDING).all(),
            row_gap: px(8),
            ..default()
        },
        UiTargetCamera(ui_camera),
        TimelineRoot,
        children![
            (Text::new(""), font(TITLE_FONT), TitleText),
            (
                // Newest at the bottom. A spacer row pushes a short conversation down; a
                // long one scrolls, and stays pinned to the newest message while the
                // reader is at the bottom.
                Node {
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    flex_direction: FlexDirection::Column,
                    row_gap: px(10),
                    overflow: Overflow::scroll_y(),
                    ..default()
                },
                ScrollPosition::default(),
                TimelineRows,
            ),
            (
                Text::new(""),
                font(HEADER_FONT),
                TextColor(NOTICE_COLOR),
                NoticeText
            ),
            composer::input_bundle(font(BODY_FONT)),
            (
                Text::new(""),
                font(HEADER_FONT),
                TextColor(ERROR_COLOR),
                SendNoticeText
            ),
            (
                Text::new(""),
                font(HEADER_FONT),
                TextColor(NOTICE_COLOR),
                DiagnosticsText
            ),
        ],
    ));
}

/// While a call is held its video tiles sit over the top of the timeline, so the contents
/// start below them.
// Bevy systems take their parameters by value.
#[allow(
    clippy::needless_pass_by_value,
    clippy::arithmetic_side_effects,
    reason = "f32 layout has no overflow to guard"
)]
fn clear_the_call_stage(
    call: Res<CallStatus>,
    controls: Res<ControlsStatus>,
    mut root: Single<&mut Node, With<TimelineRoot>>,
) {
    let hidden = if view_model(&call, &controls).is_some() {
        layout::covered_from_top(&PANEL, &layout::STAGE)
            * f32::from(u16::try_from(PANEL.pixels.y).unwrap_or(u16::MAX))
    } else {
        0.0
    };
    let wanted = px(PADDING + hidden);
    if root.padding.top != wanted {
        root.padding.top = wanted;
    }
}

/// The rows node is spawned inside `children!`, where it cannot be given an observer.
fn scroll_rows_with_wheel(mut commands: Commands, added: Query<Entity, Added<TimelineRows>>) {
    for rows in &added {
        commands.entity(rows).observe(scroll_with_wheel);
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn rebuild_rows(
    mut commands: Commands,
    view: Res<TimelineView>,
    container: Single<(Entity, &mut ScrollPosition, &ComputedNode), With<TimelineRows>>,
    mut shown_room: Local<String>,
) {
    if !view.is_changed() {
        return;
    }
    let (container, mut position, node) = container.into_inner();
    // Layout clamps an offset past the end to the end, so `MAX` keeps the newest row in view
    // after the rows below have been laid out.
    let new_room = *shown_room != view.title;
    if new_room || position.0.y >= max_scroll(node) - 1.0 {
        position.0.y = f32::MAX;
    }
    if new_room {
        shown_room.clone_from(&view.title);
    }
    let container = &container;
    // Rebuilt whole: a timeline holds the loaded window, a few hundred rows at most.
    commands.entity(*container).despawn_children();
    commands.entity(*container).with_children(|rows| {
        rows.spawn(Node {
            flex_grow: 1.0,
            ..default()
        });
        for row in &view.rows {
            let header = row.status.map_or_else(
                || format!("{}  {}", row.sender, row.time),
                |status| format!("{}  {}  ({status})", row.sender, row.time),
            );
            rows.spawn((
                Node {
                    flex_direction: FlexDirection::Column,
                    flex_shrink: 0.0,
                    ..default()
                },
                children![
                    (
                        Text::new(header),
                        font(HEADER_FONT),
                        TextColor(HEADER_COLOR)
                    ),
                    (Text::new(row.body.clone()), font(BODY_FONT)),
                ],
            ));
        }
    });
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_title_and_notice(
    view: Res<TimelineView>,
    mut title: Single<&mut Text, (With<TitleText>, Without<NoticeText>)>,
    mut notice: Single<&mut Text, (With<NoticeText>, Without<TitleText>)>,
) {
    if !view.is_changed() {
        return;
    }
    title.0.clone_from(&view.title);
    notice.0 = view.notice.clone().unwrap_or_default();
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_send_notice(
    outgoing: Res<OutgoingState>,
    mut text: Single<&mut Text, With<SendNoticeText>>,
) {
    let wanted = composer_notice(&outgoing);
    if text.0 != wanted {
        text.0 = wanted;
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_diagnostics_status(
    status: Option<Res<SaveDiagnosticsStatus>>,
    mut text: Single<&mut Text, With<DiagnosticsText>>,
) {
    let wanted = status.map_or_else(String::new, |status| diagnostics_text(&status));
    if text.0 != wanted {
        text.0 = wanted;
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_only_with_a_room(
    auth: Res<AuthState>,
    open: Res<RoomOpenState>,
    mut quads: Query<&mut Visibility, (With<TimelineQuad>, With<PanelQuad>)>,
) {
    let shown = matches!(*auth, AuthState::SignedIn(_)) && !matches!(*open, RoomOpenState::Idle);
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
