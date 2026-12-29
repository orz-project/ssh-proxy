//! Connection configuration and input validation.

use crate::{Action, AgentAsset, CoreError, Result, install::LEGACY_AGENT, paths, transport};
use serde::{Deserialize, Serialize};
use ssh_proxy_protocol::KillTarget;
use std::{
    num::NonZeroU32,
    path::{Path, PathBuf},
    str::FromStr,
    sync::Arc,
};

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum AuthMode {
    #[default]
    Auto,
    Key,
    Agent,
    Password,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RetryInput {
    Keyword(String),
    Number(u32),
}

impl RetryInput {
    fn from_arg(value: &str) -> Self {
        value
            .parse()
            .map(Self::Number)
            .unwrap_or_else(|_| Self::Keyword(value.to_owned()))
    }
}

/// Retry budget after the initial attempt, reset after 30 seconds of stability.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase", try_from = "RetryInput")]
pub enum Retry {
    Off,
    #[default]
    On,
    #[serde(untagged)]
    Count(u32),
}

impl FromStr for Retry {
    type Err = String;

    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
        RetryInput::from_arg(value).try_into()
    }
}

impl TryFrom<RetryInput> for Retry {
    type Error = String;

    fn try_from(value: RetryInput) -> std::result::Result<Self, Self::Error> {
        match value {
            RetryInput::Keyword(keyword) if keyword == "off" => Ok(Self::Off),
            RetryInput::Keyword(keyword) if keyword == "on" => Ok(Self::On),
            RetryInput::Number(count) => Ok(Self::Count(count)),
            _ => Err(String::from(
                "retry must be off, on, or a non-negative integer",
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase", try_from = "RetryInput")]
pub enum RetryDelay {
    #[default]
    Auto,
    #[serde(untagged)]
    Seconds(NonZeroU32),
}

impl FromStr for RetryDelay {
    type Err = String;

    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
        RetryInput::from_arg(value).try_into()
    }
}

impl TryFrom<RetryInput> for RetryDelay {
    type Error = String;

    fn try_from(value: RetryInput) -> std::result::Result<Self, Self::Error> {
        match value {
            RetryInput::Keyword(keyword) if keyword == "auto" => Some(Self::Auto),
            RetryInput::Number(seconds) => NonZeroU32::new(seconds).map(Self::Seconds),
            _ => None,
        }
        .ok_or_else(|| String::from("retry_delay must be auto or a positive integer"))
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub identities: Vec<PathBuf>,
    /// True when the user explicitly supplied `--identity` or an override file.
    pub explicit_identity: bool,
    /// Set by SSH configuration with `IdentityFile none`.
    pub skip_default_identity_files: bool,
    pub known_hosts: Vec<PathBuf>,
    pub auth: AuthMode,
    /// Optional decrypted private key supplied by a platform secure store.
    /// It is intentionally omitted from persisted configuration and serialized events.
    #[serde(skip)]
    pub identity_pem: Option<Arc<zeroize::Zeroizing<Vec<u8>>>>,
}

impl Endpoint {
    pub fn primary_known_hosts(&self) -> &Path {
        self.known_hosts
            .first()
            .map(PathBuf::as_path)
            .unwrap_or_else(|| Path::new(""))
    }
}

impl std::fmt::Debug for Endpoint {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Endpoint")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("user", &self.user)
            .field("identities", &self.identities)
            .field("explicit_identity", &self.explicit_identity)
            .field(
                "skip_default_identity_files",
                &self.skip_default_identity_files,
            )
            .field("known_hosts", &self.known_hosts)
            .field("auth", &self.auth)
            .field(
                "identity_pem",
                &self.identity_pem.as_ref().map(|_| "<in-memory-key>"),
            )
            .finish()
    }
}

impl Default for Endpoint {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: 22,
            user: std::env::var("USER")
                .or_else(|_| std::env::var("USERNAME"))
                .unwrap_or_default(),
            identities: Vec::new(),
            explicit_identity: false,
            skip_default_identity_files: false,
            known_hosts: vec![paths::default_known_hosts_path()],
            auth: AuthMode::Auto,
            identity_pem: None,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub relay: Endpoint,
    pub jumps: Vec<Endpoint>,
    pub agent_path: String,
    #[serde(skip)]
    pub agent_path_explicit: bool,
    #[serde(skip)]
    pub agent_assets: &'static [AgentAsset],
    #[serde(skip)]
    pub agent_install_approved: bool,
    pub retry: Retry,
    pub retry_delay: RetryDelay,
    pub connect_timeout_secs: u64,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Config")
            .field("relay", &self.relay)
            .field("jumps", &self.jumps)
            .field("agent_path", &self.agent_path)
            .field("retry", &self.retry)
            .field("retry_delay", &self.retry_delay)
            .field("connect_timeout_secs", &self.connect_timeout_secs)
            .finish()
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            relay: Endpoint::default(),
            jumps: Vec::new(),
            agent_path: LEGACY_AGENT.into(),
            agent_path_explicit: false,
            agent_assets: &[],
            agent_install_approved: false,
            retry: Retry::default(),
            retry_delay: RetryDelay::default(),
            connect_timeout_secs: 15,
        }
    }
}

pub fn validate(config: &Config, action: &Action) -> Result<()> {
    if config.jumps.len() > 4 {
        return Err(CoreError::config_code(
            "TOO_MANY_JUMPS",
            "At most four jump hosts are supported",
        ));
    }
    for endpoint in config.jumps.iter().chain(std::iter::once(&config.relay)) {
        if endpoint.explicit_identity
            && (endpoint.identities.is_empty() || endpoint.auth == AuthMode::Password)
        {
            return Err(CoreError::config_code(
                "INVALID_IDENTITY",
                "An explicit identity requires a private-key path and cannot use password-only authentication",
            ));
        }
        validate_host(&endpoint.host)?;
        if endpoint.port == 0
            || endpoint.user.is_empty()
            || endpoint.user.len() > 256
            || endpoint.user.chars().any(char::is_control)
        {
            return Err(CoreError::config_code(
                "INVALID_ENDPOINT",
                "SSH user and port must be valid",
            ));
        }
        if endpoint.known_hosts.is_empty()
            || endpoint
                .known_hosts
                .iter()
                .any(|path| path.as_os_str().is_empty())
        {
            return Err(CoreError::config_code(
                "MISSING_KNOWN_HOSTS",
                "known_hosts path is required",
            ));
        }
    }
    if !(1..=300).contains(&config.connect_timeout_secs) {
        return Err(CoreError::config_code(
            "INVALID_TIMEOUT",
            "Connection timeout must be between 1 and 300 seconds",
        ));
    }
    transport::validate_agent_path(&config.agent_path)?;
    match action {
        Action::AgentInstallEmbedded if config.agent_assets.is_empty() => {
            return Err(CoreError::new(
                "AGENT_ASSET_MISSING",
                "configuration",
                false,
                "agent_install",
                "No embedded relay agent assets are present in this client build",
            ));
        }
        Action::AgentInstallEmbedded
            if config.agent_path_explicit || config.agent_path != LEGACY_AGENT =>
        {
            return Err(CoreError::config_code(
                "AGENT_EXPLICIT_PATH_NEEDS_FILE",
                "Embedded agent uses the managed path; provide a local file when --agent-path is specified",
            ));
        }
        Action::Publish {
            target_host,
            target_port,
            relay_port,
            device,
        } => {
            validate_host(target_host)?;
            if *target_port == 0 || *relay_port == 0 {
                return Err(CoreError::config_code(
                    "INVALID_PORT",
                    "Both ports must be between 1 and 65535",
                ));
            }
            validate_device(device)?;
        }
        Action::Connect {
            local_host,
            local_port,
            relay_port,
            device,
        } => {
            validate_host(local_host)?;
            if *local_port == 0 || *relay_port == 0 {
                return Err(CoreError::config_code(
                    "INVALID_PORT",
                    "Both ports must be between 1 and 65535",
                ));
            }
            validate_device(device)?;
        }
        Action::Kill {
            target: KillTarget::RelayPort { relay_port: 0 },
        } => {
            return Err(CoreError::config_code(
                "INVALID_PORT",
                "Relay port must be between 1 and 65535",
            ));
        }
        Action::Kill {
            target: KillTarget::Session { session_id },
        } if session_id.is_empty() || session_id.len() > 64 => {
            return Err(CoreError::config_code(
                "INVALID_SESSION_ID",
                "Session ID must be 1 to 64 characters",
            ));
        }
        Action::Speed {
            relay_port: Some(0),
        } => {
            return Err(CoreError::config_code(
                "INVALID_PORT",
                "Relay port must be between 1 and 65535",
            ));
        }
        Action::AgentInstall { sha256, .. }
            if sha256.len() != 64 || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) =>
        {
            return Err(CoreError::config_code(
                "INVALID_SHA256",
                "Agent installation requires a 64-character SHA-256 digest",
            ));
        }
        _ => {}
    }
    Ok(())
}

fn validate_device(device: &str) -> Result<()> {
    if device.is_empty() || device.len() > 256 || device.chars().any(char::is_control) {
        return Err(CoreError::config_code(
            "INVALID_DEVICE",
            "Device name must be 1 to 256 bytes without control characters",
        ));
    }
    Ok(())
}

fn validate_host(host: &str) -> Result<()> {
    if host.is_empty()
        || host.len() > 253
        || host.chars().any(|ch| ch.is_control() || ch.is_whitespace())
        || host.contains(['[', ']', ',', '*', '?', '!', '@', '|', '#', '/', '\\'])
    {
        return Err(CoreError::config_code(
            "INVALID_HOST",
            "Host must be an IPv4 address, IPv6 address, or DNS name",
        ));
    }
    Ok(())
}

/// Matches OpenSSH host wildcards with ASCII case folding and bounded backtracking.
pub fn matches_host_pattern(host: &[u8], pattern: &[u8]) -> bool {
    let mut host_index = 0;
    let mut pattern_index = 0;
    let mut wildcard = None;
    while host_index < host.len() {
        match pattern.get(pattern_index) {
            Some(b'*') => {
                pattern_index += 1;
                wildcard = Some((host_index, pattern_index));
            }
            Some(&byte) if byte == b'?' || byte.eq_ignore_ascii_case(&host[host_index]) => {
                pattern_index += 1;
                host_index += 1;
            }
            _ => match wildcard {
                Some((start, after_wildcard)) => {
                    host_index = start + 1;
                    pattern_index = after_wildcard;
                    wildcard = Some((host_index, pattern_index));
                }
                None => return false,
            },
        }
    }
    while pattern.get(pattern_index) == Some(&b'*') {
        pattern_index += 1;
    }
    pattern_index == pattern.len()
}
