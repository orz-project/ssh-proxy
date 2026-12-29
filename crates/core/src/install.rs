//! Verified SFTP upload, fast digest checks, and atomic relay agent installation.

mod managed;
mod manual;
mod probe;
pub(crate) mod relay;
pub(crate) mod sftp;

use managed::command_path;
pub(crate) use managed::managed_agent;
pub(crate) use manual::install_agent;
pub(crate) use probe::{check_agent_status, detect_shell, query_digest};

#[cfg(test)]
pub(crate) use managed::{managed_paths, unpack_agent};
#[cfg(all(test, unix))]
pub(crate) use manual::prepare_local_agent;
#[cfg(test)]
pub(crate) use probe::{parse_agent_digest, parse_agent_version};

use crate::{Action, Config, CoreError, RelayShell};

pub(crate) const LEGACY_AGENT: &str = "ssh-proxy-agent";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentTarget {
    LinuxX64,
    WindowsX64,
    AndroidArm64,
}

/// An XZ-compressed relay executable and its uncompressed size and SHA-256.
pub struct AgentAsset {
    pub target: AgentTarget,
    pub xz: &'static [u8],
    pub size: u64,
    pub sha256: [u8; 32],
}

pub(crate) struct ManagedAgentOutcome {
    pub path: String,
    pub shell: RelayShell,
    pub changed: Option<bool>, // None = untouched, Some(false) = fresh install, Some(true) = updated
    pub sha256: Option<String>,
}

pub(crate) fn resolves_managed_agent(config: &Config, action: &Action) -> bool {
    !config.agent_assets.is_empty()
        && !config.agent_path_explicit
        && config.agent_path == LEGACY_AGENT
        && !matches!(
            action,
            Action::AgentInstall { .. } | Action::AgentInstallCli { .. }
        )
}

fn missing_agent(path: &str) -> CoreError {
    agent_error(
        "AGENT_MISSING",
        format!("Relay agent is not installed at {path}"),
    )
}

fn agent_error(code: &str, message: impl Into<String>) -> CoreError {
    CoreError::new(code, "environment", false, "agent_install", message)
}
