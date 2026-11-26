//! Sign in through OIDC (or SSO behind it) with a loopback redirect.

use std::time::Duration;

use elementium_platform::SecretStore;
use url::Url;

use crate::error::{OAuthSignInError, OpenBrowserError};
use crate::{SignedIn, StoreLocation};

/// What the app tells the sign-in about itself and how long to wait for the user.
#[derive(Debug, Clone, Copy)]
pub struct OAuthSignInRequest<'a> {
    pub homeserver: &'a str,
    /// Shown to the user on the consent page.
    pub client_name: &'a str,
    /// A page about the app; the homeserver may show it on the consent page.
    pub client_uri: &'a str,
    /// How long to wait for the redirect after the browser was opened.
    pub timeout: Duration,
}

/// Sign in. STUB.
///
/// # Errors
/// [`OAuthSignInError`].
pub async fn sign_in_with_oauth<F>(
    _request: &OAuthSignInRequest<'_>,
    _open_browser: F,
    _secrets: &dyn SecretStore,
    _store: &StoreLocation,
) -> Result<SignedIn, OAuthSignInError>
where
    F: FnOnce(Url) -> Result<(), OpenBrowserError>,
{
    Err(OAuthSignInError::Unsupported)
}
