use super::{AUTHORIZATION, authenticated_state, request, request_with_method, router};
use crate::{Startup, auth, sse};
use axum::{
    Router,
    body::{Body, BodyDataStream},
    extract::State,
    http::{HeaderMap, Method, StatusCode, header},
    response::IntoResponse,
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use ssh_proxy_app::{TaskManager, TaskRequest, logging::LogLevel};
use ssh_proxy_core::{Action, Config};
use std::{sync::Arc, time::Duration};
use tokio::{net::TcpListener, time::timeout};
use tower::ServiceExt;

async fn open_events(app: &Router) -> BodyDataStream {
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
    assert_eq!(response.status(), StatusCode::OK);
    response.into_body().into_data_stream()
}

async fn next_event(stream: &mut BodyDataStream) -> (String, Value) {
    let chunk = timeout(Duration::from_secs(2), stream.next())
        .await
        .expect("missing SSE event")
        .unwrap()
        .unwrap();
    let text = std::str::from_utf8(&chunk).unwrap();
    let (event, data) = text.split_once('\n').unwrap();
    (
        event.strip_prefix("event: ").unwrap().into(),
        serde_json::from_str(data.strip_prefix("data: ").unwrap()).unwrap(),
    )
}

#[tokio::test]
async fn event_stream_emits_initial_snapshot_incremental_deltas_and_ends_on_shutdown() {
    let state = authenticated_state();
    let mut stream = open_events(&router(state.clone())).await;
    assert_eq!(next_event(&mut stream).await.0, "snapshot");

    state.tasks.clear_logs();
    assert_eq!(next_event(&mut stream).await.0, "logs_clear");

    state.shutdown.send_replace(true);
    assert!(
        timeout(Duration::from_secs(1), stream.next())
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn evicted_sessions_cannot_keep_reading_a_private_event_stream() {
    let state = authenticated_state();
    let mut stream = open_events(&router(state.clone())).await;
    assert_eq!(next_event(&mut stream).await.0, "snapshot");

    // Eviction must terminate even an idle stream, without waiting for a task delta.
    {
        let mut pool = state.sessions.lock().unwrap();
        for index in 0..auth::MAX_SESSIONS {
            assert!(pool.exchange("bootstrap", format!("{index:064x}")));
        }
    }
    assert!(
        timeout(Duration::from_secs(1), stream.next())
            .await
            .unwrap()
            .is_none()
    );
}

async fn save_log_level(app: &Router, level: LogLevel) {
    let (status, _, body) = request_with_method(
        app,
        Method::PUT,
        "/api/config",
        "localhost:8787",
        Some(AUTHORIZATION),
        Some("http://localhost:8787"),
        Some(json!({ "log_level": level }).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body:?}");
}

async fn fail_task(tasks: &TaskManager) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = Config::default();
    config.relay.host = "127.0.0.1".into();
    config.relay.port = listener.local_addr().unwrap().port();
    config.relay.user = "test-user".into();
    let id = tasks.start(TaskRequest::new(config, Action::List)).unwrap();
    let outcome = timeout(Duration::from_secs(2), async {
        // Close the loopback connection before the SSH handshake.
        drop(listener.accept().await.unwrap());
        tasks.wait(&id).await.unwrap()
    })
    .await
    .unwrap();
    assert!(outcome.error.is_some());
}

#[tokio::test]
async fn changing_log_level_filters_history_and_live_events_without_hiding_tasks() {
    let directory = tempfile::tempdir().unwrap();
    let mut state = authenticated_state();
    state.config_path = Arc::new(directory.path().join("config.json"));
    let app = router(state.clone());
    save_log_level(&app, LogLevel::Info).await;
    // Leave the first task's deltas and another tab's initial snapshot queued.
    let mut stream = open_events(&app).await;
    assert_eq!(next_event(&mut stream).await.0, "snapshot");
    fail_task(&state.tasks).await;
    let mut delayed = open_events(&app).await;
    let (_, initial) = next_event(&mut open_events(&app).await).await;
    assert_eq!(initial["logs"][0]["level"], "info");
    let logs = initial["logs"].as_array().unwrap();
    assert!(logs.iter().all(|log| log["level"] != "debug"));
    let error = logs.last().unwrap();
    assert_eq!(error["level"], "error");

    save_log_level(&app, LogLevel::Error).await;
    let (event, filtered) = next_event(&mut stream).await;
    assert_eq!(event, "snapshot");
    assert_eq!(filtered["log_level"], "error");
    assert_eq!(filtered["logs"], json!([error]));
    assert_eq!(filtered["tasks"], initial["tasks"]);
    assert_eq!(next_event(&mut delayed).await.1, filtered);

    fail_task(&state.tasks).await;
    let (status, _, body) = request(
        &app,
        "/api/tasks",
        "localhost:8787",
        Some(AUTHORIZATION),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let snapshot: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(snapshot["logs"].as_array().unwrap().len(), 2);
    assert_eq!(snapshot["logs"][0], *error);
    assert_eq!(snapshot["logs"][1]["level"], "error");
    let (event, reconnected) = next_event(&mut open_events(&app).await).await;
    assert_eq!(event, "snapshot");
    assert_eq!(reconnected, snapshot);

    // Use removal as an ordered end marker rather than waiting for silence.
    state.tasks.prune_finished();
    let mut appended = Vec::new();
    let mut finished = false;
    loop {
        let (event, data) = next_event(&mut stream).await;
        match event.as_str() {
            "log_append" => appended.push(data),
            "task_upsert" => {
                assert_ne!(data["id"], initial["tasks"][0]["id"], "stale task update");
                finished |= data["active"] == false;
            }
            "task_remove" => break,
            _ => panic!("unexpected SSE event: {event}"),
        }
    }
    assert!(finished);
    assert_eq!(appended, [snapshot["logs"][1].clone()]);

    save_log_level(&app, LogLevel::Off).await;
    let (event, disabled) = next_event(&mut stream).await;
    assert_eq!(event, "snapshot");
    assert_eq!(disabled["logs"], json!([]));
    fail_task(&state.tasks).await;
    save_log_level(&app, LogLevel::Info).await;
    let (event, restored) = next_event(&mut stream).await;
    assert_eq!(event, "snapshot");
    let mut expected = logs.clone();
    expected.push(snapshot["logs"][1].clone());
    assert_eq!(
        restored["logs"],
        Value::Array(expected),
        "no backfill while disabled"
    );

    save_log_level(&app, LogLevel::Off).await;
    state.tasks.clear_logs();
    save_log_level(&app, LogLevel::Debug).await;
    let (event, cleared) = next_event(&mut stream).await;
    assert_eq!(event, "snapshot");
    assert_eq!(cleared["logs"], json!([]));
    assert_eq!(cleared["log_level"], "debug");
    state.tasks.clear_logs();
    assert_eq!(next_event(&mut stream).await.0, "logs_clear");
}

#[tokio::test]
async fn startup_log_level_overrides_saved_settings_in_web_snapshots() {
    let directory = tempfile::tempdir().unwrap();
    let mut state = authenticated_state();
    state.config_path = Arc::new(directory.path().join("config.json"));
    state.startup = Arc::new(Startup {
        log_level: Some(LogLevel::Off),
        ..Default::default()
    });
    let app = router(state.clone());
    save_log_level(&app, LogLevel::Debug).await;
    fail_task(&state.tasks).await;
    let (_, snapshot) = next_event(&mut open_events(&app).await).await;
    assert_eq!(snapshot["log_level"], "off");
    assert_eq!(snapshot["logs"], json!([]));
    assert_eq!(snapshot["tasks"][0]["active"], false);
}

#[tokio::test]
async fn lagged_sse_recovers_with_snapshot_and_resumes_deltas() {
    let directory = tempfile::tempdir().unwrap();
    let mut state = authenticated_state();
    state.config_path = Arc::new(directory.path().join("config.json"));
    state.startup = Arc::new(Startup {
        disable_auth: true,
        ..Default::default()
    });
    save_log_level(&router(state.clone()), LogLevel::Error).await;
    let mut stream = sse::task_events(State(state.clone()), HeaderMap::new())
        .await
        .into_response()
        .into_body()
        .into_data_stream();
    assert_eq!(next_event(&mut stream).await.0, "snapshot");

    // Flood past the broadcast channel capacity (256) to force RecvError::Lagged.
    for _ in 0..=300 {
        state.tasks.clear_logs();
    }
    fail_task(&state.tasks).await;
    let (event, recovery) = next_event(&mut stream).await;
    assert_eq!(event, "snapshot");
    assert_eq!(recovery["logs"].as_array().unwrap().len(), 1);
    assert_eq!(recovery["logs"][0]["level"], "error");

    state.tasks.clear_logs();
    assert_eq!(next_event(&mut stream).await.0, "logs_clear");
}
