//! The legacy SFU grant: an `OpenID` `request_token` call, then `POST {livekit}/sfu/get`.
//!
//! Wire shapes: `specs/009-standalone-3d-rewrite/contracts/matrixrtc-wire.md` section 2. The
//! `OpenID` token and the JWT are secrets. Neither is logged or put in an error; logs and errors
//! carry the service host and the HTTP status only.

use std::fmt::Write as _;

use serde_json::{Map, Value, json};
use tracing::{info, warn};

use super::{GrantRequest, Jwt, SfuGrant, SfuGrantError, SfuGrantProvider};
use crate::http::{HttpPort, HttpRequest, Method};

/// Path label on every log line, so a reader can tell this path from the delegated one.
const PATH: &str = "legacy";

/// The `request_token` fields that `/sfu/get` receives, copied unchanged.
const OPENID_FIELDS: [&str; 4] = [
    "access_token",
    "token_type",
    "matrix_server_name",
    "expires_in",
];

/// Grants through the legacy path: `OpenID` `request_token`, then `/sfu/get`.
pub struct LegacyGrant<P> {
    port: P,
    homeserver: String,
    user_id: String,
    livekit_service_url: String,
}

impl<P> LegacyGrant<P> {
    /// Trailing `/` is trimmed from both URLs so the joined paths have one slash.
    #[must_use]
    pub fn new(
        port: P,
        homeserver: impl Into<String>,
        user_id: impl Into<String>,
        livekit_service_url: impl Into<String>,
    ) -> Self {
        Self {
            port,
            homeserver: homeserver.into().trim_end_matches('/').to_owned(),
            user_id: user_id.into(),
            livekit_service_url: livekit_service_url.into().trim_end_matches('/').to_owned(),
        }
    }
}

impl<P: HttpPort> LegacyGrant<P> {
    /// Step 1: exchange the signed-in session for an `OpenID` token.
    async fn request_token(&self) -> Result<Map<String, Value>, SfuGrantError> {
        let host = host_of(&self.homeserver);
        let url = format!(
            "{}/_matrix/client/v3/user/{}/openid/request_token",
            self.homeserver,
            percent_encode(&self.user_id)
        );
        let sent = HttpRequest {
            method: Method::Post,
            url,
            authenticated: true,
            body: Some(json!({})),
        };

        let response = match self.port.send(sent).await {
            Ok(response) => response,
            Err(error) => {
                warn!(host = %host, path = PATH, status = "none", "request_token got no response");
                return Err(SfuGrantError::OpenIdRequest {
                    status: None,
                    reason: error.reason,
                });
            }
        };
        let status = response.status;
        if !(200..300).contains(&status) {
            warn!(host = %host, path = PATH, status, "request_token was refused");
            return Err(SfuGrantError::OpenIdRequest {
                status: Some(status),
                reason: format!("request_token answered HTTP {status}"),
            });
        }

        let Ok(value) = serde_json::from_slice::<Value>(&response.body) else {
            warn!(host = %host, path = PATH, status, "request_token body is not JSON");
            return Err(SfuGrantError::OpenIdRequest {
                status: Some(status),
                reason: "request_token response body is not valid JSON".into(),
            });
        };
        let mut fields = Map::new();
        for name in OPENID_FIELDS {
            let Some(field) = value.get(name) else {
                warn!(host = %host, path = PATH, status, "request_token body lacks a field");
                return Err(SfuGrantError::OpenIdRequest {
                    status: Some(status),
                    reason: format!("request_token response has no {name} field"),
                });
            };
            fields.insert(name.to_owned(), field.clone());
        }
        Ok(fields)
    }

    /// Step 2: trade the `OpenID` token for the SFU URL and JWT.
    async fn sfu_get(
        &self,
        request: &GrantRequest,
        openid: Map<String, Value>,
    ) -> Result<SfuGrant, SfuGrantError> {
        let host = host_of(&self.livekit_service_url);
        let sent = HttpRequest {
            method: Method::Post,
            url: format!("{}/sfu/get", self.livekit_service_url),
            authenticated: false,
            body: Some(json!({
                "room": request.room_id,
                "openid_token": Value::Object(openid),
                "device_id": request.device_id,
            })),
        };

        let response = match self.port.send(sent).await {
            Ok(response) => response,
            Err(error) => {
                warn!(host = %host, path = PATH, status = "none", "sfu/get got no response");
                return Err(SfuGrantError::ServiceRequest {
                    host,
                    status: None,
                    reason: error.reason,
                });
            }
        };
        let status = response.status;
        if !(200..300).contains(&status) {
            warn!(host = %host, path = PATH, status, "sfu/get was refused");
            return Err(SfuGrantError::ServiceRequest {
                host,
                status: Some(status),
                reason: format!("sfu/get answered HTTP {status}"),
            });
        }

        let Ok(value) = serde_json::from_slice::<Value>(&response.body) else {
            warn!(host = %host, path = PATH, status, "sfu/get body is not JSON");
            return Err(SfuGrantError::InvalidResponse {
                host,
                reason: "sfu/get response body is not valid JSON".into(),
            });
        };
        let url = value
            .get("url")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let jwt = value
            .get("jwt")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let (Some(url), Some(jwt)) = (url, jwt) else {
            warn!(host = %host, path = PATH, status, "sfu/get body lacks url or jwt");
            return Err(SfuGrantError::InvalidResponse {
                host,
                reason: "sfu/get response needs non-empty url and jwt strings".into(),
            });
        };

        info!(host = %host, path = PATH, "sfu grant obtained");
        Ok(SfuGrant {
            url: url.to_owned(),
            jwt: Jwt::new(jwt.to_owned()),
        })
    }
}

impl<P: HttpPort> SfuGrantProvider for LegacyGrant<P> {
    async fn grant(&self, request: &GrantRequest) -> Result<SfuGrant, SfuGrantError> {
        let openid = self.request_token().await?;
        self.sfu_get(request, openid).await
    }
}

/// The authority of an absolute URL (`host` or `host:port`), without userinfo, path, or query.
pub(super) fn host_of(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, after)| after);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host)
        .to_owned()
}

/// Percent-encodes every byte outside the RFC 3986 unreserved set (`A-Z a-z 0-9 - . _ ~`).
fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            // Writing into a String cannot fail.
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}
