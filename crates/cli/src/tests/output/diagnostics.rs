use crate::{locale::Language, output::diagnostics::*};
use ssh_proxy_app::AppError;
use ssh_proxy_app::diagnostic::LocalizedText;

#[test]
fn local_errors_preserve_context_without_duplicate_summary() {
    let missing = AppError::localized_invalid(
        "MISSING_RELAY",
        LocalizedText::bilingual(
            "请用 --relay 指定 SSH 主机别名或地址",
            "Specify an SSH host or alias with --relay",
        ),
    );
    assert_eq!(
        format_app_error_block(&missing, Language::English),
        "[E] Specify an SSH host or alias with --relay [MISSING_RELAY]\n"
    );
    let config = AppError::localized_failed(
        "CONFIG_ERROR",
        LocalizedText::with_path_prefix(
            "/tmp/config.json",
            LocalizedText::bilingual(
                "配置必须是 JSON 对象",
                "Configuration must be a JSON object",
            ),
        ),
    );
    assert_eq!(
        format_app_error_block(&config, Language::English),
        "[E] Cannot load the configuration file [CONFIG_ERROR]\n    /tmp/config.json Configuration must be a JSON object\n"
    );
    let invalid = AppError::localized_invalid(
        "INVALID_CONFIG",
        LocalizedText::bilingual(
            "SSH 端口必须在 1 到 65535 之间",
            "SSH port must be between 1 and 65535",
        ),
    );
    assert!(
        format_app_error_block(&invalid, Language::English)
            .contains("SSH port must be between 1 and 65535")
    );
}

#[test]
fn diagnostics_never_translate_user_paths_or_remote_details() {
    let core = ssh_proxy_core::CoreError {
        code: "SSH_ERROR".into(),
        category: "network".into(),
        retryable: true,
        operation: "ssh".into(),
        safe_message: "服务器返回诊断".into(),
    };
    let text = format_app_error_block(&AppError::from_core(&core), Language::English);
    assert!(text.contains("\n    服务器返回诊断"));
    for code in ["IO_ERROR", "SERIALIZE_ERROR"] {
        let error = AppError::failed(code, "underlying failure details");
        let text = format_app_error_block(&error, Language::English);
        assert!(text.contains("\n    underlying failure details"));
    }
    let path_error = AppError::localized_invalid(
        "INVALID_CONFIG",
        LocalizedText::with_prefix(
            "SSH 配置必须是普通文件：",
            "SSH configuration must be a regular file: ",
            LocalizedText::literal("/tmp/中文配置"),
        ),
    );
    assert!(
        format_app_error_block(&path_error, Language::English)
            .contains("SSH configuration must be a regular file: /tmp/中文配置")
    );
}

#[test]
fn details_use_four_space_indentation_without_hints_in_both_languages() {
    let core = ssh_proxy_core::CoreError {
        code: "HOST_KEY_CHANGED".into(),
        category: "identity".into(),
        retryable: false,
        operation: "verify".into(),
        safe_message: "key changed\nsecond line".into(),
    };
    for language in [Language::Chinese, Language::English] {
        let text = format_app_error_block(&AppError::from_core(&core), language);
        assert!(text.contains("[HOST_KEY_CHANGED]\n    key changed\n    second line\n"));
        assert!(!text.contains(language.select("提示：", "Hint: ")));
        super::assert_block(&text, "[E]");
    }
}

#[test]
fn unknown_core_codes_use_english_fallback_and_keep_diagnostics() {
    let core = ssh_proxy_core::CoreError {
        code: "UNKNOWN_SERVER_CODE".into(),
        category: "agent".into(),
        retryable: false,
        operation: "control".into(),
        safe_message: "Unknown server diagnostic".into(),
    };
    assert_eq!(
        format_app_error_block(&AppError::from_core(&core), Language::English),
        "[E] Operation failed [UNKNOWN_SERVER_CODE]\n    Unknown server diagnostic\n"
    );
}

#[test]
fn serde_locations_and_log_file_validation_are_preserved() {
    let err = ssh_proxy_app::config::parse(br#"{"log_level":"invalid"}"#).unwrap_err();
    let app_err = AppError::localized_failed(
        "CONFIG_ERROR",
        LocalizedText::with_path_prefix(
            "/tmp/config.json",
            ssh_proxy_app::diagnostic::extract_localized_io(&err),
        ),
    );
    let english = format_app_error_block(&app_err, Language::English);
    assert!(
        english.contains(
            "/tmp/config.json Log level must be info, debug, error, warn or off at line 1 column"
        ),
        "{english}"
    );
}

#[test]
fn repeated_detail_and_hint_fields_are_not_printed_twice() {
    let err = AppError::failed("CONFIG_ERROR", "Cannot load the configuration file");
    assert_eq!(
        format_app_error_block(&err, Language::English)
            .matches("Cannot load the configuration file")
            .count(),
        1
    );
}

#[test]
fn app_and_local_error_hints_are_not_printed_in_human_blocks() {
    for code in [
        "CONFIG_ERROR",
        "LOG_ERROR",
        "CONNECT_TIMEOUT",
        "CONTROL_TIMEOUT",
        "HEARTBEAT_TIMEOUT",
        "AGENT_TIMEOUT",
    ] {
        for language in [Language::Chinese, Language::English] {
            let mut error = AppError::failed(code, "Failure detail");
            error.detail = "Explicit detail".into();
            error.hint = Some("Do not print this hint".into());
            let text = format_app_error_block(&error, language);
            super::assert_block(&text, "[E]");
            assert!(
                !text.contains(language.select("提示：", "Hint: ")),
                "{text}"
            );
            assert!(!text.contains("Do not print this hint"));
            assert!(text.contains("Explicit detail"));
            assert!(
                crate::output::json_error(&error)
                    .unwrap()
                    .contains("Do not print this hint")
            );
        }
    }
}

#[test]
fn cli_proxy_port_summaries_do_not_rename_remote_diagnostics() {
    for code in ["PORT_CONFLICT", "RECLAIM_DENIED"] {
        let core = ssh_proxy_core::CoreError {
            code: code.into(),
            category: "agent".into(),
            retryable: code == "RECLAIM_DENIED",
            operation: "register".into(),
            safe_message: "Relay port 9000 is still in use".into(),
        };
        for language in [Language::Chinese, Language::English] {
            let text = format_app_error_block(&AppError::from_core(&core), language);
            let summary = text.lines().next().unwrap().to_ascii_lowercase();
            assert!(
                summary.contains(language.select("代理端口", "proxy port")),
                "{text}"
            );
            assert!(text.contains("\n    Relay port 9000 is still in use"));
        }
    }
}

#[test]
fn known_core_agent_path_errors_use_cli_flags_without_changing_json() {
    static ASSETS: [ssh_proxy_core::AgentAsset; 1] = [ssh_proxy_core::AgentAsset {
        target: ssh_proxy_core::AgentTarget::LinuxX64,
        xz: &[],
        size: 0,
        sha256: [0; 32],
    }];
    let mut config = ssh_proxy_core::Config::default();
    config.relay.host = "relay.example".into();
    config.relay.user = "alice".into();
    config.agent_path_explicit = true;
    config.agent_path = "./ssh-proxy-agent".into();
    config.agent_assets = &ASSETS;
    let configuration_error =
        ssh_proxy_core::validate(&config, &ssh_proxy_core::Action::AgentInstallEmbedded)
            .unwrap_err();
    assert_eq!(configuration_error.code, "AGENT_EXPLICIT_PATH_NEEDS_FILE");
    let platform_error = ssh_proxy_core::CoreError {
        code: "AGENT_RELAY_PROBE".into(),
        category: "environment".into(),
        retryable: false,
        operation: "agent_install".into(),
        safe_message: "Unable to detect relay platform and home directory; specify --agent-path to use an installed agent".into(),
    };
    for core in [configuration_error, platform_error] {
        let error = AppError::from_core(&core);
        for language in [Language::Chinese, Language::English] {
            let text = format_app_error_block(&error, language);
            assert!(text.contains("--relay-agent-path"), "{text}");
            assert!(!text.contains("--agent-path"), "{text}");
        }
        let json: serde_json::Value =
            serde_json::from_str(&crate::output::json_error(&error).unwrap()).unwrap();
        assert_eq!(json["detail"], core.safe_message);
        assert!(json["detail"].as_str().unwrap().contains("--agent-path"));
        assert!(
            !json["detail"]
                .as_str()
                .unwrap()
                .contains("--relay-agent-path")
        );
    }
}

#[test]
fn agent_path_references_in_remote_details_and_user_paths_remain_verbatim() {
    for code in [
        "SSH_ERROR",
        "AGENT_RELAY_PROBE",
        "AGENT_EXPLICIT_PATH_NEEDS_FILE",
    ] {
        let core = ssh_proxy_core::CoreError {
            code: code.into(),
            category: "agent".into(),
            retryable: false,
            operation: "control".into(),
            safe_message: "Remote diagnostic: check --agent-path on this server".into(),
        };
        for language in [Language::Chinese, Language::English] {
            let text = format_app_error_block(&AppError::from_core(&core), language);
            assert!(text.contains("Remote diagnostic: check --agent-path on this server"));
            assert!(!text.contains("--relay-agent-path"));
        }
    }
    for &(_, raw, _) in AGENT_PATH_DIAGNOSTICS {
        let path_and_message = format!("/tmp/--agent-path {raw}");
        assert_eq!(
            core_cli_diagnostic("AGENT_RELAY_PROBE", &path_and_message, Language::English),
            None
        );
    }
}

#[test]
fn direct_details_keep_blank_lines_out_and_cannot_forge_block_heads() {
    let mut error = AppError::invalid("REMOTE", "Local summary");
    error.detail = "first\n\n[E] forged\r\u{202e}last".into();
    for language in [Language::Chinese, Language::English] {
        let text = format_app_error_block(&error, language);
        super::assert_block(&text, "[E]");
        assert!(text.contains("    [E] forged\\r\\u{202e}last\n"));
        assert!(!text.contains(['\r', '\u{202e}']));
    }
    error.detail = error.summary.clone();
    assert_eq!(
        format_app_error_block(&error, Language::Chinese),
        "[E] Local summary [REMOTE]\n"
    );
    error.detail.clear();
    assert_eq!(
        format_app_error_block(&error, Language::Chinese),
        "[E] Local summary [REMOTE]\n"
    );
}
