//! Path selection for the SFU grant (research R15): delegated first, legacy as the fallback.

use tracing::{info, warn};

use super::{GrantRequest, SfuGrant, SfuGrantError, SfuGrantProvider};

/// Picks the SFU grant path: delegated first, legacy as the fallback.
///
/// A delegated `Ok` is returned as it is. `NotAdvertised` and every other delegated error fall
/// back to legacy, and legacy's result (Ok or Err) is returned unchanged. Every error falls back
/// because a second request is cheap and the delegated shapes are unverified (research R15).
pub struct SelectingGrant<D, L> {
    delegated: D,
    legacy: L,
}

impl<D, L> SelectingGrant<D, L> {
    #[must_use]
    pub const fn new(delegated: D, legacy: L) -> Self {
        Self { delegated, legacy }
    }
}

impl<D, L> SelectingGrant<D, L>
where
    D: SfuGrantProvider,
    L: SfuGrantProvider,
{
    async fn legacy_grant(&self, request: &GrantRequest) -> Result<SfuGrant, SfuGrantError> {
        let result = self.legacy.grant(request).await;
        if let Err(error) = &result {
            warn!(path = "legacy", error = %error, "sfu grant failed on the legacy path");
        }
        result
    }
}

impl<D, L> SfuGrantProvider for SelectingGrant<D, L>
where
    D: SfuGrantProvider,
    L: SfuGrantProvider,
{
    async fn grant(&self, request: &GrantRequest) -> Result<SfuGrant, SfuGrantError> {
        match self.delegated.grant(request).await {
            Ok(grant) => {
                info!(
                    path = "delegated",
                    reason = "advertised",
                    "sfu grant path selected"
                );
                Ok(grant)
            }
            Err(SfuGrantError::NotAdvertised) => {
                info!(
                    path = "legacy",
                    reason = "delegated not advertised",
                    "sfu grant path selected"
                );
                self.legacy_grant(request).await
            }
            Err(error) => {
                warn!(
                    path = "legacy",
                    reason = "delegated failed",
                    error = %error,
                    "sfu grant path selected"
                );
                self.legacy_grant(request).await
            }
        }
    }
}
