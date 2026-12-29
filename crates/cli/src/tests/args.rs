use crate::{args::*, locale::Language};
use clap::{CommandFactory, FromArgMatches};
use ssh_proxy_app::{config::AppConfig, logging::LogLevel};
use ssh_proxy_core::{
    Action, AgentAsset, AgentTarget, Config, Endpoint, KillTarget, Retry, RetryDelay,
};

fn help(language: Language, arguments: &[&str]) -> String {
    let error = command_for_language(language)
        .try_get_matches_from(arguments)
        .unwrap_err();
    assert_eq!(error.kind(), clap::error::ErrorKind::DisplayHelp);
    let text = crate::output::format_clap_error(&error, language);
    assert!(!text.contains('\x1b'), "{text}");
    for tag in ["[I] ", "[D] ", "[W] ", "[E] "] {
        assert!(!text.lines().any(|line| line.starts_with(tag)), "{text}");
    }
    assert!(text.contains("\n\n"), "{text}");
    text
}

#[test]
fn help_is_localized_for_every_command_and_global_option() {
    let paths: &[&[&str]] = &[
        &["ssh-proxy"],
        &["ssh-proxy", "interactive"],
        &["ssh-proxy", "web"],
        &["ssh-proxy", "publish"],
        &["ssh-proxy", "connect"],
        &["ssh-proxy", "list"],
        &["ssh-proxy", "kill"],
        &["ssh-proxy", "speed"],
        &["ssh-proxy", "config"],
        &["ssh-proxy", "config", "show"],
        &["ssh-proxy", "agent"],
        &["ssh-proxy", "agent", "check"],
        &["ssh-proxy", "agent", "install"],
    ];
    for path in paths {
        let mut arguments = path.to_vec();
        arguments.push("--help");
        let chinese = help(Language::Chinese, &arguments);
        assert!(chinese.contains("用法："), "{path:?}\n{chinese}");
        assert!(chinese.contains("选项:"));
        assert!(chinese.contains("显示帮助"));
        assert!(!chinese.contains("Options:"));
        let english = help(Language::English, &arguments);
        assert!(english.contains("Usage:"), "{path:?}\n{english}");
        assert!(english.contains("Options:"));
        assert!(english.contains("Show help"));
        assert!(english.contains("[user@]host[:port]"));
        for text in [&chinese, &english] {
            assert!(!text.contains("--ssh-port"), "{path:?}\n{text}");
            assert!(!text.contains("--ssh-user"), "{path:?}\n{text}");
            assert!(!text.contains("--agent-path"), "{path:?}\n{text}");
            for flag in ["--relay <DEST>", "--relay-agent-path <PATH>"] {
                let line = text
                    .lines()
                    .find(|line| line.trim_start().starts_with(flag))
                    .unwrap();
                assert!(line.starts_with("    "), "{line}");
                assert!(!line.starts_with("     "), "{line}");
            }
        }
        assert!(
            !english
                .chars()
                .any(|character| ('\u{4e00}'..='\u{9fff}').contains(&character)),
            "{path:?}\n{english}"
        );
    }
}

#[test]
fn concise_password_and_retry_help_separate_authentication_from_reconnect_policy() {
    for language in [Language::Chinese, Language::English] {
        let command = command_for_language(language);
        let password_help = command
            .get_arguments()
            .find(|argument| argument.get_id().as_str() == "password")
            .unwrap()
            .get_help()
            .unwrap()
            .to_string();
        assert!(
            password_help
                .to_ascii_lowercase()
                .contains(language.select("密码", "password"))
        );
        assert!(
            !password_help.contains(language.select("重连", "reconnect")),
            "retry policy belongs in --retry: {password_help}"
        );
        let retry_help = command
            .get_arguments()
            .find(|argument| argument.get_id().as_str() == "retry")
            .unwrap()
            .get_help()
            .unwrap()
            .to_string();
        assert!(retry_help.contains("publish/connect"));
        assert!(retry_help.contains(language.select("on 无限", "on forever")));
        assert!(retry_help.contains("off/0"));
        for subcommand in ["publish", "connect"] {
            let rendered = help(language, &["ssh-proxy", subcommand, "--help"]);
            assert!(rendered.contains("--password"));
            assert!(rendered.contains("--retry"));
        }
    }
}

#[test]
fn localized_examples_parse_and_commands_never_add_help_subcommands() {
    for language in [Language::Chinese, Language::English] {
        let mut root = command_for_language(language);
        root.build();
        let mut commands = vec![&root];
        while let Some(command) = commands.pop() {
            assert!(
                command
                    .get_subcommands()
                    .all(|nested| nested.get_name() != "help")
            );
            commands.extend(command.get_subcommands());
            if let Some(after_help) = command.get_after_help() {
                for example in after_help
                    .to_string()
                    .lines()
                    .map(str::trim)
                    .filter(|line| line.starts_with("ssh-proxy "))
                {
                    let arguments = match crate::console::input::parse(example) {
                        Ok(Some(crate::console::input::Input::Arguments(arguments))) => arguments,
                        other => panic!("unexpected example input: {example}: {other:?}"),
                    };
                    command_for_language(language)
                        .try_get_matches_from(
                            std::iter::once("ssh-proxy")
                                .chain(arguments.iter().map(String::as_str)),
                        )
                        .unwrap_or_else(|error| panic!("{example}\n{error}"));
                }
            }
        }
        let version = command_for_language(language)
            .try_get_matches_from(["ssh-proxy", "--version"])
            .unwrap_err();
        assert_eq!(version.kind(), clap::error::ErrorKind::DisplayVersion);
    }
}

#[test]
fn localized_after_help_keeps_examples_and_explanation_counts_in_sync() {
    fn contents(command: &clap::Command) -> (Vec<String>, usize) {
        let Some(after_help) = command.get_after_help() else {
            return (Vec::new(), 0);
        };
        let text = after_help.to_string();
        let examples = text
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with("ssh-proxy "))
            .map(str::to_owned)
            .collect();
        let explanations = text
            .lines()
            .filter(|line| {
                line.starts_with("    ")
                    && !line.trim().is_empty()
                    && !line.trim_start().starts_with("ssh-proxy ")
            })
            .count();
        (examples, explanations)
    }

    fn compare(chinese: &clap::Command, english: &clap::Command, path: &str) {
        assert_eq!(chinese.get_name(), english.get_name(), "{path}");
        assert_eq!(
            chinese.get_after_help().is_some(),
            english.get_after_help().is_some(),
            "{path}: after_help presence differs"
        );
        assert_eq!(contents(chinese), contents(english), "{path}");
        let chinese_commands: Vec<_> = chinese.get_subcommands().collect();
        let english_commands: Vec<_> = english.get_subcommands().collect();
        assert_eq!(chinese_commands.len(), english_commands.len(), "{path}");
        for (chinese, english) in chinese_commands.into_iter().zip(english_commands) {
            compare(chinese, english, &format!("{path} {}", chinese.get_name()));
        }
    }

    let mut chinese = command_for_language(Language::Chinese);
    let mut english = command_for_language(Language::English);
    chinese.build();
    english.build();
    compare(&chinese, &english, "ssh-proxy");
}

#[test]
fn localized_agent_install_examples_use_valid_local_and_remote_path_combinations() {
    // Configuration validation only needs an embedded asset to be present.
    static ASSETS: [AgentAsset; 1] = [AgentAsset {
        target: AgentTarget::LinuxX64,
        xz: &[],
        size: 0,
        sha256: [0; 32],
    }];

    for language in [Language::Chinese, Language::English] {
        let command = command_for_language(language);
        let install = command
            .find_subcommand("agent")
            .unwrap()
            .find_subcommand("install")
            .unwrap();
        let after_help = install.get_after_help().unwrap().to_string();
        let examples: Vec<_> = after_help
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with("ssh-proxy "))
            .collect();
        assert_eq!(examples.len(), 2, "{after_help}");
        let mut embedded_examples = 0;
        let mut local_examples = 0;
        for example in examples {
            let matches = command_for_language(language)
                .try_get_matches_from(example.split_whitespace())
                .unwrap_or_else(|error| panic!("{example}\n{error}"));
            let cli = Cli::from_arg_matches(&matches).unwrap();
            let Some(Command::Agent {
                command: AgentCommand::Install { path },
            }) = cli.command
            else {
                panic!("not an agent install example: {example}");
            };
            let config = Config {
                relay: Endpoint {
                    host: cli.common.relay.unwrap(),
                    user: "test".into(),
                    known_hosts: vec!["known_hosts".into()],
                    ..Endpoint::default()
                },
                agent_path_explicit: cli.common.agent_path.is_some(),
                agent_path: cli
                    .common
                    .agent_path
                    .clone()
                    .unwrap_or_else(|| "ssh-proxy-agent".into()),
                agent_assets: &ASSETS,
                ..Config::default()
            };
            let action = if let Some(local_path) = path {
                local_examples += 1;
                assert_eq!(
                    local_path,
                    std::path::Path::new("./build/ssh-proxy-agent"),
                    "{example}"
                );
                assert_eq!(
                    cli.common.agent_path.as_deref(),
                    Some("./ssh-proxy-agent"),
                    "{example}"
                );
                Action::AgentInstallCli { local_path }
            } else {
                embedded_examples += 1;
                assert!(
                    cli.common.agent_path.is_none(),
                    "embedded installation cannot specify --relay-agent-path: {example}"
                );
                Action::AgentInstallEmbedded
            };
            ssh_proxy_core::validate(&config, &action)
                .unwrap_or_else(|error| panic!("{example}\n{error}"));
        }
        assert_eq!(embedded_examples, 1, "{after_help}");
        assert_eq!(local_examples, 1, "{after_help}");
    }
}

#[test]
fn positional_help_and_command_names_are_localized_without_changing_flags() {
    let chinese = help(
        Language::Chinese,
        &["ssh-proxy", "agent", "install", "--help"],
    );
    let english = help(
        Language::English,
        &["ssh-proxy", "agent", "install", "--help"],
    );
    assert!(chinese.contains("参数:"));
    assert!(english.contains("Arguments:"));
    for text in [chinese, english] {
        assert!(text.contains("AGENT_FILE"));
        assert!(text.contains("--relay-agent-path"));
    }
    let chinese = help(Language::Chinese, &["ssh-proxy", "--help"]);
    let english = help(Language::English, &["ssh-proxy", "--help"]);
    assert!(chinese.contains("命令:"));
    assert!(english.contains("Commands:"));
    assert!(chinese.contains("显示版本"));
    assert!(english.contains("Show version"));
}

#[test]
fn log_level_validation_uses_the_selected_language() {
    for language in [Language::Chinese, Language::English] {
        let error = command_for_language(language)
            .try_get_matches_from(["ssh-proxy", "list", "--log-level", "invalid"])
            .unwrap_err();
        assert_eq!(error.kind(), clap::error::ErrorKind::ValueValidation);
        assert!(
            error
                .to_string()
                .contains(language.select("日志等级必须为", "log level must be",))
        );
        for level in ["info", "debug", "error", "warn", "off"] {
            let matches = command_for_language(language)
                .try_get_matches_from(["ssh-proxy", "list", "--log-level", level])
                .unwrap();
            let cli = Cli::from_arg_matches(&matches).unwrap();
            assert_eq!(
                cli.common.log_level.unwrap(),
                level.parse::<LogLevel>().unwrap()
            );
        }
    }
}

#[test]
fn unsafe_web_validation_is_localized_and_keeps_usage_exit_code() {
    for language in [Language::Chinese, Language::English] {
        let command = Command::Web {
            port: None,
            host: Some("0.0.0.0".into()),
            unsafe_mode: false,
            disable_auth: false,
        };
        let error = command
            .apply_web_options_for_language(&mut AppConfig::default(), language)
            .unwrap_err();
        assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
        assert_eq!(error.exit_code(), 2);
        assert!(error.to_string().contains(language.select(
            "--host 和 --disable-auth 需要启用 unsafe",
            "--host and --disable-auth require unsafe mode",
        )));
    }
}

#[test]
fn retry_validation_uses_the_selected_language_and_keeps_types_and_semantics() {
    for language in [Language::Chinese, Language::English] {
        for (flag, invalid, expected) in [
            (
                "--retry",
                "invalid",
                language.select("retry 必须为", "retry must be"),
            ),
            (
                "--retry-delay",
                "0",
                language.select("retry-delay 必须为", "retry-delay must be"),
            ),
        ] {
            let error = command_for_language(language)
                .try_get_matches_from(["ssh-proxy", "list", flag, invalid])
                .unwrap_err();
            assert_eq!(error.kind(), clap::error::ErrorKind::ValueValidation);
            assert!(error.to_string().contains(expected));
        }
        for value in ["off", "on", "0", "3", "4294967295"] {
            let matches = command_for_language(language)
                .try_get_matches_from(["ssh-proxy", "list", "--retry", value])
                .unwrap();
            let cli = Cli::from_arg_matches(&matches).unwrap();
            assert_eq!(cli.common.retry.unwrap(), value.parse::<Retry>().unwrap());
        }
        for value in ["auto", "1", "3", "4294967295"] {
            let matches = command_for_language(language)
                .try_get_matches_from(["ssh-proxy", "list", "--retry-delay", value])
                .unwrap();
            let cli = Cli::from_arg_matches(&matches).unwrap();
            assert_eq!(
                cli.common.retry_delay.unwrap(),
                value.parse::<RetryDelay>().unwrap()
            );
        }
    }
}

#[test]
fn root_help_keeps_only_exit_codes() {
    for language in [Language::Chinese, Language::English] {
        let command = command_for_language(language);
        let notes = command.get_after_help().unwrap().to_string();
        let examples: Vec<_> = notes
            .lines()
            .filter(|line| line.starts_with("    ssh-proxy "))
            .collect();
        assert!(examples.is_empty(), "{notes}");
        for expected in [
            language.select("退出码", "Exit codes"),
            language.select("0 成功", "0 success"),
            language.select("1 操作失败", "1 operation failed"),
            language.select("2 参数错误", "2 invalid arguments"),
            "130",
            "143",
        ] {
            assert!(notes.contains(expected), "{notes}");
        }
        assert!(!notes.contains(language.select("两种写法等效", "equivalent forms")));
    }
}

#[test]
fn help_describes_output_modes_without_conflating_verbose_with_logging() {
    for language in [Language::Chinese, Language::English] {
        let command = command_for_language(language);
        for (argument, expected) in [
            ("json", "JSON Lines"),
            (
                "verbose",
                language.select(
                    "连接配置、全部阶段和详细结果",
                    "connection config, all stages and detailed results",
                ),
            ),
            ("log_level", "debug/info/warn/error/off"),
        ] {
            let text = command
                .get_arguments()
                .find(|arg| arg.get_id().as_str() == argument)
                .unwrap()
                .get_help()
                .unwrap()
                .to_string();
            assert!(text.contains(expected), "{argument}: {text}");
        }
        let text = help(language, &["ssh-proxy", "config", "show", "--help"]);
        assert!(text.contains("ssh-proxy config show --json"), "{text}");
        assert!(
            text.contains(language.select("生效配置", "effective configuration")),
            "{text}"
        );
    }
}

#[test]
fn command_help_keeps_installation_scope_and_listener_safety_guidance() {
    for language in [Language::Chinese, Language::English] {
        for (arguments, expected) in [
            (
                &["ssh-proxy", "publish", "--help"][..],
                language.select("首次安装托管代理需确认", "consent"),
            ),
            (&["ssh-proxy", "publish", "--help"][..], "SHA-256"),
            (&["ssh-proxy", "connect", "--help"][..], "--proxy-port"),
            (
                &["ssh-proxy", "web", "--help"][..],
                language.select(
                    "--host/--disable-auth 需 --unsafe 或配置 unsafe=true",
                    "--host/--disable-auth require --unsafe or config unsafe=true",
                ),
            ),
            (
                &["ssh-proxy", "kill", "--help"][..],
                language.select("必须且只能选一个", "Choose exactly one scope"),
            ),
            (
                &["ssh-proxy", "agent", "install", "--help"][..],
                "~/.ssh-proxy/bin",
            ),
        ] {
            let text = help(language, arguments);
            assert!(text.contains(expected), "{arguments:?}\n{text}");
        }
    }
}

#[test]
fn log_level_help_uses_a_short_placeholder_and_lists_all_levels() {
    for language in [Language::Chinese, Language::English] {
        let text = help(language, &["ssh-proxy", "--help"]);
        assert!(text.contains("--log-level <LEVEL>"), "{text}");
        assert!(text.contains("debug/info/warn/error/off"), "{text}");
        assert!(!text.contains("<debug|info|warn|error|off>"), "{text}");
    }
}

#[test]
fn publish_and_connect_parse_the_same_local_endpoint_syntax() {
    for language in [Language::Chinese, Language::English] {
        for command in ["publish", "connect"] {
            let parse = |local: &str| {
                command_for_language(language).try_get_matches_from([
                    "ssh-proxy",
                    command,
                    "--local",
                    local,
                    "--proxy-port",
                    "9000",
                ])
            };
            for (value, host, port) in [
                ("8080", "127.0.0.1", 8080),
                ("service.example:1", "service.example", 1),
                ("192.0.2.1:65535", "192.0.2.1", 65535),
                ("[::1]:18080", "::1", 18080),
                ("[fe80::1%lo]:8080", "fe80::1%lo", 8080),
                ("[fe80::1%3]:8080", "fe80::1%3", 8080),
            ] {
                let matches =
                    parse(value).unwrap_or_else(|error| panic!("{command} {value}: {error}"));
                let cli = Cli::from_arg_matches(&matches).unwrap();
                let local = match cli.command.unwrap() {
                    Command::Publish { local, .. } | Command::Connect { local, .. } => local,
                    _ => panic!("expected {command}"),
                };
                assert_eq!(local.host, host);
                assert_eq!(local.port, port);
            }
            for value in [
                "0",
                "65536",
                "host",
                "host:",
                ":80",
                "host:0",
                "host:65536",
                "host:port",
                "::1:8080",
                "[::1]",
                "[::1:8080",
                "[invalid]:80",
                "[fe80::1%]:8080",
                "[fe80::1%lo%extra]:8080",
                "[fe80::1%lo name]:8080",
                "[fe80::1%lo]]:8080",
                "[fe80::1%lo/name]:8080",
            ] {
                let error = parse(value).unwrap_err();
                assert_eq!(
                    error.kind(),
                    clap::error::ErrorKind::ValueValidation,
                    "{command} {value}"
                );
                assert!(
                    error.to_string().contains(language.text("cli.parse.local")),
                    "{error}"
                );
            }
        }
    }
}

#[test]
fn relay_destination_and_proxy_port_coexist_before_and_after_subcommands() {
    let options = [
        "--relay",
        "alice@office:2222",
        "--relay-agent-path",
        "./custom-agent",
    ];
    let commands: &[&[&str]] = &[
        &["publish", "--local", "8080", "--proxy-port", "9000"],
        &["connect", "--local", "18080", "--proxy-port", "9000"],
        &["kill", "--proxy-port", "9000"],
        &["speed", "--proxy-port", "9000"],
    ];
    for language in [Language::Chinese, Language::English] {
        for command in commands {
            for options_first in [true, false] {
                let mut arguments = vec!["ssh-proxy"];
                if options_first {
                    arguments.extend(options);
                    arguments.extend_from_slice(command);
                } else {
                    arguments.extend_from_slice(command);
                    arguments.extend(options);
                }
                let matches = command_for_language(language)
                    .try_get_matches_from(&arguments)
                    .unwrap_or_else(|error| panic!("{arguments:?}\n{error}"));
                let cli = Cli::from_arg_matches(&matches).unwrap();
                assert_eq!(cli.common.relay.as_deref(), Some("alice@office:2222"));
                assert_eq!(cli.common.agent_path.as_deref(), Some("./custom-agent"));
                match cli.command.unwrap() {
                    Command::Publish { relay_port, .. } | Command::Connect { relay_port, .. } => {
                        assert_eq!(relay_port, 9000);
                    }
                    Command::Speed { relay_port } => assert_eq!(relay_port, Some(9000)),
                    Command::Kill { target } => {
                        let target = target.into_target();
                        assert_eq!(target, KillTarget::RelayPort { relay_port: 9000 });
                        let payload = serde_json::to_value(&target).unwrap();
                        assert_eq!(payload["relay_port"], 9000);
                        assert!(payload.get("proxy_port").is_none());
                    }
                    _ => panic!("unexpected command: {arguments:?}"),
                }
            }
        }
    }
}

#[test]
fn relay_destination_port_never_sets_the_proxy_port_or_kill_scope() {
    for language in [Language::Chinese, Language::English] {
        for command in ["list", "speed"] {
            let matches = command_for_language(language)
                .try_get_matches_from(["ssh-proxy", command, "--relay", "office:9000"])
                .unwrap();
            let cli = Cli::from_arg_matches(&matches).unwrap();
            assert_eq!(cli.common.relay.as_deref(), Some("office:9000"));
            if let Some(Command::Speed { relay_port }) = cli.command {
                assert_eq!(relay_port, None);
            }
        }
        for command in [
            &["publish", "--local", "8080"][..],
            &["connect", "--local", "18080"][..],
            &["kill"][..],
        ] {
            let arguments: Vec<_> = ["ssh-proxy"]
                .into_iter()
                .chain(command.iter().copied())
                .chain(["--relay", "office:9000"])
                .collect();
            let error = command_for_language(language)
                .try_get_matches_from(arguments)
                .unwrap_err();
            assert_eq!(
                error.kind(),
                clap::error::ErrorKind::MissingRequiredArgument
            );
            assert!(error.to_string().contains("--proxy-port"), "{error}");
        }
    }
}

#[test]
fn legacy_login_flags_and_out_of_range_proxy_ports_are_rejected() {
    for language in [Language::Chinese, Language::English] {
        for (flag, value) in [
            ("--ssh-port", "2222"),
            ("--ssh-user", "alice"),
            ("--agent-path", "./ssh-proxy-agent"),
        ] {
            let error = command_for_language(language)
                .try_get_matches_from(["ssh-proxy", "list", flag, value])
                .unwrap_err();
            assert_eq!(error.kind(), clap::error::ErrorKind::UnknownArgument);
        }
        for value in ["0", "65536"] {
            let error = command_for_language(language)
                .try_get_matches_from([
                    "ssh-proxy",
                    "publish",
                    "--local",
                    "8080",
                    "--proxy-port",
                    value,
                ])
                .unwrap_err();
            assert_eq!(error.kind(), clap::error::ErrorKind::ValueValidation);
        }
        let error = command_for_language(language)
            .try_get_matches_from(["ssh-proxy", "list", "--proxy-port", "9000"])
            .unwrap_err();
        assert_eq!(error.kind(), clap::error::ErrorKind::UnknownArgument);
    }
}

#[test]
fn forwarding_options_use_four_spaces_in_both_languages() {
    for language in [Language::Chinese, Language::English] {
        for command in ["publish", "connect", "kill", "speed"] {
            let text = help(language, &["ssh-proxy", command, "--help"]);
            let flags = match command {
                "publish" | "connect" => &["--local <[HOST:]PORT>", "--proxy-port <PORT>"][..],
                _ => &["--proxy-port <PORT>"][..],
            };
            for &flag in flags {
                let line = text
                    .lines()
                    .find(|line| line.trim_start().starts_with(flag))
                    .unwrap_or_else(|| panic!("missing {flag}: {text}"));
                assert!(line.starts_with("    "), "{line}");
                assert!(!line.starts_with("     "), "{line}");
            }
        }
    }
}

#[test]
fn derive_metadata_is_language_neutral_and_all_help_comes_from_the_catalog() {
    let command = Cli::command();
    let mut commands = vec![&command];
    while let Some(command) = commands.pop() {
        assert!(command.get_about().is_none(), "{}", command.get_name());
        assert!(command.get_after_help().is_none(), "{}", command.get_name());
        for argument in command.get_arguments() {
            assert!(argument.get_help().is_none(), "{}", argument.get_id());
        }
        commands.extend(command.get_subcommands());
    }

    for language in [Language::English, Language::Chinese, Language::English] {
        let mut command = command_for_language(language);
        command.build();
        let mut commands = vec![&command];
        while let Some(command) = commands.pop() {
            let name = command.get_name();
            assert_eq!(
                command.get_about().unwrap().to_string(),
                language.text(&format!("cli.help.commands.{name}.about")),
            );
            assert_eq!(
                command.get_after_help().unwrap().to_string(),
                language.text(&format!("cli.help.commands.{name}.after")),
            );
            for argument in command.get_arguments() {
                let key = match argument.get_id().as_str() {
                    "help" => "cli.help.show_help".to_owned(),
                    "version" => "cli.help.show_version".to_owned(),
                    id @ ("relay_port" | "local") => format!("cli.help.arguments.{name}_{id}"),
                    id => format!("cli.help.arguments.{id}"),
                };
                assert_eq!(
                    argument.get_help().unwrap().to_string(),
                    language.text(&key),
                    "{name}: {}",
                    argument.get_id(),
                );
            }
            commands.extend(command.get_subcommands());
        }
    }
}
