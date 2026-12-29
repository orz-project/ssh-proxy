use crate::supervisor::*;
use crate::{Action, Config, EventKind, State};
use crate::{AuthPrompt, TaskControl};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::Notify;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn scope_close_and_wait_drains_all_spawned_tasks() {
    let scope = Scope::new(CancellationToken::new());
    let done = Arc::new(AtomicBool::new(false));
    let started = Arc::new(Notify::new());

    let done_child = done.clone();
    let started_child = started.clone();
    let token = scope.token().clone();
    scope.spawn(async move {
        started_child.notify_one();
        token.cancelled().await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        done_child.store(true, Ordering::Release);
    });

    started.notified().await;
    assert!(!scope.is_empty());
    scope.close_and_wait().await;
    assert!(scope.is_empty());
    assert!(done.load(Ordering::Acquire));
}

#[tokio::test]
async fn child_scope_cancellation_does_not_cancel_parent() {
    let parent = Scope::new(CancellationToken::new());
    let child = parent.child();
    child.close_and_wait().await;
    assert!(child.is_cancelled());
    assert!(child.is_empty());
    assert!(!parent.is_cancelled());
}

#[tokio::test]
async fn aborting_an_unpolled_supervisor_cancels_its_scope() {
    let (context, _events) = crate::tests::task::context();
    let scope = context.scope.clone();
    let completion = spawn_supervisor(Config::default(), Action::List, context);
    // No yield before abort: the supervisor may never have been polled.
    completion.abort();
    assert!(completion.await.unwrap_err().is_cancelled());
    assert!(scope.is_cancelled());
    scope.close_and_wait().await;
}

#[tokio::test]
async fn password_cache_is_cleared_when_a_cancelled_supervisor_completes() {
    let (context, _events) = crate::tests::task::context();
    let config = Config {
        relay: crate::Endpoint {
            host: "relay.example".into(),
            user: "test".into(),
            auth: crate::AuthMode::Password,
            ..Default::default()
        },
        ..Default::default()
    };
    context
        .passwords
        .remember(&config.relay, zeroize::Zeroizing::new("password".into()));
    assert!(context.passwords.get(&config.relay).is_some());
    context.cancelled().cancel();

    let completion = spawn_supervisor(config.clone(), Action::List, context.clone());
    completion.await.unwrap().unwrap();

    // The observer still owns a Context, so dropping the worker alone does not
    // release the cache. Completion must explicitly clear its shared contents.
    assert!(context.passwords.get(&config.relay).is_none());
}

#[tokio::test]
async fn password_cache_is_cleared_when_an_unpolled_supervisor_is_aborted() {
    let (context, _events) = crate::tests::task::context();
    let config = Config {
        relay: crate::Endpoint {
            host: "relay.example".into(),
            user: "test".into(),
            auth: crate::AuthMode::Password,
            ..Default::default()
        },
        ..Default::default()
    };
    context
        .passwords
        .remember(&config.relay, zeroize::Zeroizing::new("password".into()));
    assert!(context.passwords.get(&config.relay).is_some());

    let completion = spawn_supervisor(config.clone(), Action::List, context.clone());
    // The current-thread runtime cannot poll the worker before this abort. Its
    // password cleanup guard must therefore be captured before spawning it.
    completion.abort();
    assert!(completion.await.unwrap_err().is_cancelled());

    assert!(context.passwords.get(&config.relay).is_none());
    context.scope.close_and_wait().await;
}

#[tokio::test]
async fn aborting_a_running_supervisor_cancels_and_releases_children() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (context, events) = crate::tests::task::context();
    drop(events);
    let scope = context.scope.clone();
    let token = scope.token().clone();
    let (done, cleaned) = oneshot::channel();
    scope.spawn(async move {
        token.cancelled().await;
        let _ = done.send(());
    });
    let config = Config {
        relay: crate::Endpoint {
            host: "127.0.0.1".into(),
            port: listener.local_addr().unwrap().port(),
            ..crate::Endpoint::default()
        },
        ..Config::default()
    };
    let completion = spawn_supervisor(config, Action::List, context);
    let (_socket, _) = tokio::time::timeout(Duration::from_secs(1), listener.accept())
        .await
        .unwrap()
        .unwrap();
    completion.abort();
    assert!(completion.await.unwrap_err().is_cancelled());
    tokio::time::timeout(Duration::from_secs(1), cleaned)
        .await
        .expect("aborted supervisor left a child running")
        .unwrap();
    scope.close_and_wait().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scope_close_waits_for_in_progress_worker_registration() {
    let scope = Scope::new(CancellationToken::new());
    let registered = scope.clone();
    let cleaned = Arc::new(AtomicBool::new(false));
    let worker_cleaned = cleaned.clone();
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let runtime = tokio::runtime::Handle::current();
    let registration = std::thread::spawn(move || {
        let _registration = registered.registration.lock().unwrap();
        // Simulate a spawn that checked cancellation but has not registered
        // with TaskTracker yet. close_and_wait must not pass this point.
        assert!(!registered.is_cancelled());
        entered_tx.send(()).unwrap();
        release_rx.recv().unwrap();
        let _runtime = runtime.enter();
        let cancel = registered.token().clone();
        registered.tracker.spawn(async move {
            cancel.cancelled().await;
            tokio::time::sleep(Duration::from_millis(20)).await;
            worker_cleaned.store(true, Ordering::Release);
        });
    });
    entered_rx.recv().unwrap();
    let closing_scope = scope.clone();
    let closing = tokio::spawn(async move { closing_scope.close_and_wait().await });
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(!closing.is_finished());
    assert!(!scope.is_cancelled());
    release_tx.send(()).unwrap();
    registration.join().unwrap();
    tokio::time::timeout(Duration::from_secs(1), closing)
        .await
        .unwrap()
        .unwrap();
    assert!(cleaned.load(Ordering::Acquire));
    assert!(scope.is_empty());
    scope.spawn(std::future::pending());
    assert!(scope.is_empty());
}

#[tokio::test]
async fn context_ask_clears_pending_request_on_cancel() {
    let (events_tx, _events_rx) = mpsc::channel(8);
    let (state_tx, _state_rx) = watch::channel(State::Idle);
    let cancel = CancellationToken::new();
    let control = TaskControl::new(cancel.clone());
    let context = Context::new(
        events_tx,
        state_tx,
        control.clone(),
        Scope::new(cancel.clone()),
        "sess".into(),
        "sec".into(),
        "task".into(),
    );
    let mut requests = control.subscribe_requests();
    let cancel_soon = cancel.clone();
    let scope = context.scope.clone();
    scope.spawn(async move {
        requests.changed().await.ok();
        cancel_soon.cancel();
    });
    let result = context
        .ask(AuthPrompt::Secret {
            label: "password".into(),
        })
        .await;
    assert!(matches!(result, Err(err) if err.code == "CANCELLED"));
    assert!(control.subscribe_requests().borrow().is_empty());
    context.scope.close_and_wait().await;
}

#[tokio::test(start_paused = true)]
async fn context_without_ready_does_not_supply_a_ready_duration() {
    let (context, _events) = crate::tests::task::context();
    assert_eq!(context.take_ready_duration(), None);
    context.finish_ready();
    tokio::time::advance(Duration::from_secs(35)).await;
    assert_eq!(context.take_ready_duration(), None);
}

#[tokio::test(start_paused = true)]
async fn context_freezes_ready_duration_before_attempt_cleanup() {
    for ready_for in [
        Duration::from_secs(29),
        Duration::from_secs(30) - Duration::from_nanos(1),
        Duration::from_secs(30),
    ] {
        let (context, mut events) = crate::tests::task::context();
        context.state_tx.send_replace(State::Registering);
        context.ready("Ready", "127.0.0.1:9000".into()).await;
        assert!(matches!(
            events.recv().await.unwrap().kind,
            EventKind::State {
                state: State::Ready,
                ..
            }
        ));
        tokio::time::advance(ready_for).await;
        context.finish_ready();
        tokio::time::advance(Duration::from_secs(5)).await;
        // Repeated close paths must not extend an already frozen interval.
        context.finish_ready();
        assert_eq!(context.take_ready_duration(), Some(ready_for));
        assert_eq!(context.take_ready_duration(), None);
    }
}

#[tokio::test(start_paused = true)]
async fn context_supplies_current_duration_for_an_unfinished_ready_interval() {
    let (context, mut events) = crate::tests::task::context();
    context.state_tx.send_replace(State::Registering);
    context.ready("Ready", "127.0.0.1:9000".into()).await;
    events.recv().await.unwrap();
    let ready_for = Duration::from_millis(3500);
    tokio::time::advance(ready_for).await;
    assert_eq!(context.take_ready_duration(), Some(ready_for));
    assert_eq!(context.take_ready_duration(), None);

    // A new Ready event starts a fresh attempt, not the previous interval.
    context.ready("Ready again", "127.0.0.1:9000".into()).await;
    events.recv().await.unwrap();
    tokio::time::advance(Duration::from_secs(2)).await;
    context.finish_ready();
    assert_eq!(context.take_ready_duration(), Some(Duration::from_secs(2)));
}

#[test]
fn retry_jitter_decodes_successful_random_bytes_in_big_endian_order() {
    let jitter = sample_retry_jitter_with(|bytes| {
        bytes.copy_from_slice(&[0x12, 0x34]);
        Ok::<(), ()>(())
    });
    assert_eq!(jitter, 0x1234);
}

#[test]
fn retry_jitter_defaults_to_zero_after_a_partial_random_source_failure() {
    let jitter = sample_retry_jitter_with(|bytes| {
        bytes.fill(0xff);
        Err(())
    });
    assert_eq!(jitter, 0);
}
