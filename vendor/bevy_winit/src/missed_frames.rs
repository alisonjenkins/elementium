//! Keeping the app updating when the compositor sends no frames. (Photon change.)
//!
//! The runner runs an update, then waits for the window's next `RedrawRequested` before the
//! next one, so updates follow the display. A Wayland compositor sends no frame to a window it
//! is not showing (another workspace, a locked or blanked screen), and then no update ran at
//! all, not for input, not for a wake, not for the reactive timeout: the app stopped until the
//! window was shown again. Photon stopped half way through signing in for as long as that.
//!
//! Now a due update waits for a frame only for [`FRAME_GRACE`] after the last update; after
//! that it runs without one, and the loop is woken at the end of the grace to run it.
//!
//! The same frames tell whether the window is being shown at all: a redraw asked for and not
//! answered within the grace means the compositor is not showing it. [`any_window_shown`]
//! reports that, so work that only feeds the screen (decoding a video preview) can rest.

use bevy_platform::time::Instant;
use core::sync::atomic::{AtomicBool, Ordering};
use core::time::Duration;
use winit::event_loop::ControlFlow;

/// How long after an update a due update waits for the window's next frame before it runs
/// without one. A shown window's frame comes within one refresh, far sooner.
pub(crate) const FRAME_GRACE: Duration = Duration::from_millis(250);

/// Whether a due update may run although no frame has come since the last update at
/// `last_update`.
pub(crate) fn may_update_without_frame(last_update: Option<Instant>, now: Instant) -> bool {
    last_update.is_none_or(|at| now.saturating_duration_since(at) >= FRAME_GRACE)
}

/// Whether the compositor answered this app's last request for a frame within the grace, or
/// nothing has been asked yet. On platforms that answer every request at once it is always
/// `true`. Any thread may read it. (Photon change.)
#[must_use]
pub fn any_window_shown() -> bool {
    SHOWN.load(Ordering::Relaxed)
}

static SHOWN: AtomicBool = AtomicBool::new(true);

/// Requests for a frame and their answers, which decide [`any_window_shown`].
#[derive(Debug, Default)]
pub(crate) struct FrameWatch {
    /// The oldest request for a frame not yet answered.
    asked_at: Option<Instant>,
}

impl FrameWatch {
    /// A redraw was requested at `now`.
    pub(crate) fn asked(&mut self, now: Instant) {
        self.asked_at.get_or_insert(now);
    }

    /// A frame came: the window is shown.
    pub(crate) fn answered(&mut self) {
        self.asked_at = None;
        SHOWN.store(true, Ordering::Relaxed);
    }

    /// Judge, at `now`, whether an unanswered request means the window is not shown.
    pub(crate) fn check(&self, now: Instant) {
        if unanswered_past_grace(self.asked_at, now) {
            SHOWN.store(false, Ordering::Relaxed);
        }
    }
}

/// Whether a request for a frame made at `asked_at` has gone unanswered for the grace.
fn unanswered_past_grace(asked_at: Option<Instant>, now: Instant) -> bool {
    asked_at.is_some_and(|at| now.saturating_duration_since(at) >= FRAME_GRACE)
}

/// `flow`, waking the loop by `deadline` at the latest.
pub(crate) fn wake_by(flow: ControlFlow, deadline: Instant) -> ControlFlow {
    match flow {
        ControlFlow::Poll => ControlFlow::Poll,
        ControlFlow::Wait => ControlFlow::WaitUntil(deadline),
        ControlFlow::WaitUntil(at) => ControlFlow::WaitUntil(at.min(deadline)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_due_update_waits_for_a_frame_only_for_the_grace() {
        let updated = Instant::now();
        assert!(!may_update_without_frame(Some(updated), updated));
        assert!(!may_update_without_frame(
            Some(updated),
            updated + FRAME_GRACE - Duration::from_millis(1)
        ));
        assert!(may_update_without_frame(
            Some(updated),
            updated + FRAME_GRACE
        ));
        assert!(may_update_without_frame(
            Some(updated),
            updated + Duration::from_secs(90 * 60)
        ));
    }

    #[test]
    fn a_window_is_hidden_only_once_a_request_goes_unanswered_for_the_grace() {
        let asked = Instant::now();
        assert!(!unanswered_past_grace(None, asked + Duration::from_secs(60)));
        assert!(!unanswered_past_grace(
            Some(asked),
            asked + FRAME_GRACE - Duration::from_millis(1)
        ));
        assert!(unanswered_past_grace(Some(asked), asked + FRAME_GRACE));
    }

    #[test]
    fn the_oldest_unanswered_request_counts() {
        let mut watch = FrameWatch::default();
        let first = Instant::now();
        watch.asked(first);
        watch.asked(first + Duration::from_millis(200));
        assert_eq!(watch.asked_at, Some(first));
        watch.answered();
        assert_eq!(watch.asked_at, None);
    }

    #[test]
    fn the_first_update_needs_no_frame() {
        assert!(may_update_without_frame(None, Instant::now()));
    }

    #[test]
    fn the_loop_wakes_by_the_deadline_without_sleeping_longer_or_spinning() {
        let now = Instant::now();
        let deadline = now + FRAME_GRACE;
        let later = now + Duration::from_secs(60);
        let sooner = now + Duration::from_millis(10);
        assert_eq!(
            wake_by(ControlFlow::Wait, deadline),
            ControlFlow::WaitUntil(deadline)
        );
        assert_eq!(
            wake_by(ControlFlow::WaitUntil(later), deadline),
            ControlFlow::WaitUntil(deadline)
        );
        assert_eq!(
            wake_by(ControlFlow::WaitUntil(sooner), deadline),
            ControlFlow::WaitUntil(sooner)
        );
        assert_eq!(wake_by(ControlFlow::Poll, deadline), ControlFlow::Poll);
    }
}
