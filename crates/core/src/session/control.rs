//! Agent negotiation, request/reply validation, and active-session heartbeats.

use crate::{
    Context, CoreError, RelayShell, Result,
    transport::{self, SshHandle},
};
use serde::{Serialize, de::DeserializeOwned};
use ssh_proxy_protocol::{
    self as protocol, Empty, Framed, HelloAck, Kind, StopPayload, StopReason,
};
use std::{collections::VecDeque, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::{Instant, MissedTickBehavior, interval, timeout},
};

const HEARTBEAT: Duration = Duration::from_secs(15);
pub(super) const CONTROL_TIMEOUT: Duration = Duration::from_secs(15);
pub(super) type AgentChannel = Framed<russh::ChannelStream<russh::client::Msg>>;

pub(super) async fn negotiate(
    agent_path: &str,
    shell: RelayShell,
    connect_timeout_secs: u64,
    handle: &SshHandle,
) -> Result<(AgentChannel, HelloAck)> {
    let command = transport::agent_command(agent_path, shell)?;
    timeout(Duration::from_secs(connect_timeout_secs), async {
        let mut channel = transport::open_session_channel(handle).await?;
        channel.exec(true, command).await?;
        transport::wait_channel_ready(&mut channel, "AGENT_EXEC").await?;
        let mut agent = Framed::new(channel.into_stream());
        agent.send(Kind::Hello, 1, &Empty {}).await?;
        let frame = match agent.recv().await {
            Err(protocol::ProtocolError::Io(error))
                if error.kind() == std::io::ErrorKind::UnexpectedEof && !handle.is_closed() =>
            {
                return Err(CoreError::new(
                    "AGENT_START",
                    "environment",
                    false,
                    "hello",
                    "Remote agent exited before negotiation; verify its path, permissions, and platform",
                ));
            }
            other => other?,
        };
        let hello: HelloAck = decode_reply(frame, Kind::HelloAck, 1)?;
        Ok((agent, hello))
    })
    .await
    .map_err(|_| {
        CoreError::new(
            "AGENT_TIMEOUT",
            "network",
            true,
            "hello",
            "Relay agent negotiation timed out",
        )
    })?
}

pub(super) async fn exchange<T: Serialize, R: DeserializeOwned>(
    agent: &mut AgentChannel,
    operation: Kind,
    expected: Kind,
    request: &T,
) -> Result<R> {
    timeout(CONTROL_TIMEOUT, async {
        agent.send(operation, 2, request).await?;
        decode_reply(agent.recv().await?, expected, 2)
    })
    .await
    .map_err(|_| {
        CoreError::new(
            "CONTROL_TIMEOUT",
            "network",
            true,
            "agent",
            "Relay did not respond to the control request",
        )
    })?
}

fn decode_reply<R: DeserializeOwned>(
    frame: protocol::Frame,
    expected: Kind,
    request_id: u32,
) -> Result<R> {
    if frame.request_id != request_id {
        return Err(protocol_error("agent", "Unexpected relay request ID"));
    }
    if frame.kind == Kind::Error {
        let error: protocol::ErrorPayload = frame.decode()?;
        return Err(agent_error(error));
    }
    if frame.kind != expected {
        return Err(protocol_error("agent", "Unexpected relay message"));
    }
    frame.decode().map_err(Into::into)
}

pub(super) async fn monitor<S: AsyncRead + AsyncWrite + Unpin>(
    mut agent: Framed<S>,
    context: &Context,
) -> Result<()> {
    let mut heartbeat = interval(HEARTBEAT);
    heartbeat.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut id = 3;
    let mut pending = VecDeque::with_capacity(3);
    let mut expires = Instant::now() + HEARTBEAT * 3;
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(expires) => {
                return Err(CoreError::new("HEARTBEAT_TIMEOUT", "network", true, "control", "Relay heartbeat timed out"));
            }
            _ = heartbeat.tick() => {
                send_heartbeat(&mut agent, Kind::Ping, id).await?;
                if pending.len() == 3 { pending.pop_front(); }
                pending.push_back(id);
                id = (id.wrapping_add(1) & 0x7fff_ffff).max(3);
            }
            _ = context.network_changed() => {
                if pending.is_empty() {
                    send_heartbeat(&mut agent, Kind::Ping, id).await?;
                    pending.push_back(id);
                    id = (id.wrapping_add(1) & 0x7fff_ffff).max(3);
                }
            }
            frame = agent.recv() => {
                let frame = frame?;
                match frame.kind {
                    Kind::Ping => {
                        frame.decode::<Empty>()?;
                        send_heartbeat(&mut agent, Kind::Pong, frame.request_id).await?;
                    }
                    Kind::Pong => {
                        frame.decode::<Empty>()?;
                        if let Some(index) = pending.iter().position(|entry| *entry == frame.request_id) {
                            pending.remove(index);
                            expires = Instant::now() + HEARTBEAT * 3;
                        }
                    }
                    Kind::Stopped => {
                        let stopped: StopPayload = frame.decode()?;
                        return Err(match stopped.reason {
                            StopReason::RemoteStopped => remote_stop(),
                            StopReason::Reclaimed => reclaimed_stop(),
                            StopReason::LeaseExpired => CoreError::new(
                                "AGENT_STOPPED",
                                "network",
                                true,
                                "control",
                                "Relay heartbeat lease expired",
                            ),
                        });
                    }
                    Kind::Error => return Err(agent_error(frame.decode()?)),
                    _ => return Err(protocol_error("control", "Unexpected active-session message")),
                }
            }
        }
    }
}

async fn send_heartbeat<S: AsyncRead + AsyncWrite + Unpin>(
    agent: &mut Framed<S>,
    kind: Kind,
    id: u32,
) -> Result<()> {
    timeout(CONTROL_TIMEOUT, agent.send(kind, id, &Empty {}))
        .await
        .map_err(|_| {
            CoreError::new(
                "HEARTBEAT_TIMEOUT",
                "network",
                true,
                "control",
                "Relay control channel stopped accepting data",
            )
        })??;
    Ok(())
}

pub(super) fn protocol_error(operation: &str, message: impl Into<String>) -> CoreError {
    CoreError::new("AGENT_PROTOCOL", "protocol", false, operation, message)
}

pub(super) fn remote_stop() -> CoreError {
    CoreError::new(
        "REMOTE_STOPPED",
        "remote_stop",
        false,
        "control",
        "Relay stopped the account session",
    )
}

fn reclaimed_stop() -> CoreError {
    CoreError::new(
        "RECLAIMED",
        "remote_stop",
        false,
        "control",
        "Session was reclaimed by a newer connection",
    )
}

pub(crate) fn agent_error(error: protocol::ErrorPayload) -> CoreError {
    if error.code == "REMOTE_STOPPED" {
        return remote_stop();
    }
    let (code, message, retryable) = match error.code.as_str() {
        "INVALID_REQUEST" => (
            "INVALID_REQUEST",
            "Relay rejected an invalid request",
            false,
        ),
        "STOP_TIMEOUT" => (
            "STOP_TIMEOUT",
            "Timed out confirming all relay sessions stopped",
            true,
        ),
        "PORT_CONFLICT" => ("PORT_CONFLICT", "Relay port is occupied", true),
        "RECLAIM_DENIED" => (
            "RECLAIM_DENIED",
            "Relay could not release the earlier session",
            true,
        ),
        "BIND_FAILED" => ("BIND_FAILED", "Relay could not bind the stable port", false),
        "AGENT_STATE" => (
            "AGENT_STATE",
            "Relay account state is unavailable",
            error.retryable,
        ),
        "LIST_LIMIT" => (
            "LIST_LIMIT",
            "Relay session list exceeds the protocol limit",
            false,
        ),
        "NOT_FOUND" => (
            "NOT_FOUND",
            "Requested relay publication was not found",
            false,
        ),
        _ => (
            "AGENT_ERROR",
            "Relay agent reported an unexpected error",
            error.retryable,
        ),
    };
    CoreError::new(code, "agent", retryable, "agent", message)
}
