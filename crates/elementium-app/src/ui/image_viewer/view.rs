//! The view: the picture large over a dimmed window, with a bar of controls on top and arrows
//! either side. Needs the render plugins.
//!
//! The panel covers the whole window a pixel for each window pixel, in front of everything
//! else. Closed, it sleeps at one pixel like the other dialogs, so it costs nothing; open, it
//! draws only when something changes.

use bevy::picking::events::{PointerClick, PointerDrag, PointerScroll};
use bevy::prelude::*;
use bevy::ui::{ComputedNode, UiGlobalTransform, UiTargetCamera};
use bevy::window::PrimaryWindow;

use super::{
    CloseImageViewer, ImageStep, ImageViewer, SaveViewedImage, StepImage, ViewerZoom, fit_within,
    neighbour, place,
};
use crate::call::zoom::{PAN_STEP, ZOOM_STEP};
use crate::ui::fit::{RefreshMaterial, resize_image};
use crate::ui::layout::{OVERLAY_Z, over_window};
use crate::ui::media::{MediaCache, MediaState};
use crate::ui::panel::{Panel, PanelLook, PanelQuad, PanelSpec, PanelSurface, spawn_panel_with};
use crate::ui::share_zoom::notches;
use crate::ui::style::{LINE_2, TEXT, TEXT_2, TEXT_3, text_font};
use crate::ui::timeline::TimelineView;

/// In front of every other panel, dialogs included.
const VIEWER_Z: f32 = OVERLAY_Z + 0.12;

/// The window the panel's mesh is made for; other windows stretch it.
const DESIGN_WINDOW: Vec2 = Vec2::new(1920.0, 1080.0);

/// After the other dialogs' cameras, so its texture is drawn last.
const CAMERA_ORDER: isize = 17;

/// The window dimmed behind the picture. Translucent, so the backdrop still glows through.
const SCRIM: Color = Color::srgba(0.004, 0.008, 0.03, 0.97);
/// The glass of the bar and the arrows.
const CHROME_FILL: Color = Color::srgba(0.03, 0.04, 0.08, 0.78);
const BUTTON_FILL: Color = Color::srgba(1.0, 1.0, 1.0, 0.06);

const BAR_HEIGHT: f32 = 40.0;
const BAR_TOP: f32 = 16.0;
const ARROW_SIZE: f32 = 44.0;
const ARROW_INSET: f32 = 24.0;
/// The room kept clear around the picture: the bar above, the arrows beside, the hint below.
const PICTURE_INSET: UiRect = UiRect {
    left: Val::Px(88.0),
    right: Val::Px(88.0),
    top: Val::Px(72.0),
    bottom: Val::Px(52.0),
};
const PICTURE_RADIUS: f32 = 10.0;
/// The longest name the bar shows before cutting it short.
const NAME_CHARS: usize = 48;

/// The line under the picture.
pub const HINT: &str = "\u{2190} \u{2192} browse   \u{00b7}   Ctrl+scroll or +/\u{2212} zoom, scroll or drag to pan   \u{00b7}   Esc closes";

#[derive(Component)]
struct ViewerQuad;

/// Where the picture was last laid out: its fitted size and the room around it, in pixels.
/// The pointer's zoom and pan need both.
#[derive(Resource, Debug, Clone, Copy, PartialEq)]
struct PictureLayout {
    drawn: Vec2,
    area: Vec2,
}

impl Default for PictureLayout {
    fn default() -> Self {
        Self {
            drawn: Vec2::ONE,
            area: Vec2::ONE,
        }
    }
}

#[derive(Component)]
struct ViewerPicture;

#[derive(Component)]
struct ViewerName;

#[derive(Component)]
struct ViewerCount;

#[derive(Component)]
struct ViewerZoomLabel;

#[derive(Component)]
struct ViewerHint;

#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
struct ViewerArrow(ImageStep);

/// The image viewer's view. Needs the render plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct ImageViewerViewPlugin;

impl Plugin for ImageViewerViewPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PictureLayout>()
            .add_systems(Startup, spawn_view)
            .add_systems(
                Update,
                (show_when_open, show_picture, show_labels, show_arrows)
                    // Same frame as the change, so reactive mode draws it at once.
                    .after(super::step_viewer)
                    .after(super::finish_decoding)
                    .after(super::close_viewer),
            )
            .add_systems(
                PostUpdate,
                place_over_window.before(TransformSystems::Propagate),
            );
    }
}

fn design_spec() -> PanelSpec {
    over_window(DESIGN_WINDOW, VIEWER_Z)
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
        design_spec(),
        CAMERA_ORDER,
        PanelLook::Glass,
    );
    commands
        .entity(quad)
        .insert((ViewerQuad, Visibility::Hidden));
    let root = commands
        .spawn((
            Node {
                width: percent(100),
                height: percent(100),
                min_width: px(0),
                min_height: px(0),
                ..default()
            },
            BackgroundColor(SCRIM),
            UiTargetCamera(ui_camera),
        ))
        .observe(
            |_: On<PointerClick>, mut closes: MessageWriter<CloseImageViewer>| {
                closes.write(CloseImageViewer);
            },
        )
        .id();
    commands.entity(root).with_children(|root| {
        spawn_stage(root);
        spawn_bar(root);
        for step in [ImageStep::Previous, ImageStep::Next] {
            spawn_arrow(root, step);
        }
        root.spawn((
            Node {
                position_type: PositionType::Absolute,
                bottom: px(18),
                width: percent(100),
                justify_content: JustifyContent::Center,
                ..default()
            },
            Pickable::IGNORE,
        ))
        .with_child((
            Text::new(HINT),
            text_font(12.0, FontWeight::NORMAL),
            TextColor(TEXT_3),
            Pickable::IGNORE,
            ViewerHint,
        ));
    });
}

/// The area the picture is centred in, and the picture.
fn spawn_stage(root: &mut ChildSpawnerCommands) {
    root.spawn((
        Node {
            position_type: PositionType::Absolute,
            left: PICTURE_INSET.left,
            right: PICTURE_INSET.right,
            top: PICTURE_INSET.top,
            bottom: PICTURE_INSET.bottom,
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            ..default()
        },
        // Clicks beside the picture reach the dimmed window and close the viewer.
        Pickable::IGNORE,
    ))
    .with_children(|stage| {
        stage
            .spawn((
                Node {
                    width: px(0),
                    height: px(0),
                    overflow: Overflow::clip(),
                    border: px(1).all(),
                    border_radius: BorderRadius::all(px(PICTURE_RADIUS)),
                    ..default()
                },
                BorderColor::all(LINE_2),
                ImageNode::default(),
                ViewerPicture,
            ))
            .observe(click_picture)
            .observe(scroll_picture)
            .observe(drag_picture);
    });
}

/// A click on the picture keeps the viewer open; a double click zooms in on that point, or back
/// out when zoomed.
// Bevy observers take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn click_picture(
    mut click: On<PointerClick>,
    nodes: Query<(&ComputedNode, &UiGlobalTransform)>,
    layout: Res<PictureLayout>,
    mut viewer: ResMut<ImageViewer>,
) {
    click.propagate(false);
    if click.count < 2 {
        return;
    }
    let Some(zoom) = viewer.viewed().map(|shown| shown.zoom) else {
        return;
    };
    let wanted = if zoom.is_zoomed() {
        ViewerZoom::FIT
    } else {
        let at = point_in(&nodes, click.entity, click.pointer.position);
        zoom.zoomed(2.0, at, layout.drawn, layout.area)
    };
    viewer.set_zoom(wanted);
}

/// Where `position` (panel pixels) falls in `entity`'s box, from 0 to 1 across it.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn point_in(
    nodes: &Query<(&ComputedNode, &UiGlobalTransform)>,
    entity: Entity,
    position: Vec2,
) -> Vec2 {
    let Ok((node, transform)) = nodes.get(entity) else {
        return Vec2::splat(0.5);
    };
    let size = node.size().max(Vec2::ONE);
    let min = transform.translation - size / 2.0;
    ((position - min) / size).clamp(Vec2::ZERO, Vec2::ONE)
}

/// The wheel over the picture zooms (with Ctrl) about the pointer, or pans what is cut off, as
/// over a watched share.
// Bevy observers take their parameters by value.
#[allow(
    clippy::needless_pass_by_value,
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn scroll_picture(
    mut scroll: On<PointerScroll>,
    keys: Option<Res<ButtonInput<KeyCode>>>,
    nodes: Query<(&ComputedNode, &UiGlobalTransform)>,
    layout: Res<PictureLayout>,
    mut viewer: ResMut<ImageViewer>,
) {
    scroll.propagate(false);
    let Some(zoom) = viewer.viewed().map(|shown| shown.zoom) else {
        return;
    };
    let (ctrl, shift) = keys.map_or((false, false), |keys| {
        (
            keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]),
            keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]),
        )
    });
    let turned = notches(scroll.unit, scroll.y);
    let wanted = if ctrl {
        let at = point_in(&nodes, scroll.entity, scroll.pointer.position);
        zoom.zoomed(ZOOM_STEP.powf(turned), at, layout.drawn, layout.area)
    } else {
        // A wheel turned away from the user (positive) moves the view up, as a page scrolls.
        let by = -turned * PAN_STEP;
        let pan = if shift {
            Vec2::new(by, 0.0)
        } else {
            Vec2::new(0.0, by)
        };
        zoom.panned(pan, layout.drawn, layout.area)
    };
    viewer.set_zoom(wanted);
}

/// Dragging a zoomed picture moves it with the pointer.
// Bevy observers take their parameters by value.
#[allow(
    clippy::needless_pass_by_value,
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn drag_picture(
    mut drag: On<PointerDrag>,
    nodes: Query<&ComputedNode>,
    layout: Res<PictureLayout>,
    mut viewer: ResMut<ImageViewer>,
) {
    drag.propagate(false);
    let Some(zoom) = viewer.viewed().map(|shown| shown.zoom) else {
        return;
    };
    if !zoom.can_pan(layout.drawn, layout.area) {
        return;
    }
    let size = nodes
        .get(drag.entity)
        .map_or(Vec2::ONE, |node| node.size().max(Vec2::ONE));
    viewer.set_zoom(zoom.panned(-drag.delta / size, layout.drawn, layout.area));
}

fn bar_button(label: &str, width: f32) -> impl Bundle {
    (
        Node {
            min_width: px(width),
            height: px(BAR_HEIGHT - 10.0),
            padding: UiRect::horizontal(px(10)),
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            border_radius: BorderRadius::all(px((BAR_HEIGHT - 10.0) / 2.0)),
            ..default()
        },
        BackgroundColor(BUTTON_FILL),
        children![(
            Text::new(label),
            text_font(13.0, FontWeight::MEDIUM),
            TextColor(TEXT),
            Pickable::IGNORE,
        )],
    )
}

fn divider() -> impl Bundle {
    (
        Node {
            width: px(1),
            height: px(18),
            margin: UiRect::horizontal(px(2)),
            ..default()
        },
        BackgroundColor(LINE_2),
        Pickable::IGNORE,
    )
}

/// A zoom change from one of the bar's buttons.
fn zoom_by(factor: Option<f32>) -> impl FnMut(On<PointerClick>, ResMut<ImageViewer>) {
    move |mut click, mut viewer| {
        click.propagate(false);
        let Some(zoom) = viewer.viewed().map(|shown| shown.zoom) else {
            return;
        };
        let wanted = factor.map_or(ViewerZoom::FIT, |factor| zoom.scaled(factor));
        viewer.set_zoom(wanted);
    }
}

/// The bar across the top: the picture's name and place, the zoom, Save and Close.
fn spawn_bar(root: &mut ChildSpawnerCommands) {
    root.spawn((
        Node {
            position_type: PositionType::Absolute,
            top: px(BAR_TOP),
            width: percent(100),
            justify_content: JustifyContent::Center,
            ..default()
        },
        Pickable::IGNORE,
    ))
    .with_children(|row| {
        row.spawn((
            Node {
                height: px(BAR_HEIGHT),
                padding: UiRect::axes(px(14), px(5)),
                column_gap: px(8),
                align_items: AlignItems::Center,
                border: px(1).all(),
                border_radius: BorderRadius::all(px(BAR_HEIGHT / 2.0)),
                ..default()
            },
            BackgroundColor(CHROME_FILL),
            BorderColor::all(LINE_2),
        ))
        .observe(|mut click: On<PointerClick>| click.propagate(false))
        .with_children(|bar| {
            bar.spawn((
                Text::new(""),
                text_font(13.5, FontWeight::SEMIBOLD),
                TextColor(TEXT),
                TextLayout::no_wrap(),
                ViewerName,
            ));
            bar.spawn((
                Text::new(""),
                text_font(12.0, FontWeight::MEDIUM),
                TextColor(TEXT_2),
                TextLayout::no_wrap(),
                ViewerCount,
            ));
            bar.spawn(divider());
            bar.spawn(bar_button("\u{2212}", 30.0))
                .observe(zoom_by(Some(ZOOM_STEP.recip())));
            bar.spawn((
                Text::new(ViewerZoom::FIT.percent_label()),
                text_font(12.0, FontWeight::MEDIUM),
                TextColor(TEXT_2),
                TextLayout::no_wrap(),
                Node {
                    min_width: px(40),
                    justify_content: JustifyContent::Center,
                    ..default()
                },
                ViewerZoomLabel,
            ));
            bar.spawn(bar_button("+", 30.0))
                .observe(zoom_by(Some(ZOOM_STEP)));
            bar.spawn(bar_button("Fit", 30.0)).observe(zoom_by(None));
            bar.spawn(divider());
            bar.spawn(bar_button("Save", 30.0)).observe(
                |mut click: On<PointerClick>, mut saves: MessageWriter<SaveViewedImage>| {
                    click.propagate(false);
                    saves.write(SaveViewedImage);
                },
            );
            bar.spawn(bar_button("\u{2715}", 30.0)).observe(
                |mut click: On<PointerClick>, mut closes: MessageWriter<CloseImageViewer>| {
                    click.propagate(false);
                    closes.write(CloseImageViewer);
                },
            );
        });
    });
}

/// A round button at the left or right edge, to the picture before or after.
fn spawn_arrow(root: &mut ChildSpawnerCommands, step: ImageStep) {
    let (left, right, glyph) = match step {
        ImageStep::Previous => (px(ARROW_INSET), Val::Auto, "\u{2039}"),
        ImageStep::Next => (Val::Auto, px(ARROW_INSET), "\u{203a}"),
    };
    root.spawn((
        Node {
            position_type: PositionType::Absolute,
            left,
            right,
            top: percent(50),
            margin: UiRect::top(px(-ARROW_SIZE / 2.0)),
            width: px(ARROW_SIZE),
            height: px(ARROW_SIZE),
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            border: px(1).all(),
            border_radius: BorderRadius::all(px(ARROW_SIZE / 2.0)),
            ..default()
        },
        BackgroundColor(CHROME_FILL),
        BorderColor::all(LINE_2),
        Visibility::Hidden,
        ViewerArrow(step),
        children![(
            Text::new(glyph),
            text_font(26.0, FontWeight::MEDIUM),
            TextColor(TEXT),
            Pickable::IGNORE,
        )],
    ))
    .observe(
        move |mut click: On<PointerClick>, mut steps: MessageWriter<StepImage>| {
            click.propagate(false);
            steps.write(StepImage(step));
        },
    );
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_when_open(
    viewer: Res<ImageViewer>,
    mut quads: Query<&mut Visibility, (With<ViewerQuad>, With<PanelQuad>)>,
) {
    let wanted = if viewer.is_open() {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    };
    for mut visibility in &mut quads {
        visibility.set_if_neq(wanted);
    }
}

/// Keeps the panel over the whole window, a pixel for each window pixel.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn place_over_window(
    mut commands: Commands,
    window: Option<Single<&Window, With<PrimaryWindow>>>,
    mut images: Option<ResMut<Assets<Image>>>,
    mut quads: Query<
        (
            Entity,
            &mut Transform,
            &mut PanelSurface,
            &InheritedVisibility,
        ),
        With<ViewerQuad>,
    >,
) {
    let Some(window) = window else {
        return;
    };
    let size = Vec2::new(window.width(), window.height());
    if size.x <= 0.0 || size.y <= 0.0 {
        return;
    }
    let spec = over_window(size, VIEWER_Z);
    for (entity, mut transform, mut surface, shown) in &mut quads {
        if surface.spec == spec {
            continue;
        }
        surface.spec = spec;
        let mut wanted = spec.transform;
        wanted.scale = (spec.world / design_spec().world).extend(1.0);
        transform.set_if_neq(wanted);
        // A hidden panel keeps its one-pixel image; it grows when shown.
        if shown.get()
            && let Some(images) = images.as_mut()
            && resize_image(images, &surface, spec.pixels)
        {
            commands.entity(entity).insert(RefreshMaterial(2));
        }
    }
}

/// The room the picture has in a window of `window` pixels.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn picture_area(window: Vec2) -> Vec2 {
    let px_of = |value: Val| match value {
        Val::Px(px) => px,
        _ => 0.0,
    };
    let inset = Vec2::new(
        px_of(PICTURE_INSET.left) + px_of(PICTURE_INSET.right),
        px_of(PICTURE_INSET.top) + px_of(PICTURE_INSET.bottom),
    );
    (window - inset).max(Vec2::ONE)
}

/// Shows the full-size picture once decoded, the timeline's thumbnail until then, at the zoom
/// asked for.
// Bevy systems take their parameters by value.
#[allow(
    clippy::needless_pass_by_value,
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn show_picture(
    viewer: Res<ImageViewer>,
    cache: Res<MediaCache>,
    images: Option<Res<Assets<Image>>>,
    quads: Query<&PanelSurface, With<ViewerQuad>>,
    mut layout: ResMut<PictureLayout>,
    mut pictures: Query<(&mut ImageNode, &mut Node), With<ViewerPicture>>,
) {
    let Some(shown) = viewer.viewed() else {
        return;
    };
    let Some(images) = images else {
        return;
    };
    let full = match &shown.full {
        MediaState::Ready(handle) => Some(handle),
        _ => None,
    };
    let thumbnail = match cache.get(shown.picture.media.key()) {
        Some(MediaState::Ready(handle)) => Some(handle),
        _ => None,
    };
    let Some(handle) = full.or(thumbnail) else {
        return;
    };
    let Some(texture) = images.get(handle).map(|image| image.size().as_vec2()) else {
        return;
    };
    // The picture's real size: the decoded file's, else what the sender said, else the thumbnail's.
    let natural = if full.is_some() {
        texture
    } else {
        shown.picture.size.map_or(texture, UVec2::as_vec2)
    };
    let window = quads
        .iter()
        .next()
        .map_or(DESIGN_WINDOW, |surface| surface.spec.pixels.as_vec2());
    let area = picture_area(window);
    let drawn = fit_within(natural, area);
    layout.set_if_neq(PictureLayout { drawn, area });
    // The box grows with the zoom until it fills the room, then shows part of the picture.
    let frame = shown.zoom.frame(drawn, area);
    let whole = Rect::new(0.0, 0.0, 1.0, 1.0);
    let rect = (frame.view != whole).then(|| Rect {
        min: frame.view.min * texture,
        max: frame.view.max * texture,
    });
    let drawn = frame.size;
    for (mut image, mut node) in &mut pictures {
        if image.image != *handle {
            image.image = handle.clone();
        }
        if image.rect != rect {
            image.rect = rect;
        }
        let (width, height) = (px(drawn.x), px(drawn.y));
        if node.width != width || node.height != height {
            node.width = width;
            node.height = height;
        }
    }
}

/// Cuts `name` to [`NAME_CHARS`] characters, marking the cut.
fn short_name(name: &str) -> String {
    if name.chars().count() <= NAME_CHARS {
        return name.to_owned();
    }
    let mut cut: String = name.chars().take(NAME_CHARS.saturating_sub(1)).collect();
    cut.push('\u{2026}');
    cut
}

fn set_text(text: &mut Text, wanted: &str) {
    if text.0 != wanted {
        wanted.clone_into(&mut text.0);
    }
}

/// The bar's name.
type NameText = (
    With<ViewerName>,
    Without<ViewerCount>,
    Without<ViewerZoomLabel>,
    Without<ViewerHint>,
);
/// The bar's "3 of 7".
type CountText = (
    With<ViewerCount>,
    Without<ViewerZoomLabel>,
    Without<ViewerHint>,
);

/// The bar's name, place and zoom, and how the full-size copy is coming along.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_labels(
    viewer: Res<ImageViewer>,
    view: Res<TimelineView>,
    mut names: Query<&mut Text, NameText>,
    mut counts: Query<&mut Text, CountText>,
    mut zooms: Query<&mut Text, (With<ViewerZoomLabel>, Without<ViewerHint>)>,
    mut hints: Query<&mut Text, With<ViewerHint>>,
) {
    if !viewer.is_changed() && !view.is_changed() {
        return;
    }
    let Some(shown) = viewer.viewed() else {
        return;
    };
    let name = short_name(&shown.picture.name);
    let count = place(&view, shown.picture.media.key())
        .filter(|(_, of)| *of > 1)
        .map(|(at, of)| format!("{at} of {of}"))
        .unwrap_or_default();
    let zoom = shown.zoom.percent_label();
    let hint = match shown.full {
        MediaState::Loading => format!("Loading full size\u{2026}   \u{00b7}   {HINT}"),
        MediaState::Failed => format!("Showing a smaller copy   \u{00b7}   {HINT}"),
        MediaState::Ready(_) => HINT.to_owned(),
    };
    for mut text in &mut names {
        set_text(&mut text, &name);
    }
    for mut text in &mut counts {
        set_text(&mut text, &count);
    }
    for mut text in &mut zooms {
        set_text(&mut text, &zoom);
    }
    for mut text in &mut hints {
        set_text(&mut text, &hint);
    }
}

/// Shows each arrow only when there is a picture that way.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_arrows(
    viewer: Res<ImageViewer>,
    view: Res<TimelineView>,
    mut arrows: Query<(&ViewerArrow, &mut Visibility)>,
) {
    if !viewer.is_changed() && !view.is_changed() {
        return;
    }
    let Some(shown) = viewer.viewed() else {
        return;
    };
    for (ViewerArrow(step), mut visibility) in &mut arrows {
        let wanted = if neighbour(&view, shown.picture.media.key(), *step).is_some() {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        visibility.set_if_neq(wanted);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_name_is_cut_and_marked() {
        assert_eq!(short_name("sunset.png"), "sunset.png");
        let long = "a".repeat(80);
        let cut = short_name(&long);
        assert_eq!(cut.chars().count(), NAME_CHARS);
        assert!(cut.ends_with('\u{2026}'));
    }

    #[test]
    fn the_picture_keeps_clear_of_the_bar_arrows_and_hint() {
        assert_eq!(
            picture_area(Vec2::new(1920.0, 1080.0)),
            Vec2::new(1920.0 - 176.0, 1080.0 - 124.0)
        );
        assert_eq!(picture_area(Vec2::new(50.0, 50.0)), Vec2::ONE);
    }
}
