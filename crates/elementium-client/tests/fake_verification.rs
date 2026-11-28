//! The fake client's verification flow and recovery setup, for the UI tests that drive them.

#![cfg(feature = "fake")]
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use elementium_client::fake::{FakeClient, FakeError, Operation};
use elementium_client::{
    BackupStatus, EncryptionStatus, OlderHistory, RecoveryStatus, VerificationState,
};

const USER: &str = "@alice:example.org";

async fn signed_in() -> FakeClient {
    let fake = FakeClient::new()
        .with_account(USER, "hunter2")
        .with_recovery_key("the key");
    fake.sign_in_with_password(USER, "hunter2")
        .await
        .expect("sign in");
    fake
}

const fn emoji_count(state: &VerificationState) -> usize {
    match state {
        VerificationState::ShowingEmoji(pairs) => pairs.len(),
        _ => 0,
    }
}

#[tokio::test]
async fn self_verification_walks_to_done() {
    let fake = signed_in().await;

    assert_eq!(
        fake.start_verification().await.expect("start"),
        VerificationState::Requested
    );
    assert!(matches!(
        fake.accept_verification().await.expect("accept"),
        VerificationState::Ready { sas: true, .. }
    ));
    assert_eq!(emoji_count(&fake.start_sas().await.expect("sas")), 7);
    assert_eq!(
        fake.confirm_verification().await.expect("confirm"),
        VerificationState::Done
    );
    assert_eq!(
        fake.verification_state().await.expect("state"),
        VerificationState::Done
    );
}

#[tokio::test]
async fn a_mismatch_ends_the_flow_and_steps_out_of_order_fail() {
    let fake = signed_in().await;
    assert_eq!(fake.start_sas().await, Err(FakeError::NoVerification));
    fake.start_verification().await.expect("start");
    assert_eq!(fake.start_sas().await, Err(FakeError::NoVerification));
    fake.accept_verification().await.expect("accept");
    fake.start_sas().await.expect("sas");
    assert!(matches!(
        fake.mismatch_verification().await.expect("mismatch"),
        VerificationState::Cancelled { by_us: true, .. }
    ));
    assert_eq!(
        fake.cancel_verification().await,
        Err(FakeError::NoVerification)
    );
}

#[tokio::test]
async fn an_incoming_request_is_taken_once_and_can_be_accepted_then_cancelled() {
    let fake = signed_in().await;
    assert_eq!(fake.take_incoming_verification(), None);

    fake.receive_verification_request("@bob:example.org");
    assert_eq!(
        fake.take_incoming_verification().as_deref(),
        Some("@bob:example.org")
    );
    assert_eq!(fake.take_incoming_verification(), None);
    assert!(matches!(
        fake.accept_verification().await.expect("accept"),
        VerificationState::Ready { .. }
    ));
    assert!(matches!(
        fake.cancel_verification().await.expect("cancel"),
        VerificationState::Cancelled { by_us: true, .. }
    ));
}

#[tokio::test]
async fn setup_returns_a_key_that_restores_and_a_second_setup_is_refused() {
    let fake = signed_in().await;
    fake.set_encryption_status(EncryptionStatus {
        recovery: RecoveryStatus::Disabled,
        backup: BackupStatus::Disabled,
        older_history: OlderHistory::Unavailable,
    });

    let key = fake.setup_recovery(None).await.expect("setup");
    assert!(!key.is_empty());
    let status = fake.encryption_status().await.expect("status");
    assert_eq!(status.recovery, RecoveryStatus::Enabled);
    assert_eq!(status.older_history, OlderHistory::Available);
    assert_eq!(fake.recover(&key).await, Ok(()));
    assert_eq!(
        fake.setup_recovery(None).await,
        Err(FakeError::BackupExists)
    );
}

#[tokio::test]
async fn verification_and_setup_can_be_scripted_to_fail() {
    let fake = signed_in().await;
    fake.fail_next(Operation::Verify, "no devices");
    assert!(matches!(
        fake.start_verification().await,
        Err(FakeError::Scripted {
            operation: Operation::Verify,
            ..
        })
    ));
    fake.fail_next(Operation::SetupRecovery, "server said no");
    assert!(matches!(
        fake.setup_recovery(None).await,
        Err(FakeError::Scripted {
            operation: Operation::SetupRecovery,
            ..
        })
    ));
}

#[tokio::test]
async fn verifying_the_person_in_a_direct_message_names_them() {
    let fake = signed_in().await;
    let room_id = fake.start_dm("@bob:example.org").await.expect("dm");

    assert_eq!(
        fake.start_user_verification(&room_id).await,
        Ok(("@bob:example.org".to_owned(), VerificationState::Requested))
    );
    assert!(matches!(
        fake.accept_verification().await.expect("accept"),
        VerificationState::Ready { sas: true, .. }
    ));
}

#[tokio::test]
async fn verifying_from_a_room_that_is_not_direct_is_refused() {
    let fake = signed_in().await;

    assert_eq!(
        fake.start_user_verification("!group:example.org").await,
        Err(FakeError::NotDirect {
            room_id: "!group:example.org".to_owned()
        })
    );
    assert_eq!(
        fake.accept_verification().await,
        Err(FakeError::NoVerification)
    );
}
