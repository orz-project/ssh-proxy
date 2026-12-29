use crate::lifecycle::*;
use ssh_proxy_protocol::StopReason;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;
use tokio::sync::Notify;

#[test]
fn registers_activates_and_closes_on_each_stop_reason() {
    let (state, effects) = transition(SessionState::Registering, SessionInput::Registered);
    assert_eq!(state, SessionState::Active);
    assert_eq!(effects, &[SessionEffect::SendReady]);

    let (state, effects) = transition(SessionState::Active, SessionInput::Reclaim);
    assert_eq!(state, SessionState::Reclaimed);
    assert_eq!(
        effects,
        &[
            SessionEffect::DrainAndUnregister,
            SessionEffect::NotifyStopped(StopReason::Reclaimed),
        ]
    );
    let (state, effects) = transition(state, SessionInput::CloseComplete);
    assert_eq!(state, SessionState::Closed);
    assert!(effects.is_empty());

    let (state, effects) = transition(
        SessionState::Active,
        SessionInput::Stop(StopReason::RemoteStopped),
    );
    assert_eq!(state, SessionState::Stopped);
    assert_eq!(
        effects,
        &[
            SessionEffect::DrainAndUnregister,
            SessionEffect::NotifyStopped(StopReason::RemoteStopped),
        ]
    );
    assert_eq!(
        transition(state, SessionInput::CloseComplete).0,
        SessionState::Closed
    );

    let (state, effects) = transition(
        SessionState::Active,
        SessionInput::Stop(StopReason::LeaseExpired),
    );
    assert_eq!(state, SessionState::Lost);
    assert_eq!(
        effects,
        &[
            SessionEffect::DrainAndUnregister,
            SessionEffect::NotifyStopped(StopReason::LeaseExpired),
        ]
    );
}

#[test]
fn disconnect_drains_without_sending_stopped() {
    let (state, effects) = transition(SessionState::Active, SessionInput::Disconnect);
    assert_eq!(state, SessionState::Lost);
    assert_eq!(effects, &[SessionEffect::DrainAndUnregister]);
    assert_eq!(
        transition(state, SessionInput::CloseComplete).0,
        SessionState::Closed
    );
}

#[test]
fn closed_state_is_absorbing() {
    for input in [
        SessionInput::Registered,
        SessionInput::Reclaim,
        SessionInput::Disconnect,
        SessionInput::CloseComplete,
    ] {
        let (state, effects) = transition(SessionState::Closed, input);
        assert_eq!(state, SessionState::Closed);
        assert!(effects.is_empty());
    }
}

#[tokio::test]
async fn scope_drains_all_tasks_before_returning() {
    let scope = Scope::new();
    let started = Arc::new(Notify::new());
    let done = Arc::new(AtomicBool::new(false));
    let token = scope.token().clone();
    let s = started.clone();
    let d = done.clone();
    scope.spawn(async move {
        s.notify_one();
        token.cancelled().await;
        tokio::time::sleep(Duration::from_millis(15)).await;
        d.store(true, Ordering::Release);
    });
    started.notified().await;
    assert!(!scope.is_empty());
    scope.close_and_wait().await;
    assert!(scope.is_empty());
    assert!(done.load(Ordering::Acquire));
}

#[tokio::test]
async fn scope_close_waits_for_in_progress_worker_registration() {
    let scope = Scope::new();
    let registering = scope.clone();
    let done = Arc::new(AtomicBool::new(false));
    let worker_done = done.clone();
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let runtime = tokio::runtime::Handle::current();
    let registration = std::thread::spawn(move || {
        let _registration = registering.registration.lock().unwrap();
        // Pause between the cancellation check and TaskTracker registration.
        // close_and_wait must wait at the gate before cancelling and closing.
        assert!(!registering.token().is_cancelled());
        entered_tx.send(()).unwrap();
        release_rx.recv().unwrap();
        let _runtime = runtime.enter();
        let token = registering.token().clone();
        registering.tracker.spawn(async move {
            token.cancelled().await;
            tokio::time::sleep(Duration::from_millis(15)).await;
            worker_done.store(true, Ordering::Release);
        });
    });
    entered_rx.recv().unwrap();
    let closing_scope = scope.clone();
    let (closed_tx, closed_rx) = tokio::sync::oneshot::channel();
    // The agent uses Tokio's single-thread runtime. Close on a separate thread
    // so the registration gate can block without blocking this test's timer.
    let closing = std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(closing_scope.close_and_wait());
        closed_tx.send(()).unwrap();
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(!closing.is_finished());
    assert!(!scope.token().is_cancelled());
    release_tx.send(()).unwrap();
    registration.join().unwrap();
    tokio::time::timeout(Duration::from_secs(1), closed_rx)
        .await
        .unwrap()
        .unwrap();
    closing.join().unwrap();
    assert!(done.load(Ordering::Acquire));
    assert!(scope.is_empty());
    scope.spawn(std::future::pending());
    assert!(scope.is_empty());
}
