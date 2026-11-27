//! What the passphrase prompt asks and answers, with no Bevy in it.
//!
//! [`Gate`] is the state machine: it starts by asking the store whether one exists, asks for a
//! new passphrase (twice) or the saved one, and reports what each attempt did. [`VaultPort`] is
//! the store as the prompt sees it. The browser's implementation lives with the browser's
//! secret store; tests use a fake.
//!
//! Secrets: a passphrase lives in a [`Password`] from the moment [`Gate::submit`] receives it
//! until the port call that uses it ends. The gate never keeps one, and nothing here logs one.

use elementium_platform::BoxFuture;

use crate::client_port::Password;

/// Why the vault did not do what was asked. The messages are what the user reads, so they
/// say what to do; the cause behind a [`VaultError::Storage`] is logged by the port.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum VaultError {
    #[error("That passphrase does not open the saved sign-in. Try again.")]
    WrongPassphrase,
    #[error("A saved sign-in already exists. Enter its passphrase.")]
    AlreadyExists,
    #[error("There is no saved sign-in. Choose a passphrase to create one.")]
    Missing,
    #[error("The saved sign-in is damaged. Forget it to start again.")]
    Damaged,
    #[error("The browser would not let Elementium reach its storage.")]
    Storage,
}

/// The store behind the prompt. Each call takes the passphrase by value and drops it when the
/// call is done.
pub trait VaultPort: Send + Sync {
    /// Whether a store has been created in this browser.
    fn exists(&self) -> BoxFuture<'static, Result<bool, VaultError>>;

    /// Create the store under `passphrase` and open it.
    fn create(&self, passphrase: Password) -> BoxFuture<'static, Result<(), VaultError>>;

    /// Open the existing store with `passphrase`.
    fn unlock(&self, passphrase: Password) -> BoxFuture<'static, Result<(), VaultError>>;

    /// Delete the store and everything in it.
    fn forget(&self) -> BoxFuture<'static, Result<(), VaultError>>;
}

/// Which question the prompt asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// First run: choose a passphrase and repeat it.
    Create,
    /// A later run: enter the passphrase chosen before.
    Unlock,
}

/// What the user is waiting for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Work {
    Opening(Mode),
    Forgetting,
}

/// Where the prompt stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// Asking the store whether one exists.
    Checking,
    /// The store could not be asked; [`Gate::retry`] asks again.
    Unavailable,
    /// Waiting for the user's passphrase.
    Ask(Mode),
    /// A store call is running.
    Working(Work),
    /// The store is open; the app goes on to sign in.
    Open,
}

/// What is wrong with the latest attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum GateError {
    #[error("Enter a passphrase.")]
    Empty,
    #[error("The two passphrases are not the same.")]
    Mismatch,
    #[error(transparent)]
    Vault(#[from] VaultError),
}

/// A passphrase to hand to the store.
#[derive(Debug)]
pub struct Attempt {
    pub mode: Mode,
    pub passphrase: Password,
}

/// The prompt's state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gate {
    stage: Stage,
    error: Option<GateError>,
}

impl Default for Gate {
    fn default() -> Self {
        Self::new()
    }
}

impl Gate {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            stage: Stage::Checking,
            error: None,
        }
    }

    #[must_use]
    pub const fn stage(&self) -> Stage {
        self.stage
    }

    #[must_use]
    pub const fn error(&self) -> Option<GateError> {
        self.error
    }

    #[must_use]
    pub const fn is_open(&self) -> bool {
        matches!(self.stage, Stage::Open)
    }

    /// The store answered whether it exists.
    pub fn probed(&mut self, answer: Result<bool, VaultError>) {
        if self.stage != Stage::Checking {
            return;
        }
        match answer {
            Ok(exists) => {
                self.stage = Stage::Ask(if exists { Mode::Unlock } else { Mode::Create });
                self.error = None;
            }
            Err(error) => {
                self.stage = Stage::Unavailable;
                self.error = Some(error.into());
            }
        }
    }

    /// Ask the store again after it could not be reached. True when a new probe is due.
    pub fn retry(&mut self) -> bool {
        if self.stage != Stage::Unavailable {
            return false;
        }
        *self = Self::new();
        true
    }

    /// The user submitted what they typed. Returns the attempt to run, or `None` when the
    /// form is not ready (the reason is in [`Gate::error`]) or no question is open.
    ///
    /// Both texts go into [`Password`]s first, so every early return wipes them.
    pub fn submit(&mut self, passphrase: String, confirm: String) -> Option<Attempt> {
        let passphrase = Password::new(passphrase);
        let confirm = Password::new(confirm);
        let Stage::Ask(mode) = self.stage else {
            return None;
        };
        if passphrase.is_empty() {
            self.error = Some(GateError::Empty);
            return None;
        }
        if mode == Mode::Create && passphrase.expose() != confirm.expose() {
            self.error = Some(GateError::Mismatch);
            return None;
        }
        self.stage = Stage::Working(Work::Opening(mode));
        self.error = None;
        Some(Attempt { mode, passphrase })
    }

    /// The store finished the attempt [`Gate::submit`] returned.
    pub fn opened(&mut self, result: Result<(), VaultError>) {
        let Stage::Working(Work::Opening(mode)) = self.stage else {
            return;
        };
        match result {
            Ok(()) => {
                self.stage = Stage::Open;
                self.error = None;
            }
            // Another tab got there first: the passphrase now has to match the saved one.
            Err(error @ VaultError::AlreadyExists) => {
                self.stage = Stage::Ask(Mode::Unlock);
                self.error = Some(error.into());
            }
            // The saved sign-in is gone (forgotten in another tab): start afresh.
            Err(error @ VaultError::Missing) => {
                self.stage = Stage::Ask(Mode::Create);
                self.error = Some(error.into());
            }
            Err(error) => {
                self.stage = Stage::Ask(mode);
                self.error = Some(error.into());
            }
        }
    }

    /// The user asked to forget the saved sign-in. True when the store should delete it.
    pub fn forget(&mut self) -> bool {
        if self.stage != Stage::Ask(Mode::Unlock) {
            return false;
        }
        self.stage = Stage::Working(Work::Forgetting);
        self.error = None;
        true
    }

    /// The store finished the delete [`Gate::forget`] asked for.
    pub fn forgot(&mut self, result: Result<(), VaultError>) {
        if self.stage != Stage::Working(Work::Forgetting) {
            return;
        }
        match result {
            Ok(()) => {
                self.stage = Stage::Ask(Mode::Create);
                self.error = None;
            }
            Err(error) => {
                self.stage = Stage::Ask(Mode::Unlock);
                self.error = Some(error.into());
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn asking(mode: Mode) -> Gate {
        let mut gate = Gate::new();
        gate.probed(Ok(mode == Mode::Unlock));
        gate
    }

    #[test]
    fn a_missing_store_asks_to_create_and_a_present_one_to_unlock() {
        assert_eq!(asking(Mode::Create).stage(), Stage::Ask(Mode::Create));
        assert_eq!(asking(Mode::Unlock).stage(), Stage::Ask(Mode::Unlock));
    }

    #[test]
    fn a_store_that_cannot_be_probed_can_be_asked_again() {
        let mut gate = Gate::new();
        gate.probed(Err(VaultError::Storage));
        assert_eq!(gate.stage(), Stage::Unavailable);
        assert_eq!(gate.error(), Some(VaultError::Storage.into()));
        assert!(gate.retry());
        assert_eq!(gate.stage(), Stage::Checking);
        assert_eq!(gate.error(), None);
        assert!(!gate.retry());
    }

    #[test]
    fn create_refuses_an_empty_passphrase() {
        let mut gate = asking(Mode::Create);
        assert!(gate.submit(String::new(), String::new()).is_none());
        assert_eq!(gate.error(), Some(GateError::Empty));
        assert_eq!(gate.stage(), Stage::Ask(Mode::Create));
    }

    #[test]
    fn create_refuses_two_passphrases_that_differ() {
        let mut gate = asking(Mode::Create);
        assert!(gate.submit("one".into(), "two".into()).is_none());
        assert_eq!(gate.error(), Some(GateError::Mismatch));
        assert_eq!(gate.stage(), Stage::Ask(Mode::Create));
    }

    #[test]
    fn create_with_matching_passphrases_starts_work_and_opens() {
        let mut gate = asking(Mode::Create);
        let attempt = gate.submit("one".into(), "one".into()).unwrap();
        assert_eq!(attempt.mode, Mode::Create);
        assert_eq!(attempt.passphrase.expose(), "one");
        assert_eq!(gate.stage(), Stage::Working(Work::Opening(Mode::Create)));
        gate.opened(Ok(()));
        assert!(gate.is_open());
    }

    #[test]
    fn unlock_ignores_the_confirmation_field() {
        let mut gate = asking(Mode::Unlock);
        let attempt = gate.submit("one".into(), "different".into()).unwrap();
        assert_eq!(attempt.mode, Mode::Unlock);
    }

    #[test]
    fn unlock_refuses_an_empty_passphrase() {
        let mut gate = asking(Mode::Unlock);
        assert!(gate.submit(String::new(), "x".into()).is_none());
        assert_eq!(gate.error(), Some(GateError::Empty));
    }

    #[test]
    fn a_wrong_passphrase_shows_an_error_and_allows_a_retry() {
        let mut gate = asking(Mode::Unlock);
        gate.submit("nope".into(), String::new()).unwrap();
        gate.opened(Err(VaultError::WrongPassphrase));
        assert_eq!(gate.stage(), Stage::Ask(Mode::Unlock));
        assert_eq!(gate.error(), Some(VaultError::WrongPassphrase.into()));
        let retry = gate.submit("right".into(), String::new());
        assert!(retry.is_some());
        assert_eq!(gate.error(), None);
        gate.opened(Ok(()));
        assert!(gate.is_open());
    }

    #[test]
    fn a_create_that_finds_a_store_falls_back_to_unlock() {
        let mut gate = asking(Mode::Create);
        gate.submit("one".into(), "one".into()).unwrap();
        gate.opened(Err(VaultError::AlreadyExists));
        assert_eq!(gate.stage(), Stage::Ask(Mode::Unlock));
    }

    #[test]
    fn an_unlock_that_finds_no_store_falls_back_to_create() {
        let mut gate = asking(Mode::Unlock);
        gate.submit("one".into(), String::new()).unwrap();
        gate.opened(Err(VaultError::Missing));
        assert_eq!(gate.stage(), Stage::Ask(Mode::Create));
    }

    #[test]
    fn a_storage_failure_returns_to_the_same_question() {
        let mut gate = asking(Mode::Create);
        gate.submit("one".into(), "one".into()).unwrap();
        gate.opened(Err(VaultError::Storage));
        assert_eq!(gate.stage(), Stage::Ask(Mode::Create));
        assert_eq!(gate.error(), Some(VaultError::Storage.into()));
    }

    #[test]
    fn submits_while_working_or_open_are_ignored() {
        let mut gate = asking(Mode::Unlock);
        gate.submit("one".into(), String::new()).unwrap();
        assert!(gate.submit("two".into(), String::new()).is_none());
        gate.opened(Ok(()));
        assert!(gate.submit("two".into(), String::new()).is_none());
        assert!(gate.is_open());
    }

    #[test]
    fn forgetting_deletes_and_goes_to_create() {
        let mut gate = asking(Mode::Unlock);
        gate.submit("nope".into(), String::new()).unwrap();
        gate.opened(Err(VaultError::WrongPassphrase));
        assert!(gate.forget());
        assert_eq!(gate.stage(), Stage::Working(Work::Forgetting));
        gate.forgot(Ok(()));
        assert_eq!(gate.stage(), Stage::Ask(Mode::Create));
        assert_eq!(gate.error(), None);
    }

    #[test]
    fn a_failed_forget_returns_to_unlock_with_the_reason() {
        let mut gate = asking(Mode::Unlock);
        assert!(gate.forget());
        gate.forgot(Err(VaultError::Storage));
        assert_eq!(gate.stage(), Stage::Ask(Mode::Unlock));
        assert_eq!(gate.error(), Some(VaultError::Storage.into()));
    }

    #[test]
    fn forget_is_only_offered_when_unlocking() {
        assert!(!asking(Mode::Create).forget());
        assert!(!Gate::new().forget());
    }

    #[test]
    fn an_error_names_what_to_do_and_a_passphrase_is_never_printed() {
        let text = GateError::from(VaultError::WrongPassphrase).to_string();
        assert!(text.contains("Try again"));
        let attempt = asking(Mode::Unlock)
            .submit("hunter2".into(), String::new())
            .unwrap();
        assert!(!format!("{attempt:?}").contains("hunter2"));
    }
}
