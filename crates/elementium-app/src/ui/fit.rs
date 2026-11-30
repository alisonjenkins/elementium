//! Keeps the screens inside the window as it changes shape.
//!
//! Each quad marked [`FitToView`] is scaled about the view centre by
//! [`layout::fit_scale`] for the window's aspect, so the logo and the panel under it shrink
//! together in a narrow window and stay at full size in a wide one. Each quad marked
//! [`FitChat`] floats where [`layout::islands`] puts it, filling the window, or while a call is
//! held where [`layout::call_islands`] does. Its image is resized to the pixels it covers.
//! [`PlacedChat`] says where the panels went, for what is placed by hand, such as the video
//! tiles. A headset has no primary window, so there
//! the quads keep their place in the world.
//!
//! The pointer finds a panel by its [`PanelSurface`], so that moves with the quad.

use bevy::prelude::*;
use bevy::window::PrimaryWindow;

use super::layout::{self, ChatLayout, ChatPanel, PanelSizes, SIGNED_OUT};
use super::panel::{PanelSpec, PanelSurface};
use crate::call::CallStatus;
use crate::call::controls::ControlsStatus;
use crate::call::stage::ShownFocus;
use crate::client_bridge::RoomOpenState;
use crate::redraw::NextFrame;
use crate::ui::call_bar::view_model;
use crate::ui::chat_fold::{ChatFold, chat_folded};
use crate::ui::panel_sizes::{PanelPrefs, RoomsDrawer, panel_sizes};
use bevy::camera::NormalizedRenderTarget;
use bevy::render::render_resource::Extent3d;

/// Scale this quad with the signed-out group; the spec is where it sits at full size.
#[derive(Component, Debug, Clone, Copy)]
pub struct FitToView(pub PanelSpec);

/// Place this quad as the given chat panel, for the window's shape.
#[derive(Component, Debug, Clone, Copy)]
pub struct FitChat(pub ChatPanel);

/// Place this [`FitChat`] quad this far nearer the camera than its panel, in world units.
///
/// A hair is enough for overlays on the stage to win the depth test against the video tiles
/// without looking any larger. Negative puts it behind.
#[derive(Component, Debug, Clone, Copy, PartialEq)]
pub struct FitInFront(pub f32);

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
            (
                fit_to_window,
                fit_chat_to_window,
                refresh_resized_materials.after(fit_chat_to_window),
            )
                .before(TransformSystems::Propagate),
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

/// The window's size in logical pixels, or `None` while it has no area (minimised).
fn window_size(window: Option<Single<&Window, With<PrimaryWindow>>>) -> Option<Vec2> {
    let window = window?;
    let size = Vec2::new(window.width(), window.height());
    (size.x > 0.0 && size.y > 0.0).then_some(size)
}

/// Where a chat panel's quad goes for `spec`: its mesh was made at its design size, so it is
/// stretched to the size wanted.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn stretched(panel: ChatPanel, spec: &PanelSpec, scale: f32) -> Transform {
    let mut transform = layout::fitted(spec, scale);
    let stretch = spec.world / layout::design_spec(panel).world;
    transform.scale *= stretch.extend(1.0);
    transform
}

/// Resize the panel's image to `pixels` if it is another size, so its UI is laid out and drawn
/// at a pixel for each pixel the panel covers on screen.
/// Resizes the panel's image to `pixels`; true when it changed size.
pub(crate) fn resize_image(
    images: &mut Assets<Image>,
    surface: &PanelSurface,
    pixels: UVec2,
) -> bool {
    let NormalizedRenderTarget::Image(target) = &surface.target else {
        return false;
    };
    let Some(image) = images.get(&target.handle) else {
        return false;
    };
    if image.size() == pixels {
        return false;
    }
    let Some(mut image) = images.get_mut(&target.handle) else {
        return false;
    };
    image.resize(Extent3d {
        width: pixels.x,
        height: pixels.y,
        depth_or_array_layers: 1,
    });
    true
}

/// Frames a panel quad's material still owes a refresh after its image was resized.
///
/// A resized image gets a new GPU texture, but a material's bind group keeps the texture it was
/// built with until the material itself changes, so the quad would go on showing the old
/// picture, frozen, while the panel draws and takes clicks on the new one. The render world may
/// prepare the material before the image in the same frame, so it is touched again the frame
/// after, as the call stage does for video tiles.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefreshMaterial(pub u8);

/// Touches the material of each quad whose image was just resized.
fn refresh_resized_materials(
    mut commands: Commands,
    mut materials: Option<ResMut<Assets<StandardMaterial>>>,
    mut quads: Query<(
        Entity,
        &mut RefreshMaterial,
        Option<&MeshMaterial3d<StandardMaterial>>,
    )>,
) {
    for (entity, mut owed, material) in &mut quads {
        if let (Some(materials), Some(material)) = (materials.as_mut(), material) {
            // Only a mutable borrow of the asset counts as a change.
            if let Some(touched) = materials.get_mut(&material.0) {
                touched.into_inner();
            }
        }
        owed.0 = owed.0.saturating_sub(1);
        if owed.0 == 0 {
            commands.entity(entity).remove::<RefreshMaterial>();
        }
    }
}

/// Whether a call is held: its status and the controls'.
type CallShown<'w> = (Option<Res<'w, CallStatus>>, Option<Res<'w, ControlsStatus>>);

/// Whether a watch party folds the chat away.
type FoldShown<'w> = (Option<Res<'w, ShownFocus>>, Option<Res<'w, ChatFold>>);

/// The user's panel sizes and room list choice, and whether a room is open.
type ChosenSizes<'w> = (
    Option<Res<'w, PanelPrefs>>,
    Option<Res<'w, RoomsDrawer>>,
    Option<Res<'w, RoomOpenState>>,
);

/// The sizes to lay out at: the user's, or the defaults where nothing chose any.
fn chosen_sizes((prefs, drawer, open): ChosenSizes) -> PanelSizes {
    let room_open = open.is_some_and(|open| !matches!(*open, RoomOpenState::Idle));
    prefs.map_or_else(PanelSizes::default, |prefs| {
        panel_sizes(
            &prefs,
            drawer.map_or_else(RoomsDrawer::default, |d| *d),
            room_open,
        )
    })
}

type FittedQuad = (
    Entity,
    &'static FitChat,
    Option<&'static FitInFront>,
    &'static mut Transform,
    Option<&'static mut PanelSurface>,
    Option<&'static InheritedVisibility>,
);

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn fit_chat_to_window(
    mut commands: Commands,
    window: Option<Single<&Window, With<PrimaryWindow>>>,
    ((call, controls), fold, chosen): (CallShown, FoldShown, ChosenSizes),
    (mut placed, mut next): (ResMut<PlacedChat>, Option<ResMut<NextFrame>>),
    mut images: Option<ResMut<Assets<Image>>>,
    mut quads: Query<FittedQuad>,
) {
    let Some(size) = window_size(window) else {
        return;
    };
    let in_call = call
        .zip(controls)
        .is_some_and(|(call, controls)| view_model(&call, &controls).is_some());
    let watching = fold.0.as_ref().is_some_and(|view| view.watch);
    let folded = match fold {
        (Some(view), Some(fold)) => chat_folded(&view, *fold),
        _ => false,
    };
    let sizes = chosen_sizes(chosen);
    // While a screen is watched the controls float over the stream rather than take a strip.
    let chat = if in_call && folded {
        layout::folded_watch_islands_with(size, &sizes)
    } else if in_call && watching {
        layout::watch_islands_with(size, &sizes)
    } else if in_call {
        layout::call_islands_with(size, &sizes)
    } else {
        layout::islands_with(size, &sizes)
    };
    if placed.0 != chat {
        placed.0 = chat;
        // The panels show or hide from the new layout in the next frame's Update; ask for that
        // frame, or a hidden room list would linger until the next input.
        if let Some(next) = next.as_mut() {
            next.asap();
        }
    }
    for (entity, fit, in_front, transform, surface, shown) in &mut quads {
        let spec = chat.spec(fit.0);
        let mut wanted = stretched(fit.0, &spec, chat.scale);
        if let Some(FitInFront(nearer)) = in_front {
            wanted.translation.z += nearer;
        }
        let mut surface = surface;
        if let Some(surface) = surface.as_mut()
            && surface.spec.pixels != spec.pixels
        {
            surface.spec.pixels = spec.pixels;
        }
        // A hidden panel keeps its one-pixel image until it is shown (panel::sleep_hidden_panels).
        let asleep = shown.is_some_and(|shown| !shown.get());
        if let (Some(images), Some(surface)) = (images.as_mut(), surface.as_ref())
            && !asleep
            && resize_image(images, surface, spec.pixels)
        {
            commands.entity(entity).insert(RefreshMaterial(2));
        }
        if place(transform, surface, wanted) {
            debug!(scale = chat.scale, ?size, panel = ?fit.0, "fitting chat quad");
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
        let mut app = app_with_window(700, 1400);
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
    fn a_wide_window_floats_the_chat_panels_to_fill_it() {
        let mut app = app_with_window(1920, 1080);
        let timeline = app
            .world_mut()
            .spawn((
                FitChat(ChatPanel::Timeline),
                layout::TIMELINE.transform,
                surface(layout::TIMELINE),
            ))
            .id();
        app.update();
        let wanted = layout::islands(Vec2::new(1920.0, 1080.0)).timeline;
        let placed = app.world().get::<Transform>(timeline).copied();
        assert_eq!(
            placed.map(|t| t.translation),
            Some(wanted.transform.translation)
        );
        // The quad keeps its mesh and is stretched to the size wanted.
        let stretch = wanted.world / layout::TIMELINE.world;
        assert_eq!(placed.map(|t| t.scale), Some(stretch.extend(1.0)));
        let aimed = app.world().get::<PanelSurface>(timeline).map(|s| s.spec);
        assert_eq!(aimed.map(|s| s.pixels), Some(wanted.pixels));
        assert_eq!(aimed.map(|s| s.world), Some(layout::TIMELINE.world));
    }

    #[test]
    fn a_new_layout_asks_for_the_frame_that_shows_or_hides_its_panels() {
        let mut app = app_with_window(1920, 1080);
        app.init_resource::<NextFrame>();
        app.update();
        *app.world_mut().resource_mut::<NextFrame>() = NextFrame::default();
        app.update();
        assert_eq!(
            app.world().resource::<NextFrame>().wanted(),
            None,
            "an unchanged layout asks for nothing"
        );
        app.insert_resource(PanelPrefs {
            rooms_hidden: true,
            ..PanelPrefs::default()
        });
        app.insert_resource(RoomOpenState::Opening {
            room_id: "!a:example.org".to_owned(),
        });
        app.update();
        assert!(!app.world().resource::<PlacedChat>().0.rooms_shown);
        assert_eq!(
            app.world().resource::<NextFrame>().wanted(),
            Some(std::time::Duration::ZERO)
        );
    }

    #[test]
    fn a_floating_panel_draws_at_a_pixel_for_each_pixel_it_covers() {
        let mut app = app_with_window(1920, 1080);
        app.init_resource::<Assets<Image>>();
        let image = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(Image::new_target_texture(
                layout::ROOM_LIST.pixels.x,
                layout::ROOM_LIST.pixels.y,
                bevy::render::render_resource::TextureFormat::Rgba8Unorm,
                None,
            ));
        let mut aimed = surface(layout::ROOM_LIST);
        aimed.target = bevy::camera::NormalizedRenderTarget::Image(image.clone().into());
        app.world_mut().spawn((
            FitChat(ChatPanel::RoomList),
            layout::ROOM_LIST.transform,
            aimed,
        ));
        app.update();
        let wanted = layout::islands(Vec2::new(1920.0, 1080.0)).room_list.pixels;
        let size = app
            .world()
            .resource::<Assets<Image>>()
            .get(&image)
            .map(Image::size);
        assert_eq!(size, Some(wanted));
    }

    /// How many times the material changed over `frames` updates, by the `Modified` events
    /// Bevy sent for it. Asset events go out a frame late, so one more update is run.
    fn material_changes(app: &mut App, id: AssetId<StandardMaterial>, frames: usize) -> usize {
        (0..=frames)
            .map(|_| {
                app.update();
                app.world_mut()
                    .resource_mut::<Messages<AssetEvent<StandardMaterial>>>()
                    .drain()
                    .filter(|event| *event == AssetEvent::Modified { id })
                    .count()
            })
            .sum()
    }

    /// Regression: after a call the room list showed a frozen picture and seemed to take no
    /// clicks, because its quad's material kept the texture from before its image was resized.
    #[test]
    fn a_resized_panel_refreshes_its_quad_so_it_never_shows_a_frozen_picture() {
        use bevy::asset::AssetPlugin;

        let mut app = app_with_window(1920, 1080);
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<StandardMaterial>();
        let image = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(Image::new_target_texture(
                layout::ROOM_LIST.pixels.x,
                layout::ROOM_LIST.pixels.y,
                bevy::render::render_resource::TextureFormat::Rgba8Unorm,
                None,
            ));
        let material = app
            .world_mut()
            .resource_mut::<Assets<StandardMaterial>>()
            .add(StandardMaterial {
                base_color_texture: Some(image.clone()),
                ..default()
            });
        let mut aimed = surface(layout::ROOM_LIST);
        aimed.target = bevy::camera::NormalizedRenderTarget::Image(image.into());
        app.world_mut().spawn((
            FitChat(ChatPanel::RoomList),
            layout::ROOM_LIST.transform,
            aimed,
            MeshMaterial3d(material.clone()),
        ));
        let first = material_changes(&mut app, material.id(), 2);
        assert_eq!(first, 2, "first fit");

        // Nothing resized: the material is left alone.
        assert_eq!(material_changes(&mut app, material.id(), 3), 0);

        // The window changes size, as entering or leaving a call changes the panel sizes.
        let mut windows = app.world_mut().query::<&mut Window>();
        for mut window in windows.iter_mut(app.world_mut()) {
            window.resolution.set_physical_resolution(1280, 900);
        }
        assert_eq!(
            material_changes(&mut app, material.id(), 2),
            2,
            "a resize refreshes the material on that frame and the next"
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
