//! The sign-in panel: homeserver, user name and password fields (T078).
//!
//! The logic ([`SignInPlugin`]) works on plain components and messages, so tests drive it
//! without a window. The view ([`SignInViewPlugin`]) builds the fields as Bevy `EditableText`
//! widgets on a texture-backed panel.
//!
//! The password never leaves memory it owns: [`submit_sign_in`] moves it into a
//! [`SignInRequested`] (whose `Debug` hides it) and clears the field in the same frame. Bevy's
//! text widget has no password mode, so the view draws the password field's text
//! transparent and shows bullets beside it. The widget's own buffer is Bevy's, and
//! clearing it does not overwrite its old bytes; that is a known limit.

mod view;

use bevy::prelude::*;
use bevy::text::EditableText;

use crate::client_bridge::{AuthState, SignInRequested, SsoSignInRequested};
use crate::client_port::{Password, PasswordSignIn, SsoSignIn};
use crate::ui::focus::{FocusSet, FocusStop, UiFocus};
use crate::ui::passphrase::vault_open;

pub use view::{DEFAULT_SERVER, RememberedServer, SignInViewPlugin, initial_server};

/// Which field an `EditableText` is.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignInField {
    Homeserver,
    Username,
    Password,
}

/// Ask for the form to be submitted: the button, or Enter in a field.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct SubmitSignIn;

/// Ask to sign in with the server's single sign-on: the button beside the password one, or
/// Ctrl+Enter in a field.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct SubmitSso;

/// What is missing from the form. Shown as text under it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FormError {
    #[error("Enter the address of your Matrix server.")]
    MissingHomeserver,
    #[error("Enter your user name.")]
    MissingUsername,
    #[error("Enter your password.")]
    MissingPassword,
}

/// The form's own problem with the latest submit, if any. Sign-in failures are in
/// [`SignInError`].
#[derive(Resource, Debug, Default)]
pub struct SignInFormError(pub Option<FormError>);

/// Check the form and build the request. The first missing field is reported.
///
/// # Errors
/// [`FormError`] naming the first empty field.
pub fn validate(
    homeserver: &str,
    username: &str,
    password: String,
) -> Result<PasswordSignIn, FormError> {
    // Wrap the password first so every early return below zeroes it.
    let password = Password::new(password);
    let homeserver = homeserver.trim();
    let username = username.trim();
    if homeserver.is_empty() {
        return Err(FormError::MissingHomeserver);
    }
    if username.is_empty() {
        return Err(FormError::MissingUsername);
    }
    if password.is_empty() {
        return Err(FormError::MissingPassword);
    }
    Ok(PasswordSignIn {
        homeserver: homeserver.to_owned(),
        username: username.to_owned(),
        password,
    })
}

/// Check the server field and build the single sign-on request. The other fields are not
/// needed: the user types them into their identity provider's page.
///
/// # Errors
/// [`FormError::MissingHomeserver`] when the field is empty.
pub fn validate_sso(homeserver: &str) -> Result<SsoSignIn, FormError> {
    let homeserver = homeserver.trim();
    if homeserver.is_empty() {
        return Err(FormError::MissingHomeserver);
    }
    Ok(SsoSignIn {
        homeserver: homeserver.to_owned(),
    })
}

/// The text shown in place of a password of `chars` characters.
#[must_use]
pub fn mask(chars: usize) -> String {
    "\u{2022}".repeat(chars)
}

/// The form logic: submit handling. No rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct SignInPlugin;

impl Plugin for SignInPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<SubmitSignIn>()
            .add_message::<SubmitSso>()
            .init_resource::<SignInFormError>()
            .add_systems(
                Update,
                (
                    (enter_submits, press_focused_button)
                        .run_if(resource_exists::<ButtonInput<KeyCode>>),
                    submit_sign_in,
                    submit_sso,
                )
                    .chain()
                    .after(FocusSet)
                    .run_if(vault_open),
            );
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn enter_submits(
    keys: Res<ButtonInput<KeyCode>>,
    focus: Res<UiFocus>,
    mut submit: MessageWriter<SubmitSignIn>,
    mut sso: MessageWriter<SubmitSso>,
) {
    if !focus.stop.is_sign_in_field() || !keys.just_pressed(KeyCode::Enter) {
        return;
    }
    // Ctrl+Enter is the keyboard's way to the SSO button.
    if keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]) {
        sso.write(SubmitSso);
    } else {
        submit.write(SubmitSignIn);
    }
}

/// Enter or Space on a focused button presses that button and nothing else.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn press_focused_button(
    keys: Res<ButtonInput<KeyCode>>,
    focus: Res<UiFocus>,
    mut submit: MessageWriter<SubmitSignIn>,
    mut sso: MessageWriter<SubmitSso>,
) {
    if !keys.any_just_pressed([KeyCode::Enter, KeyCode::Space]) {
        return;
    }
    match focus.stop {
        FocusStop::SignInButton => {
            submit.write(SubmitSignIn);
        }
        FocusStop::SignInSsoButton => {
            sso.write(SubmitSso);
        }
        _ => {}
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "sign_in.submit", skip_all)]
fn submit_sign_in(
    mut submits: MessageReader<SubmitSignIn>,
    mut fields: Query<(&SignInField, &mut EditableText)>,
    auth: Res<AuthState>,
    mut requests: MessageWriter<SignInRequested>,
    mut form_error: ResMut<SignInFormError>,
) {
    if submits.read().count() == 0 || matches!(*auth, AuthState::SigningIn | AuthState::SigningOut)
    {
        return;
    }
    let mut homeserver = String::new();
    let mut username = String::new();
    let mut password = String::new();
    for (field, input) in &fields {
        match field {
            SignInField::Homeserver => homeserver = input.value().to_string(),
            SignInField::Username => username = input.value().to_string(),
            SignInField::Password => password = input.value().to_string(),
        }
    }
    match validate(&homeserver, &username, password) {
        Ok(request) => {
            form_error.0 = None;
            requests.write(SignInRequested(request));
            // Handed over: the field no longer holds it.
            for (field, mut input) in &mut fields {
                if *field == SignInField::Password {
                    input.clear();
                }
            }
        }
        Err(error) => form_error.0 = Some(error),
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "sign_in.submit_sso", skip_all)]
fn submit_sso(
    mut submits: MessageReader<SubmitSso>,
    fields: Query<(&SignInField, &EditableText)>,
    auth: Res<AuthState>,
    mut requests: MessageWriter<SsoSignInRequested>,
    mut form_error: ResMut<SignInFormError>,
) {
    // Not while signing in: a press then replaces a single sign-on still waiting on the browser,
    // and the client bridge decides that.
    if submits.read().count() == 0 || matches!(*auth, AuthState::SigningOut) {
        return;
    }
    let homeserver = fields
        .iter()
        .find(|(field, _)| **field == SignInField::Homeserver)
        .map(|(_, input)| input.value().to_string())
        .unwrap_or_default();
    match validate_sso(&homeserver) {
        Ok(request) => {
            form_error.0 = None;
            requests.write(SsoSignInRequested(request));
        }
        Err(error) => form_error.0 = Some(error),
    }
}
