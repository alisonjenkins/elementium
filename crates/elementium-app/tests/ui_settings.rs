//! The settings screen, headless, against the client fake: Ctrl+, opens it over the chat and
//! gives it the keyboard, the keys walk its pages and change a setting, the choice is kept in
//! its own file and read back on the next launch, and the account page hands over to the
//! sign-out card.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used
)]

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bevy::prelude::*;
use elementium_app::client_bridge::{
    ClientHandle, OpenRoomRequested, RoomOpenState, RoomsState, SignInRequested,
};
use elementium_app::client_port::{FakePort, Password, PasswordSignIn};
use elementium_app::notifications::NotificationPlugin;
use elementium_app::runtime::RuntimePlugin;
use elementium_app::settings::sections::calls::{CallLook, SpeakingLook};
use elementium_app::settings::sections::notifications::NotificationPrefs;
use elementium_app::settings::{SettingsDir, SettingsPages};
use elementium_app::ui::ChatLogicPlugin;
use elementium_app::ui::focus::{FocusStop, OpenPanels, UiFocus};
use elementium_app::ui::settings::{OpenSettingsRequested, SettingsScreen};
use elementium_client::fake::FakeClient;
use elementium_client::{Membership, RoomSummary, UnreadCounts};

const USER: &str = "@tester1:example.org";
const PASSWORD: &str = "correct horse battery staple";
const ROOM: &str = "!a:example.org";

fn fake() -> FakeClient {
    FakeClient::new().with_account(USER, PASSWORD).with_room(
        RoomSummary {
            call: Vec::new(),
            avatar: None,
            room_id: ROOM.to_owned(),
            display_name: "General".to_owned(),
            encrypted: true,
            unread: UnreadCounts::default(),
            membership: Membership::Joined,
            kind: elementium_client::RoomKind::Room,
        },
        vec![],
    )
}

fn app_over(client: &FakeClient, dir: Option<&Path>) -> App {
    let mut app = App::new();
    app.insert_resource(SettingsDir(dir.map(Path::to_path_buf)))
        .add_plugins((
            MinimalPlugins,
            RuntimePlugin,
            ChatLogicPlugin,
            NotificationPlugin,
        ))
        .insert_resource(ClientHandle::new(Arc::new(FakePort::new(client.clone()))))
        .init_resource::<ButtonInput<KeyCode>>();
    app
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

fn signed_in_app(client: &FakeClient, dir: Option<&Path>) -> App {
    let mut app = app_over(client, dir);
    app.world_mut()
        .write_message(SignInRequested(PasswordSignIn {
            homeserver: "https://example.org".to_owned(),
            username: USER.to_owned(),
            password: Password::new(PASSWORD.to_owned()),
        }));
    assert!(run_until(&mut app, |w| w.resource::<RoomsState>().loaded));
    app.world_mut().write_message(OpenRoomRequested {
        room_id: ROOM.to_owned(),
    });
    assert!(run_until(&mut app, |w| matches!(
        w.resource::<RoomOpenState>(),
        RoomOpenState::Open(_)
    )));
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

fn open_settings(app: &mut App) {
    tap(app, &[KeyCode::ControlLeft, KeyCode::Comma]);
    app.update();
}

fn settings_open(world: &World) -> bool {
    world.resource::<OpenPanels>().settings
}

fn page_index(app: &App, id: &str) -> usize {
    app.world()
        .resource::<SettingsPages>()
        .position(id)
        .expect("the page is listed")
}

#[test]
fn ctrl_comma_opens_the_screen_with_the_keyboard_and_escape_closes_it() {
    let client = fake();
    let mut app = signed_in_app(&client, None);

    open_settings(&mut app);

    assert!(settings_open(app.world()));
    assert_eq!(app.world().resource::<UiFocus>().stop, FocusStop::Settings);
    let ids: Vec<_> = app
        .world()
        .resource::<SettingsPages>()
        .pages()
        .iter()
        .map(|page| page.info.id)
        .collect();
    assert_eq!(
        ids,
        [
            "account",
            "calls",
            "notifications",
            "telemetry",
            "shortcuts"
        ]
    );
    let account = app
        .world()
        .resource::<SettingsPages>()
        .page("account")
        .cloned();
    assert!(
        account
            .is_some_and(|page| page.rows.iter().any(
                |row| row.control == elementium_app::settings::Control::Value(USER.to_owned())
            )),
        "the account page names who is signed in"
    );

    tap(&mut app, &[KeyCode::Escape]);
    app.update();

    assert!(!settings_open(app.world()));
    assert_eq!(app.world().resource::<UiFocus>().stop, FocusStop::RoomList);
}

#[test]
fn the_keys_change_a_setting_and_it_is_kept_for_the_next_launch() {
    let dir = tempfile::tempdir().expect("a temporary folder");
    let client = fake();
    let mut app = signed_in_app(&client, Some(dir.path()));
    open_settings(&mut app);

    // Down to the calls page, into it, and one step right on the speaking indicator.
    let calls = page_index(&app, "calls");
    for _ in 0..calls {
        tap(&mut app, &[KeyCode::ArrowDown]);
    }
    tap(&mut app, &[KeyCode::Enter]);
    tap(&mut app, &[KeyCode::ArrowRight]);
    app.update();

    assert_eq!(
        app.world().resource::<SettingsScreen>().page,
        calls,
        "the calls page is shown"
    );
    assert_eq!(
        app.world().resource::<CallLook>().speaking,
        SpeakingLook::Edge
    );
    assert!(dir.path().join("settings-call_look.json").exists());

    // The next launch reads it back before anything is drawn.
    let mut next = app_over(&client, Some(dir.path()));
    next.update();
    assert_eq!(
        next.world().resource::<CallLook>().speaking,
        SpeakingLook::Edge
    );
}

#[test]
fn turning_notifications_off_from_the_screen_takes_effect_at_once() {
    let client = fake();
    let mut app = signed_in_app(&client, None);
    open_settings(&mut app);
    let notifications = page_index(&app, "notifications");
    for _ in 0..notifications {
        tap(&mut app, &[KeyCode::ArrowDown]);
    }
    tap(&mut app, &[KeyCode::Tab]);
    tap(&mut app, &[KeyCode::Space]);
    app.update();
    assert!(!app.world().resource::<NotificationPrefs>().desktop);
}

#[test]
fn signing_out_from_the_account_page_hands_over_to_the_sign_out_card() {
    let client = fake();
    let mut app = signed_in_app(&client, None);
    open_settings(&mut app);

    // The account page is first: Tab to its buttons, the second being "Sign out…".
    tap(&mut app, &[KeyCode::Tab]);
    tap(&mut app, &[KeyCode::Tab]);
    tap(&mut app, &[KeyCode::Enter]);

    assert!(run_until(&mut app, |w| {
        let panels = w.resource::<OpenPanels>();
        panels.sign_out && !panels.settings
    }));
    assert_eq!(app.world().resource::<UiFocus>().stop, FocusStop::SignOut);
}

#[test]
fn the_screen_does_not_open_over_another_dialog() {
    let client = fake();
    let mut app = signed_in_app(&client, None);
    app.world_mut().resource_mut::<OpenPanels>().room_switcher = true;
    app.world_mut().write_message(OpenSettingsRequested);
    app.update();
    assert!(!settings_open(app.world()));
}
