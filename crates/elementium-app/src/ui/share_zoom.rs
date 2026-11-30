//! Zooming in on a watched share: the wheel and keys, and the zoom bar over the stage.
//!
//! Over the watched screen, Ctrl+wheel zooms about the pointer. While zoomed, the wheel pans
//! up and down and Shift+wheel pans sideways. Ctrl+= and Ctrl+− zoom about the middle, and
//! Ctrl+0 fits the picture again. The bar at the top of the stage shows the zoom, with −, +
//! and Fit; it shows only while a share is watched, and steps aside with the other controls
//! while the mouse rests.

use bevy::input::mouse::MouseScrollUnit;
use bevy::picking::events::{PointerClick, PointerScroll};
use bevy::prelude::*;

use crate::call::zoom::{PAN_STEP, ShareZoom, ZOOM_STEP, ZoomedShare};
use crate::ui::style::{LINE_2, TEXT, TEXT_2, text_font};
use crate::ui::watch_idle::WatchCalm;

/// Pixels of a smooth-scrolling wheel that count as one notch.
const PIXELS_PER_NOTCH: f32 = 40.0;
const BAR_HEIGHT: f32 = 30.0;
const TRACK_WIDTH: f32 = 110.0;
const TRACK_HEIGHT: f32 = 4.0;
const BAR_TOP: f32 = 14.0;

/// What one wheel move does to a zoom: `at` is the pointer in the picture's tile, 0 to 1.
#[must_use]
pub fn wheel(zoom: &ShareZoom, notches: f32, at: Vec2, (ctrl, shift): (bool, bool)) -> ShareZoom {
    if ctrl {
        return zoom.zoomed(ZOOM_STEP.powf(notches), at);
    }
    if !zoom.is_zoomed() {
        return *zoom;
    }
    // A wheel turned away from the user (positive) moves the view up, as a page scrolls.
    let by = -notches * PAN_STEP;
    let pan = if shift {
        Vec2::new(by, 0.0)
    } else {
        Vec2::new(0.0, by)
    };
    zoom.panned(pan)
}

/// The label the bar gives a zoom: its scale as a percentage.
#[must_use]
pub fn percent_label(zoom: &ShareZoom) -> String {
    let percent = (zoom.scale * 100.0).round();
    format!("{percent:.0}%")
}

/// Notches in a wheel move, whichever unit it came in.
pub(crate) fn notches(unit: MouseScrollUnit, y: f32) -> f32 {
    match unit {
        MouseScrollUnit::Line => y,
        MouseScrollUnit::Pixel => y / PIXELS_PER_NOTCH,
    }
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
/// Observer for the watched screen's tile, which is `rect` on the stage's image: the wheel
/// over it zooms or pans the share.
pub fn zoom_on_wheel(
    rect: Rect,
) -> impl FnMut(On<PointerScroll>, Res<ButtonInput<KeyCode>>, ResMut<ShareZoom>) {
    move |scroll, keys, mut zoom| {
        let at = (scroll.pointer.position - rect.min) / rect.size().max(Vec2::ONE);
        let held = (
            keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]),
            keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]),
        );
        let wanted = wheel(&zoom, notches(scroll.unit, scroll.y), at, held);
        if *zoom != wanted {
            tracing::debug!(scale = wanted.scale, "share zoom");
            *zoom = wanted;
        }
    }
}

/// Ctrl+=, Ctrl+− and Ctrl+0 while a share is watched.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn zoom_keys(
    keys: Res<ButtonInput<KeyCode>>,
    share: Res<ZoomedShare>,
    mut zoom: ResMut<ShareZoom>,
) {
    if share.0.is_none() || !keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]) {
        return;
    }
    let middle = Vec2::splat(0.5);
    let wanted = if keys.just_pressed(KeyCode::Digit0) || keys.just_pressed(KeyCode::Numpad0) {
        ShareZoom::FIT
    } else if keys.any_just_pressed([KeyCode::Equal, KeyCode::NumpadAdd]) {
        zoom.zoomed(ZOOM_STEP, middle)
    } else if keys.any_just_pressed([KeyCode::Minus, KeyCode::NumpadSubtract]) {
        zoom.zoomed(ZOOM_STEP.recip(), middle)
    } else {
        return;
    };
    if *zoom != wanted {
        *zoom = wanted;
    }
}

/// The zoom bar's row across the top of the stage.
#[derive(Component)]
struct ZoomBar;

/// The filled part of the bar's track.
#[derive(Component)]
struct ZoomFill;

/// The bar's percentage.
#[derive(Component)]
struct ZoomLabel;

/// What a press on one of the bar's buttons does.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
enum ZoomButton {
    Out,
    In,
    Fit,
}

fn press(button: ZoomButton) -> impl FnMut(On<PointerClick>, ResMut<ShareZoom>) {
    move |mut click, mut zoom| {
        click.propagate(false);
        let middle = Vec2::splat(0.5);
        let wanted = match button {
            ZoomButton::Out => zoom.zoomed(ZOOM_STEP.recip(), middle),
            ZoomButton::In => zoom.zoomed(ZOOM_STEP, middle),
            ZoomButton::Fit => ShareZoom::FIT,
        };
        if *zoom != wanted {
            *zoom = wanted;
        }
    }
}

fn button(label: &str, kind: ZoomButton, width: f32) -> impl Bundle {
    (
        Node {
            width: px(width),
            height: px(BAR_HEIGHT - 8.0),
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            border_radius: BorderRadius::all(px((BAR_HEIGHT - 8.0) / 2.0)),
            ..default()
        },
        BackgroundColor(Color::srgba(1.0, 1.0, 1.0, 0.06)),
        kind,
        children![(
            Text::new(label),
            text_font(13.0, FontWeight::MEDIUM),
            TextColor(TEXT),
            Pickable::IGNORE,
        )],
    )
}

/// Spawns the zoom bar on the stage chrome's image, hidden until a share is watched.
pub fn spawn_zoom_bar(commands: &mut Commands, ui_camera: Entity) {
    let pill = commands
        .spawn((
            Node {
                height: px(BAR_HEIGHT),
                padding: UiRect::horizontal(px(5)),
                column_gap: px(8),
                align_items: AlignItems::Center,
                border: px(1).all(),
                border_radius: BorderRadius::all(px(BAR_HEIGHT / 2.0)),
                ..default()
            },
            BackgroundColor(Color::srgba(0.03, 0.04, 0.08, 0.72)),
            BorderColor::all(LINE_2),
        ))
        .id();
    let out = commands
        .spawn(button("\u{2212}", ZoomButton::Out, 24.0))
        .id();
    commands.entity(out).observe(press(ZoomButton::Out));
    let track = commands
        .spawn((
            Node {
                width: px(TRACK_WIDTH),
                height: px(TRACK_HEIGHT),
                border_radius: BorderRadius::all(px(TRACK_HEIGHT / 2.0)),
                ..default()
            },
            BackgroundColor(Color::srgba(1.0, 1.0, 1.0, 0.18)),
            children![(
                Node {
                    width: percent(0),
                    height: percent(100),
                    border_radius: BorderRadius::all(px(TRACK_HEIGHT / 2.0)),
                    ..default()
                },
                BackgroundColor(TEXT),
                ZoomFill,
            )],
        ))
        .id();
    let into = commands.spawn(button("+", ZoomButton::In, 24.0)).id();
    commands.entity(into).observe(press(ZoomButton::In));
    let label = commands
        .spawn((
            Text::new(percent_label(&ShareZoom::FIT)),
            text_font(12.0, FontWeight::MEDIUM),
            TextColor(TEXT_2),
            Node {
                min_width: px(36),
                ..default()
            },
            ZoomLabel,
        ))
        .id();
    let fit = commands.spawn(button("Fit", ZoomButton::Fit, 34.0)).id();
    commands.entity(fit).observe(press(ZoomButton::Fit));
    commands
        .entity(pill)
        .add_children(&[out, track, into, label, fit]);
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                top: px(BAR_TOP),
                width: percent(100),
                justify_content: JustifyContent::Center,
                ..default()
            },
            Pickable::IGNORE,
            Visibility::Hidden,
            ZoomBar,
            UiTargetCamera(ui_camera),
        ))
        .add_child(pill);
}

/// Shows the bar while a share is watched and the controls are out.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_zoom_bar(
    share: Res<ZoomedShare>,
    calm: Res<WatchCalm>,
    mut bars: Query<&mut Visibility, With<ZoomBar>>,
) {
    if !share.is_changed() && !calm.is_changed() {
        return;
    }
    let wanted = if share.0.is_some() && !calm.0 {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    };
    for mut visibility in &mut bars {
        visibility.set_if_neq(wanted);
    }
}

/// Keeps the bar's track and percentage on the zoom.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_zoom(
    zoom: Res<ShareZoom>,
    mut fills: Query<&mut Node, With<ZoomFill>>,
    mut labels: Query<&mut Text, With<ZoomLabel>>,
) {
    if !zoom.is_changed() {
        return;
    }
    let width = percent(zoom.slider() * 100.0);
    for mut node in &mut fills {
        if node.width != width {
            node.width = width;
        }
    }
    let label = percent_label(&zoom);
    for mut text in &mut labels {
        if text.0 != label {
            text.0.clone_from(&label);
        }
    }
}

/// The zoom's keys and bar. Needs the window, input and render plugins; the stage chrome
/// spawns the bar.
#[derive(Debug, Default, Clone, Copy)]
pub struct ShareZoomPlugin;

impl Plugin for ShareZoomPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ShareZoom>()
            .init_resource::<ZoomedShare>()
            .init_resource::<WatchCalm>()
            .add_systems(Update, (zoom_keys, show_zoom_bar, show_zoom));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctrl_and_the_wheel_zoom_about_the_pointer() {
        let at = Vec2::new(0.2, 0.3);
        let zoomed = wheel(&ShareZoom::FIT, 1.0, at, (true, false));
        assert!((zoomed.scale - ZOOM_STEP).abs() < 1e-6);
        let view = zoomed.view();
        assert!((view.min + at * view.size()).abs_diff_eq(at, 1e-5));
        let back = wheel(&zoomed, -1.0, at, (true, false));
        assert!((back.scale - 1.0).abs() < 1e-5);
    }

    #[test]
    fn the_plain_wheel_pans_only_while_zoomed_and_shift_turns_it_sideways() {
        let middle = Vec2::splat(0.5);
        assert_eq!(
            wheel(&ShareZoom::FIT, 1.0, middle, (false, false)),
            ShareZoom::FIT
        );
        let zoomed = ShareZoom::FIT.zoomed(4.0, middle);
        let up = wheel(&zoomed, 1.0, middle, (false, false));
        assert!(up.view().center().y < zoomed.view().center().y);
        assert!((up.view().center().x - zoomed.view().center().x).abs() < 1e-6);
        let left = wheel(&zoomed, 1.0, middle, (false, true));
        assert!(left.view().center().x < zoomed.view().center().x);
        assert!((left.view().center().y - zoomed.view().center().y).abs() < 1e-6);
    }

    #[test]
    fn the_bar_reads_the_zoom_as_a_percentage() {
        assert_eq!(percent_label(&ShareZoom::FIT), "100%");
        let more = ShareZoom::FIT.zoomed(1.5, Vec2::splat(0.5));
        assert_eq!(percent_label(&more), "150%");
    }
}
