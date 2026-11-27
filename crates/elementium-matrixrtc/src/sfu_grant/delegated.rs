//! The delegated SFU grant: the homeserver mints the `LiveKit` JWT (MSC4533 token, MSC4515 and
//! MSC4519 discovery, MSC4195 delayed leave).
//!
//! No capture holds these exchanges, so every path and body below is a decision recorded in
//! research R15 ("decided overnight, review"). Steps: discover the advertised `LiveKit`
//! transport, then ask the homeserver for a token for it. A 404 at either step means the
//! homeserver does not implement the path and maps to [`SfuGrantError::NotAdvertised`]. The JWT
//! is a secret: logs and errors carry the homeserver host and the HTTP status only.

use serde_json::{Value, json};
use tracing::{info, warn};

use super::legacy::host_of;
use super::{GrantRequest, Jwt, SfuGrant, SfuGrantError, SfuGrantProvider};
use crate::http::{HttpPort, HttpRequest, HttpResponse, Method};

const PATH: &str = "delegated";
const TRANSPORTS_PATH: &str = "/_matrix/client/unstable/org.matrix.msc4519/rtc/transports";
const GET_TOKEN_PATH: &str = "/_matrix/client/unstable/io.element.msc4195/rtc/livekit/get_token";
const DELAYED_LEAVE_PATH: &str =
    "/_matrix/client/unstable/io.element.msc4195/rtc/livekit/delegate_delayed_leave";
const NOT_IMPLEMENTED: u16 = 404;
const LIVEKIT: &str = "livekit";

/// Grants through the homeserver: transport discovery, then a homeserver-minted token.
pub struct DelegatedGrant<P> {
    port: P,
    homeserver: String,
}

impl<P> DelegatedGrant<P> {
    /// Trailing `/` is trimmed so the joined paths have one slash.
    #[must_use]
    pub fn new(port: P, homeserver: impl Into<String>) -> Self {
        Self {
            port,
            homeserver: homeserver.into().trim_end_matches('/').to_owned(),
        }
    }
}

impl<P: HttpPort> DelegatedGrant<P> {
    /// Sends one authenticated request to the homeserver and returns the 2xx response.
    async fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        step: &str,
    ) -> Result<HttpResponse, SfuGrantError> {
        let host = host_of(&self.homeserver);
        let sent = HttpRequest {
            method,
            url: format!("{}{path}", self.homeserver),
            authenticated: true,
            body,
        };
        let response = match self.port.send(sent).await {
            Ok(response) => response,
            Err(error) => {
                warn!(host = %host, path = PATH, step, status = "none", "delegated step got no response");
                return Err(SfuGrantError::ServiceRequest {
                    host,
                    status: None,
                    reason: error.reason,
                });
            }
        };
        let status = response.status;
        if status == NOT_IMPLEMENTED {
            info!(host = %host, path = PATH, step, status, "homeserver does not implement the delegated path");
            return Err(SfuGrantError::NotAdvertised);
        }
        if !(200..300).contains(&status) {
            warn!(host = %host, path = PATH, step, status, "delegated step was refused");
            return Err(SfuGrantError::ServiceRequest {
                host,
                status: Some(status),
                reason: format!("{step} answered HTTP {status}"),
            });
        }
        Ok(response)
    }

    fn json_body(&self, response: &HttpResponse, step: &str) -> Result<Value, SfuGrantError> {
        serde_json::from_slice(&response.body).map_err(|_| {
            let host = host_of(&self.homeserver);
            warn!(host = %host, path = PATH, step, status = response.status, "delegated body is not JSON");
            SfuGrantError::InvalidResponse {
                host,
                reason: format!("{step} response body is not valid JSON"),
            }
        })
    }

    /// Step 1: the `LiveKit` service the homeserver advertises, or `NotAdvertised`.
    async fn discover(&self) -> Result<String, SfuGrantError> {
        let response = self
            .call(Method::Get, TRANSPORTS_PATH, None, "transports")
            .await?;
        let value = self.json_body(&response, "transports")?;
        let url = value
            .get("rtc_transports")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|t| t.get("type").and_then(Value::as_str) == Some(LIVEKIT))
            .filter_map(|t| t.get("livekit_service_url").and_then(Value::as_str))
            .find(|u| !u.is_empty());
        url.map(str::to_owned).ok_or_else(|| {
            info!(host = %host_of(&self.homeserver), path = PATH, "homeserver advertises no LiveKit transport");
            SfuGrantError::NotAdvertised
        })
    }

    /// Asks the homeserver to remove this client from the SFU if it vanishes (MSC4195 delayed
    /// leave). `delay_id` is the MSC4140 delayed event that removes the membership.
    ///
    /// # Errors
    /// [`SfuGrantError::NotAdvertised`] on 404; [`SfuGrantError::ServiceRequest`] otherwise.
    pub async fn delegate_delayed_leave(
        &self,
        request: &GrantRequest,
        delay_id: &str,
    ) -> Result<(), SfuGrantError> {
        self.call(
            Method::Post,
            DELAYED_LEAVE_PATH,
            Some(json!({
                "room_id": request.room_id,
                "device_id": request.device_id,
                "delay_id": delay_id,
            })),
            "delegate_delayed_leave",
        )
        .await?;
        info!(host = %host_of(&self.homeserver), path = PATH, "delayed leave delegated");
        Ok(())
    }
}

impl<P: HttpPort> SfuGrantProvider for DelegatedGrant<P> {
    async fn grant(&self, request: &GrantRequest) -> Result<SfuGrant, SfuGrantError> {
        let service_url = self.discover().await?;
        let response = self
            .call(
                Method::Post,
                GET_TOKEN_PATH,
                Some(json!({
                    "room_id": request.room_id,
                    "device_id": request.device_id,
                    "livekit_service_url": service_url,
                })),
                "get_token",
            )
            .await?;
        let value = self.json_body(&response, "get_token")?;
        let field = |name: &str| {
            value
                .get(name)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        };
        let (Some(url), Some(jwt)) = (field("url"), field("jwt")) else {
            let host = host_of(&self.homeserver);
            warn!(host = %host, path = PATH, status = response.status, "get_token body lacks url or jwt");
            return Err(SfuGrantError::InvalidResponse {
                host,
                reason: "get_token response needs non-empty url and jwt strings".into(),
            });
        };
        info!(host = %host_of(&self.homeserver), path = PATH, "sfu grant obtained");
        Ok(SfuGrant {
            url: url.to_owned(),
            jwt: Jwt::new(jwt.to_owned()),
        })
    }
}
