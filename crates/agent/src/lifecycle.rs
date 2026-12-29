//! Relay session state machine and scoped task tracker.

use ssh_proxy_protocol::StopReason;
use std::{
    future::Future,
    sync::{Arc, Mutex},
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionState {
    Registering,
    Active,
    Reclaimed,
    Stopped,
    Lost,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionInput {
    Registered,
    Reclaim,
    Stop(StopReason),
    Disconnect,
    CloseComplete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionEffect {
    SendReady,
    DrainAndUnregister,
    NotifyStopped(StopReason),
}

pub(crate) fn transition(
    state: SessionState,
    input: SessionInput,
) -> (SessionState, &'static [SessionEffect]) {
    match (state, input) {
        (SessionState::Registering, SessionInput::Registered) => {
            (SessionState::Active, &[SessionEffect::SendReady])
        }
        (SessionState::Active, SessionInput::Reclaim) => (
            SessionState::Reclaimed,
            &[
                SessionEffect::DrainAndUnregister,
                SessionEffect::NotifyStopped(StopReason::Reclaimed),
            ],
        ),
        (SessionState::Active, SessionInput::Stop(StopReason::Reclaimed)) => (
            SessionState::Reclaimed,
            &[
                SessionEffect::DrainAndUnregister,
                SessionEffect::NotifyStopped(StopReason::Reclaimed),
            ],
        ),
        (SessionState::Active, SessionInput::Stop(StopReason::RemoteStopped)) => (
            SessionState::Stopped,
            &[
                SessionEffect::DrainAndUnregister,
                SessionEffect::NotifyStopped(StopReason::RemoteStopped),
            ],
        ),
        (SessionState::Active, SessionInput::Stop(StopReason::LeaseExpired)) => (
            SessionState::Lost,
            &[
                SessionEffect::DrainAndUnregister,
                SessionEffect::NotifyStopped(StopReason::LeaseExpired),
            ],
        ),
        (SessionState::Active | SessionState::Registering, SessionInput::Disconnect) => {
            (SessionState::Lost, &[SessionEffect::DrainAndUnregister])
        }
        (SessionState::Registering, SessionInput::Stop(reason)) => (
            match reason {
                StopReason::Reclaimed => SessionState::Reclaimed,
                StopReason::RemoteStopped => SessionState::Stopped,
                StopReason::LeaseExpired => SessionState::Lost,
            },
            &[SessionEffect::DrainAndUnregister],
        ),
        (
            SessionState::Reclaimed | SessionState::Stopped | SessionState::Lost,
            SessionInput::CloseComplete,
        ) => (SessionState::Closed, &[]),
        (SessionState::Closed, _) => (SessionState::Closed, &[]),
        _ => (SessionState::Lost, &[SessionEffect::DrainAndUnregister]),
    }
}

/// Owns all background tasks associated with a single relay session or IPC listener.
#[derive(Clone)]
pub(crate) struct Scope {
    pub(crate) tracker: TaskTracker,
    cancel: CancellationToken,
    // TaskTracker allows spawn after close; serialize registration with closure
    // so wait cannot finish before an in-progress worker has been registered.
    pub(crate) registration: Arc<Mutex<()>>,
}

impl Scope {
    pub(crate) fn new() -> Self {
        Self {
            tracker: TaskTracker::new(),
            cancel: CancellationToken::new(),
            registration: Arc::new(Mutex::new(())),
        }
    }

    pub(crate) fn token(&self) -> &CancellationToken {
        &self.cancel
    }

    pub(crate) fn cancel(&self) {
        self.cancel.cancel();
    }

    pub(crate) fn spawn(&self, future: impl Future<Output = ()> + Send + 'static) {
        let _registration = self
            .registration
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if !self.cancel.is_cancelled() {
            self.tracker.spawn(future);
        }
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.tracker.is_empty()
    }

    pub(crate) async fn close_and_wait(&self) {
        {
            let _registration = self
                .registration
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            self.cancel.cancel();
            self.tracker.close();
        }
        self.tracker.wait().await;
    }
}
