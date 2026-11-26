//! Constitution IV: no password, token, passphrase or authorization code reaches a log.
//!
//! Drives password sign-in, OIDC sign-in, restore and sign-out against mock servers with every
//! `tracing` event and span captured (all levels, every thread, the SDK's own included), then
//! searches everything captured for each secret.
//!
//! The recovery key is driven through restore, setup and reset against a bare mock client; the
//! calls fail, but they still log, which is what is searched.

#![allow(clippy::expect_used)]
#![cfg(not(target_arch = "wasm32"))]

mod homeserver;

use elementium_client::recovery;
use elementium_client::{
    CorrelationId, OAuthSignInRequest, PasswordCredentials, RecoveryKey, SignedIn,
    sign_in_with_oauth, sign_in_with_password, sign_out,
};
use elementium_observability_test::LogCapture;
use elementium_platform::fake::FakeSecretStore;
use matrix_sdk::test_utils::mocks::MatrixMockServer;
use std::fmt::Write;

use url::Url;

const PASSWORD: &str = "pw-LEAKCHECK-correct-horse";
const PASSWORD_ACCESS: &str = "syt_LEAKCHECK_password_access";
const OAUTH_ACCESS: &str = "syt_LEAKCHECK_oauth_access";
const OAUTH_REFRESH: &str = "syr_LEAKCHECK_oauth_refresh";
const AUTH_CODE: &str = "authcode-LEAKCHECK-9f3a";
const RECOVERY_KEY: &str = "EsLK LEAK CHECK 7Q2z wJ4n 9xVb";

fn secrets() -> Vec<&'static str> {
    vec![
        PASSWORD,
        PASSWORD_ACCESS,
        OAUTH_ACCESS,
        OAUTH_REFRESH,
        AUTH_CODE,
        RECOVERY_KEY,
    ]
}

/// Every string the capture holds: names, levels, field keys and values, of events and spans.
fn captured_text(capture: &LogCapture) -> Vec<String> {
    let mut text = Vec::new();
    for event in capture.events() {
        text.push(event.name.clone());
        text.push(event.level.to_string());
        for (key, value) in &event.fields {
            text.push(key.clone());
            text.push(value.clone());
        }
    }
    for span in capture.spans() {
        text.push(span.name.clone());
        for (key, value) in &span.fields {
            text.push(key.clone());
            text.push(value.clone());
        }
    }
    text
}

fn browser(authorization_url: &Url) {
    let query = |key: &str| {
        authorization_url
            .query_pairs()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.into_owned())
            .expect("query parameter")
    };
    let mut redirect = Url::parse(&query("redirect_uri")).expect("redirect uri");
    redirect.set_query(Some(&format!("code={AUTH_CODE}&state={}", query("state"))));
    tokio::spawn(async move {
        let port = redirect.port().expect("port");
        let target = format!(
            "{}?{}",
            redirect.path(),
            redirect.query().unwrap_or_default()
        );
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("connect");
        tokio::io::AsyncWriteExt::write_all(
            &mut stream,
            format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .await
        .expect("write");
        let mut sink = Vec::new();
        let _ = tokio::io::AsyncReadExt::read_to_end(&mut stream, &mut sink).await;
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sign_in_restore_and_sign_out_log_no_secret() {
    let capture = LogCapture::new();
    capture.install_global();
    let dir = tempfile::tempdir().expect("tempdir");
    let keep = FakeSecretStore::default();

    // Password sign-in, then restore without the password, then sign out.
    let password_server = homeserver::password_homeserver(PASSWORD_ACCESS, "LEAKDEV").await;
    homeserver::expect_logouts(&password_server, 1).await;
    let homeserver = password_server.uri();
    let store = dir.path().join("password");
    let signed_in = sign_in_with_password(
        &PasswordCredentials {
            homeserver: &homeserver,
            username: "alice",
            password: PASSWORD,
        },
        "Elementium",
        &keep,
        &store,
    )
    .await
    .expect("password sign-in");
    let meta = signed_in.session.meta.clone();
    drop(signed_in);
    let restored = SignedIn::restore(meta, &keep, &store)
        .await
        .expect("restore");
    sign_out(restored, &keep, &store).await.expect("sign out");

    // OIDC sign-in.
    let oauth_server = MatrixMockServer::new().await;
    oauth_server.mock_versions().ok().mount().await;
    oauth_server
        .mock_who_am_i()
        .expect_access_token(OAUTH_ACCESS)
        .ok()
        .mount()
        .await;
    let oauth = oauth_server.oauth();
    oauth.mock_server_metadata().ok().mount().await;
    oauth.mock_registration().ok().mount().await;
    oauth
        .mock_token()
        .ok_with_tokens(OAUTH_ACCESS, OAUTH_REFRESH)
        .mount()
        .await;
    let homeserver = oauth_server.uri();
    let signed_in = sign_in_with_oauth(
        &OAuthSignInRequest {
            homeserver: &homeserver,
            client_name: "Elementium",
            client_uri: "https://elementium.example.org",
            timeout: std::time::Duration::from_secs(10),
        },
        |url| {
            browser(&url);
            Ok(())
        },
        &keep,
        &dir.path().join("oauth"),
    )
    .await
    .expect("oauth sign-in");
    assert_eq!(signed_in.session.secrets.access_token, OAUTH_ACCESS);

    // Recovery: the key is typed by the user, so it reaches the client as a `RecoveryKey`.
    let recovery_server = MatrixMockServer::new().await;
    let recovery_client = recovery_server.client_builder().build().await;
    let key = RecoveryKey::new(RECOVERY_KEY.to_owned());
    let id = CorrelationId::new();
    let _ = recovery::restore(&recovery_client, &id, &key).await;
    let _ = recovery::setup(&recovery_client, &id, Some(&key)).await;
    let _ = recovery::reset(&recovery_client, &id, Some(&key)).await;

    let text = captured_text(&capture);
    for name in [
        "sign_in_password",
        "sign_in_oauth",
        "sign_out",
        "recovery.restore",
    ] {
        assert!(
            capture.find_span(name).is_some(),
            "span {name} was captured, so the search below is not vacuous"
        );
    }
    let passphrases = [&signed_in.session.secrets.store_passphrase];
    for secret in secrets() {
        assert!(
            !text.iter().any(|line| line.contains(secret)),
            "a captured log line contains a secret ({} chars, starts {:?})",
            secret.len(),
            secret.get(..4)
        );
    }
    for passphrase in passphrases {
        let hex = passphrase.iter().fold(String::new(), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");
            text
        });
        assert!(!text.iter().any(|line| line.contains(&hex)));
    }
}
