//! Texture-backed panels (research R1): Bevy 0.20 has no world-space text, so each panel is
//! ordinary 2D UI drawn by its own camera into an image, and a quad in the 3D scene shows
//! that image.
//!
//! [`spawn_panel`] makes the camera, image and quad and returns a [`Panel`]. A screen puts
//! its UI root under [`Panel::ui_camera`] with `UiTargetCamera`. Keyboard input and focus
//! work as in a 2D UI. The mouse reaches the UI through [`super::panel_pointer`]; the call bar
//! also hit-tests with [`panel_pixel`].

use bevy::camera::{NormalizedRenderTarget, RenderTarget};
use bevy::prelude::*;
use bevy::render::render_resource::{TextureFormat, TextureUsages};

/// Where a panel is and how large.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PanelSpec {
    /// The image's size in pixels, which is the UI's coordinate space.
    pub pixels: UVec2,
    /// The quad's size in world units.
    pub world: Vec2,
    pub transform: Transform,
}

/// A panel's parts.
#[derive(Debug, Clone, Copy)]
pub struct Panel {
    /// The camera that draws the panel's UI. Put UI roots under it with `UiTargetCamera`.
    pub ui_camera: Entity,
    /// The quad in the 3D scene. Hide it to hide the panel.
    pub quad: Entity,
}

/// Marks the quad of a panel.
#[derive(Component, Debug, Clone, Copy)]
pub struct PanelQuad;

/// What the pointer needs to know about a panel's quad: where it is, and which image its UI is
/// drawn into. Pointer events aimed at that image reach the panel's UI.
#[derive(Component, Debug, Clone)]
pub struct PanelSurface {
    pub spec: PanelSpec,
    pub target: NormalizedRenderTarget,
}

/// How a panel's surface meets the scene behind it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PanelLook {
    /// A solid panel on the window's background colour.
    #[default]
    Opaque,
    /// Only what the UI draws is shown; the rest lets the scene through. The UI gives itself
    /// a translucent fill to read as glass.
    Glass,
}

impl PanelLook {
    /// What the panel's camera clears its image to before drawing the UI.
    #[must_use]
    pub const fn clear_color(self) -> Color {
        match self {
            Self::Opaque => super::BACKGROUND,
            Self::Glass => Color::NONE,
        }
    }

    /// How the quad blends its image over the scene. UI drawn over a cleared-to-transparent
    /// image comes out premultiplied by its alpha, so glass blends it that way.
    #[must_use]
    pub const fn alpha_mode(self) -> AlphaMode {
        match self {
            Self::Opaque => AlphaMode::Opaque,
            Self::Glass => AlphaMode::Premultiplied,
        }
    }
}

/// The image a panel's camera draws into, with no CPU-side pixels.
///
/// The camera fills it on the GPU; Bevy's zero-filled copy would sit in RAM for nothing, and
/// be cloned again into the render world on every change.
#[must_use]
pub fn target_image(pixels: UVec2) -> Image {
    let mut image = Image::new_target_texture(
        pixels.x,
        pixels.y,
        TextureFormat::Rgba8Unorm,
        Some(TextureFormat::Rgba8UnormSrgb),
    );
    image.data = None;
    // Without CPU pixels, Bevy keeps the picture across a resize by copying the old texture.
    image.texture_descriptor.usage |= TextureUsages::COPY_SRC;
    image
}

/// Create an opaque panel. `order` ranks its camera among the others; each panel needs its own.
pub fn spawn_panel(
    commands: &mut Commands,
    images: &mut Assets<Image>,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
    spec: PanelSpec,
    order: isize,
) -> Panel {
    spawn_panel_with(
        commands,
        images,
        meshes,
        materials,
        spec,
        order,
        PanelLook::Opaque,
    )
}

/// Create a panel with the given look. See [`spawn_panel`].
pub fn spawn_panel_with(
    commands: &mut Commands,
    images: &mut Assets<Image>,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
    spec: PanelSpec,
    order: isize,
    look: PanelLook,
) -> Panel {
    let image = images.add(target_image(spec.pixels));
    let ui_camera = commands
        .spawn((
            Camera2d,
            Camera {
                order: order.saturating_neg().saturating_sub(1),
                clear_color: look.clear_color().into(),
                ..default()
            },
            // UI draws its own smooth edges; 4x MSAA would only add a multisampled copy of
            // the panel in GPU memory and four times the fill.
            Msaa::Off,
            RenderTarget::Image(image.clone().into()),
        ))
        .id();
    let quad = commands
        .spawn((
            Mesh3d(meshes.add(Rectangle::new(spec.world.x, spec.world.y))),
            MeshMaterial3d(materials.add(StandardMaterial {
                base_color_texture: Some(image.clone()),
                unlit: true,
                alpha_mode: look.alpha_mode(),
                ..default()
            })),
            spec.transform,
            PanelQuad,
            PanelCamera(ui_camera),
            PanelSurface {
                spec,
                target: NormalizedRenderTarget::Image(image.into()),
            },
        ))
        .id();
    Panel { ui_camera, quad }
}

/// The camera that draws a panel's quad's image.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct PanelCamera(pub Entity);

/// The size a hidden panel's image shrinks to.
const ASLEEP: UVec2 = UVec2::ONE;

/// Resize `surface`'s image to `pixels`. Returns whether it changed.
fn resize_target(images: &mut Assets<Image>, surface: &PanelSurface, pixels: UVec2) -> bool {
    let NormalizedRenderTarget::Image(target) = &surface.target else {
        return false;
    };
    if images
        .get(&target.handle)
        .is_none_or(|image| image.size() == pixels)
    {
        return false;
    }
    let Some(mut image) = images.get_mut(&target.handle) else {
        return false;
    };
    image.resize(bevy::render::render_resource::Extent3d {
        width: pixels.x,
        height: pixels.y,
        depth_or_array_layers: 1,
    });
    true
}

/// A hidden panel's camera stops drawing and its image shrinks to one pixel, so a closed dialog
/// costs no GPU time or memory. Bevy frees the textures only that camera used.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
pub fn sleep_hidden_panels(
    mut commands: Commands,
    quads: Query<
        (Entity, &PanelCamera, &PanelSurface, &InheritedVisibility),
        Changed<InheritedVisibility>,
    >,
    mut cameras: Query<&mut Camera>,
    mut images: Option<ResMut<Assets<Image>>>,
) {
    for (quad, owner, surface, shown) in &quads {
        let active = shown.get();
        if let Ok(mut camera) = cameras.get_mut(owner.0)
            && camera.is_active != active
        {
            camera.is_active = active;
        }
        let pixels = if active { surface.spec.pixels } else { ASLEEP };
        if let Some(images) = images.as_mut()
            && resize_target(images, surface, pixels)
            && active
        {
            commands.entity(quad).insert(super::fit::RefreshMaterial(2));
        }
    }
}

type ShownQuad = (Entity, &'static PanelSurface, &'static Visibility);

/// Grows a panel's image back as soon as it is shown, before cameras and layout read its size,
/// so its first frame is drawn at full size.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
pub fn wake_shown_panels(
    mut commands: Commands,
    quads: Query<ShownQuad, (With<PanelCamera>, Changed<Visibility>)>,
    mut images: Option<ResMut<Assets<Image>>>,
) {
    let Some(images) = images.as_mut() else {
        return;
    };
    for (quad, surface, visibility) in &quads {
        if *visibility != Visibility::Hidden && resize_target(images, surface, surface.spec.pixels)
        {
            commands.entity(quad).insert(super::fit::RefreshMaterial(2));
        }
    }
}

/// Add a camera looking at the panels if the scene has none.
///
/// Every panel's plugin asks for one at start-up. Running exclusively makes each ask see the
/// camera an earlier one added, so the scene ends with exactly one.
pub fn ensure_scene_camera(world: &mut World) {
    let has_camera = world.query::<&Camera3d>().iter(world).next().is_some();
    if !has_camera {
        world.spawn((
            Camera3d::default(),
            Msaa::Off,
            Transform::from_xyz(0.0, 0.0, super::layout::CAMERA_Z).looking_at(Vec3::ZERO, Vec3::Y),
        ));
    }
}

/// Where `ray` meets the panel's quad, in the panel's pixels (origin top left), or `None` when it
/// misses the quad or points away from it.
#[must_use]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
pub fn panel_pixel(spec: &PanelSpec, ray: Ray3d) -> Option<Vec2> {
    panel_hit(spec, ray).map(|(pixel, _)| pixel)
}

/// As [`panel_pixel`], with the distance along `ray` to the quad, to rank overlapping panels.
#[must_use]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
pub fn panel_hit(spec: &PanelSpec, ray: Ray3d) -> Option<(Vec2, f32)> {
    let normal = Dir3::new(spec.transform.rotation * Vec3::Z).ok()?;
    let distance = ray.intersect_plane(spec.transform.translation, InfinitePlane3d::new(normal))?;
    let local = spec
        .transform
        .compute_affine()
        .inverse()
        .transform_point3(ray.get_point(distance))
        .truncate();
    let unit = Vec2::new(local.x / spec.world.x + 0.5, 0.5 - local.y / spec.world.y);
    ((0.0..=1.0).contains(&unit.x) && (0.0..=1.0).contains(&unit.y))
        .then(|| (unit * spec.pixels.as_vec2(), distance))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]
    use super::*;

    const SPEC: PanelSpec = PanelSpec {
        pixels: UVec2::new(200, 100),
        world: Vec2::new(2.0, 1.0),
        transform: Transform::from_xyz(1.0, 0.0, 0.0),
    };

    fn from_front(x: f32, y: f32) -> Ray3d {
        Ray3d::new(Vec3::new(x, y, 2.0), Dir3::NEG_Z)
    }

    #[test]
    fn a_panel_image_holds_no_pixels_in_ram() {
        let image = target_image(UVec2::new(640, 480));
        assert_eq!(image.size(), UVec2::new(640, 480));
        assert!(
            image.data.is_none(),
            "the GPU fills it; a CPU copy is waste"
        );
        assert!(
            image
                .texture_descriptor
                .usage
                .contains(TextureUsages::COPY_SRC),
            "a resize copies the old texture into the new one"
        );
    }

    #[test]
    fn a_hidden_panel_stops_its_camera_and_a_shown_one_starts_it() {
        let mut app = App::new();
        app.init_resource::<Assets<Image>>()
            .add_systems(Update, sleep_hidden_panels);
        let image = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(target_image(SPEC.pixels));
        let camera = app.world_mut().spawn(Camera::default()).id();
        let quad = app
            .world_mut()
            .spawn((
                PanelCamera(camera),
                PanelSurface {
                    spec: SPEC,
                    target: NormalizedRenderTarget::Image(image.clone().into()),
                },
                InheritedVisibility::HIDDEN,
            ))
            .id();
        let size = |app: &App| {
            app.world()
                .resource::<Assets<Image>>()
                .get(&image)
                .expect("image")
                .size()
        };
        app.update();
        assert!(!app.world().get::<Camera>(camera).expect("camera").is_active);
        assert_eq!(size(&app), UVec2::ONE, "a hidden panel holds one pixel");
        *app.world_mut()
            .get_mut::<InheritedVisibility>(quad)
            .expect("quad") = InheritedVisibility::VISIBLE;
        app.update();
        assert!(app.world().get::<Camera>(camera).expect("camera").is_active);
        assert_eq!(size(&app), SPEC.pixels, "a shown panel is full size again");
        assert!(
            app.world()
                .get::<super::super::fit::RefreshMaterial>(quad)
                .is_some(),
            "its quad must pick up the new texture"
        );
    }

    #[test]
    fn the_default_look_is_the_old_opaque_panel() {
        let look = PanelLook::default();
        assert_eq!(look, PanelLook::Opaque);
        assert_eq!(look.clear_color(), crate::ui::BACKGROUND);
        assert_eq!(look.alpha_mode(), AlphaMode::Opaque);
    }

    #[test]
    fn glass_clears_to_transparent_and_blends_premultiplied() {
        assert!(PanelLook::Glass.clear_color().alpha().abs() < f32::EPSILON);
        assert_eq!(PanelLook::Glass.alpha_mode(), AlphaMode::Premultiplied);
    }

    #[test]
    fn centre_and_corners_map_to_pixels() {
        assert_eq!(
            panel_pixel(&SPEC, from_front(1.0, 0.0)),
            Some(Vec2::new(100.0, 50.0))
        );
        assert_eq!(
            panel_pixel(&SPEC, from_front(0.0, 0.5)),
            Some(Vec2::new(0.0, 0.0))
        );
        assert_eq!(
            panel_pixel(&SPEC, from_front(2.0, -0.5)),
            Some(Vec2::new(200.0, 100.0))
        );
    }

    #[test]
    fn a_miss_or_a_ray_pointing_away_is_none() {
        assert_eq!(panel_pixel(&SPEC, from_front(3.5, 0.0)), None);
        assert_eq!(panel_pixel(&SPEC, from_front(1.0, 0.6)), None);
        let away = Ray3d::new(Vec3::new(1.0, 0.0, 2.0), Dir3::Z);
        assert_eq!(panel_pixel(&SPEC, away), None);
    }

    #[test]
    fn a_hit_reports_its_distance() {
        assert_eq!(
            panel_hit(&SPEC, from_front(1.0, 0.0)),
            Some((Vec2::new(100.0, 50.0), 2.0))
        );
    }

    #[test]
    fn spawning_a_glass_panel_sets_camera_order_clear_color_and_alpha_mode() {
        use bevy::camera::ClearColorConfig;
        use bevy::ecs::system::RunSystemOnce;

        let mut world = World::new();
        world.init_resource::<Assets<Image>>();
        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<Assets<StandardMaterial>>();
        let order: isize = 3;
        let panel = world.run_system_once(
            move |mut commands: Commands,
                  mut images: ResMut<Assets<Image>>,
                  mut meshes: ResMut<Assets<Mesh>>,
                  mut materials: ResMut<Assets<StandardMaterial>>| {
                spawn_panel_with(
                    &mut commands,
                    &mut images,
                    &mut meshes,
                    &mut materials,
                    SPEC,
                    order,
                    PanelLook::Glass,
                )
            },
        );
        assert!(panel.is_ok(), "{panel:?}");
        let Some(panel) = panel.ok() else {
            return;
        };
        let camera = world.get::<Camera>(panel.ui_camera);
        assert_eq!(
            camera.map(|c| c.order),
            Some(order.saturating_neg().saturating_sub(1))
        );
        let clear = camera.map(|c| c.clear_color);
        assert!(
            matches!(clear, Some(ClearColorConfig::Custom(c)) if c == PanelLook::Glass.clear_color()),
            "{clear:?}"
        );
        let alpha_mode = world
            .get::<MeshMaterial3d<StandardMaterial>>(panel.quad)
            .and_then(|handle| world.resource::<Assets<StandardMaterial>>().get(&handle.0))
            .map(|material| material.alpha_mode);
        assert_eq!(alpha_mode, Some(AlphaMode::Premultiplied));
    }
}
