//! Sign in through OIDC (or SSO behind it) with a loopback redirect.
//!
//! The app supplies the step this crate cannot do: opening the authorization URL in the user's
//! browser. Everything else happens here: registering the client, listening on 127.0.0.1 for
//! the redirect, and exchanging the code.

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

/// Sign in, keep the session's secrets in `secrets`, and open the local store at `store` under
/// a fresh random passphrase.
///
/// `open_browser` is called once with the authorization URL; it must open it in the user's
/// browser and return without waiting for the user. The redirect comes back to a listener on
/// 127.0.0.1 that lives until this future finishes.
///
/// A failed attempt leaves nothing behind: a store directory it created is removed, and a
/// device that was signed in but could not be saved is logged out again (best effort).
///
/// Native only: in the browser build this returns [`OAuthSignInError::Unsupported`].
///
/// # Errors
/// [`OAuthSignInError`], naming the step that failed.
#[cfg(not(target_arch = "wasm32"))]
pub async fn sign_in_with_oauth<F>(
    request: &OAuthSignInRequest<'_>,
    open_browser: F,
    secrets: &dyn SecretStore,
    store: &StoreLocation,
) -> Result<SignedIn, OAuthSignInError>
where
    F: FnOnce(Url) -> Result<(), OpenBrowserError>,
{
    use tracing::Instrument;

    let set_aside = crate::auth::SetAside::existing(store);
    let created_store = crate::auth::store_is_new(store);
    let session_id = crate::CorrelationId::new();
    let result = native::sign_in(request, open_browser, secrets, store, session_id.clone())
        .instrument(tracing::info_span!(
            "sign_in_oauth",
            homeserver = request.homeserver,
            session_id = %session_id
        ))
        .await;
    if result.is_err() {
        if created_store {
            crate::auth::discard_new_store(store);
        }
        if let Some(set_aside) = set_aside {
            set_aside.put_back();
        }
    }
    result
}

/// Browser build: there is no loopback listener, so this always fails.
///
/// # Errors
/// [`OAuthSignInError::Unsupported`].
#[cfg(target_arch = "wasm32")]
#[allow(clippy::unused_async, reason = "same signature as the native build")]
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

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use elementium_platform::SecretStore;
    use matrix_sdk::authentication::oauth::registration::{
        ApplicationType, ClientMetadata, Localized, OAuthGrantType,
    };
    use matrix_sdk::ruma::serde::Raw;
    use url::Url;

    use super::OAuthSignInRequest;
    use crate::auth::loopback::Loopback;
    use crate::auth::{log_out_best_effort, new_store_passphrase};
    use crate::error::{OAuthSignInError, OpenBrowserError};
    use crate::session::passphrase_text;
    use crate::{
        AccountSession, AuthKind, CorrelationId, SessionMeta, SessionSecrets, SignedIn,
        StoreLocation,
    };

    pub(super) async fn sign_in<F>(
        request: &OAuthSignInRequest<'_>,
        open_browser: F,
        secrets: &dyn SecretStore,
        store: &StoreLocation,
        session_id: CorrelationId,
    ) -> Result<SignedIn, OAuthSignInError>
    where
        F: FnOnce(Url) -> Result<(), OpenBrowserError>,
    {
        let homeserver = request.homeserver;
        let client_uri =
            Url::parse(request.client_uri).map_err(|source| OAuthSignInError::ClientUri {
                value: request.client_uri.to_owned(),
                source,
            })?;
        let store_passphrase =
            new_store_passphrase().map_err(|source| OAuthSignInError::Passphrase { source })?;
        let listener = Loopback::bind()
            .await
            .map_err(|source| OAuthSignInError::Listen { source })?;
        let redirect_uri = listener.redirect_uri();

        let client = crate::build_client_with_passphrase(
            homeserver,
            store,
            Some(&passphrase_text(&store_passphrase)),
        )
        .await
        .map_err(|source| OAuthSignInError::Client {
            homeserver: homeserver.to_owned(),
            source: Box::new(source),
        })?;

        // The port is only known now, so each sign-in registers its own client.
        let mut metadata = ClientMetadata::new(
            ApplicationType::Native,
            vec![OAuthGrantType::AuthorizationCode {
                redirect_uris: vec![redirect_uri.clone()],
            }],
            Localized::new(client_uri, []),
        );
        metadata.client_name = Some(Localized::new(request.client_name.to_owned(), []));
        let metadata =
            Raw::new(&metadata).map_err(|source| OAuthSignInError::Metadata { source })?;

        let oauth = client.oauth();
        let authorization = oauth
            .login(redirect_uri, None, Some(metadata.into()), None)
            .build()
            .await
            .map_err(|source| OAuthSignInError::Authorize {
                homeserver: homeserver.to_owned(),
                source,
            })?;

        let redirect =
            match wait_for_redirect(request, open_browser, listener, &authorization).await {
                Ok(redirect) => redirect,
                Err(error) => {
                    // Forget the pending authorization rather than leave it to a later redirect.
                    oauth.abort_login(&authorization.state).await;
                    return Err(error);
                }
            };

        oauth
            .finish_login(redirect.into())
            .await
            .map_err(|source| OAuthSignInError::Finish {
                homeserver: homeserver.to_owned(),
                source,
            })?;

        let full = oauth
            .full_session()
            .ok_or_else(|| OAuthSignInError::NoSession {
                homeserver: homeserver.to_owned(),
            })?;
        let session = AccountSession::new(
            SessionMeta {
                user_id: full.user.meta.user_id.to_string(),
                device_id: full.user.meta.device_id.to_string(),
                homeserver: homeserver.to_owned(),
                auth_kind: AuthKind::Oidc,
                oauth_client_id: Some(full.client_id.as_str().to_owned()),
            },
            SessionSecrets {
                access_token: full.user.tokens.access_token,
                refresh_token: full.user.tokens.refresh_token,
                store_passphrase,
            },
        );
        tracing::info!(user_id = %session.meta.user_id, device_id = %session.meta.device_id, "signed in");

        if let Err(source) = session.save(secrets).await {
            log_out_best_effort(&client, "the new device stays on the account").await;
            drop(client);
            return Err(OAuthSignInError::Save {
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

    async fn wait_for_redirect<F>(
        request: &OAuthSignInRequest<'_>,
        open_browser: F,
        listener: Loopback,
        authorization: &matrix_sdk::authentication::oauth::OAuthAuthorizationData,
    ) -> Result<Url, OAuthSignInError>
    where
        F: FnOnce(Url) -> Result<(), OpenBrowserError>,
    {
        open_browser(authorization.url.clone())
            .map_err(|source| OAuthSignInError::OpenBrowser { source })?;
        match tokio::time::timeout(
            request.timeout,
            listener.accept_redirect(authorization.state.secret()),
        )
        .await
        {
            Err(_elapsed) => Err(OAuthSignInError::Timeout {
                after: request.timeout,
            }),
            Ok(Err(source)) => Err(OAuthSignInError::Redirect { source }),
            Ok(Ok(url)) => Ok(url),
        }
    }
}
