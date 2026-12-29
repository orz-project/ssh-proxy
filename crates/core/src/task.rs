//! Public cancellable task handle and entry point.

use crate::{
    Action, AuthResponse, Config, CoreError, Event, Result, State,
    supervisor::{self, Context, Scope},
    validate,
};
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct TaskControl {
    cancel: CancellationToken,
    ever_ready: Arc<AtomicBool>,
    stop_reason: watch::Sender<Option<StopReason>>,
    network: Arc<Notify>,
    requests: watch::Sender<HashMap<u64, oneshot::Sender<AuthResponse>>>,
}

impl TaskControl {
    pub(crate) fn new(cancel: CancellationToken) -> Self {
        Self {
            cancel,
            ever_ready: Arc::new(AtomicBool::new(false)),
            stop_reason: watch::Sender::default(),
            network: Arc::new(Notify::new()),
            requests: watch::Sender::default(),
        }
    }

    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// Whether this task has reported a successful service registration.
    pub fn has_been_ready(&self) -> bool {
        self.ever_ready.load(Ordering::Acquire)
    }

    pub(crate) fn mark_ready(&self) {
        self.ever_ready.store(true, Ordering::Release);
    }

    pub(crate) fn mark_stopped(&self, reason: StopReason) {
        self.stop_reason.send_replace(Some(reason));
    }

    /// Retained even when the best-effort terminal event could not be sent.
    pub fn stopped_reason(&self) -> Option<StopReason> {
        *self.stop_reason.borrow()
    }

    pub fn network_changed(&self) {
        self.network.notify_one();
    }

    pub fn respond(&self, request_id: u64, response: AuthResponse) -> bool {
        self.take_request(request_id)
            .is_some_and(|sender| sender.send(response).is_ok())
    }

    pub(crate) fn insert_request(&self, request_id: u64, sender: oneshot::Sender<AuthResponse>) {
        self.requests.send_modify(|requests| {
            requests.insert(request_id, sender);
        });
    }

    pub(crate) fn take_request(&self, request_id: u64) -> Option<oneshot::Sender<AuthResponse>> {
        let mut sender = None;
        self.requests.send_if_modified(|requests| {
            sender = requests.remove(&request_id);
            sender.is_some()
        });
        sender
    }

    pub(crate) fn subscribe_requests(
        &self,
    ) -> watch::Receiver<HashMap<u64, oneshot::Sender<AuthResponse>>> {
        self.requests.subscribe()
    }

    pub(crate) async fn network_notified(&self) {
        self.network.notified().await;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopReason {
    Cancelled,
    Completed,
    RemoteStopped,
    Reclaimed,
}

impl StopReason {
    pub fn message(self) -> &'static str {
        match self {
            Self::Cancelled | Self::Completed => "Task stopped",
            Self::RemoteStopped => "Stopped by relay account",
            Self::Reclaimed => "Session reclaimed by newer connection",
        }
    }
}

pub struct Task {
    pub events: mpsc::Receiver<Event>,
    pub state: watch::Receiver<State>,
    pub control: TaskControl,
    pub completion: tokio::task::JoinHandle<Result<()>>,
}

pub fn start(config: Config, action: Action) -> Result<Task> {
    validate(&config, &action)?;
    let (sender, receiver) = mpsc::channel(128);
    let (state_tx, state_rx) = watch::channel(State::Idle);
    let cancel = CancellationToken::new();
    let control = TaskControl::new(cancel.clone());
    let context = Context::new(
        sender,
        state_tx,
        control.clone(),
        Scope::new(cancel),
        random_hex(16)?,
        random_hex(32)?,
        random_hex(16)?,
    );
    let completion = supervisor::spawn_supervisor(config, action, context);
    Ok(Task {
        events: receiver,
        state: state_rx,
        control,
        completion,
    })
}

pub(crate) fn random_hex(length: usize) -> Result<String> {
    let mut bytes = vec![0_u8; length];
    getrandom::fill(&mut bytes).map_err(|_| {
        CoreError::new(
            "RANDOM_FAILURE",
            "environment",
            false,
            "identity",
            "The operating system random source is unavailable",
        )
    })?;
    Ok(hex::encode(bytes))
}
