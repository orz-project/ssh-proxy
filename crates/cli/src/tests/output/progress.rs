use crate::{
    locale::Language,
    output::{RuntimeContext, TaskProgress, format_runtime_paths, format_state},
};
use ssh_proxy_app::config::AppConfig;
use ssh_proxy_core::{Action, AuthMode, Config, Endpoint, KillTarget, Retry, State};
use std::path::Path;

fn config() -> Config {
    let mut config = Config::default();
    config.relay.host = "::1".into();
    config.relay.port = 2222;
    config.relay.user = "alice".into();
    config
}

fn publish() -> Action {
    Action::Publish {
        target_host: "::1".into(),
        target_port: 8080,
        relay_port: 9000,
        device: "desktop".into(),
    }
}

fn connect() -> Action {
    Action::Connect {
        local_host: "127.0.0.1".into(),
        local_port: 18080,
        relay_port: 9000,
        device: "client".into(),
    }
}

#[test]
fn every_operation_has_a_short_destination_and_scope() {
    let operations = [
        (publish(), "Starting publication", "9000"),
        (connect(), "Starting connection", "9000"),
        (Action::List, "Listing sessions", ""),
        (
            Action::Kill {
                target: KillTarget::All,
            },
            "Stopping sessions",
            "All sessions for this account",
        ),
        (
            Action::Kill {
                target: KillTarget::RelayPort { relay_port: 9000 },
            },
            "Stopping sessions",
            "9000",
        ),
        (
            Action::Kill {
                target: KillTarget::Session {
                    session_id: "session-123".into(),
                },
            },
            "Stopping sessions",
            "session-123",
        ),
        (
            Action::Speed { relay_port: None },
            "Running speed test",
            "Local ↔ relay",
        ),
        (
            Action::Speed {
                relay_port: Some(9000),
            },
            "Running speed test",
            "Local ↔ publisher",
        ),
        (Action::AgentCheck, "Checking relay agent", ""),
        (Action::AgentInstallEmbedded, "Installing relay agent", ""),
        (
            Action::AgentInstallCli {
                local_path: "agent".into(),
            },
            "Installing relay agent",
            "",
        ),
    ];
    for (action, label, scope) in operations {
        let output = TaskProgress::new(&action, false, Language::English).start(&config(), None);
        assert!(output.starts_with(&format!("[I] {label}")), "{output}");
        assert!(output.contains("alice@[::1]:2222"));
        assert!(output.contains(scope));
        super::assert_block(&output, "[I]");
        assert_eq!(output.matches("[I] ").count(), 1);
        assert!(!output.contains("Authentication"));
    }
}

#[test]
fn proxy_port_scope_is_distinct_from_the_ssh_relay_port_in_both_languages() {
    for language in [Language::Chinese, Language::English] {
        let output = TaskProgress::new(&publish(), false, language).start(&config(), None);
        assert!(output.contains("alice@[::1]:2222"));
        assert!(output.contains(language.text("cli.output.proxy_port")));
        assert!(output.contains("9000"));
        assert!(!output.contains(language.select("中继端口 9000", "Relay port 9000")));
    }
}

#[test]
fn verbose_reports_effective_ssh_configuration_without_key_contents() {
    let mut config = config();
    config.jumps = vec![Endpoint {
        host: "jump.example".into(),
        user: "bob".into(),
        ..Endpoint::default()
    }];
    config.relay.auth = AuthMode::Key;
    config.relay.identities = vec!["/home/alice/.ssh/private-key".into()];
    config.relay.known_hosts = vec!["/home/alice/.ssh/hosts".into()];
    config.agent_path_explicit = true;
    config.agent_path = "./ssh-proxy-agent".into();
    config.retry = Retry::Count(3);
    config.retry_delay = "2".parse().unwrap();
    for language in [Language::Chinese, Language::English] {
        let output = TaskProgress::new(&publish(), true, language).start(&config, None);
        for text in [
            "bob@jump.example:22",
            "alice@[::1]:2222",
            "/home/alice/.ssh/private-key",
            "/home/alice/.ssh/hosts",
            "./ssh-proxy-agent",
            "2 s",
        ] {
            assert!(output.contains(text), "{output}");
        }
        assert!(output.contains(language.select("最多 3 次", "Up to 3 retries")));
        assert_eq!(output.matches("[D] ").count(), 1);
        let (start, debug) = output.split_once("[D] ").unwrap();
        super::assert_block(start, "[I]");
        super::assert_block(&format!("[D] {debug}"), "[D]");
        assert!(!output.contains("identity_pem"));
        assert!(!output.contains("-----BEGIN"));
    }
    // One-shot commands have no automatic retry policy.
    let output = TaskProgress::new(&Action::List, true, Language::English).start(&config, None);
    assert!(!output.contains("Retry"));
    config.retry = Retry::Off;
    let output = TaskProgress::new(&publish(), true, Language::English).start(&config, None);
    assert!(
        output
            .lines()
            .any(|line| line.trim_start().starts_with("Retry") && line.ends_with("Off"))
    );
    assert!(!output.contains("Auto backoff"));
}

#[test]
fn ready_shows_only_the_actual_route_once_per_connection() {
    for (action, message, address, zh, en) in [
        (
            publish(),
            "Relay publish ready",
            "127.0.0.1:9000",
            "[+] 发布已就绪\n    路由  中继 127.0.0.1:9000 → 目标 [::1]:8080\n",
            "[+] Publication ready\n    Route  Relay 127.0.0.1:9000 → Target [::1]:8080\n",
        ),
        (
            connect(),
            "Relay access ready",
            "[::1]:18080",
            "[+] 访问已就绪\n    路由  本机 [::1]:18080 → 代理端口 9000\n",
            "[+] Connection ready\n    Route  Local [::1]:18080 → Proxy port 9000\n",
        ),
    ] {
        for (language, expected) in [(Language::Chinese, zh), (Language::English, en)] {
            for verbose in [false, true] {
                let mut progress = TaskProgress::new(&action, verbose, language);
                let ready = |progress: &mut TaskProgress| {
                    progress.state(State::Ready, message, None, Some(address), false)
                };
                assert_eq!(ready(&mut progress).as_deref(), Some(expected));
                assert!(ready(&mut progress).is_none());
                let retry = progress
                    .state(State::Backoff, "connection lost", Some(500), None, false)
                    .unwrap();
                assert!(retry.contains("connection lost"));
                assert_eq!(ready(&mut progress).as_deref(), Some(expected));
            }
        }
    }
}

#[test]
fn normal_shows_long_installation_and_retry_context_but_not_handshakes() {
    let mut progress = TaskProgress::new(&publish(), false, Language::Chinese);
    for message in ["Installing relay agent", "Updating relay agent"] {
        assert!(
            progress
                .state(State::AgentNegotiating, message, None, None, false)
                .is_some()
        );
        let mut one_shot =
            TaskProgress::new(&Action::AgentInstallEmbedded, false, Language::Chinese);
        assert!(
            one_shot
                .state(State::AgentNegotiating, message, None, None, false)
                .is_some()
        );
    }
    for state in [
        State::Connecting,
        State::Resolving,
        State::VerifyingHost,
        State::Authenticating,
        State::Registering,
    ] {
        assert!(progress.state(state, "", None, None, false).is_none());
    }
    let recovering = progress
        .state(
            State::Reclaiming,
            "port is still in use",
            Some(1000),
            None,
            false,
        )
        .unwrap();
    assert!(recovering.contains("port is still in use"));
    assert!(recovering.contains("1.0 秒后重试"));
    let mut verbose = TaskProgress::new(&publish(), true, Language::Chinese);
    assert!(
        verbose
            .state(
                State::Authenticating,
                "Authenticating as alice",
                None,
                None,
                false
            )
            .unwrap()
            .contains("alice")
    );
}

#[test]
fn retained_localized_stop_reasons_are_rendered_in_the_selected_language() {
    for (retained, raw) in [
        ("任务已停止", "Task stopped"),
        ("任务已由中继控制端停止", "Stopped by relay account"),
        (
            "会话已被新连接接管",
            "Session reclaimed by newer connection",
        ),
    ] {
        for language in [Language::Chinese, Language::English] {
            let expected = format_state(State::Stopped, raw, None, None, false, language).unwrap();
            let mut direct = TaskProgress::new(&connect(), false, language);
            assert_eq!(
                direct.state(State::Stopped, retained, None, None, false),
                Some(expected.clone())
            );
            let mut fallback = TaskProgress::new(&connect(), false, language);
            assert_eq!(fallback.finish(Some(retained), false), Some(expected));
        }
    }
}

#[test]
fn completion_recovers_a_missing_stop_without_duplicate_success_or_failure() {
    for language in [Language::Chinese, Language::English] {
        let mut progress = TaskProgress::new(&connect(), false, language);
        let stopped = progress
            .finish(Some("Stopped by relay account"), false)
            .unwrap();
        assert!(stopped.contains(language.select("中继控制端", "relay account")));
        assert!(
            progress
                .finish(Some("Stopped by relay account"), false)
                .is_none()
        );
        for verbose in [false, true] {
            let mut one_shot = TaskProgress::new(&Action::List, verbose, language);
            assert!(
                one_shot
                    .state(State::Stopped, "Task stopped", None, None, true)
                    .is_none()
            );
            assert!(one_shot.finish(Some("Task stopped"), true).is_none());
            assert!(
                one_shot
                    .state(State::Failed, "diagnostic", None, None, false)
                    .is_none()
            );
            assert!(one_shot.finish(Some("Task stopped"), false).is_some());
            assert!(one_shot.finish(Some("Task stopped"), false).is_none());
        }
    }
}

#[test]
fn runtime_paths_include_log_level_and_explain_disabled_logging() {
    let path = Path::new("custom/config.json");
    for language in [Language::Chinese, Language::English] {
        let mut settings = AppConfig::default();
        let text = format_runtime_paths(path, &settings, language);
        super::assert_block(&text, "[D]");
        assert!(text.contains(&path.display().to_string()));
        assert!(text.contains(&path.with_file_name("ssh-proxy.log").display().to_string()));
        assert!(text.contains("(info)"));
        settings.log_level = ssh_proxy_app::logging::LogLevel::Off;
        let text = format_runtime_paths(path, &settings, language);
        assert!(text.contains(language.select("关闭", "Off")));
        assert!(!text.contains("ssh-proxy.log"));
    }
}

#[test]
fn empty_backoff_reason_does_not_create_empty_parentheses() {
    for language in [Language::Chinese, Language::English] {
        let output = format_state(State::Backoff, "", Some(1000), None, false, language).unwrap();
        assert!(!output.contains("()"));
        assert!(!output.contains("（）"));
        assert!(output.contains("1.0"));
    }
}

#[test]
fn verbose_start_has_exactly_one_runtime_block_including_local_context() {
    let settings = AppConfig::default();
    let path = Path::new("/tmp/中文/config.json");
    let config_path = path.display().to_string();
    let log_path = format!("{} (info)", path.with_file_name("ssh-proxy.log").display());
    for language in [Language::Chinese, Language::English] {
        let output = TaskProgress::new(&publish(), true, language).start(
            &config(),
            Some(RuntimeContext {
                config_path: path,
                settings: &settings,
                task_id: Some("task-123"),
            }),
        );
        assert_eq!(output.matches("[D] ").count(), 1, "{output}");
        assert_eq!(output.matches("[I] ").count(), 1, "{output}");
        let (_, debug) = output.split_once("[D] ").unwrap();
        assert!(debug.starts_with(language.text("cli.output.runtime_parameters")));
        for value in [config_path.as_str(), log_path.as_str(), "task-123"] {
            assert!(debug.contains(value), "missing {value:?} in {debug}");
        }
        let normal = TaskProgress::new(&publish(), false, language).start(
            &config(),
            Some(RuntimeContext {
                config_path: path,
                settings: &settings,
                task_id: Some("task-123"),
            }),
        );
        super::assert_block(&normal, "[I]");
        assert!(!normal.contains("task-123"));
        assert!(!normal.contains("config.json"));
    }
}

#[test]
fn verbose_runtime_and_ready_values_cannot_inject_new_heads_or_terminal_controls() {
    let mut configuration = config();
    configuration.relay.host = "relay\n[E] forged\r\u{202e}tail".into();
    configuration.relay.identities = vec!["key\n[+] forged\u{2028}tail".into()];
    configuration.agent_path_explicit = true;
    configuration.agent_path = "agent\x1b[2J".into();
    let settings = AppConfig::default();
    let output = TaskProgress::new(&publish(), true, Language::English).start(
        &configuration,
        Some(RuntimeContext {
            config_path: Path::new("/tmp/config\n[W] forged.json"),
            settings: &settings,
            task_id: Some("task\n[I] forged"),
        }),
    );
    assert_eq!(
        output
            .lines()
            .filter(|line| !line.starts_with("    "))
            .count(),
        2,
        "{output}"
    );
    assert!(!output.contains(['\r', '\x1b', '\u{202e}', '\u{2028}']));
    let mut progress = TaskProgress::new(&connect(), false, Language::English);
    let ready = progress
        .state(
            State::Ready,
            "Relay access ready",
            None,
            Some("local\n[E] forged\r"),
            false,
        )
        .unwrap();
    super::assert_block(&ready, "[+]");
    assert!(ready.contains("[E] forged\\r"));
}

#[test]
fn kill_uses_a_scope_row_for_each_target_kind() {
    for language in [Language::Chinese, Language::English] {
        for (target, value) in [
            (
                KillTarget::RelayPort { relay_port: 9000 },
                format!("{} 9000", language.text("cli.output.proxy_port")),
            ),
            (
                KillTarget::Session {
                    session_id: "session-123".into(),
                },
                format!("{} session-123", language.text("cli.output.session")),
            ),
            (
                KillTarget::All,
                language
                    .text("cli.output.all_sessions_for_this_account")
                    .into(),
            ),
        ] {
            let output =
                TaskProgress::new(&Action::Kill { target }, false, language).start(&config(), None);
            super::assert_block(&output, "[I]");
            assert_eq!(output.lines().count(), 3);
            let scope = output.lines().nth(2).unwrap().trim_start();
            assert!(
                scope.starts_with(language.text("cli.output.scope")),
                "{scope}"
            );
            assert!(scope.ends_with(&value), "{scope}");
        }
    }
}

#[test]
fn jump_row_uses_a_fixed_label_and_indexed_destination_value() {
    let mut configuration = config();
    configuration.jumps = vec![Endpoint {
        host: "jump.example".into(),
        user: "bob".into(),
        ..Endpoint::default()
    }];
    for language in [Language::Chinese, Language::English] {
        let output = TaskProgress::new(&publish(), true, language).start(&configuration, None);
        let line = output
            .lines()
            .find(|line| line.contains("bob@jump.example"))
            .unwrap();
        let row = line
            .trim_start()
            .strip_prefix(language.text("cli.output.jump"))
            .unwrap();
        assert!(row.starts_with("  "), "{row}");
        assert_eq!(row.trim_start(), "1  bob@jump.example:22");
        assert!(output.lines().any(|line| {
            line.trim_start()
                .starts_with(language.text("cli.output.jump_auth"))
        }));
    }
}
