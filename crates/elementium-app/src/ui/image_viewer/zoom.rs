//! How far into the viewer's picture the user has zoomed, and what that puts on screen.
//!
//! Zooming first grows the picture's box on screen, keeping the whole picture in it, until the
//! box meets the edge of the room the viewer has, one side and then the other. Only past that
//! does the picture grow inside the box, so the box shows part of it and the rest can be panned
//! to. [`ViewerZoom::frame`] works out both for a picture fitted at `drawn` pixels in an `area`.

#![allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]

use bevy::prelude::*;

/// The most the picture is magnified over its fitted size.
pub const MAX_ZOOM: f32 = 16.0;

/// How large the picture is drawn, and where.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewerZoom {
    /// How many times its fitted size the picture is drawn: 1 to [`MAX_ZOOM`].
    pub scale: f32,
    /// The point of the picture at the middle of the box, from 0 to 1 across it.
    pub centre: Vec2,
}

impl Default for ViewerZoom {
    fn default() -> Self {
        Self::FIT
    }
}

/// What a zoom puts on screen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    /// The box's size in pixels, centred in the room the viewer has.
    pub size: Vec2,
    /// The part of the picture the box shows, from 0 to 1 across it.
    pub view: Rect,
}

impl ViewerZoom {
    /// The whole picture at the size it is fitted at.
    pub const FIT: Self = Self {
        scale: 1.0,
        centre: Vec2::splat(0.5),
    };

    /// Whether it is drawn larger than fitted.
    #[must_use]
    pub fn is_zoomed(&self) -> bool {
        self.scale > 1.0
    }

    /// The box and the part of the picture in it, for a picture fitted at `drawn` pixels in an
    /// `area` of the window.
    #[must_use]
    pub fn frame(&self, drawn: Vec2, area: Vec2) -> Frame {
        let whole = (drawn * self.scale.clamp(1.0, MAX_ZOOM)).max(Vec2::ONE);
        let size = whole.min(area.max(drawn)).round();
        let shown = (size / whole).clamp(Vec2::ZERO, Vec2::ONE);
        let half = shown / 2.0;
        let centre = self.centre.clamp(half, Vec2::ONE - half);
        Frame {
            size,
            view: Rect::from_center_size(centre, shown),
        }
    }

    /// Zoomed by `factor` about the middle of the box.
    #[must_use]
    pub fn scaled(&self, factor: f32) -> Self {
        Self {
            scale: (self.scale * factor).clamp(1.0, MAX_ZOOM),
            centre: self.centre,
        }
    }

    /// Zoomed by `factor` about `at`, a point in the box from 0 to 1 across it, which stays
    /// over the same part of the picture where the box still reaches it.
    #[must_use]
    pub fn zoomed(&self, factor: f32, at: Vec2, drawn: Vec2, area: Vec2) -> Self {
        let before = self.frame(drawn, area);
        let at = at.clamp(Vec2::ZERO, Vec2::ONE);
        let point = before.view.min + at * before.view.size();
        // Where the pointer is on screen, from the middle of the room (the box stays centred).
        let pointer = (at - 0.5) * before.size;
        let scaled = self.scaled(factor);
        let after = Self {
            scale: scaled.scale,
            centre: point,
        }
        .frame(drawn, area);
        let at_after = (pointer / after.size.max(Vec2::ONE) + 0.5).clamp(Vec2::ZERO, Vec2::ONE);
        let centre = point - (at_after - 0.5) * after.view.size();
        Self {
            scale: scaled.scale,
            centre,
        }
        .kept_inside(drawn, area)
    }

    /// Moved by `by`, in shares of what the box shows: positive goes right and down.
    #[must_use]
    pub fn panned(&self, by: Vec2, drawn: Vec2, area: Vec2) -> Self {
        let view = self.frame(drawn, area).view;
        Self {
            scale: self.scale,
            centre: view.center() + by * view.size(),
        }
        .kept_inside(drawn, area)
    }

    /// Whether the box shows less than the whole picture, so there is something to pan to.
    #[must_use]
    pub fn can_pan(&self, drawn: Vec2, area: Vec2) -> bool {
        let shown = self.frame(drawn, area).view.size();
        shown.x < 1.0 || shown.y < 1.0
    }

    fn kept_inside(self, drawn: Vec2, area: Vec2) -> Self {
        Self {
            scale: self.scale,
            centre: self.frame(drawn, area).view.center(),
        }
    }

    /// The label the bar gives it: its size over the fitted size, as a percentage.
    #[must_use]
    pub fn percent_label(&self) -> String {
        let percent = (self.scale * 100.0).round();
        format!("{percent:.0}%")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DRAWN: Vec2 = Vec2::new(640.0, 400.0);
    const AREA: Vec2 = Vec2::new(1744.0, 956.0);

    fn close(a: Vec2, b: Vec2) -> bool {
        a.abs_diff_eq(b, 1e-3)
    }

    #[test]
    fn fitted_the_whole_picture_shows_at_its_fitted_size() {
        let frame = ViewerZoom::FIT.frame(DRAWN, AREA);
        assert_eq!(frame.size, DRAWN);
        assert_eq!(frame.view, Rect::new(0.0, 0.0, 1.0, 1.0));
    }

    #[test]
    fn zooming_first_grows_the_box_with_the_whole_picture_in_it() {
        let frame = ViewerZoom::FIT.scaled(2.0).frame(DRAWN, AREA);
        assert_eq!(frame.size, Vec2::new(1280.0, 800.0));
        assert_eq!(frame.view, Rect::new(0.0, 0.0, 1.0, 1.0));
    }

    #[test]
    fn past_the_room_the_box_stops_at_its_edges_and_the_picture_grows_inside_it() {
        // 2.25x is 1440 by 900: still inside 1744 by 956.
        let inside = ViewerZoom::FIT.scaled(2.25).frame(DRAWN, AREA);
        assert_eq!(inside.size, Vec2::new(1440.0, 900.0));
        // 2.5x is 1600 by 1000: the height meets the room first and is cut there.
        let tall = ViewerZoom::FIT.scaled(2.5).frame(DRAWN, AREA);
        assert_eq!(tall.size, Vec2::new(1600.0, 956.0));
        assert!((tall.view.width() - 1.0).abs() < 1e-6);
        assert!((tall.view.height() - 956.0 / 1000.0).abs() < 1e-3);
        // 4x is 2560 by 1600: the box fills the room and shows part of the picture.
        let deep = ViewerZoom::FIT.scaled(4.0).frame(DRAWN, AREA);
        assert_eq!(deep.size, AREA);
        assert!(close(deep.view.size(), AREA / Vec2::new(2560.0, 1600.0)));
        assert!(close(deep.view.center(), Vec2::splat(0.5)));
    }

    #[test]
    fn a_picture_already_filling_the_room_zooms_in_place() {
        let filling = Vec2::new(1744.0, 1090.0 * 956.0 / 1090.0);
        let frame = ViewerZoom::FIT.scaled(2.0).frame(filling, AREA);
        assert_eq!(frame.size, AREA.min(filling * 2.0));
        assert!(close(frame.view.size(), Vec2::splat(0.5)));
    }

    #[test]
    fn zooming_keeps_the_point_under_the_pointer_once_the_box_is_full() {
        let deep = ViewerZoom::FIT.scaled(4.0);
        let at = Vec2::new(0.2, 0.7);
        let before = deep.frame(DRAWN, AREA);
        let point = before.view.min + at * before.view.size();
        let more = deep.zoomed(1.5, at, DRAWN, AREA);
        let after = more.frame(DRAWN, AREA);
        assert!((more.scale - 6.0).abs() < 1e-5);
        assert!(close(after.view.min + at * after.view.size(), point));
    }

    #[test]
    fn zooming_keeps_the_point_under_the_pointer_while_the_box_grows() {
        // The box grows about the middle of the room, so the pointer's point moves outwards
        // with it until the box is full; the point under a pointer at the box's middle stays.
        let at = Vec2::splat(0.5);
        let grown = ViewerZoom::FIT.zoomed(2.0, at, DRAWN, AREA);
        assert!((grown.scale - 2.0).abs() < 1e-6);
        assert_eq!(grown.frame(DRAWN, AREA).view, Rect::new(0.0, 0.0, 1.0, 1.0));
        // Off-centre, once the growing box passes the pointer the point stays under it.
        let deep = ViewerZoom::FIT.scaled(3.0);
        let at = Vec2::new(0.8, 0.3);
        let before = deep.frame(DRAWN, AREA);
        let pointer = (at - 0.5) * before.size;
        let point = before.view.min + at * before.view.size();
        let after = deep.zoomed(1.25, at, DRAWN, AREA).frame(DRAWN, AREA);
        let at_after = pointer / after.size + 0.5;
        assert!(close(after.view.min + at_after * after.view.size(), point));
    }

    #[test]
    fn the_view_never_leaves_the_picture_and_panning_needs_a_cut() {
        assert!(!ViewerZoom::FIT.scaled(2.0).can_pan(DRAWN, AREA));
        let deep = ViewerZoom::FIT.scaled(8.0);
        assert!(deep.can_pan(DRAWN, AREA));
        let far = deep.panned(Vec2::splat(-50.0), DRAWN, AREA);
        assert!(close(far.frame(DRAWN, AREA).view.min, Vec2::ZERO));
        let other = deep.panned(Vec2::splat(50.0), DRAWN, AREA);
        assert!(close(other.frame(DRAWN, AREA).view.max, Vec2::ONE));
    }

    #[test]
    fn the_zoom_stays_between_fitted_and_the_most() {
        assert_eq!(ViewerZoom::FIT.scaled(0.1), ViewerZoom::FIT);
        assert!((ViewerZoom::FIT.scaled(100.0).scale - MAX_ZOOM).abs() < 1e-6);
        assert_eq!(ViewerZoom::FIT.percent_label(), "100%");
        assert_eq!(ViewerZoom::FIT.scaled(2.5).percent_label(), "250%");
    }
}
