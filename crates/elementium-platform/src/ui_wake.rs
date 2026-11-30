//! Waking the UI when something it shows has changed.
//!
//! The app draws a frame only when there is something new to draw (an input event, a finished
//! request, a sync update, a video frame), so that an idle window costs next to no CPU, GPU or
//! battery. Work that runs off the UI thread calls [`request`] after it hands the UI something
//! new; the app installs the hook that wakes its event loop with [`install`], and calls
//! [`frame_started`] at the top of every frame.
//!
//! Requests between two frames are coalesced: only the first one after a frame starts calls the
//! hook, so a producer may call [`request`] for every item it sends without flooding the event
//! loop. Before a hook is installed (tests, headless tools) a request does nothing.
//!
//! A channel or stream that the UI drains each frame can wake it by itself: poll it with
//! [`waker`] instead of a no-op waker, and the sender's next item calls [`request`].

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock};
use std::task::{Context, Wake, Waker};

type Hook = Arc<dyn Fn() + Send + Sync>;

static HOOK: RwLock<Option<Hook>> = RwLock::new(None);
/// Set by the first request after a frame started; cleared when the next frame starts.
static PENDING: AtomicBool = AtomicBool::new(false);
/// How many requests reached the hook, for telemetry.
static WAKES: AtomicU64 = AtomicU64::new(0);

/// Make `hook` the way [`request`] wakes the UI, replacing any earlier one.
pub fn install(hook: impl Fn() + Send + Sync + 'static) {
    *HOOK.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(hook));
    // A request made before the hook existed was lost; the first frame shows its result.
    PENDING.store(false, Ordering::Release);
}

/// Remove the hook; later requests do nothing until another is installed.
pub fn uninstall() {
    *HOOK.write().unwrap_or_else(PoisonError::into_inner) = None;
}

/// Ask for a frame because something the UI shows has changed. Cheap and callable from any
/// thread; calls the hook at most once between two frames.
pub fn request() {
    if PENDING.swap(true, Ordering::AcqRel) {
        return;
    }
    let hook = HOOK
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .map(Arc::clone);
    if let Some(hook) = hook {
        WAKES.fetch_add(1, Ordering::Relaxed);
        hook();
    }
}

/// Called by the app as a frame starts: the frame picks up everything requested so far, so the
/// next request must wake the UI again.
pub fn frame_started() {
    PENDING.store(false, Ordering::Release);
}

/// How many requests have woken the UI since start-up.
#[must_use]
pub fn wakes() -> u64 {
    WAKES.load(Ordering::Relaxed)
}

/// A [`Waker`] that calls [`request`] when woken.
struct UiWaker;

impl Wake for UiWaker {
    fn wake(self: Arc<Self>) {
        request();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        request();
    }
}

/// A waker that asks for a frame when woken, for polling the UI's channels and streams.
#[must_use]
pub fn waker() -> Waker {
    Waker::from(Arc::new(UiWaker))
}

/// Poll `poll` once with [`waker`], so that whatever it waits on wakes the UI when it is ready.
pub fn poll_once<T>(poll: impl FnOnce(&mut Context<'_>) -> std::task::Poll<T>) -> Option<T> {
    let waker = waker();
    match poll(&mut Context::from_waker(&waker)) {
        std::task::Poll::Ready(value) => Some(value),
        std::task::Poll::Pending => None,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    // One test, because the hook is process-wide and tests run in parallel.
    #[test]
    fn requests_between_two_frames_wake_the_ui_once() {
        request(); // No hook yet: nothing to call, and nothing breaks.
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&calls);
        install(move || {
            counted.fetch_add(1, Ordering::SeqCst);
        });

        request();
        request();
        request();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "coalesced until the frame starts"
        );

        frame_started();
        request();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "a new frame needs a new wake"
        );

        frame_started();
        waker().wake_by_ref();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            3,
            "the waker asks for a frame"
        );

        frame_started();
        assert_eq!(poll_once(|_| std::task::Poll::Ready(7)), Some(7));
        assert_eq!(
            poll_once(|cx| {
                cx.waker().wake_by_ref();
                std::task::Poll::<()>::Pending
            }),
            None
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            4,
            "poll_once hands its waker on"
        );

        uninstall();
        frame_started();
        request();
        assert_eq!(calls.load(Ordering::SeqCst), 4, "no hook, no call");
        frame_started();
    }
}
