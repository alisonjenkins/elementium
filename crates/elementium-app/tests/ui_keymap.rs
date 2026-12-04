//! The app-wide shortcuts, headless, against the client fake: Alt+Up and Alt+Down open the room
//! above or below, Alt+Shift with them jumps to unread rooms, and Ctrl+/ shows the shortcuts
//! card, which Escape closes without the panel behind it seeing the key.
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
    ClientHandle, OpenRoomRequested, RoomOpenState, RoomsState, SignInRequested,
};
use elementium_app::client_port::{FakePort, Password, PasswordSignIn};
use elementium_app::runtime::RuntimePlugin;
use elementium_app::ui::ChatLogicPlugin;
use elementium_app::ui::focus::OpenPanels;
use elementium_app::ui::keymap::shortcuts_help::ShortcutsHelpOpen;
use elementium_client::fake::FakeClient;
use elementium_client::{Membership, RoomKind, RoomSummary, UnreadCounts};

const USER: &str = "@tester1:example.org";
const PASSWORD: &str = "correct horse battery staple";

fn room(id: &str, name: &str, unread: u64) -> RoomSummary {
    RoomSummary {
        call: Vec::new(),
        avatar: None,
        room_id: id.to_owned(),
        display_name: name.to_owned(),
        encrypted: false,
        unread: UnreadCounts {
            messages: 0,
            notifications: unread,
            highlights: 0,
        },
        membership: Membership::Joined,
        kind: RoomKind::Room,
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

fn open_room(world: &World) -> Option<String> {
    match world.resource::<RoomOpenState>() {
        RoomOpenState::Open(room) => Some(room.room_id.clone()),
        _ => None,
    }
}

/// The list order, as the fake reports it.
fn room_ids(app: &App) -> Vec<String> {
    app.world()
        .resource::<RoomsState>()
        .rooms
        .iter()
        .map(|room| room.room_id.clone())
        .collect()
}

fn signed_in(rooms: &[RoomSummary]) -> App {
    let mut client = FakeClient::new().with_account(USER, PASSWORD);
    for summary in rooms {
        client = client.with_room(summary.clone(), vec![]);
    }
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, RuntimePlugin, ChatLogicPlugin))
        .insert_resource(ClientHandle::new(Arc::new(FakePort::new(client))))
        .init_resource::<ButtonInput<KeyCode>>();
    app.world_mut()
        .write_message(SignInRequested(PasswordSignIn {
            homeserver: "https://example.org".to_owned(),
            username: USER.to_owned(),
            password: Password::new(PASSWORD.to_owned()),
        }));
    let count = rooms.len();
    assert!(run_until(&mut app, |w| w
        .resource::<RoomsState>()
        .rooms
        .len()
        == count));
    app
}

fn open(app: &mut App, room_id: &str) {
    app.world_mut().write_message(OpenRoomRequested {
        room_id: room_id.to_owned(),
    });
    assert!(run_until(app, |w| open_room(w).as_deref() == Some(room_id)));
    app.update();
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

fn three_rooms() -> App {
    signed_in(&[
        room("!a:example.org", "Alpha", 0),
        room("!b:example.org", "Bravo", 0),
        room("!c:example.org", "Charlie", 0),
    ])
}

#[test]
fn alt_down_and_alt_up_open_the_next_and_previous_rooms() {
    let mut app = three_rooms();
    let ids = room_ids(&app);
    let (first, second) = (ids[0].clone(), ids[1].clone());

    tap(&mut app, &[KeyCode::AltLeft, KeyCode::ArrowDown]);
    assert!(
        run_until(&mut app, |w| open_room(w).as_deref()
            == Some(first.as_str())),
        "with no room open, Alt+Down starts at the top"
    );
    tap(&mut app, &[KeyCode::AltLeft, KeyCode::ArrowDown]);
    assert!(run_until(&mut app, |w| open_room(w).as_deref()
        == Some(second.as_str())));
    tap(&mut app, &[KeyCode::AltLeft, KeyCode::ArrowUp]);
    assert!(run_until(&mut app, |w| open_room(w).as_deref()
        == Some(first.as_str())));
}

#[test]
fn an_arrow_without_alt_does_not_change_the_open_room() {
    let mut app = three_rooms();
    let first = room_ids(&app)[0].clone();
    open(&mut app, &first);

    tap(&mut app, &[KeyCode::ArrowDown]);
    tap(&mut app, &[KeyCode::ControlLeft, KeyCode::ArrowDown]);
    for _ in 0..5 {
        app.update();
    }

    assert_eq!(open_room(app.world()), Some(first));
}

#[test]
fn alt_shift_down_skips_to_the_next_unread_room() {
    let mut app = signed_in(&[
        room("!a:example.org", "Alpha", 0),
        room("!b:example.org", "Bravo", 0),
        room("!c:example.org", "Charlie", 3),
    ]);
    let ids = room_ids(&app);
    let unread = app
        .world()
        .resource::<RoomsState>()
        .rooms
        .iter()
        .find(|room| room.unread.notifications > 0)
        .map(|room| room.room_id.clone())
        .unwrap();
    let at = ids.iter().position(|id| *id == unread).unwrap();
    // Start at the end away from the unread room so the jump passes read rooms.
    if at > 0 {
        open(&mut app, &ids[0]);
        tap(
            &mut app,
            &[KeyCode::AltLeft, KeyCode::ShiftLeft, KeyCode::ArrowDown],
        );
    } else {
        open(&mut app, ids.last().unwrap());
        tap(
            &mut app,
            &[KeyCode::AltLeft, KeyCode::ShiftLeft, KeyCode::ArrowUp],
        );
    }

    assert!(run_until(&mut app, |w| open_room(w).as_deref()
        == Some(unread.as_str())));
}

#[test]
fn the_room_shortcuts_leave_an_open_card_alone() {
    let mut app = three_rooms();
    let first = room_ids(&app)[0].clone();
    open(&mut app, &first);
    tap(&mut app, &[KeyCode::ControlLeft, KeyCode::KeyK]);
    assert!(app.world().resource::<OpenPanels>().room_switcher);

    tap(&mut app, &[KeyCode::AltLeft, KeyCode::ArrowDown]);
    for _ in 0..5 {
        app.update();
    }

    assert_eq!(open_room(app.world()), Some(first));
}

#[test]
fn ctrl_slash_opens_the_shortcuts_card_and_escape_closes_only_it() {
    let mut app = three_rooms();
    let shown = |app: &App| app.world().resource::<ShortcutsHelpOpen>().0;

    tap(&mut app, &[KeyCode::ControlLeft, KeyCode::Slash]);
    assert!(shown(&app));
    tap(&mut app, &[KeyCode::ControlLeft, KeyCode::Slash]);
    assert!(!shown(&app), "the chord closes it again");

    tap(&mut app, &[KeyCode::ControlLeft, KeyCode::KeyK]);
    tap(&mut app, &[KeyCode::ControlLeft, KeyCode::Slash]);
    assert!(shown(&app) && app.world().resource::<OpenPanels>().room_switcher);
    tap(&mut app, &[KeyCode::Escape]);
    assert!(!shown(&app));
    assert!(
        app.world().resource::<OpenPanels>().room_switcher,
        "the card took the Escape, so the switcher behind it stays"
    );
    tap(&mut app, &[KeyCode::Escape]);
    assert!(!app.world().resource::<OpenPanels>().room_switcher);
}
