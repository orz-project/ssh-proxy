use super::{AUTHORIZATION, authenticated_state, request, request_with_method, router};
use crate::{Startup, routes::StartTaskRequest};
use axum::{
    body::Body,
    http::{Method, StatusCode, header},
};
use futures_util::StreamExt;
use ssh_proxy_app::{config, logging::LogLevel};
use ssh_proxy_core::Retry;
use std::{sync::Arc, time::Duration};
use tower::ServiceExt;

#[test]
fn task_requests_reject_removed_e2e_and_mode_fields() {
    let valid = serde_json::json!({
        "operation": "connect",
        "relay": "office",
        "local_host": "127.0.0.1",
        "local_port": 18080,
        "relay_port": 9000,
    });
    let request: StartTaskRequest = serde_json::from_value(valid).unwrap();
    assert_eq!(request.options.local_port, Some(18080));
    assert_eq!(request.options.relay_port, Some(9000));

    for rejected in [
        serde_json::json!({"operation": "connect", "relay": "office", "mode": "ssh"}),
        serde_json::json!({"operation": "connect", "relay": "office", "agent_shell": "Posix"}),
        serde_json::json!({"operation": "connect", "relay": "office", "e2e_service": "work-http"}),
        serde_json::json!({"operation": "connect", "relay": "office", "proxy_port": 9000}),
        serde_json::json!({
            "operation": "connect", "relay": "office",
            "e2e": {"role": "connect", "service": "work-http", "identity": "./v", "publisher_key": "./p"}
        }),
    ] {
        assert!(serde_json::from_value::<StartTaskRequest>(rejected).is_err());
    }
}

#[test]
fn task_requests_reject_conflicting_kill_scopes() {
    for target in [
        serde_json::json!({"scope": "all", "session_id": "one-session"}),
        serde_json::json!({"scope": "session", "session_id": "one-session", "relay_port": 9000}),
        serde_json::json!({"scope": "relay_port", "relay_port": 9000, "extra": true}),
    ] {
        assert!(
            serde_json::from_value::<StartTaskRequest>(serde_json::json!({
                "operation": "kill", "relay": "office", "kill_target": target,
            }))
            .is_err()
        );
    }
}

#[tokio::test]
async fn saves_only_settings_and_keeps_startup_overrides_out_of_the_file() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("config.json");
    let mut state = authenticated_state();
    state.config_path = Arc::new(path.clone());
    state.startup = Arc::new(Startup {
        retry: Some(Retry::Off),
        log_level: Some(LogLevel::Off),
        ..Default::default()
    });
    let app = router(state);
    let settings = serde_json::json!({
        "identity": null, "known_hosts": "~/.ssh/known_hosts", "log_level": "debug",
        "retry": 4, "retry_delay": 12, "web_port": 0, "host": "::1", "unsafe": true,
        "disable_auth": true,
    });
    let host = "localhost:8787";
    let (status, _, _) = request_with_method(
        &app,
        Method::PUT,
        "/api/config",
        host,
        Some(AUTHORIZATION),
        Some("http://localhost:8787"),
        Some(settings.to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        serde_json::to_value(config::load(&path).unwrap()).unwrap(),
        settings
    );
}

#[tokio::test]
async fn listed_sessions_retain_the_connection_options_used_to_query_them() {
    let directory = tempfile::tempdir().unwrap();
    let mut state = authenticated_state();
    state.config_path = Arc::new(directory.path().join("config.json"));
    let app = router(state.clone());
    let options = serde_json::json!({
        "operation": "list",
        "relay": "127.0.0.1",
        "ssh_port": 2222,
        "ssh_user": "list-user",
        "identity": "list-key",
        "known_hosts": "list-hosts",
        "auth": "Key",
        "connect_timeout_secs": 1,
    });
    let (status, _, body) = request_with_method(
        &app,
        Method::POST,
        "/api/tasks",
        "localhost:8787",
        Some(AUTHORIZATION),
        Some("http://localhost:8787"),
        Some(options.to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body:?}");
    let (_, _, body) = request(
        &app,
        "/api/tasks",
        "localhost:8787",
        Some(AUTHORIZATION),
        None,
    )
    .await;
    let snapshot: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let connection = &snapshot["tasks"][0]["connection"];
    for (key, value) in options.as_object().unwrap() {
        if key != "operation" {
            assert_eq!(&connection[key], value, "{key}");
        }
    }
    state.tasks.shutdown().await;
}

#[tokio::test]
async fn startup_identity_allows_explicit_password_or_agent_task_selection() {
    let directory = tempfile::tempdir().unwrap();
    let key_path = directory.path().join("id_launch");
    std::fs::write(&key_path, "dummy").unwrap();
    let mut state = authenticated_state();
    state.config_path = Arc::new(directory.path().join("config.json"));
    let defaults = ssh_proxy_app::request::TaskOptions {
        identity: Some(key_path),
        auth: ssh_proxy_core::AuthMode::Key,
        ..Default::default()
    };
    state.startup = Arc::new(Startup {
        defaults,
        ..Default::default()
    });
    let app = router(state.clone());
    for auth in ["Password", "Agent"] {
        let options = serde_json::json!({
            "operation": "list",
            "relay": "user@127.0.0.1:1",
            "auth": auth,
            "connect_timeout_secs": 1,
        });
        let (status, _, body) = request_with_method(
            &app,
            Method::POST,
            "/api/tasks",
            "localhost:8787",
            Some(AUTHORIZATION),
            Some("http://localhost:8787"),
            Some(options.to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{auth}: {body:?}");
    }
    let (_, _, body) = request(
        &app,
        "/api/tasks",
        "localhost:8787",
        Some(AUTHORIZATION),
        None,
    )
    .await;
    let snapshot: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(snapshot["tasks"][0]["connection"]["auth"], "Agent");
    assert_eq!(snapshot["tasks"][1]["connection"]["auth"], "Password");
    assert!(snapshot["tasks"][1]["connection"]["identity"].is_null());
    state.tasks.shutdown().await;
}

#[tokio::test]
async fn ssh_hosts_endpoint_requires_authentication_and_returns_valid_json() {
    let app = router(authenticated_state());
    let (status, _, _) = request(&app, "/api/ssh-hosts", "localhost:8787", None, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _, body) = request(
        &app,
        "/api/ssh-hosts",
        "localhost:8787",
        Some(AUTHORIZATION),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let parsed: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(parsed["hosts"].is_array());
    assert!(parsed.get("warning").is_some());
}

#[tokio::test]
async fn prune_endpoint_requires_same_origin_and_broadcasts_task_removals() {
    let directory = tempfile::tempdir().unwrap();
    let mut state = authenticated_state();
    state.config_path = Arc::new(directory.path().join("config.json"));
    let app = router(state.clone());

    let (status, _, _) = request_with_method(
        &app,
        Method::POST,
        "/api/tasks/prune",
        "localhost:8787",
        Some(AUTHORIZATION),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let response = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .uri("/api/events")
                .header(header::HOST, "localhost:8787")
                .header(header::AUTHORIZATION, AUTHORIZATION)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let mut stream = response.into_body().into_data_stream();
    let _initial = stream.next().await.unwrap().unwrap();

    // Start one fast-failing/completing task (unknown host/quick timeout) or insert directly via state.
    let options = serde_json::json!({
        "operation": "check",
        "relay": "127.0.0.1",
        "ssh_port": 1,
        "connect_timeout_secs": 1,
    });
    let (status, _, _) = request_with_method(
        &app,
        Method::POST,
        "/api/tasks",
        "localhost:8787",
        Some(AUTHORIZATION),
        Some("http://localhost:8787"),
        Some(options.to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);

    // Wait briefly until task finishes, then prune.
    let mut finished = false;
    for _ in 0..50 {
        let (_, _, snap_body) = request(
            &app,
            "/api/tasks",
            "localhost:8787",
            Some(AUTHORIZATION),
            None,
        )
        .await;
        let snap: serde_json::Value = serde_json::from_slice(&snap_body).unwrap();
        if snap["tasks"]
            .as_array()
            .is_some_and(|tasks| tasks.iter().any(|t| t["active"] == false))
        {
            finished = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(finished);

    let (status, _, body) = request_with_method(
        &app,
        Method::POST,
        "/api/tasks/prune",
        "localhost:8787",
        Some(AUTHORIZATION),
        Some("http://localhost:8787"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let parsed: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(parsed["removed"], 1);

    // SSE stream should receive task_remove after any preceding task events.
    let mut saw_remove = false;
    while let Ok(Some(Ok(chunk))) =
        tokio::time::timeout(Duration::from_millis(500), stream.next()).await
    {
        if String::from_utf8_lossy(&chunk).contains("event: task_remove") {
            saw_remove = true;
            break;
        }
    }
    assert!(saw_remove);
}

#[tokio::test]
async fn every_asset_referenced_by_index_html_and_split_modules_is_served() {
    let app = router(authenticated_state());
    let (status, _, body) = request(&app, "/", "localhost:8787", None, None).await;
    assert_eq!(status, StatusCode::OK);
    let html = String::from_utf8(body.to_vec()).unwrap();
    let mut paths = Vec::new();
    for marker in [r#"href="/assets/"#, r#"src="/assets/"#] {
        let mut rest = html.as_str();
        while let Some(pos) = rest.find(marker) {
            let after = &rest[pos + marker.len()..];
            let end = after.find('"').expect("closing quote");
            paths.push(format!("/assets/{}", &after[..end]));
            rest = &after[end..];
        }
    }
    for extra in [
        "/assets/scripts/views/connections/combobox.js",
        "/assets/scripts/views/connections/presets_panel.js",
        "/assets/scripts/views/tasks/results.js",
        "/assets/scripts/views/tasks/live.js",
    ] {
        paths.push(extra.into());
    }
    assert!(paths.len() >= 9, "{paths:?}");
    for path in paths {
        let (status, _, _) = request(&app, &path, "localhost:8787", None, None).await;
        assert_eq!(status, StatusCode::OK, "missing asset route: {path}");
    }
    let (status, _, _) = request(
        &app,
        "/assets/does-not-exist.js",
        "localhost:8787",
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
