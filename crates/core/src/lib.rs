//! Shared, in-process SSH client and cancellable task API.

mod config;
mod credentials;
mod error;
mod event;
mod install;
mod lifecycle;
pub mod paths;
mod session;
mod supervisor;
mod task;
mod transport;

pub use config::{AuthMode, Config, Endpoint, Retry, RetryDelay, matches_host_pattern, validate};
pub use error::{CoreError, Result};
pub use event::{
    Action, AgentCheckResult, AgentInstallResult, AuthPrompt, AuthResponse, Challenge, Event,
    EventKind, State, TaskResult,
};
pub use install::{AgentAsset, AgentTarget};
pub use paths::{check_config_path, config_dir, home_dir};
pub use ssh_proxy_protocol::{
    KillResult, KillTarget, SessionRecord, SessionRole, speed::SpeedResult,
};
pub use task::{StopReason, Task, TaskControl, start};

pub(crate) use supervisor::{Context, Scope};
pub(crate) use transport::RelayShell;

#[cfg(test)]
mod tests;
