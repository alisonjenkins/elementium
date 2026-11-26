//! `init_logging` installs the redacting subscriber, which turns Bevy's own logger off. The
//! subscriber writes under the user's data directory and installs a process-global dispatcher,
//! so the check runs in a child process whose data directory is a tempdir. Linux only: there
//! `XDG_DATA_HOME` redirects `dirs::data_dir` without `unsafe` `set_var`.
#![cfg(target_os = "linux")]
// A test that cannot set itself up should stop loudly.
#![allow(clippy::expect_used, clippy::panic)]

use std::process::Command;

use bevy::log::LogPlugin;
use elementium_app::platform::{default_plugins, init_logging};
use elementium_types::product::DATA_DIR_NAME;

const CHILD_ENV: &str = "ELEMENTIUM_INIT_LOGGING_CHILD";
const CHILD_TEST: &str = "init_logging_in_child";

#[test]
fn init_logging_installs_the_redacting_subscriber_in_a_child_process() {
    // The child re-runs this binary with only `CHILD_TEST` selected; in the parent, do nothing.
    if std::env::var_os(CHILD_ENV).is_some() {
        return;
    }
    let data = tempfile::tempdir().expect("tempdir");
    let output = Command::new(std::env::current_exe().expect("test binary path"))
        .args(["--exact", CHILD_TEST, "--nocapture", "--test-threads=1"])
        .env(CHILD_ENV, "1")
        .env("XDG_DATA_HOME", data.path())
        .env_remove("RUST_LOG")
        .output()
        .expect("run child");
    assert!(
        output.status.success(),
        "child failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let log = data
        .path()
        .join(DATA_DIR_NAME)
        .join("logs")
        .join("elementium.log");
    assert!(log.exists(), "no log file at {}", log.display());
}

#[test]
fn init_logging_in_child() {
    // Runs only inside the child process started above.
    if std::env::var_os(CHILD_ENV).is_none() {
        return;
    }
    let logging = init_logging();
    let plugins = default_plugins(&logging);
    assert!(
        !plugins.enabled::<LogPlugin>(),
        "Bevy's logger is still on, so init_logging fell back to the degraded path"
    );
}
