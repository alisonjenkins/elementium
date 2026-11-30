//! The SFU grant: how a call gets the `LiveKit` URL and JWT it joins with.
//!
//! Two paths exist (legacy `OpenID` plus `/sfu/get`, and the homeserver-delegated MSC4195 one;
//! `contracts/matrixrtc-wire.md` section 2). Both implement [`SfuGrantProvider`], so callers
//! get a URL and a JWT and never learn which path ran.

pub mod delegated;
pub mod legacy;
pub mod select;

use std::fmt;
use std::future::Future;

use elementium_platform::{MaybeSend, MaybeSync};

/// A `LiveKit` JWT. A bearer secret: it never appears in `Debug` output, and has no `Display`.
#[derive(Clone, PartialEq, Eq)]
pub struct Jwt(String);

impl Jwt {
    #[must_use]
    pub const fn new(token: String) -> Self {
        Self(token)
    }

    /// The raw token, for the one place that hands it to the SFU.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Jwt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Jwt(<redacted>)")
    }
}

/// What to get a grant for. The implementation owns the homeserver client and user id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantRequest {
    pub room_id: String,
    pub device_id: String,
}

/// A `LiveKit` WebSocket URL with the JWT that authorises joining it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SfuGrant {
    pub url: String,
    pub jwt: Jwt,
}

/// Why a grant could not be obtained. Variants carry the service host and HTTP status only,
/// never a token or a full URL (constitution IV).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SfuGrantError {
    /// The homeserver refused or failed the `OpenID` `request_token` call.
    #[error("openid request_token failed (status {status:?}): {reason}")]
    OpenIdRequest { status: Option<u16>, reason: String },
    /// The grant service (`/sfu/get` or the homeserver-delegated endpoint) refused or failed.
    #[error("sfu grant request to {host} failed (status {status:?}): {reason}")]
    ServiceRequest {
        host: String,
        status: Option<u16>,
        reason: String,
    },
    /// The service answered 2xx with a body that lacks a usable `url` or `jwt`.
    #[error("sfu grant response from {host} was invalid: {reason}")]
    InvalidResponse { host: String, reason: String },
    /// The homeserver does not advertise this path, so a caller may try another.
    #[error("sfu grant path not advertised by the homeserver")]
    NotAdvertised,
}

/// Source of SFU grants. Implementations: legacy and delegated; a selector composes them.
///
/// Native async written as `-> impl Future + MaybeSend` rather than `async fn`, so the `Send`
/// bound is part of the contract (the `async_fn_in_trait` lint asks for exactly this). There
/// is no dyn dispatch: callers are generic and the path selector holds its two providers as
/// concrete types, so no boxed future is needed. Decided overnight, review.
pub trait SfuGrantProvider: MaybeSync {
    /// # Errors
    /// Returns [`SfuGrantError`] when the grant cannot be obtained.
    fn grant(
        &self,
        request: &GrantRequest,
    ) -> impl Future<Output = Result<SfuGrant, SfuGrantError>> + MaybeSend;
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "eyJhbGciOiJIUzI1NiJ9.super-secret-payload.sig";

    fn grant() -> SfuGrant {
        SfuGrant {
            url: "wss://sfu.example.test".into(),
            jwt: Jwt::new(SECRET.into()),
        }
    }

    #[test]
    fn jwt_is_redacted_in_every_debug_form() {
        let g = grant();
        for text in [
            format!("{:?}", g.jwt),
            format!("{:#?}", g.jwt),
            format!("{g:?}"),
            format!("{g:#?}"),
            format!("{:?}", Some(g.clone())),
        ] {
            assert!(!text.contains(SECRET), "jwt leaked: {text}");
            assert!(
                !text.contains("super-secret"),
                "jwt fragment leaked: {text}"
            );
        }
        assert!(format!("{g:?}").contains("redacted"));
        assert_eq!(g.jwt.expose(), SECRET);
    }

    #[test]
    fn service_error_names_host_and_status() {
        let e = SfuGrantError::ServiceRequest {
            host: "sfu.example.test".into(),
            status: Some(500),
            reason: "boom".into(),
        };
        assert_eq!(
            e.to_string(),
            "sfu grant request to sfu.example.test failed (status Some(500)): boom"
        );
    }

    struct Fixed(Result<SfuGrant, SfuGrantError>);

    impl SfuGrantProvider for Fixed {
        async fn grant(&self, _request: &GrantRequest) -> Result<SfuGrant, SfuGrantError> {
            self.0.clone()
        }
    }

    async fn join<P: SfuGrantProvider>(p: &P) -> Result<SfuGrant, SfuGrantError> {
        p.grant(&GrantRequest {
            room_id: "!r:x".into(),
            device_id: "D".into(),
        })
        .await
    }

    #[tokio::test]
    async fn caller_gets_url_and_jwt_through_the_trait_alone() {
        assert_eq!(join(&Fixed(Ok(grant()))).await, Ok(grant()));
        assert_eq!(
            join(&Fixed(Err(SfuGrantError::NotAdvertised))).await,
            Err(SfuGrantError::NotAdvertised)
        );
    }
}
