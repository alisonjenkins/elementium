#![recursion_limit = "256"]
#![allow(
    clippy::panic,
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing
)]
//! The `ToDevicePort` adapter and the call key feed over the signed-in client: a message is
//! Olm-encrypted to one device and arrives decrypted at the other client; nothing readable is
//! sent; a plaintext event or an unknown device is never trusted or served.

use std::sync::{Arc, Mutex};

use elementium_client::{CallAccount, CallKeyInbox, ClientToDevice};
use elementium_matrixrtc::keys::EVENT_TYPE;
use elementium_matrixrtc::to_device::{ToDeviceMessage, ToDevicePort};
use futures_util::StreamExt as _;
use matrix_sdk::test_utils::mocks::MatrixMockServer;
use matrix_sdk::test_utils::mocks::encryption::PendingToDeviceMessages;
use serde_json::json;

const KEY_TEXT: &str = "DAlNV2nCv56RhJ8PxpQMcw";
const ROOM: &str = "!call:example.org";

fn message(user: &str, device: &str, event_type: &str) -> ToDeviceMessage {
    ToDeviceMessage {
        event_type: event_type.to_owned(),
        user_id: user.to_owned(),
        device_id: device.to_owned(),
        content: json!({
            "room_id": ROOM,
            "member_id": "@alice:example.org:4L1C3",
            "media_key": {"index": 2, "key": KEY_TEXT},
        }),
    }
}

#[tokio::test]
async fn a_key_is_encrypted_to_one_device_and_arrives_decrypted_from_that_sender() {
    let server = MatrixMockServer::new().await;
    server.mock_crypto_endpoints_preset().await;
    let (alice, bob) = server.set_up_alice_and_bob_for_encryption().await;
    let queue: Arc<Mutex<PendingToDeviceMessages>> = Arc::default();
    let guard = server
        .capture_put_to_device_traffic(alice.user_id().unwrap(), queue.clone())
        .await;
    let mut feed = CallKeyInbox::start(&bob).feed(ROOM);
    let port = ClientToDevice::new(alice.clone());

    port.send(message("@bob:example.org", "B0B0B0B0B", EVENT_TYPE))
        .await
        .expect("sent");

    let wire = serde_json::to_string(&*queue.lock().unwrap()).unwrap();
    assert!(wire.contains("m.room.encrypted"), "{wire}");
    assert!(!wire.contains(KEY_TEXT), "the key left in the clear");
    assert!(!wire.contains(EVENT_TYPE), "the type left in the clear");

    server
        .sync_back_pending_to_device_messages(queue.clone(), &bob)
        .await;
    drop(guard);
    let received = feed.events.next().await.expect("an event");
    assert_eq!(received.event_type, EVENT_TYPE);
    assert_eq!(received.user_id, "@alice:example.org");
    assert_eq!(received.device_id, "4L1C3");
    assert_eq!(received.content["media_key"]["key"], json!(KEY_TEXT));
    assert!(!format!("{received:?}").contains(KEY_TEXT));
}

#[tokio::test]
async fn a_device_the_client_does_not_know_is_a_failed_send_not_a_plaintext_one() {
    let server = MatrixMockServer::new().await;
    server.mock_crypto_endpoints_preset().await;
    let (alice, _bob) = server.set_up_alice_and_bob_for_encryption().await;
    let queue: Arc<Mutex<PendingToDeviceMessages>> = Arc::default();
    let _guard = server
        .capture_put_to_device_traffic(alice.user_id().unwrap(), queue.clone())
        .await;
    let port = ClientToDevice::new(alice);

    let error = port
        .send(message("@bob:example.org", "NOSUCHDEVICE", EVENT_TYPE))
        .await
        .expect_err("unknown device");

    assert!(!error.reason.contains(KEY_TEXT));
    assert!(queue.lock().unwrap().is_empty(), "nothing was sent");
}

#[tokio::test]
async fn a_bad_user_id_is_refused_without_sending() {
    let server = MatrixMockServer::new().await;
    server.mock_crypto_endpoints_preset().await;
    let (alice, _bob) = server.set_up_alice_and_bob_for_encryption().await;
    let port = ClientToDevice::new(alice);

    let error = port
        .send(message("not a user id", "DEVICE", EVENT_TYPE))
        .await
        .expect_err("invalid id");

    assert!(error.reason.contains("user id"), "{}", error.reason);
}

#[tokio::test]
async fn a_call_key_event_that_arrived_in_the_clear_is_dropped() {
    let server = MatrixMockServer::new().await;
    server.mock_crypto_endpoints_preset().await;
    let (_alice, bob) = server.set_up_alice_and_bob_for_encryption().await;
    let mut feed = CallKeyInbox::start(&bob).feed(ROOM);

    server
        .mock_sync()
        .ok_and_run(&bob, |builder| {
            builder.add_to_device_event(json!({
                "sender": "@mallory:example.org",
                "type": EVENT_TYPE,
                "content": message("@bob:example.org", "B0B0B0B0B", EVENT_TYPE).content,
            }));
        })
        .await;

    assert!(feed.events.try_recv().is_err(), "nothing was delivered");
}

#[tokio::test]
async fn events_of_other_types_are_not_delivered() {
    let server = MatrixMockServer::new().await;
    server.mock_crypto_endpoints_preset().await;
    let (alice, bob) = server.set_up_alice_and_bob_for_encryption().await;
    let queue: Arc<Mutex<PendingToDeviceMessages>> = Arc::default();
    let _guard = server
        .capture_put_to_device_traffic(alice.user_id().unwrap(), queue.clone())
        .await;
    let mut feed = CallKeyInbox::start(&bob).feed(ROOM);
    let port = ClientToDevice::new(alice);

    port.send(message("@bob:example.org", "B0B0B0B0B", "m.custom.other"))
        .await
        .expect("sent");
    server
        .sync_back_pending_to_device_messages(queue, &bob)
        .await;

    assert!(feed.events.try_recv().is_err(), "nothing was delivered");
}

#[tokio::test]
async fn call_account_carries_a_to_device_port_and_a_feed_for_its_client() {
    let server = MatrixMockServer::new().await;
    server.mock_crypto_endpoints_preset().await;
    let (alice, _bob) = server.set_up_alice_and_bob_for_encryption().await;

    let account = CallAccount::from_client(&alice, CallKeyInbox::start(&alice)).expect("signed in");

    let mut feed = account.key_feed(ROOM);
    let queue: Arc<Mutex<PendingToDeviceMessages>> = Arc::default();
    let _guard = server
        .capture_put_to_device_traffic(alice.user_id().unwrap(), queue)
        .await;
    assert!(feed.events.try_recv().is_err(), "a new feed starts empty");
    let _port: &ClientToDevice = &account.to_device;
}

#[tokio::test]
async fn a_split_feed_delivers_until_its_guard_is_dropped() {
    let server = MatrixMockServer::new().await;
    server.mock_crypto_endpoints_preset().await;
    let (alice, bob) = server.set_up_alice_and_bob_for_encryption().await;
    let queue: Arc<Mutex<PendingToDeviceMessages>> = Arc::default();
    let _guard = server
        .capture_put_to_device_traffic(alice.user_id().unwrap(), queue.clone())
        .await;
    let (mut events, handler) = CallKeyInbox::start(&bob).feed(ROOM).into_parts();
    let port = ClientToDevice::new(alice);

    port.send(message("@bob:example.org", "B0B0B0B0B", EVENT_TYPE))
        .await
        .expect("sent");
    server
        .sync_back_pending_to_device_messages(queue.clone(), &bob)
        .await;
    assert!(events.next().await.is_some(), "delivered while held");

    drop(handler);
    queue.lock().unwrap().clear();
    port.send(message("@bob:example.org", "B0B0B0B0B", EVENT_TYPE))
        .await
        .expect("sent");
    server
        .sync_back_pending_to_device_messages(queue, &bob)
        .await;
    assert!(
        events.try_recv().is_err(),
        "nothing after the guard is dropped"
    );
}

#[tokio::test]
async fn a_key_that_arrived_before_the_call_opened_reaches_the_call() {
    let server = MatrixMockServer::new().await;
    server.mock_crypto_endpoints_preset().await;
    let (alice, bob) = server.set_up_alice_and_bob_for_encryption().await;
    let queue: Arc<Mutex<PendingToDeviceMessages>> = Arc::default();
    let _guard = server
        .capture_put_to_device_traffic(alice.user_id().unwrap(), queue.clone())
        .await;
    let inbox = CallKeyInbox::start(&bob);
    let port = ClientToDevice::new(alice);

    port.send(message("@bob:example.org", "B0B0B0B0B", EVENT_TYPE))
        .await
        .expect("sent");
    server
        .sync_back_pending_to_device_messages(queue, &bob)
        .await;
    let account = CallAccount::from_client(&bob, inbox).expect("signed in");
    let mut feed = account.key_feed(ROOM);

    let received = feed
        .events
        .try_recv()
        .expect("the early key was kept for the call");
    assert_eq!(received.user_id, "@alice:example.org");
    assert_eq!(received.content["media_key"]["key"], json!(KEY_TEXT));
}

#[tokio::test]
async fn a_key_for_another_room_does_not_reach_the_call() {
    let server = MatrixMockServer::new().await;
    server.mock_crypto_endpoints_preset().await;
    let (alice, bob) = server.set_up_alice_and_bob_for_encryption().await;
    let queue: Arc<Mutex<PendingToDeviceMessages>> = Arc::default();
    let _guard = server
        .capture_put_to_device_traffic(alice.user_id().unwrap(), queue.clone())
        .await;
    let inbox = CallKeyInbox::start(&bob);
    let mut feed = inbox.feed("!other:example.org");
    let port = ClientToDevice::new(alice);

    port.send(message("@bob:example.org", "B0B0B0B0B", EVENT_TYPE))
        .await
        .expect("sent");
    server
        .sync_back_pending_to_device_messages(queue, &bob)
        .await;

    assert!(feed.events.try_recv().is_err(), "nothing was delivered");
    assert!(
        inbox.feed(ROOM).events.try_recv().is_ok(),
        "kept for its own room"
    );
}

#[tokio::test]
async fn debug_names_the_port_and_the_inbox_without_the_client() {
    let server = MatrixMockServer::new().await;
    let client = server.client_builder().build().await;

    let port = format!("{:?}", ClientToDevice::new(client.clone()));
    let inbox = format!("{:?}", CallKeyInbox::start(&client));

    let feed = CallKeyInbox::start(&client).feed(ROOM);
    let shown_feed = format!("{feed:?}");
    let (_events, guard) = feed.into_parts();

    assert_eq!(port, "ClientToDevice { .. }");
    assert_eq!(inbox, "CallKeyInbox { .. }");
    assert_eq!(shown_feed, "CallKeyFeed { .. }");
    assert_eq!(format!("{guard:?}"), "FeedGuard { .. }");
}

#[tokio::test]
async fn dropping_one_feeds_guard_stops_only_that_feed() {
    let server = MatrixMockServer::new().await;
    server.mock_crypto_endpoints_preset().await;
    let (alice, bob) = server.set_up_alice_and_bob_for_encryption().await;
    let queue: Arc<Mutex<PendingToDeviceMessages>> = Arc::default();
    let _guard = server
        .capture_put_to_device_traffic(alice.user_id().unwrap(), queue.clone())
        .await;
    let inbox = CallKeyInbox::start(&bob);
    let (mut dropped, dropped_guard) = inbox.feed(ROOM).into_parts();
    let mut kept = inbox.feed(ROOM);
    let port = ClientToDevice::new(alice);

    drop(dropped_guard);
    port.send(message("@bob:example.org", "B0B0B0B0B", EVENT_TYPE))
        .await
        .expect("sent");
    server
        .sync_back_pending_to_device_messages(queue, &bob)
        .await;

    assert!(
        kept.events.next().await.is_some(),
        "the held feed still gets it"
    );
    assert!(
        dropped.try_recv().is_err(),
        "nothing reaches a feed whose guard is dropped"
    );
}
