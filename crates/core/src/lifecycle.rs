//! Pure task lifecycle state machine and retry policy.

use crate::{CoreError, Result, Retry, RetryDelay, State};
use std::time::Duration;

const READY_RESET_WINDOW: Duration = Duration::from_secs(30);
const RECLAIM_DELAY: Duration = Duration::from_millis(500);
const MAX_BACKOFF_SECS: f64 = 60.0;

#[derive(Debug, Clone)]
pub(crate) enum Input {
    Start,
    Resolve,
    Connected,
    HostVerified,
    Authenticated,
    Negotiated,
    Registered,
    Ready,
    Completed,
    Lost {
        error: CoreError,
        /// Measured and frozen by the supervisor before attempt cleanup.
        ready_for: Option<Duration>,
        /// Sampled by the supervisor; zero is the random-source failure fallback.
        jitter: u16,
    },
    Cancel,
    BackoffElapsed,
    Closed,
}

#[derive(Debug)]
pub(crate) enum Effect {
    Connect,
    Sleep(Duration),
    Close,
    Finish(Result<()>),
}

#[derive(Debug)]
pub(crate) struct Transition {
    pub state: State,
    pub retry: RetryPolicy,
    pub effects: Vec<Effect>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RetryPolicy {
    pub retry: Retry,
    pub retry_delay: RetryDelay,
    pub attempts: u32,
}

impl RetryPolicy {
    pub(crate) fn new(retry: Retry, retry_delay: RetryDelay) -> Self {
        Self {
            retry,
            retry_delay,
            attempts: 0,
        }
    }

    pub(crate) fn allow_retry(&self) -> bool {
        match self.retry {
            Retry::Off => false,
            Retry::On => true,
            Retry::Count(limit) => self.attempts < limit,
        }
    }

    /// Only time spent in Ready resets the retry budget, even if closing takes seconds.
    pub(crate) fn after_attempt(mut self, ready_for: Option<Duration>) -> Self {
        if ready_for.is_some_and(|duration| duration >= READY_RESET_WINDOW) {
            self.attempts = 0;
        }
        self
    }

    /// Lets the runtime avoid sampling randomness for branches with no jitter.
    pub(crate) fn requires_jitter(&self, error: &CoreError, ready_for: Option<Duration>) -> bool {
        self.retry_delay == RetryDelay::Auto
            && error.code != "RECLAIM_DENIED"
            && !is_stop_error(error)
            && error.retryable
            && self.after_attempt(ready_for).allow_retry()
    }

    pub(crate) fn next_delay(&self, reclaiming: bool, jitter: u16) -> Duration {
        match self.retry_delay {
            RetryDelay::Seconds(seconds) => Duration::from_secs(seconds.get().into()),
            RetryDelay::Auto if reclaiming => RECLAIM_DELAY,
            RetryDelay::Auto => automatic_delay(self.attempts, jitter),
        }
    }
}

pub(crate) fn automatic_delay(attempts: u32, random: u16) -> Duration {
    let base = f64::from(1_u32 << attempts.min(6)).min(MAX_BACKOFF_SECS);
    let jitter = 0.8 + f64::from(random) / f64::from(u16::MAX) * 0.4;
    Duration::from_secs_f64((base * jitter).min(MAX_BACKOFF_SECS))
}

pub(crate) fn is_stop_error(error: &CoreError) -> bool {
    matches!(
        error.code.as_str(),
        "CANCELLED" | "REMOTE_STOPPED" | "RECLAIMED"
    )
}

pub(crate) fn is_active(state: State) -> bool {
    matches!(
        state,
        State::Resolving
            | State::Connecting
            | State::VerifyingHost
            | State::Authenticating
            | State::AgentNegotiating
            | State::Registering
            | State::Ready
    )
}

pub(crate) fn progress_input(state: State) -> Option<Input> {
    match state {
        State::Resolving => Some(Input::Resolve),
        State::Connecting => Some(Input::Connected),
        State::VerifyingHost => Some(Input::HostVerified),
        State::Authenticating => Some(Input::Authenticated),
        State::AgentNegotiating => Some(Input::Negotiated),
        State::Registering => Some(Input::Registered),
        State::Ready => Some(Input::Ready),
        _ => None,
    }
}

/// Computes the next state, policy and effects solely from owned input values.
/// No clocks, randomness, I/O or caller-owned mutation are used here.
pub(crate) fn transition(state: State, input: Input, mut retry: RetryPolicy) -> Transition {
    let (state, effects) = match (state, input) {
        // Start / retry
        (State::Idle, Input::Start) => (State::Resolving, vec![Effect::Connect]),
        (State::Backoff | State::Reclaiming, Input::BackoffElapsed) => {
            (State::Resolving, vec![Effect::Connect])
        }

        // Cancellation is legal from every state.
        (State::Idle | State::Backoff | State::Reclaiming, Input::Cancel) => {
            (State::Stopped, vec![Effect::Finish(Ok(()))])
        }
        (s, Input::Cancel) if is_active(s) => (State::Stopping, vec![Effect::Close]),
        (State::Stopping, Input::Cancel) => (State::Stopping, vec![]),
        (State::Stopped | State::Failed, Input::Cancel) => (state, vec![]),

        // Shutdown completion
        (State::Stopping, Input::Closed) => (State::Stopped, vec![Effect::Finish(Ok(()))]),

        // Forward progress (multi-hop SSH may cycle Resolving..Authenticating per hop).
        (
            State::Resolving | State::Connecting | State::VerifyingHost | State::Authenticating,
            Input::Resolve,
        ) => (State::Resolving, vec![]),
        (
            State::Resolving | State::Connecting | State::VerifyingHost | State::Authenticating,
            Input::Connected,
        ) => (State::Connecting, vec![]),
        (
            State::Resolving | State::Connecting | State::VerifyingHost | State::Authenticating,
            Input::HostVerified,
        ) => (State::VerifyingHost, vec![]),
        (
            State::Resolving | State::Connecting | State::VerifyingHost | State::Authenticating,
            Input::Authenticated,
        ) => (State::Authenticating, vec![]),
        (s, Input::Negotiated) if is_active(s) => (State::AgentNegotiating, vec![]),
        (State::AgentNegotiating | State::Registering, Input::Registered) => {
            (State::Registering, vec![])
        }
        (State::AgentNegotiating | State::Registering | State::Ready, Input::Ready) => {
            (State::Ready, vec![])
        }

        // One-shot action succeeded.
        (s, Input::Completed) if is_active(s) => (State::Stopping, vec![Effect::Close]),

        // Attempt failed or dropped.
        (
            s,
            Input::Lost {
                error,
                ready_for,
                jitter,
            },
        ) if is_active(s) => {
            retry = retry.after_attempt(ready_for);
            if is_stop_error(&error) {
                (State::Stopping, vec![Effect::Close])
            } else if error.retryable && retry.allow_retry() {
                let reclaiming = error.code == "RECLAIM_DENIED";
                let delay = retry.next_delay(reclaiming, jitter);
                retry.attempts = retry.attempts.saturating_add(1);
                let next = if reclaiming {
                    State::Reclaiming
                } else {
                    State::Backoff
                };
                (next, vec![Effect::Close, Effect::Sleep(delay)])
            } else {
                (
                    State::Failed,
                    vec![Effect::Close, Effect::Finish(Err(error))],
                )
            }
        }

        // Illegal transition: report internal error cleanly.
        (from, unexpected) => (
            State::Failed,
            vec![
                Effect::Close,
                Effect::Finish(Err(CoreError::new(
                    "INVALID_TRANSITION",
                    "internal",
                    false,
                    "lifecycle",
                    format!("Invalid state transition from {from:?} on {unexpected:?}"),
                ))),
            ],
        ),
    };
    Transition {
        state,
        retry,
        effects,
    }
}
