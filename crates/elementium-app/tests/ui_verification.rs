//! Verification and recovery in the 3D interface, headless, against the client fake: what the
//! panels say, that every action works from the keyboard, and that secrets stay out of
//! `Debug` output and out of the field once handed over.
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

use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::text::EditableText;
use elementium_app::client_bridge::{
    ClientHandle, RecoveryFlow, SetupRecoveryRequested, SignInRequested, VerificationFlow,
    VerificationSession,
};
use elementium_app::client_port::{ClientPortError, FakePort, Password, PasswordSignIn};
use elementium_app::runtime::RuntimePlugin;
use elementium_app::ui::ChatLogicPlugin;
use elementium_app::ui::focus::{FocusStop, OpenPanels, UiFocus, stops_with};
use elementium_app::ui::recovery::{self, RecoveryAction, RecoveryActionPicked, RecoveryInput};
use elementium_app::ui::verification::{self, VerificationAction};
use elementium_client::fake::{FakeClient, Operation};
use elementium_client::{
    BackupStatus, EncryptionStatus, OlderHistory, RecoveryKey, RecoveryStatus, VerificationState,
};

const USER: &str = "@tester1:example.org";
const PASSWORD: &str = "correct horse battery staple";
const KEY: &str = "EsTj 1111 2222 3333 4444 5555 6666 7777 8888";

fn fake() -> FakeClient {
    FakeClient::new()
        .with_account(USER, PASSWORD)
        .with_recovery_key(KEY)
}

const fn status(
    recovery: RecoveryStatus,
    backup: BackupStatus,
    older_history: OlderHistory,
) -> EncryptionStatus {
    EncryptionStatus {
        recovery,
        backup,
        older_history,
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
    // The first status read lands too, so a test can set the status before this or after.
    assert!(run_until(&mut app, |w| w
        .resource::<RecoveryFlow>()
        .status
        .is_some()));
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

const OPEN_VERIFICATION: [KeyCode; 4] = [
    KeyCode::ControlLeft,
    KeyCode::AltLeft,
    KeyCode::ShiftLeft,
    KeyCode::KeyV,
];
const OPEN_RECOVERY: [KeyCode; 4] = [
    KeyCode::ControlLeft,
    KeyCode::AltLeft,
    KeyCode::ShiftLeft,
    KeyCode::KeyR,
];

fn stop(app: &App) -> FocusStop {
    app.world().resource::<UiFocus>().stop
}

fn session(app: &App) -> Option<VerificationSession> {
    app.world().resource::<VerificationFlow>().session.clone()
}

fn state(app: &App) -> Option<VerificationState> {
    session(app).map(|session| session.state)
}

fn actions(app: &App) -> Vec<VerificationAction> {
    verification::view_model(app.world().resource::<VerificationFlow>()).actions
}

fn recovery_actions(app: &App) -> Vec<RecoveryAction> {
    recovery::view_model(app.world().resource::<RecoveryFlow>()).actions
}

fn wait_for_state(app: &mut App, wanted: impl Fn(&VerificationState) -> bool) {
    assert!(
        run_until(app, |w| {
            w.resource::<VerificationFlow>()
                .session
                .as_ref()
                .is_some_and(|session| wanted(&session.state))
        }),
        "state was {:?}",
        state(app)
    );
}

// ---- verification view model -----------------------------------------------------------------

fn flow_in(state: VerificationState, we_started: bool) -> VerificationFlow {
    VerificationFlow {
        session: Some(VerificationSession {
            other_user_id: "@bob:example.org".to_owned(),
            we_started,
            is_self: false,
            state,
        }),
        ..VerificationFlow::default()
    }
}

#[test]
fn with_no_flow_the_panel_offers_to_start_one() {
    let view = verification::view_model(&VerificationFlow::default());

    assert_eq!(
        view.actions,
        [VerificationAction::Start, VerificationAction::Close]
    );
    assert!(!view.lines.is_empty());
}

#[test]
fn an_incoming_request_names_the_user_and_offers_accept() {
    let view = verification::view_model(&flow_in(VerificationState::Requested, false));

    assert_eq!(
        view.actions,
        [
            VerificationAction::Accept,
            VerificationAction::Cancel,
            VerificationAction::Close
        ]
    );
    assert!(
        view.lines
            .iter()
            .any(|line| line.contains("@bob:example.org"))
    );
}

#[test]
fn emoji_are_listed_and_a_mismatch_is_the_first_choice() {
    let pairs = (0..7)
        .map(|n| (format!("S{n}"), format!("Name{n}")))
        .collect();
    let view = verification::view_model(&flow_in(VerificationState::ShowingEmoji(pairs), true));

    assert_eq!(
        view.actions,
        [
            VerificationAction::NoMatch,
            VerificationAction::Match,
            VerificationAction::Cancel,
            VerificationAction::Close
        ]
    );
    assert!(
        view.lines
            .iter()
            .any(|line| line.contains("S3") && line.contains("Name3"))
    );
}

#[test]
fn done_and_cancelled_say_so_and_offer_a_restart() {
    let done = verification::view_model(&flow_in(VerificationState::Done, true));
    assert!(done.lines.iter().any(|line| line.contains("verified")));
    assert_eq!(
        done.actions,
        [VerificationAction::Start, VerificationAction::Close]
    );

    let cancelled = verification::view_model(&flow_in(
        VerificationState::Cancelled {
            reason: "The emoji did not match.".to_owned(),
            by_us: true,
        },
        true,
    ));
    assert!(
        cancelled
            .lines
            .iter()
            .any(|line| line.contains("The emoji did not match."))
    );
}

#[test]
fn a_qr_code_is_reported_as_text_not_drawn() {
    let view = verification::view_model(&flow_in(VerificationState::ShowingQr(Vec::new()), true));

    assert!(view.lines.iter().any(|line| line.contains("QR")));
    assert_eq!(
        view.actions,
        [VerificationAction::Cancel, VerificationAction::Close]
    );
}

// ---- verification from the keyboard ----------------------------------------------------------

#[test]
fn an_incoming_request_opens_the_panel_and_the_keyboard_walks_it_to_done() {
    let client = fake();
    let mut app = signed_in_app(&client);
    client.receive_verification_request("@bob:example.org");

    wait_for_state(&mut app, |s| *s == VerificationState::Requested);
    // The panel opens on the frame after the request is seen.
    app.update();
    assert!(app.world().resource::<OpenPanels>().verification);
    assert_eq!(stop(&app), FocusStop::Verification);
    assert_eq!(actions(&app)[0], VerificationAction::Accept);

    tap(&mut app, &[KeyCode::Enter]);
    wait_for_state(&mut app, |s| matches!(s, VerificationState::Ready { .. }));
    assert_eq!(actions(&app)[0], VerificationAction::CompareEmoji);

    tap(&mut app, &[KeyCode::Enter]);
    wait_for_state(&mut app, |s| {
        matches!(s, VerificationState::ShowingEmoji(_))
    });

    // Enter on the first choice would be "they differ"; the user has to move to "match".
    tap(&mut app, &[KeyCode::ArrowDown]);
    tap(&mut app, &[KeyCode::Enter]);
    wait_for_state(&mut app, |s| *s == VerificationState::Done);
}

#[test]
fn enter_on_the_default_emoji_choice_cancels() {
    let client = fake();
    let mut app = signed_in_app(&client);
    client.receive_verification_request("@bob:example.org");
    wait_for_state(&mut app, |s| *s == VerificationState::Requested);
    tap(&mut app, &[KeyCode::Enter]);
    wait_for_state(&mut app, |s| matches!(s, VerificationState::Ready { .. }));
    tap(&mut app, &[KeyCode::Enter]);
    wait_for_state(&mut app, |s| {
        matches!(s, VerificationState::ShowingEmoji(_))
    });

    tap(&mut app, &[KeyCode::Enter]);

    wait_for_state(&mut app, |s| {
        matches!(s, VerificationState::Cancelled { .. })
    });
}

#[test]
fn the_shortcut_opens_the_panel_and_enter_starts_self_verification() {
    let mut app = signed_in_app(&fake());
    assert!(!app.world().resource::<OpenPanels>().verification);

    tap(&mut app, &OPEN_VERIFICATION);
    assert_eq!(stop(&app), FocusStop::Verification);
    assert_eq!(
        actions(&app),
        [VerificationAction::Start, VerificationAction::Close]
    );

    tap(&mut app, &[KeyCode::Enter]);
    wait_for_state(&mut app, |s| *s == VerificationState::Requested);
    let session = session(&app).expect("a session");
    assert!(session.we_started && session.is_self);
    assert_eq!(
        actions(&app),
        [VerificationAction::Cancel, VerificationAction::Close]
    );
}

#[test]
fn a_failed_start_is_shown_as_text_and_nothing_is_stuck() {
    let client = fake();
    let mut app = signed_in_app(&client);
    client.fail_next(Operation::Verify, "no other sessions");
    tap(&mut app, &OPEN_VERIFICATION);

    tap(&mut app, &[KeyCode::Enter]);

    assert!(run_until(&mut app, |w| w
        .resource::<VerificationFlow>()
        .error
        .is_some()));
    let flow = app.world().resource::<VerificationFlow>();
    assert!(!flow.starting && flow.session.is_none());
    let text = flow.error.as_ref().map(ToString::to_string).unwrap();
    assert!(text.contains("failed"), "{text}");
    assert!(
        !text.contains("no other sessions"),
        "the cause stays in the log"
    );
}

#[test]
fn close_hides_the_panel_and_returns_to_the_room_list() {
    let mut app = signed_in_app(&fake());
    tap(&mut app, &OPEN_VERIFICATION);
    tap(&mut app, &[KeyCode::ArrowDown]);
    assert_eq!(actions(&app)[1], VerificationAction::Close);

    tap(&mut app, &[KeyCode::Enter]);

    assert!(!app.world().resource::<OpenPanels>().verification);
    assert_eq!(stop(&app), FocusStop::RoomList);
}

#[test]
fn tab_reaches_each_open_panel_and_only_open_ones() {
    let mut app = signed_in_app(&fake());
    let closed = stops_with(true, false, *app.world().resource::<OpenPanels>());
    assert_eq!(closed, [FocusStop::RoomList]);

    tap(&mut app, &OPEN_VERIFICATION);
    tap(&mut app, &OPEN_RECOVERY);
    app.world_mut()
        .spawn((RecoveryInput, EditableText::new("")));
    tap(&mut app, &[KeyCode::Escape]);
    assert_eq!(stop(&app), FocusStop::RoomList);

    tap(&mut app, &[KeyCode::Tab]);
    assert_eq!(stop(&app), FocusStop::Verification);
    tap(&mut app, &[KeyCode::Tab]);
    assert_eq!(stop(&app), FocusStop::Recovery);
    assert!(app.world().resource::<InputFocus>().get().is_some());
    tap(&mut app, &[KeyCode::Tab]);
    assert_eq!(stop(&app), FocusStop::RoomList);
}

// ---- recovery view model ---------------------------------------------------------------------

fn flow_with(status: Option<EncryptionStatus>) -> RecoveryFlow {
    RecoveryFlow {
        status,
        ..RecoveryFlow::default()
    }
}

#[test]
fn lost_key_and_no_backup_says_older_history_is_unavailable() {
    let view = recovery::view_model(&flow_with(Some(status(
        RecoveryStatus::Disabled,
        BackupStatus::Disabled,
        OlderHistory::Unavailable,
    ))));

    assert!(
        view.lines
            .iter()
            .any(|line| line.contains("Older messages are unavailable"))
    );
    assert_eq!(view.actions, [RecoveryAction::SetUp, RecoveryAction::Close]);
    assert!(view.shows_input && !view.shows_key);
}

#[test]
fn a_device_missing_its_keys_offers_restore() {
    let view = recovery::view_model(&flow_with(Some(status(
        RecoveryStatus::Incomplete,
        BackupStatus::Disabled,
        OlderHistory::NeedsKey,
    ))));

    assert!(view.lines.iter().any(|line| line.contains("recovery key")));
    assert_eq!(
        view.actions,
        [RecoveryAction::Restore, RecoveryAction::Close]
    );
}

#[test]
fn a_fresh_key_is_the_only_thing_to_dismiss() {
    let flow = RecoveryFlow {
        new_key: Some(RecoveryKey::new(KEY.to_owned())),
        ..flow_with(None)
    };

    let view = recovery::view_model(&flow);

    assert!(view.shows_key && !view.shows_input);
    assert_eq!(view.actions, [RecoveryAction::Done]);
    assert!(
        view.lines.iter().all(|line| !line.contains("1111")),
        "the view model never carries the key"
    );
}

#[test]
fn an_enabled_backup_with_readable_history_says_so() {
    let view = recovery::view_model(&flow_with(Some(status(
        RecoveryStatus::Enabled,
        BackupStatus::Enabled {
            version: Some("3".to_owned()),
        },
        OlderHistory::Available,
    ))));

    assert!(view.lines.iter().any(|line| line.contains("can be read")));
    assert_eq!(view.actions, [RecoveryAction::Close]);
}

// ---- recovery from the keyboard --------------------------------------------------------------

fn set_status(client: &FakeClient, status: EncryptionStatus) {
    client.set_encryption_status(status);
}

fn app_with_status(client: &FakeClient, wanted: &EncryptionStatus) -> (App, Entity) {
    let mut app = signed_in_app(client);
    set_status(client, wanted.clone());
    app.world_mut()
        .write_message(elementium_app::client_bridge::RefreshEncryptionRequested);
    assert!(run_until(&mut app, |w| w
        .resource::<RecoveryFlow>()
        .status
        .as_ref()
        == Some(wanted)));
    let input = app
        .world_mut()
        .spawn((RecoveryInput, EditableText::new("")))
        .id();
    // A device missing its keys has the panel open already.
    if !app.world().resource::<OpenPanels>().recovery {
        tap(&mut app, &OPEN_RECOVERY);
    }
    assert_eq!(stop(&app), FocusStop::Recovery);
    (app, input)
}

fn input_text(app: &mut App) -> String {
    let mut query = app.world_mut().query::<(&RecoveryInput, &EditableText)>();
    query
        .iter(app.world())
        .next()
        .map(|(_, input)| input.value().to_string())
        .expect("an input")
}

fn type_into(app: &mut App, input: Entity, text: &str) {
    app.world_mut()
        .entity_mut(input)
        .insert(EditableText::new(text));
}

const fn disabled() -> EncryptionStatus {
    status(
        RecoveryStatus::Disabled,
        BackupStatus::Disabled,
        OlderHistory::Unavailable,
    )
}

const fn incomplete() -> EncryptionStatus {
    status(
        RecoveryStatus::Incomplete,
        BackupStatus::Disabled,
        OlderHistory::NeedsKey,
    )
}

#[test]
fn setup_shows_the_key_once_and_dismissing_it_drops_it() {
    let client = fake();
    let (mut app, _) = app_with_status(&client, &disabled());
    assert_eq!(recovery_actions(&app)[0], RecoveryAction::SetUp);

    tap(&mut app, &[KeyCode::Enter]);

    assert!(run_until(&mut app, |w| w
        .resource::<RecoveryFlow>()
        .new_key
        .is_some()));
    assert_eq!(recovery_actions(&app), [RecoveryAction::Done]);
    let shown = format!("{:?}", app.world().resource::<RecoveryFlow>());
    assert!(!shown.contains("EsTj"), "Debug redacts the key: {shown}");

    tap(&mut app, &[KeyCode::Enter]);

    assert!(app.world().resource::<RecoveryFlow>().new_key.is_none());
    assert!(run_until(&mut app, |w| {
        w.resource::<RecoveryFlow>()
            .status
            .as_ref()
            .is_some_and(|s| s.recovery == RecoveryStatus::Enabled)
    }));
}

#[test]
fn restore_takes_the_typed_key_clears_the_field_and_unlocks_history() {
    let client = fake();
    let (mut app, input) = app_with_status(&client, &incomplete());
    type_into(&mut app, input, KEY);
    assert_eq!(recovery_actions(&app)[0], RecoveryAction::Restore);

    tap(&mut app, &[KeyCode::Enter]);

    assert_eq!(input_text(&mut app), "", "cleared at hand-off");
    assert!(run_until(&mut app, |w| {
        let flow = w.resource::<RecoveryFlow>();
        flow.restored == 1
            && flow
                .status
                .as_ref()
                .is_some_and(|s| s.older_history == OlderHistory::Available)
    }));
}

fn pick(app: &mut App, action: RecoveryAction) {
    app.world_mut().write_message(RecoveryActionPicked(action));
    app.update();
}

#[test]
fn picking_restore_with_a_typed_key_restores_and_clears_the_field() {
    let client = fake();
    let (mut app, input) = app_with_status(&client, &incomplete());
    type_into(&mut app, input, KEY);

    pick(&mut app, RecoveryAction::Restore);

    assert_eq!(input_text(&mut app), "", "cleared at hand-off");
    assert!(run_until(&mut app, |w| w
        .resource::<RecoveryFlow>()
        .restored
        == 1));
}

#[test]
fn picking_close_hides_the_panel_and_returns_to_the_room_list() {
    let client = fake();
    let (mut app, input) = app_with_status(&client, &incomplete());
    type_into(&mut app, input, KEY);

    pick(&mut app, RecoveryAction::Close);

    assert!(!app.world().resource::<OpenPanels>().recovery);
    assert_eq!(stop(&app), FocusStop::RoomList);
    assert_eq!(input_text(&mut app), "", "nothing typed is left behind");
}

#[test]
fn an_action_the_panel_does_not_offer_is_ignored() {
    let client = fake();
    let (mut app, _) = app_with_status(&client, &incomplete());

    pick(&mut app, RecoveryAction::Done);
    pick(&mut app, RecoveryAction::SetUp);

    let flow = app.world().resource::<RecoveryFlow>();
    assert!(flow.busy.is_none(), "set-up is not on offer here");
    assert!(app.world().resource::<OpenPanels>().recovery);
}

#[test]
fn enter_restores_while_the_field_has_input_focus_after_a_click_elsewhere() {
    let client = fake();
    let (mut app, input) = app_with_status(&client, &incomplete());
    type_into(&mut app, input, KEY);
    app.world_mut()
        .insert_resource(InputFocus::from_entity(input));
    app.world_mut().resource_mut::<UiFocus>().stop = FocusStop::RoomList;

    tap(&mut app, &[KeyCode::Enter]);

    assert_eq!(input_text(&mut app), "", "cleared at hand-off");
    assert!(run_until(&mut app, |w| w
        .resource::<RecoveryFlow>()
        .restored
        == 1));
}

#[test]
fn up_and_down_move_the_selection_while_the_field_has_input_focus() {
    let client = fake();
    let (mut app, input) = app_with_status(&client, &incomplete());
    app.world_mut()
        .insert_resource(InputFocus::from_entity(input));
    app.world_mut().resource_mut::<UiFocus>().stop = FocusStop::RoomList;

    tap(&mut app, &[KeyCode::ArrowDown]);

    assert_eq!(
        app.world().resource::<recovery::RecoverySelection>().0,
        1,
        "Close, after Restore"
    );
}

#[test]
fn a_wrong_key_is_reported_as_text_and_the_field_is_still_cleared() {
    let client = fake();
    let (mut app, input) = app_with_status(&client, &incomplete());
    type_into(&mut app, input, "not the key");

    tap(&mut app, &[KeyCode::Enter]);

    assert!(run_until(&mut app, |w| w
        .resource::<RecoveryFlow>()
        .error
        .is_some()));
    let flow = app.world().resource::<RecoveryFlow>();
    assert!(matches!(
        flow.error,
        Some(ClientPortError::InvalidRecoveryKey)
    ));
    assert_eq!(flow.restored, 0);
    assert_eq!(input_text(&mut app), "");
}

#[test]
fn restoring_with_nothing_typed_says_what_is_missing() {
    let client = fake();
    let (mut app, _) = app_with_status(&client, &incomplete());

    tap(&mut app, &[KeyCode::Enter]);

    let flow = app.world().resource::<RecoveryFlow>();
    assert!(matches!(
        flow.error,
        Some(ClientPortError::EmptyRecoveryKey)
    ));
    assert!(flow.busy.is_none());
}

#[test]
fn the_passphrase_for_setup_is_cleared_once_handed_over() {
    let client = fake();
    let (mut app, input) = app_with_status(&client, &disabled());
    type_into(&mut app, input, "a passphrase");

    tap(&mut app, &[KeyCode::Enter]);

    assert_eq!(input_text(&mut app), "");
    assert!(run_until(&mut app, |w| w
        .resource::<RecoveryFlow>()
        .new_key
        .is_some()));
}

#[test]
fn secrets_never_show_in_debug_output() {
    let request = SetupRecoveryRequested {
        passphrase: Some(RecoveryKey::new("hunter-two-passphrase".to_owned())),
    };
    assert!(!format!("{request:?}").contains("hunter-two"));
}

// ---- the recovery prompt ---------------------------------------------------------------------

fn recovery_open(app: &App) -> bool {
    app.world().resource::<OpenPanels>().recovery
}

const fn enabled() -> EncryptionStatus {
    status(
        RecoveryStatus::Enabled,
        BackupStatus::Enabled { version: None },
        OlderHistory::Available,
    )
}

#[test]
fn a_device_missing_its_keys_opens_the_recovery_panel_by_itself() {
    let client = fake();
    set_status(&client, incomplete());

    let mut app = signed_in_app(&client);

    assert!(run_until(&mut app, recovery_open_world));
    assert_eq!(stop(&app), FocusStop::Recovery);
    assert_eq!(recovery_actions(&app)[0], RecoveryAction::Restore);
}

/// The status is often still Unknown when sign-in first reads it; the SDK settles it a moment
/// later. Seen 2026-11-30: a fresh device went Unknown -> Incomplete and was never prompted.
#[test]
fn a_device_found_missing_its_keys_after_sign_in_opens_the_recovery_panel() {
    let client = fake();
    set_status(
        &client,
        status(
            RecoveryStatus::Unknown,
            BackupStatus::Disabled,
            OlderHistory::Unknown,
        ),
    );
    let mut app = signed_in_app(&client);
    assert!(!recovery_open(&app));

    client.change_encryption_status(incomplete());

    assert!(run_until(&mut app, recovery_open_world));
    assert_eq!(
        app.world().resource::<RecoveryFlow>().status,
        Some(incomplete())
    );
}

fn recovery_open_world(world: &World) -> bool {
    world.resource::<OpenPanels>().recovery
}

#[test]
fn a_device_with_its_keys_is_not_prompted() {
    let client = fake();
    set_status(&client, enabled());

    let mut app = signed_in_app(&client);
    for _ in 0..10 {
        app.update();
    }

    assert!(!recovery_open(&app));
    assert_eq!(stop(&app), FocusStop::RoomList);
}

#[test]
fn a_closed_prompt_stays_closed_when_the_status_is_read_again() {
    let client = fake();
    set_status(&client, incomplete());
    let mut app = signed_in_app(&client);
    assert!(run_until(&mut app, recovery_open_world));

    tap(&mut app, &OPEN_RECOVERY);
    assert!(!recovery_open(&app));
    app.world_mut()
        .write_message(elementium_app::client_bridge::RefreshEncryptionRequested);
    for _ in 0..10 {
        app.update();
    }

    assert!(!recovery_open(&app), "asked once per sign-in");
}
