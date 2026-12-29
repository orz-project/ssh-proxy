mod api;
mod auth;
mod sse;

use super::*;
use axum::{
    Router,
    body::Body,
    http::{HeaderMap, Method, StatusCode, header},
};
use routes::router;
use tower::ServiceExt;

const TOKEN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const AUTHORIZATION: &str =
    "Bearer aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn authenticated_state() -> AppState {
    let mut pool = super::auth::SessionPool::new(Some("bootstrap".into()));
    assert!(pool.exchange("bootstrap", TOKEN.into()));
    let logger = Logger::default();
    AppState {
        config_path: Arc::new(PathBuf::from("test-config.json")),
        tasks: TaskManager::new(logger.clone(), Limits::default()),
        sessions: Arc::new(Mutex::new(pool)),
        port: 8787,
        startup: Arc::new(Startup::default()),
        agent_assets: &[],
        logger,
        shutdown: watch::channel(false).0,
    }
}

async fn exchange_session(
    app: &Router,
    capability: &str,
    token: &str,
    host: &str,
    origin: Option<&str>,
) -> (StatusCode, HeaderMap, axum::body::Bytes) {
    request_with_method(
        app,
        Method::POST,
        "/session",
        host,
        None,
        origin,
        Some(serde_json::json!({ "capability": capability, "token": token }).to_string()),
    )
    .await
}

async fn request(
    app: &Router,
    uri: &str,
    host: &str,
    authorization: Option<&str>,
    origin: Option<&str>,
) -> (StatusCode, HeaderMap, axum::body::Bytes) {
    request_with_method(app, Method::GET, uri, host, authorization, origin, None).await
}

async fn request_with_method(
    app: &Router,
    method: Method,
    uri: &str,
    host: &str,
    authorization: Option<&str>,
    origin: Option<&str>,
    body: Option<String>,
) -> (StatusCode, HeaderMap, axum::body::Bytes) {
    use axum::body::to_bytes;
    use axum::http::Request;

    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, host)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.unwrap_or_default()))
        .unwrap();
    if let Some(authorization) = authorization {
        request
            .headers_mut()
            .insert(header::AUTHORIZATION, authorization.parse().unwrap());
    }
    if let Some(origin) = origin {
        request
            .headers_mut()
            .insert(header::ORIGIN, origin.parse().unwrap());
    }
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, headers, body)
}
