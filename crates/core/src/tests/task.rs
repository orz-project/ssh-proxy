use crate::task::*;
use crate::{Action, AuthResponse, Config, Context, Event, Result, Scope, State};
use crate::{
    AuthMode, AuthPrompt, EventKind, Retry, RetryDelay,
    lifecycle::{RetryPolicy, automatic_delay},
};
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

pub(crate) fn context() -> (Context, mpsc::Receiver<Event>) {
    let (events, receiver) = mpsc::channel(1);
    let (state_tx, _state_rx) = watch::channel(State::Idle);
    let cancel = CancellationToken::new();
    let control = TaskControl::new(cancel.clone());
    (
        Context::new(
            events,
            state_tx,
            control,
            Scope::new(cancel),
            "session".into(),
            "secret".into(),
            "task".into(),
        ),
        receiver,
    )
}

#[tokio::test]
async fn silent_ssh_server_obeys_connect_timeout() {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let config = Config {
        relay: crate::Endpoint {
            host: "127.0.0.1".into(),
            port: listener.local_addr().unwrap().port(),
            user: "test".into(),
            ..Default::default()
        },
        connect_timeout_secs: 1,
        ..Default::default()
    };
    let task = start(config, Action::AgentCheck).unwrap();
    let error = tokio::time::timeout(Duration::from_secs(5), task.completion)
        .await
        .expect("SSH greeting did not time out")
        .unwrap()
        .unwrap_err();
    assert_eq!(error.code, "CONNECT_TIMEOUT");
    assert_eq!(error.operation, "connect");
    assert!(error.retryable);
}

#[test]
fn auto_delay_grows_to_one_minute_and_retry_counts_exclude_the_first_attempt() {
    let off = RetryPolicy::new(Retry::Off, RetryDelay::Auto);
    assert!(!off.allow_retry());
    let zero = RetryPolicy::new(Retry::Count(0), RetryDelay::Auto);
    assert!(!zero.allow_retry());
    let mut one = RetryPolicy::new(Retry::Count(1), RetryDelay::Auto);
    assert!(one.allow_retry());
    one.attempts = 1;
    assert!(!one.allow_retry());
    let mut on = RetryPolicy::new(Retry::On, RetryDelay::Auto);
    on.attempts = u32::MAX;
    assert!(on.allow_retry());
    for (attempt, base) in [(0, 1.0_f64), (5, 32.0), (6, 60.0), (u32::MAX, 60.0)] {
        for jitter in [0, u16::MAX] {
            let delay = automatic_delay(attempt, jitter).as_secs_f64();
            let expected = (base * if jitter == 0 { 0.8 } else { 1.2 }).min(60.0);
            assert_eq!(delay, expected);
        }
    }
}

async fn fixed_retry_task() -> (Task, tokio::net::TcpListener) {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let config = Config {
        relay: crate::Endpoint {
            host: "127.0.0.1".into(),
            port: listener.local_addr().unwrap().port(),
            user: "test".into(),
            ..Default::default()
        },
        retry: Retry::Count(2),
        retry_delay: "90".parse().unwrap(),
        connect_timeout_secs: 1,
        ..Default::default()
    };
    let action = Action::Publish {
        target_host: "127.0.0.1".into(),
        target_port: 80,
        relay_port: 8080,
        device: "test".into(),
    };
    (start(config, action).unwrap(), listener)
}

async fn password_retry_config(password_jump: bool) -> (Config, tokio::net::TcpListener) {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let endpoint = crate::Endpoint {
        host: "127.0.0.1".into(),
        port: listener.local_addr().unwrap().port(),
        user: "test".into(),
        auth: AuthMode::Password,
        ..Default::default()
    };
    let mut config = Config {
        relay: endpoint.clone(),
        retry_delay: "1".parse().unwrap(),
        connect_timeout_secs: 1,
        ..Default::default()
    };
    if password_jump {
        config.relay.auth = AuthMode::Auto;
        config.jumps.push(endpoint);
    }
    (config, listener)
}

async fn password_tunnel_action(connect: bool) -> Action {
    if connect {
        let available = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        Action::Connect {
            local_host: "127.0.0.1".into(),
            local_port: available.local_addr().unwrap().port(),
            relay_port: 8080,
            device: "test".into(),
        }
    } else {
        Action::Publish {
            target_host: "127.0.0.1".into(),
            target_port: 80,
            relay_port: 8080,
            device: "test".into(),
        }
    }
}

#[tokio::test(start_paused = true)]
async fn password_tunnels_retry_by_default_for_relays_and_jump_hosts() {
    for password_jump in [false, true] {
        for connect in [false, true] {
            let (config, _listener) = password_retry_config(password_jump).await;
            assert_eq!(config.retry, Retry::On);
            let mut task = start(config, password_tunnel_action(connect).await).unwrap();
            let mut attempts = 0;
            while let Some(event) = task.events.recv().await {
                match event.kind {
                    EventKind::State {
                        state: State::Connecting,
                        ..
                    } => attempts += 1,
                    EventKind::State {
                        state: State::Backoff,
                        retry_ms,
                        ..
                    } => {
                        assert_eq!(retry_ms, Some(1_000));
                        task.control.cancel();
                        break;
                    }
                    _ => {}
                }
            }
            assert_eq!(attempts, 1);
            task.completion.await.unwrap().unwrap();
        }
    }
}

#[tokio::test(start_paused = true)]
async fn password_tunnels_respect_explicit_retry_budgets() {
    for password_jump in [false, true] {
        for connect in [false, true] {
            for (retry, expected_retries) in
                [(Retry::Off, 0), (Retry::Count(0), 0), (Retry::Count(2), 2)]
            {
                let (mut config, _listener) = password_retry_config(password_jump).await;
                config.retry = retry;
                let mut task = start(config, password_tunnel_action(connect).await).unwrap();
                let mut attempts = 0;
                let mut retries = 0;
                while let Some(event) = task.events.recv().await {
                    match event.kind {
                        EventKind::State {
                            state: State::Connecting,
                            ..
                        } => attempts += 1,
                        EventKind::State {
                            state: State::Backoff,
                            retry_ms,
                            ..
                        } => {
                            assert_eq!(retry_ms, Some(1_000));
                            retries += 1;
                            assert!(retries <= expected_retries);
                        }
                        _ => {}
                    }
                }
                assert_eq!(attempts, expected_retries + 1);
                assert_eq!(retries, expected_retries);
                assert_eq!(
                    task.completion.await.unwrap().unwrap_err().code,
                    "CONNECT_TIMEOUT"
                );
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn password_one_shot_tasks_do_not_retry() {
    for password_jump in [false, true] {
        for action in [Action::List, Action::AgentCheck] {
            let (config, _listener) = password_retry_config(password_jump).await;
            let mut task = start(config, action).unwrap();
            let mut attempts = 0;
            while let Some(event) = task.events.recv().await {
                match event.kind {
                    EventKind::State {
                        state: State::Connecting,
                        ..
                    } => attempts += 1,
                    EventKind::State {
                        state: State::Backoff,
                        ..
                    } => panic!("a one-shot password task scheduled a retry"),
                    _ => {}
                }
            }
            assert_eq!(attempts, 1);
            assert_eq!(
                task.completion.await.unwrap().unwrap_err().code,
                "CONNECT_TIMEOUT"
            );
        }
    }
}

#[tokio::test(start_paused = true)]
async fn fixed_retries_follow_the_budget_and_ignore_network_changes() {
    let (mut task, _listener) = fixed_retry_task().await;
    let mut attempts = 0;
    let mut retries = 0;
    let mut waiting_since = None;
    while let Some(event) = task.events.recv().await {
        match event.kind {
            EventKind::State {
                state: State::Connecting,
                ..
            } => {
                attempts += 1;
                if let Some(start) = waiting_since.take() {
                    assert_eq!(tokio::time::Instant::now() - start, Duration::from_secs(90));
                }
            }
            EventKind::State {
                state: State::Backoff,
                retry_ms,
                ..
            } => {
                assert_eq!(retry_ms, Some(90_000));
                retries += 1;
                assert!(retries <= 2);
                waiting_since = Some(tokio::time::Instant::now());
                task.control.network_changed();
            }
            _ => {}
        }
    }
    assert_eq!(attempts, 3);
    assert_eq!(retries, 2);
    assert_eq!(
        task.completion.await.unwrap().unwrap_err().code,
        "CONNECT_TIMEOUT"
    );
}

#[tokio::test(start_paused = true)]
async fn cancellation_interrupts_fixed_wait() {
    let (mut task, _listener) = fixed_retry_task().await;
    loop {
        if let EventKind::State {
            state: State::Backoff,
            ..
        } = task.events.recv().await.unwrap().kind
        {
            break;
        }
    }
    task.control.cancel();
    tokio::time::timeout(Duration::from_secs(1), task.completion)
        .await
        .expect("cancellation waited for the retry delay")
        .unwrap()
        .unwrap();
}

#[tokio::test(start_paused = true)]
async fn network_timeout_restarts_after_each_interactive_prompt() {
    let (context, mut events) = context();
    let control = context.control_ref().clone();
    let responder = tokio::spawn(async move {
        for _ in 0..2 {
            let EventKind::Auth { request_id, .. } = events.recv().await.unwrap().kind else {
                panic!("expected an authentication prompt");
            };
            tokio::time::sleep(Duration::from_secs(90)).await;
            assert!(control.respond(request_id, AuthResponse::Answers(Vec::new())));
        }
    });
    let started = tokio::time::Instant::now();
    let error = context
        .with_connect_timeout(Duration::from_secs(1), "authenticate", async {
            for _ in 0..2 {
                context
                    .ask(AuthPrompt::Secret {
                        label: "Input".into(),
                    })
                    .await?;
            }
            std::future::pending::<Result<()>>().await
        })
        .await
        .unwrap_err();
    responder.await.unwrap();
    assert_eq!(error.code, "CONNECT_TIMEOUT");
    assert_eq!(started.elapsed(), Duration::from_secs(181));
}

#[tokio::test(start_paused = true)]
async fn authentication_timeout_includes_waiting_for_event_capacity() {
    let (context, _events) = context();
    context.state(State::Authenticating, "Authenticating").await;
    let request_context = context.clone();
    let control = request_context.control_ref().clone();
    let request = tokio::spawn(async move {
        request_context
            .ask(AuthPrompt::Secret {
                label: "Password".into(),
            })
            .await
    });
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_secs(121)).await;
    let response = request.await.unwrap();
    assert!(matches!(response, Err(error) if error.code == "AUTH_TIMEOUT"));
    assert!(control.subscribe_requests().borrow().is_empty());
}

#[tokio::test]
async fn cancellation_releases_authentication_with_a_full_event_queue() {
    let (context, _events) = context();
    context.state(State::Authenticating, "Authenticating").await;
    let request_context = context.clone();
    let control = request_context.control_ref().clone();
    let request = tokio::spawn(async move {
        request_context
            .ask(AuthPrompt::Secret {
                label: "Password".into(),
            })
            .await
    });
    tokio::task::yield_now().await;
    control.cancel();
    let response = tokio::time::timeout(Duration::from_millis(500), request)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(response, Err(error) if error.code == "CANCELLED"));
    assert!(control.subscribe_requests().borrow().is_empty());
}
