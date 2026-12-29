use super::{
    AUTHORIZATION, TOKEN, authenticated_state, exchange_session, request, request_with_method,
    router,
};
use crate::{AppState, Startup, auth, serve};
use axum::{
    body::Body,
    http::{Method, StatusCode, header},
};
use ssh_proxy_app::{Limits, TaskManager, logging::Logger};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;
use tower::ServiceExt;

const TOKEN_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const AUTHORIZATION_B: &str =
    "Bearer bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

#[test]
fn session_tokens_have_256_bits_of_entropy_and_safe_characters() {
    let first = auth::new_session_token().unwrap();
    let second = auth::new_session_token().unwrap();
    assert_eq!(first.len(), 64);
    assert!(auth::is_valid_token(&first));
    assert_ne!(first, second);
}

#[tokio::test]
async fn web_tasks_support_multi_tab_exchange_within_authenticated_loopback_session() {
    let mut startup = Startup::default();
    startup.defaults.relay = "office".into();
    startup.defaults.ssh_port = Some(2222);
    let app = router(AppState {
        config_path: Arc::new(PathBuf::from("test-config.json")),
        tasks: TaskManager::new(Logger::default(), Limits::default()),
        sessions: Arc::new(Mutex::new(auth::SessionPool::new(Some("bootstrap".into())))),
        port: 8787,
        startup: Arc::new(startup),
        agent_assets: &[],
        logger: Logger::default(),
        shutdown: watch::channel(false).0,
    });

    for (authorization, host, origin) in [
        (None, "localhost:8787", None),
        (Some("Bearer bootstrap"), "localhost:8787", None),
        (Some(AUTHORIZATION), "localhost:8787", None),
    ] {
        let (status, _, _) = request(&app, "/api/tasks", host, authorization, origin).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    let (status, headers, body) = request(&app, "/", "localhost:8787", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!headers.contains_key(header::SET_COOKIE));
    assert!(!String::from_utf8_lossy(&body).contains(TOKEN));
    assert!(!String::from_utf8_lossy(&body).contains("bootstrap"));
    assert!(
        String::from_utf8_lossy(&body)
            .contains(r#"name="ssh-proxy-authentication" content="required""#)
    );

    for (capability, host, origin) in [
        ("wrong", "localhost:8787", Some("http://localhost:8787")),
        ("bootstrap", "attacker.example:8787", None),
        ("bootstrap", "localhost:8787", None),
        (
            "bootstrap",
            "localhost:8787",
            Some("http://attacker.example:8787"),
        ),
        (
            "bootstrap",
            "localhost:8787",
            Some("https://localhost:8787"),
        ),
    ] {
        let (status, headers, _) = exchange_session(&app, capability, TOKEN, host, origin).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(!headers.contains_key(header::SET_COOKIE));
    }

    let (status, _, _) = request_with_method(
        &app,
        Method::POST,
        "/session",
        "localhost:8787",
        None,
        Some("http://localhost:8787"),
        Some(serde_json::json!({ "capability": "bootstrap", "token": "weak" }).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (tab1, tab2) = tokio::join!(
        exchange_session(
            &app,
            "bootstrap",
            TOKEN,
            "localhost:8787",
            Some("http://localhost:8787")
        ),
        exchange_session(
            &app,
            "bootstrap",
            TOKEN_B,
            "localhost:8787",
            Some("http://localhost:8787")
        ),
    );
    assert_eq!(tab1.0, StatusCode::NO_CONTENT);
    assert_eq!(tab2.0, StatusCode::NO_CONTENT);
    assert_eq!(tab1.1.get(header::CACHE_CONTROL).unwrap(), "no-store");
    assert_eq!(tab1.1.get(header::REFERRER_POLICY).unwrap(), "no-referrer");

    // Both tabs stay authenticated simultaneously.
    for auth in [AUTHORIZATION, AUTHORIZATION_B] {
        let (status, _, _) = request(&app, "/api/tasks", "localhost:8787", Some(auth), None).await;
        assert_eq!(status, StatusCode::OK);
    }

    let (status, _, body) = request(
        &app,
        "/api/defaults",
        "localhost:8787",
        Some(AUTHORIZATION),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let defaults: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(defaults["relay"], "office");
    assert_eq!(defaults["ssh_port"], 2222);
    assert!(defaults["ssh_user"].is_null());

    let response = app
        .oneshot(
            axum::http::Request::builder()
                .uri("/api/tasks")
                .header(header::HOST, "localhost:8787")
                .header(header::COOKIE, format!("ssh_proxy_ui={TOKEN}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn custom_web_host_and_disable_auth_require_unsafe() {
    for startup in [
        Startup {
            host: Some("127.0.0.2".into()),
            ..Default::default()
        },
        Startup {
            disable_auth: true,
            ..Default::default()
        },
    ] {
        let result = serve(PathBuf::new(), 0, startup, Logger::default(), async { 0 }).await;
        assert!(result.unwrap_err().summary.contains("--unsafe"));
    }
}

#[tokio::test]
async fn unsafe_mode_allows_custom_hosts_and_https_origin() {
    let mut state = authenticated_state();
    state.startup = Arc::new(Startup {
        host: Some("0.0.0.0".into()),
        unsafe_mode: true,
        ..Default::default()
    });
    let app = router(state);
    for (origin, expected) in [
        (None, StatusCode::FORBIDDEN),
        (Some("http://elsewhere.example:8787"), StatusCode::FORBIDDEN),
        (Some("http://console.example:8787"), StatusCode::NO_CONTENT),
        (Some("https://console.example:8787"), StatusCode::NO_CONTENT),
        (Some("https://console.example"), StatusCode::FORBIDDEN),
    ] {
        let (status, _, _) = request_with_method(
            &app,
            Method::POST,
            "/api/tasks/clear",
            "console.example:8787",
            Some(AUTHORIZATION),
            origin,
            None,
        )
        .await;
        assert_eq!(status, expected);
    }
    // TLS reverse proxy without explicit port in Host header.
    let (status, _, _) = request_with_method(
        &app,
        Method::POST,
        "/api/tasks/clear",
        "proxy.example",
        Some(AUTHORIZATION),
        Some("https://proxy.example"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn disable_auth_allows_token_free_requests_and_requires_same_origin_writes() {
    let mut state = authenticated_state();
    state.startup = Arc::new(Startup {
        unsafe_mode: true,
        disable_auth: true,
        ..Default::default()
    });
    let app = router(state);
    let host = "localhost:8787";
    let (status, _, html) = request(&app, "/", host, None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        String::from_utf8_lossy(&html)
            .contains(r#"name="ssh-proxy-authentication" content="disabled""#)
    );
    let (status, _, _) = request(&app, "/api/tasks", host, None, None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = request_with_method(
        &app,
        Method::POST,
        "/api/tasks/clear",
        host,
        None,
        Some("http://localhost:8787"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[test]
fn session_pool_supports_multiple_tabs_and_lru_eviction() {
    let mut pool = auth::SessionPool::new(Some("cap".into()));
    let tokens: Vec<String> = (0..auth::MAX_SESSIONS + 2)
        .map(|i| format!("{i:064x}"))
        .collect();

    for token in &tokens[..auth::MAX_SESSIONS] {
        assert!(pool.exchange("cap", token.clone()));
    }
    // Promote token[0] so token[1] becomes the least recently used entry.
    assert!(pool.verify_bearer(Some(&format!("Bearer {}", tokens[0]))));
    assert!(pool.exchange("cap", tokens[auth::MAX_SESSIONS].clone()));

    assert!(pool.verify_bearer(Some(&format!("Bearer {}", tokens[0]))));
    assert!(!pool.verify_bearer(Some(&format!("Bearer {}", tokens[1]))));
    assert!(pool.verify_bearer(Some(&format!("Bearer {}", tokens[auth::MAX_SESSIONS]))));
    assert!(!pool.exchange("wrong", tokens[auth::MAX_SESSIONS + 1].clone()));
}
