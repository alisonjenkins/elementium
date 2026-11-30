//! Zooming in on a watched screen share, to read small text on it.
//!
//! [`ShareZoom`] says which part of the watched picture fills its tile: all of it at 1×, a
//! smaller window into it when zoomed in. The window is in the picture's own coordinates, 0 to
//! 1 from the top left, and never leaves the picture. Zooming keeps the point under the pointer
//! where it is, and panning moves by a share of what is in view, so a wheel notch feels the
//! same at any zoom.

#![allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]

use bevy::prelude::*;
use elementium_platform::call_media::TrackId;

/// The most a share is magnified.
pub const MAX_ZOOM: f32 = 8.0;
/// How much one wheel notch, or one press of + or −, zooms by.
pub const ZOOM_STEP: f32 = 1.25;
/// How far one wheel notch pans, as a share of what is in view.
pub const PAN_STEP: f32 = 0.1;

/// The part of the watched share shown, and which share it is for.
#[derive(Resource, Debug, Clone, Copy, PartialEq)]
pub struct ShareZoom {
    /// How many times larger than fitted the picture is drawn: 1 to [`MAX_ZOOM`].
    pub scale: f32,
    /// The middle of the part in view, in the picture's coordinates from the top left.
    pub centre: Vec2,
}

impl Default for ShareZoom {
    fn default() -> Self {
        Self::FIT
    }
}

impl ShareZoom {
    /// The whole picture, as it is before any zoom.
    pub const FIT: Self = Self {
        scale: 1.0,
        centre: Vec2::splat(0.5),
    };

    /// The part of the picture in view, from 0 to 1 across it, kept inside it.
    #[must_use]
    pub fn view(&self) -> Rect {
        let size = Vec2::splat(1.0 / self.scale.clamp(1.0, MAX_ZOOM));
        let half = size / 2.0;
        let centre = self.centre.clamp(half, Vec2::ONE - half);
        Rect::from_center_size(centre, size)
    }

    /// Zoomed by `factor` about `at`, a point in the tile from 0 to 1 across it, which stays
    /// over the same part of the picture.
    #[must_use]
    pub fn zoomed(&self, factor: f32, at: Vec2) -> Self {
        let view = self.view();
        let point = view.min + at.clamp(Vec2::ZERO, Vec2::ONE) * view.size();
        let scale = (self.scale * factor).clamp(1.0, MAX_ZOOM);
        let size = Vec2::splat(1.0 / scale);
        let centre = point - at.clamp(Vec2::ZERO, Vec2::ONE) * size + size / 2.0;
        Self { scale, centre }.kept_inside()
    }

    /// Moved by `by`, in shares of what is in view: positive goes right and down.
    #[must_use]
    pub fn panned(&self, by: Vec2) -> Self {
        let view = self.view();
        Self {
            scale: self.scale,
            centre: view.center() + by * view.size(),
        }
        .kept_inside()
    }

    /// Whether any zoom is on.
    #[must_use]
    pub fn is_zoomed(&self) -> bool {
        self.scale > 1.0
    }

    /// The same zoom with its centre moved so the view is inside the picture.
    fn kept_inside(self) -> Self {
        Self {
            scale: self.scale.clamp(1.0, MAX_ZOOM),
            centre: self.view().center(),
        }
    }

    /// The scale as a share of the slider, 0 at 1× to 1 at [`MAX_ZOOM`], evenly per doubling.
    #[must_use]
    pub fn slider(&self) -> f32 {
        self.scale
            .clamp(1.0, MAX_ZOOM)
            .log(MAX_ZOOM)
            .clamp(0.0, 1.0)
    }

    /// The zoom at `share` along the slider, about the middle of the view.
    #[must_use]
    pub fn at_slider(&self, share: f32) -> Self {
        let scale = MAX_ZOOM.powf(share.clamp(0.0, 1.0));
        self.zoomed(scale / self.scale.max(1.0), Vec2::splat(0.5))
    }
}

/// The share the zoom belongs to: a new share, or none, starts again at [`ShareZoom::FIT`].
#[derive(Resource, Debug, Default, Clone, PartialEq, Eq)]
pub struct ZoomedShare(pub Option<TrackId>);

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Vec2, b: Vec2) -> bool {
        a.abs_diff_eq(b, 1e-5)
    }

    #[test]
    fn fitted_the_whole_picture_is_in_view() {
        assert_eq!(ShareZoom::FIT.view(), Rect::new(0.0, 0.0, 1.0, 1.0));
        assert!(!ShareZoom::FIT.is_zoomed());
    }

    #[test]
    fn zooming_keeps_the_point_under_the_pointer() {
        let at = Vec2::new(0.25, 0.75);
        let zoomed = ShareZoom::FIT.zoomed(2.0, at);
        assert!((zoomed.scale - 2.0).abs() < 1e-6);
        let view = zoomed.view();
        assert!(close(view.size(), Vec2::splat(0.5)));
        let under = view.min + at * view.size();
        assert!(close(under, at), "{under}");
        // Again, from a zoomed view.
        let again = zoomed.zoomed(1.5, Vec2::new(0.5, 0.5));
        let before = view.center();
        assert!(close(again.view().center(), before));
    }

    #[test]
    fn the_view_never_leaves_the_picture() {
        let corner = ShareZoom::FIT.zoomed(4.0, Vec2::ZERO);
        assert!(close(corner.view().min, Vec2::ZERO));
        let far = corner.panned(Vec2::new(-5.0, -5.0));
        assert!(close(far.view().min, Vec2::ZERO));
        let other = corner.panned(Vec2::new(50.0, 50.0));
        assert!(close(other.view().max, Vec2::ONE));
    }

    #[test]
    fn zoom_stays_between_fit_and_the_most() {
        assert!((ShareZoom::FIT.zoomed(0.5, Vec2::ZERO).scale - 1.0).abs() < 1e-6);
        let most = ShareZoom::FIT.zoomed(100.0, Vec2::splat(0.5));
        assert!((most.scale - MAX_ZOOM).abs() < 1e-6);
    }

    #[test]
    fn panning_moves_by_a_share_of_the_view() {
        let zoomed = ShareZoom::FIT.zoomed(4.0, Vec2::splat(0.5));
        let moved = zoomed.panned(Vec2::new(0.0, PAN_STEP));
        let step = moved.view().center() - zoomed.view().center();
        assert!(close(step, Vec2::new(0.0, PAN_STEP * 0.25)), "{step}");
        assert_eq!(
            ShareZoom::FIT.panned(Vec2::ONE),
            ShareZoom::FIT,
            "fitted, nowhere to go"
        );
    }

    #[test]
    fn the_slider_runs_evenly_per_doubling() {
        assert!(ShareZoom::FIT.slider().abs() < 1e-6);
        let two = ShareZoom::FIT.at_slider(1.0 / 3.0);
        assert!((two.scale - 2.0).abs() < 1e-4, "{}", two.scale);
        assert!((two.slider() - 1.0 / 3.0).abs() < 1e-4);
        assert!((ShareZoom::FIT.at_slider(1.0).slider() - 1.0).abs() < 1e-6);
    }
}
