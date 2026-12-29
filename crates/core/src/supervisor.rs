//! Structured concurrency scope, shared execution context, and lifecycle supervisor.

mod context;

pub(crate) use context::{Context, Scope};

use crate::{
    Action, Config, EventKind, Result, Retry, RetryDelay, State, StopReason,
    lifecycle::{self, Effect, Input, RetryPolicy, Transition},
    session,
};
use std::time::Duration;
use tokio::task::JoinHandle;

pub(crate) const NETWORK_RETRY_DEBOUNCE: Duration = Duration::from_millis(300);

fn sample_retry_jitter() -> u16 {
    sample_retry_jitter_with(getrandom::fill)
}

pub(crate) fn sample_retry_jitter_with<E>(
    fill: impl FnOnce(&mut [u8]) -> std::result::Result<(), E>,
) -> u16 {
    let mut bytes = [0_u8; 2];
    if fill(&mut bytes).is_ok() {
        u16::from_be_bytes(bytes)
    } else {
        0
    }
}

pub(crate) fn spawn_supervisor(
    config: Config,
    action: Action,
    context: Context,
) -> JoinHandle<Result<()>> {
    // TaskTracker does not cancel tracked futures when it is dropped. Capture
    // the guard before spawning so aborting even an unpolled supervisor still
    // cancels its children (the normal path also drains them in run_task).
    let guard = context.cancelled().drop_guard();
    let password_guard = context.passwords.clear_on_drop();
    tokio::spawn(async move {
        let _guard = guard;
        let _password_guard = password_guard;
        run_task(config, action, context).await
    })
}

async fn run_task(config: Config, action: Action, context: Context) -> Result<()> {
    let long_running = matches!(action, Action::Publish { .. } | Action::Connect { .. });
    let retry = if long_running {
        config.retry
    } else {
        Retry::Off
    };
    let mut policy = RetryPolicy::new(retry, config.retry_delay);
    let mut state = State::Idle;
    let mut relay = session::RelayState::default();

    let forwarding = match context
        .cancelled()
        .run_until_cancelled(session::Forwarding::prepare(&config, &action))
        .await
    {
        Some(Ok(forwarding)) => forwarding,
        Some(Err(error)) if !context.scope.is_cancelled() => {
            context
                .emit(EventKind::Error {
                    error: error.clone(),
                })
                .await;
            context
                .state(State::Failed, error.safe_message.clone())
                .await;
            context.scope.close_and_wait().await;
            return Err(error);
        }
        _ => {
            context.stopped(StopReason::Cancelled).await;
            return Ok(());
        }
    };

    let Transition {
        state: next_state,
        retry,
        effects,
    } = lifecycle::transition(state, Input::Start, policy);
    state = next_state;
    policy = retry;
    context.state_tx.send_replace(state);
    debug_assert!(matches!(effects.as_slice(), [Effect::Connect]));

    loop {
        let attempt_scope = context.scope.child();
        let attempt_result = session::run_attempt(
            &config,
            &action,
            &context,
            &attempt_scope,
            &mut relay,
            &forwarding,
        )
        .await;

        // Always drain attempt subtasks before classifying retry/stop or emitting terminal state.
        attempt_scope.close_and_wait().await;

        // Cleanup time must not contribute to the 30-second stable Ready window.
        let ready_for = context.take_ready_duration();

        let (stop_reason, input) = match attempt_result {
            Ok(()) => (StopReason::Completed, Input::Completed),
            Err(error) => {
                let reason = match error.code.as_str() {
                    "REMOTE_STOPPED" => StopReason::RemoteStopped,
                    "RECLAIMED" => StopReason::Reclaimed,
                    "CANCELLED" => StopReason::Cancelled,
                    _ => StopReason::Completed,
                };
                if context.scope.is_cancelled() && !lifecycle::is_stop_error(&error) {
                    (StopReason::Cancelled, Input::Cancel)
                } else {
                    let jitter = if policy.requires_jitter(&error, ready_for) {
                        sample_retry_jitter()
                    } else {
                        0
                    };
                    (
                        reason,
                        Input::Lost {
                            error,
                            ready_for,
                            jitter,
                        },
                    )
                }
            }
        };

        let last_error = match &input {
            Input::Lost { error, .. } => Some(error.clone()),
            _ => None,
        };

        let Transition {
            state: next,
            retry,
            effects,
        } = lifecycle::transition(state, input, policy);
        state = next;
        policy = retry;

        for effect in effects {
            match effect {
                Effect::Close => {
                    attempt_scope.close_and_wait().await;
                }
                Effect::Sleep(delay) => {
                    if let Some(error) = &last_error {
                        context
                            .emit(EventKind::Error {
                                error: error.clone(),
                            })
                            .await;
                        context
                            .emit(EventKind::State {
                                state,
                                message: error.safe_message.clone(),
                                retry_ms: Some(delay.as_millis() as u64),
                                address: None,
                            })
                            .await;
                    }
                    tokio::select! {
                        biased;
                        _ = context.scope.token().cancelled() => {},
                        _ = context.network_changed(), if config.retry_delay == RetryDelay::Auto => {
                            tokio::time::sleep(NETWORK_RETRY_DEBOUNCE).await;
                        },
                        _ = tokio::time::sleep(delay) => {},
                    }
                    if context.scope.is_cancelled() {
                        let stopped = lifecycle::transition(state, Input::Cancel, policy);
                        debug_assert_eq!(stopped.state, State::Stopped);
                        context.stopped(StopReason::Cancelled).await;
                        return Ok(());
                    }
                    let resuming = lifecycle::transition(state, Input::BackoffElapsed, policy);
                    state = resuming.state;
                    policy = resuming.retry;
                    context.state_tx.send_replace(state);
                }
                Effect::Finish(Ok(())) => {
                    context.stopped(stop_reason).await;
                    return Ok(());
                }
                Effect::Finish(Err(error)) => {
                    context
                        .emit(EventKind::Error {
                            error: error.clone(),
                        })
                        .await;
                    context
                        .state(State::Failed, error.safe_message.clone())
                        .await;
                    context.scope.close_and_wait().await;
                    return Err(error);
                }
                Effect::Connect => {}
            }
        }

        if state == State::Stopping {
            let Transition {
                state: final_state,
                retry,
                effects: final_effects,
            } = lifecycle::transition(state, Input::Closed, policy);
            state = final_state;
            policy = retry;
            for effect in final_effects {
                if let Effect::Finish(Ok(())) = effect {
                    debug_assert_eq!(state, State::Stopped);
                    context.stopped(stop_reason).await;
                    return Ok(());
                }
            }
        }
    }
}
