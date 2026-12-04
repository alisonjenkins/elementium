//! A read receipt the homeserver did not take is sent again after a wait, without waiting
//! for another event to arrive in the room.
#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::arithmetic_side_effects, clippy::expect_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use bevy::prelude::*;
use elementium_app::client_bridge::{
    AuthState, ClientHandle, ReadReceiptBridgePlugin, ReadReceiptState, TimelineState,
};
use elementium_app::client_port::{
    AccountInfo, ClientPort, ClientPortError, OpenedRoom, PasswordSignIn, SsoSignIn,
    TimelineUpdate, VerificationCommand, VerificationUpdate,
};
use elementium_app::runtime::RuntimePlugin;
use elementium_client::{
    CorrelationId, Decryption, EncryptionStatus, EventItem, EventRef, ItemBody, ItemContent,
    ListDiff, RecoveryKey, RoomSummary, Sender, TimelineItem,
};
use elementium_platform::BoxFuture;

const ROOM: &str = "!a:example.org";

/// A port whose first `mark_read` fails, as when the network drops for a moment. Nothing
/// else is used.
#[derive(Default)]
struct FailsOnce {
    mark_read_calls: AtomicUsize,
}

impl FailsOnce {
    fn calls(&self) -> usize {
        self.mark_read_calls.load(Ordering::SeqCst)
    }
}

fn unused<T: Send + 'static>() -> BoxFuture<'static, Result<T, ClientPortError>> {
    Box::pin(async { Err(ClientPortError::NotSignedIn) })
}

impl ClientPort for FailsOnce {
    fn mark_read(&self, _room_id: String) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let first = self.mark_read_calls.fetch_add(1, Ordering::SeqCst) == 0;
        Box::pin(async move {
            if first {
                Err(ClientPortError::Failed {
                    operation: "Marking the room read",
                    source: "homeserver unreachable".into(),
                })
            } else {
                Ok(())
            }
        })
    }

    fn sign_in_password(
        &self,
        _request: PasswordSignIn,
    ) -> BoxFuture<'static, Result<AccountInfo, ClientPortError>> {
        unused()
    }

    fn sign_in_sso(
        &self,
        _request: SsoSignIn,
    ) -> BoxFuture<'static, Result<AccountInfo, ClientPortError>> {
        unused()
    }

    fn restore_session(&self) -> BoxFuture<'static, Result<AccountInfo, ClientPortError>> {
        unused()
    }

    fn start_room_list(&self) -> BoxFuture<'static, Result<(), ClientPortError>> {
        unused()
    }

    fn poll_room_list(&self) -> Option<Vec<ListDiff<RoomSummary>>> {
        None
    }

    fn open_room(
        &self,
        _room_id: String,
    ) -> BoxFuture<'static, Result<OpenedRoom, ClientPortError>> {
        unused()
    }

    fn poll_timeline(&self) -> Option<TimelineUpdate> {
        None
    }

    fn send_text(
        &self,
        _room_id: String,
        _body: String,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        unused()
    }

    fn encryption_status(&self) -> BoxFuture<'static, Result<EncryptionStatus, ClientPortError>> {
        unused()
    }

    fn start_verification(&self) -> BoxFuture<'static, Result<(), ClientPortError>> {
        unused()
    }

    fn verification_command(
        &self,
        _command: VerificationCommand,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        unused()
    }

    fn poll_verification(&self) -> Option<VerificationUpdate> {
        None
    }

    fn setup_recovery(
        &self,
        _passphrase: Option<RecoveryKey>,
    ) -> BoxFuture<'static, Result<RecoveryKey, ClientPortError>> {
        unused()
    }

    fn restore_recovery(
        &self,
        _key: RecoveryKey,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        unused()
    }
}

fn message(event_id: &str) -> TimelineItem {
    TimelineItem {
        id: event_id.to_owned(),
        body: ItemBody::Event(Box::new(EventItem {
            event_ref: EventRef::Remote {
                event_id: event_id.to_owned(),
            },
            sender: Sender {
                avatar: None,
                user_id: "@alice:example.org".to_owned(),
                display_name: None,
            },
            timestamp_ms: 1,
            content: ItemContent::Text {
                body: "hello".to_owned(),
            },
            decryption: Decryption::Plain,
            send_state: None,
            thread_root: None,
            thread_replies: 0,
            in_reply_to: None,
            reactions: Vec::new(),
            edited: false,
            highlighted: false,
        })),
    }
}

fn run_until(app: &mut App, done: impl Fn(&World) -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done(app.world()) {
        if Instant::now() >= deadline {
            return false;
        }
        app.update();
        std::thread::sleep(Duration::from_millis(2));
    }
    true
}

#[test]
fn a_receipt_that_failed_is_sent_again_after_a_wait_and_then_no_more() {
    let port = Arc::new(FailsOnce::default());
    let handle: Arc<dyn ClientPort + Send + Sync> = port.clone();
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, RuntimePlugin, ReadReceiptBridgePlugin))
        .insert_resource(ClientHandle::new(handle))
        .insert_resource(AuthState::SignedIn(AccountInfo {
            user_id: "@me:example.org".to_owned(),
            session_id: CorrelationId::new(),
        }))
        .insert_resource(TimelineState {
            room_id: Some(ROOM.to_owned()),
            items: vec![message("$1")],
            ..TimelineState::default()
        });

    assert!(
        run_until(&mut app, |world| world
            .resource::<ReadReceiptState>()
            .error
            .is_some()),
        "the first receipt fails"
    );
    // The retry waits: a homeserver that is down must not be asked on every frame.
    for _ in 0..20 {
        app.update();
    }
    assert_eq!(port.calls(), 1, "no retry on the frames right after the failure");

    assert!(
        run_until(&mut app, |_| port.calls() == 2),
        "the failed receipt is sent a second time; mark_read was called {} time(s)",
        port.calls()
    );
    assert!(
        run_until(&mut app, |world| {
            let receipts = world.resource::<ReadReceiptState>();
            receipts.marked.as_deref() == Some("$1") && receipts.error.is_none()
        }),
        "the second receipt marks the event: {:?}",
        app.world().resource::<ReadReceiptState>()
    );
    for _ in 0..20 {
        app.update();
    }
    assert_eq!(port.calls(), 2, "a receipt that went through is not sent again");
}
