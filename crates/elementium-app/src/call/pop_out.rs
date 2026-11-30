//! Screens popped out into windows of their own, and full screen for a watched screen.
//!
//! [`PoppedShares`] lists the screens the user moved into their own OS window. Such a screen
//! stays watched (its video still arrives), but the main window no longer turns it into a
//! watch party: it goes back to being a tile among the others, so the call and the chat stay
//! in the main window while the stream fills the other. The window itself is
//! [`crate::ui::share_window`]'s.
//!
//! [`WatchFullscreen`] is the user's wish to watch a screen full screen in the main window. It
//! only holds during a watch party: leaving the watch party leaves full screen too.

use bevy::prelude::*;
use elementium_platform::call_media::TrackId;

use super::stage::{StageFocus, StageSlot};

/// The screens shown in a window of their own, in the order they were popped out.
#[derive(Resource, Debug, Default, Clone, PartialEq, Eq)]
pub struct PoppedShares(pub Vec<TrackId>);

impl PoppedShares {
    /// Whether `track_id` has a window of its own.
    #[must_use]
    pub fn contains(&self, track_id: &TrackId) -> bool {
        self.0.contains(track_id)
    }

    /// Whether the stage slot is a popped-out screen.
    #[must_use]
    pub fn holds(&self, slot: &StageSlot) -> bool {
        match slot {
            StageSlot::Video(track_id) => self.contains(track_id),
            StageSlot::Avatar(_) => false,
        }
    }

    /// Gives `track_id` a window of its own. False when it already had one.
    pub fn pop_out(&mut self, track_id: TrackId) -> bool {
        if self.contains(&track_id) {
            return false;
        }
        self.0.push(track_id);
        true
    }

    /// Takes `track_id`'s window away. False when it had none.
    pub fn put_back(&mut self, track_id: &TrackId) -> bool {
        let before = self.0.len();
        self.0.retain(|popped| popped != track_id);
        self.0.len() != before
    }
}

/// The screens the main window may hold a watch party for: those watched and not popped out.
#[must_use]
pub fn stage_screens(screens: Vec<StageSlot>, popped: &PoppedShares) -> Vec<StageSlot> {
    screens
        .into_iter()
        .filter(|screen| !popped.holds(screen))
        .collect()
}

/// Pops `track_id` out of the main window: lists it in `popped` and lets go of the main
/// window's pin on it, so the main window goes back to the call.
pub fn pop_out(popped: &mut PoppedShares, focus: &mut StageFocus, track_id: &TrackId) {
    if focus.0.as_ref() == Some(&StageSlot::Video(track_id.clone())) {
        focus.0 = None;
    }
    if popped.pop_out(track_id.clone()) {
        tracing::info!(?track_id, "screen share popped out into its own window");
    }
}

/// Whether the user wants the watched screen full screen in the main window.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct WatchFullscreen(pub bool);

/// Whether the main window should be full screen now: only while watching, and only when asked.
#[must_use]
pub const fn main_fullscreen(watching: bool, wish: WatchFullscreen) -> bool {
    watching && wish.0
}

/// The words on the full screen pill.
#[must_use]
pub const fn fullscreen_label(wish: WatchFullscreen) -> &'static str {
    if wish.0 {
        "Exit full screen"
    } else {
        "Full screen"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(id: &str) -> StageSlot {
        StageSlot::Video(TrackId(id.to_owned()))
    }

    #[test]
    fn a_popped_out_screen_is_no_longer_a_watch_party_in_the_main_window() {
        let mut popped = PoppedShares::default();
        assert!(popped.pop_out(TrackId("a".to_owned())));
        assert_eq!(
            stage_screens(vec![screen("a"), screen("b")], &popped),
            vec![screen("b")]
        );
    }

    #[test]
    fn popping_out_twice_keeps_one_window() {
        let mut popped = PoppedShares::default();
        assert!(popped.pop_out(TrackId("a".to_owned())));
        assert!(!popped.pop_out(TrackId("a".to_owned())));
        assert_eq!(popped.0.len(), 1);
    }

    #[test]
    fn putting_back_frees_the_screen_for_the_main_window_again() {
        let mut popped = PoppedShares(vec![TrackId("a".to_owned())]);
        assert!(popped.put_back(&TrackId("a".to_owned())));
        assert!(!popped.put_back(&TrackId("a".to_owned())));
        assert_eq!(stage_screens(vec![screen("a")], &popped), vec![screen("a")]);
    }

    #[test]
    fn only_screens_are_popped_out() {
        let popped = PoppedShares(vec![TrackId("@a:x".to_owned())]);
        assert!(!popped.holds(&StageSlot::Avatar("@a:x".to_owned())));
        assert!(popped.holds(&screen("@a:x")));
    }

    #[test]
    fn popping_out_the_pinned_screen_lets_the_main_window_go_back_to_the_call() {
        let mut popped = PoppedShares::default();
        let mut focus = StageFocus(Some(screen("a")));
        pop_out(&mut popped, &mut focus, &TrackId("a".to_owned()));
        assert_eq!(focus, StageFocus(None));
        assert!(popped.contains(&TrackId("a".to_owned())));
    }

    #[test]
    fn popping_out_keeps_a_pin_on_someone_else() {
        let mut popped = PoppedShares::default();
        let mut focus = StageFocus(Some(screen("b")));
        pop_out(&mut popped, &mut focus, &TrackId("a".to_owned()));
        assert_eq!(focus, StageFocus(Some(screen("b"))));
    }

    #[test]
    fn full_screen_holds_only_while_watching() {
        assert!(main_fullscreen(true, WatchFullscreen(true)));
        assert!(!main_fullscreen(false, WatchFullscreen(true)));
        assert!(!main_fullscreen(true, WatchFullscreen(false)));
    }

    #[test]
    fn the_full_screen_pill_offers_the_other_state() {
        assert_eq!(fullscreen_label(WatchFullscreen(false)), "Full screen");
        assert_eq!(fullscreen_label(WatchFullscreen(true)), "Exit full screen");
    }
}
