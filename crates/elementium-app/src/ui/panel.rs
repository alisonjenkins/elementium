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
use bevy::render::render_resource::TextureFormat;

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
    let image = images.add(Image::new_target_texture(
        spec.pixels.x,
        spec.pixels.y,
        TextureFormat::Rgba8Unorm,
        Some(TextureFormat::Rgba8UnormSrgb),
    ));
    let ui_camera = commands
        .spawn((
            Camera2d,
            Camera {
                order: order.saturating_neg().saturating_sub(1),
                clear_color: look.clear_color().into(),
                ..default()
            },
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
            PanelSurface {
                spec,
                target: NormalizedRenderTarget::Image(image.into()),
            },
        ))
        .id();
    Panel { ui_camera, quad }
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
