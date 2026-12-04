//! The spaces rail and the People list, headless, against the client fake: which rooms each
//! rail entry shows, its unread badge and heading, and that the keyboard walks the rail and
//! the filtered list.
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
use elementium_app::client_bridge::{ClientHandle, RoomsState, SignInRequested};
use elementium_app::client_port::{FakePort, Password, PasswordSignIn};
use elementium_app::runtime::RuntimePlugin;
use elementium_app::ui::ChatLogicPlugin;
use elementium_app::ui::room_list::rail::{
    RailEntry, RailSelection, rail_entries, rail_moved, rail_title, rail_unread, visible_rooms,
};
use elementium_app::ui::room_list::{RoomNav, RoomSelection};
use elementium_client::fake::FakeClient;
use elementium_client::{Membership, RoomKind, RoomSummary, UnreadCounts};

const USER: &str = "@tester1:example.org";
const PASSWORD: &str = "correct horse battery staple";

fn summary(id: &str, name: &str, kind: RoomKind, unread: u64, highlights: u64) -> RoomSummary {
    RoomSummary {
        call: Vec::new(),
        avatar: None,
        room_id: id.to_owned(),
        display_name: name.to_owned(),
        encrypted: true,
        unread: UnreadCounts {
            messages: 0,
            notifications: unread,
            highlights,
        },
        membership: Membership::Joined,
        kind,
    }
}

fn space(id: &str, name: &str, children: &[&str]) -> RoomSummary {
    let children = children.iter().map(|c| (*c).to_owned()).collect();
    summary(id, name, RoomKind::Space { children }, 0, 0)
}

/// A workspace space holding a team room and a subspace with a design room; a lone room in
/// no space; and two direct messages.
fn rooms() -> Vec<RoomSummary> {
    vec![
        summary("!lone", "Lone", RoomKind::Room, 1, 0),
        space("!work", "Work", &["!team", "!sub"]),
        summary("!team", "Team", RoomKind::Room, 2, 1),
        space("!sub", "Design space", &["!design", "!work"]),
        summary("!design", "Design", RoomKind::Room, 4, 0),
        summary("!ana", "Ana", RoomKind::Direct, 3, 3),
        summary("!bo", "Bo", RoomKind::Direct, 0, 0),
    ]
}

fn ids(rooms: Vec<&RoomSummary>) -> Vec<&str> {
    rooms.into_iter().map(|r| r.room_id.as_str()).collect()
}

#[test]
fn the_rail_lists_people_home_then_top_level_spaces() {
    let rooms = rooms();
    // "!sub" is a child of "!work", so it has no entry of its own, even though the two
    // spaces name each other.
    assert_eq!(
        rail_entries(&rooms),
        [
            RailEntry::People,
            RailEntry::Home,
            RailEntry::Space("!work".to_owned())
        ]
    );
}

#[test]
fn people_shows_only_direct_messages() {
    let rooms = rooms();
    assert_eq!(
        ids(visible_rooms(&rooms, &RailEntry::People)),
        ["!ana", "!bo"]
    );
}

#[test]
fn home_shows_rooms_in_no_space_and_no_direct_messages() {
    let rooms = rooms();
    assert_eq!(ids(visible_rooms(&rooms, &RailEntry::Home)), ["!lone"]);
}

#[test]
fn a_space_shows_its_rooms_and_its_subspaces_rooms_but_no_spaces() {
    let rooms = rooms();
    let work = RailEntry::Space("!work".to_owned());
    assert_eq!(ids(visible_rooms(&rooms, &work)), ["!team", "!design"]);
}

#[test]
fn a_space_with_a_child_not_joined_shows_only_what_is_joined() {
    let rooms = vec![space("!s", "S", &["!unknown"])];
    let entry = RailEntry::Space("!s".to_owned());
    assert!(visible_rooms(&rooms, &entry).is_empty());
}

#[test]
fn the_badge_sums_the_unread_rooms_of_an_entry() {
    let rooms = rooms();
    let work = rail_unread(&rooms, &RailEntry::Space("!work".to_owned()));
    assert_eq!((work.notifications, work.highlights), (6, 1));
    let people = rail_unread(&rooms, &RailEntry::People);
    assert_eq!((people.notifications, people.highlights), (3, 3));
}

#[test]
fn the_heading_names_the_entry() {
    let rooms = rooms();
    assert_eq!(rail_title(&rooms, &RailEntry::People), "People");
    assert_eq!(rail_title(&rooms, &RailEntry::Home), "Home");
    assert_eq!(
        rail_title(&rooms, &RailEntry::Space("!work".to_owned())),
        "Work"
    );
}

#[test]
fn the_rail_moves_one_step_and_stops_at_the_ends() {
    let entries = rail_entries(&rooms());
    let work = RailEntry::Space("!work".to_owned());
    assert_eq!(rail_moved(&entries, &RailEntry::Home, true), work);
    assert_eq!(rail_moved(&entries, &work, true), work);
    assert_eq!(
        rail_moved(&entries, &RailEntry::Home, false),
        RailEntry::People
    );
    assert_eq!(
        rail_moved(&entries, &RailEntry::People, false),
        RailEntry::People
    );
    let gone = RailEntry::Space("!gone".to_owned());
    assert_eq!(rail_moved(&entries, &gone, true), RailEntry::Home);
}

// The app: the rail selection drives what the keyboard walks.

fn fake() -> FakeClient {
    rooms().into_iter().fold(
        FakeClient::new().with_account(USER, PASSWORD),
        |fake, room| fake.with_room(room, vec![]),
    )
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

fn signed_in_app() -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, RuntimePlugin, ChatLogicPlugin))
        .insert_resource(ClientHandle::new(Arc::new(FakePort::new(fake()))));
    app.world_mut()
        .write_message(SignInRequested(PasswordSignIn {
            homeserver: "https://example.org".to_owned(),
            username: USER.to_owned(),
            password: Password::new(PASSWORD.to_owned()),
        }));
    assert!(run_until(&mut app, |w| w.resource::<RoomsState>().loaded));
    app
}

fn send(app: &mut App, nav: RoomNav) -> Option<String> {
    app.world_mut().write_message(nav);
    app.update();
    app.world().resource::<RoomSelection>().room_id.clone()
}

#[test]
fn the_list_starts_on_home_and_walks_only_its_rooms() {
    let mut app = signed_in_app();
    assert_eq!(
        app.world().resource::<RailSelection>().entry,
        RailEntry::Home
    );
    assert_eq!(send(&mut app, RoomNav::Down).as_deref(), Some("!lone"));
    assert_eq!(send(&mut app, RoomNav::Down).as_deref(), Some("!lone"));
}

#[test]
fn switching_the_rail_walks_the_new_entry_and_drops_a_selection_outside_it() {
    let mut app = signed_in_app();
    send(&mut app, RoomNav::Down);

    // Home -> People: "!lone" is not a DM, so the selection goes.
    assert_eq!(send(&mut app, RoomNav::RailUp), None);
    assert_eq!(
        app.world().resource::<RailSelection>().entry,
        RailEntry::People
    );
    assert_eq!(send(&mut app, RoomNav::Last).as_deref(), Some("!bo"));

    // People -> Home -> Work.
    send(&mut app, RoomNav::RailDown);
    send(&mut app, RoomNav::RailDown);
    assert_eq!(
        app.world().resource::<RailSelection>().entry,
        RailEntry::Space("!work".to_owned())
    );
    assert_eq!(send(&mut app, RoomNav::Down).as_deref(), Some("!team"));
    assert_eq!(send(&mut app, RoomNav::Down).as_deref(), Some("!design"));
}

#[test]
fn a_space_that_left_the_rail_falls_back_to_home() {
    let mut app = signed_in_app();
    app.world_mut().resource_mut::<RailSelection>().entry = RailEntry::Space("!gone".to_owned());
    app.update();
    assert_eq!(
        app.world().resource::<RailSelection>().entry,
        RailEntry::Home
    );
}

#[test]
fn ctrl_arrows_move_the_rail_and_plain_arrows_move_the_list() {
    let mut app = signed_in_app();
    app.init_resource::<ButtonInput<KeyCode>>();
    let press = |app: &mut App, keys: &[KeyCode]| {
        let mut input = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        for key in keys {
            input.press(*key);
        }
        app.update();
        let mut input = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        input.release_all();
        input.clear();
    };

    press(&mut app, &[KeyCode::ControlLeft, KeyCode::ArrowUp]);
    assert_eq!(
        app.world().resource::<RailSelection>().entry,
        RailEntry::People
    );
    assert_eq!(app.world().resource::<RoomSelection>().room_id, None);

    press(&mut app, &[KeyCode::ArrowDown]);
    assert_eq!(
        app.world().resource::<RailSelection>().entry,
        RailEntry::People
    );
    assert_eq!(
        app.world().resource::<RoomSelection>().room_id.as_deref(),
        Some("!ana")
    );
}
