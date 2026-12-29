pub(crate) mod auth;
mod handler;
pub(crate) mod host_key;
mod shell;
mod stream;

pub(crate) use auth::authenticate;
pub(crate) use handler::{Destination, ForwardTarget, TunnelHandler};
#[cfg(test)]
pub(crate) use handler::{Forwarding, RelayIdentity};
#[cfg(not(test))]
use handler::{Forwarding, RelayIdentity};
pub(crate) use shell::{RelayShell, agent_command, quote_agent_path, validate_agent_path};
pub(crate) use stream::copy_stream;
#[cfg(test)]
pub(crate) use stream::{CancelStream, TransportStream};
#[cfg(not(test))]
use stream::{CancelStream, TransportStream};

use crate::{Context, CoreError, Endpoint, Result, Scope, State};
use russh::{Channel, ChannelMsg, client};
use std::{
    future::Future,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpStream, sync::Semaphore, time::timeout};
use tokio_util::sync::CancellationToken;

pub(crate) type SshHandle = client::Handle<TunnelHandler>;

pub(crate) struct Connected {
    pub(crate) handle: Option<Arc<SshHandle>>,
    pub(crate) jumps: Vec<SshHandle>,
    pub(crate) forwarding: Forwarding,
    pub(crate) closed: CancellationToken,
}

impl Drop for Connected {
    fn drop(&mut self) {
        // A cancelled/aborted caller may skip close(). In particular, install
        // transports use a separate scope so normal SFTP cleanup can finish;
        // they must nevertheless close when their owning future is dropped.
        self.forwarding.scope.token().cancel();
    }
}

impl Connected {
    pub fn handle(&self) -> &Arc<SshHandle> {
        self.handle.as_ref().expect("connected SSH handle")
    }

    pub fn cancel_token(&self) -> &CancellationToken {
        self.forwarding.scope.token()
    }

    pub fn track_worker(&self, future: impl Future<Output = ()> + Send + 'static) {
        self.forwarding.spawn(future);
    }

    pub fn set_targets(&self, targets: Vec<ForwardTarget>) {
        *self
            .forwarding
            .targets
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = targets;
    }

    pub async fn close(&mut self) {
        self.forwarding.scope.close_and_wait().await;
        let wait_for_relay = self.handle.is_some();
        if let Some(handle) = self.handle.take() {
            let _ = timeout(
                Duration::from_secs(1),
                handle.disconnect(russh::Disconnect::ByApplication, "Task stopped", ""),
            )
            .await;
            drop(handle);
        }
        for handle in &self.jumps {
            let _ = timeout(
                Duration::from_secs(1),
                handle.disconnect(russh::Disconnect::ByApplication, "Task stopped", ""),
            )
            .await;
        }
        let handles = self.jumps.drain(..).rev();
        let _ = timeout(Duration::from_secs(2), async {
            for handle in handles {
                let _ = handle.await;
            }
            if wait_for_relay {
                self.closed.cancelled().await;
            }
        })
        .await;
    }
}

pub(crate) async fn connect(
    endpoint: &Endpoint,
    jumps: &[Endpoint],
    context: &Context,
    timeout_secs: u64,
    scope: Scope,
) -> Result<Connected> {
    let forwarding = Forwarding {
        targets: Arc::new(Mutex::new(Vec::new())),
        scope: scope.clone(),
        permits: Arc::new(Semaphore::new(crate::session::MAX_CONNECTIONS)),
        speed_permits: Arc::new(Semaphore::new(4)),
    };
    let mut connected = Connected {
        handle: None,
        jumps: Vec::with_capacity(jumps.len() + 1),
        forwarding,
        closed: CancellationToken::new(),
    };
    let task_cancel = context.cancelled();
    let result = tokio::select! {
        biased;
        _ = task_cancel.cancelled() => Err(CoreError::cancelled()),
        _ = scope.token().cancelled() => Err(CoreError::cancelled()),
        result = open_hops(endpoint, jumps, context, Duration::from_secs(timeout_secs), &mut connected) => result,
    };
    if let Err(error) = result {
        connected.close().await;
        return Err(error);
    }
    connected.handle = connected.jumps.pop().map(Arc::new);
    Ok(connected)
}

pub(crate) fn client_config() -> client::Config {
    let mut config = client::Config::default();
    config.channel_buffer_size = 4;
    config.window_size = 240 * 1024;
    config.receive_window_mode = russh::ReceiveWindowMode::OnConsumption;
    config.keepalive_interval = Some(Duration::from_secs(15));
    config.keepalive_max = 3;
    config.nodelay = true;
    config
}

async fn open_hops(
    endpoint: &Endpoint,
    jumps: &[Endpoint],
    context: &Context,
    deadline: Duration,
    connected: &mut Connected,
) -> Result<()> {
    let config = Arc::new(client_config());
    for (index, next) in jumps.iter().chain(std::iter::once(endpoint)).enumerate() {
        let relay = index == jumps.len();
        let handler = TunnelHandler {
            identity: RelayIdentity {
                endpoint: next.clone(),
                context: context.clone(),
                verified: None,
                _closed: relay.then(|| connected.closed.clone().drop_guard()),
            },
            forwarding: relay.then(|| connected.forwarding.clone()),
        };
        context
            .state(State::Resolving, format!("Resolving {}", next.host))
            .await;
        let cancel = connected.forwarding.scope.token().clone();
        let handle = if let Some(previous) = connected.jumps.last() {
            context
                .state(
                    State::Connecting,
                    format!("Opening SSH jump to {}", next.host),
                )
                .await;
            let channel = timeout(
                deadline,
                previous.channel_open_direct_tcpip(
                    next.host.clone(),
                    u32::from(next.port),
                    "127.0.0.1",
                    0,
                ),
            )
            .await
            .map_err(|_| connect_timeout("jump"))??;
            let stream = CancelStream::new(
                TransportStream::Jump(Box::new(channel.into_stream())),
                cancel,
            );
            context
                .with_connect_timeout(
                    deadline,
                    "jump",
                    client::connect_stream(config.clone(), stream, handler),
                )
                .await?
        } else {
            context
                .state(State::Connecting, format!("Connecting to {}", next.host))
                .await;
            let stream = timeout(
                deadline,
                TcpStream::connect((next.host.as_str(), next.port)),
            )
            .await
            .map_err(|_| connect_timeout("connect"))?
            .map_err(|error| CoreError::io("connect", error))?;
            let _ = stream.set_nodelay(true);
            let stream = CancelStream::new(TransportStream::Tcp(stream), cancel);
            context
                .with_connect_timeout(
                    deadline,
                    "connect",
                    client::connect_stream(config.clone(), stream, handler),
                )
                .await?
        };
        connected.jumps.push(handle);
        let handle = connected.jumps.last_mut().expect("just opened SSH handle");
        context
            .with_connect_timeout(
                deadline,
                "authenticate",
                authenticate(handle, next, context),
            )
            .await?;
    }
    Ok(())
}

pub(crate) fn connect_timeout(operation: &str) -> CoreError {
    CoreError::new(
        "CONNECT_TIMEOUT",
        "network",
        true,
        operation,
        "SSH connection timed out",
    )
}

pub(crate) async fn open_session_channel(handle: &SshHandle) -> Result<Channel<client::Msg>> {
    // OpenSSH may release a session slot just after the previous channel closes.
    let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
    loop {
        match handle.channel_open_session().await {
            Err(russh::Error::ChannelOpenFailure(_)) if tokio::time::Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            result => return Ok(result?),
        }
    }
}

pub(crate) async fn wait_channel_ready(
    channel: &mut Channel<client::Msg>,
    code: &str,
) -> Result<()> {
    loop {
        match channel.wait().await {
            Some(ChannelMsg::Success) => return Ok(()),
            // russh delivers an explicit Close for a peer-closed channel.
            // Losing the entire SSH session instead drops the message sender.
            None => return Err(russh::Error::Disconnect.into()),
            Some(ChannelMsg::Failure | ChannelMsg::Eof | ChannelMsg::Close) => {
                return Err(CoreError::new(
                    code,
                    "environment",
                    false,
                    "ssh",
                    "Relay rejected or closed the SSH channel request",
                ));
            }
            _ => {}
        }
    }
}
