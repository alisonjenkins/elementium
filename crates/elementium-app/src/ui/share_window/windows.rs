//! The OS windows popped-out screens show in. Desktop only.

use std::collections::HashMap;
use std::time::Duration;

use bevy::camera::visibility::RenderLayers;
use bevy::camera::{RenderTarget, ScalingMode};
use bevy::input::ButtonState;
use bevy::input::keyboard::KeyboardInput;
use bevy::input::mouse::MouseButtonInput;
use bevy::platform::time::Instant;
use bevy::prelude::*;
use bevy::window::{CursorOptions, MonitorSelection, WindowMode, WindowRef, WindowResolution};
use elementium_platform::call_media::TrackId;

use super::{FULLSCREEN_KEY, ShareWindowCamera};
use crate::call::picture::TileMaterial;
use crate::call::pop_out::PoppedShares;
use crate::call::tiles::VideoTile;
use crate::client_bridge::RoomsState;
use crate::redraw::NextFrame;
use crate::ui::stage_chrome::{call_names, display_name};
use crate::ui::watch_idle::calm;

/// The first render layer a pop-out takes; each takes the next free one. Layer 0 is the main
/// scene's, and the few after it are left for the app's own use.
const FIRST_LAYER: usize = 8;
/// The largest a pop-out opens, in physical pixels; the screen's shape decides which side
/// reaches it.
const OPEN_SIZE: Vec2 = Vec2::new(1280.0, 800.0);
/// Two clicks closer together than this are a double-click.
const DOUBLE_CLICK: Duration = Duration::from_millis(400);

/// A popped-out screen's window.
#[derive(Component, Debug)]
pub struct ShareWindow {
    pub track_id: TrackId,
    camera: Entity,
    quad: Entity,
    /// The picture's shape the window was last fitted to.
    aspect: f32,
}

/// The size a pop-out opens at for a picture of `aspect`: as large as fits [`OPEN_SIZE`].
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a size clamped into OPEN_SIZE fits u32"
)]
pub fn open_size(aspect: f32) -> UVec2 {
    let aspect = if aspect.is_finite() && aspect > 0.0 {
        aspect
    } else {
        16.0 / 9.0
    };
    let size = if aspect >= OPEN_SIZE.x / OPEN_SIZE.y {
        Vec2::new(OPEN_SIZE.x, OPEN_SIZE.x / aspect)
    } else {
        Vec2::new(OPEN_SIZE.y * aspect, OPEN_SIZE.y)
    };
    size.round().max(Vec2::ONE).as_uvec2()
}

/// A pop-out's title, from the sharer's name, or `None` for this user's own screen.
#[must_use]
pub fn window_title(name: Option<&str>) -> String {
    name.map_or_else(
        || "Your screen \u{b7} Photon".to_owned(),
        |name| format!("{name}'s screen \u{b7} Photon"),
    )
}

/// Whether a click at `now` after one at `last` makes a double-click.
#[must_use]
pub fn is_double_click(last: Option<Instant>, now: Instant) -> bool {
    last.is_some_and(|last| now.saturating_duration_since(last) < DOUBLE_CLICK)
}

/// The window mode after a full screen toggle.
#[must_use]
pub const fn toggled(mode: WindowMode) -> WindowMode {
    match mode {
        WindowMode::Windowed => WindowMode::BorderlessFullscreen(MonitorSelection::Current),
        _ => WindowMode::Windowed,
    }
}

/// The projection that shows all of a picture of `aspect`, letterboxed, whatever the window's
/// shape.
fn letterbox(aspect: f32) -> Projection {
    Projection::Orthographic(OrthographicProjection {
        scaling_mode: ScalingMode::AutoMin {
            min_width: aspect,
            min_height: 1.0,
        },
        ..OrthographicProjection::default_3d()
    })
}

/// Opens a window for each popped-out screen that has none yet and whose tile is ready.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn open_windows(
    popped: Res<PoppedShares>,
    open: Query<&ShareWindow>,
    tiles: Query<(&VideoTile, &MeshMaterial3d<TileMaterial>)>,
    rooms: Option<Res<RoomsState>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut next_layer: Local<usize>,
    mut commands: Commands,
) {
    let mut names = None;
    for track_id in &popped.0 {
        if open.iter().any(|window| &window.track_id == track_id) {
            continue;
        }
        let Some((tile, material)) = tiles.iter().find(|(tile, _)| &tile.track_id == track_id)
        else {
            continue;
        };
        let names =
            names.get_or_insert_with(|| rooms.as_deref().map(call_names).unwrap_or_default());
        let name = tile
            .participant
            .as_ref()
            .map(|who| display_name(&who.user_id, names));
        let aspect = tile.aspect();
        let size = open_size(aspect);
        let layer = RenderLayers::layer(FIRST_LAYER.saturating_add(*next_layer));
        *next_layer = next_layer.wrapping_add(1);
        let window = commands
            .spawn(Window {
                title: window_title(name.as_deref()),
                resolution: WindowResolution::new(size.x, size.y),
                ..default()
            })
            .id();
        let camera = commands
            .spawn((
                Camera3d::default(),
                Camera {
                    clear_color: ClearColorConfig::Custom(Color::BLACK),
                    ..default()
                },
                Msaa::Off,
                RenderTarget::Window(WindowRef::Entity(window)),
                letterbox(aspect),
                Transform::from_xyz(0.0, 0.0, 1.0).looking_at(Vec3::ZERO, Vec3::Y),
                layer.clone(),
                ShareWindowCamera,
            ))
            .id();
        let quad = commands
            .spawn((
                Mesh3d(meshes.add(Rectangle::new(1.0, 1.0))),
                // The tile's own material: one texture, drawn here and on the stage.
                MeshMaterial3d(material.0.clone()),
                Transform::from_scale(Vec3::new(aspect, 1.0, 1.0)),
                layer,
            ))
            .id();
        commands.entity(window).insert(ShareWindow {
            track_id: track_id.clone(),
            camera,
            quad,
            aspect,
        });
        tracing::info!(
            ?track_id,
            width = size.x,
            height = size.y,
            "pop-out window opened"
        );
    }
}

/// Keeps each pop-out's picture at its screen's shape as the share changes resolution.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn fit_windows(
    mut windows: Query<&mut ShareWindow>,
    tiles: Query<&VideoTile, Changed<VideoTile>>,
    mut quads: Query<&mut Transform>,
    mut cameras: Query<&mut Projection, With<ShareWindowCamera>>,
) {
    for tile in &tiles {
        let aspect = tile.aspect();
        for mut window in &mut windows {
            // A tile changes with every frame; its shape seldom does.
            if window.track_id != tile.track_id || (window.aspect - aspect).abs() < f32::EPSILON {
                continue;
            }
            window.aspect = aspect;
            if let Ok(mut transform) = quads.get_mut(window.quad) {
                transform.scale = Vec3::new(aspect, 1.0, 1.0);
            }
            if let Ok(mut projection) = cameras.get_mut(window.camera) {
                *projection = letterbox(aspect);
            }
        }
    }
}

/// Closes a pop-out whose screen was put back or whose share ended, and puts a screen back
/// when the user closed its window.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn close_windows(
    mut closed: MessageReader<bevy::window::WindowClosed>,
    mut popped: ResMut<PoppedShares>,
    windows: Query<(Entity, &ShareWindow)>,
    tiles: Query<&VideoTile>,
    mut gone: Local<HashMap<Entity, (TrackId, Entity, Entity)>>,
    mut commands: Commands,
) {
    // Bevy despawns a window the user closes; what it showed is cleared up here.
    for closed in closed.read() {
        if let Some((track_id, camera, quad)) = gone.remove(&closed.window) {
            tracing::info!(?track_id, "pop-out window closed by the user");
            popped.put_back(&track_id);
            commands.entity(camera).despawn();
            commands.entity(quad).despawn();
        }
    }
    for (entity, window) in &windows {
        gone.entry(entity)
            .or_insert_with(|| (window.track_id.clone(), window.camera, window.quad));
        let shared = tiles.iter().any(|tile| tile.track_id == window.track_id);
        if !shared {
            popped.put_back(&window.track_id);
        }
        if !shared || !popped.contains(&window.track_id) {
            tracing::info!(track_id = ?window.track_id, shared, "pop-out window closing");
            gone.remove(&entity);
            commands.entity(window.camera).despawn();
            commands.entity(window.quad).despawn();
            commands.entity(entity).despawn();
        }
    }
}

/// When each pop-out was last clicked, and when the mouse last moved over it.
#[derive(Default)]
struct Pointer {
    clicked: HashMap<Entity, Instant>,
    moved: HashMap<Entity, Instant>,
}

/// Double-click or F11 in a pop-out toggles its full screen, Escape leaves it, and the pointer
/// hides over it while the mouse rests. Escape in a pop-out is spent there.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]
fn window_input(
    (mut presses, mut clicks, mut moves): (
        MessageReader<KeyboardInput>,
        MessageReader<MouseButtonInput>,
        MessageReader<CursorMoved>,
    ),
    mut windows: Query<(Entity, &mut Window, &mut CursorOptions), With<ShareWindow>>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut pointer: Local<Pointer>,
    mut next: Option<ResMut<NextFrame>>,
) {
    let now = Instant::now();
    for press in presses.read() {
        let Ok((_, mut window, _)) = windows.get_mut(press.window) else {
            continue;
        };
        if press.state != ButtonState::Pressed || press.repeat {
            continue;
        }
        match press.key_code {
            FULLSCREEN_KEY => window.mode = toggled(window.mode),
            KeyCode::Escape => {
                keys.clear_just_pressed(KeyCode::Escape);
                if window.mode != WindowMode::Windowed {
                    window.mode = WindowMode::Windowed;
                }
            }
            _ => {}
        }
    }
    for click in clicks.read() {
        if click.button != MouseButton::Left || click.state != ButtonState::Pressed {
            continue;
        }
        let Ok((_, mut window, _)) = windows.get_mut(click.window) else {
            continue;
        };
        if is_double_click(pointer.clicked.get(&click.window).copied(), now) {
            window.mode = toggled(window.mode);
            pointer.clicked.remove(&click.window);
        } else {
            pointer.clicked.insert(click.window, now);
        }
        pointer.moved.insert(click.window, now);
    }
    for moved in moves.read() {
        pointer.moved.insert(moved.window, now);
    }
    pointer.moved.retain(|window, _| windows.contains(*window));
    pointer
        .clicked
        .retain(|window, _| windows.contains(*window));
    for (entity, _, mut cursor) in &mut windows {
        let rested = pointer.moved.entry(entity).or_insert(now).elapsed();
        let (hidden, wait) = calm(true, rested);
        if let (Some(wait), Some(next)) = (wait, next.as_mut()) {
            next.within(wait);
        }
        if cursor.visible == hidden {
            cursor.visible = !hidden;
        }
    }
}

pub(super) fn add(app: &mut App) {
    app.add_systems(
        PreUpdate,
        window_input
            .after(bevy::input::InputSystems)
            .run_if(resource_exists::<ButtonInput<KeyCode>>),
    )
    .add_systems(
        Update,
        (open_windows, fit_windows, close_windows)
            .chain()
            .after(crate::call::tiles::upload_frames),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wide_screen_opens_as_wide_as_allowed() {
        assert_eq!(open_size(16.0 / 9.0), UVec2::new(1280, 720));
        assert_eq!(open_size(21.0 / 9.0), UVec2::new(1280, 549));
    }

    #[test]
    fn a_tall_screen_opens_as_tall_as_allowed() {
        assert_eq!(open_size(0.5), UVec2::new(400, 800));
    }

    #[test]
    fn a_picture_with_no_shape_yet_opens_at_16_by_9() {
        assert_eq!(open_size(0.0), UVec2::new(1280, 720));
        assert_eq!(open_size(f32::NAN), UVec2::new(1280, 720));
    }

    #[test]
    fn the_title_names_the_sharer() {
        assert_eq!(window_title(Some("Sam")), "Sam's screen \u{b7} Photon");
        assert_eq!(window_title(None), "Your screen \u{b7} Photon");
    }

    #[test]
    fn two_quick_clicks_are_a_double_click_and_slow_ones_are_not() {
        let first = Instant::now();
        assert!(!is_double_click(None, first));
        assert!(is_double_click(
            Some(first),
            first + Duration::from_millis(200)
        ));
        assert!(!is_double_click(
            Some(first),
            first + Duration::from_millis(600)
        ));
    }

    #[test]
    fn full_screen_toggles_both_ways() {
        let full = toggled(WindowMode::Windowed);
        assert_eq!(
            full,
            WindowMode::BorderlessFullscreen(MonitorSelection::Current)
        );
        assert_eq!(toggled(full), WindowMode::Windowed);
    }
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "a test fails loudly on a missing entity or window"
)]
mod lifecycle {
    use bevy::asset::AssetPlugin;
    use bevy::window::WindowClosed;
    use elementium_platform::call_media::{FrameSlot, ParticipantId, TrackKind};

    use super::*;
    use crate::call::stage::StagePlugin;
    use crate::call::tiles::{TileRoster, TileTrack, TilesPlugin};

    const SCREEN: &str = "screen";

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<Mesh>()
            .init_asset::<StandardMaterial>()
            .add_message::<WindowClosed>()
            .add_message::<KeyboardInput>()
            .add_message::<MouseButtonInput>()
            .add_message::<CursorMoved>()
            .add_plugins((TilesPlugin, StagePlugin));
        add(&mut app);
        app.world_mut()
            .resource_mut::<TileRoster>()
            .set(vec![TileTrack {
                track_id: TrackId(SCREEN.to_owned()),
                kind: TrackKind::Screen,
                participant: Some(ParticipantId {
                    user_id: "@sam:example.org".to_owned(),
                    device_id: "D".to_owned(),
                }),
                slot: FrameSlot::default(),
            }]);
        app.update();
        app
    }

    fn pop(app: &mut App) {
        app.world_mut()
            .resource_mut::<PoppedShares>()
            .pop_out(TrackId(SCREEN.to_owned()));
        app.update();
        app.update();
    }

    fn windows(app: &mut App) -> Vec<(Entity, String)> {
        let world = app.world_mut();
        world
            .query_filtered::<(Entity, &Window), With<ShareWindow>>()
            .iter(world)
            .map(|(entity, window)| (entity, window.title.clone()))
            .collect()
    }

    fn cameras(app: &mut App) -> usize {
        let world = app.world_mut();
        world
            .query_filtered::<(), With<ShareWindowCamera>>()
            .iter(world)
            .count()
    }

    #[test]
    fn popping_out_opens_one_window_that_draws_the_tiles_own_material() {
        let mut app = app();
        pop(&mut app);
        let open = windows(&mut app);
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].1, "sam's screen \u{b7} Photon");
        let world = app.world_mut();
        let share = world
            .query::<&ShareWindow>()
            .single(world)
            .expect("one pop-out");
        let (camera, quad) = (share.camera, share.quad);
        let target = world.get::<RenderTarget>(camera).expect("camera target");
        assert!(
            matches!(target, RenderTarget::Window(WindowRef::Entity(window)) if *window == open[0].0),
            "the camera draws into the pop-out"
        );
        let tile_material = world
            .query::<(&VideoTile, &MeshMaterial3d<TileMaterial>)>()
            .single(world)
            .expect("one tile")
            .1
            .0
            .clone();
        let quad_material = world
            .get::<MeshMaterial3d<TileMaterial>>(quad)
            .expect("quad material");
        assert_eq!(quad_material.0, tile_material, "no copy of the picture");
        // The pop-out's layer is not the main scene's.
        let layers = world.get::<RenderLayers>(quad).expect("quad layer");
        assert!(!layers.intersects(&RenderLayers::default()));
        // Another frame opens nothing more.
        app.update();
        assert_eq!(windows(&mut app).len(), 1);
    }

    #[test]
    fn closing_the_window_puts_the_screen_back_and_clears_its_camera() {
        let mut app = app();
        pop(&mut app);
        let (window, _) = windows(&mut app)[0].clone();
        app.world_mut().despawn(window);
        app.world_mut().write_message(WindowClosed { window });
        app.update();
        assert!(app.world().resource::<PoppedShares>().0.is_empty());
        assert_eq!(cameras(&mut app), 0);
    }

    #[test]
    fn the_window_closes_when_the_share_ends() {
        let mut app = app();
        pop(&mut app);
        app.world_mut().resource_mut::<TileRoster>().set(Vec::new());
        app.update();
        app.update();
        assert!(windows(&mut app).is_empty());
        assert_eq!(cameras(&mut app), 0);
        assert!(app.world().resource::<PoppedShares>().0.is_empty());
    }

    #[test]
    fn putting_the_screen_back_closes_its_window() {
        let mut app = app();
        pop(&mut app);
        app.world_mut()
            .resource_mut::<PoppedShares>()
            .put_back(&TrackId(SCREEN.to_owned()));
        app.update();
        assert!(windows(&mut app).is_empty());
        assert_eq!(cameras(&mut app), 0);
    }
}
