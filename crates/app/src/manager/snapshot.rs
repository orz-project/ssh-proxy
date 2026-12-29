use crate::{
    AppError,
    logging::{LogClass, LogLevel},
    presentation::{Language, OperationKind, state_label, state_message},
    request::TaskOptions,
};
use serde::Serialize;
use serde_json::{Value, json};
use ssh_proxy_core::{AuthPrompt, Config, EventKind, State, StopReason, TaskResult};
use std::{
    collections::VecDeque,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_WARNINGS_PER_TASK: usize = 8;

pub type TaskId = String;

#[derive(Clone, Default, Serialize)]
pub struct Snapshot {
    pub tasks: Vec<TaskSnapshot>,
    pub logs: VecDeque<LogEntry>,
    /// Effective threshold, including any command-line override.
    pub log_level: LogLevel,
    #[serde(skip)]
    next_log_id: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaskWarning {
    pub code: String,
    pub message: String,
}

#[derive(Clone, Debug)]
pub enum SnapshotEvent {
    State {
        state: State,
        message: String,
        retry_ms: Option<u64>,
        address: Option<String>,
    },
    Auth {
        request_id: u64,
        prompt: AuthPrompt,
    },
    Result {
        result: TaskResult,
    },
    Warning {
        code: String,
        message: String,
    },
    Error {
        error: AppError,
    },
}

#[derive(Clone, Serialize)]
pub struct TaskSnapshot {
    pub id: TaskId,
    pub operation: &'static str,
    pub relay: String,
    pub label: &'static str,
    pub state: State,
    pub status: &'static str,
    pub detail: Option<String>,
    pub address: Option<String>,
    pub retry_ms: Option<u64>,
    pub active: bool,
    /// Once a tunnel is ready, reconnecting doesn't turn it back into a new task.
    pub ever_ready: bool,
    #[serde(skip)]
    pub(crate) user_stop_requested: bool,
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_info: Option<AppError>,
    pub warnings: Vec<TaskWarning>,
    pub result: Option<Arc<Value>>,
    pub auth: Option<AuthRequest>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection: Option<TaskOptions>,
    #[serde(skip)]
    pub last_event: Option<SnapshotEvent>,
}

#[derive(Clone, Serialize)]
pub struct AuthRequest {
    pub request_id: u64,
    pub prompt: AuthPrompt,
}

#[derive(Clone, Serialize)]
pub struct LogEntry {
    pub id: u64,
    pub time: u64,
    pub level: &'static str,
    #[serde(skip)]
    filter_level: LogLevel,
    pub message: String,
}

#[derive(Clone)]
pub enum Delta {
    TaskUpsert(Box<TaskSnapshot>),
    TaskRemove {
        id: TaskId,
    },
    LogAppend(LogEntry),
    LogsClear,
    AuthRequested {
        task_id: TaskId,
        request: AuthRequest,
    },
}

#[derive(Clone, Debug)]
pub struct TaskOutcome {
    pub id: TaskId,
    pub result: Option<TaskResult>,
    pub error: Option<AppError>,
    pub stopped_message: Option<String>,
    pub service_stop: Option<ServiceStop>,
    pub exit_code: i32,
}

/// An explicit user request to stop a publication or connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceStop {
    Cancelled,
    Ended,
}

impl ServiceStop {
    pub(crate) fn message(self, language: Language) -> &'static str {
        language.text(match self {
            Self::Cancelled => "app.message.cancelled",
            Self::Ended => "app.message.ended",
        })
    }
}

impl Snapshot {
    /// Reapply the current threshold without deleting previously admitted history.
    pub(super) fn filtered(&self, level: LogLevel) -> Self {
        Self {
            tasks: self.tasks.clone(),
            logs: self
                .logs
                .iter()
                .filter(|entry| level.allows(entry.filter_level))
                .cloned()
                .collect(),
            log_level: level,
            next_log_id: self.next_log_id,
        }
    }

    pub(super) fn index(&self, id: &str) -> usize {
        self.tasks
            .iter()
            .position(|task| task.id == id)
            .expect("active tasks are retained until completion")
    }

    pub(crate) fn log(
        &mut self,
        index: usize,
        class: LogClass,
        detail: &str,
        limit: usize,
    ) -> LogEntry {
        let task = &self.tasks[index];
        while self.logs.len() >= limit && limit > 0 {
            self.logs.pop_front();
        }
        self.next_log_id += 1;
        let entry = LogEntry {
            id: self.next_log_id,
            time: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            level: class.tag.level_name(),
            filter_level: class.level,
            message: format!("[{}] {} · {} · {detail}", task.id, task.relay, task.label),
        };
        if limit > 0 {
            self.logs.push_back(entry.clone());
        }
        entry
    }
}

impl TaskSnapshot {
    pub(crate) fn new(id: TaskId, kind: OperationKind, connection: &Config) -> Self {
        let endpoint = &connection.relay;
        let host = if endpoint.host.contains(':') {
            format!("[{}]", endpoint.host)
        } else {
            endpoint.host.clone()
        };
        Self {
            id,
            operation: kind.slug(),
            relay: format!("{}@{}:{}", endpoint.user, host, endpoint.port),
            label: kind.label(),
            state: State::Idle,
            status: state_label(State::Idle),
            detail: None,
            address: None,
            retry_ms: None,
            active: true,
            ever_ready: false,
            user_stop_requested: false,
            error: None,
            error_info: None,
            warnings: Vec::new(),
            result: None,
            auth: None,
            connection: None,
            last_event: None,
        }
    }

    pub(crate) fn apply(&mut self, event: EventKind) -> String {
        match event {
            EventKind::State {
                state,
                message,
                address,
                retry_ms,
            } => {
                self.auth = None;
                self.state = state;
                self.ever_ready |= state == State::Ready;
                self.status = state_label(state);
                self.detail = (!message.is_empty()).then(|| state_message(state, &message));
                self.address = address.clone();
                self.retry_ms = retry_ms;
                if state != State::Backoff {
                    self.error = None;
                    self.error_info = None;
                }
                self.last_event = Some(SnapshotEvent::State {
                    state,
                    message,
                    retry_ms,
                    address,
                });
                match retry_ms {
                    Some(ms) => Language::Chinese.message(
                        "app.manager.retry",
                        &[
                            ("status", self.status.into()),
                            ("seconds", format!("{:.1}", ms as f64 / 1000.0)),
                        ],
                    ),
                    None => self.detail.clone().unwrap_or_else(|| self.status.into()),
                }
            }
            EventKind::Auth { request_id, prompt } => {
                self.status = if matches!(prompt, AuthPrompt::AgentInstall { .. }) {
                    Language::Chinese.text("app.manager.waiting_agent_install")
                } else {
                    Language::Chinese.text("app.manager.waiting_auth")
                };
                self.detail = Some(self.status.into());
                self.auth = Some(AuthRequest {
                    request_id,
                    prompt: prompt.clone(),
                });
                self.last_event = Some(SnapshotEvent::Auth { request_id, prompt });
                self.status.into()
            }
            EventKind::Result { result } => {
                self.result = Some(Arc::new(serialize_result(&result)));
                self.last_event = Some(SnapshotEvent::Result { result });
                Language::Chinese
                    .text("app.manager.operation_complete")
                    .into()
            }
            EventKind::Warning { code, message } => {
                if self.warnings.len() >= MAX_WARNINGS_PER_TASK {
                    self.warnings.remove(0);
                }
                self.warnings.push(TaskWarning {
                    code: code.clone(),
                    message: message.clone(),
                });
                self.last_event = Some(SnapshotEvent::Warning {
                    code: code.clone(),
                    message: message.clone(),
                });
                Language::Chinese.message(
                    "app.manager.warning",
                    &[("code", code), ("message", message)],
                )
            }
            EventKind::Error { error } => {
                let info = AppError::from_core(&error);
                let message = info.compact();
                self.error = Some(message.clone());
                self.error_info = Some(info.clone());
                self.last_event = Some(SnapshotEvent::Error { error: info });
                message
            }
        }
    }

    pub(crate) fn service_stop(
        &self,
        core_ever_ready: bool,
        core_stop_reason: Option<StopReason>,
    ) -> Option<ServiceStop> {
        if !self.user_stop_requested
            || core_stop_reason != Some(StopReason::Cancelled)
            || !matches!(self.operation, "publish" | "connect")
        {
            return None;
        }
        Some(if self.ever_ready || core_ever_ready {
            ServiceStop::Ended
        } else {
            ServiceStop::Cancelled
        })
    }

    pub(crate) fn finish(
        &mut self,
        error: Option<AppError>,
        stopped_message: Option<String>,
        service_stop: Option<ServiceStop>,
    ) -> String {
        self.active = false;
        self.auth = None;
        self.retry_ms = None;
        self.error = error.as_ref().map(AppError::compact);
        self.error_info = error.clone();
        self.detail = if self.error.is_none() && self.result.is_none() {
            stopped_message.clone()
        } else {
            None
        };
        if let Some(err) = error {
            self.state = State::Failed;
            self.status = state_label(State::Failed);
            self.last_event = Some(SnapshotEvent::Error { error: err });
        } else {
            self.state = State::Stopped;
            self.status = if self.result.is_some() {
                Language::Chinese.text("app.manager.completed")
            } else if service_stop == Some(ServiceStop::Cancelled) {
                Language::Chinese.text("app.state.cancelled")
            } else {
                state_label(State::Stopped)
            };
            self.last_event = Some(SnapshotEvent::State {
                state: State::Stopped,
                message: stopped_message
                    .unwrap_or_else(|| Language::English.text("app.manager.task_stopped").into()),
                retry_ms: None,
                address: None,
            });
        }
        self.detail.clone().unwrap_or_else(|| self.status.into())
    }
}

pub(crate) fn serialize_result(result: &TaskResult) -> Value {
    match result {
        TaskResult::List { records } => Value::Array(
            records
                .iter()
                .map(|record| {
                    json!({
                        "session_id": record.session_id,
                        "role": record.role,
                        "relay_port": record.relay_port,
                        "host": record.host,
                        "port": record.port,
                        "device": record.device,
                        "started_at": record.started_at,
                    })
                })
                .collect(),
        ),
        TaskResult::Kill(kill) => json!(kill),
        TaskResult::Speed(speed) => json!(speed),
        TaskResult::AgentCheck(agent) => json!(agent),
        TaskResult::AgentInstall(install) => json!(install),
    }
}
