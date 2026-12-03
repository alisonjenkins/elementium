//! A room asked for twice while it opens: the port keeps the later open and reports the
//! earlier one as superseded. The bridge must wait for the later one instead of calling the
//! room open (or failed) on the earlier answer.
#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::arithmetic_side_effects, clippy::expect_used)]

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bevy::prelude::*;
use elementium_app::client_bridge::{
    ClientBridgePlugin, ClientHandle, OpenRoomRequested, RoomOpenState,
};
use elementium_app::client_port::{
    AccountInfo, ClientPort, ClientPortError, OpenedRoom, PasswordSignIn, SsoSignIn,
    TimelineUpdate, VerificationCommand, VerificationUpdate,
};
use elementium_app::runtime::RuntimePlugin;
use elementium_client::{EncryptionStatus, ListDiff, RecoveryKey, RoomSummary};
use elementium_platform::BoxFuture;
use tokio::sync::oneshot;

const ROOM: &str = "!a:example.org";

type Opened = Result<OpenedRoom, ClientPortError>;

/// A port whose `open_room` answers when the test says so. Nothing else is used.
#[derive(Default)]
struct HeldOpens {
    answers: Mutex<VecDeque<oneshot::Sender<Opened>>>,
}

impl HeldOpens {
    /// Answer the oldest open that has no answer yet.
    fn answer_oldest(&self, result: Opened) {
        let sender = self
            .answers
            .lock()
            .expect("lock")
            .pop_front()
            .expect("an open waiting for its answer");
        sender.send(result).expect("the bridge still waits");
    }

    fn waiting(&self) -> usize {
        self.answers.lock().expect("lock").len()
    }
}

fn unused<T: Send + 'static>() -> BoxFuture<'static, Result<T, ClientPortError>> {
    Box::pin(async { Err(ClientPortError::NotSignedIn) })
}

impl ClientPort for HeldOpens {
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

    fn open_room(&self, _room_id: String) -> BoxFuture<'static, Opened> {
        let (sender, receiver) = oneshot::channel();
        self.answers.lock().expect("lock").push_back(sender);
        Box::pin(async move { receiver.await.expect("the test answers every open") })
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

fn ask_for_room(app: &mut App, port: &HeldOpens, opens_so_far: usize) {
    app.world_mut().write_message(OpenRoomRequested {
        room_id: ROOM.to_owned(),
    });
    assert!(
        run_until(app, |_| port.waiting() == opens_so_far + 1),
        "the bridge asked the port for the room"
    );
}

#[test]
fn a_superseded_open_leaves_the_room_opening_until_the_later_open_answers() {
    let port = Arc::new(HeldOpens::default());
    let handle: Arc<dyn ClientPort + Send + Sync> = port.clone();
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, RuntimePlugin, ClientBridgePlugin))
        .insert_resource(ClientHandle::new(handle));
    ask_for_room(&mut app, &port, 0);
    ask_for_room(&mut app, &port, 1);

    // The earlier open finishes; the port dropped it for the later one.
    port.answer_oldest(Err(ClientPortError::Superseded));
    for _ in 0..50 {
        app.update();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        matches!(
            app.world().resource::<RoomOpenState>(),
            RoomOpenState::Opening { room_id } if room_id == ROOM
        ),
        "still opening, not {:?}",
        app.world().resource::<RoomOpenState>()
    );

    port.answer_oldest(Ok(OpenedRoom {
        room_id: ROOM.to_owned(),
    }));
    assert!(
        run_until(&mut app, |world| matches!(
            world.resource::<RoomOpenState>(),
            RoomOpenState::Open(opened) if opened.room_id == ROOM
        )),
        "the later open opens the room, not {:?}",
        app.world().resource::<RoomOpenState>()
    );
}
