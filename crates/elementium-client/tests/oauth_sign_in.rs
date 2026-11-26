//! OIDC sign-in with a loopback redirect, against the SDK's mock homeserver and OAuth server.
//!
//! The mock authorization endpoint is not a real one: no browser, no consent page. The
//! "browser" below reads the redirect URI and state out of the authorization URL and calls the
//! loopback listener the way the browser would after consent.

#![allow(clippy::expect_used)]
#![cfg(not(target_arch = "wasm32"))]

use std::time::Duration;

use elementium_client::{
    AccountSession, AuthKind, OAuthSignInError, OAuthSignInRequest, SessionRestoreError, SignedIn,
    sign_in_with_oauth,
};
use elementium_platform::SecretSetError;
use elementium_platform::fake::FakeSecretStore;
use matrix_sdk::test_utils::mocks::MatrixMockServer;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use url::Url;

async fn oauth_homeserver() -> MatrixMockServer {
    let server = MatrixMockServer::new().await;
    server.mock_versions().ok().mount().await;
    server.mock_who_am_i().ok().mount().await;
    let oauth = server.oauth();
    oauth.mock_server_metadata().ok().mount().await;
    oauth.mock_registration().ok().mount().await;
    oauth
        .mock_token()
        .ok_with_tokens("1234", "syr_oauth_refresh")
        .mount()
        .await;
    server
}

const fn request(homeserver: &str) -> OAuthSignInRequest<'_> {
    OAuthSignInRequest {
        homeserver,
        client_name: "Elementium",
        client_uri: "https://elementium.example.org",
        timeout: Duration::from_secs(10),
    }
}

/// `GET {target}` on the loopback listener; returns the status line.
async fn get(target: &Url) -> String {
    let port = target.port().expect("port");
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect to the loopback listener");
    let path_and_query = target.query().map_or_else(
        || target.path().to_owned(),
        |query| format!("{}?{query}", target.path()),
    );
    stream
        .write_all(
            format!(
                "GET {path_and_query} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .expect("write");
    let mut response = String::new();
    stream.read_to_string(&mut response).await.expect("read");
    response.lines().next().unwrap_or_default().to_owned()
}

fn query(url: &Url, key: &str) -> String {
    url.query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
        .expect("query parameter")
}

/// What the app's "open this URL" callback does, with the browser played by a task.
fn browser(
    outcome: impl FnOnce(&Url, &str) -> Vec<Url> + Send + 'static,
) -> impl FnOnce(Url) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    move |authorization_url| {
        let redirect = Url::parse(&query(&authorization_url, "redirect_uri")).expect("redirect");
        let state = query(&authorization_url, "state");
        let visits = outcome(&redirect, &state);
        tokio::spawn(async move {
            for visit in visits {
                get(&visit).await;
            }
        });
        Ok(())
    }
}

fn with_query(base: &Url, query: &str) -> Url {
    let mut url = base.clone();
    url.set_query(Some(query));
    url
}

#[tokio::test]
async fn consent_in_the_browser_signs_in_and_saves_a_restorable_session() {
    let server = oauth_homeserver().await;
    let secrets = FakeSecretStore::default();
    let dir = tempfile::tempdir().expect("tempdir");
    let store = dir.path().join("store");
    let seen = std::sync::Arc::new(std::sync::Mutex::new(None));
    let seen_in_callback = std::sync::Arc::clone(&seen);

    let open = browser(move |redirect, state| {
        *seen_in_callback.lock().expect("lock") = Some(redirect.clone());
        vec![with_query(redirect, &format!("code=42&state={state}"))]
    });
    let homeserver = server.uri();
    let signed_in = sign_in_with_oauth(&request(&homeserver), open, &secrets, &store)
        .await
        .expect("sign in");

    let redirect = seen
        .lock()
        .expect("lock")
        .clone()
        .expect("browser was opened");
    assert_eq!(redirect.host_str(), Some("127.0.0.1"), "loopback redirect");
    assert_ne!(redirect.port(), Some(0));

    let meta = &signed_in.session.meta;
    assert_eq!(meta.auth_kind, AuthKind::Oidc);
    assert_eq!(meta.oauth_client_id.as_deref(), Some("test_client_id"));
    assert_eq!(meta.homeserver, homeserver);
    assert_eq!(signed_in.session.secrets.access_token, "1234");
    assert_eq!(
        signed_in.session.secrets.refresh_token.as_deref(),
        Some("syr_oauth_refresh")
    );
    assert_eq!(signed_in.session.secrets.store_passphrase.len(), 32);
    assert!(signed_in.client.is_active());

    drop(signed_in.client);
    let restored = SignedIn::restore(meta.clone(), &secrets, &store)
        .await
        .expect("restore");
    assert_eq!(restored.session.secrets, signed_in.session.secrets);
    assert!(restored.client.is_active());
}

#[tokio::test]
async fn requests_that_are_not_the_redirect_do_not_end_the_wait() {
    let server = oauth_homeserver().await;
    let secrets = FakeSecretStore::default();
    let dir = tempfile::tempdir().expect("tempdir");

    let open = browser(|redirect, state| {
        let mut favicon = redirect.clone();
        favicon.set_path("/favicon.ico");
        vec![
            favicon,
            with_query(redirect, "code=666&state=not-the-state-we-sent"),
            with_query(redirect, &format!("code=42&state={state}")),
        ]
    });
    let signed_in = sign_in_with_oauth(
        &request(&server.uri()),
        open,
        &secrets,
        &dir.path().join("store"),
    )
    .await
    .expect("sign in");
    assert!(signed_in.client.is_active());
}

#[tokio::test]
async fn a_denied_consent_fails_and_leaves_nothing_behind() {
    let server = oauth_homeserver().await;
    let secrets = FakeSecretStore::default();
    let dir = tempfile::tempdir().expect("tempdir");
    let store = dir.path().join("store");

    let open = browser(|redirect, state| {
        vec![with_query(
            redirect,
            &format!("error=access_denied&state={state}"),
        )]
    });
    let err = sign_in_with_oauth(&request(&server.uri()), open, &secrets, &store)
        .await
        .expect_err("denied");

    assert!(
        matches!(err, OAuthSignInError::Finish { .. }),
        "got {err:?}"
    );
    assert!(!store.exists());
    let missing = AccountSession::restore(
        elementium_client::SessionMeta {
            user_id: "@example:localhost".into(),
            device_id: "X".into(),
            homeserver: server.uri(),
            auth_kind: AuthKind::Oidc,
            oauth_client_id: Some("test_client_id".into()),
        },
        &secrets,
    )
    .await;
    assert!(matches!(
        missing,
        Err(SessionRestoreError::SecretMissing { .. })
    ));
}

#[tokio::test]
async fn no_redirect_in_time_is_a_timeout() {
    let server = oauth_homeserver().await;
    let secrets = FakeSecretStore::default();
    let dir = tempfile::tempdir().expect("tempdir");
    let store = dir.path().join("store");
    let homeserver = server.uri();
    let mut req = request(&homeserver);
    req.timeout = Duration::from_millis(200);

    let err = sign_in_with_oauth(&req, |_url| Ok(()), &secrets, &store)
        .await
        .expect_err("nobody consents");

    assert!(
        matches!(err, OAuthSignInError::Timeout { .. }),
        "got {err:?}"
    );
    assert!(!store.exists());
}

#[tokio::test]
async fn a_browser_that_cannot_be_opened_is_reported_with_its_cause() {
    let server = oauth_homeserver().await;
    let secrets = FakeSecretStore::default();
    let dir = tempfile::tempdir().expect("tempdir");

    let err = sign_in_with_oauth(
        &request(&server.uri()),
        |_url| Err("no browser installed".into()),
        &secrets,
        &dir.path().join("store"),
    )
    .await
    .expect_err("open fails");

    assert!(
        matches!(err, OAuthSignInError::OpenBrowser { .. }),
        "got {err:?}"
    );
    assert!(
        std::error::Error::source(&err)
            .is_some_and(|source| source.to_string().contains("no browser installed"))
    );
}

#[tokio::test]
async fn an_unsaveable_session_is_an_error_and_cleans_up() {
    let server = oauth_homeserver().await;
    let secrets = FakeSecretStore::default();
    secrets.set.set(SecretSetError::Locked);
    let dir = tempfile::tempdir().expect("tempdir");
    let store = dir.path().join("store");

    let open =
        browser(|redirect, state| vec![with_query(redirect, &format!("code=42&state={state}"))]);
    let err = sign_in_with_oauth(&request(&server.uri()), open, &secrets, &store)
        .await
        .expect_err("store is locked");

    assert!(matches!(err, OAuthSignInError::Save { .. }), "got {err:?}");
    assert!(!store.exists());
}
