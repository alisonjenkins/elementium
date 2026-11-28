//! Room invites, headless, against the client fake: an invited room shows the invite instead
//! of a timeline, and accepting or declining it works from the keyboard.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used
)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use bevy::prelude::*;
use elementium_app::client_bridge::{
    AnswerInviteRequested, ClientHandle, InviteFlow, OpenRoomRequested, RoomOpenState, RoomsState,
    SignInRequested,
};
use elementium_app::client_port::{FakePort, Password, PasswordSignIn};
use elementium_app::runtime::RuntimePlugin;
use elementium_app::ui::ChatLogicPlugin;
use elementium_app::ui::focus::{FocusStop, UiFocus};
use elementium_app::ui::timeline::TimelineView;
use elementium_client::fake::{FakeClient, Operation};
use elementium_client::{Membership, RoomKind, RoomSummary, UnreadCounts};

const USER: &str = "@tester1:example.org";
const PASSWORD: &str = "correct horse battery staple";
const INVITE: &str = "!invite:example.org";
const JOINED: &str = "!joined:example.org";

fn room(id: &str, name: &str, membership: Membership) -> RoomSummary {
    RoomSummary {
        call: Vec::new(),
        avatar: None,
        room_id: id.to_owned(),
        display_name: name.to_owned(),
        encrypted: true,
        unread: UnreadCounts::default(),
        membership,
        kind: RoomKind::Room,
    }
}

fn fake() -> FakeClient {
    FakeClient::new()
        .with_account(USER, PASSWORD)
        .with_room(room(JOINED, "General", Membership::Joined), vec![])
        .with_room(room(INVITE, "Book club", Membership::Invited), vec![])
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

fn signed_in_app(client: &FakeClient) -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, RuntimePlugin, ChatLogicPlugin))
        .insert_resource(ClientHandle::new(Arc::new(FakePort::new(client.clone()))))
        .init_resource::<ButtonInput<KeyCode>>();
    app.world_mut()
        .write_message(SignInRequested(PasswordSignIn {
            homeserver: "https://example.org".to_owned(),
            username: USER.to_owned(),
            password: Password::new(PASSWORD.to_owned()),
        }));
    assert!(run_until(&mut app, |w| w.resource::<RoomsState>().loaded));
    app
}

fn tap(app: &mut App, keys: &[KeyCode]) {
    {
        let mut input = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        for key in keys {
            input.press(*key);
        }
    }
    app.update();
    let mut input = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
    for key in keys {
        input.release(*key);
    }
    input.clear();
}

fn open_invite(app: &mut App) {
    app.world_mut().write_message(OpenRoomRequested {
        room_id: INVITE.to_owned(),
    });
    assert!(run_until(app, |w| matches!(
        w.resource::<RoomOpenState>(),
        RoomOpenState::Invited { room_id } if room_id == INVITE
    )));
    app.update();
}

fn membership(app: &App, room_id: &str) -> Option<Membership> {
    app.world()
        .resource::<RoomsState>()
        .rooms
        .iter()
        .find(|room| room.room_id == room_id)
        .map(|room| room.membership)
}

#[test]
fn an_invited_room_shows_the_invite_instead_of_a_timeline() {
    let client = fake();
    // Opening the timeline of a room not joined yet would fail; it must not be tried.
    client.fail_always(Operation::OpenTimeline, "not joined");
    let mut app = signed_in_app(&client);

    open_invite(&mut app);

    let view = app.world().resource::<TimelineView>();
    assert!(view.invite);
    assert_eq!(view.title, "Book club");
    assert!(view.rows.is_empty());
    assert_eq!(
        view.notice.as_deref(),
        Some("You are invited to join this room.")
    );
}

#[test]
fn accepting_joins_and_opens_the_room() {
    let client = fake();
    let mut app = signed_in_app(&client);
    open_invite(&mut app);

    app.world_mut().write_message(AnswerInviteRequested {
        room_id: INVITE.to_owned(),
        accept: true,
    });

    assert!(run_until(&mut app, |w| matches!(
        w.resource::<RoomOpenState>(),
        RoomOpenState::Open(room) if room.room_id == INVITE
    )));
    assert_eq!(membership(&app, INVITE), Some(Membership::Joined));
    assert!(!app.world().resource::<InviteFlow>().busy);
    app.update();
    assert!(!app.world().resource::<TimelineView>().invite);
}

#[test]
fn declining_drops_the_room_and_closes_it() {
    let client = fake();
    let mut app = signed_in_app(&client);
    open_invite(&mut app);

    app.world_mut().write_message(AnswerInviteRequested {
        room_id: INVITE.to_owned(),
        accept: false,
    });

    assert!(run_until(&mut app, |w| matches!(
        w.resource::<RoomOpenState>(),
        RoomOpenState::Idle
    )));
    assert!(run_until(&mut app, |w| {
        !w.resource::<RoomsState>()
            .rooms
            .iter()
            .any(|room| room.room_id == INVITE)
    }));
}

#[test]
fn a_refused_answer_keeps_the_invite_and_says_why() {
    let client = fake();
    client.fail_next(Operation::AcceptInvite, "secret-internal-detail");
    let mut app = signed_in_app(&client);
    open_invite(&mut app);

    app.world_mut().write_message(AnswerInviteRequested {
        room_id: INVITE.to_owned(),
        accept: true,
    });

    assert!(run_until(&mut app, |w| w
        .resource::<InviteFlow>()
        .error
        .is_some()));
    assert!(matches!(
        app.world().resource::<RoomOpenState>(),
        RoomOpenState::Invited { .. }
    ));
    assert_eq!(membership(&app, INVITE), Some(Membership::Invited));
    let error = app.world().resource::<InviteFlow>().error.as_ref().unwrap();
    assert!(!error.to_string().contains("secret-internal-detail"));
}

#[test]
fn tab_reaches_accept_and_decline_and_enter_answers() {
    let client = fake();
    let mut app = signed_in_app(&client);
    open_invite(&mut app);

    tap(&mut app, &[KeyCode::Tab]);
    assert_eq!(
        app.world().resource::<UiFocus>().stop,
        FocusStop::InviteAccept
    );
    tap(&mut app, &[KeyCode::Tab]);
    assert_eq!(
        app.world().resource::<UiFocus>().stop,
        FocusStop::InviteDecline
    );

    tap(&mut app, &[KeyCode::Enter]);

    assert!(run_until(&mut app, |w| matches!(
        w.resource::<RoomOpenState>(),
        RoomOpenState::Idle
    )));
    assert_eq!(app.world().resource::<UiFocus>().stop, FocusStop::RoomList);
}

#[test]
fn enter_on_accept_joins() {
    let client = fake();
    let mut app = signed_in_app(&client);
    open_invite(&mut app);

    tap(&mut app, &[KeyCode::Tab]);
    tap(&mut app, &[KeyCode::Enter]);

    assert!(run_until(&mut app, |w| matches!(
        w.resource::<RoomOpenState>(),
        RoomOpenState::Open(room) if room.room_id == INVITE
    )));
}

#[test]
fn a_joined_room_opens_as_before() {
    let client = fake();
    let mut app = signed_in_app(&client);

    app.world_mut().write_message(OpenRoomRequested {
        room_id: JOINED.to_owned(),
    });

    assert!(run_until(&mut app, |w| matches!(
        w.resource::<RoomOpenState>(),
        RoomOpenState::Open(room) if room.room_id == JOINED
    )));
}
