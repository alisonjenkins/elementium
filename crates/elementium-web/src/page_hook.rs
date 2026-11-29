//! What a test build exposes to the page that hosts it: a value from the page's query string,
//! and a function on `window` that answers one line at a time.
//!
//! The browser cannot listen on a socket, so a harness that drives the native app over TCP
//! drives the browser build through the page instead, with the same lines.

use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

use js_sys::{Promise, Reflect};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::future_to_promise;
use web_sys::UrlSearchParams;

/// Answers one request line with one reply line.
pub type PageLineHandler = Rc<dyn Fn(String) -> Pin<Box<dyn Future<Output = String>>>>;

/// The value of `name` in the page's query string, when present and not empty.
#[must_use]
pub fn query_param(name: &str) -> Option<String> {
    let search = web_sys::window()?.location().search().ok()?;
    UrlSearchParams::new_with_str(&search)
        .ok()?
        .get(name)
        .filter(|value| !value.is_empty())
}

/// Set `window[name]` to a function taking one string and returning a promise of the reply.
///
/// # Errors
/// There is no window, or the browser refused the assignment.
pub fn expose_line_handler(name: &str, handler: PageLineHandler) -> Result<(), JsValue> {
    let window = web_sys::window().ok_or_else(|| JsValue::from_str("no window"))?;
    let function = Closure::<dyn Fn(JsValue) -> Promise>::new(move |line: JsValue| {
        let line = line.as_string().unwrap_or_default();
        let reply = handler(line);
        future_to_promise(async move { Ok(JsValue::from_str(&reply.await)) })
    });
    Reflect::set(&window, &JsValue::from_str(name), function.as_ref())?;
    // The page holds the function for the life of the app.
    function.forget();
    Ok(())
}
