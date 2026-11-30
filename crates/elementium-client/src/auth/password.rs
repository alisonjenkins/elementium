//! Sign in with a username and password.

use std::fmt;

use elementium_platform::SecretStore;
use matrix_sdk::ruma::api::error::ErrorKind;
use tracing::Instrument;

use crate::auth::{discard_new_store, log_out_best_effort, new_store_passphrase, store_is_new};
use crate::error::PasswordSignInError;
use crate::session::passphrase_text;
use crate::{
    AccountSession, AuthKind, CorrelationId, SessionMeta, SessionSecrets, SignedIn, StoreLocation,
};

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

/// Sign in, keep the session's secrets in `secrets`, and open the local store at `store` under
/// a fresh random passphrase.
///
/// A failed attempt leaves nothing behind: a store directory it created is removed, and a
/// device that was logged in but could not be saved is logged out again (best effort).
///
/// # Errors
/// [`PasswordSignInError::Rejected`] when the homeserver refuses the username or password;
/// otherwise the variant naming the step that failed.
#[cfg_attr(
    target_arch = "wasm32",
    allow(
        clippy::future_not_send,
        reason = "matrix-sdk's futures are !Send on wasm32, where everything runs on the one browser thread"
    )
)]
pub async fn sign_in_with_password(
    credentials: &PasswordCredentials<'_>,
    device_display_name: &str,
    secrets: &dyn SecretStore,
    store: &StoreLocation,
) -> Result<SignedIn, PasswordSignInError> {
    let set_aside = crate::auth::SetAside::existing(store);
    let created_store = store_is_new(store);
    let session_id = CorrelationId::new();
    let result = sign_in(
        credentials,
        device_display_name,
        secrets,
        store,
        session_id.clone(),
    )
    .instrument(tracing::info_span!(
        "sign_in_password",
        homeserver = credentials.homeserver,
        session_id = %session_id
    ))
    .await;
    if result.is_err() {
        if created_store {
            discard_new_store(store);
        }
        if let Some(set_aside) = set_aside {
            set_aside.put_back();
        }
    }
    result
}

#[cfg_attr(
    target_arch = "wasm32",
    allow(
        clippy::future_not_send,
        reason = "matrix-sdk's futures are !Send on wasm32, where everything runs on the one browser thread"
    )
)]
async fn sign_in(
    credentials: &PasswordCredentials<'_>,
    device_display_name: &str,
    secrets: &dyn SecretStore,
    store: &StoreLocation,
    session_id: CorrelationId,
) -> Result<SignedIn, PasswordSignInError> {
    let homeserver = credentials.homeserver;
    let store_passphrase =
        new_store_passphrase().map_err(|source| PasswordSignInError::Passphrase { source })?;
    let client = crate::build_client_with_passphrase(
        homeserver,
        store,
        Some(&passphrase_text(&store_passphrase)),
    )
    .await
    .map_err(|source| PasswordSignInError::Client {
        homeserver: homeserver.to_owned(),
        source: Box::new(source),
    })?;

    // No refresh token is requested: a refreshed token would have to be written back to the
    // secret store on every refresh, and nothing does that yet.
    let response = client
        .matrix_auth()
        .login_username(credentials.username, credentials.password)
        .initial_device_display_name(device_display_name)
        .send()
        .await
        .map_err(|source| {
            if matches!(source.client_api_error_kind(), Some(ErrorKind::Forbidden)) {
                PasswordSignInError::Rejected {
                    homeserver: homeserver.to_owned(),
                    source,
                }
            } else {
                PasswordSignInError::Login {
                    homeserver: homeserver.to_owned(),
                    source,
                }
            }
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
    tracing::info!(user_id = %session.meta.user_id, device_id = %session.meta.device_id, "signed in");

    if let Err(source) = session.save(secrets).await {
        log_out_best_effort(&client, "the new device stays on the account").await;
        drop(client);
        return Err(PasswordSignInError::Save {
            user_id: session.meta.user_id,
            source,
        });
    }
    Ok(SignedIn {
        session,
        client,
        session_id,
    })
}
