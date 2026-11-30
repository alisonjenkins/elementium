//! While a screen is watched, the controls step aside when the mouse rests.
//!
//! After [`CALM_AFTER`] with no pointer or key input, [`WatchCalm`] turns on: the call bar, the
//! watched screen's name pill and the pointer hide, leaving the picture, the faces over it and
//! nothing else. Any input brings them back. Out of a watch party it is always off.
//!
//! No frame runs to time the rest: the system asks [`NextFrame`] for one at the moment the
//! controls are due to hide, and input wakes the app on its own.

use std::time::Duration;

use bevy::input::keyboard::KeyboardInput;
use bevy::input::mouse::{MouseButtonInput, MouseWheel};
use bevy::platform::time::Instant;
use bevy::prelude::*;
use bevy::window::{CursorOptions, PrimaryWindow};

use crate::call::stage::ShownFocus;
use crate::redraw::NextFrame;

/// How long the mouse rests before the controls hide.
pub const CALM_AFTER: Duration = Duration::from_secs(2);

/// Whether the watch party's controls are hidden, because the mouse is resting.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct WatchCalm(pub bool);

/// Whether the controls are hidden `rested` after the last input, and if not, how long until
/// they are: never out of a watch party.
#[must_use]
pub fn calm(watching: bool, rested: Duration) -> (bool, Option<Duration>) {
    if !watching {
        return (false, None);
    }
    CALM_AFTER
        .checked_sub(rested)
        .filter(|left| !left.is_zero())
        .map_or((true, None), |left| (false, Some(left)))
}

/// When the last input came, and whether a watch party was on then.
///
/// Read from the wall clock, not `Time<Real>`: after the app has slept, the first frame's
/// `Time` still says when the frame before it began, which would count the whole sleep as rest.
#[derive(Debug)]
struct LastInput {
    at: Instant,
    watching: bool,
}

impl Default for LastInput {
    fn default() -> Self {
        Self {
            at: Instant::now(),
            watching: false,
        }
    }
}

/// Keeps [`WatchCalm`] current from the input and the stage.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]
fn settle(
    (mut moves, mut buttons, mut wheels, mut keys): (
        MessageReader<CursorMoved>,
        MessageReader<MouseButtonInput>,
        MessageReader<MouseWheel>,
        MessageReader<KeyboardInput>,
    ),
    view: Res<ShownFocus>,
    mut last: Local<LastInput>,
    mut next: Option<ResMut<NextFrame>>,
    mut shown: ResMut<WatchCalm>,
) {
    // Every reader is drained, so old input never counts again.
    let input = [
        moves.read().count(),
        buttons.read().count(),
        wheels.read().count(),
        keys.read().count(),
    ]
    .iter()
    .any(|count| *count > 0);
    let now = Instant::now();
    // A watch party that has just started shows its controls for a while first.
    if input || view.watch != last.watching {
        *last = LastInput {
            at: now,
            watching: view.watch,
        };
    }
    let (wanted, wait) = calm(view.watch, now.saturating_duration_since(last.at));
    if let (Some(wait), Some(next)) = (wait, next.as_mut()) {
        next.within(wait);
    }
    if shown.0 != wanted {
        tracing::debug!(calm = wanted, "watch party controls");
        shown.0 = wanted;
    }
}

/// Hides the pointer over the window while the controls are hidden.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn hide_pointer(calm: Res<WatchCalm>, mut cursors: Query<&mut CursorOptions, With<PrimaryWindow>>) {
    if !calm.is_changed() {
        return;
    }
    for mut cursor in &mut cursors {
        if cursor.visible == calm.0 {
            cursor.visible = !calm.0;
        }
    }
}

/// Hides the watch party's controls while the mouse rests. Needs the window and input plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct WatchCalmPlugin;

impl Plugin for WatchCalmPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<WatchCalm>()
            .init_resource::<ShownFocus>()
            // Before `Update`, so every view that steps aside sees the same answer this frame.
            .add_systems(
                PreUpdate,
                (settle, hide_pointer)
                    .chain()
                    .after(bevy::input::InputSystems),
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn out_of_a_watch_party_the_controls_always_show() {
        assert_eq!(calm(false, Duration::from_mins(1)), (false, None));
    }

    #[test]
    fn the_controls_hide_once_the_mouse_has_rested_long_enough() {
        let soon = calm(true, Duration::from_millis(500));
        assert_eq!(soon, (false, Some(Duration::from_millis(1500))));
        assert_eq!(calm(true, CALM_AFTER), (true, None));
        assert_eq!(calm(true, Duration::from_secs(9)), (true, None));
    }
}
