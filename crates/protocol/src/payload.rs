use crate::{ProtocolError, Result};
use serde::{Deserialize, Serialize};

pub const MAX_RECORD: usize = 2_048;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Empty {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HelloAck {
    pub max_connections: usize,
    pub generation: Option<u64>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SessionRole {
    Publish,
    Connect,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Publish {
    pub session_id: String,
    pub resume_secret: String,
    pub generation: Option<u64>,
    pub relay_port: u16,
    pub data_port: u16,
    pub speed_port: u16,
    pub host: String,
    pub port: u16,
    pub device: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ConnectRegister {
    pub session_id: String,
    pub resume_secret: String,
    pub generation: Option<u64>,
    pub relay_port: u16,
    pub host: String,
    pub port: u16,
    pub device: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionRecord {
    pub session_id: String,
    pub role: SessionRole,
    pub relay_port: u16,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub device: Option<String>,
    pub speed_port: Option<u16>,
    pub started_at: u64,
    pub instance_id: String,
}

impl SessionRecord {
    pub fn validate(&self) -> Result<()> {
        if self.relay_port == 0 {
            return Err(ProtocolError::Invalid(
                "relay_port must be in 1..65535".into(),
            ));
        }
        if matches!(self.port, Some(0)) {
            return Err(ProtocolError::Invalid("port must be in 1..65535".into()));
        }
        if self.role == SessionRole::Publish {
            match self.speed_port {
                Some(port) if port > 0 => {}
                _ => {
                    return Err(ProtocolError::Invalid(
                        "publish session requires non-zero speed_port".into(),
                    ));
                }
            }
        }
        if let Some(host) = &self.host
            && (host.is_empty() || host.len() > 253 || host.chars().any(char::is_control))
        {
            return Err(ProtocolError::Invalid("invalid host".into()));
        }
        if let Some(device) = &self.device
            && (device.is_empty() || device.len() > 256 || device.chars().any(char::is_control))
        {
            return Err(ProtocolError::Invalid("invalid device".into()));
        }
        if serde_json::to_vec(self)?.len() > MAX_RECORD {
            return Err(ProtocolError::Invalid(
                "session record exceeds 2048 bytes".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ready {
    pub generation: u64,
    pub instance_id: String,
    pub record: SessionRecord,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListResponse {
    pub records: Vec<SessionRecord>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "scope", rename_all = "snake_case")]
pub enum KillTarget {
    All,
    RelayPort { relay_port: u16 },
    Session { session_id: String },
}

impl<'de> Deserialize<'de> for KillTarget {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        // A serde unit variant silently ignores the remainder of an internally
        // tagged object, even with deny_unknown_fields. Decode All as an empty
        // struct variant so contradictory selectors cannot become a global kill.
        #[derive(Deserialize)]
        #[serde(tag = "scope", rename_all = "snake_case", deny_unknown_fields)]
        enum Target {
            All {},
            RelayPort { relay_port: u16 },
            Session { session_id: String },
        }
        Ok(match Target::deserialize(deserializer)? {
            Target::All {} => Self::All,
            Target::RelayPort { relay_port } => Self::RelayPort { relay_port },
            Target::Session { session_id } => Self::Session { session_id },
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct KillRequest {
    pub target: KillTarget,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct KillResult {
    pub stopped: usize,
    pub generation: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum StopReason {
    RemoteStopped,
    Reclaimed,
    LeaseExpired,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StopPayload {
    pub reason: StopReason,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bridge {
    pub relay_port: u16,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Reclaim {
    pub session_id: String,
    pub resume_secret: String,
    pub instance_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorPayload {
    pub code: String,
    pub message: String,
    pub retryable: bool,
}
