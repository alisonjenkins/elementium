//! Two clients verifying each other over the SDK's mock homeserver.
//!
//! The mock homeserver does not route to-device messages, so the test does: it reads what each
//! client sent to `/sendToDevice` and feeds it to the recipient's next sync.

// The workspace's `expect_used` and `panic` bans are aimed at the shipping paths, not at assertions.
#![allow(clippy::expect_used, clippy::panic)]

use std::time::Duration;

use elementium_client::verification::{
    IncomingRequests, VerificationHandle, VerificationState, incoming_requests,
};
use elementium_client::{CorrelationId, VerificationError};
use futures_util::StreamExt;
use matrix_sdk::Client;
use matrix_sdk::config::SyncSettings;
use matrix_sdk::test_utils::mocks::MatrixMockServer;
use matrix_sdk_test::SyncResponseBuilder;
use serde_json::{Value, json};
use wiremock::ResponseTemplate;

const ALICE: &str = "@alice:example.org";
const BOB: &str = "@bob:example.org";
const BOB_DEVICE: &str = "B0B0B0B0B";
const WAIT: Duration = Duration::from_secs(20);

struct Pair {
    server: MatrixMockServer,
    alice: Client,
    bob: Client,
    /// How many of the server's received requests have been routed already.
    routed: usize,
    /// Syncs made by `route`, to give each response its own token.
    syncs: usize,
    bob_incoming: IncomingRequests,
}

impl Pair {
    async fn new() -> Self {
        let server = MatrixMockServer::new().await;
        server.mock_crypto_endpoints_preset().await;
        let (alice, bob) = server.set_up_alice_and_bob_for_encryption().await;
        server
            .mock_send_to_device()
            .expect_any_access_token()
            .ok()
            .mount()
            .await;
        // Bob has only been told to track alice; this sync is what fetches her device keys, which
        // he needs before he will take part in a key exchange with her.
        server.mock_sync().ok_and_run(&bob, |_| {}).await;
        let bob_incoming = incoming_requests(&bob, &CorrelationId::new());
        let routed = server
            .server()
            .received_requests()
            .await
            .expect("request recording is on")
            .len();
        Self {
            server,
            alice,
            bob,
            routed,
            syncs: 0,
            bob_incoming,
        }
    }

    /// Delivers every to-device message sent since the last call, by syncing its recipient.
    /// Returns whether there was anything to deliver.
    async fn route(&mut self) -> bool {
        let requests = self
            .server
            .server()
            .received_requests()
            .await
            .expect("request recording is on");
        let fresh = requests.get(self.routed..).unwrap_or_default();
        self.routed = requests.len();
        let (mut to_alice, mut to_bob) = (Vec::new(), Vec::new());
        for request in fresh {
            let path = request.url.path();
            let Some((_, rest)) = path.split_once("/sendToDevice/") else {
                continue;
            };
            let event_type = rest.split('/').next().expect("event type").to_owned();
            let body: Value = serde_json::from_slice(&request.body).expect("json body");
            let messages = body.get("messages").and_then(Value::as_object);
            for (user, devices) in messages.expect("messages") {
                for content in devices.as_object().expect("devices").values() {
                    // Two parties: whoever it is not addressed to sent it.
                    let (sender, inbox) = if user == ALICE {
                        (BOB, &mut to_alice)
                    } else {
                        (ALICE, &mut to_bob)
                    };
                    inbox.push(json!({
                        "type": event_type,
                        "sender": sender,
                        "content": content,
                    }));
                }
            }
        }
        let delivered = !to_alice.is_empty() || !to_bob.is_empty();
        for (client, events) in [(&self.alice, to_alice), (&self.bob, to_bob)] {
            // The server's own sync builder keeps every to-device event it was given and sends
            // them all again on the next sync, which would restart the flow each time. A
            // builder per sync delivers each event once. An empty sync still sends whatever the
            // client has queued.
            let mut builder = SyncResponseBuilder::new();
            for event in events {
                builder.add_to_device_event(event);
            }
            let mut response = builder.build_json_sync_response();
            self.syncs = self.syncs.saturating_add(1);
            if let Some(object) = response.as_object_mut() {
                object.insert(
                    "next_batch".into(),
                    json!(format!("verification_flow_{}", self.syncs)),
                );
            }
            let _scope = self
                .server
                .mock_sync()
                .respond_with(ResponseTemplate::new(200).set_body_json(response))
                .mount_as_scoped()
                .await;
            client
                .sync_once(SyncSettings::default())
                .await
                .expect("sync");
        }
        delivered
    }

    /// Routes until the clients have nothing more to say to each other.
    async fn settle(&mut self) {
        // A recipient answers from its sync's outgoing-request step, which can land just after
        // the sync returns, so only two quiet rounds in a row count as settled.
        let mut quiet = 0_u8;
        for _ in 0..40 {
            if self.route().await {
                quiet = 0;
            } else {
                quiet = quiet.saturating_add(1);
                if quiet == 2 {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the clients never stopped messaging each other");
    }

    /// Alice asks bob's device; bob picks the request up.
    async fn alice_requests_bob(&mut self) -> (VerificationHandle, VerificationHandle) {
        let alice =
            VerificationHandle::request_device(&self.alice, &CorrelationId::new(), BOB, BOB_DEVICE)
                .await
                .expect("request");
        self.settle().await;
        let bob = tokio::time::timeout(WAIT, self.bob_incoming.recv())
            .await
            .expect("bob is told within the timeout")
            .expect("bob's listener is alive");
        (alice, bob)
    }

    /// Alice asks, bob accepts, and both are ready.
    async fn ready(&mut self) -> (VerificationHandle, VerificationHandle) {
        let (alice, bob) = self.alice_requests_bob().await;
        bob.accept().await.expect("bob accepts");
        self.settle().await;
        (alice, bob)
    }
}

/// Where the flow is now.
async fn now(handle: &VerificationHandle) -> VerificationState {
    tokio::time::timeout(WAIT, handle.states().next())
        .await
        .expect("a state within the timeout")
        .expect("a state")
}

#[tokio::test]
async fn a_request_knows_who_started_it_and_who_it_is_with() {
    let mut pair = Pair::new().await;
    let (alice, bob) = pair.alice_requests_bob().await;

    assert!(alice.we_started());
    assert_eq!(alice.other_user_id(), BOB);
    assert!(!alice.is_self_verification());

    assert!(!bob.we_started());
    assert_eq!(bob.other_user_id(), ALICE);
    assert!(!bob.is_self_verification());
    assert_eq!(now(&bob).await, VerificationState::Requested);
}

#[tokio::test]
async fn verifying_another_device_of_our_own_is_self_verification() {
    let pair = Pair::new().await;
    let _second = pair
        .server
        .set_up_new_device_for_encryption(&pair.alice, "4L1C3_TWO".into(), vec![&pair.bob])
        .await;

    let handle =
        VerificationHandle::request_device(&pair.alice, &CorrelationId::new(), ALICE, "4L1C3_TWO")
            .await
            .expect("request");

    assert!(handle.is_self_verification());
    assert_eq!(handle.other_user_id(), ALICE);
}

#[tokio::test]
async fn accepting_a_request_makes_both_sides_ready() {
    let mut pair = Pair::new().await;
    let (alice, bob) = pair.alice_requests_bob().await;

    bob.accept().await.expect("accept");
    assert!(
        matches!(now(&bob).await, VerificationState::Ready { sas: true, .. }),
        "bob is ready as soon as he accepts"
    );

    pair.settle().await;
    assert!(
        matches!(
            now(&alice).await,
            VerificationState::Ready { sas: true, .. }
        ),
        "alice hears about it"
    );
}

#[tokio::test]
async fn accepting_a_request_that_is_not_ours_to_accept_is_refused() {
    let mut pair = Pair::new().await;
    let (alice, _bob) = pair.alice_requests_bob().await;
    let err = alice.accept().await.expect_err("alice started it");
    assert!(
        matches!(
            err,
            VerificationError::WrongState {
                action: "accept",
                ..
            }
        ),
        "got {err:?}"
    );
}

#[tokio::test]
async fn emoji_verification_runs_to_done_on_both_sides() {
    let mut pair = Pair::new().await;
    let (alice, bob) = pair.ready().await;

    alice.start_sas().await.expect("start sas");
    assert_eq!(
        now(&alice).await,
        VerificationState::Waiting,
        "starting emoji moves alice off the method picker"
    );
    pair.settle().await;

    bob.accept().await.expect("bob accepts the emoji");
    pair.settle().await;

    let (alice_sees, bob_sees) = (now(&alice).await, now(&bob).await);
    assert!(
        matches!(&alice_sees, VerificationState::ShowingEmoji(e) if e.len() == 7),
        "got {alice_sees:?}"
    );
    assert_eq!(alice_sees, bob_sees, "both sides compare the same emoji");

    alice.confirm().await.expect("alice confirms");
    assert_eq!(now(&alice).await, VerificationState::Confirmed);
    bob.confirm().await.expect("bob confirms");
    pair.settle().await;

    assert_eq!(now(&alice).await, VerificationState::Done);
    assert_eq!(now(&bob).await, VerificationState::Done);
}

#[tokio::test]
async fn mismatching_emoji_cancels_the_flow_for_us() {
    let mut pair = Pair::new().await;
    let (alice, bob) = pair.ready().await;
    alice.start_sas().await.expect("start sas");
    pair.settle().await;
    bob.accept().await.expect("bob accepts the emoji");
    pair.settle().await;
    let before = now(&alice).await;
    assert!(
        matches!(before, VerificationState::ShowingEmoji(_)),
        "got {before:?}"
    );

    alice.mismatch().await.expect("mismatch");

    let after = now(&alice).await;
    assert!(
        matches!(after, VerificationState::Cancelled { by_us: true, .. }),
        "got {after:?}"
    );
    pair.settle().await;
    let told = now(&bob).await;
    assert!(
        matches!(told, VerificationState::Cancelled { by_us: false, .. }),
        "got {told:?}"
    );
}

#[tokio::test]
async fn confirming_or_rejecting_before_a_method_is_chosen_is_refused() {
    let mut pair = Pair::new().await;
    let (alice, _bob) = pair.ready().await;

    let confirm = alice.confirm().await.expect_err("nothing to confirm yet");
    assert!(
        matches!(
            confirm,
            VerificationError::WrongState {
                action: "confirm",
                state: "ready"
            }
        ),
        "got {confirm:?}"
    );
    let mismatch = alice.mismatch().await.expect_err("nothing to reject yet");
    assert!(
        matches!(
            mismatch,
            VerificationError::WrongState {
                action: "mismatch",
                state: "ready"
            }
        ),
        "got {mismatch:?}"
    );
}

// The mock homeserver has no cross-signing, so no QR code can be shown or scanned here: the
// SDK answers "unsupported" and the full QR exchange cannot run against it.
#[tokio::test]
async fn showing_a_qr_code_is_unsupported_without_cross_signing() {
    let mut pair = Pair::new().await;
    let (alice, _bob) = pair.ready().await;

    let shown = alice.show_qr().await.expect_err("no identity to prove");
    assert!(
        matches!(shown, VerificationError::Unsupported { .. }),
        "got {shown:?}"
    );
}

#[tokio::test]
async fn scanning_something_that_is_not_a_qr_code_is_refused() {
    let mut pair = Pair::new().await;
    let (alice, _bob) = pair.ready().await;

    let err = alice
        .scan_qr(b"not a verification code")
        .await
        .expect_err("garbage");
    assert!(
        matches!(err, VerificationError::InvalidQr { .. }),
        "got {err:?}"
    );
}
