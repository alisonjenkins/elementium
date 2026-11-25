//! T045: the platform `SecretStore` falls back to the 0600 encrypted file when Secret Service
//! is unavailable, reports which store it uses, and refuses to follow a path that is not a
//! regular file.
//!
//! Headless by construction: the Secret Service probe is an injected `None`, so no D-Bus
//! session or real keyring is touched. Every file lives in a tempdir.

#![cfg(unix)]
// Test code: a failed setup step should panic with its message.
#![allow(clippy::expect_used)]

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

use elementium_keyring::PlatformSecretStore;
use elementium_platform::SecretStore as _;
use elementium_platform::secret::{
    SecretDeleteError, SecretGetError, SecretStoreKind, SecretValue,
};
use futures_util::FutureExt;

const PASSWORD: &str = "test-only-password";
const TOKEN: &[u8] = b"syt_test_token_do_not_match_anything_real";

/// Drive a future that never suspends. The backends are synchronous, so each returned
/// future is ready on its first poll and needs no runtime.
fn run<T>(fut: impl std::future::Future<Output = T>) -> T {
    fut.now_or_never()
        .expect("platform SecretStore futures complete synchronously")
}

fn tempdir() -> tempfile::TempDir {
    tempfile::tempdir().expect("tempdir")
}

fn mode_bits(path: &Path) -> u32 {
    fs::metadata(path)
        .expect("stat secrets file")
        .permissions()
        .mode()
        & 0o777
}

#[test]
fn falls_back_to_the_encrypted_file_and_reports_it() {
    let dir = tempdir();
    let path = dir.path().join("secrets.enc");

    let store = PlatformSecretStore::open_with(None, path.clone(), PASSWORD).expect("open");

    assert_eq!(store.kind(), SecretStoreKind::EncryptedFile);
    assert!(
        store.capabilities().persistent,
        "a file store survives restart"
    );

    run(store.set("mx_access_token", SecretValue::new(TOKEN.to_vec()))).expect("set");
    let got = run(store.get("mx_access_token")).expect("get");
    assert_eq!(got.expose(), TOKEN);
    assert!(path.is_file(), "fallback wrote the encrypted file");
}

#[test]
fn secrets_file_is_mode_0600_and_holds_no_plaintext() {
    let dir = tempdir();
    let path = dir.path().join("secrets.enc");

    let store = PlatformSecretStore::open_with(None, path.clone(), PASSWORD).expect("open");
    run(store.set("mx_access_token", SecretValue::new(TOKEN.to_vec()))).expect("set");

    assert_eq!(mode_bits(&path), 0o600, "secrets file must be owner-only");
    let bytes = fs::read(&path).expect("read secrets file");
    assert!(
        !bytes.windows(TOKEN.len()).any(|w| w == TOKEN),
        "plaintext secret found in the file"
    );
}

#[test]
fn missing_keys_are_not_found_rather_than_empty() {
    let dir = tempdir();
    let path = dir.path().join("secrets.enc");

    let store = PlatformSecretStore::open_with(None, path, PASSWORD).expect("open");

    let got = run(store.get("never_set"));
    assert!(
        matches!(got, Err(SecretGetError::NotFound { .. })),
        "get of a missing key must be NotFound, got {got:?}"
    );
    let deleted = run(store.delete("never_set"));
    assert!(
        matches!(deleted, Err(SecretDeleteError::NotFound { .. })),
        "delete of a missing key must be NotFound, got {deleted:?}"
    );
}

#[test]
fn refuses_to_follow_a_symlink_at_the_secrets_path() {
    let dir = tempdir();
    let victim = dir.path().join("victim.txt");
    fs::write(&victim, "untouched").expect("write victim");
    let path = dir.path().join("secrets.enc");
    symlink(&victim, &path).expect("create symlink");

    let result = PlatformSecretStore::open_with(None, path, PASSWORD);

    assert!(
        result.is_err(),
        "a symlink at the secrets path must be refused"
    );
    assert_eq!(
        fs::read_to_string(&victim).expect("read victim"),
        "untouched",
        "the symlink target must not be read or rewritten"
    );
}

#[test]
fn refuses_a_directory_at_the_secrets_path() {
    let dir = tempdir();
    let path = dir.path().join("secrets.enc");
    fs::create_dir(&path).expect("create directory");

    let result = PlatformSecretStore::open_with(None, path, PASSWORD);

    assert!(
        result.is_err(),
        "a directory at the secrets path must be refused"
    );
}
