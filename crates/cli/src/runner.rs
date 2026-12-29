use crate::{
    args::{AgentCommand, Command},
    auth, console, locale, output, register_stop_signal,
};
use ssh_proxy_app::{
    AppError, Delta, Limits, ServiceStop, SnapshotEvent, TaskManager,
    config::AppConfig,
    diagnostic::LocalizedText,
    errors::{EXIT_FAILED, EXIT_OK, EXIT_SIGINT},
    logging::Logger,
    request::{TaskOptions, TaskRequest},
};
use ssh_proxy_core::{Action, AuthResponse};
use std::io::{self, IsTerminal};
use std::sync::mpsc::TrySendError;
use tokio::sync::broadcast::error::RecvError;

pub(super) fn embedded_agent_assets() -> &'static [ssh_proxy_core::AgentAsset] {
    include!(concat!(env!("OUT_DIR"), "/agent_assets.rs"))
}

pub(super) struct RunMode {
    pub(super) json_output: bool,
    pub(super) verbose: bool,
    pub(super) interactive: bool,
}

pub(super) async fn run_task(
    command: Command,
    options: TaskOptions,
    settings: &AppConfig,
    logger: &Logger,
    config_path: &std::path::Path,
    mode: RunMode,
) -> Result<i32, AppError> {
    let RunMode {
        json_output,
        verbose,
        interactive,
    } = mode;
    if options.relay.is_empty() {
        return Err(AppError::localized_invalid(
            "MISSING_RELAY",
            LocalizedText::key("cli.output.missing_relay"),
        ));
    }
    let language = locale::language();
    let (action, agent_install_approved) = build_action(command, &options);

    let connection = options
        .resolve(settings, embedded_agent_assets(), agent_install_approved)
        .map_err(|text| AppError::localized_invalid("INVALID_CONFIG", text))?;
    let show_progress = matches!(action, Action::Publish { .. } | Action::Connect { .. });
    let mut progress = output::TaskProgress::new(&action, verbose, language);

    let manager = TaskManager::new(logger.clone(), Limits::default());
    let (_, mut deltas) = manager.subscribe();
    let (result_tx, status_tx, mut output_failures, output_done, status_done) =
        output::start_event_output(json_output)
            .map_err(|text| AppError::localized_failed("OUTPUT_ERROR", text))?;
    // Output setup must succeed before starting a self-owned SSH worker.
    // Retain the resolved configuration until the task id can join its runtime block.
    let start_config = (!json_output).then(|| connection.clone());
    let task_id = manager.start(TaskRequest::new(connection, action).with_prefix("cli"))?;
    if let Some(config) = start_config {
        let text = progress.start(
            &config,
            Some(output::RuntimeContext {
                config_path,
                settings,
                task_id: Some(&task_id),
            }),
        );
        let _ = status_tx.try_send(text);
    }

    let signal = register_stop_signal();
    tokio::pin!(signal);
    // Completion is reliable even if the best-effort broadcast receiver lags
    // past the only final task delta.
    let completion = manager.wait(&task_id);
    tokio::pin!(completion);
    let mut completed_outcome = None;
    let mut stop_code = None;
    let mut output_error: Option<LocalizedText> = None;
    let mut reported_error = None;
    let mut saw_result = false;
    let mut auth_request_id = None;
    let mut authentication_tasks = tokio::task::JoinSet::new();

    loop {
        while authentication_tasks.try_join_next().is_some() {}
        tokio::select! {
            biased;
            code = &mut signal, if stop_code.is_none() => {
                stop_code = Some(code);
                if code == EXIT_SIGINT {
                    let _ = manager.cancel(&task_id);
                } else {
                    let _ = manager.abort(&task_id);
                }
            }
            failure = output_failures.recv(), if output_error.is_none() => {
                output_error = Some(failure.map(LocalizedText::literal).unwrap_or_else(|| {
                    LocalizedText::key("cli.output.output_worker_stopped")
                }));
                let _ = manager.abort(&task_id);
            }
            recv = receive_task_delta(&manager, &task_id, &mut deltas) => {
                let delta = match recv {
                    Ok(delta) => delta,
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => break,
                };
                match delta {
                    Delta::AuthRequested { task_id: id, request }
                        if id == task_id && auth_request_id != Some(request.request_id) => {
                        auth_request_id = Some(request.request_id);
                        if json_output
                            && output_error.is_none()
                            && let Ok(line) = output::json_auth(request.request_id, &request.prompt)
                        {
                            let _ = result_tx.try_send(line);
                        }
                        let mgr = manager.clone();
                        let tid = id.clone();
                        authentication_tasks.spawn(async move {
                            let prompt = request.prompt;
                            let request_id = request.request_id;
                            let response = tokio::task::spawn_blocking(move || {
                                if verbose && io::stdin().is_terminal() {
                                    let mut block = output::TerminalBlock::new(output::TerminalTag::Debug, language.text("cli.output.authentication_task"));
                                    block.kv(language.text("cli.output.task"), &tid);
                                    eprint!("{}", output::render_terminal(&block.finish(), output::stderr_color()));
                                }
                                auth::authentication(prompt, language)
                            })
                            .await
                            .unwrap_or(AuthResponse::Cancel);
                            let _ = mgr.respond(&id, request_id, response);
                        });
                    }
                    Delta::TaskUpsert(snapshot) if snapshot.id == task_id => {
                        let mut status: Option<String> = None;
                        let mut rendered: Option<String> = None;
                        if let Some(event) = snapshot.last_event {
                            match event {
                                SnapshotEvent::State { state, message, retry_ms, address } => {
                                    if matches!(state, ssh_proxy_core::State::Resolving | ssh_proxy_core::State::Ready) {
                                        reported_error = None;
                                    }
                                    if json_output {
                                        if !(saw_result && !show_progress) && (show_progress || verbose || state != ssh_proxy_core::State::Stopped) {
                                            rendered = output::json_state(state, &message, retry_ms, address.as_deref()).ok();
                                        }
                                    } else {
                                        status = progress.state(state, &message, retry_ms, address.as_deref(), saw_result || snapshot.result.is_some());
                                    }
                                }
                                SnapshotEvent::Warning { code, message } => {
                                    if json_output {
                                        rendered = output::json_warning(&code, &message).ok();
                                    } else {
                                        status = Some(output::format_warning(&code, &message, language));
                                    }
                                }
                                SnapshotEvent::Error { error } => {
                                    if json_output && (snapshot.active || reported_error.as_ref() != Some(&error)) {
                                        reported_error = Some(error.clone());
                                        rendered = output::json_error(&error).ok();
                                    }
                                }
                                SnapshotEvent::Result { result } if output_error.is_none() && !saw_result => {
                                    saw_result = true;
                                    match output::format_result(&result, json_output, verbose, language) {
                                        Ok(line) => rendered = Some(line),
                                        Err(message) => {
                                            output_error = Some(LocalizedText::literal(message));
                                            let _ = manager.abort(&task_id);
                                        }
                                    }
                                }
                                SnapshotEvent::Auth { .. } | SnapshotEvent::Result { .. } => {}
                            }
                        }
                        if let Some(line) = status {
                            let _ = status_tx.try_send(line);
                        }
                        if output_error.is_none()
                            && let Some(line) = rendered
                        {
                            match result_tx.try_send(line) {
                                Ok(()) => {}
                                Err(TrySendError::Full(_)) => {
                                    output_error = Some(LocalizedText::key("cli.output.output_blocked"));
                                    let _ = manager.abort(&task_id);
                                }
                                Err(TrySendError::Disconnected(_)) => {
                                    output_error = Some(LocalizedText::key("cli.output.output_worker_stopped"));
                                    let _ = manager.abort(&task_id);
                                }
                            }
                        }
                        if !snapshot.active {
                            break;
                        }
                    }
                    _ => {}
                }
            }
            outcome = &mut completion => {
                completed_outcome = Some(outcome);
                break;
            }
        }
    }

    let outcome = match completed_outcome {
        Some(outcome) => outcome,
        None => completion.await,
    };
    // A retained outcome also carries the typed result. Recover it when the
    // result delta was lost or completion won the select before it was read.
    if output_error.is_none() {
        let result = outcome.as_ref().and_then(|outcome| outcome.result.as_ref());
        match output::format_unreported_result(result, saw_result, json_output, verbose, language)
            .and_then(|line| {
                line.map_or(Ok(()), |line| {
                    result_tx.try_send(line).map_err(|error| error.to_string())
                })
            }) {
            Ok(()) => {}
            Err(error) => output_error = Some(LocalizedText::literal(error)),
        }
    }
    if !json_output
        && output_error.is_none()
        && let Some(outcome) = &outcome
        && outcome.error.is_none()
        && let Some(line) =
            progress.finish(outcome.stopped_message.as_deref(), outcome.result.is_some())
    {
        let _ = status_tx.try_send(line);
    }
    drop(result_tx);
    drop(status_tx);
    manager.shutdown().await;

    if output_error.is_none() {
        let (output_result, _status_result) = tokio::join!(
            tokio::time::timeout(std::time::Duration::from_secs(2), output_done),
            tokio::time::timeout(std::time::Duration::from_millis(100), status_done),
        );
        match output_result {
            Ok(Ok(Ok(()))) => {}
            Ok(Ok(Err(error))) => output_error = Some(LocalizedText::literal(error)),
            Ok(Err(_)) => {
                output_error = Some(LocalizedText::key("cli.output.output_worker_stopped"));
            }
            Err(_) => {
                output_error = Some(LocalizedText::key("cli.output.output_timeout"));
            }
        }
    }

    if interactive {
        console::finish_authentication(&mut authentication_tasks, language).await;
    }

    if let Some(code) = stop_code {
        if code == EXIT_SIGINT
            && output_error.is_none()
            && outcome
                .as_ref()
                .is_some_and(|outcome| outcome.service_stop == Some(ServiceStop::Ended))
        {
            return Ok(EXIT_OK);
        }
        return Ok(code);
    }
    if let Some(error) = output_error {
        return Err(AppError::localized_failed(
            "OUTPUT_ERROR",
            LocalizedText::wrap("cli.output.output_failure", "error", error),
        ));
    }
    match outcome {
        Some(outcome) => {
            if let Some(error) = outcome.error {
                if json_output && reported_error.as_ref() == Some(&error) {
                    return Ok(error.exit_code);
                }
                return Err(error);
            }
            Ok(outcome.exit_code)
        }
        None => Ok(EXIT_FAILED),
    }
}

fn build_action(command: Command, options: &TaskOptions) -> (Action, bool) {
    let mut agent_install_approved = false;
    let action = match command {
        Command::Publish {
            local,
            relay_port,
            install_agent,
            device,
        } => {
            agent_install_approved = install_agent;
            Action::Publish {
                target_host: local.host,
                target_port: local.port,
                relay_port,
                device: device.unwrap_or_else(|| options.device.clone()),
            }
        }
        Command::Connect {
            local,
            relay_port,
            device,
        } => Action::Connect {
            local_host: local.host,
            local_port: local.port,
            relay_port,
            device: device.unwrap_or_else(|| options.device.clone()),
        },
        Command::List => Action::List,
        Command::Kill { target } => Action::Kill {
            target: target.into_target(),
        },
        Command::Speed { relay_port } => Action::Speed { relay_port },
        Command::Agent {
            command: AgentCommand::Check,
        } => Action::AgentCheck,
        Command::Agent {
            command: AgentCommand::Install { path: Some(path) },
        } => Action::AgentInstallCli { local_path: path },
        Command::Agent {
            command: AgentCommand::Install { path: None },
        } => Action::AgentInstallEmbedded,
        Command::Interactive | Command::Config { .. } | Command::Web { .. } => unreachable!(),
    };
    (action, agent_install_approved)
}

pub(super) async fn receive_task_delta(
    manager: &TaskManager,
    task_id: &str,
    deltas: &mut tokio::sync::broadcast::Receiver<Delta>,
) -> Result<Delta, RecvError> {
    match deltas.recv().await {
        Err(RecvError::Lagged(_)) => {
            let (snapshot, receiver) = manager.subscribe();
            *deltas = receiver;
            snapshot_task_delta(snapshot, task_id).ok_or(RecvError::Lagged(0))
        }
        result => result,
    }
}

pub(super) fn snapshot_task_delta(
    snapshot: ssh_proxy_app::Snapshot,
    task_id: &str,
) -> Option<Delta> {
    let task = snapshot.tasks.into_iter().find(|task| task.id == task_id)?;
    Some(if let Some(request) = task.auth {
        Delta::AuthRequested {
            task_id: task.id,
            request,
        }
    } else {
        Delta::TaskUpsert(Box::new(task))
    })
}
