use crate::{
    AuthPrompt, AuthResponse, CoreError, Event, EventKind, Result, Retry, RetryDelay, State,
    StopReason, TaskControl,
    lifecycle::{self, RetryPolicy},
};
use std::{
    future::Future,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    time::Instant,
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

pub(super) const AUTH_RESPONSE_TIMEOUT: Duration = Duration::from_secs(120);

/// Runtime-only timing; the state machine receives just the frozen duration.
#[derive(Debug, Clone, Copy)]
struct ReadyPeriod {
    started: Instant,
    ended: Option<Instant>,
}

impl ReadyPeriod {
    fn new() -> Self {
        Self {
            started: Instant::now(),
            ended: None,
        }
    }

    fn finish(&mut self) {
        self.ended.get_or_insert_with(Instant::now);
    }

    fn duration(self) -> Duration {
        self.ended
            .unwrap_or_else(Instant::now)
            .saturating_duration_since(self.started)
    }
}

struct PendingAuth<'a> {
    control: &'a TaskControl,
    request_id: u64,
}

impl Drop for PendingAuth<'_> {
    fn drop(&mut self) {
        self.control.take_request(self.request_id);
    }
}

/// Owns a set of spawned subtasks bound to a single cancellation token.
#[derive(Clone)]
pub(crate) struct Scope {
    #[cfg(test)]
    pub(crate) tracker: TaskTracker,
    #[cfg(not(test))]
    tracker: TaskTracker,
    cancel: CancellationToken,
    // TaskTracker permits spawning after close(), so registration and closure
    // must share a gate to prevent wait() from returning before a late worker.
    #[cfg(test)]
    pub(crate) registration: Arc<std::sync::Mutex<()>>,
    #[cfg(not(test))]
    registration: Arc<std::sync::Mutex<()>>,
}

impl Scope {
    pub(crate) fn new(cancel: CancellationToken) -> Self {
        Self {
            tracker: TaskTracker::new(),
            cancel,
            registration: Arc::new(std::sync::Mutex::new(())),
        }
    }

    pub(crate) fn child(&self) -> Self {
        Self::new(self.cancel.child_token())
    }

    pub(crate) fn token(&self) -> &CancellationToken {
        &self.cancel
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.tracker.is_empty()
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

#[derive(Clone)]
pub(crate) struct Context {
    events: mpsc::Sender<Event>,
    pub(crate) state_tx: watch::Sender<State>,
    control: TaskControl,
    pub(crate) scope: Scope,
    pub(crate) session_id: String,
    pub(crate) resume_secret: Arc<zeroize::Zeroizing<String>>,
    pub(crate) task_id: String,
    started: Instant,
    pub(crate) generation: Arc<AtomicU64>,
    next_request: Arc<AtomicU64>,
    ready: Arc<std::sync::Mutex<Option<ReadyPeriod>>>,
    pub(crate) passwords: Arc<crate::credentials::PasswordCache>,
}

impl Context {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        events: mpsc::Sender<Event>,
        state_tx: watch::Sender<State>,
        control: TaskControl,
        scope: Scope,
        session_id: String,
        resume_secret: String,
        task_id: String,
    ) -> Self {
        Self {
            events,
            state_tx,
            control,
            scope,
            session_id,
            resume_secret: Arc::new(zeroize::Zeroizing::new(resume_secret)),
            task_id,
            started: Instant::now(),
            generation: Arc::new(AtomicU64::new(0)),
            next_request: Arc::new(AtomicU64::new(1)),
            ready: Arc::new(std::sync::Mutex::new(None)),
            passwords: Arc::new(crate::credentials::PasswordCache::default()),
        }
    }

    pub(crate) async fn emit(&self, kind: EventKind) {
        if let EventKind::State { state, .. } = &kind {
            if let Some(input) = lifecycle::progress_input(*state) {
                let current = *self.state_tx.borrow();
                let scratch = RetryPolicy::new(Retry::Off, RetryDelay::Auto);
                let next = lifecycle::transition(current, input, scratch);
                self.state_tx.send_replace(next.state);
            } else {
                self.state_tx.send_replace(*state);
            }
        }
        let event = Event {
            task_id: self.task_id.clone(),
            session_id: self.session_id.clone(),
            generation: self.generation.load(Ordering::Relaxed),
            monotonic_ms: self.started.elapsed().as_millis().min(u64::MAX as u128) as u64,
            kind,
        };
        tokio::select! {
            biased;
            _ = self.scope.token().cancelled() => { let _ = self.events.try_send(event); },
            permit = self.events.reserve() => {
                if let Ok(permit) = permit { permit.send(event); }
            }
        }
    }

    pub(crate) async fn state(&self, state: State, message: impl Into<String>) {
        self.emit(EventKind::State {
            state,
            message: message.into(),
            retry_ms: None,
            address: None,
        })
        .await;
    }

    pub(crate) async fn ask(&self, prompt: AuthPrompt) -> Result<AuthResponse> {
        let request_id = self.next_request.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = oneshot::channel();
        self.control.insert_request(request_id, sender);
        let _pending = PendingAuth {
            control: &self.control,
            request_id,
        };
        let authentication = async {
            self.emit(EventKind::Auth { request_id, prompt }).await;
            receiver.await
        };
        tokio::select! {
            biased;
            _ = self.scope.token().cancelled() => Err(CoreError::cancelled()),
            response = tokio::time::timeout(AUTH_RESPONSE_TIMEOUT, authentication) => match response {
                Ok(Ok(AuthResponse::Cancel)) | Ok(Err(_)) => Err(CoreError::new(
                    "AUTH_CANCELLED",
                    "authentication",
                    false,
                    "authenticate",
                    "Authentication declined or unavailable",
                )),
                Ok(Ok(response)) => Ok(response),
                Err(_) => Err(CoreError::new(
                    "AUTH_TIMEOUT",
                    "authentication",
                    false,
                    "authenticate",
                    "Authentication response timed out",
                )),
            }
        }
    }

    // The SSH handshake may prompt from russh's own task. Each prompt has its
    // own response deadline in ask(), then the network timeout resumes.
    pub(crate) async fn with_connect_timeout<T>(
        &self,
        duration: Duration,
        operation: &str,
        future: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        let mut requests = self.control.subscribe_requests();
        tokio::pin!(future);
        loop {
            let waiting_for_network = requests.borrow_and_update().is_empty();
            tokio::select! {
                biased;
                result = &mut future => return result,
                _ = requests.changed() => {}
                _ = tokio::time::sleep(duration), if waiting_for_network => {
                    return Err(crate::transport::connect_timeout(operation));
                }
            }
        }
    }

    pub(crate) fn cancelled(&self) -> CancellationToken {
        self.scope.token().clone()
    }

    pub(crate) async fn stopped(&self, reason: StopReason) {
        self.scope.close_and_wait().await;
        self.control.mark_stopped(reason);
        self.state(State::Stopped, reason.message()).await;
    }

    pub(crate) async fn network_changed(&self) {
        self.control.network_notified().await;
    }

    pub(crate) async fn ready(&self, message: &str, address: String) {
        self.control.mark_ready();
        *self.ready.lock().unwrap_or_else(|error| error.into_inner()) = Some(ReadyPeriod::new());
        self.emit(EventKind::State {
            state: State::Ready,
            message: message.into(),
            retry_ms: None,
            address: Some(address),
        })
        .await;
    }

    pub(crate) fn finish_ready(&self) {
        if let Some(ready) = self
            .ready
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_mut()
        {
            ready.finish();
        }
    }

    pub(crate) fn take_ready_duration(&self) -> Option<Duration> {
        self.ready
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
            .map(ReadyPeriod::duration)
    }

    #[cfg(test)]
    pub(crate) fn control_ref(&self) -> &TaskControl {
        &self.control
    }
}
