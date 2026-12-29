use super::{bad_request, internal_error};
use crate::AppState;
use axum::{
    Json,
    body::Bytes,
    extract::{Path, State},
    http::StatusCode,
};
use serde::{Deserialize, Serialize};
use ssh_proxy_app::{
    Snapshot,
    config::{self, AppConfig},
    logging::LogLevel,
    request::{Operation, TaskOptions, TaskRequest},
    ssh_config::SshHostEntry,
};
use ssh_proxy_core::{AuthMode, AuthPrompt, AuthResponse};

pub(super) async fn task_snapshot(State(state): State<AppState>) -> Json<Snapshot> {
    Json(state.tasks.snapshot())
}

pub(super) async fn task_defaults(State(state): State<AppState>) -> Json<TaskOptions> {
    Json(state.startup.defaults.clone())
}

#[derive(Serialize)]
pub(super) struct SshHostsResponse {
    hosts: Vec<SshHostEntry>,
    warning: Option<String>,
}

pub(super) async fn list_ssh_hosts() -> Json<SshHostsResponse> {
    let response = match tokio::task::spawn_blocking(ssh_proxy_app::ssh_config::list_hosts).await {
        Ok(Ok(hosts)) => SshHostsResponse {
            hosts,
            warning: None,
        },
        Ok(Err(error)) => SshHostsResponse {
            hosts: Vec::new(),
            warning: Some(error.to_string()),
        },
        Err(_) => SshHostsResponse {
            hosts: Vec::new(),
            warning: Some("读取 SSH 主机别名列表失败".into()),
        },
    };
    Json(response)
}

pub(super) async fn get_config(
    State(state): State<AppState>,
) -> Result<Json<AppConfig>, (StatusCode, String)> {
    tokio::task::spawn_blocking(move || {
        state
            .logger
            .load_settings(&state.config_path, state.startup.log_level)
    })
    .await
    .map_err(|_| internal_error("读取配置任务失败"))?
    .map(Json)
    .map_err(|_| internal_error("无法读取配置文件"))
}

pub(super) async fn save_config(
    State(state): State<AppState>,
    body: Bytes,
) -> Result<Json<AppConfig>, (StatusCode, String)> {
    tokio::task::spawn_blocking(move || {
        let settings = config::parse(&body).map_err(|error| {
            if error.kind() == std::io::ErrorKind::InvalidData {
                bad_request(&error.to_string())
            } else {
                bad_request("请检查日志等级、文件路径、重试和 Web 设置")
            }
        })?;
        state
            .logger
            .save_settings(&state.config_path, &settings, state.startup.log_level)
            .map_err(|_| internal_error("无法保存设置，请检查配置和日志的写入权限"))?;
        Ok(Json(settings))
    })
    .await
    .map_err(|_| internal_error("保存设置任务失败"))?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StartTaskRequest {
    pub operation: Operation,
    #[serde(flatten)]
    pub options: TaskOptions,
}

pub(super) async fn start_task(
    State(state): State<AppState>,
    request: Result<Json<StartTaskRequest>, axum::extract::rejection::JsonRejection>,
) -> Result<StatusCode, (StatusCode, String)> {
    let Json(request) = request.map_err(|_| bad_request("请检查任务参数"))?;
    let path = state.config_path;
    let startup = state.startup;
    let agent_assets = state.agent_assets;
    let logger = state.logger.clone();
    let result = tokio::task::spawn_blocking(move || {
        let mut options = request.options;
        let action = request
            .operation
            .action(&options)
            .map_err(|text| text.to_string())?;
        let settings = logger
            .load_settings(&path, startup.log_level)
            .map_err(|error| error.to_string())?;
        if let Some(identity) = &startup.defaults.identity {
            if options.auth == AuthMode::Password {
                options.identity = None;
            } else {
                options.identity = Some(identity.clone());
                if options.auth == AuthMode::Auto && startup.defaults.auth == AuthMode::Key {
                    options.auth = AuthMode::Key;
                }
            }
        }
        if let Some(hosts) = &startup.defaults.known_hosts {
            options.known_hosts = Some(hosts.clone());
        }
        let install_approved = request.operation == Operation::Install;
        let mut connection = options
            .resolve(&settings, agent_assets, install_approved)
            .map_err(|text| text.to_string())?;
        connection.retry = startup.retry.unwrap_or(settings.retry);
        connection.retry_delay = startup.retry_delay.unwrap_or(settings.retry_delay);
        Ok((connection, action, options))
    })
    .await
    .map_err(|_| internal_error("读取连接参数失败"))?;
    result
        .and_then(|(connection, action, options)| {
            state
                .tasks
                .start(
                    TaskRequest::new(connection, action)
                        .with_options(options)
                        .with_prefix("web"),
                )
                .map(|_| ())
                .map_err(|error| error.compact())
        })
        .map_err(|message: String| {
            let _ = state.logger.write(LogLevel::Error, &message);
            bad_request(&message)
        })?;
    Ok(StatusCode::ACCEPTED)
}

pub(super) async fn cancel_task(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
) -> Result<StatusCode, (StatusCode, String)> {
    state
        .tasks
        .cancel(&task_id)
        .map_err(|error| (StatusCode::NOT_FOUND, error.summary))?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn clear_task_logs(State(state): State<AppState>) -> StatusCode {
    state.tasks.clear_logs();
    StatusCode::NO_CONTENT
}

#[derive(Serialize)]
pub(super) struct PruneTasksResponse {
    removed: usize,
}

pub(super) async fn prune_finished_tasks(
    State(state): State<AppState>,
) -> Json<PruneTasksResponse> {
    let removed = state.tasks.prune_finished();
    Json(PruneTasksResponse { removed })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AuthResponseRequest {
    request_id: u64,
    response: AuthResponseValue,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum AuthResponseValue {
    Trust,
    Install,
    Answers { answers: Vec<String> },
    Cancel,
}

pub(super) async fn respond_to_auth(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
    request: Result<Json<AuthResponseRequest>, axum::extract::rejection::JsonRejection>,
) -> Result<StatusCode, (StatusCode, String)> {
    let Json(request) = request.map_err(|_| bad_request("请检查认证响应参数"))?;
    let auth_request = state
        .tasks
        .auth_prompt(&task_id)
        .filter(|auth| auth.request_id == request.request_id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, "认证请求已失效".into()))?;
    let response = match (auth_request.prompt, request.response) {
        (AuthPrompt::HostKey { .. }, AuthResponseValue::Trust) => AuthResponse::Trust,
        (AuthPrompt::AgentInstall { .. }, AuthResponseValue::Install) => AuthResponse::Install,
        (AuthPrompt::Secret { .. }, AuthResponseValue::Answers { answers })
            if answers.len() == 1 && valid_answers(&answers) =>
        {
            AuthResponse::Answers(answers)
        }
        (
            AuthPrompt::KeyboardInteractive { prompts, .. },
            AuthResponseValue::Answers { answers },
        ) if answers.len() == prompts.len() && valid_answers(&answers) => {
            AuthResponse::Answers(answers)
        }
        (_, AuthResponseValue::Cancel) => AuthResponse::Cancel,
        _ => return Err(bad_request("认证响应与当前请求不匹配")),
    };
    state
        .tasks
        .respond(&task_id, request.request_id, response)
        .map_err(|error| (StatusCode::CONFLICT, error.summary))?;
    Ok(StatusCode::NO_CONTENT)
}

fn valid_answers(answers: &[String]) -> bool {
    answers
        .iter()
        .all(|answer| answer.len() <= 4096 && !answer.contains('\0'))
}
