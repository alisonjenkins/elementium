//! Texture-backed panels (research R1): Bevy 0.20 has no world-space text, so each panel is
//! ordinary 2D UI drawn by its own camera into an image, and a quad in the 3D scene shows
//! that image.
//!
//! [`spawn_panel`] makes the camera, image and quad and returns a [`Panel`]. A screen puts
//! its UI root under [`Panel::ui_camera`] with `UiTargetCamera`. Keyboard input and focus
//! work as in a 2D UI; pointing at a tilted quad is not wired up yet.

use bevy::camera::RenderTarget;
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;

/// Where a panel is and how large.
#[derive(Debug, Clone, Copy)]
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

/// Create a panel. `order` ranks its camera among the others; each panel needs its own.
pub fn spawn_panel(
    commands: &mut Commands,
    images: &mut Assets<Image>,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
    spec: PanelSpec,
    order: isize,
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
                clear_color: super::BACKGROUND.into(),
                ..default()
            },
            RenderTarget::Image(image.clone().into()),
        ))
        .id();
    let quad = commands
        .spawn((
            Mesh3d(meshes.add(Rectangle::new(spec.world.x, spec.world.y))),
            MeshMaterial3d(materials.add(StandardMaterial {
                base_color_texture: Some(image),
                unlit: true,
                ..default()
            })),
            spec.transform,
            PanelQuad,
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
