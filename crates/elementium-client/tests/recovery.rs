//! Recovery and backup: state mapping, error mapping, and that the recovery key never leaks.

// The workspace's `expect_used` ban is aimed at the shipping paths, not at assertions.
#![allow(clippy::expect_used)]

use elementium_client::recovery::{self, mapping};
use elementium_client::{
    BackupStatus, CorrelationId, OlderHistory, RecoveryKey, RecoveryRestoreError,
    RecoverySetupError, RecoveryStatus,
};
use elementium_observability_test::LogCapture;
use futures_util::StreamExt;
use matrix_sdk::encryption::backups::BackupState;
use matrix_sdk::encryption::recovery::{RecoveryError, RecoveryState};
use matrix_sdk::encryption::secret_storage::SecretStorageError;
use matrix_sdk::ruma::events::secret_storage::key::{
    SecretStorageEncryptionAlgorithm, SecretStorageKeyEventContent,
    SecretStorageV1AesHmacSha2Properties,
};
use matrix_sdk::ruma::serde::Base64;
use matrix_sdk::test_utils::mocks::MatrixMockServer;

const SECRET: &str = "EsTj 3yST y93F SLpB jJsz eAXc 2XzA ygD3 w69H fGaN TKBj jXEd";

#[test]
fn recovery_states_map_one_to_one() {
    assert_eq!(
        mapping::recovery_status(RecoveryState::Enabled),
        RecoveryStatus::Enabled
    );
    assert_eq!(
        mapping::recovery_status(RecoveryState::Disabled),
        RecoveryStatus::Disabled
    );
    assert_eq!(
        mapping::recovery_status(RecoveryState::Incomplete),
        RecoveryStatus::Incomplete
    );
    assert_eq!(
        mapping::recovery_status(RecoveryState::Unknown),
        RecoveryStatus::Unknown
    );
}

#[test]
fn backup_states_map_to_enabled_restoring_or_disabled() {
    let version = || Some("7".to_owned());
    assert_eq!(
        mapping::backup_status(BackupState::Enabled, version()),
        BackupStatus::Enabled { version: version() }
    );
    assert_eq!(
        mapping::backup_status(BackupState::Downloading, version()),
        BackupStatus::Restoring {
            done: None,
            total: None
        }
    );
    for inactive in [
        BackupState::Unknown,
        BackupState::Creating,
        BackupState::Enabling,
        BackupState::Resuming,
        BackupState::Disabling,
    ] {
        assert_eq!(
            mapping::backup_status(inactive, version()),
            BackupStatus::Disabled,
            "{inactive:?}"
        );
    }
}

#[test]
fn older_history_follows_the_key_and_the_backup() {
    let enabled = BackupStatus::Enabled { version: None };
    let restoring = BackupStatus::Restoring {
        done: None,
        total: None,
    };
    let cases = [
        (RecoveryStatus::Enabled, &enabled, OlderHistory::Available),
        (RecoveryStatus::Enabled, &restoring, OlderHistory::Available),
        // The key unlocks it.
        (
            RecoveryStatus::Incomplete,
            &BackupStatus::Disabled,
            OlderHistory::NeedsKey,
        ),
        // A backup key is held locally even without secret storage.
        (RecoveryStatus::Disabled, &enabled, OlderHistory::Available),
        // No key, no backup: gone.
        (
            RecoveryStatus::Disabled,
            &BackupStatus::Disabled,
            OlderHistory::Unavailable,
        ),
        (
            RecoveryStatus::Unknown,
            &BackupStatus::Disabled,
            OlderHistory::Unknown,
        ),
    ];
    for (recovery, backup, expected) in cases {
        assert_eq!(
            mapping::older_history(recovery, backup),
            expected,
            "{recovery:?} {backup:?}"
        );
    }
}

#[test]
fn a_backup_already_on_the_server_is_its_own_setup_error() {
    let err = mapping::setup_error(RecoveryError::BackupExistsOnServer);
    assert!(
        matches!(err, RecoverySetupError::BackupExists),
        "got {err:?}"
    );
}

#[test]
fn missing_key_info_means_no_recovery_is_set_up() {
    let err = mapping::restore_error(RecoveryError::SecretStorage(
        SecretStorageError::MissingKeyInfo { key_id: None },
    ));
    assert!(
        matches!(err, RecoveryRestoreError::NoRecovery),
        "got {err:?}"
    );
}

#[test]
fn debug_never_shows_the_key() {
    let key = RecoveryKey::new(SECRET.to_owned());
    let shown = format!("{key:?} {:?}", Some(&key));
    assert!(!shown.contains("EsTj"), "{shown}");
    assert!(shown.contains("redacted"), "{shown}");
    assert_eq!(key.expose(), SECRET);
}

async fn server_with_secret_storage() -> (MatrixMockServer, matrix_sdk::Client) {
    let server = MatrixMockServer::new().await;
    let client = server.client_builder().build().await;
    let user = client.user_id().expect("logged in");
    server
        .mock_get_secret_storage_key()
        .ok(
            user,
            &SecretStorageKeyEventContent::new(
                "abc".into(),
                SecretStorageEncryptionAlgorithm::V1AesHmacSha2(
                    SecretStorageV1AesHmacSha2Properties::new(
                        Some(Base64::parse("xv5b6/p3ExEw++wTyfSHEg==").expect("base64")),
                        Some(
                            Base64::parse("ujBBbXahnTAMkmPUX2/0+VTfUh63pGyVRuBcDMgmJC8=")
                                .expect("base64"),
                        ),
                    ),
                ),
            ),
        )
        .mount()
        .await;
    server
        .mock_get_default_secret_storage_key()
        .ok(user, "abc")
        .mount()
        .await;
    (server, client)
}

#[tokio::test]
async fn a_fresh_client_has_no_backup_and_unknown_recovery() {
    let server = MatrixMockServer::new().await;
    let client = server.client_builder().build().await;
    let status = recovery::status(&client, &CorrelationId::new()).await;
    assert_eq!(status.recovery, RecoveryStatus::Unknown);
    assert_eq!(status.backup, BackupStatus::Disabled);
    assert_eq!(status.older_history, OlderHistory::Unknown);

    let first = std::pin::pin!(recovery::status_changes(&client, &CorrelationId::new()))
        .next()
        .await;
    assert_eq!(first, Some(status));
}

#[tokio::test]
async fn text_that_is_neither_key_nor_passphrase_is_an_invalid_key() {
    let (_server, client) = server_with_secret_storage().await;
    let err = recovery::restore(
        &client,
        &CorrelationId::new(),
        &RecoveryKey::new("not a key".into()),
    )
    .await
    .expect_err("wrong key");
    assert!(
        matches!(err, RecoveryRestoreError::InvalidKey),
        "got {err:?}"
    );
}

#[tokio::test]
async fn a_valid_key_with_nothing_stored_is_a_restore_error_with_its_source() {
    let (_server, client) = server_with_secret_storage().await;
    let err = recovery::restore(
        &client,
        &CorrelationId::new(),
        &RecoveryKey::new(SECRET.to_owned()),
    )
    .await
    .expect_err("no secrets in secret storage");
    assert!(
        matches!(err, RecoveryRestoreError::Restore { .. }),
        "got {err:?}"
    );
}

#[tokio::test]
async fn the_recovery_key_is_never_logged_or_put_in_a_span() {
    let capture = LogCapture::new();
    capture.install_global();
    let (_server, client) = server_with_secret_storage().await;

    let secret = RecoveryKey::new(SECRET.to_owned());
    let id = CorrelationId::new();
    let _ = recovery::restore(&client, &id, &secret).await;
    let _ = recovery::setup(&client, &id, Some(&secret)).await;
    let _ = recovery::reset(&client, &id, Some(&secret)).await;

    for name in ["recovery.restore", "recovery.setup", "recovery.reset"] {
        let span = capture
            .spans()
            .into_iter()
            .find(|span| span.name == name && span.field("session_id") == Some(id.as_str()));
        assert!(
            span.is_some(),
            "{name} opens a span carrying the session id"
        );
    }

    for event in capture.events() {
        let all = format!("{} {:?}", event.message().unwrap_or_default(), event.fields);
        assert!(!all.contains("EsTj"), "event leaked the key: {all}");
    }
    for span in capture.spans() {
        let all = format!("{} {:?}", span.name, span.fields);
        assert!(!all.contains("EsTj"), "span leaked the key: {all}");
    }
}
