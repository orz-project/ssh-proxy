mod api;

#[cfg(test)]
pub(crate) use api::StartTaskRequest;

use crate::{AppState, assets, auth, sse};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{delete, get, post},
};
use serde::Deserialize;
use ssh_proxy_app::config;

pub fn router(state: AppState) -> Router {
    let api = Router::new()
        .route("/config", get(api::get_config).put(api::save_config))
        .route("/defaults", get(api::task_defaults))
        .route("/ssh-hosts", get(api::list_ssh_hosts))
        .route("/tasks", get(api::task_snapshot).post(api::start_task))
        .route("/tasks/clear", post(api::clear_task_logs))
        .route("/tasks/prune", post(api::prune_finished_tasks))
        .route("/tasks/{id}", delete(api::cancel_task))
        .route("/tasks/{id}/auth", post(api::respond_to_auth))
        .route("/events", get(sse::task_events))
        .route_layer(middleware::from_fn_with_state(state.clone(), authenticate));

    Router::new()
        .route("/", get(index))
        .route("/session", post(bootstrap_session))
        .route("/assets/{*path}", get(assets::serve_asset))
        .nest("/api", api)
        .fallback(not_found)
        .layer(DefaultBodyLimit::max(config::MAX_CONFIG_BYTES))
        .layer(middleware::from_fn(auth::add_security_headers))
        .with_state(state)
}

async fn index(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !state.trusted_browser_request(&headers, false) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut response = if state.startup.disable_auth {
        Html(assets::INDEX_HTML.replace(
            "name=\"ssh-proxy-authentication\" content=\"required\"",
            "name=\"ssh-proxy-authentication\" content=\"disabled\"",
        ))
        .into_response()
    } else {
        Html(assets::INDEX_HTML).into_response()
    };
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BootstrapRequest {
    capability: String,
    token: String,
}

async fn bootstrap_session(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: Result<Json<BootstrapRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    if !state.trusted_browser_request(&headers, true) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if state.startup.disable_auth {
        return StatusCode::NO_CONTENT.into_response();
    }
    let Ok(Json(request)) = request else {
        return bad_request("请检查会话请求参数").into_response();
    };
    if !auth::is_valid_token(&request.token) {
        return bad_request("会话密钥格式无效").into_response();
    }
    let accepted = {
        let mut sessions = state
            .sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        sessions.exchange(&request.capability, request.token)
    };
    if !accepted {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut response = StatusCode::NO_CONTENT.into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn authenticate(
    State(state): State<AppState>,
    request: axum::extract::Request,
    next: Next,
) -> Response {
    let origin_is_required = matches!(
        *request.method(),
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    );
    if !state.trusted_browser_request(request.headers(), origin_is_required) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let authenticated = state.startup.disable_auth || {
        let header_value = request
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok());
        let mut sessions = state
            .sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        sessions.verify_bearer(header_value)
    };
    if !authenticated {
        return StatusCode::FORBIDDEN.into_response();
    }
    next.run(request).await
}

async fn not_found() -> impl IntoResponse {
    (StatusCode::NOT_FOUND, "页面不存在")
}

fn bad_request(message: &str) -> (StatusCode, String) {
    (StatusCode::BAD_REQUEST, message.to_owned())
}

fn internal_error(message: &str) -> (StatusCode, String) {
    (StatusCode::INTERNAL_SERVER_ERROR, message.to_owned())
}
