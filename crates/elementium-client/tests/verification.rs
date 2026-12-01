//! Verification state mapping, and the request and cancel flow against a mock homeserver.

// The workspace's `expect_used` ban is aimed at the shipping paths, not at assertions.
#![allow(clippy::expect_used)]

use std::time::Duration;

use elementium_client::verification::{VerificationHandle, VerificationState, mapping};
use elementium_client::{CorrelationId, VerificationError};
use futures_util::StreamExt;
use matrix_sdk::encryption::verification::{
    Emoji, QrVerificationState, SasState, VerificationRequestState,
};
use matrix_sdk::ruma::events::key::verification::VerificationMethod;
use matrix_sdk::test_utils::mocks::MatrixMockServer;

const SAS: VerificationMethod = VerificationMethod::SasV1;
const SHOW: VerificationMethod = VerificationMethod::QrCodeShowV1;
const SCAN: VerificationMethod = VerificationMethod::QrCodeScanV1;

#[test]
fn ready_offers_what_both_sides_support() {
    let state = mapping::ready(&[SAS, SHOW], &[SAS, SCAN, SHOW]);
    assert_eq!(
        state,
        VerificationState::Ready {
            sas: true,
            // They show, we scan.
            qr_scan: true,
            // They cannot scan, so we cannot show.
            qr_show: false,
        }
    );
}

#[test]
fn ready_without_a_common_method_offers_nothing() {
    let state = mapping::ready(&[SAS], &[SCAN]);
    assert_eq!(
        state,
        VerificationState::Ready {
            sas: false,
            qr_scan: false,
            qr_show: false
        }
    );
}

#[test]
fn created_request_is_requested() {
    let state = VerificationRequestState::Created {
        our_methods: vec![SAS],
    };
    assert_eq!(
        mapping::request_state(&state),
        Some(VerificationState::Requested)
    );
}

#[test]
fn finished_request_is_done() {
    assert_eq!(
        mapping::request_state(&VerificationRequestState::Done),
        Some(VerificationState::Done)
    );
}

#[test]
fn confirmed_and_done_sas_map_directly() {
    assert_eq!(
        mapping::sas_state(&SasState::Confirmed, None),
        VerificationState::Confirmed
    );
    assert_eq!(
        mapping::sas_state(
            &SasState::Done {
                verified_devices: Vec::new(),
                verified_identities: Vec::new(),
            },
            None
        ),
        VerificationState::Done
    );
}

#[test]
fn qr_started_shows_the_code_and_scans_need_confirming() {
    let bytes = vec![1, 2, 3];
    assert_eq!(
        mapping::qr_state(&QrVerificationState::Started, Some(bytes.clone())),
        VerificationState::ShowingQr(bytes)
    );
    // No bytes to show: the flow is running, there is nothing to display.
    assert_eq!(
        mapping::qr_state(&QrVerificationState::Started, None),
        VerificationState::Waiting
    );
    assert_eq!(
        mapping::qr_state(&QrVerificationState::Scanned, None),
        VerificationState::QrScanned
    );
    assert_eq!(
        mapping::qr_state(&QrVerificationState::Reciprocated, None),
        VerificationState::QrScanned
    );
    assert_eq!(
        mapping::qr_state(&QrVerificationState::Confirmed, None),
        VerificationState::Confirmed
    );
}

#[test]
fn seven_emoji_become_symbol_description_pairs() {
    let emoji = |symbol, description| Emoji {
        symbol,
        description,
    };
    let seven = [
        emoji("🐶", "Dog"),
        emoji("🐱", "Cat"),
        emoji("🦁", "Lion"),
        emoji("🐎", "Horse"),
        emoji("🦄", "Unicorn"),
        emoji("🐷", "Pig"),
        emoji("🐘", "Elephant"),
    ];
    let pairs = mapping::emoji_pairs(&seven);
    assert_eq!(pairs.len(), 7);
    assert_eq!(pairs.first(), Some(&("🐶".to_owned(), "Dog".to_owned())));
    assert_eq!(
        pairs.last(),
        Some(&("🐘".to_owned(), "Elephant".to_owned()))
    );
}

#[test]
fn only_finished_states_are_terminal() {
    assert!(VerificationState::Done.is_terminal());
    assert!(
        VerificationState::Cancelled {
            reason: "x".into(),
            by_us: true
        }
        .is_terminal()
    );
    assert!(!VerificationState::Requested.is_terminal());
    assert!(!VerificationState::Confirmed.is_terminal());
    assert!(!VerificationState::ShowingQr(Vec::new()).is_terminal());
}

#[tokio::test]
async fn requesting_an_unknown_device_names_it() {
    let server = MatrixMockServer::new().await;
    let client = server.client_builder().build().await;
    let err = VerificationHandle::request_device(
        &client,
        &CorrelationId::new(),
        "@nobody:example.org",
        "NODEVICE",
    )
    .await
    .expect_err("no such device");
    assert!(
        matches!(&err, VerificationError::UnknownTarget { target } if target.contains("NODEVICE")),
        "got {err:?}"
    );
}

#[tokio::test]
async fn request_then_cancel_reports_requested_then_cancelled() {
    let server = MatrixMockServer::new().await;
    server.mock_crypto_endpoints_preset().await;
    let (alice, _bob) = server.set_up_alice_and_bob_for_encryption().await;
    server
        .mock_send_to_device()
        .expect_any_access_token()
        .ok()
        .mount()
        .await;

    let handle = VerificationHandle::request_device(
        &alice,
        &CorrelationId::new(),
        "@bob:example.org",
        "B0B0B0B0B",
    )
    .await
    .expect("request");
    let mut states = handle.states();
    assert_eq!(states.next().await, Some(VerificationState::Requested));

    handle.cancel().await.expect("cancel");
    let cancelled = tokio::time::timeout(Duration::from_secs(20), states.next())
        .await
        .expect("a cancelled state arrives");
    assert!(
        matches!(
            &cancelled,
            Some(VerificationState::Cancelled { by_us: true, .. })
        ),
        "got {cancelled:?}"
    );
    assert_eq!(
        states.next().await,
        None,
        "the stream ends after a terminal state"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_direct_message_with_one_other_user_names_that_user() {
    use matrix_sdk::ruma::{room_id, user_id};
    use matrix_sdk_test::event_factory::EventFactory;

    let server = MatrixMockServer::new().await;
    let client = server.client_builder().build().await;
    let dm = room_id!("!dm:example.org");
    let plain = room_id!("!plain:example.org");
    server.sync_joined_room(&client, dm).await;
    server.sync_joined_room(&client, plain).await;
    server
        .mock_sync()
        .ok_and_run(&client, |builder| {
            builder.add_global_account_data(
                EventFactory::new()
                    .direct()
                    .add_user(user_id!("@friend:example.org"), dm),
            );
        })
        .await;

    let target = elementium_client::direct_target(&client, dm.as_str()).expect("direct");

    assert_eq!(target, "@friend:example.org");
    assert!(matches!(
        elementium_client::direct_target(&client, plain.as_str()),
        Err(VerificationError::NotDirect { .. })
    ));
}
