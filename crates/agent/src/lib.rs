//! Stand-alone SSH relay agent. The SSH server carries the control stream and
//! provides dynamic reverse forwarding. This program owns fixed loopback ports.

mod account;
mod control;
mod forward;
mod ipc;
mod lifecycle;
pub mod logging;
mod session;
mod store;
#[cfg(windows)]
mod windows_security;

use std::{io, time::Duration};
use store::Store;

const MAX_CONNECTIONS: usize = 128;
const CONTROL_TIMEOUT: Duration = Duration::from_secs(10);
const HEARTBEAT: Duration = Duration::from_secs(15);
const LEASE: Duration = Duration::from_secs(45);
const SAFETY_CHECK: Duration = Duration::from_secs(5);
const COPY_BUFFER: usize = 128 * 1024;

type StreamResult<T> = Result<T, Failure>;

struct Failure {
    code: &'static str,
    message: &'static str,
    retryable: bool,
}

impl Failure {
    fn invalid() -> Self {
        Self {
            code: "INVALID_REQUEST",
            message: "invalid agent request",
            retryable: false,
        }
    }

    fn state(error: io::Error) -> Self {
        Self {
            code: "AGENT_STATE",
            message: "account state unavailable",
            retryable: matches!(
                error.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ),
        }
    }

    fn conflict() -> Self {
        Self {
            code: "PORT_CONFLICT",
            message: "relay port or session is already in use",
            retryable: true,
        }
    }

    fn stopped() -> Self {
        Self {
            code: "REMOTE_STOPPED",
            message: "the account stopped this session",
            retryable: false,
        }
    }

    fn reclaim() -> Self {
        Self {
            code: "RECLAIM_DENIED",
            message: "previous instance did not confirm release",
            retryable: true,
        }
    }

    fn missing() -> Self {
        Self {
            code: "NOT_FOUND",
            message: "publication is unavailable",
            retryable: false,
        }
    }
}

pub async fn run_stdio() -> io::Result<()> {
    let store = Store::open()?;
    control::serve(
        &store,
        tokio::io::join(tokio::io::stdin(), tokio::io::stdout()),
    )
    .await
}

#[cfg(test)]
mod tests;
