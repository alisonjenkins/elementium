//! Keeps the screens inside the window as it changes shape.
//!
//! Each quad marked [`FitToView`] is scaled about the view centre by
//! [`layout::fit_scale`] for the window's aspect, so the logo and the panel under it shrink
//! together in a narrow window and stay at full size in a wide one. Each quad marked
//! [`FitChat`] goes where [`layout::chat_layout`] puts it: side by side in a wide window,
//! stacked in a tall one, with the call's panels following them. While a call is held the
//! call's panels join the group being fitted. [`PlacedChat`] says where the panels went, for
//! what is placed by hand, such as the video tiles. A headset has no primary window, so there
//! the quads keep their place in the world.
//!
//! The pointer finds a panel by its [`PanelSurface`], so that moves with the quad.

use bevy::prelude::*;
use bevy::window::PrimaryWindow;

use super::layout::{self, ChatLayout, ChatPanel, SIGNED_OUT};
use super::panel::{PanelSpec, PanelSurface};
use crate::call::CallStatus;
use crate::call::controls::ControlsStatus;
use crate::ui::call_bar::view_model;

/// Scale this quad with the signed-out group; the spec is where it sits at full size.
#[derive(Component, Debug, Clone, Copy)]
pub struct FitToView(pub PanelSpec);

/// Place this quad as the given chat panel, for the window's shape.
#[derive(Component, Debug, Clone, Copy)]
pub struct FitChat(pub ChatPanel);

/// Where the chat and call panels were last placed; at design size until a window says
/// otherwise.
#[derive(Resource, Debug, Clone, Copy, PartialEq)]
pub struct PlacedChat(pub ChatLayout);

impl Default for PlacedChat {
    fn default() -> Self {
        Self(ChatLayout::design())
    }
}

/// Runs [`fit_to_window`] every frame. Needs a window to have any effect.
#[derive(Debug, Default, Clone, Copy)]
pub struct FitPlugin;

impl Plugin for FitPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PlacedChat>().add_systems(
            PostUpdate,
            (fit_to_window, fit_chat_to_window).before(TransformSystems::Propagate),
        );
    }
}

/// The window's width over height, or `None` while it has no area (minimised).
#[must_use]
pub fn aspect(width: f32, height: f32) -> Option<f32> {
    (width > 0.0 && height > 0.0).then(|| width / height)
}

fn window_aspect(window: Option<Single<&Window, With<PrimaryWindow>>>) -> Option<f32> {
    let window = window?;
    aspect(window.width(), window.height())
}

/// Move the quad, and the surface the pointer aims at with it.
// Taken as `Mut` so a quad already in place is not marked changed.
fn place(
    mut transform: Mut<Transform>,
    surface: Option<Mut<PanelSurface>>,
    wanted: Transform,
) -> bool {
    let moved = *transform != wanted;
    if moved {
        *transform = wanted;
    }
    if let Some(mut surface) = surface
        && surface.spec.transform != wanted
    {
        surface.spec.transform = wanted;
    }
    moved
}

fn fit_to_window(
    window: Option<Single<&Window, With<PrimaryWindow>>>,
    mut quads: Query<(&FitToView, &mut Transform, Option<&mut PanelSurface>)>,
) {
    let Some(aspect) = window_aspect(window) else {
        return;
    };
    let scale = layout::fit_scale(&SIGNED_OUT, aspect);
    for (fit, transform, surface) in &mut quads {
        if place(transform, surface, layout::fitted(&fit.0, scale)) {
            debug!(scale, aspect, "fitting signed-out quad");
        }
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn fit_chat_to_window(
    window: Option<Single<&Window, With<PrimaryWindow>>>,
    call: Option<Res<CallStatus>>,
    controls: Option<Res<ControlsStatus>>,
    mut placed: ResMut<PlacedChat>,
    mut quads: Query<(&FitChat, &mut Transform, Option<&mut PanelSurface>)>,
) {
    let Some(aspect) = window_aspect(window) else {
        return;
    };
    let in_call = call
        .zip(controls)
        .is_some_and(|(call, controls)| view_model(&call, &controls).is_some());
    let chat = layout::chat_layout_in_call(aspect, in_call);
    if placed.0 != chat {
        placed.0 = chat;
    }
    for (fit, transform, surface) in &mut quads {
        let wanted = layout::fitted(&chat.spec(fit.0), chat.scale);
        if place(transform, surface, wanted) {
            debug!(scale = chat.scale, aspect, panel = ?fit.0, "fitting chat quad");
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

    fn surface(spec: PanelSpec) -> PanelSurface {
        use bevy::asset::uuid::Uuid;
        use bevy::camera::NormalizedRenderTarget;
        PanelSurface {
            spec,
            target: NormalizedRenderTarget::Image(
                Handle::<Image>::Uuid(Uuid::from_u128(1), default()).into(),
            ),
        }
    }

    #[test]
    fn a_portrait_window_stacks_the_chat_panels() {
        let mut app = app_with_window(900, 1600);
        let room_list = app
            .world_mut()
            .spawn((FitChat(ChatPanel::RoomList), layout::ROOM_LIST.transform))
            .id();
        let timeline = app
            .world_mut()
            .spawn((FitChat(ChatPanel::Timeline), layout::TIMELINE.transform))
            .id();
        app.update();
        let x = |entity| {
            app.world()
                .get::<Transform>(entity)
                .map(|t| t.translation.x)
        };
        let y = |entity| {
            app.world()
                .get::<Transform>(entity)
                .map(|t| t.translation.y)
        };
        assert_eq!(x(room_list), Some(0.0));
        assert_eq!(x(timeline), Some(0.0));
        assert!(y(room_list) > y(timeline));
    }

    #[test]
    fn a_wide_window_leaves_the_chat_side_by_side() {
        let mut app = app_with_window(1920, 1080);
        let timeline = app
            .world_mut()
            .spawn((FitChat(ChatPanel::Timeline), layout::TIMELINE.transform))
            .id();
        app.update();
        assert_eq!(
            app.world().get::<Transform>(timeline).copied(),
            Some(layout::TIMELINE.transform)
        );
    }

    #[test]
    fn the_pointer_surface_moves_with_the_quad() {
        let mut app = app_with_window(900, 1400);
        let quad = app
            .world_mut()
            .spawn((
                FitToView(layout::SIGN_IN),
                layout::SIGN_IN.transform,
                surface(layout::SIGN_IN),
            ))
            .id();
        app.update();
        let moved = app.world().get::<Transform>(quad).copied();
        let aimed = app
            .world()
            .get::<PanelSurface>(quad)
            .map(|s| s.spec.transform);
        assert_ne!(moved, Some(layout::SIGN_IN.transform));
        assert_eq!(aimed, moved);
    }
}
