//! `KeyringBackend`'s open probe against an in-memory credential store that can stall and fail
//! on cue, never the OS keyring or D-Bus.
//!
//! `keyring_core` routes every `Entry` through one process-wide default store, so
//! this file is its own test binary with its own store. Each test files its entries under its
//! own service name, which also selects that test's fault plan.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::collections::HashMap;
use std::sync::{Arc, Barrier, Mutex, Once, OnceLock};
use std::thread;
use std::time::Duration;

use elementium_keyring::keyring_backend::{KeyringBackend, OpenRetry};
use keyring_core::api::{CredentialApi, CredentialStoreApi};
use keyring_core::{Credential, CredentialStore, Entry};

type Slots = HashMap<(String, String), Vec<u8>>;

/// What a service's entries do besides storing values.
#[derive(Default)]
struct Plan {
    /// Every probe entry stops here after writing and again after reading, until all the
    /// openers have reached the same step. Two launches of the app opening at once.
    lockstep: Option<Arc<Barrier>>,
    /// This many writes fail with a D-Bus style platform error before writes work.
    failing_writes: usize,
    /// Writes attempted, failed or not.
    writes: usize,
}

#[derive(Default)]
struct Fake {
    slots: Mutex<Slots>,
    plans: Mutex<HashMap<String, Plan>>,
}

fn fake() -> &'static Arc<Fake> {
    static FAKE: OnceLock<Arc<Fake>> = OnceLock::new();
    static INSTALL: Once = Once::new();
    let fake = FAKE.get_or_init(|| Arc::new(Fake::default()));
    INSTALL.call_once(|| {
        let store: Arc<CredentialStore> = Arc::new(MemStore {
            fake: Arc::clone(fake),
        });
        keyring_core::set_default_store(store);
    });
    fake
}

fn plan(service: &str, plan: Plan) {
    fake()
        .plans
        .lock()
        .unwrap()
        .insert(service.to_owned(), plan);
}

fn writes(service: &str) -> usize {
    fake()
        .plans
        .lock()
        .unwrap()
        .get(service)
        .map_or(0, |p| p.writes)
}

fn slots_of(service: &str) -> Vec<String> {
    fake()
        .slots
        .lock()
        .unwrap()
        .keys()
        .filter(|(s, _)| s == service)
        .map(|(_, user)| user.clone())
        .collect()
}

struct MemCredential {
    fake: Arc<Fake>,
    service: String,
    user: String,
}

impl MemCredential {
    fn slot(&self) -> (String, String) {
        (self.service.clone(), self.user.clone())
    }

    fn lockstep(&self) {
        let barrier = self
            .fake
            .plans
            .lock()
            .unwrap()
            .get(&self.service)
            .and_then(|p| p.lockstep.clone());
        if let Some(barrier) = barrier {
            barrier.wait();
        }
    }
}

fn platform_failure() -> keyring_core::Error {
    keyring_core::Error::PlatformFailure("Did not receive a reply".into())
}

impl CredentialApi for MemCredential {
    fn set_secret(&self, secret: &[u8]) -> keyring_core::Result<()> {
        let fail = {
            let mut plans = self.fake.plans.lock().unwrap();
            let plan = plans.entry(self.service.clone()).or_default();
            plan.writes = plan.writes.saturating_add(1);
            let fail = plan.failing_writes > 0;
            plan.failing_writes = plan.failing_writes.saturating_sub(1);
            drop(plans);
            fail
        };
        if fail {
            return Err(platform_failure());
        }
        self.fake
            .slots
            .lock()
            .unwrap()
            .insert(self.slot(), secret.to_vec());
        self.lockstep();
        Ok(())
    }

    fn get_secret(&self) -> keyring_core::Result<Vec<u8>> {
        let value = self
            .fake
            .slots
            .lock()
            .unwrap()
            .get(&self.slot())
            .cloned()
            .ok_or(keyring_core::Error::NoEntry);
        self.lockstep();
        value
    }

    fn delete_credential(&self) -> keyring_core::Result<()> {
        let removed = self.fake.slots.lock().unwrap().remove(&self.slot());
        match removed {
            Some(_) => Ok(()),
            None => Err(keyring_core::Error::NoEntry),
        }
    }

    fn get_credential(&self) -> keyring_core::Result<Option<Arc<Credential>>> {
        self.get_secret().map(|_| None)
    }

    fn get_specifiers(&self) -> Option<(String, String)> {
        Some(self.slot())
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

struct MemStore {
    fake: Arc<Fake>,
}

impl CredentialStoreApi for MemStore {
    fn vendor(&self) -> String {
        "in-memory test store".to_owned()
    }

    fn id(&self) -> String {
        "test".to_owned()
    }

    fn build(
        &self,
        service: &str,
        user: &str,
        _modifiers: Option<&HashMap<&str, &str>>,
    ) -> keyring_core::Result<Entry> {
        Ok(Entry::new_with_credential(Arc::new(MemCredential {
            fake: Arc::clone(&self.fake),
            service: service.to_owned(),
            user: user.to_owned(),
        })))
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

const NO_WAIT: OpenRetry = OpenRetry {
    attempts: 3,
    first_delay: Duration::ZERO,
};

/// Two launches that open the keyring at the same moment must both get it. With one shared
/// probe entry the second delete found nothing and that launch reported the keyring as broken,
/// which the app showed as "The saved session could not be read from the system keyring."
#[test]
fn launches_probing_at_the_same_moment_both_open_the_keyring() {
    const SERVICE: &str = "probe-lockstep";
    const OPENERS: usize = 4;
    fake();
    plan(
        SERVICE,
        Plan {
            lockstep: Some(Arc::new(Barrier::new(OPENERS))),
            ..Plan::default()
        },
    );

    let openers: Vec<_> = (0..OPENERS)
        .map(|_| thread::spawn(|| KeyringBackend::try_new_with_service(SERVICE).map(|_| ())))
        .collect();
    for opener in openers {
        opener
            .join()
            .expect("opener thread")
            .expect("every launch opens the keyring");
    }
    assert!(
        slots_of(SERVICE).is_empty(),
        "probes leave nothing behind: {:?}",
        slots_of(SERVICE)
    );
}

/// A D-Bus call that times out once (the keyring daemon still starting, or an unlock prompt
/// that took too long) must not cost the saved session.
#[test]
fn a_brief_keyring_failure_is_retried() {
    const SERVICE: &str = "probe-flaky";
    fake();
    plan(
        SERVICE,
        Plan {
            failing_writes: 2,
            ..Plan::default()
        },
    );

    KeyringBackend::try_open_with_retry(SERVICE, NO_WAIT).expect("third attempt opens");
    assert_eq!(
        writes(SERVICE),
        3,
        "two failed probe writes, then one that worked"
    );
}

/// Retrying stops at the limit and reports the keyring's own error.
#[test]
fn a_keyring_that_keeps_failing_is_reported_after_the_last_attempt() {
    const SERVICE: &str = "probe-down";
    fake();
    plan(
        SERVICE,
        Plan {
            failing_writes: usize::MAX,
            ..Plan::default()
        },
    );

    let error = KeyringBackend::try_open_with_retry(SERVICE, NO_WAIT)
        .err()
        .expect("never opens");
    assert_eq!(writes(SERVICE), 3, "exactly the configured attempts");
    assert!(
        error.to_string().contains("Did not receive a reply"),
        "the cause survives: {error}"
    );
}
