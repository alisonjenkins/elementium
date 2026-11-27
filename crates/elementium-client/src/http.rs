//! The `HttpPort` the call code sends its requests through, over the signed-in client.
//!
//! Decided overnight, review: the adapter lives here, and `elementium-client` depends on
//! `elementium-matrixrtc` (which depends only on `elementium-types`, so there is no cycle). The
//! other direction would make the signalling crate depend on `matrix-sdk`. Native only: the port's
//! futures must be `Send`, and the SDK's are not in the browser.

use elementium_matrixrtc::http::{HttpError, HttpPort, HttpRequest, HttpResponse, Method};
use matrix_sdk::Client;
use url::Url;

/// Sends [`HttpRequest`]s with the SDK's HTTP client.
///
/// The access token is attached only to an `authenticated` request whose URL has the
/// homeserver's origin (scheme, host and port). An authenticated request to any other origin is
/// refused before anything is sent, so the token cannot reach the `LiveKit` service or any host a
/// well-known file names.
#[derive(Clone)]
pub struct ClientHttp {
    client: Client,
}

impl std::fmt::Debug for ClientHttp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientHttp").finish_non_exhaustive()
    }
}

impl ClientHttp {
    #[must_use]
    pub const fn new(client: Client) -> Self {
        Self { client }
    }
}

fn error(host: &str, reason: &str) -> HttpError {
    HttpError {
        host: host.to_owned(),
        reason: reason.to_owned(),
    }
}

/// Why a send failed, in words that carry no URL (the SDK's error text includes it).
fn reason(error: &reqwest::Error) -> &'static str {
    if error.is_timeout() {
        "timed out"
    } else if error.is_connect() {
        "could not connect"
    } else if error.is_body() || error.is_decode() {
        "the response body could not be read"
    } else if error.is_builder() {
        "the request could not be built"
    } else {
        "the request failed"
    }
}

impl HttpPort for ClientHttp {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, HttpError> {
        let url = Url::parse(&request.url).map_err(|_| error("invalid", "the URL is not valid"))?;
        let host = url.host_str().unwrap_or("none").to_owned();
        let token = if request.authenticated {
            if url.origin() != self.client.homeserver().origin() {
                tracing::warn!(%host, "refusing to send the access token to a foreign origin");
                return Err(error(
                    &host,
                    "refusing to send the access token off-homeserver",
                ));
            }
            let Some(token) = self.client.access_token() else {
                return Err(error(&host, "the client has no access token"));
            };
            Some(token)
        } else {
            None
        };

        let http = self.client.http_client();
        let builder = match request.method {
            Method::Get => http.get(url),
            Method::Post => http.post(url),
            Method::Put => http.put(url),
        };
        let builder = match &request.body {
            Some(body) => {
                let bytes = serde_json::to_vec(body)
                    .map_err(|_| error(&host, "the request body is not valid JSON"))?;
                builder
                    .header("content-type", "application/json")
                    .body(bytes)
            }
            None => builder,
        };
        let builder = match token {
            Some(token) => builder.bearer_auth(token),
            None => builder,
        };

        let response = builder
            .send()
            .await
            .map_err(|source| error(&host, reason(&source)))?;
        let status = response.status().as_u16();
        let body = response
            .bytes()
            .await
            .map_err(|source| error(&host, reason(&source)))?
            .to_vec();
        Ok(HttpResponse { status, body })
    }
}
