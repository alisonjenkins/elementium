//! "Save diagnostics" in the browser: the redacted lines become a file download.

use js_sys::{Array, Date};
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{Blob, BlobPropertyBag, HtmlAnchorElement, Url};

/// Why the download could not start. The payload is the browser's error value.
#[derive(Debug, thiserror::Error)]
pub enum DownloadError {
    #[error("no window or document is available to start a download: {0:?}")]
    NoDocument(String),
    #[error("could not build the download blob: {0:?}")]
    Blob(JsValue),
    #[error("could not create the download link: {0:?}")]
    Link(JsValue),
}

/// The file name for a save made at the UTC time given: `elementium-diagnostics-<time>.log`,
/// the same shape the native export uses.
#[must_use]
pub fn file_name(date: &Date) -> String {
    format!(
        "elementium-diagnostics-{:04}{:02}{:02}T{:02}{:02}{:02}Z.log",
        date.get_utc_full_year(),
        date.get_utc_month().saturating_add(1),
        date.get_utc_date(),
        date.get_utc_hours(),
        date.get_utc_minutes(),
        date.get_utc_seconds(),
    )
}

/// Offer `lines` (already redacted) as a text download named for the current time.
///
/// Decided overnight, review: a Blob, an object URL and a clicked anchor, as the spec asks;
/// the object URL is revoked right after the click so it does not outlive the save.
///
/// # Errors
/// Returns [`DownloadError`] naming the step that failed.
pub fn save_diagnostics(lines: &[String]) -> Result<String, DownloadError> {
    let name = file_name(&Date::new_0());
    let mut text = lines.join("\n");
    text.push('\n');
    save_text(&name, &text)?;
    Ok(name)
}

fn save_text(name: &str, text: &str) -> Result<(), DownloadError> {
    let document = web_sys::window()
        .and_then(|window| window.document())
        .ok_or_else(|| DownloadError::NoDocument(name.to_owned()))?;
    let parts = Array::of1(&JsValue::from_str(text));
    let options = BlobPropertyBag::new();
    options.set_type("text/plain;charset=utf-8");
    let blob =
        Blob::new_with_str_sequence_and_options(&parts, &options).map_err(DownloadError::Blob)?;
    let url = Url::create_object_url_with_blob(&blob).map_err(DownloadError::Link)?;
    let anchor: HtmlAnchorElement = document
        .create_element("a")
        .map_err(DownloadError::Link)?
        .dyn_into()
        .map_err(|element| DownloadError::Link(element.into()))?;
    anchor.set_href(&url);
    anchor.set_download(name);
    anchor.click();
    Url::revoke_object_url(&url).map_err(DownloadError::Link)
}
