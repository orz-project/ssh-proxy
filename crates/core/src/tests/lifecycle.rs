use crate::lifecycle::*;
use crate::{CoreError, Retry, RetryDelay, State};
use std::num::NonZeroU32;
use std::time::Duration;

fn retryable_error(code: &str) -> CoreError {
    CoreError::new(code, "network", true, "test", "transient failure")
}

fn fatal_error() -> CoreError {
    CoreError::new("FATAL", "configuration", false, "test", "permanent failure")
}

fn lost(code: &str, ready_for: Option<Duration>, jitter: u16) -> Input {
    Input::Lost {
        error: retryable_error(code),
        ready_for,
        jitter,
    }
}

fn assert_same_transition(left: &Transition, right: &Transition) {
    assert_eq!(left.state, right.state);
    assert_eq!(left.retry, right.retry);
    assert_eq!(left.effects.len(), right.effects.len());
    for (left, right) in left.effects.iter().zip(&right.effects) {
        match (left, right) {
            (Effect::Connect, Effect::Connect)
            | (Effect::Close, Effect::Close)
            | (Effect::Finish(Ok(())), Effect::Finish(Ok(()))) => {}
            (Effect::Sleep(left), Effect::Sleep(right)) => assert_eq!(left, right),
            (Effect::Finish(Err(left)), Effect::Finish(Err(right))) => {
                assert_eq!(
                    serde_json::to_value(left).unwrap(),
                    serde_json::to_value(right).unwrap()
                );
            }
            _ => panic!("different effects: {left:?} and {right:?}"),
        }
    }
}

#[test]
fn happy_path_connect_ready_complete_close() {
    let policy = RetryPolicy::new(Retry::On, RetryDelay::Auto);
    let mut result = transition(State::Idle, Input::Start, policy);
    assert_eq!(result.state, State::Resolving);
    assert!(matches!(result.effects.as_slice(), [Effect::Connect]));

    for (input, expected) in [
        (Input::Connected, State::Connecting),
        (Input::HostVerified, State::VerifyingHost),
        (Input::Authenticated, State::Authenticating),
        // Second jump hop loops back to Resolving.
        (Input::Resolve, State::Resolving),
        (Input::Negotiated, State::AgentNegotiating),
        (Input::Registered, State::Registering),
        (Input::Ready, State::Ready),
    ] {
        result = transition(result.state, input, result.retry);
        assert_eq!(result.state, expected);
        assert!(result.effects.is_empty());
        assert_eq!(result.retry, policy);
    }
    result = transition(result.state, Input::Completed, result.retry);
    assert_eq!(result.state, State::Stopping);
    assert!(matches!(result.effects.as_slice(), [Effect::Close]));
    result = transition(result.state, Input::Closed, result.retry);
    assert_eq!(result.state, State::Stopped);
    assert!(matches!(
        result.effects.as_slice(),
        [Effect::Finish(Ok(()))]
    ));
}

#[test]
fn cancel_is_accepted_from_every_state() {
    for state in [
        State::Idle,
        State::Resolving,
        State::Connecting,
        State::VerifyingHost,
        State::Authenticating,
        State::AgentNegotiating,
        State::Registering,
        State::Ready,
        State::Backoff,
        State::Reclaiming,
        State::Stopping,
        State::Stopped,
        State::Failed,
    ] {
        let policy = RetryPolicy::new(Retry::On, RetryDelay::Auto);
        let result = transition(state, Input::Cancel, policy);
        assert_eq!(result.retry, policy);
        match state {
            State::Idle | State::Backoff | State::Reclaiming => {
                assert_eq!(result.state, State::Stopped);
                assert!(matches!(
                    result.effects.as_slice(),
                    [Effect::Finish(Ok(()))]
                ));
            }
            s if is_active(s) => {
                assert_eq!(result.state, State::Stopping);
                assert!(matches!(result.effects.as_slice(), [Effect::Close]));
            }
            State::Stopping => {
                assert_eq!(result.state, State::Stopping);
                assert!(result.effects.is_empty());
            }
            State::Stopped | State::Failed => {
                assert_eq!(result.state, state);
                assert!(result.effects.is_empty());
            }
            _ => unreachable!(),
        }
    }
}

#[test]
fn retry_budget_backoff_reclaim_and_exhaustion() {
    let policy = RetryPolicy::new(
        Retry::Count(2),
        RetryDelay::Seconds(NonZeroU32::new(3).unwrap()),
    );
    let mut result = transition(State::Ready, lost("NET", None, 0), policy);
    assert_eq!(result.state, State::Backoff);
    assert_eq!(result.retry.attempts, 1);
    assert!(
        matches!(result.effects.as_slice(), [Effect::Close, Effect::Sleep(d)] if *d == Duration::from_secs(3))
    );

    result = transition(result.state, Input::BackoffElapsed, result.retry);
    assert_eq!(result.state, State::Resolving);
    assert!(matches!(result.effects.as_slice(), [Effect::Connect]));

    result = transition(
        result.state,
        lost("RECLAIM_DENIED", None, u16::MAX),
        result.retry,
    );
    assert_eq!(result.state, State::Reclaiming);
    assert_eq!(result.retry.attempts, 2);
    // A configured fixed delay takes precedence over automatic reclaim delay.
    assert!(
        matches!(result.effects.as_slice(), [Effect::Close, Effect::Sleep(d)] if *d == Duration::from_secs(3))
    );

    result = transition(result.state, Input::BackoffElapsed, result.retry);
    assert_eq!(result.state, State::Resolving);
    assert!(matches!(result.effects.as_slice(), [Effect::Connect]));

    result = transition(result.state, lost("NET", None, 0), result.retry);
    assert_eq!(result.state, State::Failed);
    assert_eq!(result.retry.attempts, 2);
    assert!(matches!(
        result.effects.as_slice(),
        [Effect::Close, Effect::Finish(Err(error))] if error.code == "NET"
    ));
    assert_eq!(policy.attempts, 0);
}

#[test]
fn fixed_and_reclaim_delays_ignore_jitter() {
    for jitter in [0, 1, u16::MAX / 2, u16::MAX] {
        let auto = RetryPolicy::new(Retry::On, RetryDelay::Auto);
        let result = transition(
            State::Registering,
            lost("RECLAIM_DENIED", None, jitter),
            auto,
        );
        assert_eq!(result.state, State::Reclaiming);
        assert!(
            matches!(result.effects.as_slice(), [Effect::Close, Effect::Sleep(d)] if *d == Duration::from_millis(500))
        );
        let fixed = RetryPolicy::new(Retry::On, RetryDelay::Seconds(NonZeroU32::new(3).unwrap()));
        for code in ["NET", "RECLAIM_DENIED"] {
            let result = transition(State::Ready, lost(code, None, jitter), fixed);
            assert!(
                matches!(result.effects.as_slice(), [Effect::Close, Effect::Sleep(d)] if *d == Duration::from_secs(3))
            );
        }
    }
}

#[test]
fn non_retryable_and_stop_errors_do_not_schedule_retries() {
    let policy = RetryPolicy::new(Retry::On, RetryDelay::Auto);
    let result = transition(
        State::Ready,
        Input::Lost {
            error: fatal_error(),
            ready_for: None,
            jitter: u16::MAX,
        },
        policy,
    );
    assert_eq!(result.state, State::Failed);
    assert_eq!(result.retry, policy);
    assert!(matches!(
        result.effects.as_slice(),
        [Effect::Close, Effect::Finish(Err(error))] if error.code == "FATAL"
    ));

    for code in ["CANCELLED", "REMOTE_STOPPED", "RECLAIMED"] {
        // Stop semantics take precedence even if the error is marked retryable.
        let result = transition(State::Ready, lost(code, None, u16::MAX), policy);
        assert_eq!(result.state, State::Stopping);
        assert_eq!(result.retry, policy);
        assert!(matches!(result.effects.as_slice(), [Effect::Close]));
    }
}

#[test]
fn ready_for_exactly_30s_resets_retry_attempts_without_mutating_input() {
    let mut policy = RetryPolicy::new(Retry::Count(1), RetryDelay::Auto);
    policy.attempts = 1;
    for (ready_for, expected_attempts) in [
        (None, 1),
        (Some(Duration::ZERO), 1),
        (Some(Duration::from_secs(29)), 1),
        (Some(Duration::new(29, 999_999_999)), 1),
        (Some(Duration::from_secs(30)), 0),
        (Some(Duration::new(30, 1)), 0),
        (Some(Duration::MAX), 0),
    ] {
        let result = policy.after_attempt(ready_for);
        assert_eq!(result.attempts, expected_attempts);
        assert_eq!(result.retry, policy.retry);
        assert_eq!(result.retry_delay, policy.retry_delay);
        assert_eq!(policy.attempts, 1);
    }
}

#[test]
fn only_explicit_ready_duration_restores_an_exhausted_retry_budget() {
    let mut policy = RetryPolicy::new(Retry::Count(1), RetryDelay::Auto);
    policy.attempts = 1;
    for (ready_for, expected_state) in [
        (None, State::Failed),
        (Some(Duration::from_secs(29)), State::Failed),
        (Some(Duration::new(29, 999_999_999)), State::Failed),
        (Some(Duration::from_secs(30)), State::Backoff),
    ] {
        let result = transition(State::Ready, lost("NET", ready_for, 0), policy);
        assert_eq!(result.state, expected_state);
        assert_eq!(result.retry.attempts, 1);
        if expected_state == State::Backoff {
            assert!(
                matches!(result.effects.as_slice(), [Effect::Close, Effect::Sleep(d)] if *d == Duration::from_millis(800))
            );
        } else {
            assert!(matches!(
                result.effects.as_slice(),
                [Effect::Close, Effect::Finish(Err(_))]
            ));
        }
    }
    assert_eq!(policy.attempts, 1);
}

#[test]
fn ready_progress_does_not_reset_the_budget_without_a_measured_interval() {
    let mut policy = RetryPolicy::new(Retry::Count(1), RetryDelay::Auto);
    policy.attempts = 1;
    for state in [State::AgentNegotiating, State::Registering, State::Ready] {
        let result = transition(state, Input::Ready, policy);
        assert_eq!(result.state, State::Ready);
        assert_eq!(result.retry, policy);
        assert!(result.effects.is_empty());
    }
}

#[test]
fn frozen_ready_duration_applies_to_the_supervisors_resolving_state() {
    let mut policy = RetryPolicy::new(Retry::Count(1), RetryDelay::Auto);
    policy.attempts = 1;
    let ready_for = Some(Duration::from_secs(30));
    let result = transition(State::Resolving, lost("NET", ready_for, 0), policy);
    assert_eq!(result.state, State::Backoff);
    assert_eq!(result.retry.attempts, 1);
    assert!(
        matches!(result.effects.as_slice(), [Effect::Close, Effect::Sleep(d)] if *d == Duration::from_millis(800))
    );

    for error in [
        fatal_error(),
        retryable_error("CANCELLED"),
        retryable_error("REMOTE_STOPPED"),
        retryable_error("RECLAIMED"),
    ] {
        let fatal = error.code == "FATAL";
        let result = transition(
            State::Resolving,
            Input::Lost {
                error,
                ready_for,
                jitter: u16::MAX,
            },
            policy,
        );
        assert_eq!(result.retry.attempts, 0);
        if fatal {
            assert_eq!(result.state, State::Failed);
            assert!(matches!(
                result.effects.as_slice(),
                [Effect::Close, Effect::Finish(Err(error))] if error.code == "FATAL"
            ));
        } else {
            assert_eq!(result.state, State::Stopping);
            assert!(matches!(result.effects.as_slice(), [Effect::Close]));
        }
    }
    assert_eq!(policy.attempts, 1);
}

#[test]
fn off_and_zero_retry_budgets_stay_disabled_after_stable_ready() {
    for retry in [Retry::Off, Retry::Count(0)] {
        let policy = RetryPolicy::new(retry, RetryDelay::Auto);
        let result = transition(
            State::Ready,
            lost("NET", Some(Duration::from_secs(30)), u16::MAX),
            policy,
        );
        assert_eq!(result.state, State::Failed);
        assert_eq!(result.retry.attempts, 0);
        assert!(!result.retry.allow_retry());
        assert!(matches!(
            result.effects.as_slice(),
            [Effect::Close, Effect::Finish(Err(_))]
        ));
    }
}

#[test]
fn automatic_delay_uses_supplied_jitter_and_caps_at_60s() {
    for (attempts, minimum_ms, maximum_ms) in [
        (0, 800, 1_200),
        (1, 1_600, 2_400),
        (5, 25_600, 38_400),
        (6, 48_000, 60_000),
        (u32::MAX, 48_000, 60_000),
    ] {
        assert_eq!(
            automatic_delay(attempts, 0),
            Duration::from_millis(minimum_ms)
        );
        assert_eq!(
            automatic_delay(attempts, u16::MAX),
            Duration::from_millis(maximum_ms)
        );
        let midpoint = automatic_delay(attempts, u16::MAX / 2);
        assert!(midpoint >= Duration::from_millis(minimum_ms));
        assert!(midpoint <= Duration::from_millis(maximum_ms));
    }
    for jitter in [0, 1, u16::MAX / 2, u16::MAX] {
        assert_eq!(
            automatic_delay(u32::MAX, jitter),
            automatic_delay(6, jitter)
        );
    }
}

#[test]
fn retry_count_increment_saturates_for_unlimited_policy() {
    let mut policy = RetryPolicy::new(Retry::On, RetryDelay::Auto);
    policy.attempts = u32::MAX;
    let result = transition(State::Ready, lost("NET", None, u16::MAX), policy);
    assert_eq!(result.state, State::Backoff);
    assert_eq!(result.retry.attempts, u32::MAX);
    assert!(
        matches!(result.effects.as_slice(), [Effect::Close, Effect::Sleep(d)] if *d == Duration::from_secs(60))
    );
}

#[test]
fn identical_explicit_inputs_produce_identical_transitions() {
    let mut policy = RetryPolicy::new(Retry::Count(2), RetryDelay::Auto);
    policy.attempts = 2;
    for ready_for in [
        None,
        Some(Duration::from_secs(29)),
        Some(Duration::from_secs(30)),
    ] {
        for jitter in [0, u16::MAX / 2, u16::MAX] {
            let expected = transition(State::Ready, lost("NET", ready_for, jitter), policy);
            for _ in 0..8 {
                let actual = transition(State::Ready, lost("NET", ready_for, jitter), policy);
                assert_same_transition(&expected, &actual);
                assert_eq!(policy.attempts, 2);
            }
        }
    }
}

#[test]
fn jitter_is_required_only_for_automatic_retries_with_remaining_budget() {
    let mut policy = RetryPolicy::new(Retry::Count(1), RetryDelay::Auto);
    let network = retryable_error("NET");
    assert!(policy.requires_jitter(&network, None));
    for code in ["RECLAIM_DENIED", "CANCELLED", "REMOTE_STOPPED", "RECLAIMED"] {
        assert!(!policy.requires_jitter(&retryable_error(code), None));
    }
    assert!(!policy.requires_jitter(&fatal_error(), None));
    policy.attempts = 1;
    assert!(!policy.requires_jitter(&network, None));
    assert!(!policy.requires_jitter(&network, Some(Duration::new(29, 999_999_999))));
    assert!(policy.requires_jitter(&network, Some(Duration::from_secs(30))));
    assert_eq!(policy.attempts, 1);
    policy.retry_delay = RetryDelay::Seconds(NonZeroU32::new(3).unwrap());
    assert!(!policy.requires_jitter(&network, Some(Duration::from_secs(30))));
    for retry in [Retry::Off, Retry::Count(0)] {
        policy.retry = retry;
        policy.retry_delay = RetryDelay::Auto;
        assert!(!policy.requires_jitter(&network, Some(Duration::from_secs(30))));
    }
}

#[test]
fn invalid_transition_fails_with_internal_error() {
    let policy = RetryPolicy::new(Retry::On, RetryDelay::Auto);
    let result = transition(State::Idle, Input::Ready, policy);
    assert_eq!(result.state, State::Failed);
    assert_eq!(result.retry, policy);
    assert!(matches!(
        result.effects.as_slice(),
        [Effect::Close, Effect::Finish(Err(error))] if error.code == "INVALID_TRANSITION"
    ));
}
