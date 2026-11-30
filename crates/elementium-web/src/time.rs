//! Timers and clocks on the browser's event loop.
#![allow(
    clippy::future_not_send,
    reason = "the browser has one thread and its promises are not Send"
)]

use js_sys::Promise;
use wasm_bindgen_futures::JsFuture;

/// Resolves after `ms` milliseconds, on the page's `setTimeout`.
pub async fn sleep_ms(ms: u32) {
    let promise = Promise::new(&mut |resolve, _| {
        if let Some(window) = web_sys::window() {
            // A window that refuses the timer leaves a promise that never settles; the
            // callers race this against real work or poll in a loop that stops with the page.
            let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(
                &resolve,
                i32::try_from(ms).unwrap_or(i32::MAX),
            );
        }
    });
    // The promise only resolves.
    let _ = JsFuture::from(promise).await;
}

/// Milliseconds since the page loaded, from `performance.now()`; only differences matter.
#[must_use]
pub fn monotonic_ms() -> f64 {
    web_sys::window()
        .and_then(|window| window.performance())
        .map_or(0.0, |performance| performance.now())
}

/// Milliseconds since the Unix epoch, from `Date.now()`. `SystemTime::now` panics in the browser.
#[must_use]
pub fn unix_ms() -> f64 {
    js_sys::Date::now()
}
