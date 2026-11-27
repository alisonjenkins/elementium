//! Dropping the `Executor` does not wait for a task that is still running (app exit must not
//! block on network work). constitution III.
#![cfg(not(target_arch = "wasm32"))]
// A test that cannot set itself up should stop loudly.
#![allow(clippy::expect_used, clippy::panic)]

use std::sync::mpsc;
use std::time::Duration;

use elementium_app::platform::Executor;

#[test]
fn dropping_the_executor_does_not_wait_for_a_blocked_task() {
    let executor = Executor::new().expect("executor");
    let (started_tx, started_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();

    executor.spawn(async move {
        let _ = started_tx.send(());
        // Holds a runtime worker until the test releases it, so a drop that joins the
        // workers cannot finish before then.
        let _ = release_rx.recv();
    });
    started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the task never started");

    let (dropped_tx, dropped_rx) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        drop(executor);
        let _ = dropped_tx.send(());
    });
    let finished = dropped_rx.recv_timeout(Duration::from_secs(2)).is_ok();

    // Release the task whatever happened, so the helper thread can always finish.
    let _ = release_tx.send(());
    assert!(
        finished,
        "dropping the executor waited for a task that was still blocked"
    );
}

/// Hands work to a blocking thread when dropped, as the client store's connection pool does,
/// then says it got that far.
struct HandsOffOnDrop(mpsc::Sender<()>);

impl Drop for HandsOffOnDrop {
    fn drop(&mut self) {
        drop(tokio::task::spawn_blocking(|| {}));
        let _ = self.0.send(());
    }
}

#[test]
fn a_task_still_holding_the_session_when_the_executor_stops_is_dropped_without_a_panic() {
    let executor = Executor::new().expect("executor");
    let (dropped_tx, dropped_rx) = mpsc::channel::<()>();
    let (started_tx, started_rx) = mpsc::channel::<()>();
    executor.spawn(async move {
        let _held = HandsOffOnDrop(dropped_tx);
        let _ = started_tx.send(());
        std::future::pending::<()>().await;
    });
    started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the task never started");

    drop(executor);

    // A panic in the drop would stop it before it reports, so the report is the check.
    dropped_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the stopped executor did not drop the task cleanly");
}
