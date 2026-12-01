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

use bevy_platform::time::Instant;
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
