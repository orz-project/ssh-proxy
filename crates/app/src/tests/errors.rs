use crate::errors::*;
use crate::presentation::Language;
use ssh_proxy_core::CoreError;

#[test]
fn maps_core_errors_to_unified_summary_hint_and_exit_code() {
    let stopped = CoreError {
        code: "REMOTE_STOPPED".into(),
        category: "remote_stop".into(),
        retryable: false,
        operation: "control".into(),
        safe_message: "stopped".into(),
    };
    let app = AppError::from_core(&stopped);
    assert_eq!(app.exit_code, EXIT_OK);
    assert_eq!(app.summary, "任务已由中继账户停止");

    let conflict = CoreError {
        code: "PORT_CONFLICT".into(),
        category: "agent".into(),
        retryable: true,
        operation: "publish".into(),
        safe_message: "port in use".into(),
    };
    let app = AppError::from_core(&conflict);
    assert_eq!(app.exit_code, EXIT_FAILED);
    assert_eq!(app.summary, "中继端口已被占用");
    assert!(app.hint.is_some());
    assert!(app.formatted().contains("[PORT_CONFLICT]"));
    assert_eq!(app.compact(), "中继端口已被占用 (PORT_CONFLICT)");
}

#[test]
fn usage_errors_do_not_reclassify_runtime_or_build_failures() {
    let mut error = CoreError {
        code: "INVALID_PORT".into(),
        category: "configuration".into(),
        retryable: false,
        operation: "validate".into(),
        safe_message: "invalid port".into(),
    };
    assert_eq!(AppError::from_core(&error).exit_code, EXIT_USAGE);

    error.code = "AGENT_ASSET_MISSING".into();
    error.operation = "agent_install".into();
    assert_eq!(AppError::from_core(&error).exit_code, EXIT_FAILED);

    error.code = "SSH_ALGORITHMS".into();
    error.operation = "ssh".into();
    assert_eq!(AppError::from_core(&error).exit_code, EXIT_FAILED);
}

#[test]
fn localized_error_summaries_and_hints_preserve_codes_and_chinese_defaults() {
    for code in [
        "HOST_KEY_CHANGED",
        "PORT_CONFLICT",
        "INVALID_IDENTITY",
        "AGENT_MISSING",
        "KEY_PERMISSIONS",
        "FORWARD_DENIED",
        "NOT_FOUND",
        "MISSING_RELAY",
        "UNKNOWN",
    ] {
        let core = CoreError {
            code: code.into(),
            category: "configuration".into(),
            retryable: false,
            operation: "validate".into(),
            safe_message: "diagnostic".into(),
        };
        assert_eq!(
            error_summary(&core),
            error_summary_in(&core, Language::Chinese)
        );
        assert_eq!(error_hint(&core), error_hint_in(&core, Language::Chinese));
        assert_eq!(
            error_summary_in(&core, Language::English),
            error_summary_code_in(code, Language::English)
        );
        assert_eq!(
            error_hint_in(&core, Language::English),
            error_hint_code_in(code, Language::English)
        );
        assert!(error_summary_in(&core, Language::English).is_ascii());
        if let Some(hint) = error_hint_in(&core, Language::English) {
            assert!(hint.is_ascii());
        }
    }
    assert_eq!(
        error_summary_code_in("PORT_CONFLICT", Language::English),
        "Relay port is already in use"
    );
    assert!(
        error_hint_code_in("HOST_KEY_CHANGED", Language::English)
            .unwrap()
            .contains("Do not simply delete the known_hosts entry")
    );
    assert_eq!(
        error_summary_code_in("UNKNOWN", Language::English),
        "Operation failed"
    );
}
