//! The passphrase prompt's logic, headless, over a fake vault: first run creates, later runs
//! unlock, a wrong passphrase retries, forgetting starts over, and nothing else takes keys or
//! restores a session while the store is shut. No window, no browser.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::significant_drop_tightening,
    clippy::unwrap_used
)]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::text::EditableText;
use elementium_app::client_bridge::{
    AuthState, AutoRestoreRequested, ClientHandle, SignInRequested,
};
use elementium_app::client_port::{FakePort, Password};
use elementium_app::runtime::RuntimePlugin;
use elementium_app::ui::ChatLogicPlugin;
use elementium_app::ui::focus::{FocusStop, UiFocus};
use elementium_app::ui::passphrase::gate::{Mode, Stage, VaultError, VaultPort, Work};
use elementium_app::ui::passphrase::{
    ForgetSavedSession, PassphraseField, PassphraseGate, SubmitPassphrase, VaultHandle,
};
use elementium_app::ui::sign_in::{SignInField, SubmitSignIn};
use elementium_client::fake::FakeClient;
use elementium_platform::BoxFuture;

const PASSPHRASE: &str = "correct horse battery staple";

#[derive(Default)]
struct VaultState {
    /// The passphrase the store was created with.
    saved: Option<String>,
    unlocked: bool,
    forgets: u32,
}

/// A store that remembers one passphrase, as the browser's does.
#[derive(Clone, Default)]
struct FakeVault(Arc<Mutex<VaultState>>);

impl FakeVault {
    fn with_saved(passphrase: &str) -> Self {
        let vault = Self::default();
        vault.0.lock().unwrap().saved = Some(passphrase.to_owned());
        vault
    }

    fn state<R>(&self, read: impl FnOnce(&VaultState) -> R) -> R {
        read(&self.0.lock().unwrap())
    }
}

impl VaultPort for FakeVault {
    fn exists(&self) -> BoxFuture<'static, Result<bool, VaultError>> {
        let answer = self.state(|s| s.saved.is_some());
        Box::pin(async move { Ok(answer) })
    }

    fn create(&self, passphrase: Password) -> BoxFuture<'static, Result<(), VaultError>> {
        let state = Arc::clone(&self.0);
        Box::pin(async move {
            let mut state = state.lock().unwrap();
            if state.saved.is_some() {
                return Err(VaultError::AlreadyExists);
            }
            state.saved = Some(passphrase.expose().to_owned());
            state.unlocked = true;
            Ok(())
        })
    }

    fn unlock(&self, passphrase: Password) -> BoxFuture<'static, Result<(), VaultError>> {
        let state = Arc::clone(&self.0);
        Box::pin(async move {
            let mut state = state.lock().unwrap();
            match state.saved.as_deref() {
                None => Err(VaultError::Missing),
                Some(saved) if saved == passphrase.expose() => {
                    state.unlocked = true;
                    Ok(())
                }
                Some(_) => Err(VaultError::WrongPassphrase),
            }
        })
    }

    fn forget(&self) -> BoxFuture<'static, Result<(), VaultError>> {
        let state = Arc::clone(&self.0);
        Box::pin(async move {
            let mut state = state.lock().unwrap();
            state.saved = None;
            state.unlocked = false;
            state.forgets += 1;
            Ok(())
        })
    }
}

#[derive(Resource, Default)]
struct Restores(u32);

fn count_restores(mut requests: MessageReader<AutoRestoreRequested>, mut seen: ResMut<Restores>) {
    seen.0 += u32::try_from(requests.read().count()).unwrap();
}

fn app_over(vault: Option<&FakeVault>) -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, RuntimePlugin, ChatLogicPlugin))
        .insert_resource(ClientHandle::new(Arc::new(
            FakePort::new(FakeClient::new()),
        )))
        .init_resource::<Restores>()
        .add_systems(Update, count_restores);
    if let Some(vault) = vault {
        app.insert_resource(VaultHandle(Arc::new(vault.clone())));
    }
    app.init_resource::<ButtonInput<KeyCode>>();
    app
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

fn stage(app: &App) -> Stage {
    app.world()
        .get_resource::<PassphraseGate>()
        .map_or(Stage::Checking, |gate| gate.0.stage())
}

fn wait_for(app: &mut App, wanted: Stage) {
    assert!(
        run_until(app, |w| {
            w.get_resource::<PassphraseGate>()
                .is_some_and(|gate| gate.0.stage() == wanted)
        }),
        "stuck at {:?}, wanted {wanted:?}",
        stage(app)
    );
}

/// Replace the prompt's fields with ones holding these texts.
fn type_into(app: &mut App, passphrase: &str, confirm: &str) {
    let mut old = app
        .world_mut()
        .query_filtered::<Entity, With<PassphraseField>>();
    let old: Vec<_> = old.iter(app.world()).collect();
    for entity in old {
        app.world_mut().despawn(entity);
    }
    app.world_mut()
        .spawn((PassphraseField::Passphrase, EditableText::new(passphrase)));
    app.world_mut()
        .spawn((PassphraseField::Confirm, EditableText::new(confirm)));
}

fn field_text(app: &mut App, wanted: PassphraseField) -> String {
    let mut query = app.world_mut().query::<(&PassphraseField, &EditableText)>();
    query
        .iter(app.world())
        .find(|(field, _)| **field == wanted)
        .map(|(_, input)| input.value().to_string())
        .expect("a field")
}

fn submit(app: &mut App) {
    app.world_mut().write_message(SubmitPassphrase);
    app.update();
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
fn a_first_run_asks_to_create_and_a_mismatch_is_refused() {
    let vault = FakeVault::default();
    let mut app = app_over(Some(&vault));
    wait_for(&mut app, Stage::Ask(Mode::Create));

    type_into(&mut app, PASSPHRASE, "something else");
    submit(&mut app);

    assert_eq!(stage(&app), Stage::Ask(Mode::Create));
    let gate = &app.world().resource::<PassphraseGate>().0;
    assert_eq!(
        gate.error().map(|e| e.to_string()).as_deref(),
        Some("The two passphrases are not the same.")
    );
    assert!(vault.state(|s| s.saved.is_none()));
}

#[test]
fn an_empty_passphrase_is_refused() {
    let vault = FakeVault::default();
    let mut app = app_over(Some(&vault));
    wait_for(&mut app, Stage::Ask(Mode::Create));

    type_into(&mut app, "", "");
    submit(&mut app);

    assert_eq!(stage(&app), Stage::Ask(Mode::Create));
    assert!(vault.state(|s| s.saved.is_none()));
}

#[test]
fn matching_passphrases_create_the_store_clear_the_fields_and_open_the_gate() {
    let vault = FakeVault::default();
    let mut app = app_over(Some(&vault));
    wait_for(&mut app, Stage::Ask(Mode::Create));

    type_into(&mut app, PASSPHRASE, PASSPHRASE);
    submit(&mut app);
    assert_eq!(field_text(&mut app, PassphraseField::Passphrase), "");
    assert_eq!(field_text(&mut app, PassphraseField::Confirm), "");
    wait_for(&mut app, Stage::Open);

    assert_eq!(
        vault.state(|s| s.saved.clone()).as_deref(),
        Some(PASSPHRASE)
    );
    assert!(vault.state(|s| s.unlocked));
}

#[test]
fn a_later_run_unlocks_and_a_wrong_passphrase_can_be_retried() {
    let vault = FakeVault::with_saved(PASSPHRASE);
    let mut app = app_over(Some(&vault));
    wait_for(&mut app, Stage::Ask(Mode::Unlock));

    type_into(&mut app, "not it", "");
    submit(&mut app);
    wait_for(&mut app, Stage::Ask(Mode::Unlock));
    let shown = app
        .world()
        .resource::<PassphraseGate>()
        .0
        .error()
        .map(|e| e.to_string());
    assert!(shown.is_some_and(|text| text.contains("does not open")));
    assert!(!vault.state(|s| s.unlocked));

    type_into(&mut app, PASSPHRASE, "");
    submit(&mut app);
    wait_for(&mut app, Stage::Open);
    assert!(vault.state(|s| s.unlocked));
}

#[test]
fn forgetting_deletes_the_store_and_asks_for_a_new_passphrase() {
    let vault = FakeVault::with_saved(PASSPHRASE);
    let mut app = app_over(Some(&vault));
    wait_for(&mut app, Stage::Ask(Mode::Unlock));

    app.world_mut().write_message(ForgetSavedSession);
    app.update();
    assert_eq!(stage(&app), Stage::Working(Work::Forgetting));
    wait_for(&mut app, Stage::Ask(Mode::Create));
    assert_eq!(vault.state(|s| s.forgets), 1);
    assert!(vault.state(|s| s.saved.is_none()));

    type_into(&mut app, "a new one", "a new one");
    submit(&mut app);
    wait_for(&mut app, Stage::Open);
    assert_eq!(
        vault.state(|s| s.saved.clone()).as_deref(),
        Some("a new one")
    );
}

#[test]
fn the_saved_session_is_restored_once_and_only_after_the_store_opens() {
    let vault = FakeVault::with_saved(PASSPHRASE);
    let mut app = app_over(Some(&vault));
    wait_for(&mut app, Stage::Ask(Mode::Unlock));
    for _ in 0..3 {
        app.update();
    }
    assert_eq!(app.world().resource::<Restores>().0, 0);

    type_into(&mut app, PASSPHRASE, "");
    submit(&mut app);
    wait_for(&mut app, Stage::Open);
    for _ in 0..3 {
        app.update();
    }
    assert_eq!(app.world().resource::<Restores>().0, 1);
}

#[test]
fn the_sign_in_form_does_nothing_while_the_store_is_shut() {
    let vault = FakeVault::with_saved(PASSPHRASE);
    let mut app = app_over(Some(&vault));
    for (field, text) in [
        (SignInField::Homeserver, "https://example.org"),
        (SignInField::Username, "@someone:example.org"),
        (SignInField::Password, "pw"),
    ] {
        app.world_mut().spawn((field, EditableText::new(text)));
    }
    wait_for(&mut app, Stage::Ask(Mode::Unlock));

    app.world_mut().write_message(SubmitSignIn);
    tap(&mut app, KeyCode::Enter);
    for _ in 0..3 {
        app.update();
    }

    assert!(matches!(
        app.world().resource::<AuthState>(),
        AuthState::SignedOut
    ));
    let requests = app.world().resource::<Messages<SignInRequested>>();
    assert_eq!(requests.len(), 0);
}

#[test]
fn keys_go_to_the_prompt_fields_and_tab_walks_them_while_the_store_is_shut() {
    let vault = FakeVault::default();
    let mut app = app_over(Some(&vault));
    type_into(&mut app, "", "");
    let server = app
        .world_mut()
        .spawn((SignInField::Homeserver, EditableText::new("")))
        .id();
    app.world_mut()
        .resource_mut::<InputFocus>()
        .set(server, bevy::input_focus::FocusCause::Navigated);
    wait_for(&mut app, Stage::Ask(Mode::Create));
    app.update();

    assert_eq!(
        app.world().resource::<UiFocus>().stop,
        FocusStop::Passphrase
    );
    let focused = app.world().resource::<InputFocus>().get();
    assert!(focused.is_some_and(|entity| entity != server));

    for want in [
        FocusStop::PassphraseConfirm,
        FocusStop::PassphraseSubmit,
        FocusStop::Passphrase,
    ] {
        tap(&mut app, KeyCode::Tab);
        assert_eq!(app.world().resource::<UiFocus>().stop, want);
    }
    tap(&mut app, KeyCode::Tab);
    tap(&mut app, KeyCode::Tab);
    assert_eq!(
        app.world().resource::<UiFocus>().stop,
        FocusStop::PassphraseSubmit
    );
}

fn stop_of(app: &App) -> FocusStop {
    app.world().resource::<UiFocus>().stop
}

#[test]
fn tab_reaches_the_unlock_and_forget_buttons_and_shift_tab_walks_back() {
    let vault = FakeVault::with_saved(PASSPHRASE);
    let mut app = app_over(Some(&vault));
    wait_for(&mut app, Stage::Ask(Mode::Unlock));
    type_into(&mut app, "", "");
    app.update();
    assert_eq!(stop_of(&app), FocusStop::Passphrase);

    for want in [
        FocusStop::PassphraseSubmit,
        FocusStop::PassphraseForget,
        FocusStop::Passphrase,
    ] {
        tap(&mut app, KeyCode::Tab);
        assert_eq!(stop_of(&app), want);
    }
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::ShiftLeft);
    tap(&mut app, KeyCode::Tab);
    assert_eq!(stop_of(&app), FocusStop::PassphraseForget);
    assert_eq!(app.world().resource::<InputFocus>().get(), None);
}

#[test]
fn space_on_the_unlock_button_submits_the_passphrase() {
    let vault = FakeVault::with_saved(PASSPHRASE);
    let mut app = app_over(Some(&vault));
    wait_for(&mut app, Stage::Ask(Mode::Unlock));
    type_into(&mut app, PASSPHRASE, "");
    app.update();
    tap(&mut app, KeyCode::Tab);
    assert_eq!(stop_of(&app), FocusStop::PassphraseSubmit);

    tap(&mut app, KeyCode::Space);

    wait_for(&mut app, Stage::Open);
}

#[test]
fn enter_on_the_forget_button_forgets_the_saved_sign_in_only() {
    let vault = FakeVault::with_saved(PASSPHRASE);
    let mut app = app_over(Some(&vault));
    wait_for(&mut app, Stage::Ask(Mode::Unlock));
    type_into(&mut app, PASSPHRASE, "");
    app.update();
    tap(&mut app, KeyCode::Tab);
    tap(&mut app, KeyCode::Tab);
    assert_eq!(stop_of(&app), FocusStop::PassphraseForget);

    tap(&mut app, KeyCode::Enter);

    wait_for(&mut app, Stage::Ask(Mode::Create));
    assert_eq!(vault.state(|s| s.forgets), 1);
}

#[test]
fn enter_in_a_prompt_field_submits_it() {
    let vault = FakeVault::with_saved(PASSPHRASE);
    let mut app = app_over(Some(&vault));
    wait_for(&mut app, Stage::Ask(Mode::Unlock));
    type_into(&mut app, PASSPHRASE, "");
    app.update();
    assert_eq!(
        app.world().resource::<UiFocus>().stop,
        FocusStop::Passphrase
    );

    tap(&mut app, KeyCode::Enter);

    wait_for(&mut app, Stage::Open);
}

#[test]
fn opening_the_store_hands_the_keys_back_to_the_sign_in_form() {
    let vault = FakeVault::with_saved(PASSPHRASE);
    let mut app = app_over(Some(&vault));
    app.world_mut()
        .spawn((SignInField::Homeserver, EditableText::new("")));
    wait_for(&mut app, Stage::Ask(Mode::Unlock));
    type_into(&mut app, PASSPHRASE, "");
    submit(&mut app);
    wait_for(&mut app, Stage::Open);
    app.update();

    assert_eq!(
        app.world().resource::<UiFocus>().stop,
        FocusStop::Homeserver
    );
}

#[test]
fn without_a_vault_there_is_no_prompt_and_the_form_is_not_held_back() {
    let mut app = app_over(None);
    for _ in 0..3 {
        app.update();
    }
    assert!(app.world().get_resource::<PassphraseGate>().is_none());
    assert_eq!(app.world().resource::<Restores>().0, 0);
}
