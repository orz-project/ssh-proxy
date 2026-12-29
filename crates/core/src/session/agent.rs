//! Agent-mode execution for publish, connect, list, kill, speed, and agent management.

use super::{
    Forwarding, RelayState,
    control::{exchange, monitor, negotiate, protocol_error, remote_stop},
    forward::{forward_access, publication_ports, run_speed},
};
use crate::{
    Action, AgentInstallResult, Config, Context, CoreError, EventKind, RelayShell, Result, State,
    TaskResult,
    install::{
        ManagedAgentOutcome, check_agent_status, detect_shell, install_agent, managed_agent,
        query_digest, resolves_managed_agent,
    },
    transport::{Connected, Destination, ForwardTarget, SshHandle},
};
use ssh_proxy_protocol::{
    ConnectRegister, Empty, KillRequest, KillResult, Kind, ListResponse, Publish, Ready,
    SessionRole,
};
use std::{sync::atomic::Ordering, time::Duration};

pub(super) enum Prepared {
    Check,
    Agent {
        agent_path: String,
        shell: RelayShell,
        install_outcome: Option<AgentInstallResult>,
        managed_outcome: Option<ManagedAgentOutcome>,
    },
}

/// Phase 1: resolve/install the relay agent over a transport kept alive until
/// SFTP cancellation cleanup completes.
pub(super) async fn prepare(
    config: &Config,
    action: &Action,
    context: &Context,
    connected: &Connected,
    resolve_agent: bool,
) -> Result<Prepared> {
    // Status checking resolves its own path and shell without updating an agent.
    // Preparing a normal session here would repeat those probes and SFTP checks.
    if matches!(action, Action::AgentCheck) {
        return Ok(Prepared::Check);
    }
    let mut install_outcome: Option<AgentInstallResult> = None;
    let mut managed_outcome: Option<ManagedAgentOutcome> = None;

    // Resolve on every authenticated connection. A reconnect can reach a
    // different relay node or an account whose login shell has changed.
    let (agent_path, shell) = if resolve_agent {
        let outcome = managed_agent(config, action, context, connected.handle()).await?;
        let resolved = (outcome.path.clone(), outcome.shell);
        managed_outcome = Some(outcome);
        resolved
    } else {
        let detected = context
            .cancelled()
            .run_until_cancelled(detect_shell(config, connected.handle()))
            .await
            .ok_or_else(CoreError::cancelled)??;
        (config.agent_path.clone(), detected)
    };

    match action {
        Action::AgentInstall { local_path, sha256 } => {
            install_outcome = Some(
                install_agent(
                    config,
                    local_path,
                    Some(sha256),
                    shell,
                    context,
                    connected.handle(),
                )
                .await?,
            );
        }
        Action::AgentInstallCli { local_path } => {
            install_outcome = Some(
                install_agent(config, local_path, None, shell, context, connected.handle()).await?,
            );
        }
        _ => {}
    }

    Ok(Prepared::Agent {
        agent_path,
        shell,
        install_outcome,
        managed_outcome,
    })
}

/// Phase 2: negotiate and run the active session; cancelled promptly by the attempt scope.
#[allow(clippy::too_many_arguments)]
pub(super) async fn execute(
    config: &Config,
    action: &Action,
    context: &Context,
    relay: &mut RelayState,
    connected: &Connected,
    forwarding: &Forwarding,
    prepared: Prepared,
) -> Result<()> {
    let Prepared::Agent {
        agent_path,
        shell,
        install_outcome,
        managed_outcome,
    } = prepared
    else {
        context
            .state(State::AgentNegotiating, "Checking relay agent status")
            .await;
        let status = check_agent_status(config, context, connected.handle()).await?;
        emit_result(context, TaskResult::AgentCheck(status)).await;
        return Ok(());
    };

    context
        .state(State::AgentNegotiating, "Starting the native relay agent")
        .await;
    let (mut agent, hello) = negotiate(
        &agent_path,
        shell,
        config.connect_timeout_secs,
        connected.handle(),
    )
    .await?;

    match action {
        Action::Publish {
            target_host,
            target_port,
            relay_port,
            device,
        } => {
            pin_generation(&mut relay.generation, hello.generation)?;
            let Forwarding::Publish { destination } = forwarding else {
                unreachable!("publish task owns a destination")
            };
            let (data_port, speed_port) =
                publication_ports(connected.handle(), *relay_port).await?;
            connected.set_targets(vec![
                ForwardTarget {
                    port: data_port,
                    destination: destination.clone(),
                },
                ForwardTarget {
                    port: speed_port,
                    destination: Destination::Speed,
                },
            ]);
            context
                .state(State::Registering, "Registering the publication")
                .await;
            let request = Publish {
                session_id: context.session_id.clone(),
                resume_secret: context.resume_secret.to_string(),
                generation: relay.generation,
                relay_port: *relay_port,
                data_port,
                speed_port,
                host: target_host.to_owned(),
                port: *target_port,
                device: device.to_owned(),
            };
            let ready: Ready = exchange(&mut agent, Kind::Publish, Kind::Ready, &request).await?;
            confirm_generation(&mut relay.generation, ready.generation, context)?;
            confirm_publication(&ready, &request, speed_port)?;
            context
                .ready("Relay publish ready", format!("127.0.0.1:{relay_port}"))
                .await;
            monitor(agent, context).await
        }
        Action::Connect {
            local_host,
            local_port,
            relay_port,
            device,
        } => {
            pin_generation(&mut relay.generation, hello.generation)?;
            context
                .state(State::Registering, "Registering the connection")
                .await;
            let request = ConnectRegister {
                session_id: context.session_id.clone(),
                resume_secret: context.resume_secret.to_string(),
                generation: relay.generation,
                relay_port: *relay_port,
                host: local_host.clone(),
                port: *local_port,
                device: device.clone(),
            };
            let ready: Ready =
                exchange(&mut agent, Kind::ConnectRegister, Kind::Ready, &request).await?;
            confirm_connection(&ready, &request)?;
            confirm_generation(&mut relay.generation, ready.generation, context)?;
            let Forwarding::Access { listener } = forwarding else {
                unreachable!("connect task owns a local listener")
            };
            let address = listener
                .local_addr()
                .map_err(|error| CoreError::io("bind", error))?;
            context
                .ready("Relay access ready", address.to_string())
                .await;
            tokio::select! {
                biased;
                result = monitor(agent, context) => result,
                result = forward_access(
                    listener.clone(),
                    connected.handle().clone(),
                    *relay_port,
                    connected,
                    context,
                ) => result,
            }
        }
        Action::List => {
            let response: ListResponse =
                exchange(&mut agent, Kind::List, Kind::ListResult, &Empty {}).await?;
            let mut records = response.records;
            for record in &records {
                record.validate()?;
            }
            records.sort_by_key(|record| (record.relay_port, record.started_at));
            emit_result(context, TaskResult::List { records }).await;
            Ok(())
        }
        Action::Kill { target } => {
            let result: KillResult = exchange(
                &mut agent,
                Kind::Kill,
                Kind::KillResult,
                &KillRequest {
                    target: target.clone(),
                },
            )
            .await?;
            emit_result(context, TaskResult::Kill(result)).await;
            Ok(())
        }
        Action::Speed { relay_port } => run_speed(agent, context, *relay_port).await,
        Action::AgentInstallEmbedded => {
            // Release the negotiation channel before running `digest` on MaxSessions=1 relays.
            drop(agent);
            let outcome = managed_outcome.expect("embedded install outcome");
            let (version, sha256) = resolve_installed_info(
                connected.handle(),
                &agent_path,
                shell,
                Duration::from_secs(config.connect_timeout_secs),
                outcome.sha256,
            )
            .await?;
            emit_result(
                context,
                TaskResult::AgentInstall(AgentInstallResult {
                    installed: true,
                    updated: outcome.changed.unwrap_or(false),
                    path: agent_path,
                    version,
                    sha256,
                }),
            )
            .await;
            Ok(())
        }
        Action::AgentInstall { .. } | Action::AgentInstallCli { .. } => {
            // Release the negotiation channel before running `digest` on MaxSessions=1 relays.
            drop(agent);
            let mut result = install_outcome.expect("agent install outcome");
            let (version, sha256) = resolve_installed_info(
                connected.handle(),
                &agent_path,
                shell,
                Duration::from_secs(config.connect_timeout_secs),
                result.sha256,
            )
            .await?;
            result.version = version;
            result.sha256 = sha256;
            emit_result(context, TaskResult::AgentInstall(result)).await;
            Ok(())
        }
        Action::AgentCheck => unreachable!("handled above"),
    }
}

pub(crate) fn should_resolve_managed(config: &Config, action: &Action) -> bool {
    resolves_managed_agent(config, action) && !matches!(action, Action::AgentCheck)
}

async fn resolve_installed_info(
    handle: &SshHandle,
    agent_path: &str,
    shell: RelayShell,
    duration: Duration,
    known_sha256: Option<String>,
) -> Result<(Option<String>, Option<String>)> {
    if let Some((_, digest, version)) = query_digest(handle, agent_path, shell, duration).await? {
        return Ok((Some(version), known_sha256.or(Some(digest))));
    }
    Ok((None, known_sha256))
}

pub(crate) fn confirm_publication(ready: &Ready, request: &Publish, speed_port: u16) -> Result<()> {
    ready.record.validate()?;
    if ready.record.role != SessionRole::Publish
        || ready.record.relay_port != request.relay_port
        || ready.record.speed_port != Some(speed_port)
        || ready.record.session_id != request.session_id
    {
        return Err(protocol_error(
            "publish",
            "Relay confirmed a different publication",
        ));
    }
    Ok(())
}

pub(crate) fn confirm_connection(ready: &Ready, request: &ConnectRegister) -> Result<()> {
    ready.record.validate()?;
    if ready.record.role != SessionRole::Connect
        || ready.record.session_id != request.session_id
        || ready.record.relay_port != request.relay_port
        || ready.record.host.as_deref() != Some(request.host.as_str())
        || ready.record.port != Some(request.port)
    {
        return Err(protocol_error(
            "connect",
            "Relay confirmed a different connection",
        ));
    }
    Ok(())
}

async fn emit_result(context: &Context, result: TaskResult) {
    context.emit(EventKind::Result { result }).await;
}

pub(super) fn pin_generation(current: &mut Option<u64>, advertised: Option<u64>) -> Result<()> {
    if let Some(advertised) = advertised {
        if current.is_some_and(|previous| previous != advertised) {
            return Err(remote_stop());
        }
        *current = Some(advertised);
    }
    Ok(())
}

pub(super) fn confirm_generation(
    current: &mut Option<u64>,
    generation: u64,
    context: &Context,
) -> Result<()> {
    pin_generation(current, Some(generation))?;
    context.generation.store(generation, Ordering::Relaxed);
    Ok(())
}
