//! The call state machine of data-model.md, driven event by event with an injected clock.

// A test that cannot proceed should panic; the messages vector has a known length.
#![allow(clippy::panic, clippy::indexing_slicing)]

use std::cell::RefCell;
use std::io;
use std::sync::Once;
use std::time::Duration;

use elementium_app::call::state::{
    CallAction, CallError, CallEvent, CallMachine, CallState, InvalidTransition, JoinStep,
    JoiningProgress, LeaveStep, LeavingProgress, ReconnectPhase, ReconnectPolicy,
};
use tracing::Level;

const T0: Duration = Duration::ZERO;

const fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

/// Applies `event` and fails the test if the machine refuses it.
fn apply(machine: &mut CallMachine, now: Duration, event: CallEvent) -> Vec<CallAction> {
    machine
        .handle(now, event)
        .unwrap_or_else(|e| panic!("refused: {e}"))
}

fn done(machine: &mut CallMachine, step: JoinStep) -> Vec<CallAction> {
    apply(machine, T0, CallEvent::StepDone(step))
}

fn connected() -> CallMachine {
    let mut m = CallMachine::default();
    apply(&mut m, T0, CallEvent::JoinRequested);
    done(&mut m, JoinStep::Membership);
    done(&mut m, JoinStep::Jwt);
    done(&mut m, JoinStep::Sfu);
    assert_eq!(m.state(), &CallState::Connected);
    m
}

fn reconnecting() -> CallMachine {
    let mut m = connected();
    apply(&mut m, T0, CallEvent::SignallingLost);
    m
}

#[test]
fn a_new_machine_is_idle() {
    assert_eq!(CallMachine::default().state(), &CallState::Idle);
}

#[test]
fn joining_asks_for_the_membership_and_the_jwt() {
    let mut m = CallMachine::default();
    let actions = apply(&mut m, T0, CallEvent::JoinRequested);
    assert_eq!(actions, [CallAction::SendMembership, CallAction::FetchJwt]);
    assert_eq!(m.state(), &CallState::Joining(JoiningProgress::default()));
}

#[test]
fn the_call_connects_only_when_all_three_steps_are_done() {
    let mut m = CallMachine::default();
    apply(&mut m, T0, CallEvent::JoinRequested);
    done(&mut m, JoinStep::Membership);
    assert!(matches!(m.state(), CallState::Joining(_)));
    assert_eq!(done(&mut m, JoinStep::Jwt), [CallAction::ConnectSfu]);
    assert!(matches!(m.state(), CallState::Joining(_)));
    done(&mut m, JoinStep::Sfu);
    assert_eq!(m.state(), &CallState::Connected);
}

#[test]
fn the_membership_may_land_after_the_sfu() {
    let mut m = CallMachine::default();
    apply(&mut m, T0, CallEvent::JoinRequested);
    done(&mut m, JoinStep::Jwt);
    done(&mut m, JoinStep::Sfu);
    assert!(matches!(m.state(), CallState::Joining(_)));
    done(&mut m, JoinStep::Membership);
    assert_eq!(m.state(), &CallState::Connected);
}

#[test]
fn the_sfu_cannot_connect_before_the_jwt() {
    let mut m = CallMachine::default();
    apply(&mut m, T0, CallEvent::JoinRequested);
    let before = m.state().clone();
    assert!(m.handle(T0, CallEvent::StepDone(JoinStep::Sfu)).is_err());
    assert_eq!(m.state(), &before);
}

#[test]
fn a_step_reported_twice_is_refused_and_changes_nothing() {
    let mut m = CallMachine::default();
    apply(&mut m, T0, CallEvent::JoinRequested);
    done(&mut m, JoinStep::Membership);
    let before = m.state().clone();
    assert!(
        m.handle(T0, CallEvent::StepDone(JoinStep::Membership))
            .is_err()
    );
    assert_eq!(m.state(), &before);
}

/// Each sub-step failing alone gives its own error, wherever in the join it happens.
fn join_until_failure(step: JoinStep) -> CallMachine {
    let mut m = CallMachine::default();
    apply(&mut m, T0, CallEvent::JoinRequested);
    match step {
        JoinStep::Membership => {}
        JoinStep::Jwt => {
            done(&mut m, JoinStep::Membership);
        }
        JoinStep::Sfu => {
            done(&mut m, JoinStep::Membership);
            done(&mut m, JoinStep::Jwt);
        }
    }
    apply(
        &mut m,
        T0,
        CallEvent::StepFailed {
            step,
            reason: "boom".into(),
        },
    );
    m
}

#[test]
fn a_membership_that_was_never_sent_fails_as_such() {
    let m = join_until_failure(JoinStep::Membership);
    assert_eq!(
        m.state(),
        &CallState::Failed(CallError::MembershipNotSent {
            reason: "boom".into()
        })
    );
}

#[test]
fn a_refused_jwt_fails_as_such() {
    let m = join_until_failure(JoinStep::Jwt);
    assert_eq!(
        m.state(),
        &CallState::Failed(CallError::JwtRefused {
            reason: "boom".into()
        })
    );
}

#[test]
fn an_unreachable_sfu_fails_as_such() {
    let m = join_until_failure(JoinStep::Sfu);
    assert_eq!(
        m.state(),
        &CallState::Failed(CallError::SfuUnreachable {
            reason: "boom".into()
        })
    );
}

#[test]
fn the_three_join_failures_read_differently_in_the_log() {
    let messages: Vec<String> = [JoinStep::Membership, JoinStep::Jwt, JoinStep::Sfu]
        .into_iter()
        .map(|step| match join_until_failure(step).state() {
            CallState::Failed(e) => e.to_string(),
            other => panic!("expected Failed, got {other:?}"),
        })
        .collect();
    assert!(messages[0] != messages[1] && messages[1] != messages[2] && messages[0] != messages[2]);
}

#[test]
fn a_failed_join_can_be_left_to_clean_up() {
    let mut m = join_until_failure(JoinStep::Sfu);
    let actions = apply(&mut m, T0, CallEvent::LeaveRequested);
    assert_eq!(
        actions,
        [CallAction::RemoveMembership, CallAction::ReleaseMedia]
    );
    apply(&mut m, T0, CallEvent::MembershipRemoved);
    apply(&mut m, T0, CallEvent::MediaReleased);
    assert_eq!(m.state(), &CallState::Idle);
}

#[test]
fn a_failed_join_cannot_be_joined_again_without_leaving() {
    let mut m = join_until_failure(JoinStep::Jwt);
    assert!(m.handle(T0, CallEvent::JoinRequested).is_err());
}

#[test]
fn leaving_mid_join_cleans_up() {
    let mut m = CallMachine::default();
    apply(&mut m, T0, CallEvent::JoinRequested);
    done(&mut m, JoinStep::Membership);
    apply(&mut m, T0, CallEvent::LeaveRequested);
    assert!(matches!(m.state(), CallState::Leaving(_)));
}

#[test]
fn losing_signalling_starts_reconnect_attempt_one_at_once() {
    let mut m = connected();
    let actions = apply(&mut m, secs(10), CallEvent::SignallingLost);
    assert_eq!(actions, [CallAction::Reconnect { attempt: 1 }]);
    assert_eq!(
        m.state(),
        &CallState::Reconnecting {
            attempt: 1,
            phase: ReconnectPhase::InFlight
        }
    );
}

#[test]
fn a_restored_connection_returns_to_connected() {
    let mut m = reconnecting();
    apply(&mut m, secs(1), CallEvent::Restored);
    assert_eq!(m.state(), &CallState::Connected);
}

#[test]
fn a_failed_attempt_waits_out_the_backoff_before_the_next() {
    let mut m = reconnecting();
    apply(&mut m, secs(2), CallEvent::ReconnectFailed);
    assert_eq!(
        m.state(),
        &CallState::Reconnecting {
            attempt: 2,
            phase: ReconnectPhase::Waiting { retry_at: secs(3) }
        }
    );
    assert!(apply(&mut m, secs(2), CallEvent::Tick).is_empty());
    assert!(apply(&mut m, Duration::from_millis(2999), CallEvent::Tick).is_empty());
    let actions = apply(&mut m, secs(3), CallEvent::Tick);
    assert_eq!(actions, [CallAction::Reconnect { attempt: 2 }]);
    // A second tick must not start the same attempt twice.
    assert!(apply(&mut m, secs(4), CallEvent::Tick).is_empty());
}

#[test]
fn the_backoff_doubles_and_stops_at_the_cap() {
    let policy = ReconnectPolicy::default();
    let delays: Vec<u64> = (1..=8).map(|n| policy.delay_after(n).as_secs()).collect();
    assert_eq!(delays, [1, 2, 4, 8, 16, 30, 30, 30]);
    assert_eq!(policy.delay_after(u32::MAX), policy.max_delay);
}

#[test]
fn reconnect_gives_up_after_the_last_attempt() {
    let policy = ReconnectPolicy {
        max_attempts: 3,
        ..ReconnectPolicy::default()
    };
    let mut m = CallMachine::new(policy);
    apply(&mut m, T0, CallEvent::JoinRequested);
    done(&mut m, JoinStep::Membership);
    done(&mut m, JoinStep::Jwt);
    done(&mut m, JoinStep::Sfu);
    apply(&mut m, T0, CallEvent::SignallingLost);
    let mut now = T0;
    for attempt in 1..3 {
        apply(&mut m, now, CallEvent::ReconnectFailed);
        now += secs(60);
        assert_eq!(
            apply(&mut m, now, CallEvent::Tick),
            [CallAction::Reconnect {
                attempt: attempt + 1
            }]
        );
    }
    apply(&mut m, now, CallEvent::ReconnectFailed);
    assert_eq!(
        m.state(),
        &CallState::Failed(CallError::ReconnectGaveUp { attempts: 3 })
    );
}

#[test]
fn a_tick_is_harmless_in_every_state() {
    for mut m in [CallMachine::default(), connected(), reconnecting()] {
        let before = m.clone();
        assert!(apply(&mut m, secs(100), CallEvent::Tick).is_empty());
        assert_eq!(m, before);
    }
}

#[test]
fn a_late_restore_while_waiting_is_refused() {
    let mut m = reconnecting();
    apply(&mut m, T0, CallEvent::ReconnectFailed);
    assert!(m.handle(T0, CallEvent::Restored).is_err());
}

#[test]
fn leaving_from_connected_and_from_reconnecting_releases_everything() {
    for mut m in [connected(), reconnecting()] {
        let actions = apply(&mut m, T0, CallEvent::LeaveRequested);
        assert_eq!(
            actions,
            [CallAction::RemoveMembership, CallAction::ReleaseMedia]
        );
        apply(&mut m, T0, CallEvent::MediaReleased);
        assert!(
            matches!(m.state(), CallState::Leaving(_)),
            "must wait for the membership removal"
        );
        apply(&mut m, T0, CallEvent::MembershipRemoved);
        assert_eq!(m.state(), &CallState::Idle);
    }
}

#[test]
fn leaving_can_finish_in_either_order() {
    let mut m = connected();
    apply(&mut m, T0, CallEvent::LeaveRequested);
    apply(&mut m, T0, CallEvent::MembershipRemoved);
    apply(&mut m, T0, CallEvent::MediaReleased);
    assert_eq!(m.state(), &CallState::Idle);
}

#[test]
fn a_call_can_be_joined_again_after_leaving() {
    let mut m = connected();
    apply(&mut m, T0, CallEvent::LeaveRequested);
    apply(&mut m, T0, CallEvent::MembershipRemoved);
    apply(&mut m, T0, CallEvent::MediaReleased);
    apply(&mut m, T0, CallEvent::JoinRequested);
    assert!(matches!(m.state(), CallState::Joining(_)));
}

#[test]
fn events_that_do_not_apply_are_refused_and_change_nothing() {
    let cases = [
        (CallMachine::default(), CallEvent::LeaveRequested),
        (CallMachine::default(), CallEvent::SignallingLost),
        (connected(), CallEvent::JoinRequested),
        (connected(), CallEvent::Restored),
        (connected(), CallEvent::MediaReleased),
        (reconnecting(), CallEvent::SignallingLost),
        (reconnecting(), CallEvent::JoinRequested),
    ];
    for (mut m, event) in cases {
        let before = m.clone();
        assert!(
            m.handle(T0, event.clone()).is_err(),
            "{event:?} accepted in {:?}",
            before.state()
        );
        assert_eq!(m, before);
    }
}

fn leaving() -> CallMachine {
    let mut m = connected();
    apply(&mut m, T0, CallEvent::LeaveRequested);
    m
}

fn leave_failed(step: LeaveStep, reason: &str) -> CallEvent {
    CallEvent::LeaveStepFailed {
        step,
        reason: reason.to_owned(),
    }
}

#[test]
fn a_failed_membership_removal_then_released_media_reaches_idle() {
    let mut m = leaving();
    apply(&mut m, T0, leave_failed(LeaveStep::Membership, "timeout"));
    assert_eq!(
        m.state(),
        &CallState::Leaving(LeavingProgress {
            membership_removed: true,
            media_released: false,
        })
    );
    apply(&mut m, T0, CallEvent::MediaReleased);
    assert_eq!(m.state(), &CallState::Idle);
}

#[test]
fn a_failed_media_release_then_removed_membership_reaches_idle() {
    let mut m = leaving();
    apply(&mut m, T0, leave_failed(LeaveStep::Media, "timeout"));
    assert_eq!(
        m.state(),
        &CallState::Leaving(LeavingProgress {
            membership_removed: false,
            media_released: true,
        })
    );
    apply(&mut m, T0, CallEvent::MembershipRemoved);
    assert_eq!(m.state(), &CallState::Idle);
}

#[test]
fn both_leave_steps_failing_reaches_idle() {
    let mut m = leaving();
    apply(&mut m, T0, leave_failed(LeaveStep::Membership, "timeout"));
    apply(&mut m, T0, leave_failed(LeaveStep::Media, "timeout"));
    assert_eq!(m.state(), &CallState::Idle);
}

#[test]
fn leave_step_failed_while_idle_is_an_invalid_transition() {
    let mut m = CallMachine::default();
    let err = m
        .handle(T0, leave_failed(LeaveStep::Media, "timeout"))
        .err();
    assert_eq!(
        err,
        Some(InvalidTransition {
            state: "Idle",
            event: leave_failed(LeaveStep::Media, "timeout"),
        })
    );
    assert_eq!(m.state(), &CallState::Idle);
}

thread_local! {
    static LOGS: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

/// Appends into the calling thread's buffer, so parallel tests never see each other's logs.
struct ThreadBuf;

impl io::Write for ThreadBuf {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        LOGS.with(|logs| logs.borrow_mut().extend_from_slice(buf));
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn each_failed_leave_step_is_logged_by_name() {
    // Global, not set_default: a test on another thread can otherwise cache "no subscriber"
    // for these call sites while this one runs.
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(Level::TRACE)
            .with_ansi(false)
            .with_writer(|| ThreadBuf)
            .finish();
        let _ = tracing::subscriber::set_global_default(subscriber);
    });

    let mut m = leaving();
    apply(&mut m, T0, leave_failed(LeaveStep::Membership, "timeout"));
    apply(&mut m, T0, leave_failed(LeaveStep::Media, "camera-busy"));

    let logs = String::from_utf8(LOGS.with(|logs| logs.borrow().clone())).unwrap_or_default();
    assert!(
        logs.contains("step=Membership"),
        "membership failure logged by name: {logs}"
    );
    assert!(
        logs.contains("step=Media"),
        "media failure logged by name: {logs}"
    );
    assert!(logs.contains("reason=timeout"), "reason is logged: {logs}");
    assert!(
        logs.contains("reason=camera-busy"),
        "reason is logged: {logs}"
    );
}

/// A machine whose reconnect has failed and is waiting out the back-off before attempt 2.
fn waiting_to_retry() -> CallMachine {
    let mut m = reconnecting();
    apply(&mut m, T0, CallEvent::ReconnectFailed);
    assert!(matches!(
        m.state(),
        CallState::Reconnecting {
            attempt: 2,
            phase: ReconnectPhase::Waiting { .. }
        }
    ));
    m
}

#[test]
fn a_network_change_while_waiting_retries_at_once() {
    let mut m = waiting_to_retry();
    // Well before the back-off ends: a new network is worth trying now, not in 30 s.
    let actions = apply(&mut m, Duration::from_millis(10), CallEvent::NetworkChanged);
    assert_eq!(actions, [CallAction::Reconnect { attempt: 2 }]);
    assert_eq!(
        m.state(),
        &CallState::Reconnecting {
            attempt: 2,
            phase: ReconnectPhase::InFlight
        }
    );
}

#[test]
fn a_network_change_while_connected_reconnects_at_once() {
    // The SFU connection was made over the old network; after a Wi-Fi or VPN switch it is
    // dead but says nothing, and waiting for ICE to notice costs half a minute of silence.
    let mut m = connected();
    let actions = apply(&mut m, secs(5), CallEvent::NetworkChanged);
    assert_eq!(actions, [CallAction::Reconnect { attempt: 1 }]);
    assert_eq!(
        m.state(),
        &CallState::Reconnecting {
            attempt: 1,
            phase: ReconnectPhase::InFlight
        }
    );
}

#[test]
fn a_network_change_after_giving_up_starts_reconnecting_again() {
    let policy = ReconnectPolicy {
        max_attempts: 1,
        ..ReconnectPolicy::default()
    };
    let mut m = CallMachine::new(policy);
    apply(&mut m, T0, CallEvent::JoinRequested);
    done(&mut m, JoinStep::Membership);
    done(&mut m, JoinStep::Jwt);
    done(&mut m, JoinStep::Sfu);
    apply(&mut m, T0, CallEvent::SignallingLost);
    apply(&mut m, T0, CallEvent::ReconnectFailed);
    assert_eq!(
        m.state(),
        &CallState::Failed(CallError::ReconnectGaveUp { attempts: 1 })
    );
    let actions = apply(&mut m, secs(300), CallEvent::NetworkChanged);
    assert_eq!(actions, [CallAction::Reconnect { attempt: 1 }]);
    assert_eq!(
        m.state(),
        &CallState::Reconnecting {
            attempt: 1,
            phase: ReconnectPhase::InFlight
        }
    );
}

#[test]
fn a_network_change_leaves_every_other_state_alone() {
    let failed_join = {
        let mut m = CallMachine::default();
        apply(&mut m, T0, CallEvent::JoinRequested);
        apply(
            &mut m,
            T0,
            CallEvent::StepFailed {
                step: JoinStep::Jwt,
                reason: "refused".to_owned(),
            },
        );
        m
    };
    let in_flight = reconnecting();
    for mut m in [CallMachine::default(), in_flight, failed_join, leaving()] {
        let before = m.clone();
        assert!(apply(&mut m, secs(5), CallEvent::NetworkChanged).is_empty());
        assert_eq!(m, before);
    }
}

#[test]
fn the_default_policy_keeps_trying_for_minutes_not_seconds() {
    let policy = ReconnectPolicy::default();
    let patience: Duration = (1..policy.max_attempts)
        .map(|n| policy.delay_after(n))
        .sum();
    // Wi-fi that drops, or a VPN coming up, can take well over the old 31 s to settle.
    assert!(patience >= secs(180), "only {patience:?} of retrying");
}
