use crate::{
    AppError,
    errors::EXIT_OK,
    logging::{LogLevel, Logger},
    manager::{snapshot::serialize_result, *},
    presentation::{LogTag, OperationKind, state_label, state_message},
    request::TaskRequest,
};
use serde_json::json;
use ssh_proxy_core::{
    Action, AgentCheckResult, AuthPrompt, Config, CoreError, Event, EventKind, SessionRecord,
    SessionRole, State, StopReason, Task, TaskResult,
};
use std::sync::Arc;
use tokio::sync::{mpsc, watch};

fn logging_manager(level: LogLevel) -> (tempfile::TempDir, TaskManager) {
    let directory = tempfile::tempdir().unwrap();
    let logger = Logger::open(&directory.path().join("config.json"), level).unwrap();
    (directory, TaskManager::new(logger, Limits::default()))
}

#[test]
fn results_serialize_typed_list_and_agent_check_results() {
    let list = TaskResult::List {
        records: vec![SessionRecord {
            session_id: "sess-1".into(),
            role: SessionRole::Publish,
            relay_port: 9000,
            host: Some("127.0.0.1".into()),
            port: Some(3389),
            device: Some("workstation".into()),
            speed_port: Some(9200),
            started_at: 100,
            instance_id: "inst-1".into(),
        }],
    };
    let encoded = serialize_result(&list);
    assert_eq!(
        encoded[0],
        json!({
            "session_id": "sess-1",
            "role": "publish",
            "relay_port": 9000,
            "host": "127.0.0.1",
            "port": 3389,
            "device": "workstation",
            "started_at": 100,
        })
    );
    assert!(encoded[0].get("speed_port").is_none());
    assert!(encoded[0].get("instance_id").is_none());

    let check = TaskResult::AgentCheck(AgentCheckResult {
        installed: false,
        managed: false,
        path: "ssh-proxy-agent".into(),
        version: None,
        sha256: None,
        up_to_date: None,
    });
    assert_eq!(
        serialize_result(&check),
        json!({
            "installed": false,
            "managed": false,
            "path": "ssh-proxy-agent",
            "version": null,
            "sha256": null,
            "up_to_date": null,
        })
    );
}

#[test]
fn reload_recovers_pending_authentication_until_retry() {
    let manager = TaskManager::new(Logger::default(), Limits::default());
    manager.snapshots.send_modify(|snapshot| {
        let mut task =
            TaskSnapshot::new("web-1".into(), OperationKind::Connect, &Config::default());
        task.apply(EventKind::Auth {
            request_id: 4,
            prompt: AuthPrompt::Secret {
                label: "密码".into(),
            },
        });
        snapshot.tasks.push(task);
        snapshot.log(0, LogTag::Info.into(), "等待认证", manager.limits.log_limit);
    });
    manager.clear_logs();
    let (snapshot, _) = manager.subscribe();
    assert!(snapshot.logs.is_empty());
    assert_eq!(snapshot.tasks[0].auth.as_ref().unwrap().request_id, 4);
    assert_eq!(snapshot.tasks[0].status, "等待身份认证");
    manager.snapshots.send_modify(|snapshot| {
        snapshot.tasks[0].apply(EventKind::Warning {
            code: "TEST_WARNING".into(),
            message: "a diagnostic arrived while authentication is pending".into(),
        });
    });
    assert_eq!(manager.auth_prompt("web-1").unwrap().request_id, 4);
    manager.snapshots.send_modify(|snapshot| {
        snapshot.tasks[0].apply(EventKind::State {
            state: State::Backoff,
            address: None,
            message: String::new(),
            retry_ms: Some(500),
        });
    });
    assert!(manager.auth_prompt("web-1").is_none());
    let (snapshot, _) = manager.subscribe();
    assert_eq!(snapshot.tasks[0].status, state_label(State::Backoff));
}

#[test]
fn completion_preserves_remote_stop_reason_and_distinguishes_results_from_failure() {
    for message in [
        "Stopped by relay account",
        "Session reclaimed by newer connection",
    ] {
        let mut task =
            TaskSnapshot::new("web-1".into(), OperationKind::Connect, &Config::default());
        let reason = state_message(State::Stopped, message);
        assert_eq!(task.finish(None, Some(reason.clone()), None), reason);
        assert_eq!(task.detail, Some(reason));
        assert!(!task.active);
    }

    let mut task = TaskSnapshot::new("web-2".into(), OperationKind::Check, &Config::default());
    task.result = Some(Arc::new(json!({ "installed": false })));
    assert_eq!(task.finish(None, Some("任务已停止".into()), None), "已完成");
    assert!(task.detail.is_none());
    let err = AppError::failed("LOG_ERROR", "无法写入日志");
    assert_eq!(
        task.finish(Some(err), Some("任务已停止".into()), None),
        state_label(State::Failed)
    );
    assert!(task.detail.is_none());
}

#[test]
fn service_stop_distinguishes_cancel_from_ended_even_after_reconnect() {
    use crate::manager::ServiceStop;

    let mut task = TaskSnapshot::new("web-1".into(), OperationKind::Publish, &Config::default());
    task.user_stop_requested = true;
    assert_eq!(
        task.service_stop(false, Some(StopReason::Cancelled)),
        Some(ServiceStop::Cancelled)
    );
    assert_eq!(
        task.finish(
            None,
            Some("任务已取消".into()),
            Some(ServiceStop::Cancelled),
        ),
        "任务已取消"
    );
    assert_eq!(task.status, "已取消");

    let mut task = TaskSnapshot::new("web-2".into(), OperationKind::Connect, &Config::default());
    task.apply(EventKind::State {
        state: State::Ready,
        message: "Relay access ready".into(),
        retry_ms: None,
        address: Some("127.0.0.1:8080".into()),
    });
    task.apply(EventKind::State {
        state: State::Backoff,
        message: "connection dropped".into(),
        retry_ms: Some(1000),
        address: None,
    });
    assert!(task.ever_ready);
    task.user_stop_requested = true;
    assert_eq!(
        task.service_stop(false, Some(StopReason::Cancelled)),
        Some(ServiceStop::Ended)
    );
    assert_eq!(
        task.finish(None, Some("任务已结束".into()), Some(ServiceStop::Ended),),
        "任务已结束"
    );
    assert_eq!(task.status, "已结束");

    let mut tool = TaskSnapshot::new("web-3".into(), OperationKind::List, &Config::default());
    tool.user_stop_requested = true;
    assert_eq!(tool.service_stop(false, Some(StopReason::Cancelled)), None);
    for reason in [
        StopReason::RemoteStopped,
        StopReason::Reclaimed,
        StopReason::Completed,
    ] {
        assert_eq!(task.service_stop(true, Some(reason)), None);
    }
}

#[test]
fn clearing_logs_does_not_reuse_ids_for_connected_subscribers() {
    let (_directory, manager) = logging_manager(LogLevel::Info);
    manager.snapshots.send_modify(|snapshot| {
        let task = TaskSnapshot::new("web-1".into(), OperationKind::Connect, &Config::default());
        snapshot.tasks.push(task);
        snapshot.log(0, LogTag::Info.into(), "first", manager.limits.log_limit);
    });
    let (snapshot, _) = manager.subscribe();
    let first_id = snapshot.logs.back().unwrap().id;

    manager.clear_logs();
    manager.snapshots.send_modify(|snapshot| {
        snapshot.log(
            0,
            LogTag::Info.into(),
            "after clear",
            manager.limits.log_limit,
        );
    });

    let (snapshot, _) = manager.subscribe();
    assert_eq!(snapshot.logs.back().unwrap().id, first_id + 1);
}

#[test]
fn prune_finished_removes_inactive_tasks_and_records_log_levels() {
    let (_directory, manager) = logging_manager(LogLevel::Warn);
    let (_, mut deltas) = manager.subscribe();
    manager.snapshots.send_modify(|snapshot| {
        let active = TaskSnapshot::new(
            "web-active".into(),
            OperationKind::Connect,
            &Config::default(),
        );
        let mut finished =
            TaskSnapshot::new("web-done".into(), OperationKind::Check, &Config::default());
        finished.finish(None, Some("已停止".into()), None);
        snapshot.tasks.push(active);
        snapshot.tasks.push(finished);
        snapshot.log(
            0,
            LogTag::Warn.into(),
            "warning message",
            manager.limits.log_limit,
        );
        snapshot.log(
            1,
            LogTag::Error.into(),
            "error message",
            manager.limits.log_limit,
        );
    });
    for id in ["web-active", "web-done"] {
        let (sender, receiver) = watch::channel(None);
        manager.registry().waiters.insert(id.into(), receiver);
        drop(sender);
    }
    assert_eq!(manager.prune_finished(), 1);
    assert_eq!(manager.registry().waiters.len(), 1);
    assert!(manager.registry().waiters.contains_key("web-active"));
    let (snapshot, _) = manager.subscribe();
    assert_eq!(snapshot.tasks.len(), 1);
    assert_eq!(snapshot.tasks[0].id, "web-active");
    assert_eq!(snapshot.logs[0].level, "warn");
    assert_eq!(snapshot.logs[1].level, "error");
    match deltas.try_recv().unwrap() {
        Delta::TaskRemove { id } => assert_eq!(id, "web-done"),
        _ => panic!("expected TaskRemove delta"),
    }
}

#[tokio::test]
async fn completed_outcomes_are_bounded_by_history_without_waiting() {
    let manager = TaskManager::new(
        Logger::default(),
        Limits {
            history_limit: 2,
            log_limit: 0,
            max_active_tasks: 1,
        },
    );
    let mut ids = Vec::new();
    for _ in 0..40 {
        let mut config = Config::default();
        config.relay.host = "127.0.0.1".into();
        config.relay.user = "test-user".into();
        let id = manager
            .start(TaskRequest::new(config, ssh_proxy_core::Action::List))
            .unwrap();
        manager.cancel(&id).unwrap();
        // A browser observes snapshots, but never consumes a TaskOutcome.
        let mut snapshots = manager.snapshots.subscribe();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            snapshots
                .wait_for(|snapshot| {
                    snapshot
                        .tasks
                        .iter()
                        .any(|task| task.id == id && !task.active)
                })
                .await
                .unwrap();
            while manager.registry().active.contains_key(&id) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        ids.push(id);
        assert!(manager.registry().waiters.len() <= 2);
    }
    assert_eq!(manager.registry().waiters.len(), 2);
    assert!(manager.wait(&ids[0]).await.is_none());
    assert!(manager.wait(ids.last().unwrap()).await.is_some());
    assert_eq!(manager.prune_finished(), 2);
    assert!(manager.registry().waiters.is_empty());
    manager.shutdown().await;
}

#[test]
fn invalid_core_configuration_uses_usage_exit_code() {
    let manager = TaskManager::new(Logger::default(), Limits::default());
    let error = manager
        .start(TaskRequest::new(
            Config::default(),
            ssh_proxy_core::Action::List,
        ))
        .unwrap_err();
    assert_eq!(error.code, "INVALID_HOST");
    assert_eq!(error.exit_code, crate::errors::EXIT_USAGE);
    assert!(manager.registry().active.is_empty());
    assert!(manager.registry().waiters.is_empty());
}

#[tokio::test]
async fn cancelling_wait_does_not_discard_the_task_outcome() {
    use std::{future::Future, task::Context};

    let manager = TaskManager::new(Logger::default(), Limits::default());
    let (sender, receiver) = watch::channel(None);
    manager.registry().waiters.insert("test-1".into(), receiver);
    let mut waiting = Box::pin(manager.wait("test-1"));
    let mut context = Context::from_waker(std::task::Waker::noop());
    assert!(waiting.as_mut().poll(&mut context).is_pending());
    drop(waiting);

    let outcome = TaskOutcome {
        id: "test-1".into(),
        result: Some(TaskResult::List { records: vec![] }),
        error: None,
        stopped_message: None,
        service_stop: None,
        exit_code: EXIT_OK,
    };
    assert!(sender.send(Some(outcome)).is_ok());
    let outcome = manager.wait("test-1").await.expect("outcome retained");
    assert_eq!(outcome.id, "test-1");
    assert!(matches!(outcome.result, Some(TaskResult::List { .. })));
    assert!(manager.wait("test-1").await.is_none());
}

#[tokio::test]
async fn pending_waiters_share_completion_even_after_prune_or_shutdown() {
    use std::{future::Future, task::Context};

    for shutdown in [false, true] {
        let manager = TaskManager::new(Logger::default(), Limits::default());
        let (sender, receiver) = watch::channel(None);
        manager.registry().waiters.insert("test-1".into(), receiver);
        manager.snapshots.send_modify(|snapshot| {
            let mut task =
                TaskSnapshot::new("test-1".into(), OperationKind::List, &Config::default());
            task.finish(None, None, None);
            snapshot.tasks.push(task);
        });
        let mut first = Box::pin(manager.wait("test-1"));
        let mut second = Box::pin(manager.wait("test-1"));
        let mut context = Context::from_waker(std::task::Waker::noop());
        assert!(first.as_mut().poll(&mut context).is_pending());
        assert!(second.as_mut().poll(&mut context).is_pending());
        if shutdown {
            manager.shutdown().await;
        } else {
            assert_eq!(manager.prune_finished(), 1);
        }
        assert!(manager.registry().waiters.is_empty());
        assert!(
            sender
                .send(Some(TaskOutcome {
                    id: "test-1".into(),
                    result: Some(TaskResult::List { records: vec![] }),
                    error: None,
                    stopped_message: None,
                    service_stop: None,
                    exit_code: EXIT_OK,
                }))
                .is_ok()
        );
        assert_eq!(first.await.unwrap().id, "test-1");
        assert_eq!(second.await.unwrap().id, "test-1");
        assert!(manager.wait("test-1").await.is_none());
    }
}

fn test_error() -> CoreError {
    CoreError {
        code: "TEST_ERROR".into(),
        category: "network".into(),
        retryable: true,
        operation: "connect".into(),
        safe_message: "remote diagnostic".into(),
    }
}

async fn follow_events(
    kinds: Vec<EventKind>,
    completion: Result<(), CoreError>,
) -> (Snapshot, TaskOutcome) {
    let (_directory, manager) = logging_manager(LogLevel::Debug);
    let outcome = run_events(&manager, kinds, completion).await;
    (manager.snapshot(), outcome)
}

async fn run_events(
    manager: &TaskManager,
    kinds: Vec<EventKind>,
    completion: Result<(), CoreError>,
) -> TaskOutcome {
    let mut config = Config::default();
    config.relay.host = "127.0.0.1".into();
    config.relay.user = "test-user".into();
    // Obtain a real control handle, then feed deterministic events through the
    // production follow loop without requiring an SSH server.
    let original = ssh_proxy_core::start(config.clone(), Action::List).unwrap();
    original.control.cancel();
    original.completion.await.unwrap().unwrap();
    let (sender, events) = mpsc::channel(kinds.len().max(1));
    for kind in kinds {
        sender
            .send(Event {
                task_id: "test-1".into(),
                session_id: "session".into(),
                generation: 0,
                monotonic_ms: 0,
                kind,
            })
            .await
            .unwrap();
    }
    drop(sender);
    let task = Task {
        events,
        state: original.state,
        control: original.control,
        completion: tokio::spawn(async move { completion }),
    };
    manager.snapshots.send_modify(|snapshot| {
        snapshot.tasks.push(TaskSnapshot::new(
            "test-1".into(),
            OperationKind::List,
            &config,
        ));
    });
    let (outcome_tx, outcome_rx) = watch::channel(None);
    manager
        .clone()
        .follow("test-1".into(), task, outcome_tx)
        .await;
    outcome_rx.borrow().clone().unwrap()
}

#[tokio::test]
async fn log_threshold_gates_history_and_deltas_but_not_tasks_or_auth() {
    for (level, expected) in [
        (LogLevel::Off, &[][..]),
        (LogLevel::Error, &["error"]),
        (LogLevel::Warn, &["warn", "error"]),
        (LogLevel::Info, &["info", "warn", "error"]),
        (LogLevel::Debug, &["info", "debug", "info", "warn", "error"]),
    ] {
        let (_directory, manager) = logging_manager(level);
        let (_, mut deltas) = manager.subscribe();
        let events = vec![
            EventKind::State {
                state: State::AgentNegotiating,
                message: "Installing relay agent".into(),
                retry_ms: None,
                address: None,
            },
            EventKind::Auth {
                request_id: 42,
                prompt: AuthPrompt::Secret {
                    label: "private".into(),
                },
            },
            EventKind::State {
                state: State::Ready,
                message: "Relay publish ready".into(),
                retry_ms: None,
                address: None,
            },
            EventKind::Warning {
                code: "TEST_WARNING".into(),
                message: "warning".into(),
            },
        ];
        run_events(&manager, events, Err(test_error())).await;

        let mut auth = false;
        let mut logs = Vec::new();
        let mut updates = 0;
        while let Ok(delta) = deltas.try_recv() {
            match delta {
                Delta::AuthRequested { request, .. } => auth = request.request_id == 42,
                Delta::TaskUpsert(_) => updates += 1,
                Delta::LogAppend(entry) => {
                    assert_eq!(entry.id, logs.len() as u64 + 1);
                    logs.push(entry.level);
                }
                _ => panic!("unexpected delta"),
            }
        }
        assert!(auth);
        assert_eq!(updates, 5);
        assert_eq!(logs, expected, "{level:?}");
        let snapshot = manager.snapshot();
        assert_eq!(snapshot.tasks[0].state, State::Failed);
        assert_eq!(snapshot.tasks[0].warnings.len(), 1);
        assert!(
            snapshot
                .logs
                .iter()
                .map(|entry| entry.level)
                .eq(expected.iter().copied())
        );
        // The filter runs before retention, not just when serializing a snapshot.
        assert_eq!(manager.snapshots.borrow().logs.len(), expected.len());
    }
}

#[tokio::test]
async fn manager_records_shared_state_tags_and_keeps_successful_completion_separate() {
    let mut events = Vec::new();
    for (state, message) in [
        (State::Resolving, "Resolving relay"),
        (State::Connecting, "Connecting to relay"),
        (State::AgentNegotiating, "Installing relay agent"),
        (State::AgentNegotiating, "Updating relay agent"),
        (State::AgentNegotiating, "Checking relay agent status"),
        (State::Ready, "Relay publish ready"),
        (State::Backoff, "Connection reset by peer"),
        (State::Reclaiming, "Port still in use"),
    ] {
        events.push(EventKind::State {
            state,
            message: message.into(),
            address: None,
            retry_ms: (state == State::Backoff).then_some(500),
        });
    }
    events.extend([
        EventKind::Auth {
            request_id: 1,
            prompt: AuthPrompt::Secret {
                label: "remote challenge".into(),
            },
        },
        EventKind::Error {
            error: test_error(),
        },
        EventKind::Warning {
            code: "TEST_WARNING".into(),
            message: "warning detail".into(),
        },
        EventKind::Result {
            result: TaskResult::List {
                records: Vec::new(),
            },
        },
        EventKind::State {
            state: State::Stopped,
            message: "Stopped by relay account".into(),
            address: None,
            retry_ms: None,
        },
    ]);
    let (snapshot, outcome) = follow_events(events, Ok(())).await;
    let levels: Vec<_> = snapshot.logs.iter().map(|entry| entry.level).collect();
    assert_eq!(
        levels,
        [
            "debug", "info", "info", "info", "debug", "info", "warn", "warn", "debug", "debug",
            "warn", "info", "info"
        ]
    );
    assert!(snapshot.logs[2].message.ends_with("正在安装远端中继代理"));
    assert!(snapshot.logs[3].message.ends_with("正在更新远端中继代理"));
    assert!(snapshot.logs[6].message.contains("0.5 秒后重试"));
    assert!(snapshot.logs[10].message.ends_with("warning detail"));
    assert_eq!(snapshot.tasks[0].state, State::Stopped);
    assert!(snapshot.tasks[0].error_info.is_none());
    assert_eq!(outcome.exit_code, EXIT_OK);
    assert!(outcome.error.is_none());
}

#[tokio::test]
async fn manager_records_warning_results_without_reclassifying_successful_completion() {
    for (installed, up_to_date, level) in [
        (false, None, "warn"),
        (true, Some(false), "warn"),
        (true, Some(true), "info"),
    ] {
        let result = TaskResult::AgentCheck(AgentCheckResult {
            installed,
            managed: true,
            path: "remote agent".into(),
            version: None,
            sha256: None,
            up_to_date,
        });
        let expected = serialize_result(&result);
        let (snapshot, outcome) = follow_events(vec![EventKind::Result { result }], Ok(())).await;
        assert_eq!(snapshot.logs[0].level, level);
        assert_eq!(snapshot.logs[1].level, "info");
        assert_eq!(snapshot.tasks[0].result.as_deref(), Some(&expected));
        assert_eq!(outcome.exit_code, EXIT_OK);
        assert!(outcome.error.is_none());
    }
}

#[tokio::test]
async fn manager_records_intermediate_errors_as_debug_and_final_failure_as_error() {
    let (snapshot, outcome) = follow_events(
        vec![
            EventKind::Error {
                error: test_error(),
            },
            EventKind::State {
                state: State::Failed,
                message: "remote diagnostic".into(),
                address: None,
                retry_ms: None,
            },
        ],
        Err(test_error()),
    )
    .await;
    assert_eq!(snapshot.logs.len(), 2);
    assert_eq!(snapshot.logs[0].level, "debug");
    assert_eq!(snapshot.logs[1].level, "error");
    assert!(snapshot.logs[0].message.contains("TEST_ERROR"));
    assert_eq!(snapshot.tasks[0].state, State::Failed);
    assert_eq!(
        snapshot.tasks[0].error_info.as_ref().unwrap().code,
        "TEST_ERROR"
    );
    assert!(outcome.error.is_some());
    assert_ne!(outcome.exit_code, EXIT_OK);
}

#[tokio::test]
async fn actual_manager_start_and_cancel_records_only_info_without_new_fields() {
    let (_directory, manager) = logging_manager(LogLevel::Info);
    let mut config = Config::default();
    config.relay.host = "127.0.0.1".into();
    config.relay.user = "test-user".into();
    let id = manager
        .start(TaskRequest::new(config, Action::List))
        .unwrap();
    manager.cancel(&id).unwrap();
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(2), manager.wait(&id))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(outcome.exit_code, EXIT_OK);
    let snapshot = manager.subscribe().0;
    assert_eq!(snapshot.logs.front().unwrap().level, "info");
    assert_eq!(snapshot.logs.back().unwrap().level, "info");
    for entry in &snapshot.logs {
        let serialized = serde_json::to_value(entry).unwrap();
        let mut keys: Vec<_> = serialized
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(keys, ["id", "level", "message", "time"]);
        assert!(!entry.message.starts_with("[I]"));
    }
    manager.shutdown().await;
}

#[tokio::test]
async fn actual_manager_connection_failure_records_info_and_terminal_error() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        drop(stream);
    });
    let (_directory, manager) = logging_manager(LogLevel::Debug);
    let mut config = Config::default();
    config.relay.host = "127.0.0.1".into();
    config.relay.port = port;
    config.relay.user = "test-user".into();
    let id = manager
        .start(TaskRequest::new(config, Action::List))
        .unwrap();
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(2), manager.wait(&id))
        .await
        .unwrap()
        .unwrap();
    server.await.unwrap();
    assert!(outcome.error.is_some());
    let snapshot = manager.subscribe().0;
    assert_eq!(snapshot.logs.front().unwrap().level, "info");
    assert_eq!(snapshot.logs.back().unwrap().level, "error");
    assert_eq!(snapshot.tasks[0].state, State::Failed);
    assert!(snapshot.logs.iter().any(|entry| entry.level == "debug"));
    manager.shutdown().await;
}
