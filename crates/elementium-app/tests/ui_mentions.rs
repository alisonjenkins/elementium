//! Mention autocomplete, headless, against the client fake: `@` in the composer offers the
//! room's members, the keys pick one, and the sent message carries the mention.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::string_slice,
    clippy::unwrap_used
)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use bevy::prelude::*;
use bevy::text::EditableText;
use elementium_app::client_bridge::{
    ClientHandle, OpenRoomRequested, OutgoingState, RoomsState, SignInRequested, TimelineState,
};
use elementium_app::client_port::{FakePort, Password, PasswordSignIn};
use elementium_app::runtime::RuntimePlugin;
use elementium_app::ui::ChatLogicPlugin;
use elementium_app::ui::avatars::AvatarCache;
use elementium_app::ui::composer::{ComposerInput, SubmitComposer};
use elementium_app::ui::focus::{FocusStop, UiFocus};
use elementium_app::ui::mentions::{MentionPicker, PickMention};
use elementium_client::fake::{FakeClient, Operation};
use elementium_client::{
    Decryption, EventItem, EventRef, ItemBody, ItemContent, Membership, RoomMember, RoomSummary,
    SendState, Sender, TimelineItem, UnreadCounts,
};

const USER: &str = "@tester1:example.org";
const PASSWORD: &str = "correct horse battery staple";
const ROOM: &str = "!a:example.org";

fn room(id: &str, name: &str) -> RoomSummary {
    RoomSummary {
        call: Vec::new(),
        avatar: None,
        room_id: id.to_owned(),
        display_name: name.to_owned(),
        encrypted: true,
        unread: UnreadCounts {
            messages: 0,
            notifications: 0,
            highlights: 0,
        },
        membership: Membership::Joined,
        kind: elementium_client::RoomKind::Room,
    }
}

fn message(id: &str, body: &str) -> TimelineItem {
    TimelineItem {
        id: id.to_owned(),
        body: ItemBody::Event(Box::new(EventItem {
            event_ref: EventRef::Remote {
                event_id: format!("${id}"),
            },
            sender: Sender {
                avatar: None,
                user_id: "@alice:example.org".to_owned(),
                display_name: Some("Alice Smith".to_owned()),
            },
            timestamp_ms: 1_700_000_000_000,
            content: ItemContent::Text {
                body: body.to_owned(),
            },
            decryption: Decryption::Plain,
            send_state: Some(SendState::Sent),
            thread_root: None,
            thread_replies: 0,
            in_reply_to: None,
            reactions: Vec::new(),
            edited: false,
            highlighted: false,
        })),
    }
}

fn member(user_id: &str, name: &str) -> RoomMember {
    RoomMember {
        user_id: user_id.to_owned(),
        display_name: Some(name.to_owned()),
        avatar: None,
    }
}

fn fake() -> FakeClient {
    FakeClient::new()
        .with_account(USER, PASSWORD)
        .with_room(room(ROOM, "General"), vec![message("1", "hello")])
        .with_room(room("!b:example.org", "Releases"), vec![message("2", "hi")])
        .with_members(
            ROOM,
            vec![
                member(USER, "Tester"),
                member("@alice:example.org", "Alice Smith"),
                member("@albert:example.org", "Albert"),
                member("@bob:example.org", "Bob"),
            ],
        )
}

/// Update until `done` holds, at most five seconds, so a broken test fails instead of hanging.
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

/// Signed in with the room open, a composer holding the focus, and the port to check sends.
fn app_in_room(client: &FakeClient) -> (App, FakePort, Entity) {
    let port = FakePort::new(client.clone());
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, RuntimePlugin, ChatLogicPlugin))
        .insert_resource(ClientHandle::new(Arc::new(port.clone())))
        .init_resource::<ButtonInput<KeyCode>>();
    app.world_mut()
        .write_message(SignInRequested(PasswordSignIn {
            homeserver: "https://example.org".to_owned(),
            username: USER.to_owned(),
            password: Password::new(PASSWORD.to_owned()),
        }));
    assert!(run_until(&mut app, |w| w.resource::<RoomsState>().loaded));
    open(&mut app, ROOM);
    let composer = app
        .world_mut()
        .spawn((ComposerInput, EditableText::new("")))
        .id();
    app.world_mut().resource_mut::<UiFocus>().stop = FocusStop::Composer;
    app.update();
    (app, port, composer)
}

fn open(app: &mut App, room_id: &str) {
    app.world_mut().write_message(OpenRoomRequested {
        room_id: room_id.to_owned(),
    });
    let wanted = room_id.to_owned();
    assert!(run_until(app, move |w| {
        w.resource::<TimelineState>().room_id.as_deref() == Some(wanted.as_str())
    }));
}

fn type_text(app: &mut App, composer: Entity, text: &str) {
    let mut input = app
        .world_mut()
        .get_mut::<EditableText>(composer)
        .expect("a composer");
    input.editor_mut().set_text(text);
}

fn text_of(app: &App, composer: Entity) -> String {
    app.world()
        .get::<EditableText>(composer)
        .expect("a composer")
        .value()
        .to_string()
}

fn picker(app: &App) -> &MentionPicker {
    app.world().resource::<MentionPicker>()
}

fn shown(app: &App) -> Vec<String> {
    let picker = picker(app);
    if !picker.is_open() {
        return Vec::new();
    }
    picker.results.iter().map(|c| c.name.clone()).collect()
}

fn tap(app: &mut App, key: KeyCode) {
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(key);
    app.update();
    let mut input = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
    input.release(key);
    input.clear();
}

#[test]
fn an_at_offers_the_matching_members_without_yourself() {
    let (mut app, _, composer) = app_in_room(&fake());
    type_text(&mut app, composer, "hi @");
    assert!(run_until(&mut app, |w| w
        .resource::<MentionPicker>()
        .is_open()));
    assert_eq!(shown(&app), ["Albert", "Alice Smith", "Bob"]);

    type_text(&mut app, composer, "hi @sm");
    app.update();
    assert_eq!(shown(&app), ["Alice Smith"]);

    type_text(&mut app, composer, "hi @nobody");
    app.update();
    assert!(shown(&app).is_empty());

    type_text(&mut app, composer, "hi @al ");
    app.update();
    assert!(picker(&app).query.is_none(), "a space ends the query");
}

#[test]
fn arrows_and_enter_pick_and_the_sent_message_mentions_them() {
    let (mut app, port, composer) = app_in_room(&fake());
    type_text(&mut app, composer, "hey @al");
    assert!(run_until(&mut app, |w| w
        .resource::<MentionPicker>()
        .is_open()));
    assert_eq!(shown(&app), ["Albert", "Alice Smith"]);

    tap(&mut app, KeyCode::ArrowDown);
    assert_eq!(picker(&app).selected, 1);
    tap(&mut app, KeyCode::ArrowDown);
    assert_eq!(picker(&app).selected, 0, "the highlight wraps");
    tap(&mut app, KeyCode::ArrowUp);
    tap(&mut app, KeyCode::Enter);
    assert_eq!(text_of(&app, composer), "hey Alice Smith ");
    assert!(!picker(&app).is_open());
    assert!(
        port.sent_messages().is_empty(),
        "Enter picked, it did not send"
    );

    type_text(&mut app, composer, "hey Alice Smith look");
    app.world_mut().write_message(SubmitComposer);
    assert!(run_until(&mut app, |_| !port.sent_messages().is_empty()));
    let sent = &port.sent_messages()[0];
    assert_eq!(sent.body, "hey Alice Smith look");
    assert_eq!(sent.mentions.len(), 1);
    assert_eq!(sent.mentions[0].user_id, "@alice:example.org");
    assert_eq!(
        &sent.body[sent.mentions[0].start..sent.mentions[0].end],
        "Alice Smith"
    );
    assert!(run_until(&mut app, |w| w.resource::<OutgoingState>().sent > 0));
}

#[test]
fn tab_or_a_click_picks_too() {
    let (mut app, _, composer) = app_in_room(&fake());
    type_text(&mut app, composer, "@b");
    assert!(run_until(&mut app, |w| w
        .resource::<MentionPicker>()
        .is_open()));
    tap(&mut app, KeyCode::Tab);
    assert_eq!(text_of(&app, composer), "Bob ");
    assert_eq!(
        app.world().resource::<UiFocus>().stop,
        FocusStop::Composer,
        "Tab picked instead of moving the focus"
    );

    type_text(&mut app, composer, "Bob and @al");
    assert!(run_until(&mut app, |w| w
        .resource::<MentionPicker>()
        .is_open()));
    app.world_mut().write_message(PickMention(0));
    app.update();
    assert_eq!(text_of(&app, composer), "Bob and Albert ");
}

#[test]
fn escape_closes_the_list_until_the_next_at() {
    let (mut app, _, composer) = app_in_room(&fake());
    type_text(&mut app, composer, "@a");
    assert!(run_until(&mut app, |w| w
        .resource::<MentionPicker>()
        .is_open()));
    tap(&mut app, KeyCode::Escape);
    assert!(!picker(&app).is_open());
    assert_eq!(
        app.world().resource::<UiFocus>().stop,
        FocusStop::Composer,
        "Escape only closed the list"
    );

    type_text(&mut app, composer, "@al");
    app.update();
    assert!(!picker(&app).is_open(), "still the same @");

    type_text(&mut app, composer, "@al @");
    app.update();
    assert!(picker(&app).is_open());
}

#[test]
fn a_name_edited_after_picking_is_sent_as_plain_text() {
    let (mut app, port, composer) = app_in_room(&fake());
    type_text(&mut app, composer, "@bo");
    assert!(run_until(&mut app, |w| w
        .resource::<MentionPicker>()
        .is_open()));
    tap(&mut app, KeyCode::Enter);
    type_text(&mut app, composer, "Bobby, hi");
    app.world_mut().write_message(SubmitComposer);
    assert!(run_until(&mut app, |_| !port.sent_messages().is_empty()));
    assert!(port.sent_messages()[0].mentions.is_empty());
}

#[test]
fn members_that_cannot_be_read_leave_no_list_and_enter_still_sends() {
    let client = fake();
    client.fail_always(Operation::Members, "server down");
    let (mut app, port, composer) = app_in_room(&client);
    type_text(&mut app, composer, "@al");
    for _ in 0..20 {
        app.update();
    }
    assert!(!picker(&app).is_open());
    tap(&mut app, KeyCode::Enter);
    assert!(run_until(&mut app, |_| !port.sent_messages().is_empty()));
    assert_eq!(port.sent_messages()[0].body, "@al");
}

#[test]
fn another_room_offers_its_own_members() {
    let (mut app, _, composer) = app_in_room(&fake());
    type_text(&mut app, composer, "@");
    assert!(run_until(&mut app, |w| w
        .resource::<MentionPicker>()
        .is_open()));
    type_text(&mut app, composer, "");
    app.update();

    open(&mut app, "!b:example.org");
    type_text(&mut app, composer, "@");
    for _ in 0..20 {
        app.update();
    }
    assert!(
        !picker(&app).is_open(),
        "Releases has no members in the fake, so nothing is offered"
    );
}

#[test]
fn the_list_fetches_the_pictures_of_the_people_it_shows() {
    const PICTURE: &str = "mxc://example.org/albert";
    let client = fake().with_members(
        ROOM,
        vec![
            RoomMember {
                avatar: Some(PICTURE.to_owned()),
                ..member("@albert:example.org", "Albert")
            },
            member("@bob:example.org", "Bob"),
        ],
    );
    let (mut app, _, composer) = app_in_room(&client);
    assert!(
        app.world().resource::<AvatarCache>().get(PICTURE).is_none(),
        "nothing is fetched before the list opens"
    );
    type_text(&mut app, composer, "@al");
    assert!(run_until(&mut app, |w| w
        .resource::<MentionPicker>()
        .is_open()));
    assert_eq!(
        picker(&app).results[0].avatar.as_deref(),
        Some(PICTURE),
        "the member's picture reaches the list"
    );
    assert!(run_until(&mut app, |w| w
        .resource::<AvatarCache>()
        .get(PICTURE)
        .is_some()));
}
