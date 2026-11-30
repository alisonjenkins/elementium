//! The focused (speaker) view: one tile as large as the stage lets it be, the others in a
//! filmstrip on whichever side has room to spare.
//!
//! A 16:9 tile in a tall stage is held back by the stage's width, so the height it cannot use
//! goes to a filmstrip below it. In a wide stage it is held back by the height, so the
//! filmstrip moves to its right. The focused tile and its filmstrip sit together in the middle
//! of the stage, with no empty band between them.

use bevy::prelude::*;

use super::stage::{GAP, TILE_SHAPE, cells, fit};

/// The least of the stage, along the filmstrip's side, the focused tile leaves for the filmstrip.
const STRIP_MIN_SHARE: f32 = 0.18;
/// The widest a filmstrip tile gets, as a share of the focused tile's width, so the focus
/// still stands out when the stage has room to spare.
const STRIP_TILE_MAX: f32 = 0.75;
/// How much larger one side must show the focused tile to win; closer than this and the side
/// with the larger filmstrip wins.
const CLEARLY_LARGER: f32 = 1.01;

/// Where the filmstrip goes beside the focused tile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StripSide {
    /// Under the focused tile, for a stage too tall for it.
    Below,
    /// To the right of the focused tile, for a stage too wide for it.
    Beside,
}

impl StripSide {
    /// A size from its extent along this side's stacking axis and across it.
    const fn size(self, along: f32, across: f32) -> Vec2 {
        match self {
            Self::Below => Vec2::new(across, along),
            Self::Beside => Vec2::new(along, across),
        }
    }

    /// `area`'s extent along this side's stacking axis, then across it.
    const fn split(self, area: Vec2) -> (f32, f32) {
        match self {
            Self::Below => (area.y, area.x),
            Self::Beside => (area.x, area.y),
        }
    }
}

/// The focused view laid out with its filmstrip on one side.
#[derive(Debug, Clone, PartialEq)]
pub struct Focused {
    pub side: StripSide,
    /// The focused tile's cell.
    pub main: Rect,
    /// The others' cells, in their order.
    pub strip: Vec<Rect>,
}

impl Focused {
    /// The width the focused tile is drawn at.
    fn main_width(&self) -> f32 {
        fit(TILE_SHAPE, self.main.size()).x
    }

    /// The width a filmstrip tile is drawn at.
    fn strip_width(&self) -> f32 {
        self.strip
            .first()
            .map_or(0.0, |cell| fit(TILE_SHAPE, cell.size()).x)
    }
}

/// The width a tile is drawn at with `others` tiles in a filmstrip of `size`.
fn strip_tile_width(others: usize, size: Vec2) -> f32 {
    cells(others, size)
        .first()
        .map_or(0.0, |cell| fit(TILE_SHAPE, cell.size()).x)
}

/// How much of the filmstrip, along `side`'s stacking axis, the drawn tiles of a filmstrip of
/// `others` over `strip` cover, with a gap's room around them.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn used_along(side: StripSide, others: usize, strip: Vec2) -> f32 {
    let (low, high) = cells(others, strip)
        .iter()
        .map(|cell| {
            let drawn = (fit(TILE_SHAPE, cell.size()) + GAP).min(cell.size());
            let half = side.split(drawn).0 / 2.0;
            let middle = side.split(cell.center()).0;
            (middle - half, middle + half)
        })
        .fold((f32::MAX, f32::MIN), |(low, high), (a, b)| {
            (low.min(a), high.max(b))
        });
    (high - low).max(0.0)
}

/// The focused view over `area`, centred on the origin with y up, with `others` tiles in a
/// filmstrip on `side`.
///
/// The focused tile takes as much of the stage as its shape can use, short of the filmstrip's
/// least share. The filmstrip takes what is left, but no more than keeps its tiles at
/// [`STRIP_TILE_MAX`] of the focused one; any space still over is shared out around the two,
/// so they stay together in the middle.
#[must_use]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
pub fn focused_on(side: StripSide, others: usize, area: Vec2) -> Focused {
    let (along, across) = side.split(area);
    let natural = match side {
        StripSide::Below => across / TILE_SHAPE,
        StripSide::Beside => across * TILE_SHAPE,
    } + GAP;
    let main_along = natural.min(along * (1.0 - STRIP_MIN_SHARE));
    let room = along - main_along;
    let cap = fit(TILE_SHAPE, side.size(main_along, across)).x * STRIP_TILE_MAX;
    let fits = |strip: f32| strip_tile_width(others, side.size(strip, across)) <= cap;
    let strip_along = if fits(room) {
        room
    } else {
        // The largest filmstrip whose tiles stay within the cap.
        let (mut low, mut high) = (0.0, room);
        for _ in 0..24 {
            let middle = f32::midpoint(low, high);
            if fits(middle) {
                low = middle;
            } else {
                high = middle;
            }
        }
        low
    };
    // The filmstrip's tiles may not fill it along the axis, held back by the room across it:
    // it gives back what they leave, so no band opens between them and the focus.
    let strip_along = used_along(side, others, side.size(strip_along, across)).min(strip_along);
    let total = main_along + strip_along;
    // Measured from the start of the stacking axis: the top for a filmstrip below, the left
    // for one beside.
    let main_middle = -total / 2.0 + main_along / 2.0;
    let strip_middle = total / 2.0 - strip_along / 2.0;
    let centre = |middle: f32| match side {
        StripSide::Below => Vec2::new(0.0, -middle),
        StripSide::Beside => Vec2::new(middle, 0.0),
    };
    let main = Rect::from_center_size(centre(main_middle), side.size(main_along, across));
    let strip_centre = centre(strip_middle);
    let strip = cells(others, side.size(strip_along, across))
        .into_iter()
        .map(|cell| Rect::from_center_size(cell.center() + strip_centre, cell.size()))
        .collect();
    Focused { side, main, strip }
}

/// The focused view over `area` with `others` tiles in its filmstrip, on the side that shows
/// the focused tile largest; on a near tie, the side that shows the filmstrip larger.
#[must_use]
pub fn focused(others: usize, area: Vec2) -> Focused {
    let below = focused_on(StripSide::Below, others, area);
    let beside = focused_on(StripSide::Beside, others, area);
    let (main_below, main_beside) = (below.main_width(), beside.main_width());
    if main_beside > main_below * CLEARLY_LARGER {
        beside
    } else if main_below > main_beside * CLEARLY_LARGER
        || below.strip_width() >= beside.strip_width()
    {
        below
    } else {
        beside
    }
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "tests index fixed-length layouts they just built, in f32 geometry"
)]
mod tests {
    use super::*;

    /// The stage in Alison's tall, narrow window: the old layout left wide bands above and
    /// below the focused tile.
    const TALL: Vec2 = Vec2::new(0.65, 1.27);
    /// A stage beside the chat in a wide window.
    const WIDE: Vec2 = Vec2::new(1.4, 0.65);
    /// A squarish stage, as in a window around 720 pixels wide.
    const SQUARE: Vec2 = Vec2::new(0.69, 0.56);

    fn drawn(cell: Rect) -> f32 {
        fit(TILE_SHAPE, cell.size()).x
    }

    fn within(cell: Rect, area: Vec2) -> bool {
        let bounds = Rect::from_center_size(Vec2::ZERO, area + Vec2::splat(1e-4));
        bounds.contains(cell.min) && bounds.contains(cell.max)
    }

    /// The old layout: the focused tile over the whole width and the top 80% of the stage.
    fn old_main_width(area: Vec2) -> f32 {
        fit(TILE_SHAPE, Vec2::new(area.x, area.y * 0.8)).x
    }

    #[test]
    fn a_tall_stage_puts_the_filmstrip_below_a_full_width_focus() {
        let shown = focused(1, TALL);
        assert_eq!(shown.side, StripSide::Below);
        assert!((shown.main.width() - TALL.x).abs() < 1e-5, "{shown:?}");
        assert!(shown.strip[0].max.y <= shown.main.min.y + 1e-5, "{shown:?}");
    }

    #[test]
    fn a_wide_stage_puts_the_filmstrip_beside_a_full_height_focus() {
        let shown = focused(2, WIDE);
        assert_eq!(shown.side, StripSide::Beside);
        assert!(
            shown.main.height() > WIDE.y - 1e-5,
            "the focus has the whole height: {shown:?}"
        );
        for cell in &shown.strip {
            assert!(cell.min.x >= shown.main.max.x - 1e-5, "{cell:?}");
        }
        // The others keep their order, top to bottom.
        assert!(shown.strip[0].center().y > shown.strip[1].center().y);
    }

    #[test]
    fn the_focus_is_never_smaller_than_the_old_layout_showed_it() {
        for area in [TALL, WIDE, SQUARE, Vec2::new(1.6, 0.9), Vec2::new(2.0, 1.0)] {
            for others in 1..8 {
                let shown = focused(others, area);
                assert!(
                    drawn(shown.main) >= old_main_width(area) - 1e-4,
                    "{others} others in {area}: {shown:?}"
                );
            }
        }
    }

    #[test]
    fn a_wide_stage_shows_the_focus_clearly_larger_than_before() {
        let shown = focused(2, WIDE);
        assert!(drawn(shown.main) > old_main_width(WIDE) * 1.15, "{shown:?}");
    }

    #[test]
    fn the_filmstrip_takes_the_space_the_focus_cannot_use() {
        // The old filmstrip was a fifth of the height whatever the stage's shape.
        let old_strip = |area: Vec2| fit(TILE_SHAPE, Vec2::new(area.x, area.y * 0.2)).x;
        for area in [TALL, SQUARE] {
            let shown = focused(1, area);
            assert!(drawn(shown.strip[0]) > old_strip(area), "{area}: {shown:?}");
        }
    }

    #[test]
    fn the_filmstrip_stays_clearly_smaller_than_the_focus() {
        for area in [TALL, Vec2::new(0.5, 3.0), WIDE, SQUARE] {
            let shown = focused(1, area);
            assert!(
                drawn(shown.strip[0]) <= drawn(shown.main) * STRIP_TILE_MAX + 1e-3,
                "{area}: {shown:?}"
            );
        }
    }

    #[test]
    fn the_focus_and_its_filmstrip_sit_together_in_the_middle() {
        for area in [TALL, Vec2::new(0.5, 3.0), WIDE, SQUARE] {
            let shown = focused(1, area);
            let strip = shown.strip[0];
            let (gap, before, after) = match shown.side {
                StripSide::Below => (
                    shown.main.min.y - strip.max.y,
                    area.y / 2.0 - shown.main.max.y,
                    strip.min.y + area.y / 2.0,
                ),
                StripSide::Beside => (
                    strip.min.x - shown.main.max.x,
                    shown.main.min.x + area.x / 2.0,
                    area.x / 2.0 - strip.max.x,
                ),
            };
            assert!(gap.abs() < 1e-5, "no band between them: {area} {shown:?}");
            assert!((before - after).abs() < 1e-4, "centred: {area} {shown:?}");
        }
    }

    #[test]
    fn no_band_opens_between_the_focus_and_filmstrip_tiles_held_back_across() {
        // Two others in a squarish stage: their row is held back by the width, so the
        // filmstrip is only as tall as their tiles.
        let shown = focused(2, SQUARE);
        assert_eq!(shown.side, StripSide::Below);
        let top = shown
            .strip
            .iter()
            .map(|cell| cell.max.y)
            .fold(f32::MIN, f32::max);
        let tile = fit(TILE_SHAPE, shown.strip[0].size());
        let gap = shown.main.min.y - (shown.strip[0].center().y + tile.y / 2.0);
        assert!(gap < GAP * 1.5, "{gap}: {shown:?}");
        assert!(top <= shown.main.min.y + 1e-5);
    }

    #[test]
    fn every_cell_stays_on_the_stage() {
        for area in [TALL, WIDE, SQUARE, Vec2::new(0.5, 3.0), Vec2::new(3.0, 0.5)] {
            for others in 1..12 {
                let shown = focused(others, area);
                assert_eq!(shown.strip.len(), others);
                assert!(within(shown.main, area), "{area}: {shown:?}");
                for cell in &shown.strip {
                    assert!(within(*cell, area), "{area} {others}: {cell:?}");
                    assert!(
                        cell.intersect(shown.main).is_empty()
                            || cell.intersect(shown.main).size().min_element() < 1e-5,
                        "{area} {others}: {cell:?} over {:?}",
                        shown.main
                    );
                }
            }
        }
    }
}
