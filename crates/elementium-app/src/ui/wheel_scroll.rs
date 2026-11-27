//! Mouse-wheel scrolling for panel lists.

use bevy::input::mouse::MouseScrollUnit;
use bevy::picking::events::PointerScroll;
use bevy::prelude::*;

/// How far one wheel notch moves a list: about one row.
const PIXELS_PER_LINE: f32 = 48.0;

/// The furthest a node scrolls down, in logical pixels.
///
/// Layout clamps the drawn offset but never writes it back to `ScrollPosition`, so a handler
/// that does not clamp lets the offset run past the end and the next scroll up looks dead.
#[must_use]
pub fn max_scroll(node: &ComputedNode) -> f32 {
    ((node.content_size.y - node.size.y) * node.inverse_scale_factor).max(0.0)
}

/// The new offset after a wheel move of `y` in `unit`, kept inside `0..=max`.
#[must_use]
pub fn scrolled(offset: f32, unit: MouseScrollUnit, y: f32, max: f32) -> f32 {
    let pixels = match unit {
        MouseScrollUnit::Line => y * PIXELS_PER_LINE,
        MouseScrollUnit::Pixel => y,
    };
    (offset.min(max) - pixels).clamp(0.0, max)
}

/// Observer for a scrollable node: the wheel over it, or over any child, scrolls it.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
pub fn scroll_with_wheel(
    scroll: On<PointerScroll>,
    mut lists: Query<(&mut ScrollPosition, &ComputedNode)>,
) {
    let Ok((mut position, node)) = lists.get_mut(scroll.entity) else {
        return;
    };
    position.0.y = scrolled(position.0.y, scroll.unit, scroll.y, max_scroll(node));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_near(got: f32, want: f32) {
        assert!((got - want).abs() < 1e-3, "got {got}, want {want}");
    }

    #[test]
    fn a_notch_down_moves_one_row() {
        assert_near(scrolled(0.0, MouseScrollUnit::Line, -1.0, 500.0), 48.0);
    }

    #[test]
    fn scrolling_stops_at_both_ends() {
        assert_near(scrolled(10.0, MouseScrollUnit::Line, 1.0, 500.0), 0.0);
        assert_near(scrolled(490.0, MouseScrollUnit::Pixel, -50.0, 500.0), 500.0);
    }

    #[test]
    fn an_offset_past_the_end_scrolls_up_from_the_end() {
        assert_near(
            scrolled(f32::MAX, MouseScrollUnit::Pixel, 20.0, 500.0),
            480.0,
        );
    }
}
