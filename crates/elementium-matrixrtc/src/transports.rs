//! `MatrixRTC` transport discovery: which `LiveKit` service URLs the homeserver advertises.
//!
//! Order (contract `matrixrtc-wire.md` section 1): `rtc/transports` first, then the
//! `.well-known/matrix/client` key `org.matrix.msc4143.rtc_foci`, then
//! [`TransportDiscoveryError::NoneAdvertised`]. There is no silent fallback: every failed
//! step logs its cause at warn, and the host is the only part of the URL that is logged.

use crate::http::{HttpPort, HttpRequest, HttpResponse, Method};

const RTC_TRANSPORTS_PATH: &str = "/_matrix/client/unstable/org.matrix.msc4143/rtc/transports";
const RTC_TRANSPORTS_KEY: &str = "rtc_transports";
const WELL_KNOWN_PATH: &str = "/.well-known/matrix/client";
const WELL_KNOWN_KEY: &str = "org.matrix.msc4143.rtc_foci";
/// The only transport type Elementium uses. Others are logged and skipped.
const LIVEKIT: &str = "livekit";

/// A `LiveKit` service the homeserver advertises for `MatrixRTC`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveKitTransport {
    pub livekit_service_url: String,
}

/// Which discovery step produced the transports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportSource {
    /// `GET .../rtc/transports` (authenticated).
    RtcTransports,
    /// `GET .well-known/matrix/client`, key `org.matrix.msc4143.rtc_foci`.
    WellKnown,
}

/// A successful discovery. `transports` is never empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Discovered {
    pub source: TransportSource,
    pub transports: Vec<LiveKitTransport>,
}

/// Discovery found no usable `LiveKit` transport in either step.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TransportDiscoveryError {
    /// Neither `rtc/transports` nor `.well-known` advertised a `LiveKit` transport.
    #[error("no LiveKit transport advertised by the homeserver")]
    NoneAdvertised,
}

/// Finds the `LiveKit` transports the homeserver at `homeserver` advertises.
///
/// # Errors
/// [`TransportDiscoveryError::NoneAdvertised`] when both steps fail or yield no `livekit` entry.
pub async fn discover<P: HttpPort>(
    port: &P,
    homeserver: &str,
) -> Result<Discovered, TransportDiscoveryError> {
    let base = homeserver.trim_end_matches('/');
    let host = host_of(base);

    let rtc_url = format!("{base}{RTC_TRANSPORTS_PATH}");
    if let Some(transports) = from_rtc_transports(port, &rtc_url, host).await {
        tracing::info!(
            source = "rtc_transports",
            count = transports.len(),
            "transport discovery found LiveKit transports"
        );
        return Ok(Discovered {
            source: TransportSource::RtcTransports,
            transports,
        });
    }

    let well_known_url = format!("{base}{WELL_KNOWN_PATH}");
    if let Some(transports) = from_well_known(port, &well_known_url, host).await {
        tracing::info!(
            source = "well_known",
            count = transports.len(),
            "transport discovery found LiveKit transports"
        );
        return Ok(Discovered {
            source: TransportSource::WellKnown,
            transports,
        });
    }

    tracing::warn!(host, "transport discovery: no LiveKit transport advertised");
    Err(TransportDiscoveryError::NoneAdvertised)
}

async fn from_rtc_transports<P: HttpPort>(
    port: &P,
    url: &str,
    host: &str,
) -> Option<Vec<LiveKitTransport>> {
    let request = HttpRequest {
        method: Method::Get,
        url: url.to_owned(),
        authenticated: true,
        body: None,
    };
    let body = fetch_body(port, request, "rtc_transports", host).await?;
    let Some(entries) = body.get(RTC_TRANSPORTS_KEY) else {
        log_absent_key("rtc_transports", host, RTC_TRANSPORTS_KEY);
        return None;
    };
    livekit_from_entries(entries, "rtc_transports", host)
}

async fn from_well_known<P: HttpPort>(
    port: &P,
    url: &str,
    host: &str,
) -> Option<Vec<LiveKitTransport>> {
    let request = HttpRequest {
        method: Method::Get,
        url: url.to_owned(),
        authenticated: false,
        body: None,
    };
    let body = fetch_body(port, request, "well_known", host).await?;
    let Some(entries) = body.get(WELL_KNOWN_KEY) else {
        log_absent_key("well_known", host, WELL_KNOWN_KEY);
        return None;
    };
    livekit_from_entries(entries, "well_known", host)
}

/// Sends one request and returns its parsed JSON body, or logs why there is none.
async fn fetch_body<P: HttpPort>(
    port: &P,
    request: HttpRequest,
    step: &str,
    host: &str,
) -> Option<serde_json::Value> {
    let response: HttpResponse = match port.send(request).await {
        Ok(response) => response,
        Err(error) => {
            tracing::warn!(
                step,
                host = %error.host,
                reason = %error.reason,
                "transport discovery step failed: no HTTP response"
            );
            return None;
        }
    };
    if !(200..300).contains(&response.status) {
        tracing::warn!(
            step,
            host,
            status = response.status,
            "transport discovery step failed: non-2xx status"
        );
        return None;
    }
    match serde_json::from_slice(&response.body) {
        Ok(body) => Some(body),
        Err(error) => {
            tracing::warn!(
                step,
                host,
                error = %error,
                "transport discovery step failed: unparsable JSON"
            );
            None
        }
    }
}

fn log_absent_key(step: &str, host: &str, key: &str) {
    tracing::warn!(
        step,
        host,
        key,
        "transport discovery step failed: absent key"
    );
}

/// Keeps the `livekit` entries in order, logs and skips the rest. `None` when none remain.
fn livekit_from_entries(
    entries: &serde_json::Value,
    step: &str,
    host: &str,
) -> Option<Vec<LiveKitTransport>> {
    let Some(entries) = entries.as_array() else {
        tracing::warn!(
            step,
            host,
            "transport discovery step failed: transports value is not an array"
        );
        return None;
    };
    let transports: Vec<LiveKitTransport> = entries
        .iter()
        .filter_map(|entry| {
            let transport_type = entry
                .get("type")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("<missing>");
            if transport_type != LIVEKIT {
                tracing::info!(
                    step,
                    transport_type,
                    "skipping transport that is not livekit"
                );
                return None;
            }
            let url = entry
                .get("livekit_service_url")
                .and_then(serde_json::Value::as_str);
            if url.is_none() {
                tracing::warn!(
                    step,
                    host,
                    "livekit transport has no livekit_service_url, skipped"
                );
            }
            url.map(|url| LiveKitTransport {
                livekit_service_url: url.to_owned(),
            })
        })
        .collect();
    if transports.is_empty() {
        tracing::warn!(
            step,
            host,
            "transport discovery step failed: no livekit entries"
        );
        return None;
    }
    Some(transports)
}

/// The host part of an `http(s)` URL, without scheme, path or query.
fn host_of(url: &str) -> &str {
    let after_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);
    after_scheme.split('/').next().unwrap_or(after_scheme)
}
