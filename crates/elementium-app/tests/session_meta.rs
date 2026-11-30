//! The signed-in account's metadata survives a restart, and holds nothing secret.
#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::expect_used, clippy::unwrap_used)]

use elementium_app::session_meta::{SessionMetaError, SessionMetaFile};
use elementium_client::{AuthKind, SessionMeta};

fn meta() -> SessionMeta {
    SessionMeta {
        user_id: "@tester1:example.org".to_owned(),
        device_id: "DEVICE1".to_owned(),
        homeserver: "https://example.org".to_owned(),
        auth_kind: AuthKind::Oidc,
        oauth_client_id: Some("client-1".to_owned()),
    }
}

fn file_in(dir: &tempfile::TempDir) -> SessionMetaFile {
    SessionMetaFile::new(dir.path().join("nested").join("session.json"))
}

#[test]
fn nothing_saved_loads_as_none() {
    let dir = tempfile::tempdir().unwrap();
    assert!(file_in(&dir).load().unwrap().is_none());
}

#[test]
fn what_was_saved_is_loaded_back_by_a_fresh_handle() {
    let dir = tempfile::tempdir().unwrap();
    file_in(&dir).save(&meta()).unwrap();
    assert_eq!(file_in(&dir).load().unwrap(), Some(meta()));
}

#[test]
fn saving_again_replaces_the_old_session() {
    let dir = tempfile::tempdir().unwrap();
    let file = file_in(&dir);
    file.save(&meta()).unwrap();
    let mut other = meta();
    other.device_id = "DEVICE2".to_owned();
    file.save(&other).unwrap();
    assert_eq!(file.load().unwrap(), Some(other));
}

#[test]
fn clearing_forgets_the_session_and_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let file = file_in(&dir);
    file.clear().unwrap();
    file.save(&meta()).unwrap();
    file.clear().unwrap();
    assert!(file.load().unwrap().is_none());
}

#[test]
fn a_damaged_file_is_an_error_not_a_missing_session() {
    let dir = tempfile::tempdir().unwrap();
    let file = file_in(&dir);
    file.save(&meta()).unwrap();
    std::fs::write(file.path(), "{ not json").unwrap();
    assert!(matches!(file.load(), Err(SessionMetaError::Parse { .. })));
}

#[test]
fn the_file_names_the_account_but_holds_no_token_fields() {
    let dir = tempfile::tempdir().unwrap();
    let file = file_in(&dir);
    file.save(&meta()).unwrap();
    let text = std::fs::read_to_string(file.path()).unwrap();
    assert!(text.contains("@tester1:example.org"));
    for secret in ["token", "passphrase", "password"] {
        assert!(!text.contains(secret), "file mentions {secret}: {text}");
    }
}

#[test]
fn no_homeserver_is_remembered_until_one_signs_in() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(file_in(&dir).last_homeserver(), None);
}

/// Signing out clears the session, but the sign-in form should still offer the server it was on.
#[test]
fn the_last_homeserver_outlives_clearing_the_session() {
    let dir = tempfile::tempdir().unwrap();
    let file = file_in(&dir);
    file.save(&meta()).unwrap();
    file.remember_homeserver("https://redwood.example\n")
        .unwrap();
    file.clear().unwrap();

    assert!(file_in(&dir).load().unwrap().is_none());
    assert_eq!(
        file_in(&dir).last_homeserver().as_deref(),
        Some("https://redwood.example")
    );
}
