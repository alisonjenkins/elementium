//! The call state machine (data-model.md, "Call"). No I/O beyond a warning log, no Bevy, time is injected.
//!
//! The machine never performs work. Each accepted event returns the [`CallAction`]s the caller
//! (the session wiring, T107) must carry out, and the caller reports the outcome back as an event.

use std::time::Duration;

use thiserror::Error;

/// One `Joining` sub-step. Each reports on its own so a log line names the exact failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinStep {
    /// Our membership event was sent to the room.
    Membership,
    /// The JWT service issued a token for the SFU.
    Jwt,
    /// The SFU accepted the connection.
    Sfu,
}

/// Which `Joining` sub-steps have finished.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct JoiningProgress {
    pub membership_sent: bool,
    pub jwt: bool,
    pub sfu_connected: bool,
}

/// One `Leaving` cleanup. A failed cleanup is not retried; see [`CallEvent::LeaveStepFailed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaveStep {
    /// Our membership event was removed from the room.
    Membership,
    /// Camera, microphone and screen capture were released.
    Media,
}

/// Which `Leaving` cleanups have finished (succeeded or failed).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LeavingProgress {
    pub membership_removed: bool,
    pub media_released: bool,
}

/// Where a reconnect attempt stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconnectPhase {
    /// An attempt is running; waiting for `Restored` or `ReconnectFailed`.
    InFlight,
    /// The previous attempt failed; the next one starts on the first tick at or after `retry_at`.
    Waiting { retry_at: Duration },
}

/// Why a call failed. One variant per failure site.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CallError {
    #[error("membership event was never sent: {reason}")]
    MembershipNotSent { reason: String },
    #[error("JWT service refused the token request: {reason}")]
    JwtRefused { reason: String },
    #[error("SFU unreachable: {reason}")]
    SfuUnreachable { reason: String },
    #[error("gave up reconnecting after {attempts} attempts")]
    ReconnectGaveUp { attempts: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallState {
    Idle,
    Joining(JoiningProgress),
    Connected,
    Reconnecting { attempt: u32, phase: ReconnectPhase },
    Failed(CallError),
    Leaving(LeavingProgress),
}

impl CallState {
    /// A short stable name, for log lines and invalid-transition errors.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Joining(_) => "Joining",
            Self::Connected => "Connected",
            Self::Reconnecting { .. } => "Reconnecting",
            Self::Failed(_) => "Failed",
            Self::Leaving(_) => "Leaving",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallEvent {
    /// The user asked to join.
    JoinRequested,
    /// A `Joining` sub-step finished.
    StepDone(JoinStep),
    /// A `Joining` sub-step failed.
    StepFailed { step: JoinStep, reason: String },
    /// The SFU signalling connection dropped.
    SignallingLost,
    /// The running reconnect attempt succeeded.
    Restored,
    /// The running reconnect attempt failed.
    ReconnectFailed,
    /// Time passed; starts a waiting reconnect attempt once its delay is over.
    Tick,
    /// The host's network changed (Wi-Fi dropped or came back, a VPN went up or down). A
    /// connected call reconnects at once, since its SFU connection was made over the old
    /// network and dies silently; a reconnect waiting out its back-off tries now; one that
    /// gave up starts again. Harmless in every other state.
    NetworkChanged,
    /// The user asked to leave.
    LeaveRequested,
    /// Our membership event was removed from the room.
    MembershipRemoved,
    /// Camera, microphone and screen capture were released.
    MediaReleased,
    /// A `Leaving` cleanup failed. It counts as finished for that step; nothing is retried.
    LeaveStepFailed { step: LeaveStep, reason: String },
}

/// Work the caller must do after an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallAction {
    SendMembership,
    FetchJwt,
    ConnectSfu,
    /// Reconnect to the SFU; `attempt` starts at 1.
    Reconnect {
        attempt: u32,
    },
    RemoveMembership,
    ReleaseMedia,
}

/// The event does not apply in the current state; the state is unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{event:?} is not valid while {state}")]
pub struct InvalidTransition {
    pub state: &'static str,
    pub event: CallEvent,
}

/// Reconnect timing: the wait after attempt `n` failed is `base_delay * 2^(n-1)`, capped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReconnectPolicy {
    pub base_delay: Duration,
    pub max_delay: Duration,
    /// Attempts before the call fails; the first starts at once.
    pub max_attempts: u32,
}

impl Default for ReconnectPolicy {
    fn default() -> Self {
        Self {
            base_delay: Duration::from_secs(1),
            max_delay: Duration::from_secs(30),
            // About three and a half minutes of retrying: Wi-Fi that drops or a VPN that
            // comes up can take well over a minute to settle. A network change (see
            // `CallEvent::NetworkChanged`) retries at once whatever the back-off says.
            max_attempts: 12,
        }
    }
}

impl ReconnectPolicy {
    /// The wait after attempt `failed_attempt` (1-based) failed.
    #[must_use]
    pub fn delay_after(&self, failed_attempt: u32) -> Duration {
        let doublings = failed_attempt.saturating_sub(1).min(31);
        let factor = 1_u32.checked_shl(doublings).unwrap_or(u32::MAX);
        self.base_delay.saturating_mul(factor).min(self.max_delay)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallMachine {
    state: CallState,
    policy: ReconnectPolicy,
}

impl Default for CallMachine {
    fn default() -> Self {
        Self::new(ReconnectPolicy::default())
    }
}

impl CallMachine {
    #[must_use]
    pub const fn new(policy: ReconnectPolicy) -> Self {
        Self {
            state: CallState::Idle,
            policy,
        }
    }

    #[must_use]
    pub const fn state(&self) -> &CallState {
        &self.state
    }

    /// Applies `event` at monotonic time `now`.
    ///
    /// # Errors
    /// [`InvalidTransition`] when the event does not apply to the current state.
    pub fn handle(
        &mut self,
        now: Duration,
        event: CallEvent,
    ) -> Result<Vec<CallAction>, InvalidTransition> {
        let result = match (&self.state, &event) {
            // A tick is a heartbeat, sent every frame whatever the state.
            (CallState::Reconnecting { .. }, CallEvent::Tick) => Some(self.on_tick(now)),
            (_, CallEvent::Tick) => Some((self.state.clone(), Vec::new())),
            (_, CallEvent::NetworkChanged) => Some(self.on_network_changed()),
            (CallState::Idle, CallEvent::JoinRequested) => Some((
                CallState::Joining(JoiningProgress::default()),
                vec![CallAction::SendMembership, CallAction::FetchJwt],
            )),
            (CallState::Joining(progress), CallEvent::StepDone(step)) => {
                Self::on_step_done(*progress, *step)
            }
            (CallState::Joining(_), CallEvent::StepFailed { step, reason }) => Some((
                CallState::Failed(match step {
                    JoinStep::Membership => CallError::MembershipNotSent {
                        reason: reason.clone(),
                    },
                    JoinStep::Jwt => CallError::JwtRefused {
                        reason: reason.clone(),
                    },
                    JoinStep::Sfu => CallError::SfuUnreachable {
                        reason: reason.clone(),
                    },
                }),
                Vec::new(),
            )),
            (CallState::Connected, CallEvent::SignallingLost) => Some((
                CallState::Reconnecting {
                    attempt: 1,
                    phase: ReconnectPhase::InFlight,
                },
                vec![CallAction::Reconnect { attempt: 1 }],
            )),
            (CallState::Reconnecting { .. }, CallEvent::Restored | CallEvent::ReconnectFailed) => {
                self.on_attempt_result(now, &event)
            }
            (
                CallState::Joining(_)
                | CallState::Connected
                | CallState::Reconnecting { .. }
                | CallState::Failed(_),
                CallEvent::LeaveRequested,
            ) => Some((
                CallState::Leaving(LeavingProgress::default()),
                vec![CallAction::RemoveMembership, CallAction::ReleaseMedia],
            )),
            (
                CallState::Leaving(progress),
                CallEvent::MembershipRemoved | CallEvent::MediaReleased,
            ) => Self::on_leave_step(*progress, &event),
            (CallState::Leaving(progress), CallEvent::LeaveStepFailed { step, reason }) => {
                Self::on_leave_step_failed(*progress, *step, reason)
            }
            _ => None,
        };
        match result {
            Some((state, actions)) => {
                self.state = state;
                Ok(actions)
            }
            None => Err(InvalidTransition {
                state: self.state.name(),
                event,
            }),
        }
    }

    fn on_step_done(
        progress: JoiningProgress,
        step: JoinStep,
    ) -> Option<(CallState, Vec<CallAction>)> {
        let mut next = progress;
        let mut actions = Vec::new();
        match step {
            JoinStep::Membership if !next.membership_sent => next.membership_sent = true,
            JoinStep::Jwt if !next.jwt => {
                next.jwt = true;
                actions.push(CallAction::ConnectSfu);
            }
            // The SFU cannot be reached before a JWT exists to present to it.
            JoinStep::Sfu if next.jwt && !next.sfu_connected => next.sfu_connected = true,
            _ => return None,
        }
        let state = if next.membership_sent && next.jwt && next.sfu_connected {
            CallState::Connected
        } else {
            CallState::Joining(next)
        };
        Some((state, actions))
    }

    fn on_tick(&self, now: Duration) -> (CallState, Vec<CallAction>) {
        match self.state {
            CallState::Reconnecting {
                attempt,
                phase: ReconnectPhase::Waiting { retry_at },
            } if now >= retry_at => (
                CallState::Reconnecting {
                    attempt,
                    phase: ReconnectPhase::InFlight,
                },
                vec![CallAction::Reconnect { attempt }],
            ),
            _ => (self.state.clone(), Vec::new()),
        }
    }

    fn on_network_changed(&self) -> (CallState, Vec<CallAction>) {
        match self.state {
            CallState::Reconnecting {
                attempt,
                phase: ReconnectPhase::Waiting { .. },
            } => (
                CallState::Reconnecting {
                    attempt,
                    phase: ReconnectPhase::InFlight,
                },
                vec![CallAction::Reconnect { attempt }],
            ),
            CallState::Connected | CallState::Failed(CallError::ReconnectGaveUp { .. }) => (
                CallState::Reconnecting {
                    attempt: 1,
                    phase: ReconnectPhase::InFlight,
                },
                vec![CallAction::Reconnect { attempt: 1 }],
            ),
            _ => (self.state.clone(), Vec::new()),
        }
    }

    fn on_attempt_result(
        &self,
        now: Duration,
        event: &CallEvent,
    ) -> Option<(CallState, Vec<CallAction>)> {
        let CallState::Reconnecting {
            attempt,
            phase: ReconnectPhase::InFlight,
        } = self.state
        else {
            return None;
        };
        let state = match event {
            CallEvent::Restored => CallState::Connected,
            _ if attempt >= self.policy.max_attempts => {
                CallState::Failed(CallError::ReconnectGaveUp { attempts: attempt })
            }
            _ => CallState::Reconnecting {
                attempt: attempt.saturating_add(1),
                phase: ReconnectPhase::Waiting {
                    retry_at: now.saturating_add(self.policy.delay_after(attempt)),
                },
            },
        };
        Some((state, Vec::new()))
    }

    const fn on_leave_step(
        progress: LeavingProgress,
        event: &CallEvent,
    ) -> Option<(CallState, Vec<CallAction>)> {
        let mut next = progress;
        match event {
            CallEvent::MembershipRemoved if !next.membership_removed => {
                next.membership_removed = true;
            }
            CallEvent::MediaReleased if !next.media_released => next.media_released = true,
            _ => return None,
        }
        let state = if next.membership_removed && next.media_released {
            CallState::Idle
        } else {
            CallState::Leaving(next)
        };
        Some((state, Vec::new()))
    }

    fn on_leave_step_failed(
        progress: LeavingProgress,
        step: LeaveStep,
        reason: &str,
    ) -> Option<(CallState, Vec<CallAction>)> {
        let mut next = progress;
        match step {
            LeaveStep::Membership if !next.membership_removed => next.membership_removed = true,
            LeaveStep::Media if !next.media_released => next.media_released = true,
            _ => return None,
        }
        tracing::warn!(step = ?step, reason = %reason, "call leave step failed; not retried");
        let state = if next.membership_removed && next.media_released {
            CallState::Idle
        } else {
            CallState::Leaving(next)
        };
        Some((state, Vec::new()))
    }
}
