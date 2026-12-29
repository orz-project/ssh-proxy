//! Single client task manager shared by CLI and WebUI.

pub(crate) mod snapshot;

pub use snapshot::{
    AuthRequest, Delta, LogEntry, ServiceStop, Snapshot, SnapshotEvent, TaskId, TaskOutcome,
    TaskSnapshot, TaskWarning,
};

use crate::{
    AppError, HISTORY_LIMIT, LOG_LIMIT, MAX_ACTIVE_TASKS,
    diagnostic::LocalizedText,
    errors::EXIT_OK,
    logging::{LogClass, LogLevel, Logger},
    presentation::{Language, LogTag, OperationKind, state_message},
    request::TaskRequest,
};
use ssh_proxy_core::{AuthResponse, EventKind, State, Task, TaskControl, TaskResult};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio::{
    sync::{broadcast, watch},
    task::JoinHandle,
};

const DELTA_CHANNEL_CAPACITY: usize = 256;

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub history_limit: usize,
    pub log_limit: usize,
    pub max_active_tasks: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            history_limit: HISTORY_LIMIT,
            log_limit: LOG_LIMIT,
            max_active_tasks: MAX_ACTIVE_TASKS,
        }
    }
}

pub(crate) struct ActiveTask {
    control: TaskControl,
    worker: JoinHandle<()>,
}

#[derive(Default)]
pub(crate) struct Registry {
    pub(crate) active: HashMap<TaskId, ActiveTask>,
    pub(crate) waiters: HashMap<TaskId, watch::Receiver<Option<TaskOutcome>>>,
    next_id: u64,
    closing: bool,
}

#[derive(Clone)]
pub struct TaskManager {
    registry: Arc<Mutex<Registry>>,
    pub(crate) snapshots: watch::Sender<Snapshot>,
    deltas: broadcast::Sender<Delta>,
    logger: Logger,
    pub(crate) limits: Limits,
}

impl TaskManager {
    pub fn new(logger: Logger, limits: Limits) -> Self {
        let (snapshots, _) = watch::channel(Snapshot::default());
        let (deltas, _) = broadcast::channel(DELTA_CHANNEL_CAPACITY);
        Self {
            registry: Arc::new(Mutex::new(Registry::default())),
            snapshots,
            deltas,
            logger,
            limits,
        }
    }

    pub(crate) fn registry(&self) -> std::sync::MutexGuard<'_, Registry> {
        self.registry
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    /// Pairs the current snapshot with a delta receiver containing only subsequent changes.
    pub fn subscribe(&self) -> (Snapshot, broadcast::Receiver<Delta>) {
        let snapshot = self.snapshots.borrow();
        let deltas = self.deltas.subscribe();
        (snapshot.filtered(self.logger.level()), deltas)
    }

    pub fn snapshot(&self) -> Snapshot {
        self.snapshots.borrow().filtered(self.logger.level())
    }

    pub fn subscribe_log_level(&self) -> watch::Receiver<LogLevel> {
        self.logger.subscribe_level()
    }

    fn append_log(&self, snapshot: &mut Snapshot, index: usize, class: LogClass, message: &str) {
        if self.logger.level().allows(class.level) {
            let entry = snapshot.log(index, class, message, self.limits.log_limit);
            let _ = self.deltas.send(Delta::LogAppend(entry));
        }
    }

    pub fn start(&self, request: TaskRequest) -> Result<TaskId, AppError> {
        let TaskRequest {
            config,
            action,
            options,
            prefix,
        } = request;
        let kind = OperationKind::from_action(&action);
        let mut registry = self.registry();
        if registry.closing {
            return Err(AppError::localized_failed(
                "SHUTTING_DOWN",
                LocalizedText::key("app.manager.shutting_down"),
            ));
        }
        if registry.active.len() >= self.limits.max_active_tasks {
            return Err(AppError::localized_failed(
                "TASK_LIMIT",
                LocalizedText::key("app.manager.task_limit"),
            ));
        }
        registry.next_id += 1;
        let id = format!("{prefix}-{}", registry.next_id);
        let mut view = TaskSnapshot::new(id.clone(), kind, &config);
        view.connection = options;
        self.logger
            .write(LogLevel::Info, kind.label())
            .map_err(|error| {
                AppError::localized_failed(
                    "LOG_ERROR",
                    LocalizedText::wrap(
                        "app.manager.log_error",
                        "error",
                        crate::diagnostic::extract_localized_io(&error),
                    ),
                )
            })?;
        let task =
            ssh_proxy_core::start(config, action).map_err(|error| AppError::from_core(&error))?;
        let control = task.control.clone();
        self.snapshots.send_modify(|snapshot| {
            snapshot.tasks.insert(0, view.clone());
            let _ = self.deltas.send(Delta::TaskUpsert(Box::new(view)));
            self.append_log(
                snapshot,
                0,
                LogTag::Info.into(),
                Language::Chinese.text("app.manager.started"),
            );
        });
        let (outcome_tx, outcome_rx) = watch::channel(None);
        let worker = tokio::spawn(self.clone().follow(id.clone(), task, outcome_tx));
        registry
            .active
            .insert(id.clone(), ActiveTask { control, worker });
        registry.waiters.insert(id.clone(), outcome_rx);
        Ok(id)
    }

    pub(crate) async fn follow(
        self,
        id: TaskId,
        mut task: Task,
        outcome_tx: watch::Sender<Option<TaskOutcome>>,
    ) {
        let mut log_error: Option<AppError> = None;
        let mut stopped_message: Option<String> = None;
        let mut service_stop = None;
        let mut final_result: Option<TaskResult> = None;

        while let Some(mut event) = task.events.recv().await {
            if let EventKind::State {
                state: State::Stopped,
                message,
                ..
            } = &mut event.kind
            {
                let snapshot = self.snapshots.borrow();
                service_stop = snapshot.tasks[snapshot.index(&id)]
                    .service_stop(task.control.has_been_ready(), task.control.stopped_reason());
                stopped_message = Some(if let Some(stop) = service_stop {
                    *message = stop.message(Language::English).into();
                    stop.message(Language::Chinese).into()
                } else {
                    state_message(State::Stopped, message)
                });
            }
            if log_error.is_none()
                && let Err(error) = self.logger.event(&event)
            {
                log_error = Some(AppError::localized_failed(
                    "LOG_ERROR",
                    LocalizedText::wrap(
                        "app.manager.log_error",
                        "error",
                        crate::diagnostic::extract_localized_io(&error),
                    ),
                ));
                task.control.cancel();
            }
            if matches!(
                event.kind,
                EventKind::State {
                    state: State::Stopped | State::Failed,
                    ..
                }
            ) {
                continue;
            }
            if let EventKind::Result { result } = &event.kind {
                final_result = Some(result.clone());
            }
            let auth_delta = match &event.kind {
                EventKind::Auth { request_id, prompt } => Some(AuthRequest {
                    request_id: *request_id,
                    prompt: prompt.clone(),
                }),
                _ => None,
            };
            self.snapshots.send_modify(|snapshot| {
                let index = snapshot.index(&id);
                let class = LogClass::for_event(&event.kind);
                let message = snapshot.tasks[index].apply(event.kind);
                let updated = snapshot.tasks[index].clone();
                let _ = self.deltas.send(Delta::TaskUpsert(Box::new(updated)));
                if let Some(request) = auth_delta {
                    let _ = self.deltas.send(Delta::AuthRequested {
                        task_id: id.clone(),
                        request,
                    });
                }
                self.append_log(snapshot, index, class, &message);
            });
        }

        let app_error = match task.completion.await {
            Ok(result) => result.err().map(|error| AppError::from_core(&error)),
            Err(_) => Some(AppError::localized_failed(
                "TASK_PANIC",
                LocalizedText::key("app.manager.task_panic"),
            )),
        }
        .or(log_error);

        if let Some(error) = &app_error {
            service_stop = None;
            let _ = self
                .logger
                .write(LogLevel::Error, &format!("{id} {}", error.compact()));
        } else if stopped_message.is_none()
            && let Some(reason) = task.control.stopped_reason()
        {
            // Core shutdown is nonblocking: its last event can be dropped on a full queue.
            let snapshot = self.snapshots.borrow();
            service_stop = snapshot.tasks[snapshot.index(&id)]
                .service_stop(task.control.has_been_ready(), Some(reason));
            let raw = service_stop.map_or(reason.message(), |stop| stop.message(Language::English));
            stopped_message = Some(service_stop.map_or_else(
                || state_message(State::Stopped, raw),
                |stop| stop.message(Language::Chinese).into(),
            ));
            let _ = self
                .logger
                .write(LogLevel::Info, &format!("task={} [Stopped] {raw}", id));
        }

        let outcome = TaskOutcome {
            id: id.clone(),
            result: final_result,
            error: app_error.clone(),
            stopped_message: stopped_message.clone(),
            service_stop,
            exit_code: app_error.as_ref().map_or(EXIT_OK, |error| error.exit_code),
        };

        let mut removed = Vec::new();
        self.snapshots.send_modify(|snapshot| {
            let index = snapshot.index(&id);
            let finish_tag = if app_error.is_some() {
                LogTag::Error
            } else {
                LogTag::Info
            };
            let view = &mut snapshot.tasks[index];
            let status = view.finish(app_error, stopped_message, service_stop);
            view.ever_ready |= task.control.has_been_ready();
            let updated = view.clone();
            let _ = self.deltas.send(Delta::TaskUpsert(Box::new(updated)));
            self.append_log(snapshot, index, finish_tag.into(), &status);

            let mut finished = 0;
            snapshot.tasks.retain(|task| {
                if !task.active {
                    finished += 1;
                }
                let keep = task.active || finished <= self.limits.history_limit;
                if !keep {
                    removed.push(task.id.clone());
                }
                keep
            });
            for removed_id in &removed {
                let _ = self.deltas.send(Delta::TaskRemove {
                    id: removed_id.clone(),
                });
            }
        });

        {
            let mut registry = self.registry();
            registry.active.remove(&id);
            // Web clients normally never call wait(). Keep outcomes bounded by
            // the same history limit as their snapshots, including large results.
            for removed_id in removed {
                registry.waiters.remove(&removed_id);
            }
        }
        let _ = outcome_tx.send(Some(outcome));
    }

    fn control(&self, id: &str) -> Result<TaskControl, AppError> {
        self.registry()
            .active
            .get(id)
            .map(|task| task.control.clone())
            .ok_or_else(|| {
                AppError::localized_failed(
                    "TASK_NOT_FOUND",
                    LocalizedText::key("app.manager.task_not_found"),
                )
            })
    }

    pub fn cancel(&self, task_id: &str) -> Result<(), AppError> {
        let control = self.control(task_id)?;
        self.snapshots.send_if_modified(|snapshot| {
            if let Some(task) = snapshot.tasks.iter_mut().find(|task| task.id == task_id) {
                task.user_stop_requested = true;
            }
            false // Internal intent only; publish the final status after cleanup.
        });
        control.cancel();
        Ok(())
    }

    /// Shutdown or I/O failure, not an explicit stop from the user.
    pub fn abort(&self, task_id: &str) -> Result<(), AppError> {
        self.control(task_id)?.cancel();
        Ok(())
    }

    pub fn auth_prompt(&self, task_id: &str) -> Option<AuthRequest> {
        self.snapshots
            .borrow()
            .tasks
            .iter()
            .find(|task| task.id == task_id)
            .and_then(|task| task.auth.clone())
    }

    pub fn respond(
        &self,
        task_id: &str,
        request_id: u64,
        response: AuthResponse,
    ) -> Result<(), AppError> {
        if !self.control(task_id)?.respond(request_id, response) {
            return Err(AppError::localized_failed(
                "AUTH_EXPIRED",
                LocalizedText::key("app.manager.auth_expired"),
            ));
        }
        self.snapshots.send_if_modified(|snapshot| {
            let Some(task) = snapshot.tasks.iter_mut().find(|task| task.id == task_id) else {
                return false;
            };
            if task
                .auth
                .as_ref()
                .is_some_and(|auth| auth.request_id == request_id)
            {
                task.auth = None;
                let _ = self.deltas.send(Delta::TaskUpsert(Box::new(task.clone())));
                return true;
            }
            false
        });
        Ok(())
    }

    /// Consumes the outcome of an active or retained task. Pruned tasks return None.
    /// Cancelling a pending wait does not discard the outcome; concurrent waits
    /// already in progress can observe the same completion.
    pub async fn wait(&self, task_id: &str) -> Option<TaskOutcome> {
        let mut receiver = self.registry().waiters.get(task_id)?.clone();
        let outcome = receiver
            .wait_for(Option::is_some)
            .await
            .ok()?
            .as_ref()?
            .clone();
        self.registry().waiters.remove(task_id);
        Some(outcome)
    }

    pub fn clear_logs(&self) {
        self.snapshots.send_modify(|snapshot| {
            snapshot.logs.clear();
            let _ = self.deltas.send(Delta::LogsClear);
        });
    }

    pub fn prune_finished(&self) -> usize {
        let mut removed = Vec::new();
        self.snapshots.send_modify(|snapshot| {
            snapshot.tasks.retain(|task| {
                if task.active {
                    true
                } else {
                    removed.push(task.id.clone());
                    false
                }
            });
            for id in &removed {
                let _ = self.deltas.send(Delta::TaskRemove { id: id.clone() });
            }
        });
        // Do not take the registry lock inside send_modify: start() locks these
        // in the opposite order while publishing the initial task snapshot.
        let mut registry = self.registry();
        for id in &removed {
            registry.waiters.remove(id);
        }
        removed.len()
    }

    pub async fn shutdown(&self) {
        let workers = {
            let mut registry = self.registry();
            registry.closing = true;
            registry.waiters.clear();
            std::mem::take(&mut registry.active)
        };
        for task in workers.values() {
            task.control.cancel();
        }
        for task in workers.into_values() {
            let _ = task.worker.await;
        }
    }
}
