//! Sign in with a username and password.

use std::fmt;

use elementium_platform::SecretStore;
use tracing::Instrument;

use crate::error::PasswordSignInError;
use crate::session::passphrase_text;
use crate::{AccountSession, AuthKind, SessionMeta, SessionSecrets, SignedIn, StoreLocation};

/// What the user typed. `Debug` hides the password.
#[derive(Clone, Copy)]
pub struct PasswordCredentials<'a> {
    pub homeserver: &'a str,
    pub username: &'a str,
    pub password: &'a str,
}

impl fmt::Debug for PasswordCredentials<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PasswordCredentials")
            .field("homeserver", &self.homeserver)
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .finish()
    }
}

/// Sign in, and keep the session's secrets in `secrets`. STUB.
///
/// # Errors
/// [`PasswordSignInError`].
pub async fn sign_in_with_password(
    credentials: &PasswordCredentials<'_>,
    device_display_name: &str,
    _secrets: &dyn SecretStore,
    store: &StoreLocation,
) -> Result<SignedIn, PasswordSignInError> {
    let homeserver = credentials.homeserver;
    async {
        let store_passphrase = crate::auth::new_store_passphrase()
            .map_err(|source| PasswordSignInError::Passphrase { source })?;
        let client = crate::build_client_with_passphrase(
            homeserver,
            store,
            Some(&passphrase_text(&store_passphrase)),
        )
        .await
        .map_err(|source| PasswordSignInError::Client {
            homeserver: homeserver.to_owned(),
            source,
        })?;
        let response = client
            .matrix_auth()
            .login_username(credentials.username, credentials.password)
            .initial_device_display_name(device_display_name)
            .send()
            .await
            .map_err(|source| PasswordSignInError::Login {
                homeserver: homeserver.to_owned(),
                source,
            })?;
        let session = AccountSession::new(
            SessionMeta {
                user_id: response.user_id.to_string(),
                device_id: response.device_id.to_string(),
                homeserver: homeserver.to_owned(),
                auth_kind: AuthKind::Password,
                oauth_client_id: None,
            },
            SessionSecrets {
                access_token: response.access_token,
                refresh_token: response.refresh_token,
                store_passphrase,
            },
        );
        Ok(SignedIn { session, client })
    }
    .instrument(tracing::info_span!("sign_in_password", homeserver))
    .await
}
