//! Structured errors shared across core, presentation, WebUI, and CLI.

use serde::{Deserialize, Serialize};

pub type Result<T> = std::result::Result<T, CoreError>;

#[derive(Debug, Clone, Serialize, Deserialize, thiserror::Error)]
#[error("{code}: {safe_message}")]
pub struct CoreError {
    pub code: String,
    pub category: String,
    pub retryable: bool,
    pub operation: String,
    pub safe_message: String,
}

impl CoreError {
    pub(crate) fn new(
        code: &str,
        category: &str,
        retryable: bool,
        operation: &str,
        message: impl Into<String>,
    ) -> Self {
        Self {
            code: code.into(),
            category: category.into(),
            retryable,
            operation: operation.into(),
            safe_message: message.into(),
        }
    }

    pub(crate) fn cancelled() -> Self {
        Self::new(
            "CANCELLED",
            "user_stop",
            false,
            "task",
            "Operation cancelled",
        )
    }

    pub(crate) fn config(message: impl Into<String>) -> Self {
        Self::new(
            "INVALID_CONFIG",
            "configuration",
            false,
            "validate",
            message,
        )
    }

    pub(crate) fn config_code(code: &str, message: impl Into<String>) -> Self {
        Self::new(code, "configuration", false, "validate", message)
    }

    pub(crate) fn io(operation: &str, error: std::io::Error) -> Self {
        let retryable = !matches!(
            error.kind(),
            std::io::ErrorKind::PermissionDenied
                | std::io::ErrorKind::InvalidInput
                | std::io::ErrorKind::AddrInUse
        );
        Self::new(
            "IO_ERROR",
            "network",
            retryable,
            operation,
            error.to_string(),
        )
    }
}

impl From<russh::Error> for CoreError {
    fn from(error: russh::Error) -> Self {
        match error {
            russh::Error::NoCommonAlgo { .. } => Self::new(
                "SSH_ALGORITHMS",
                "configuration",
                false,
                "ssh",
                "No compatible SSH algorithms were negotiated",
            ),
            russh::Error::UnknownKey => Self::new(
                "HOST_KEY_UNTRUSTED",
                "identity",
                false,
                "ssh",
                "The server key could not be verified",
            ),
            _ => Self::new("SSH_ERROR", "network", true, "ssh", error.to_string()),
        }
    }
}

impl From<ssh_proxy_protocol::ProtocolError> for CoreError {
    fn from(error: ssh_proxy_protocol::ProtocolError) -> Self {
        use ssh_proxy_protocol::ProtocolError;
        match error {
            ProtocolError::Io(error) => Self::io("agent", error),
            _ => Self::new(
                "PROTOCOL_ERROR",
                "protocol",
                false,
                "agent",
                error.to_string(),
            ),
        }
    }
}
