//! Keeps the signed-out screens inside the window as it changes shape.
//!
//! Each quad marked [`FitToView`] is scaled about the view centre by
//! [`layout::fit_scale`] for the window's aspect, so the logo and the panel under it shrink
//! together in a narrow window and stay at full size in a wide one. A headset has no primary
//! window, so there the quads keep their place in the world.

use bevy::prelude::*;
use bevy::window::PrimaryWindow;

use super::layout::{self, SIGNED_OUT};
use super::panel::PanelSpec;

/// Scale this quad with the signed-out group; the spec is where it sits at full size.
#[derive(Component, Debug, Clone, Copy)]
pub struct FitToView(pub PanelSpec);

/// Runs [`fit_to_window`] every frame. Needs a window to have any effect.
#[derive(Debug, Default, Clone, Copy)]
pub struct FitPlugin;

impl Plugin for FitPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            PostUpdate,
            fit_to_window.before(TransformSystems::Propagate),
        );
    }
}

/// The window's width over height, or `None` while it has no area (minimised).
#[must_use]
pub fn aspect(width: f32, height: f32) -> Option<f32> {
    (width > 0.0 && height > 0.0).then(|| width / height)
}

fn fit_to_window(
    window: Option<Single<&Window, With<PrimaryWindow>>>,
    mut quads: Query<(&FitToView, &mut Transform)>,
) {
    let Some(window) = window else {
        return;
    };
    let Some(aspect) = aspect(window.width(), window.height()) else {
        return;
    };
    let scale = layout::fit_scale(&SIGNED_OUT, aspect);
    for (fit, mut transform) in &mut quads {
        let wanted = layout::fitted(&fit.0, scale);
        if *transform != wanted {
            debug!(scale, aspect, "fitting signed-out quad");
            *transform = wanted;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_with_no_area_has_no_aspect() {
        assert_eq!(aspect(0.0, 900.0), None);
        assert_eq!(aspect(1600.0, 0.0), None);
    }

    #[test]
    fn aspect_is_width_over_height() {
        assert_eq!(aspect(1600.0, 800.0), Some(2.0));
    }

    fn app_with_window(width: u32, height: u32) -> App {
        let mut app = App::new();
        app.add_plugins(FitPlugin);
        let mut window = Window::default();
        window.resolution.set_physical_resolution(width, height);
        window.resolution.set_scale_factor(1.0);
        app.world_mut().spawn((window, PrimaryWindow));
        app
    }

    #[test]
    fn a_narrow_window_shrinks_the_marked_quads() {
        let mut app = app_with_window(900, 1400);
        let quad = app
            .world_mut()
            .spawn((FitToView(layout::SIGN_IN), layout::SIGN_IN.transform))
            .id();
        app.update();
        let transform = app.world().get::<Transform>(quad).copied();
        let scale = transform.map(|t| t.scale.x);
        assert!(scale.is_some_and(|s| s < 1.0), "{transform:?}");
        assert_eq!(transform.map(|t| t.scale.z), Some(1.0));
    }

    #[test]
    fn a_wide_window_keeps_full_size() {
        let mut app = app_with_window(2560, 1080);
        let quad = app
            .world_mut()
            .spawn((FitToView(layout::LOGO), layout::LOGO.transform))
            .id();
        app.update();
        assert_eq!(
            app.world().get::<Transform>(quad).copied(),
            Some(layout::LOGO.transform)
        );
    }

    #[test]
    fn without_a_window_nothing_moves() {
        let mut app = App::new();
        app.add_plugins(FitPlugin);
        let moved = Transform::from_xyz(3.0, 3.0, 3.0);
        let quad = app
            .world_mut()
            .spawn((FitToView(layout::SIGN_IN), moved))
            .id();
        app.update();
        assert_eq!(app.world().get::<Transform>(quad).copied(), Some(moved));
    }
}
