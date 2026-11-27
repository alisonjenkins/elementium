//! The web tracing layer in a real browser: console output, the diagnostics buffer, redaction
//! and the export download. Run with
//! `cargo test -p elementium-web --target wasm32-unknown-unknown` (headless browser).
#![cfg(target_arch = "wasm32")]
// Browser futures are not `Send`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::future_not_send)]

use elementium_web::download;
use elementium_web::tracing_layer::{self, WebTracing};
use js_sys::{Array, Function, Reflect};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};

wasm_bindgen_test_configure!(run_in_browser);

// Planted secrets: none of these may reach the console, the buffer or the download.
const TOKEN: &str = "syt_abcdefghijklmnop";
const PASSWORD: &str = "hunter2hunter2";
const PASSPHRASE: &str = "correcthorsebatterystaple";

// Decided overnight, review: the console is captured by replacing the `console` methods the
// layer calls, so the test sees what a developer would see in devtools.
fn capture_console() -> Array {
    let captured = Array::new();
    let console = Reflect::get(&js_sys::global(), &"console".into()).unwrap();
    for method in ["log", "info", "warn", "error", "debug"] {
        let hook = Function::new_with_args(
            "sink",
            "return function() { sink.push(Array.prototype.join.call(arguments, ' ')); };",
        )
        .call1(&JsValue::NULL, &captured)
        .unwrap();
        Reflect::set(&console, &method.into(), &hook).unwrap();
    }
    captured
}

fn emit(tracing: &WebTracing) {
    tracing::dispatcher::with_default(tracing.dispatch(), || {
        tracing::info!("login ok; Bearer {TOKEN}; password={PASSWORD}; passphrase={PASSPHRASE}");
        tracing::warn!("plain line survives");
    });
}

fn joined(captured: &Array) -> String {
    captured
        .iter()
        .filter_map(|line| line.as_string())
        .collect::<Vec<_>>()
        .join("\n")
}

fn assert_no_secrets(text: &str, place: &str) {
    for secret in [TOKEN, PASSWORD, PASSPHRASE] {
        assert!(!text.contains(secret), "{place} leaked {secret}: {text}");
    }
}

#[wasm_bindgen_test]
fn console_and_buffer_both_get_redacted_lines() {
    let captured = capture_console();
    let tracing = tracing_layer::build("info", 16).unwrap();
    emit(&tracing);

    let console = joined(&captured);
    assert!(
        console.contains("plain line survives"),
        "console: {console}"
    );
    assert!(console.contains("<redacted"), "console: {console}");
    assert_no_secrets(&console, "console");

    let buffered = tracing.diagnostics().lines().join("\n");
    assert!(
        buffered.contains("plain line survives"),
        "buffer: {buffered}"
    );
    assert!(buffered.contains("<redacted"), "buffer: {buffered}");
    assert_no_secrets(&buffered, "buffer");
}

#[wasm_bindgen_test]
fn filter_drops_events_below_the_level() {
    let tracing = tracing_layer::build("warn", 16).unwrap();
    emit(&tracing);
    let lines = tracing.diagnostics().lines();
    assert_eq!(lines.len(), 1, "only the warn survives: {lines:?}");
}

#[wasm_bindgen_test]
fn bad_filter_is_an_error() {
    assert!(tracing_layer::build("info,[", 16).is_err());
}

#[wasm_bindgen_test]
async fn export_creates_a_blob_download_with_the_redacted_lines() {
    // Decided overnight, review: the test replaces `URL.createObjectURL` and the anchor's
    // `click` to record what would be saved, because a headless browser has nowhere to save to.
    let probe = Function::new_no_args(
        "globalThis.__dl = { blob: null, name: null, revoked: null };
         URL.createObjectURL = function(b) { globalThis.__dl.blob = b; return 'blob:test'; };
         URL.revokeObjectURL = function(u) { globalThis.__dl.revoked = u; };
         HTMLAnchorElement.prototype.click = function() { globalThis.__dl.name = this.download; };",
    );
    probe.call0(&JsValue::NULL).unwrap();

    let tracing = tracing_layer::build("info", 16).unwrap();
    emit(&tracing);
    download::save_diagnostics(&tracing.diagnostics().lines()).unwrap();

    let record = Reflect::get(&js_sys::global(), &"__dl".into()).unwrap();
    let name = Reflect::get(&record, &"name".into())
        .unwrap()
        .as_string()
        .unwrap();
    assert!(
        name.starts_with("elementium-diagnostics-") && name.ends_with("Z.log"),
        "file name: {name}"
    );
    let blob: web_sys::Blob = Reflect::get(&record, &"blob".into())
        .unwrap()
        .dyn_into()
        .unwrap();
    let text = JsFuture::from(blob.text())
        .await
        .unwrap()
        .as_string()
        .unwrap();
    assert!(text.contains("plain line survives"), "download: {text}");
    assert_no_secrets(&text, "download");
    assert_eq!(
        Reflect::get(&record, &"revoked".into())
            .unwrap()
            .as_string()
            .as_deref(),
        Some("blob:test"),
        "the object URL is released after the click"
    );
}
