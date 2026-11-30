//! The one HTTP port this crate talks through.
//!
//! The crate builds requests and reads responses; it never opens a socket. The adapter in
//! `elementium-client` sends them with the signed-in `matrix-sdk` client, which adds the access
//! token when [`HttpRequest::authenticated`] is set. Tests use a scripted fake, so every wire
//! shape is checked against the 0c fixtures without a homeserver. Decided overnight, review.

use std::future::Future;

use elementium_platform::{MaybeSend, MaybeSync};

/// HTTP method. Only the ones the wire contract uses (`Put` sends state events).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Put,
}

/// A request the crate wants sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: Method,
    /// Absolute URL: a homeserver endpoint or the `livekit_service_url`.
    pub url: String,
    /// Whether the homeserver access token must be attached. Never set for a request to a
    /// host other than the homeserver.
    pub authenticated: bool,
    /// JSON body for a `POST` or `PUT`. `None` for a `GET`.
    pub body: Option<serde_json::Value>,
}

/// The status and body of a completed exchange. A non-2xx status is a response, not an error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

/// The request never produced a response (DNS, TLS, connection, timeout).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("request to {host} failed: {reason}")]
pub struct HttpError {
    /// Host only, never the full URL or a query string (constitution IV).
    pub host: String,
    pub reason: String,
}

/// Sends one request and returns its response.
pub trait HttpPort: MaybeSync {
    /// # Errors
    /// [`HttpError`] when no response arrived.
    fn send(
        &self,
        request: HttpRequest,
    ) -> impl Future<Output = Result<HttpResponse, HttpError>> + MaybeSend;
}
