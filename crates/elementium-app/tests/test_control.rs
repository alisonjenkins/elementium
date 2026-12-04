//! The test control interface (T087), headless against the client fake: request parsing, each
//! command's effect on the app's state, the state snapshot, and one round trip over TCP.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used
)]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;
use elementium_app::client_bridge::{
    AuthState, ClientHandle, OutgoingState, RoomOpenState, TimelineState,
};
use elementium_app::client_port::{
    AccountInfo, ClientPort, ClientPortError, FakePort, OpenedRoom, PasswordSignIn, SsoSignIn,
    TimelineUpdate, VerificationCommand, VerificationUpdate,
};
use elementium_app::runtime::RuntimePlugin;
use elementium_app::test_control::{
    ADDR_ENV, COMMAND_TIMEOUT, Command, ConfigError, ControlError, Reply, StateSnapshot, TOKEN_ENV,
    TestControlConfig, TestControlEndpoint, TestControlPlugin, decryption_name, frame_stats,
    parse_request, render, snapshot, submit,
};
use elementium_app::ui::ChatLogicPlugin;
use elementium_app::ui::room_list::RoomSelection;
use elementium_client::fake::{FakeClient, Operation};
use elementium_client::{
    EncryptionStatus, ListDiff, Membership, RecoveryKey, RecoveryStatus, RoomSummary, UnreadCounts,
};
use elementium_platform::BoxFuture;
use futures_channel::oneshot;
use serde_json::{Value, json};

const USER: &str = "@tester1:example.org";
const PASSWORD: &str = "correct horse battery staple";
const TOKEN: &str = "t0ken-for-tests";
const ROOM: &str = "!a:example.org";

fn room(id: &str, name: &str, unread: u64) -> RoomSummary {
    RoomSummary {
        call: Vec::new(),
        avatar: None,
        room_id: id.to_owned(),
        display_name: name.to_owned(),
        encrypted: true,
        unread: UnreadCounts {
            messages: 0,
            notifications: unread,
            highlights: 0,
        },
        membership: Membership::Joined,
        kind: elementium_client::RoomKind::Room,
    }
}

fn fake() -> FakeClient {
    FakeClient::new()
        .with_account(USER, PASSWORD)
        .with_room(room(ROOM, "General", 0), vec![])
        .with_room(room("!b:example.org", "Releases", 3), vec![])
}

fn config() -> TestControlConfig {
    TestControlConfig::new("127.0.0.1:0", TOKEN.to_owned()).unwrap()
}

fn app_over(client: &FakeClient) -> App {
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        RuntimePlugin,
        ChatLogicPlugin,
        TestControlPlugin::new(config()),
    ))
    .insert_resource(ClientHandle::new(Arc::new(FakePort::new(client.clone()))));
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

/// Apply `command` and update until it is answered.
fn run(app: &mut App, command: Command) -> Reply {
    let mut answer = submit(app.world_mut(), command);
    let mut reply = None;
    let deadline = Instant::now() + Duration::from_secs(5);
    while reply.is_none() && Instant::now() < deadline {
        app.update();
        reply = answer.try_recv().unwrap();
        std::thread::sleep(Duration::from_millis(2));
    }
    reply.expect("the command was not answered in time")
}

fn parse(line: &str) -> Result<Command, ControlError> {
    parse_request(line, TOKEN)
}

fn sign_in_line() -> String {
    json!({"token": TOKEN, "cmd": "sign_in", "homeserver": "https://example.org",
           "user": USER, "password": PASSWORD})
    .to_string()
}

fn signed_in_app(client: &FakeClient) -> App {
    let mut app = app_over(client);
    app.update();
    let command = parse(&sign_in_line()).unwrap();
    run(&mut app, command).unwrap();
    assert!(run_until(&mut app, |w| w
        .resource::<elementium_app::client_bridge::RoomsState>()
        .loaded));
    app
}

fn open_command(room_id: &str) -> Command {
    parse(&json!({"token": TOKEN, "cmd": "open_room", "room_id": room_id}).to_string()).unwrap()
}

// ---- configuration ------------------------------------------------------------------------

#[test]
fn a_non_loopback_address_is_refused() {
    for addr in [
        "0.0.0.0:47123",
        "192.168.1.5:47123",
        "[::]:47123",
        "8.8.8.8:1",
    ] {
        let error = TestControlConfig::new(addr, TOKEN.to_owned()).unwrap_err();
        assert!(matches!(error, ConfigError::NotLoopback { .. }), "{addr}");
    }
}

#[test]
fn loopback_addresses_are_accepted() {
    for addr in ["127.0.0.1:47123", "127.0.0.9:1", "[::1]:47123"] {
        assert!(
            TestControlConfig::new(addr, TOKEN.to_owned()).is_ok(),
            "{addr}"
        );
    }
}

#[test]
fn a_bad_address_or_missing_token_is_refused() {
    assert_eq!(
        TestControlConfig::new("localhost", TOKEN.to_owned()).unwrap_err(),
        ConfigError::BadAddress
    );
    assert_eq!(
        TestControlConfig::new("127.0.0.1:1", String::new()).unwrap_err(),
        ConfigError::MissingToken
    );
}

#[test]
fn the_page_function_needs_a_token_and_has_no_address() {
    assert_eq!(
        TestControlConfig::page(String::new()).unwrap_err(),
        ConfigError::MissingToken
    );
    assert_eq!(
        TestControlConfig::page(TOKEN.to_owned()).unwrap().addr(),
        None
    );
}

#[test]
fn the_environment_decides_whether_it_is_on() {
    let none = TestControlConfig::from_lookup(|_| None).unwrap();
    assert!(none.is_none());

    let only_addr = |name: &str| (name == ADDR_ENV).then(|| "127.0.0.1:47123".to_owned());
    assert_eq!(
        TestControlConfig::from_lookup(only_addr).unwrap_err(),
        ConfigError::MissingToken
    );

    let both = |name: &str| match name {
        ADDR_ENV => Some("127.0.0.1:47123".to_owned()),
        TOKEN_ENV => Some(TOKEN.to_owned()),
        _ => None,
    };
    let config = TestControlConfig::from_lookup(both).unwrap().unwrap();
    assert_eq!(config.addr().map(|addr| addr.port()), Some(47123));
}

#[test]
fn the_token_is_not_in_debug_output() {
    assert!(!format!("{:?}", config()).contains(TOKEN));
}

// ---- parsing ------------------------------------------------------------------------------

#[test]
fn a_wrong_or_missing_token_is_refused_before_anything_else() {
    let wrong = json!({"token": "nope", "cmd": "state"}).to_string();
    assert_eq!(parse(&wrong).unwrap_err(), ControlError::BadToken);
    let missing = json!({"cmd": "state"}).to_string();
    assert_eq!(parse(&missing).unwrap_err(), ControlError::BadToken);
    // A bad token on an unknown command still reports the token, not the command.
    let both = json!({"token": "nope", "cmd": "frobnicate"}).to_string();
    assert_eq!(parse(&both).unwrap_err(), ControlError::BadToken);
}

#[test]
fn an_unknown_command_is_named_in_the_error() {
    let line = json!({"token": TOKEN, "cmd": "frobnicate"}).to_string();
    assert_eq!(
        parse(&line).unwrap_err(),
        ControlError::UnknownCommand {
            cmd: "frobnicate".to_owned()
        }
    );
    let none = json!({"token": TOKEN}).to_string();
    assert!(matches!(
        parse(&none).unwrap_err(),
        ControlError::UnknownCommand { .. }
    ));
}

#[test]
fn malformed_input_reports_a_position_and_never_echoes_the_input() {
    for line in ["not json", "[1,2]", r#"{"token":"x"#, r#""hunter2-secret""#] {
        let error = parse(line).unwrap_err();
        assert!(matches!(error, ControlError::Malformed { .. }), "{line}");
        assert!(!error.to_string().contains("hunter2"));
    }
    let wrong_type = json!({"token": TOKEN, "cmd": "sign_in", "homeserver": "h",
                            "user": "u", "password": 12345})
    .to_string();
    assert!(matches!(
        parse(&wrong_type).unwrap_err(),
        ControlError::Malformed { .. }
    ));
}

#[test]
fn missing_or_empty_fields_are_named() {
    let no_password = json!({"token": TOKEN, "cmd": "sign_in", "homeserver": "h", "user": "u",
                             "password": ""})
    .to_string();
    assert!(matches!(
        parse(&no_password).unwrap_err(),
        ControlError::Form(_)
    ));
    let no_field = json!({"token": TOKEN, "cmd": "open_room"}).to_string();
    assert!(matches!(
        parse(&no_field).unwrap_err(),
        ControlError::Malformed { .. }
    ));
    let blank_room = json!({"token": TOKEN, "cmd": "open_room", "room_id": "  "}).to_string();
    assert_eq!(
        parse(&blank_room).unwrap_err(),
        ControlError::EmptyField { field: "room_id" }
    );
    let blank_body =
        json!({"token": TOKEN, "cmd": "send_text", "room_id": ROOM, "body": " \n"}).to_string();
    assert_eq!(
        parse(&blank_body).unwrap_err(),
        ControlError::EmptyField { field: "body" }
    );
}

#[test]
fn valid_requests_parse_and_the_password_stays_out_of_debug_output() {
    let command = parse(&sign_in_line()).unwrap();
    assert!(!format!("{command:?}").contains(PASSWORD));
    assert!(matches!(command, Command::SignIn(_)));

    assert!(matches!(
        parse(&json!({"token": TOKEN, "cmd": "state"}).to_string()).unwrap(),
        Command::State
    ));
    let send =
        json!({"token": TOKEN, "cmd": "send_text", "room_id": ROOM, "body": "  hi  "}).to_string();
    match parse(&send).unwrap() {
        Command::SendText { room_id, body } => {
            assert_eq!(room_id, ROOM);
            assert_eq!(body, "hi");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn replies_render_as_one_json_line() {
    let ok: Value = serde_json::from_str(&render(&Ok(json!({"user_id": "@a:b"})))).unwrap();
    assert_eq!(ok, json!({"ok": true, "user_id": "@a:b"}));
    let bare: Value = serde_json::from_str(&render(&Ok(json!({})))).unwrap();
    assert_eq!(bare, json!({"ok": true}));
    let line = render(&Err(ControlError::BadToken));
    assert!(!line.contains('\n'));
    let error: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(error["ok"], json!(false));
    assert_eq!(error["error"], json!("the token is missing or wrong"));
}

// ---- frame times --------------------------------------------------------------------------

#[test]
fn frames_parses_with_clear_defaulting_to_false() {
    let plain = parse(&json!({"token": TOKEN, "cmd": "frames"}).to_string()).unwrap();
    assert!(matches!(plain, Command::Frames { clear: false }));
    let clearing =
        parse(&json!({"token": TOKEN, "cmd": "frames", "clear": true}).to_string()).unwrap();
    assert!(matches!(clearing, Command::Frames { clear: true }));
}

#[test]
fn frame_stats_uses_nearest_rank_and_ignores_order() {
    // 1..=100 ms reversed: median is the 50th value, p99 the 99th, mean 50.5.
    let mut samples: Vec<f64> = (1..=100).map(f64::from).collect();
    samples.reverse();
    let stats = frame_stats(&samples);
    assert_eq!(stats.frames, 100);
    assert!((stats.mean_ms - 50.5).abs() < 1e-9);
    assert!((stats.median_ms - 50.0).abs() < 1e-9);
    assert!((stats.p99_ms - 99.0).abs() < 1e-9);
    assert!((stats.max_ms - 100.0).abs() < 1e-9);
    assert!((stats.fps_worst - 10.0).abs() < 1e-9);
    assert!((stats.fps_mean - 1000.0 / 50.5).abs() < 1e-9);
}

#[test]
fn frame_stats_of_nothing_is_zero_and_skips_non_finite_values() {
    assert_eq!(frame_stats(&[]).frames, 0);
    assert!(frame_stats(&[]).fps_mean.abs() < f64::EPSILON);
    let stats = frame_stats(&[f64::NAN, 16.0, f64::INFINITY]);
    assert_eq!(stats.frames, 1);
    assert!((stats.max_ms - 16.0).abs() < 1e-9);
}

#[test]
fn a_zero_length_frame_reports_zero_fps() {
    let stats = frame_stats(&[0.0]);
    assert_eq!(stats.frames, 1);
    assert!(stats.fps_mean.abs() < f64::EPSILON, "{}", stats.fps_mean);
    assert!(stats.fps_worst.abs() < f64::EPSILON, "{}", stats.fps_worst);
}

#[test]
fn frames_reports_the_app_frames_and_clear_starts_a_new_window() {
    let mut app = app_over(&fake());
    for _ in 0..5 {
        app.update();
        std::thread::sleep(Duration::from_millis(3));
    }
    let first = run(&mut app, Command::Frames { clear: true }).unwrap();
    assert!(first["frames"].as_u64().unwrap() >= 4, "{first}");
    assert!(first["max_ms"].as_f64().unwrap() > 0.0);
    // The clear emptied the window; only this command's own frames can be in the next one.
    let second = run(&mut app, Command::Frames { clear: false }).unwrap();
    assert!(second["frames"].as_u64().unwrap() <= 3, "{second}");
}

// ---- commands change the app's state ------------------------------------------------------

#[test]
fn sign_in_signs_the_app_in_and_answers_with_the_user() {
    let client = fake();
    let mut app = app_over(&client);
    app.update();

    let reply = run(&mut app, parse(&sign_in_line()).unwrap()).unwrap();

    assert_eq!(reply, json!({"user_id": USER}));
    assert!(matches!(
        app.world().resource::<AuthState>(),
        AuthState::SignedIn(info) if info.user_id == USER
    ));
}

#[test]
fn a_rejected_sign_in_answers_with_the_error_text() {
    let client = fake();
    let mut app = app_over(&client);
    app.update();
    let line = json!({"token": TOKEN, "cmd": "sign_in", "homeserver": "h", "user": USER,
                      "password": "hunter2-nope"})
    .to_string();

    let error = run(&mut app, parse(&line).unwrap()).unwrap_err();

    assert!(matches!(error, ControlError::SignIn(_)), "{error}");
    assert!(!error.to_string().contains("hunter2"));
    assert!(matches!(
        app.world().resource::<AuthState>(),
        AuthState::SignedOut
    ));
}

#[test]
fn signing_in_twice_or_commanding_while_signed_out_is_an_error() {
    let client = fake();
    let mut app = app_over(&client);
    app.update();
    assert_eq!(
        run(&mut app, open_command(ROOM)).unwrap_err(),
        ControlError::NotSignedIn
    );

    run(&mut app, parse(&sign_in_line()).unwrap()).unwrap();
    assert_eq!(
        run(&mut app, parse(&sign_in_line()).unwrap()).unwrap_err(),
        ControlError::AlreadySignedIn
    );
}

#[test]
fn open_room_opens_it_and_selects_it_in_the_room_list() {
    let mut app = signed_in_app(&fake());

    let reply = run(&mut app, open_command(ROOM)).unwrap();

    assert_eq!(reply, json!({"room_id": ROOM}));
    assert!(matches!(
        app.world().resource::<RoomOpenState>(),
        RoomOpenState::Open(open) if open.room_id == ROOM
    ));
    assert_eq!(
        app.world().resource::<RoomSelection>().room_id.as_deref(),
        Some(ROOM)
    );
}

#[test]
fn opening_a_missing_room_answers_with_the_failure() {
    let mut app = signed_in_app(&fake());

    let error = run(&mut app, open_command("!nowhere:example.org")).unwrap_err();

    assert!(matches!(error, ControlError::OpenRoom { .. }), "{error}");
}

#[test]
fn send_text_sends_to_the_open_room_and_shows_in_the_timeline() {
    let mut app = signed_in_app(&fake());
    run(&mut app, open_command(ROOM)).unwrap();
    let send =
        json!({"token": TOKEN, "cmd": "send_text", "room_id": ROOM, "body": "hello"}).to_string();

    run(&mut app, parse(&send).unwrap()).unwrap();

    assert_eq!(app.world().resource::<OutgoingState>().sent, 1);
    assert!(run_until(&mut app, |w| !w
        .resource::<TimelineState>()
        .items
        .is_empty()));
    let state = snapshot(app.world());
    assert_eq!(state.timeline.len(), 1);
    assert_eq!(state.timeline[0].body, "hello");
}

#[test]
fn send_text_to_a_room_that_is_not_open_is_an_error() {
    let mut app = signed_in_app(&fake());
    run(&mut app, open_command(ROOM)).unwrap();
    let send =
        json!({"token": TOKEN, "cmd": "send_text", "room_id": "!b:example.org", "body": "x"})
            .to_string();

    let error = run(&mut app, parse(&send).unwrap()).unwrap_err();

    assert!(matches!(error, ControlError::RoomNotOpen { .. }));
    assert_eq!(app.world().resource::<OutgoingState>().sent, 0);
}

#[test]
fn a_failed_send_answers_with_the_error() {
    let client = fake();
    let mut app = signed_in_app(&client);
    run(&mut app, open_command(ROOM)).unwrap();
    client.fail_next(Operation::SendMessage, "boom");
    let send =
        json!({"token": TOKEN, "cmd": "send_text", "room_id": ROOM, "body": "x"}).to_string();

    let error = run(&mut app, parse(&send).unwrap()).unwrap_err();

    assert!(matches!(error, ControlError::Send(_)), "{error}");
    assert!(!error.to_string().contains("boom"));
}

// ---- the state snapshot -------------------------------------------------------------------

#[test]
fn state_before_sign_in_says_signed_out() {
    let mut app = app_over(&fake());
    app.update();

    let state = snapshot(app.world());

    assert!(!state.signed_in);
    assert_eq!(state.user_id, None);
    assert_eq!(state.auth, "signed_out");
    assert_eq!(state.sync, "not_started");
    assert!(state.rooms.is_empty());
    assert_eq!(state.open_room, None);
    assert_eq!(state.open_state, "idle");
    assert_eq!(state.focus, "Homeserver");
}

#[test]
fn state_after_open_and_send_lists_rooms_timeline_and_focus() {
    let mut app = signed_in_app(&fake());
    run(&mut app, open_command(ROOM)).unwrap();
    let send =
        json!({"token": TOKEN, "cmd": "send_text", "room_id": ROOM, "body": "hello"}).to_string();
    run(&mut app, parse(&send).unwrap()).unwrap();
    assert!(run_until(&mut app, |w| !w
        .resource::<TimelineState>()
        .items
        .is_empty()));

    let reply = run(&mut app, Command::State).unwrap();
    let state: Value = reply;

    assert_eq!(state["signed_in"], json!(true));
    assert_eq!(state["user_id"], json!(USER));
    assert_eq!(state["auth"], json!("signed_in"));
    assert_eq!(state["sync"], json!("ready"));
    assert_eq!(
        state["rooms"],
        json!([
            {"id": ROOM, "name": "General", "unread": 0},
            {"id": "!b:example.org", "name": "Releases", "unread": 3},
        ])
    );
    assert_eq!(state["open_room"], json!(ROOM));
    assert_eq!(state["open_state"], json!("open"));
    assert_eq!(
        state["timeline"],
        json!([{"sender": USER, "body": "hello", "decryption": "plain"}]),
        "a local echo has no event id, so the field is left out"
    );
    assert_eq!(state["focus"], json!("Homeserver"));
    assert_eq!(state["encryption"]["verification"], Value::Null);
}

fn recovery_is(world: &World, want: RecoveryStatus) -> bool {
    world
        .resource::<elementium_app::client_bridge::RecoveryFlow>()
        .status
        .as_ref()
        .is_some_and(|status| status.recovery == want)
}

fn passphrase_line(cmd: &str, passphrase: &str) -> String {
    json!({"token": TOKEN, "cmd": cmd, "passphrase": passphrase}).to_string()
}

#[test]
fn recovery_commands_need_a_passphrase_and_keep_it_out_of_debug_output() {
    assert!(matches!(
        parse(&passphrase_line("setup_recovery", " ")),
        Err(ControlError::EmptyField {
            field: "passphrase"
        })
    ));
    let setup = parse(&passphrase_line("setup_recovery", "hunter2-secret")).unwrap();
    assert!(matches!(setup, Command::SetupRecovery { .. }));
    let restore = parse(&passphrase_line("restore_recovery", "hunter2-secret")).unwrap();
    assert!(matches!(restore, Command::RestoreRecovery { .. }));
    assert!(!format!("{setup:?}{restore:?}").contains("hunter2-secret"));
}

#[test]
fn setup_recovery_turns_recovery_on_and_a_second_setup_is_refused() {
    let client = fake();
    let mut app = signed_in_app(&client);

    let first = parse(&passphrase_line("setup_recovery", "correct passphrase")).unwrap();
    assert_eq!(run(&mut app, first).unwrap(), json!({}));
    assert!(run_until(&mut app, |w| recovery_is(
        w,
        RecoveryStatus::Enabled
    )));
    let state = run(&mut app, Command::State).unwrap();
    assert_eq!(state["encryption"]["recovery"], json!("enabled"));
    assert_eq!(state["encryption"]["backup"], json!("enabled"));

    let again = parse(&passphrase_line("setup_recovery", "correct passphrase")).unwrap();
    let error = run(&mut app, again).unwrap_err();
    assert!(matches!(error, ControlError::Recovery(_)), "{error}");
}

#[test]
fn restore_recovery_restores_with_the_right_key_and_reports_a_wrong_one() {
    let client = fake().with_recovery_key("the real key");
    let mut app = signed_in_app(&client);

    let wrong = parse(&passphrase_line("restore_recovery", "not the key")).unwrap();
    let error = run(&mut app, wrong).unwrap_err();
    assert!(matches!(error, ControlError::Recovery(_)), "{error}");
    assert!(!error.to_string().contains("not the key"));

    let right = parse(&passphrase_line("restore_recovery", "the real key")).unwrap();
    assert_eq!(run(&mut app, right).unwrap(), json!({}));
    assert!(run_until(&mut app, |w| recovery_is(
        w,
        RecoveryStatus::Enabled
    )));
    let state = run(&mut app, Command::State).unwrap();
    assert_eq!(state["encryption"]["older_history"], json!("available"));
}

#[test]
fn recovery_commands_before_sign_in_are_refused() {
    let mut app = app_over(&fake());
    app.update();
    let setup = parse(&passphrase_line("setup_recovery", "x")).unwrap();
    assert_eq!(run(&mut app, setup).unwrap_err(), ControlError::NotSignedIn);
    let restore = parse(&passphrase_line("restore_recovery", "x")).unwrap();
    assert_eq!(
        run(&mut app, restore).unwrap_err(),
        ControlError::NotSignedIn
    );
}

#[test]
fn decryption_has_one_short_name_per_state() {
    use elementium_client::{Decryption, Trust, UtdReason};
    assert_eq!(decryption_name(&Decryption::Plain), "plain");
    assert_eq!(
        decryption_name(&Decryption::Decrypted {
            trust: Trust::Trusted
        }),
        "decrypted"
    );
    assert_eq!(
        decryption_name(&Decryption::UnableToDecrypt {
            reason: UtdReason::MissingKey
        }),
        "utd"
    );
}

#[test]
fn state_reports_encryption_and_verification_as_names() {
    use elementium_client::{
        BackupStatus, EncryptionStatus, OlderHistory, RecoveryStatus, VerificationState,
    };
    let client = fake();
    client.set_encryption_status(EncryptionStatus {
        recovery: RecoveryStatus::Incomplete,
        backup: BackupStatus::Enabled { version: None },
        older_history: OlderHistory::NeedsKey,
    });
    client.set_verification_state(VerificationState::Waiting);
    let mut app = signed_in_app(&client);
    app.world_mut()
        .write_message(elementium_app::client_bridge::RefreshEncryptionRequested);
    assert!(run_until(&mut app, |w| w
        .resource::<elementium_app::client_bridge::RecoveryFlow>()
        .status
        .is_some()));

    let state: StateSnapshot = snapshot(app.world());

    assert_eq!(state.encryption.recovery, Some("incomplete"));
    assert_eq!(state.encryption.backup, Some("enabled"));
    assert_eq!(state.encryption.older_history, Some("needs_key"));
}

// ---- one round trip over TCP --------------------------------------------------------------

fn ask(reader: &mut BufReader<TcpStream>, stream: &mut TcpStream, request: &Value) -> Value {
    writeln!(stream, "{request}").unwrap();
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

#[test]
fn a_harness_signs_in_opens_a_room_sends_and_reads_state_over_tcp() {
    let mut app = app_over(&fake());
    app.update();
    let addr = app.world().resource::<TestControlEndpoint>().0;
    assert!(addr.ip().is_loopback());
    assert_ne!(addr.port(), 0);

    let (done, finished) = mpsc::channel();
    let harness = std::thread::spawn(move || {
        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut ask = |request: Value| ask(&mut reader, &mut stream, &request);

        let refused = ask(json!({"token": "wrong", "cmd": "state"}));
        let signed_in = ask(json!({"token": TOKEN, "cmd": "sign_in",
            "homeserver": "https://example.org", "user": USER, "password": PASSWORD}));
        let opened = ask(json!({"token": TOKEN, "cmd": "open_room", "room_id": ROOM}));
        let sent =
            ask(json!({"token": TOKEN, "cmd": "send_text", "room_id": ROOM, "body": "over tcp"}));
        let state = ask(json!({"token": TOKEN, "cmd": "state"}));
        done.send((refused, signed_in, opened, sent, state))
            .unwrap();
    });

    let deadline = Instant::now() + Duration::from_secs(20);
    let replies = loop {
        app.update();
        if let Ok(replies) = finished.try_recv() {
            break replies;
        }
        assert!(Instant::now() < deadline, "the harness did not finish");
        std::thread::sleep(Duration::from_millis(2));
    };
    harness.join().unwrap();

    let (refused, signed_in, opened, sent, state) = replies;
    assert_eq!(
        refused,
        json!({"ok": false, "error": "the token is missing or wrong"})
    );
    assert_eq!(signed_in, json!({"ok": true, "user_id": USER}));
    assert_eq!(opened, json!({"ok": true, "room_id": ROOM}));
    assert_eq!(sent, json!({"ok": true}));
    assert_eq!(state["ok"], json!(true));
    assert_eq!(state["open_room"], json!(ROOM));
    assert_eq!(state["rooms"][0]["name"], json!("General"));
    assert!(!state.to_string().contains(PASSWORD));
}

#[test]
fn the_plugin_without_configuration_listens_on_nothing() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, RuntimePlugin, TestControlPlugin::default()));
    app.update();
    assert!(app.world().get_resource::<TestControlEndpoint>().is_none());
}

/// A client whose password sign-in never answers, so the command waits until its deadline.
/// Every other call goes to the fake.
struct SilentSignIn(FakePort);

impl ClientPort for SilentSignIn {
    fn sign_in_password(
        &self,
        _request: PasswordSignIn,
    ) -> BoxFuture<'static, Result<AccountInfo, ClientPortError>> {
        Box::pin(std::future::pending::<Result<AccountInfo, ClientPortError>>())
    }

    fn sign_in_sso(
        &self,
        request: SsoSignIn,
    ) -> BoxFuture<'static, Result<AccountInfo, ClientPortError>> {
        self.0.sign_in_sso(request)
    }

    fn restore_session(&self) -> BoxFuture<'static, Result<AccountInfo, ClientPortError>> {
        self.0.restore_session()
    }

    fn start_room_list(&self) -> BoxFuture<'static, Result<(), ClientPortError>> {
        self.0.start_room_list()
    }

    fn poll_room_list(&self) -> Option<Vec<ListDiff<RoomSummary>>> {
        self.0.poll_room_list()
    }

    fn open_room(
        &self,
        room_id: String,
    ) -> BoxFuture<'static, Result<OpenedRoom, ClientPortError>> {
        self.0.open_room(room_id)
    }

    fn poll_timeline(&self) -> Option<TimelineUpdate> {
        self.0.poll_timeline()
    }

    fn send_text(
        &self,
        room_id: String,
        body: String,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        self.0.send_text(room_id, body)
    }

    fn encryption_status(&self) -> BoxFuture<'static, Result<EncryptionStatus, ClientPortError>> {
        self.0.encryption_status()
    }

    fn start_verification(&self) -> BoxFuture<'static, Result<(), ClientPortError>> {
        self.0.start_verification()
    }

    fn verification_command(
        &self,
        command: VerificationCommand,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        self.0.verification_command(command)
    }

    fn poll_verification(&self) -> Option<VerificationUpdate> {
        self.0.poll_verification()
    }

    fn setup_recovery(
        &self,
        passphrase: Option<RecoveryKey>,
    ) -> BoxFuture<'static, Result<RecoveryKey, ClientPortError>> {
        self.0.setup_recovery(passphrase)
    }

    fn restore_recovery(
        &self,
        key: RecoveryKey,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        self.0.restore_recovery(key)
    }
}

#[test]
fn a_timed_out_command_names_itself() {
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        RuntimePlugin,
        ChatLogicPlugin,
        TestControlPlugin::new(config()),
    ))
    .insert_resource(ClientHandle::new(Arc::new(SilentSignIn(FakePort::new(
        fake(),
    )))))
    // Each update moves the real clock forward by a third of the deadline, so no test sleeps.
    .insert_resource(TimeUpdateStrategy::ManualDuration(COMMAND_TIMEOUT / 3));
    // The first update only sets the clock's baseline; the deadline is counted from here.
    app.update();
    let mut answer = submit(app.world_mut(), parse(&sign_in_line()).unwrap());
    for _ in 0..2 {
        app.update();
        assert!(
            answer.try_recv().unwrap().is_none(),
            "the command was answered before its deadline"
        );
    }
    app.update();
    assert_eq!(
        answer.try_recv().unwrap(),
        Some(Err(ControlError::TimedOut { command: "sign_in" }))
    );
}

// Keep `oneshot` in the public contract of `submit`.
#[allow(dead_code)]
fn submit_returns_a_oneshot(world: &mut World) -> oneshot::Receiver<Reply> {
    submit(world, Command::State)
}

// ---- call: join, leave and media state (T115) ---------------------------------------------

mod call {
    use super::*;
    use elementium_app::call::controls::{
        CallControlRequest, CallControls, ControlsPlugin, ControlsStatus, ScreenBackends,
    };
    use elementium_app::call::session::{CallSession, CallSessionConfig, MembershipPort};
    use elementium_app::call::state::ReconnectPolicy;
    use elementium_app::call::{CallJoinRequested, CallPlugin, CallStatus};
    use elementium_matrixrtc::membership_send::SendError;
    use elementium_matrixrtc::sfu_grant::{
        GrantRequest, Jwt, SfuGrant as GrantReply, SfuGrantError, SfuGrantProvider,
    };
    use elementium_platform::PickError;
    use elementium_platform::call_media::TrackKind;
    use elementium_platform::capture::{AudioFrameSink, VideoFrameSink};
    use elementium_platform::fake::{
        FakeAudioDevices, FakeCallMedia, FakeCamera, FakeScreenCapture, FakeShareAudio,
    };

    const NOW: Duration = Duration::ZERO;
    const CALL_ROOM: &str = "!call:example.org";

    struct Grants {
        fail: bool,
    }

    impl SfuGrantProvider for Grants {
        async fn grant(&self, request: &GrantRequest) -> Result<GrantReply, SfuGrantError> {
            if self.fail {
                return Err(SfuGrantError::ServiceRequest {
                    host: "sfu.example.test".to_owned(),
                    status: Some(503),
                    reason: "down for the test".to_owned(),
                });
            }
            assert_eq!(request.room_id, CALL_ROOM);
            Ok(GrantReply {
                url: "wss://sfu.example.test".to_owned(),
                jwt: Jwt::new("jwt-for-tests".to_owned()),
            })
        }
    }

    struct Membership;

    impl MembershipPort for Membership {
        async fn send_join(&self) -> Result<(), SendError> {
            Ok(())
        }

        async fn send_leave(&self) -> Result<(), SendError> {
            Ok(())
        }
    }

    type Session = CallSession<FakeCallMedia, Grants, Membership>;
    type Controls = CallControls<FakeAudioDevices, FakeCamera>;

    /// Stands in for the app's call owner: a real session and controls over the fakes, driven
    /// by the same messages the test control writes. A `NonSend` resource.
    struct Owner {
        runtime: tokio::runtime::Runtime,
        session: Session,
        controls: Controls,
    }

    fn drive(
        mut joins: MessageReader<CallJoinRequested>,
        mut requests: MessageReader<CallControlRequest>,
        mut owner: NonSendMut<Owner>,
        mut call: ResMut<CallStatus>,
        mut controls: ResMut<ControlsStatus>,
    ) {
        let owner = &mut *owner;
        for _ in joins.read() {
            // A refused join leaves the session `Failed`; the status reports it below.
            if owner.runtime.block_on(owner.session.join(NOW)).is_ok() {
                owner
                    .runtime
                    .block_on(owner.controls.begin(&mut owner.session))
                    .unwrap();
            }
        }
        for request in requests.read() {
            let applied = owner.runtime.block_on(owner.controls.apply(
                &mut owner.session,
                request.clone(),
                NOW,
            ));
            // A share that does not start is reported in the status, not a failure of the owner.
            if *request != CallControlRequest::StartScreenShare {
                applied.unwrap();
            }
        }
        call.state = owner.session.state().clone();
        *controls = owner.controls.status();
    }

    fn app_with_call(fail_grant: bool) -> App {
        app_with_call_and_screen(fail_grant, Arc::new(FakeScreenCapture::default()))
    }

    fn app_with_call_and_screen(fail_grant: bool, screen: Arc<FakeScreenCapture>) -> App {
        let mut app = signed_in_app(&fake());
        app.add_plugins((CallPlugin, ControlsPlugin));
        let audio_sink: AudioFrameSink = Arc::new(|_frame| {});
        let video_sink: VideoFrameSink = Arc::new(|_frame| {});
        let owner = Owner {
            runtime: tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap(),
            session: CallSession::new(
                FakeCallMedia::default(),
                Grants { fail: fail_grant },
                Membership,
                CallSessionConfig {
                    grant_request: GrantRequest {
                        room_id: CALL_ROOM.to_owned(),
                        device_id: "DEVICE".to_owned(),
                    },
                    publish: vec![TrackKind::Camera, TrackKind::Microphone],
                    reconnect: ReconnectPolicy::default(),
                },
            ),
            controls: CallControls::new(
                FakeAudioDevices::default(),
                FakeCamera::default(),
                audio_sink,
                video_sink,
            )
            .with_screen_sinks(Arc::new(|_frame| {}), Arc::new(|_frame| {}))
            .with_screen_backends(ScreenBackends {
                capture: screen,
                audio: Arc::new(FakeShareAudio::default()),
            }),
        };
        app.world_mut().insert_non_send(owner);
        app.add_systems(Update, drive);
        app
    }

    fn join_command() -> Command {
        parse(&json!({"token": TOKEN, "cmd": "join", "room_id": CALL_ROOM}).to_string()).unwrap()
    }

    fn media(app: &mut App) -> Value {
        run(app, Command::MediaState).unwrap()
    }

    #[test]
    fn join_leave_and_media_state_parse() {
        match join_command() {
            Command::Join { room_id } => assert_eq!(room_id, CALL_ROOM),
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            parse(&json!({"token": TOKEN, "cmd": "leave"}).to_string()).unwrap(),
            Command::Leave
        ));
        assert!(matches!(
            parse(&json!({"token": TOKEN, "cmd": "media_state"}).to_string()).unwrap(),
            Command::MediaState
        ));
        let no_room = json!({"token": TOKEN, "cmd": "join"}).to_string();
        assert!(matches!(
            parse(&no_room).unwrap_err(),
            ControlError::Malformed { .. }
        ));
        let blank = json!({"token": TOKEN, "cmd": "join", "room_id": " "}).to_string();
        assert_eq!(
            parse(&blank).unwrap_err(),
            ControlError::EmptyField { field: "room_id" }
        );
    }

    #[test]
    fn media_state_before_any_call_is_idle_and_muted() {
        let mut app = app_with_call(false);
        let state = media(&mut app);
        assert_eq!(state["joined"], json!(false));
        assert_eq!(state["call"], json!("Idle"));
        assert_eq!(state["room_id"], Value::Null);
        assert_eq!(state["microphone"], json!("muted"));
        assert_eq!(state["camera"], json!("muted"));
        assert_eq!(state["participants"], json!(0));
    }

    #[test]
    fn join_connects_and_media_state_shows_both_tracks_published() {
        let mut app = app_with_call(false);
        let reply = run(&mut app, join_command()).unwrap();
        assert_eq!(reply, json!({"room_id": CALL_ROOM}));
        let state = media(&mut app);
        assert_eq!(state["joined"], json!(true));
        assert_eq!(state["call"], json!("Connected"));
        assert_eq!(state["room_id"], json!(CALL_ROOM));
        assert_eq!(state["microphone"], json!("published"));
        assert_eq!(state["camera"], json!("published"));
    }

    #[test]
    fn leave_ends_the_call_and_releases_both_tracks() {
        let mut app = app_with_call(false);
        run(&mut app, join_command()).unwrap();
        run(&mut app, Command::Leave).unwrap();
        let state = media(&mut app);
        assert_eq!(state["joined"], json!(false));
        assert_eq!(state["call"], json!("Idle"));
        assert_eq!(state["microphone"], json!("muted"));
        assert_eq!(state["camera"], json!("muted"));
        // A second call can follow.
        run(&mut app, join_command()).unwrap();
    }

    #[test]
    fn screen_share_commands_parse() {
        let start = json!({"token": TOKEN, "cmd": "start_screen_share"}).to_string();
        assert!(matches!(parse(&start).unwrap(), Command::StartScreenShare));
        let stop = json!({"token": TOKEN, "cmd": "stop_screen_share"}).to_string();
        assert!(matches!(parse(&stop).unwrap(), Command::StopScreenShare));
    }

    #[test]
    fn a_share_starts_shows_in_media_state_and_stops() {
        let mut app = app_with_call(false);
        assert_eq!(
            run(&mut app, Command::StartScreenShare).unwrap_err(),
            ControlError::NotInCall
        );
        run(&mut app, join_command()).unwrap();
        assert_eq!(
            run(&mut app, Command::StopScreenShare).unwrap_err(),
            ControlError::NotSharing
        );
        assert_eq!(media(&mut app)["screen"], json!("muted"));

        run(&mut app, Command::StartScreenShare).unwrap();
        assert_eq!(media(&mut app)["screen"], json!("published"));
        assert_eq!(
            run(&mut app, Command::StartScreenShare).unwrap_err(),
            ControlError::AlreadySharing
        );

        run(&mut app, Command::StopScreenShare).unwrap();
        assert_eq!(media(&mut app)["screen"], json!("muted"));
    }

    #[test]
    fn a_share_the_picker_cancels_answers_with_the_reason() {
        let screen = Arc::new(FakeScreenCapture::default());
        let mut app = app_with_call_and_screen(false, Arc::clone(&screen));
        run(&mut app, join_command()).unwrap();
        screen.pick.set(PickError::Cancelled);
        let error = run(&mut app, Command::StartScreenShare).unwrap_err();
        assert!(
            matches!(&error, ControlError::ScreenShare { reason } if reason.contains("closed the screen picker")),
            "{error:?}"
        );
        assert_eq!(media(&mut app)["screen"], json!("muted"));
        // The reason is forgotten by the next try, which now succeeds.
        run(&mut app, Command::StartScreenShare).unwrap();
    }

    #[test]
    fn muting_shows_in_media_state() {
        let mut app = app_with_call(false);
        run(&mut app, join_command()).unwrap();
        app.world_mut()
            .write_message(CallControlRequest::SetMuted(true));
        app.update();
        let state = media(&mut app);
        assert_eq!(state["call"], json!("Connected"));
        assert_eq!(state["microphone"], json!("muted"));
        assert_eq!(state["camera"], json!("published"));
    }

    #[test]
    fn a_failed_join_answers_with_the_reason_and_is_left_before_the_next() {
        let mut app = app_with_call(true);
        let error = run(&mut app, join_command()).unwrap_err();
        assert!(
            matches!(&error, ControlError::JoinFailed { room_id, .. } if room_id == CALL_ROOM),
            "{error:?}"
        );
        let state = media(&mut app);
        assert_eq!(state["call"], json!("Failed"));
        assert!(state["error"].is_string());
        assert_eq!(
            run(&mut app, join_command()).unwrap_err(),
            ControlError::AlreadyInCall { state: "Failed" }
        );
        run(&mut app, Command::Leave).unwrap();
        assert_eq!(media(&mut app)["call"], json!("Idle"));
    }

    #[test]
    fn joining_twice_leaving_without_a_call_or_joining_signed_out_are_errors() {
        let mut app = app_with_call(false);
        assert_eq!(
            run(&mut app, Command::Leave).unwrap_err(),
            ControlError::NotInCall
        );
        run(&mut app, join_command()).unwrap();
        assert_eq!(
            run(&mut app, join_command()).unwrap_err(),
            ControlError::AlreadyInCall { state: "Connected" }
        );

        let mut signed_out = app_over(&fake());
        signed_out.add_plugins(CallPlugin);
        signed_out.update();
        assert_eq!(
            run(&mut signed_out, join_command()).unwrap_err(),
            ControlError::NotSignedIn
        );
    }

    #[test]
    fn a_join_nobody_handles_times_out() {
        let mut app = signed_in_app(&fake());
        app.add_plugins(CallPlugin)
            .insert_resource(TimeUpdateStrategy::ManualDuration(COMMAND_TIMEOUT / 3));
        app.update();
        let mut answer = submit(app.world_mut(), join_command());
        for _ in 0..2 {
            app.update();
            assert!(answer.try_recv().unwrap().is_none());
        }
        app.update();
        assert_eq!(
            answer.try_recv().unwrap(),
            Some(Err(ControlError::TimedOut { command: "join" }))
        );
    }
}
