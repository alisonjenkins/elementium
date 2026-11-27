//! Where every panel sits in the scene, as plain data.
//!
//! The views take their [`PanelSpec`] from here, so one test can check the screens against
//! each other instead of each file only knowing its own position.
//!
//! Three planes face the camera (looking down -Z from [`CAMERA_Z`]):
//! - z = 0, signed out: the sign-in panel alone, or in its place the passphrase prompt while
//!   the browser's secret store is shut.
//! - z = 0, signed in: the room list and the timeline, side by side, or stacked in a tall
//!   window.
//! - z = [`STAGE_Z`]: the call's video tiles and participant list, in front of the chat while a
//!   call is held.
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

/// The chat panels side by side, as a wide window shows them.
pub const SIGNED_IN: [PanelSpec; 2] = [ROOM_LIST, TIMELINE];

/// The room list above the timeline, as a tall window shows them. The pair is centred, with
/// a 0.05 gap: 1.2 + 0.05 + 1.1 high in all.
pub const STACKED_ROOM_LIST: PanelSpec = PanelSpec {
    transform: Transform::from_xyz(0.0, 0.575, 0.0),
    ..ROOM_LIST
};

pub const STACKED_TIMELINE: PanelSpec = PanelSpec {
    transform: Transform::from_xyz(0.0, -0.625, 0.0),
    ..TIMELINE
};

pub const STACKED: [PanelSpec; 2] = [STACKED_ROOM_LIST, STACKED_TIMELINE];

/// One of the two chat panels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatPanel {
    RoomList,
    Timeline,
}

/// Where the chat panels go in a window of some shape, before scaling by `scale`.
#[derive(Debug, Clone, Copy)]
pub struct ChatLayout {
    pub room_list: PanelSpec,
    pub timeline: PanelSpec,
    pub scale: f32,
}

impl ChatLayout {
    /// The spec of one panel, at full size.
    #[must_use]
    pub const fn spec(&self, panel: ChatPanel) -> PanelSpec {
        match panel {
            ChatPanel::RoomList => self.room_list,
            ChatPanel::Timeline => self.timeline,
        }
    }
}

/// Side by side or stacked, whichever shows the panels larger at this width over height.
///
/// Wide windows keep the side-by-side design size; windows narrower than about square stack
/// the panels.
#[must_use]
pub fn chat_layout(aspect: f32) -> ChatLayout {
    let side = fit_scale(&SIGNED_IN, aspect);
    let stacked = fit_scale(&STACKED, aspect);
    let ([room_list, timeline], scale) = if stacked > side {
        (STACKED, stacked)
    } else {
        (SIGNED_IN, side)
    };
    ChatLayout {
        room_list,
        timeline,
        scale,
    }
}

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

/// The plane the call stage sits on: in front of the chat, behind the overlays.
pub const STAGE_Z: f32 = 0.2;

/// Where the call's video tiles go, over the top of the timeline while in a call. Only the
/// position and `world` size are used: the tiles are quads, not a panel.
pub const STAGE: PanelSpec = PanelSpec {
    pixels: UVec2::new(1050, 500),
    world: Vec2::new(1.05, 0.5),
    transform: Transform::from_xyz(0.62, 0.28, STAGE_Z),
};

/// Who is in the call, over the foot of the room list while in a call.
pub const PARTICIPANTS: PanelSpec = PanelSpec {
    pixels: UVec2::new(720, 240),
    world: Vec2::new(0.9, 0.3),
    transform: Transform::from_xyz(-0.55, -0.37, STAGE_Z),
};

/// Whether two panels' rectangles share any area when seen from the camera. Panels facing
/// the camera are axis-aligned, so this is a rectangle test on x and y.
#[must_use]
pub fn overlaps(a: &PanelSpec, b: &PanelSpec) -> bool {
    let (a_min, a_max) = seen_bounds(a);
    let (b_min, b_max) = seen_bounds(b);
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

/// How much of `under`'s height, from its top and as a fraction, `over` hides when seen
/// from the camera. Zero when they do not overlap.
#[must_use]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
pub fn covered_from_top(under: &PanelSpec, over: &PanelSpec) -> f32 {
    let (under_min, under_max) = seen_bounds(under);
    let (over_min, over_max) = seen_bounds(over);
    let apart = over_max.x <= under_min.x
        || over_min.x >= under_max.x
        || over_max.y <= under_min.y
        || over_min.y >= under_max.y;
    if apart || over_max.y < under_max.y {
        return 0.0;
    }
    ((under_max.y - over_min.y) / (under_max.y - under_min.y)).clamp(0.0, 1.0)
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

/// The panel's rectangle as the camera sees it, projected onto the chat's plane: a panel
/// nearer the camera looks larger and further from the centre.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn seen_bounds(spec: &PanelSpec) -> (Vec2, Vec2) {
    let (min, max) = bounds(spec);
    let scale = CAMERA_Z / (CAMERA_Z - spec.transform.translation.z);
    (min * scale, max * scale)
}
