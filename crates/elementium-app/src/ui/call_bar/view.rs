//! The view: draws the stage card on a texture-backed quad, a glass island the call's tiles are
//! drawn over, with the call's controls in a pill at its foot. Needs the render plugins.

use bevy::asset::RenderAssetUsages;
use bevy::image::{CompressedImageFormats, ImageSampler, ImageType};
use bevy::prelude::*;
use bevy::ui::{ComputedNode, UiGlobalTransform, UiTargetCamera};
use bevy::window::PrimaryWindow;

use super::{
    ButtonTone, CallBarAction, CallBarClick, CallBarHitAreas, CallBarNotice, CallBarTarget,
    CallIcon, join_hint, view_model,
};
use crate::call::CallStatus;
use crate::call::controls::ControlsStatus;
use crate::call::presence::CallPresence;
use crate::client_bridge::RoomOpenState;
use crate::share::indicator::{ShareIndicator, ShareIndicatorState};
use crate::ui::fit::FitChat;
use crate::ui::focus::FocusStop;
use crate::ui::focus_ring::ring;
use crate::ui::layout;
use crate::ui::layout::ChatPanel;
use crate::ui::panel::{
    Panel, PanelLook, PanelQuad, PanelSpec, PanelSurface, ensure_scene_camera, panel_pixel,
    spawn_panel_with,
};
use crate::ui::share_window::SceneCamera;
use crate::ui::style::{ACCENT, card};
use crate::ui::watch_idle::WatchCalm;

const PANEL: PanelSpec = layout::CALL_BAR;

const LINE_FONT: f32 = 12.0;
const HINT_FONT: f32 = 13.5;
/// The pill's ends are round.
const BAR_RADIUS: f32 = 30.0;
/// The pill's distance from the card's foot.
const BAR_FOOT: f32 = 12.0;
/// A round button's diameter, and the icon in it.
const BUTTON_SIZE: f32 = 44.0;
const ICON_SIZE: f32 = 22.0;
/// Leave is wider, so it is not hit by mistake for its neighbour and reads as the way out.
const LEAVE_WIDTH: f32 = 64.0;
const PLAIN: Color = Color::srgba(1.0, 1.0, 1.0, 0.10);
/// A microphone or camera that is off: a light button with a dark icon, as other call apps
/// show it.
const OFF: Color = Color::srgba(0.93, 0.94, 0.97, 0.92);
const OFF_ICON: Color = Color::srgb(0.08, 0.09, 0.13);
const LEAVE: Color = Color::srgb(0.86, 0.26, 0.32);
const SHARE_LINE: Color = Color::srgb(0.6, 0.72, 1.0);
const JOIN_LINE: Color = Color::srgb(0.7, 0.9, 0.75);
const NOTICE_LINE: Color = Color::srgb(1.0, 0.6, 0.5);

#[derive(Component)]
struct CallBarQuad;

#[derive(Component)]
struct BarButton(CallBarAction);

/// The icon in a button.
#[derive(Component)]
struct ButtonIcon;

/// Every button picture, decoded once.
#[derive(Resource)]
struct CallIcons(Vec<(CallIcon, Handle<Image>)>);

impl CallIcons {
    fn get(&self, icon: CallIcon) -> Handle<Image> {
        self.0
            .iter()
            .find(|(each, _)| *each == icon)
            .map(|(_, handle)| handle.clone())
            .unwrap_or_default()
    }
}

/// The icons are Lucide's (ISC licence, see `assets/icons/LICENSE-lucide`), drawn white at
/// 48 px so they can be tinted and stay sharp at twice their size.
const ICON_PNGS: [(CallIcon, &[u8]); 10] = [
    (
        CallIcon::Mic,
        include_bytes!("../../../assets/icons/mic.png"),
    ),
    (
        CallIcon::MicOff,
        include_bytes!("../../../assets/icons/mic-off.png"),
    ),
    (
        CallIcon::Video,
        include_bytes!("../../../assets/icons/video.png"),
    ),
    (
        CallIcon::VideoOff,
        include_bytes!("../../../assets/icons/video-off.png"),
    ),
    (
        CallIcon::ScreenShare,
        include_bytes!("../../../assets/icons/screen-share.png"),
    ),
    (
        CallIcon::StopShare,
        include_bytes!("../../../assets/icons/screen-share-off.png"),
    ),
    (
        CallIcon::Volume,
        include_bytes!("../../../assets/icons/volume-2.png"),
    ),
    (
        CallIcon::VolumeOff,
        include_bytes!("../../../assets/icons/volume-x.png"),
    ),
    (
        CallIcon::FollowTab,
        include_bytes!("../../../assets/icons/scan-eye.png"),
    ),
    (
        CallIcon::Leave,
        include_bytes!("../../../assets/icons/phone-off.png"),
    ),
];

fn decode_icons(images: &mut Assets<Image>) -> CallIcons {
    CallIcons(
        ICON_PNGS
            .iter()
            .filter_map(|(icon, png)| {
                let image = Image::from_buffer(
                    png,
                    ImageType::Extension("png"),
                    CompressedImageFormats::NONE,
                    true,
                    ImageSampler::linear(),
                    RenderAssetUsages::RENDER_WORLD,
                )
                .inspect_err(|error| tracing::warn!(?icon, %error, "call icon did not decode"))
                .ok()?;
                Some((*icon, images.add(image)))
            })
            .collect(),
    )
}

/// A button's fill and its icon's tint.
const fn colours(tone: ButtonTone) -> (Color, Color) {
    match tone {
        ButtonTone::Plain => (PLAIN, Color::WHITE),
        ButtonTone::Off => (OFF, OFF_ICON),
        ButtonTone::Lit => (ACCENT, Color::WHITE),
        ButtonTone::Danger => (LEAVE, Color::WHITE),
    }
}

#[derive(Component)]
struct IndicatorText;

#[derive(Component)]
struct NoticeText;

#[derive(Component)]
struct JoinHintText;

/// The row under the buttons that holds the hint, share and notice lines.
#[derive(Component)]
struct LinesRow;

/// The call bar's view. Needs the render plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct CallBarViewPlugin;

impl Plugin for CallBarViewPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<WatchCalm>()
            .add_systems(Startup, (ensure_scene_camera, spawn_view).chain())
            .add_systems(
                Update,
                (
                    rest_the_bar,
                    show_buttons,
                    (show_lines, show_join_hint, fold_empty_lines).chain(),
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
    let Panel { ui_camera, quad } = spawn_panel_with(
        &mut commands,
        &mut images,
        &mut meshes,
        &mut materials,
        PANEL,
        5,
        PanelLook::Glass,
    );
    commands
        .entity(quad)
        .insert((CallBarQuad, FitChat(ChatPanel::CallBar), Visibility::Hidden));
    // The card fills the image; the stage's tiles are drawn over its top, and the pill hugs
    // its buttons at its foot.
    let (frame, frame_fill, frame_edge) = card(Node {
        width: percent(100),
        height: percent(100),
        flex_direction: FlexDirection::Column,
        justify_content: JustifyContent::FlexEnd,
        align_items: AlignItems::Center,
        padding: UiRect::bottom(px(BAR_FOOT)),
        ..default()
    });
    let frame = commands
        .spawn((frame, frame_fill, frame_edge, UiTargetCamera(ui_camera)))
        .id();
    let (bar, fill, edge) = card(Node {
        max_width: percent(100),
        flex_direction: FlexDirection::Column,
        justify_content: JustifyContent::Center,
        align_items: AlignItems::Center,
        padding: UiRect::axes(px(10), px(8)),
        row_gap: px(4),
        ..default()
    });
    let root = commands
        .spawn((
            Node {
                border_radius: BorderRadius::all(px(BAR_RADIUS)),
                ..bar
            },
            fill,
            edge,
            BarPill,
            ChildOf(frame),
        ))
        .id();
    let buttons = commands
        .spawn((
            Node {
                column_gap: px(8),
                align_items: AlignItems::Center,
                ..default()
            },
            ChildOf(root),
        ))
        .id();
    let icons = decode_icons(&mut images);
    for action in CallBarAction::ALL {
        let width = if action == CallBarAction::Leave {
            LEAVE_WIDTH
        } else {
            BUTTON_SIZE
        };
        let mut button = commands.spawn((
            Node {
                width: px(width),
                height: px(BUTTON_SIZE),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                border_radius: BorderRadius::all(px(BUTTON_SIZE / 2.0)),
                display: Display::None,
                ..default()
            },
            BackgroundColor(PLAIN),
            BarButton(action),
            ChildOf(buttons),
            children![(
                ImageNode::new(icons.get(CallIcon::Mic)),
                Node {
                    width: px(ICON_SIZE),
                    height: px(ICON_SIZE),
                    ..default()
                },
                ButtonIcon,
            )],
        ));
        if action == CallBarAction::FollowTab {
            button.insert(ring(FocusStop::FollowTab));
        }
    }
    commands.insert_resource(icons);
    spawn_lines(&mut commands, root);
}

/// The hint, share and notice lines under the buttons, folded away while all are empty.
fn spawn_lines(commands: &mut Commands, root: Entity) {
    commands.spawn((
        Node {
            column_gap: px(20),
            padding: UiRect::left(px(6)),
            display: Display::None,
            ..default()
        },
        LinesRow,
        ChildOf(root),
        children![
            (
                Text::new(""),
                font(HINT_FONT),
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
    icons: Res<CallIcons>,
    mut buttons: Query<(&BarButton, &mut Node, &mut BackgroundColor, &Children)>,
    mut pictures: Query<&mut ImageNode, With<ButtonIcon>>,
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
        let (fill, tint) = colours(shown.tone);
        background.set_if_neq(BackgroundColor(fill));
        for child in children {
            if let Ok(mut picture) = pictures.get_mut(*child) {
                let image = icons.get(shown.icon);
                if picture.image != image {
                    picture.image = image;
                }
                if picture.color != tint {
                    picture.color = tint;
                }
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

type LineFilter = Or<(With<JoinHintText>, With<IndicatorText>, With<NoticeText>)>;

/// An empty lines row still takes height, which would push the buttons above the pill's middle.
fn fold_empty_lines(lines: Query<&Text, LineFilter>, mut row: Single<&mut Node, With<LinesRow>>) {
    let wanted = if lines.iter().all(|text| text.0.is_empty()) {
        Display::None
    } else {
        Display::Flex
    };
    if row.display != wanted {
        row.display = wanted;
    }
}

/// The pill of buttons at the card's foot, which steps aside while a watch party's mouse rests.
#[derive(Component)]
struct BarPill;

/// Hides the buttons while a watch party's mouse rests, leaving the card; input brings them
/// back.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn rest_the_bar(calm: Res<WatchCalm>, mut pills: Query<&mut Visibility, With<BarPill>>) {
    if !calm.is_changed() {
        return;
    }
    let wanted = if calm.0 {
        Visibility::Hidden
    } else {
        Visibility::Inherited
    };
    for mut visibility in &mut pills {
        visibility.set_if_neq(wanted);
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_when_in_call(
    call: Res<CallStatus>,
    controls: Res<ControlsStatus>,
    mut quads: Query<&mut Visibility, (With<CallBarQuad>, With<PanelQuad>)>,
) {
    // Out of a call the chat panels fill the window, and the timeline's header carries the
    // start and join buttons, so the bar shows only in a call.
    let wanted = if view_model(&call, &controls).is_some() {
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
    camera: Query<(&Camera, &GlobalTransform), SceneCamera>,
    surface: Query<&PanelSurface, With<CallBarQuad>>,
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
    // The surface follows the quad as the window changes shape; the spec is where it starts.
    let spec = surface.single().map_or(PANEL, |surface| surface.spec);
    if let Some(point) = panel_pixel(&spec, ray) {
        clicks.write(CallBarClick(point));
    }
}
