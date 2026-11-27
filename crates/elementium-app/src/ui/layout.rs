//! Where every panel sits in the scene, as plain data.
//!
//! The views take their [`PanelSpec`] from here, so one test can check the screens against
//! each other instead of each file only knowing its own position.
//!
//! Three planes face the camera (looking down -Z from [`CAMERA_Z`]):
//! - z = 0, signed out: the sign-in panel alone, or in its place the passphrase prompt while
//!   the browser's secret store is shut.
//! - z = 0, signed in: the room list and the timeline, side by side.
//! - z = [`OVERLAY_Z`]: verification and recovery, in front of the chat when they are on.
//!
//! Within a plane no two panels that can be on at the same time overlap. An overlay covers
//! part of the chat on purpose: it is a step the user must finish or dismiss.

use bevy::prelude::*;

use super::panel::PanelSpec;

/// Distance of the scene camera from the origin.
pub const CAMERA_Z: f32 = 1.8;

/// The plane the overlays sit on, in front of the chat.
pub const OVERLAY_Z: f32 = 0.4;

/// Sits a little low so the logo above it and the panel are centred as one group.
pub const SIGN_IN: PanelSpec = PanelSpec {
    pixels: UVec2::new(960, 640),
    world: Vec2::new(1.2, 0.8),
    transform: Transform::from_xyz(0.0, -0.1, 0.0),
};

/// The Photon logo above the sign-in panel while signed out. Its pixels are the logo crop.
pub const LOGO: PanelSpec = PanelSpec {
    pixels: UVec2::new(940, 640),
    world: Vec2::new(0.47, 0.32),
    transform: Transform::from_xyz(0.0, 0.5, 0.0),
};

/// The screens shown while signed out, scaled together by [`fit_scale`].
pub const SIGNED_OUT: [PanelSpec; 2] = [SIGN_IN, LOGO];

/// Share of the view kept clear around a scaled group, so it never touches the edge.
pub const FIT_MARGIN: f32 = 0.06;

/// The passphrase prompt takes the sign-in panel's place: sign-in is hidden while it shows.
pub const PASSPHRASE: PanelSpec = SIGN_IN;

pub const ROOM_LIST: PanelSpec = PanelSpec {
    pixels: UVec2::new(720, 960),
    world: Vec2::new(0.9, 1.2),
    transform: Transform::from_xyz(-0.55, 0.0, 0.0),
};

pub const TIMELINE: PanelSpec = PanelSpec {
    pixels: UVec2::new(960, 960),
    world: Vec2::new(1.1, 1.1),
    transform: Transform::from_xyz(0.65, 0.0, 0.0),
};

pub const VERIFICATION: PanelSpec = PanelSpec {
    pixels: UVec2::new(800, 800),
    world: Vec2::new(0.9, 0.9),
    transform: Transform::from_xyz(-0.5, -0.1, OVERLAY_Z),
};

pub const RECOVERY: PanelSpec = PanelSpec {
    pixels: UVec2::new(800, 800),
    world: Vec2::new(0.9, 0.9),
    transform: Transform::from_xyz(0.5, -0.1, OVERLAY_Z),
};

/// The in-call controls, under the chat on the same plane. It only shows during a call.
pub const CALL_BAR: PanelSpec = PanelSpec {
    pixels: UVec2::new(1280, 112),
    world: Vec2::new(1.6, 0.14),
    transform: Transform::from_xyz(0.1, -0.675, 0.0),
};

/// Whether two panels' rectangles share any area when seen from the camera. Panels facing
/// the camera are axis-aligned, so this is a rectangle test on x and y.
#[must_use]
pub fn overlaps(a: &PanelSpec, b: &PanelSpec) -> bool {
    let (a_min, a_max) = bounds(a);
    let (b_min, b_max) = bounds(b);
    a_min.x < b_max.x && b_min.x < a_max.x && a_min.y < b_max.y && b_min.y < a_max.y
}

/// Whether the whole panel is inside the view of a camera at [`CAMERA_Z`] with Bevy's default
/// vertical field of view and the given width over height.
#[must_use]
pub fn fits_in_view(spec: &PanelSpec, aspect: f32) -> bool {
    let (min, max) = bounds(spec);
    let half_height = half_view_height(spec);
    let half_width = half_height * aspect;
    min.x >= -half_width && max.x <= half_width && min.y >= -half_height && max.y <= half_height
}

/// The largest scale, at most 1, at which every panel in `specs`, scaled about the view's
/// centre, fits a window of the given width over height with [`FIT_MARGIN`] to spare.
///
/// A narrow or portrait window shrinks the group; a wide one leaves it at its design size.
#[must_use]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
pub fn fit_scale(specs: &[PanelSpec], aspect: f32) -> f32 {
    let room = 1.0 - FIT_MARGIN;
    specs.iter().fold(1.0_f32, |scale, spec| {
        let (min, max) = bounds(spec);
        let half_height = half_view_height(spec);
        let half_width = half_height * aspect;
        let reach = Vec2::new(min.x.abs().max(max.x.abs()), min.y.abs().max(max.y.abs()));
        let fits = Vec2::new(half_width, half_height) * room / reach;
        scale.min(fits.min_element())
    })
}

/// Where a panel goes when its group is scaled by `scale` about the view's centre. It stays
/// on its own plane.
#[must_use]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
pub fn fitted(spec: &PanelSpec, scale: f32) -> Transform {
    let mut transform = spec.transform;
    transform.translation = spec.transform.translation * Vec3::new(scale, scale, 1.0);
    transform.scale = Vec3::new(scale, scale, 1.0);
    transform
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn half_view_height(spec: &PanelSpec) -> f32 {
    (CAMERA_Z - spec.transform.translation.z) * (PerspectiveProjection::default().fov / 2.0).tan()
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn bounds(spec: &PanelSpec) -> (Vec2, Vec2) {
    let centre = spec.transform.translation.truncate();
    let half = spec.world / 2.0;
    (centre - half, centre + half)
}
