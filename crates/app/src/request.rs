//! Shared editable request options and operation-to-action mapping for CLI and WebUI.

use crate::{config::AppConfig, diagnostic::LocalizedText, ssh_config};
use serde::{Deserialize, Serialize};
use ssh_proxy_core::{Action, AgentAsset, AuthMode, Config, KillTarget};
use std::path::PathBuf;

/// Editable inputs for one command or Web task. Empty overrides inherit SSH settings.
#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct TaskOptions {
    pub relay: String,
    pub ssh_port: Option<u16>,
    pub ssh_user: Option<String>,
    pub auth: AuthMode,
    pub identity: Option<PathBuf>,
    pub known_hosts: Option<PathBuf>,
    pub agent_path: String,
    pub agent_path_explicit: bool,
    pub connect_timeout_secs: Option<u64>,
    pub target_host: String,
    pub target_port: Option<u16>,
    pub local_host: String,
    pub local_port: Option<u16>,
    pub relay_port: Option<u16>,
    pub device: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kill_target: Option<KillTarget>,
}

impl Default for TaskOptions {
    fn default() -> Self {
        let defaults = Config::default();
        Self {
            relay: String::new(),
            ssh_port: None,
            ssh_user: None,
            auth: AuthMode::Auto,
            identity: None,
            known_hosts: None,
            agent_path: defaults.agent_path,
            agent_path_explicit: defaults.agent_path_explicit,
            connect_timeout_secs: None,
            target_host: "127.0.0.1".into(),
            target_port: None,
            local_host: "127.0.0.1".into(),
            local_port: None,
            relay_port: None,
            device: default_device_name(),
            kill_target: None,
        }
    }
}

pub fn default_device_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "device".into())
}

impl TaskOptions {
    pub fn resolve(
        &self,
        settings: &AppConfig,
        agent_assets: &'static [AgentAsset],
        agent_install_approved: bool,
    ) -> Result<Config, LocalizedText> {
        let mut connection = ssh_config::resolve(
            &self.relay,
            self.ssh_user.as_deref(),
            self.ssh_port,
            settings,
            self.identity.as_deref(),
            self.known_hosts.as_deref(),
        )
        .map_err(|error| crate::diagnostic::extract_localized_io(&error))?;
        if self.auth != AuthMode::Auto {
            connection.relay.auth = self.auth;
        }
        if self.auth == AuthMode::Password && self.identity.is_none() {
            // A password selection overrides inherited SSH/config.json keys, not
            // an explicitly supplied key (which the core correctly rejects).
            connection.relay.identities.clear();
            connection.relay.explicit_identity = false;
            connection.relay.identity_pem = None;
        }
        connection.agent_path.clone_from(&self.agent_path);
        connection.agent_path_explicit = self.agent_path_explicit;
        connection.agent_assets = agent_assets;
        connection.agent_install_approved = agent_install_approved;
        if let Some(timeout) = self.connect_timeout_secs {
            connection.connect_timeout_secs = timeout;
        }
        Ok(connection)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Publish,
    Connect,
    List,
    Kill,
    Speed,
    Check,
    Install,
}

impl Operation {
    pub fn action(self, options: &TaskOptions) -> Result<Action, LocalizedText> {
        let relay_port = || {
            options
                .relay_port
                .filter(|p| *p > 0)
                .ok_or_else(|| LocalizedText::key("app.diagnostic.request.relay_port"))
        };
        Ok(match self {
            Self::Publish => Action::Publish {
                target_host: options.target_host.clone(),
                target_port: options
                    .target_port
                    .filter(|p| *p > 0)
                    .ok_or_else(|| LocalizedText::key("app.diagnostic.request.target_port"))?,
                relay_port: relay_port()?,
                device: options.device.clone(),
            },
            Self::Connect => Action::Connect {
                local_host: options.local_host.clone(),
                local_port: options
                    .local_port
                    .filter(|p| *p > 0)
                    .ok_or_else(|| LocalizedText::key("app.diagnostic.request.local_port"))?,
                relay_port: relay_port()?,
                device: options.device.clone(),
            },
            Self::List => Action::List,
            Self::Kill => {
                let target = options
                    .kill_target
                    .clone()
                    .ok_or_else(|| LocalizedText::key("app.diagnostic.request.kill_scope"))?;
                Action::Kill { target }
            }
            Self::Speed => Action::Speed {
                relay_port: options.relay_port,
            },
            Self::Check => Action::AgentCheck,
            Self::Install => Action::AgentInstallEmbedded,
        })
    }
}

/// Complete launch request submitted to `TaskManager::start`.
pub struct TaskRequest {
    pub config: Config,
    pub action: Action,
    pub options: Option<TaskOptions>,
    pub prefix: &'static str,
}

impl TaskRequest {
    pub fn new(config: Config, action: Action) -> Self {
        Self {
            config,
            action,
            options: None,
            prefix: "task",
        }
    }

    pub fn with_options(mut self, options: TaskOptions) -> Self {
        self.options = Some(options);
        self
    }

    pub fn with_prefix(mut self, prefix: &'static str) -> Self {
        self.prefix = prefix;
        self
    }
}
