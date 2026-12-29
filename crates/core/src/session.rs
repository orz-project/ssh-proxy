pub(crate) mod agent;
pub(crate) mod control;
mod forward;

use crate::{
    Action, Config, Context, CoreError, Result, Scope,
    transport::{self, Destination},
};
use std::{sync::Arc, time::Duration};
use tokio::{net::TcpListener, time::timeout};
use tokio_util::sync::CancellationToken;

pub(crate) const MAX_CONNECTIONS: usize = 128;
pub(crate) const COPY_BUFFER: usize = 128 * 1024;
pub(crate) const DIAL_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Default)]
pub(crate) struct RelayState {
    pub generation: Option<u64>,
}

// Local access listeners and publish destinations are prepared once per task.
pub(crate) enum Forwarding {
    Publish { destination: Destination },
    Access { listener: Arc<TcpListener> },
    None,
}

impl Forwarding {
    pub(crate) async fn prepare(config: &Config, action: &Action) -> Result<Self> {
        match action {
            Action::Publish {
                target_host,
                target_port,
                ..
            } => Ok(Self::Publish {
                destination: Destination::Tcp(target_host.clone(), *target_port),
            }),
            Action::Connect {
                local_host,
                local_port,
                ..
            } => {
                let listener = timeout(
                    Duration::from_secs(config.connect_timeout_secs),
                    TcpListener::bind((local_host.as_str(), *local_port)),
                )
                .await
                .map_err(|_| CoreError::config("Local listener hostname lookup timed out"))?
                .map_err(|error| {
                    CoreError::new(
                        "LOCAL_BIND",
                        "configuration",
                        false,
                        "bind",
                        error.to_string(),
                    )
                })?;
                Ok(Self::Access {
                    listener: Arc::new(listener),
                })
            }
            _ => Ok(Self::None),
        }
    }
}

pub(crate) async fn run_attempt(
    config: &Config,
    action: &Action,
    context: &Context,
    attempt_scope: &Scope,
    relay: &mut RelayState,
    forwarding: &Forwarding,
) -> Result<()> {
    let resolve_agent = agent::should_resolve_managed(config, action);
    let installing = matches!(
        action,
        Action::AgentInstall { .. } | Action::AgentInstallCli { .. } | Action::AgentInstallEmbedded
    ) || resolve_agent && matches!(action, Action::Publish { .. });
    // Keep the authenticated transport available until SFTP cancellation cleanup finishes.
    let transport_scope = if installing {
        Scope::new(CancellationToken::new())
    } else {
        attempt_scope.clone()
    };
    let mut connected = transport::connect(
        &config.relay,
        &config.jumps,
        context,
        config.connect_timeout_secs,
        transport_scope.clone(),
    )
    .await?;
    let prepared = agent::prepare(config, action, context, &connected, resolve_agent).await;
    let result = match prepared {
        Ok(prepared) => {
            tokio::select! {
                biased;
                _ = attempt_scope.token().cancelled() => Err(CoreError::cancelled()),
                result = agent::execute(config, action, context, relay, &connected, forwarding, prepared) => result,
            }
        }
        Err(error) => Err(error),
    };
    context.finish_ready();
    connected.close().await;
    transport_scope.close_and_wait().await;
    result
}
