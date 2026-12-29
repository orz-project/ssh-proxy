use super::{
    DIAL_TIMEOUT, MAX_CONNECTIONS,
    control::{AgentChannel, CONTROL_TIMEOUT, exchange, protocol_error},
};
use crate::{
    Context, CoreError, EventKind, Result, TaskResult,
    transport::{self, Connected, SshHandle},
};
use ssh_proxy_protocol::{self as protocol, Bridge, Empty, Kind};
use std::{sync::Arc, time::Duration};
use tokio::{
    io::AsyncWriteExt,
    net::TcpListener,
    sync::Semaphore,
    time::{Instant, timeout},
};

async fn dynamic_forward(handle: &SshHandle) -> Result<u16> {
    let port = timeout(CONTROL_TIMEOUT, handle.tcpip_forward("127.0.0.1", 0))
        .await
        .map_err(|_| {
            CoreError::new(
                "FORWARD_TIMEOUT",
                "network",
                true,
                "publish",
                "Relay did not confirm a dynamic forward",
            )
        })?
        .map_err(|error| match error {
            russh::Error::RequestDenied => CoreError::new(
                "FORWARD_DENIED",
                "environment",
                false,
                "publish",
                "Relay SSH server denied reverse forwarding",
            ),
            other => other.into(),
        })?;
    u16::try_from(port)
        .ok()
        .filter(|port| *port != 0)
        .ok_or_else(|| protocol_error("publish", "Relay returned an invalid dynamic port"))
}

pub(super) async fn publication_ports(handle: &SshHandle, relay_port: u16) -> Result<(u16, u16)> {
    let first = dynamic_forward(handle).await?;
    let second = dynamic_forward(handle).await?;
    let duplicate = || protocol_error("publish", "Relay allocated a duplicate dynamic port");
    if first == second {
        return Err(duplicate());
    }
    if first != relay_port && second != relay_port {
        return Ok((first, second));
    }
    // Keep both listeners bound until sshd has allocated a distinct replacement.
    let replacement = dynamic_forward(handle).await?;
    if replacement == first || replacement == second {
        return Err(duplicate());
    }
    timeout(
        CONTROL_TIMEOUT,
        handle.cancel_tcpip_forward("127.0.0.1", u32::from(relay_port)),
    )
    .await
    .map_err(|_| {
        CoreError::new(
            "FORWARD_TIMEOUT",
            "network",
            true,
            "publish",
            "Relay did not confirm release of the publication port",
        )
    })??;
    let other = if first == relay_port { second } else { first };
    Ok((other, replacement))
}

pub(super) async fn forward_access(
    listener: Arc<TcpListener>,
    handle: Arc<SshHandle>,
    relay_port: u16,
    connected: &Connected,
    context: &Context,
) -> Result<()> {
    let permits = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let cancel = connected.cancel_token().child_token();
    let mut last_cap_warning: Option<Instant> = None;
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(()),
            connection = listener.accept() => {
                let (mut local, origin) = match connection {
                    Ok(connection) => connection,
                    Err(error) => return Err(CoreError::io("accept", error)),
                };
                let Ok(permit) = permits.clone().try_acquire_owned() else {
                    let now = Instant::now();
                    if last_cap_warning.is_none_or(|prev| now.duration_since(prev) >= Duration::from_secs(5)) {
                        last_cap_warning = Some(now);
                        context
                            .emit(EventKind::Warning {
                                code: "MAX_CONNECTIONS".into(),
                                message: format!("Local access connection limit ({MAX_CONNECTIONS}) reached"),
                            })
                            .await;
                    }
                    let _ = local.shutdown().await;
                    continue;
                };
                let handle = handle.clone();
                let worker_cancel = cancel.clone();
                connected.track_worker(async move {
                    let _permit = permit;
                    let _ = local.set_nodelay(true);
                    let channel = tokio::select! {
                        biased;
                        _ = worker_cancel.cancelled() => return,
                        res = timeout(DIAL_TIMEOUT, handle.channel_open_direct_tcpip(
                            "127.0.0.1", u32::from(relay_port), origin.ip().to_string(), u32::from(origin.port())
                        )) => res,
                    };
                    if let Ok(Ok(channel)) = channel {
                        let mut remote = channel.into_stream();
                        let _ = worker_cancel
                            .run_until_cancelled(transport::copy_stream(&mut local, &mut remote))
                            .await;
                    }
                });
            }
        }
    }
}

pub(super) async fn run_speed(
    mut agent: AgentChannel,
    context: &Context,
    relay_port: Option<u16>,
) -> Result<()> {
    let _: Empty = if let Some(relay_port) = relay_port {
        exchange(
            &mut agent,
            Kind::StartBridge,
            Kind::Ack,
            &Bridge { relay_port },
        )
        .await?
    } else {
        exchange(&mut agent, Kind::StartSpeed, Kind::Ack, &Empty {}).await?
    };
    let result = protocol::speed::run_client(&mut agent.into_inner())
        .await
        .map_err(|error| CoreError::io("speed", error))?;
    context
        .emit(EventKind::Result {
            result: TaskResult::Speed(result),
        })
        .await;
    Ok(())
}
