mod diagnostics;
mod parse;
mod progress;
mod results;

use crate::{locale::Language, output::*};
use ssh_proxy_app::AppError;
use ssh_proxy_core::{State, TaskResult};
use std::io::{self, Write};

#[test]
fn remote_terminal_controls_are_escaped_and_chinese_is_preserved() {
    let text = "输入密码\x1b[2J\r\x07\u{202e}key\n下一行\t内容";
    let safe = sanitize_terminal(text);
    assert_eq!(
        safe,
        "输入密码\\u{1b}[2J\\r\\u{7}\\u{202e}key\n下一行\t内容"
    );
    assert!(!safe.contains('\x1b'));
}

#[test]
fn ready_address_and_retry_delay_are_visible() {
    let ready = format_state(
        State::Ready,
        "Relay access ready",
        None,
        Some("127.0.0.1:18080"),
        false,
        Language::Chinese,
    )
    .unwrap();
    assert!(ready.contains("已就绪"));
    assert!(ready.contains("127.0.0.1:18080"));
    let retry = format_state(
        State::Backoff,
        "connection lost",
        Some(500),
        None,
        false,
        Language::Chinese,
    )
    .unwrap();
    assert!(retry.contains("等待重连"));
    assert!(retry.contains("0.5 秒后重试"));
    assert!(
        format_state(
            State::Resolving,
            "Resolving host",
            None,
            None,
            false,
            Language::Chinese
        )
        .is_none()
    );
}

#[test]
fn human_states_use_fixed_tags_in_both_languages() {
    for language in [Language::Chinese, Language::English] {
        for (state, tag) in [
            (State::Connecting, "[I]"),
            (State::Ready, "[+]"),
            (State::Stopped, "[I]"),
            (State::Backoff, "[W]"),
            (State::Reclaiming, "[W]"),
            (State::Failed, "[E]"),
            (State::Resolving, "[D]"),
            (State::Authenticating, "[D]"),
        ] {
            let text = format_state(state, "", None, None, true, language).unwrap();
            assert!(text.starts_with(&format!("{tag} ")), "{text}");
            assert_eq!(text.matches(tag).count(), 1, "{text}");
        }
        // Installation progress remains visible as ordinary information,
        // even without --verbose.
        for message in ["Installing relay agent", "Updating relay agent"] {
            let text = format_state(
                State::AgentNegotiating,
                message,
                None,
                None,
                false,
                language,
            )
            .unwrap();
            assert!(text.starts_with("[I] "), "{text}");
        }
    }
}

#[test]
fn tags_do_not_modify_json_payloads_or_remote_messages() {
    let message = "[ERR] remote diagnostic\n原文";
    let state: serde_json::Value =
        serde_json::from_str(&json_state(State::Backoff, message, Some(100), None).unwrap())
            .unwrap();
    assert_eq!(state["type"], "state");
    assert_eq!(state["message"], message);
    assert!(state.get("tag").is_none());
    let warning: serde_json::Value =
        serde_json::from_str(&json_warning("REMOTE", message).unwrap()).unwrap();
    assert_eq!(warning["message"], message);
    assert!(warning.get("tag").is_none());
    let error = AppError::failed("REMOTE", message);
    let json: serde_json::Value = serde_json::from_str(&json_error(&error).unwrap()).unwrap();
    assert_eq!(json["summary"], error.summary);
    assert_eq!(json["detail"], error.detail);
    assert!(json.get("tag").is_none());
    let prompt = ssh_proxy_core::AuthPrompt::Secret {
        label: message.into(),
    };
    let auth: serde_json::Value = serde_json::from_str(&json_auth(1, &prompt).unwrap()).unwrap();
    assert_eq!(auth["prompt"], serde_json::to_value(prompt).unwrap());
    assert!(auth.get("tag").is_none());
    let text = format_warning("REMOTE", message, Language::English);
    assert!(text.starts_with("[W] "));
    assert!(text.contains("[ERR] remote diagnostic [REMOTE]\n    原文"));
}

#[test]
fn final_result_rendering_preserves_json_bytes_and_aligns_human_tags() {
    let json = "{\"message\":\"[OK] raw \u{202e} diagnostic\\u001b\"}\n";
    for color in [false, true] {
        assert_eq!(render_result_output(json.into(), true, color), json);
    }
    for (tag, prefix, ansi) in [
        ("[I]", "[I] ", "\x1b[36m"),
        ("[+]", "[+] ", "\x1b[32m"),
        ("[?]", "[?] ", "\x1b[35m"),
        ("[D]", "[D] ", "\x1b[90m"),
        ("[W]", "[W] ", "\x1b[33m"),
        ("[E]", "[E] ", "\x1b[31m"),
    ] {
        let text = format!("{tag} body\n    detail\n");
        let plain = render_result_output(text.clone(), false, false);
        assert_eq!(plain, format!("{prefix}body\n    detail\n"));
        assert_eq!(plain.find("body"), Some(4));
        let colored = render_result_output(text, false, true);
        let padding = &prefix[tag.len()..];
        assert_eq!(
            colored,
            format!("{ansi}{tag}\x1b[0m{padding}body\n    detail\n")
        );
    }
}

#[test]
fn final_error_rendering_colors_only_the_tag_and_bypasses_json() {
    let error = AppError::failed("REMOTE_ERROR", "unsafe\x1b[2J\u{202e}message");
    for color in [false, true] {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        report_app_error(
            &error,
            false,
            Language::English,
            color,
            &mut stdout,
            &mut stderr,
        )
        .unwrap();
        assert!(stdout.is_empty());
        let stderr = String::from_utf8(stderr).unwrap();
        let prefix = if color { "\x1b[31m[E]\x1b[0m " } else { "[E] " };
        assert!(stderr.starts_with(prefix), "{stderr:?}");
        assert!(!stderr.contains("\x1b[2J"));
        assert!(!stderr.contains('\u{202e}'));
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        report_app_error(
            &error,
            true,
            Language::English,
            color,
            &mut stdout,
            &mut stderr,
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(stdout).unwrap(),
            json_error(&error).unwrap()
        );
        assert!(stderr.is_empty());
    }
}

#[test]
fn missing_or_outdated_agent_results_use_warning_level() {
    for language in [Language::Chinese, Language::English] {
        for (installed, up_to_date, tag) in [
            (false, None, "[W]"),
            (true, Some(false), "[W]"),
            (true, Some(true), "[+]"),
            (true, None, "[+]"),
        ] {
            let result = TaskResult::AgentCheck(ssh_proxy_core::AgentCheckResult {
                installed,
                managed: false,
                path: "./ssh-proxy-agent".into(),
                version: None,
                sha256: None,
                up_to_date,
            });
            let text = format_result(&result, false, true, language).unwrap();
            assert!(text.starts_with(&format!("{tag} ")), "{text}");
            assert!(text.lines().skip(1).all(|line| line.starts_with("    ")));
            let json: serde_json::Value =
                serde_json::from_str(&format_result(&result, true, true, language).unwrap())
                    .unwrap();
            assert_eq!(json["result"]["installed"], installed);
            assert!(json.get("tag").is_none());
        }
    }
}

#[test]
fn json_result_retains_values_without_terminal_formatting() {
    let result = TaskResult::AgentCheck(ssh_proxy_core::AgentCheckResult {
        installed: true,
        managed: false,
        path: "agent\x1b[2J".into(),
        version: Some("2.0".into()),
        sha256: None,
        up_to_date: None,
    });
    let json: serde_json::Value =
        serde_json::from_str(&format_result(&result, true, false, Language::Chinese).unwrap())
            .unwrap();
    assert_eq!(json["type"], "result");
    assert_eq!(json["result"]["path"], "agent\x1b[2J");
    assert!(
        !format_result(&result, false, false, Language::Chinese)
            .unwrap()
            .contains('\x1b')
    );
}

#[test]
fn completion_recovers_a_lost_result_without_duplicating_a_reported_result() {
    let result = TaskResult::List { records: vec![] };
    for json in [false, true] {
        assert_eq!(
            format_unreported_result(Some(&result), false, json, false, Language::Chinese).unwrap(),
            Some(format_result(&result, json, false, Language::Chinese).unwrap())
        );
        assert!(
            format_unreported_result(Some(&result), true, json, false, Language::Chinese)
                .unwrap()
                .is_none()
        );
        assert!(
            format_unreported_result(None, false, json, false, Language::Chinese)
                .unwrap()
                .is_none()
        );
    }
}

#[test]
fn verbose_result_recovery_keeps_diagnostics_and_json_is_mode_independent() {
    let result = TaskResult::AgentInstall(ssh_proxy_core::AgentInstallResult {
        installed: true,
        updated: false,
        path: "agent".into(),
        version: Some("1.0.0".into()),
        sha256: Some("digest".into()),
    });
    let normal = format_result(&result, false, false, Language::Chinese).unwrap();
    assert!(!normal.contains("digest"));
    for language in [Language::Chinese, Language::English] {
        let verbose = format_result(&result, false, true, language).unwrap();
        assert!(verbose.contains("SHA-256  digest"));
        assert_eq!(
            format_unreported_result(Some(&result), false, false, true, language).unwrap(),
            Some(verbose)
        );
        for mode in [false, true] {
            assert_eq!(
                format_result(&result, true, mode, language).unwrap(),
                format_result(&result, true, false, Language::Chinese).unwrap()
            );
        }
    }
}

#[test]
fn errors_preserve_the_code_and_detail_without_human_hints() {
    let error = ssh_proxy_core::CoreError {
        code: "HOST_KEY_CHANGED".into(),
        category: "identity".into(),
        retryable: false,
        operation: "verify_host".into(),
        safe_message: "The server key has changed".into(),
    };
    let app_error = AppError::from_core(&error);
    let text = format_app_error(&app_error, Language::Chinese);
    assert!(text.contains("[HOST_KEY_CHANGED]"));
    assert!(text.contains("    The server key has changed"));
    assert!(!text.contains("提示："));
    assert!(!text.contains("不要直接删除 known_hosts"));
}

#[test]
fn output_failures_never_reenter_potentially_blocked_output_streams() {
    struct BlockedOutput;
    impl Write for BlockedOutput {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            panic!("output timeout must not attempt another blocking write");
        }
        fn flush(&mut self) -> io::Result<()> {
            panic!("output timeout must not attempt another blocking flush");
        }
    }

    let error = AppError::failed("OUTPUT_ERROR", "等待命令输出超时");
    for json_output in [false, true] {
        report_app_error(
            &error,
            json_output,
            Language::Chinese,
            false,
            &mut BlockedOutput,
            &mut BlockedOutput,
        )
        .unwrap();
    }
}

#[test]
fn ordinary_failures_are_reported_to_the_selected_stream() {
    let error = AppError::invalid("MISSING_RELAY", "请指定中继");
    for json_output in [false, true] {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        report_app_error(
            &error,
            json_output,
            Language::Chinese,
            false,
            &mut stdout,
            &mut stderr,
        )
        .unwrap();
        if json_output {
            let value: serde_json::Value = serde_json::from_slice(&stdout).unwrap();
            assert_eq!(value["type"], "error");
            assert_eq!(value["code"], "MISSING_RELAY");
            assert!(stderr.is_empty());
        } else {
            assert!(stdout.is_empty());
            assert!(String::from_utf8(stderr).unwrap().starts_with("[E] "));
        }
    }
}

#[test]
fn english_states_and_localized_warnings_preserve_context() {
    let ready = format_state(
        State::Ready,
        "Relay access ready",
        None,
        Some("127.0.0.1:18080"),
        false,
        Language::English,
    )
    .unwrap();
    assert_eq!(ready, "[+] Connection ready  127.0.0.1:18080\n");
    let retry = format_state(
        State::Backoff,
        "connection lost",
        Some(500),
        None,
        false,
        Language::English,
    )
    .unwrap();
    assert_eq!(
        retry,
        "[W] Waiting to reconnect (connection lost), retrying in 0.5 s\n"
    );
    let warning = "Local access connection limit (1024) reached";
    assert_eq!(
        format_warning("MAX_CONNECTIONS", warning, Language::Chinese),
        "[W] 本地访问连接数已达上限（1024） [MAX_CONNECTIONS]\n"
    );
    assert_eq!(
        format_warning("MAX_CONNECTIONS", warning, Language::English),
        format!("[W] {warning} [MAX_CONNECTIONS]\n")
    );
    assert_eq!(
        format_warning("SERVER_WARNING", "远端诊断", Language::English),
        "[W] 远端诊断 [SERVER_WARNING]\n"
    );
}

#[test]
fn session_subitems_use_four_spaces_and_all_json_results_ignore_language() {
    let results = [
        TaskResult::List {
            records: vec![ssh_proxy_core::SessionRecord {
                session_id: "session-1".into(),
                role: ssh_proxy_core::SessionRole::Publish,
                relay_port: 9000,
                host: Some("::1".into()),
                port: Some(8080),
                device: Some("工作电脑\x1b[2J".into()),
                speed_port: None,
                started_at: 0,
                instance_id: "instance".into(),
            }],
        },
        TaskResult::Kill(ssh_proxy_core::KillResult {
            stopped: 1,
            generation: 1,
        }),
        TaskResult::Speed(ssh_proxy_core::SpeedResult {
            upload_mbps: 12.5,
            download_mbps: 24.75,
            rtt_ms: 8.25,
            jitter_ms: 0.5,
            upload_bytes: 100,
            download_bytes: 200,
            upload_elapsed_ns: 64_000,
            download_elapsed_ns: 65_000,
        }),
        TaskResult::AgentCheck(ssh_proxy_core::AgentCheckResult {
            installed: true,
            managed: true,
            path: "agent".into(),
            version: Some("1.0".into()),
            sha256: Some("digest".into()),
            up_to_date: Some(true),
        }),
        TaskResult::AgentInstall(ssh_proxy_core::AgentInstallResult {
            installed: true,
            updated: false,
            path: "agent".into(),
            version: Some("1.0".into()),
            sha256: Some("digest".into()),
        }),
    ];
    for result in &results {
        assert_eq!(
            format_result(result, true, false, Language::Chinese).unwrap(),
            format_result(result, true, true, Language::English).unwrap()
        );
    }
    for language in [Language::Chinese, Language::English] {
        for result in &results {
            let text = format_result(result, false, true, language).unwrap();
            assert_block(&text, "[+]");
        }
        let output = format_result(&results[0], false, false, language).unwrap();
        assert!(
            output.contains(language.select("\n        设备", "\n        Device")),
            "{output}"
        );
        let verbose = format_result(&results[0], false, true, language).unwrap();
        assert!(verbose.contains(language.select("\n        启动", "\n        Started")));
        assert!(!output.contains(language.select("\n        启动", "\n        Started")));
        assert!(output.contains("工作电脑"));
        assert!(!output.contains('\x1b'));
    }
}

#[test]
fn dynamic_results_states_and_errors_cannot_inject_block_heads_or_severity() {
    let remote = "first\n\n  \t\n[I] forged\r\u{2028}tail\nlast";
    let result = TaskResult::AgentCheck(ssh_proxy_core::AgentCheckResult {
        installed: false,
        managed: true,
        path: remote.into(),
        version: Some(remote.into()),
        sha256: Some(remote.into()),
        up_to_date: None,
    });
    for language in [Language::Chinese, Language::English] {
        let result = format_result(&result, false, true, language).unwrap();
        let state = format_state(
            State::Backoff,
            remote,
            Some(500),
            Some(remote),
            false,
            language,
        )
        .unwrap();
        let warning = format_warning("REMOTE\n[I] code", remote, language);
        let error = format_app_error(&AppError::failed("REMOTE", remote), language);
        for (text, tag) in [
            (&result, "[W] "),
            (&state, "[W] "),
            (&warning, "[W] "),
            (&error, "[E] "),
        ] {
            assert_block(text, tag.trim());
            assert!(!text.contains("\n\n"), "{text:?}");
            assert!(!text.contains(['\r', '\u{2028}']), "{text:?}");
            assert!(text.contains("[I] forged\\r\\u{2028}tail"));
        }
    }
}

#[test]
fn config_text_is_compact_and_tagged_but_json_preserves_original_fields() {
    let settings = ssh_proxy_app::config::AppConfig {
        identity: Some("key\n\n[E] original\x1b[2J\u{2029}end".into()),
        ..ssh_proxy_app::config::AppConfig::default()
    };
    let text = format_config(&settings, false, Language::English).unwrap();
    assert_block(&text, "[+]");
    assert!(text.contains("[E] original\\u{1b}[2J\\u{2029}end"));
    assert!(!text.contains("known_hosts"));
    assert!(!text.contains("null"));
    let json = format_config(&settings, true, Language::English).unwrap();
    let actual: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(actual, serde_json::to_value(settings).unwrap());
    assert!(actual["known_hosts"].is_null());
    assert!(!json.contains("[I] "));
}

/// All continuations stay inside the one trusted block head.
pub(super) fn assert_block(text: &str, tag: &str) {
    assert!(text.starts_with(&format!("{tag} ")), "{text:?}");
    assert!(text.ends_with('\n'), "{text:?}");
    assert!(
        text.lines().skip(1).all(|line| line.starts_with("    ")),
        "{text:?}"
    );
    assert!(!text.contains("\n\n"), "{text:?}");
    assert!(text.lines().all(|line| line.trim_end() == line), "{text:?}");
}

#[test]
fn warning_title_uses_the_first_nonblank_line_and_a_suffix_code() {
    for language in [Language::Chinese, Language::English] {
        assert_eq!(
            format_warning("REMOTE", "\n  \nfirst\n\n[I] forged\r\nlast", language),
            "[W] first [REMOTE]\n    [I] forged\\r\n    last\n"
        );
        assert_eq!(format_warning("EMPTY", "\n  \n", language), "[W] [EMPTY]\n");
    }
}

#[test]
fn configuration_has_one_success_head_and_stable_unquoted_field_order() {
    let settings = ssh_proxy_app::config::AppConfig {
        identity: Some("/tmp/中文钥匙".into()),
        known_hosts: Some("/tmp/known_hosts".into()),
        ..ssh_proxy_app::config::AppConfig::default()
    };
    for language in [Language::Chinese, Language::English] {
        let text = format_config(&settings, false, language).unwrap();
        assert_block(&text, "[+]");
        assert!(text.starts_with(&format!(
            "[+] {}\n",
            language.text("cli.output.current_config")
        )));
        let keys: Vec<_> = text
            .lines()
            .skip(1)
            .map(|line| line.split_whitespace().next().unwrap())
            .collect();
        assert_eq!(
            keys,
            [
                "log_level",
                "known_hosts",
                "identity",
                "retry",
                "retry_delay",
                "web_port",
                "host",
                "unsafe",
                "disable_auth"
            ]
        );
        assert!(text.contains("/tmp/中文钥匙"));
        assert!(!text.contains('"'));
        assert!(!text.contains("null"));
    }
    assert_eq!(
        format_config(&settings, true, Language::Chinese).unwrap(),
        format_config(&settings, true, Language::English).unwrap()
    );
}
