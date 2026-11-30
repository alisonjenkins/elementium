//! While a screen is watched the call's controls float over the stream: the card behind them
//! goes clear, and when the mouse rests they fade out rather than vanish, then step aside so
//! no click lands on them unseen. Any input brings them straight back.
//!
//! The fade dims the bar's whole quad, so the pill, its buttons and its lines fade together.
//! It asks for frames only while it runs.

use std::time::Duration;

use bevy::platform::time::Instant;
use bevy::prelude::*;

use crate::call::stage::ShownFocus;
use crate::redraw::NextFrame;
use crate::ui::style::{CARD_BACKGROUND, EDGE_COLOR};
use crate::ui::watch_idle::WatchCalm;

/// How long the controls take to fade out.
pub const FADE_OUT: Duration = Duration::from_millis(400);
/// The longest step one frame takes, so a frame after a long sleep does not jump.
const LONGEST_STEP: Duration = Duration::from_millis(50);

/// How visible the controls should end up: hidden only while a watch party's mouse rests.
#[must_use]
pub const fn wanted_alpha(watching: bool, calm: bool) -> f32 {
    if watching && calm { 0.0 } else { 1.0 }
}

/// The controls' alpha one step of `elapsed` after `alpha`, heading for `target`: fading out
/// over [`FADE_OUT`], and back at once.
#[must_use]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 alpha has no overflow to guard"
)]
pub fn fade_step(alpha: f32, target: f32, elapsed: Duration) -> f32 {
    if target >= alpha {
        return target;
    }
    let step = elapsed.min(LONGEST_STEP).as_secs_f32() / FADE_OUT.as_secs_f32();
    (alpha - step).max(target)
}

/// The call bar's card, which goes clear while a screen is watched.
#[derive(Component)]
pub struct BarFrame;

/// The pill of buttons, which steps aside once faded out.
#[derive(Component)]
pub struct BarPill;

/// The quad the call bar is drawn on.
#[derive(Component)]
pub struct FadingQuad;

/// The controls' alpha now, and when it last stepped.
#[derive(Debug)]
struct Fade {
    alpha: f32,
    at: Instant,
}

impl Default for Fade {
    fn default() -> Self {
        Self {
            alpha: 1.0,
            at: Instant::now(),
        }
    }
}

/// Clears the card while a screen is watched, so only the pill floats over the stream.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn clear_card_while_watching(
    view: Res<ShownFocus>,
    mut frames: Query<(&mut BackgroundColor, &mut BorderColor), With<BarFrame>>,
) {
    if !view.is_changed() {
        return;
    }
    let (fill, edge) = if view.watch {
        (Color::NONE, Color::NONE)
    } else {
        (CARD_BACKGROUND, EDGE_COLOR)
    };
    for (mut background, mut border) in &mut frames {
        background.set_if_neq(BackgroundColor(fill));
        border.set_if_neq(BorderColor::all(edge));
    }
}

/// Steps the fade and shows it on the quad and the pill.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn fade_the_bar(
    (view, calm): (Res<ShownFocus>, Res<WatchCalm>),
    mut fade: Local<Fade>,
    mut next: Option<ResMut<NextFrame>>,
    quads: Query<&MeshMaterial3d<StandardMaterial>, With<FadingQuad>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut pills: Query<&mut Visibility, With<BarPill>>,
) {
    let now = Instant::now();
    let target = wanted_alpha(view.watch, calm.0);
    let elapsed = now.saturating_duration_since(fade.at);
    fade.at = now;
    // `==` on purpose: the step lands exactly on the target.
    #[allow(clippy::float_cmp)]
    if fade.alpha == target {
        return;
    }
    fade.alpha = fade_step(fade.alpha, target, elapsed);
    #[allow(clippy::float_cmp)]
    if fade.alpha != target
        && let Some(next) = next.as_mut()
    {
        next.asap();
    }
    let alpha = fade.alpha;
    // The quad's image is premultiplied, so dimming every channel fades it evenly.
    let tint = Color::LinearRgba(LinearRgba::new(alpha, alpha, alpha, alpha));
    for material in &quads {
        if let Some(mut shown) = materials.get_mut(&material.0) {
            shown.base_color = tint;
        }
    }
    let wanted = if alpha > 0.0 {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    };
    for mut visibility in &mut pills {
        visibility.set_if_neq(wanted);
    }
}

pub(super) fn add(app: &mut App) {
    app.init_resource::<ShownFocus>()
        .init_resource::<WatchCalm>()
        .add_systems(Update, (clear_card_while_watching, fade_the_bar));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_controls_hide_only_while_a_watch_partys_mouse_rests() {
        assert!(wanted_alpha(true, true) < f32::EPSILON);
        assert!((wanted_alpha(true, false) - 1.0).abs() < f32::EPSILON);
        assert!((wanted_alpha(false, true) - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn they_fade_out_over_the_fade_time() {
        let half = fade_step(1.0, 0.0, Duration::from_millis(40));
        assert!((half - 0.9).abs() < 1e-4, "{half}");
        let mut alpha = 1.0;
        let frames = (1..100)
            .find(|_| {
                alpha = fade_step(alpha, 0.0, Duration::from_millis(16));
                alpha <= 0.0
            })
            .unwrap_or(100);
        assert!((24..=26).contains(&frames), "{frames} frames at 60 Hz");
    }

    #[test]
    fn a_long_frame_does_not_skip_the_fade() {
        let after = fade_step(1.0, 0.0, Duration::from_secs(5));
        assert!(after > 0.8, "{after}");
    }

    #[test]
    fn they_come_back_at_once() {
        assert!((fade_step(0.2, 1.0, Duration::ZERO) - 1.0).abs() < f32::EPSILON);
    }
}
