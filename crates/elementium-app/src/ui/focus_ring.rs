//! The visible mark of keyboard focus on a button: an outline while its stop has the focus.

use bevy::prelude::*;

use bevy::input_focus::InputFocus;

use crate::ui::focus::{FocusSet, FocusStop, UiFocus};

const RING_COLOR: Color = Color::srgb(1.0, 0.85, 0.3);
const RING_WIDTH: Val = Val::Px(4.0);
const RING_GAP: Val = Val::Px(2.0);

/// A button that [`FocusStop`] stands for. It gets an outline while that stop has the focus.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct FocusRing(pub FocusStop);

/// The components for a button that shows focus. The outline starts invisible, and stays
/// present, so toggling it never moves the entity between tables.
#[must_use]
pub fn ring(stop: FocusStop) -> impl Bundle {
    (
        FocusRing(stop),
        Outline {
            width: RING_WIDTH,
            offset: RING_GAP,
            color: Color::NONE,
        },
    )
}

/// A click on a button moves the focus model to it, as a click on a field does, and takes
/// Bevy's focus off any text field so typing edits nothing.
pub fn focus_on(focus: &mut UiFocus, input: &mut InputFocus, stop: FocusStop) {
    focus.stop = stop;
    input.clear();
}

/// Draws the rings. Needs the render plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct FocusRingViewPlugin;

impl Plugin for FocusRingViewPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Update,
            show_rings
                .after(FocusSet)
                .run_if(resource_exists::<UiFocus>),
        );
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_rings(focus: Res<UiFocus>, mut rings: Query<(&FocusRing, &mut Outline)>) {
    for (ring, mut outline) in &mut rings {
        let wanted = if ring.0 == focus.stop {
            RING_COLOR
        } else {
            Color::NONE
        };
        if outline.color != wanted {
            outline.color = wanted;
        }
    }
}
