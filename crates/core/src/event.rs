//! Serializable operations, typed results, and structured task events.

use crate::CoreError;
use serde::{Deserialize, Serialize};
use ssh_proxy_protocol::{KillResult, KillTarget, SessionRecord, speed::SpeedResult};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Action {
    Publish {
        target_host: String,
        target_port: u16,
        relay_port: u16,
        device: String,
    },
    Connect {
        local_host: String,
        local_port: u16,
        relay_port: u16,
        device: String,
    },
    List,
    Kill {
        target: KillTarget,
    },
    Speed {
        relay_port: Option<u16>,
    },
    AgentCheck,
    AgentInstallEmbedded,
    AgentInstall {
        local_path: PathBuf,
        sha256: String,
    },
    #[serde(skip_deserializing)]
    AgentInstallCli {
        local_path: PathBuf,
    },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum State {
    Idle,
    Resolving,
    Connecting,
    VerifyingHost,
    Authenticating,
    AgentNegotiating,
    Registering,
    Ready,
    Backoff,
    Reclaiming,
    Stopping,
    Stopped,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Challenge {
    pub label: String,
    pub echo: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum AuthPrompt {
    HostKey {
        host: String,
        port: u16,
        algorithm: String,
        fingerprint: String,
    },
    Secret {
        label: String,
    },
    KeyboardInteractive {
        name: String,
        instructions: String,
        prompts: Vec<Challenge>,
    },
    AgentInstall {
        host: String,
        path: String,
    },
}

// Secrets deliberately have no Debug or Serialize implementation.
pub enum AuthResponse {
    Trust,
    Install,
    Answers(Vec<String>),
    Cancel,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentCheckResult {
    pub installed: bool,
    pub managed: bool,
    pub path: String,
    pub version: Option<String>,
    pub sha256: Option<String>,
    pub up_to_date: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentInstallResult {
    pub installed: bool,
    pub updated: bool,
    pub path: String,
    pub version: Option<String>,
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TaskResult {
    List { records: Vec<SessionRecord> },
    Kill(KillResult),
    Speed(SpeedResult),
    AgentCheck(AgentCheckResult),
    AgentInstall(AgentInstallResult),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum EventKind {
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
        error: CoreError,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    pub task_id: String,
    pub session_id: String,
    pub generation: u64,
    pub monotonic_ms: u64,
    pub kind: EventKind,
}
