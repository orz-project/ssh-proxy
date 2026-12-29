//! Exercise locale selection in fresh processes without changing the test environment.

use std::{
    io::{BufRead, BufReader},
    path::PathBuf,
    process::{Command, Output, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};

fn command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ssh-proxy"));
    for name in [
        "SSH_PROXY_LANG",
        "LC_ALL",
        "LC_MESSAGES",
        "LANG",
        "LANGUAGE",
    ] {
        command.env_remove(name);
    }
    command
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap()
}

fn contains_chinese(value: &str) -> bool {
    value
        .chars()
        .any(|character| matches!(character, '\u{3400}'..='\u{9fff}'))
}

fn assert_plain_help(help: &str) {
    assert!(!help.contains('\x1b'), "{help}");
    for tag in ["[I] ", "[+] ", "[D] ", "[W] ", "[E] ", "[?] "] {
        assert!(!help.lines().any(|line| line.starts_with(tag)), "{help}");
    }
    assert!(help.contains("\n\n"), "{help}");
}

fn assert_terminal_blocks(output: &str) {
    assert!(!output.contains('\x1b'), "{output}");
    let mut have_head = false;
    for line in output.lines() {
        assert!(!line.trim().is_empty(), "{output}");
        if ["[I] ", "[+] ", "[D] ", "[W] ", "[E] ", "[?] "]
            .iter()
            .any(|tag| line.starts_with(tag))
        {
            have_head = true;
        } else {
            assert!(have_head && line.starts_with("    "), "{output}");
        }
    }
}

struct ConfigPath(PathBuf);

impl ConfigPath {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let directory = std::env::temp_dir().join(format!(
            "ssh-proxy-cli-locale-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&directory).unwrap();
        Self(directory.join("config.json"))
    }

    fn run(&self, language: &str, args: &[&str]) -> Output {
        command()
            .env("SSH_PROXY_LANG", language)
            .arg("--config")
            .arg(&self.0)
            .args(args)
            .output()
            .unwrap()
    }
}

impl Drop for ConfigPath {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.0.parent().unwrap());
    }
}

#[test]
fn explicit_language_localizes_root_and_nested_help() {
    for args in [
        vec!["--help"],
        vec!["-h"],
        vec!["publish", "--help"],
        vec!["publish", "-h"],
        vec!["connect", "--help"],
        vec!["agent", "install", "--help"],
    ] {
        let english = command()
            .env("SSH_PROXY_LANG", "en")
            .env("LC_ALL", "zh_CN.UTF-8")
            .args(&args)
            .output()
            .unwrap();
        assert!(english.status.success());
        assert!(english.stderr.is_empty());
        let help = text(&english.stdout);
        assert!(help.contains("Usage:"), "{help}");
        assert!(help.contains("[user@]host[:port]"), "{help}");
        assert!(!help.contains("--ssh-port"), "{help}");
        assert!(!help.contains("--ssh-user"), "{help}");
        assert!(!help.contains("--agent-path"), "{help}");
        assert!(!contains_chinese(help), "{help}");

        let chinese = command()
            .env("SSH_PROXY_LANG", "zh")
            .env("LC_ALL", "C")
            .args(&args)
            .output()
            .unwrap();
        assert!(chinese.status.success());
        assert!(chinese.stderr.is_empty());
        let help = text(&chinese.stdout);
        assert!(help.contains("用法："), "{help}");
        assert!(help.contains("显示帮助"), "{help}");
        for output in [&english, &chinese] {
            let help = text(&output.stdout);
            assert_plain_help(help);
            let mut flags = vec!["--relay <DEST>", "--relay-agent-path <PATH>"];
            if matches!(args[0], "publish" | "connect") {
                flags.extend(["--local <[HOST:]PORT>", "--proxy-port <PORT>"]);
                assert!(help.contains("127.0.0.1"), "{help}");
            }
            for flag in flags {
                let line = help
                    .lines()
                    .find(|line| line.trim_start().starts_with(flag))
                    .unwrap_or_else(|| panic!("missing {flag}: {help}"));
                assert!(line.starts_with("    "), "{line}");
                assert!(!line.starts_with("     "), "{line}");
            }
        }
    }
}

#[test]
fn missing_agent_subcommand_prints_untagged_help_to_stderr_with_usage_exit_code() {
    for (language, heading) in [("en", "Usage:"), ("zh", "用法：")] {
        let output = command()
            .env("SSH_PROXY_LANG", language)
            .arg("agent")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        let help = text(&output.stderr);
        assert!(help.contains(heading), "{help}");
        assert_plain_help(help);
    }
}

#[test]
fn version_remains_tagged_and_language_independent() {
    for language in ["en", "zh"] {
        let output = command()
            .env("SSH_PROXY_LANG", language)
            .arg("--version")
            .output()
            .unwrap();
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        assert_eq!(
            text(&output.stdout),
            format!("[I] ssh-proxy {}\n", env!("CARGO_PKG_VERSION"))
        );
        assert!(!text(&output.stdout).contains('\x1b'));
    }
}

#[test]
fn environment_locale_precedence_is_applied_before_argument_parsing() {
    let chinese = command()
        .env("LC_MESSAGES", "zh_TW.UTF-8")
        .env("LANG", "en_US.UTF-8")
        .arg("--help")
        .output()
        .unwrap();
    assert!(chinese.status.success());
    let help = text(&chinese.stdout);
    assert!(help.contains("用法："));
    assert_plain_help(help);

    let english = command()
        .env("SSH_PROXY_LANG", "auto")
        .env("LC_ALL", "C")
        .env("LC_MESSAGES", "zh_CN.UTF-8")
        .arg("--help")
        .output()
        .unwrap();
    assert!(english.status.success());
    let help = text(&english.stdout);
    assert!(!contains_chinese(help));
    assert_plain_help(help);
}

#[test]
fn legacy_ssh_login_and_agent_path_flags_are_usage_errors_in_both_languages() {
    let config = ConfigPath::new();
    for language in ["en", "zh"] {
        for (flag, value) in [
            ("--ssh-port", "2222"),
            ("--ssh-user", "alice"),
            ("--agent-path", "./ssh-proxy-agent"),
        ] {
            let output = config.run(language, &["agent", "check", flag, value]);
            assert_eq!(output.status.code(), Some(2));
            assert!(output.stdout.is_empty());
            assert!(text(&output.stderr).starts_with("[E] "));
            assert_terminal_blocks(text(&output.stderr));
            assert!(!text(&output.stderr).contains("--help"));
            assert!(!text(&output.stderr).contains("Hint"));
            assert!(!text(&output.stderr).contains('\x1b'));
            assert!(
                text(&output.stderr).contains(flag),
                "{}",
                text(&output.stderr)
            );
        }
    }
}

#[test]
fn config_output_uses_localized_block_heads_and_identical_compact_kv_rows() {
    let config = ConfigPath::new();
    let english = config.run("en", &["config", "show"]);
    let chinese = config.run("zh", &["config", "show"]);
    assert!(english.status.success());
    assert!(chinese.status.success());
    assert!(!contains_chinese(
        &text(&english.stderr).replace(config.0.to_str().unwrap(), "")
    ));
    assert!(text(&chinese.stderr).contains("配置文件"));
    assert!(text(&english.stderr).contains(config.0.to_str().unwrap()));
    assert_eq!(
        text(&english.stdout).lines().skip(1).collect::<Vec<_>>(),
        text(&chinese.stdout).lines().skip(1).collect::<Vec<_>>()
    );
    let settings = text(&english.stdout);
    assert!(
        settings.starts_with("[+] Effective configuration\n"),
        "{settings}"
    );
    assert!(text(&chinese.stdout).starts_with("[+] 当前配置\n"));
    for output in [&english, &chinese] {
        assert_terminal_blocks(text(&output.stdout));
        assert_terminal_blocks(text(&output.stderr));
    }
    assert!(
        settings
            .lines()
            .skip(1)
            .all(|line| line.starts_with("    ")),
        "{settings}"
    );
    assert!(settings.contains("log_level"));
    assert!(settings.contains("web_port"));
    assert!(!settings.contains("null"));

    let json_english = config.run("en", &["config", "show", "--json"]);
    let json_chinese = config.run("zh", &["config", "show", "--json"]);
    assert!(json_english.status.success());
    assert!(json_chinese.status.success());
    assert!(json_english.stderr.is_empty());
    assert!(json_chinese.stderr.is_empty());
    assert_eq!(json_english.stdout, json_chinese.stdout);
    serde_json::from_slice::<serde_json::Value>(&json_english.stdout).unwrap();
}

#[test]
fn missing_relay_localizes_terminal_errors_but_not_json_errors() {
    let config = ConfigPath::new();
    let english = config.run("en", &["list"]);
    let chinese = config.run("zh", &["list"]);
    for output in [&english, &chinese] {
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert!(text(&output.stderr).contains("MISSING_RELAY"));
        assert!(text(&output.stderr).contains("--relay"));
    }
    assert!(!contains_chinese(text(&english.stderr)));
    assert!(contains_chinese(text(&chinese.stderr)));

    let json_english = config.run("en", &["list", "--json"]);
    let json_chinese = config.run("zh", &["list", "--json"]);
    for output in [&json_english, &json_chinese] {
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stderr.is_empty());
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["type"], "error");
        assert_eq!(value["code"], "MISSING_RELAY");
        assert_eq!(value["exit_code"], 2);
    }
    assert_eq!(json_english.stdout, json_chinese.stdout);
}

#[test]
fn verbose_config_preserves_compact_stdout_and_keeps_explanations_on_stderr() {
    let config = ConfigPath::new();
    for language in ["en", "zh"] {
        let normal = config.run(language, &["config", "show"]);
        let verbose = config.run(language, &["config", "show", "--verbose"]);
        assert!(verbose.status.success());
        assert_eq!(verbose.stdout, normal.stdout);
        assert!(text(&verbose.stderr).contains(if language == "zh" {
            "不会写回文件"
        } else {
            "no file is changed"
        }));
        let json = config.run(language, &["config", "show", "--json", "--verbose"]);
        assert!(json.status.success());
        let plain_json = config.run(language, &["config", "show", "--json"]);
        assert_eq!(json.stdout, plain_json.stdout);
        serde_json::from_slice::<serde_json::Value>(&json.stdout).unwrap();
        assert!(json.stderr.is_empty());
    }
}

#[test]
fn task_context_and_verbose_diagnostics_never_pollute_json_or_result_stdout() {
    let config = ConfigPath::new();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let relay = format!("cli-test@{}", listener.local_addr().unwrap());
    drop(listener);
    let args = [
        "speed",
        "--relay",
        &relay,
        "--proxy-port",
        "9000",
        "--relay-agent-path",
        "./ssh-proxy-agent",
        "--log-level",
        "off",
    ];
    for language in ["en", "zh"] {
        let normal = config.run(language, &args);
        let verbose_args: Vec<_> = args.iter().copied().chain(["--verbose"]).collect();
        let verbose = config.run(language, &verbose_args);
        for output in [&normal, &verbose] {
            assert_eq!(output.status.code(), Some(1));
            assert!(output.stdout.is_empty());
            let diagnostic = text(&output.stderr);
            assert!(diagnostic.contains(&relay), "{diagnostic}");
            assert!(diagnostic.contains("9000"), "{diagnostic}");
            assert!(diagnostic.contains("IO_ERROR"), "{diagnostic}");
        }
        assert!(text(&verbose.stderr).contains(if language == "zh" {
            "配置文件"
        } else {
            "Config file"
        }));
        assert_eq!(
            text(&verbose.stderr)
                .matches(if language == "zh" {
                    "[D] 运行参数"
                } else {
                    "[D] Runtime parameters"
                })
                .count(),
            1
        );
        assert_terminal_blocks(text(&verbose.stderr));
        assert!(text(&verbose.stderr).contains(if language == "zh" {
            "认证方式"
        } else {
            "Authentication"
        }));
        assert!(text(&verbose.stderr).contains("./ssh-proxy-agent"));
        assert!(!text(&normal.stderr).contains("known_hosts"));
        let json_args: Vec<_> = verbose_args.into_iter().chain(["--json"]).collect();
        let json = config.run(language, &json_args);
        assert_eq!(json.status.code(), Some(1));
        assert!(json.stderr.is_empty());
        let events: Vec<serde_json::Value> = text(&json.stdout)
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert!(
            events
                .iter()
                .any(|event| event["type"] == "error" && event["code"] == "IO_ERROR")
        );
        assert!(
            events
                .iter()
                .all(|event| matches!(event["type"].as_str(), Some("state" | "error")))
        );
    }
}

#[test]
fn no_arguments_prints_help_in_the_selected_language() {
    for (language, heading) in [("en", "Usage:"), ("zh", "用法：")] {
        let output = command().env("SSH_PROXY_LANG", language).output().unwrap();
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        let help = text(&output.stdout);
        assert!(help.contains(heading), "{help}");
        assert_plain_help(help);
        for flag in ["--relay <DEST>", "--relay-agent-path <PATH>"] {
            let relay = help
                .lines()
                .find(|line| line.trim_start().starts_with(flag))
                .unwrap();
            assert!(relay.starts_with("    --relay"), "{relay}");
            assert!(!relay.starts_with("     "), "{relay}");
        }
        if language == "en" {
            assert!(!contains_chinese(help), "{help}");
        }
    }
}

#[test]
fn english_configuration_and_ssh_validation_errors_do_not_mix_languages() {
    let config = ConfigPath::new();
    for relay in ["relay.example:0", "[2001:db8::1"] {
        let english = config.run("en", &["list", "--relay", relay]);
        let chinese = config.run("zh", &["list", "--relay", relay]);
        for output in [&english, &chinese] {
            assert_eq!(output.status.code(), Some(2));
            assert!(output.stdout.is_empty());
            assert!(text(&output.stderr).contains("INVALID_CONFIG"));
        }
        let diagnostic = text(&english.stderr);
        assert!(!contains_chinese(diagnostic), "{diagnostic}");
        assert!(contains_chinese(text(&chinese.stderr)));
    }

    std::fs::write(&config.0, b"[]").unwrap();
    let english = config.run("en", &["config", "show"]);
    let chinese = config.run("zh", &["config", "show"]);
    for output in [&english, &chinese] {
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert!(text(&output.stderr).contains("CONFIG_ERROR"));
    }
    let diagnostic = text(&english.stderr).replace(config.0.to_str().unwrap(), "");
    assert!(!contains_chinese(&diagnostic), "{diagnostic}");
    assert!(contains_chinese(text(&chinese.stderr)));
}

#[test]
fn web_startup_localizes_blocks_without_changing_json_or_browser_urls() {
    for language in ["en", "zh"] {
        for (host, json_output) in [("127.0.0.1", false), ("0.0.0.0", false), ("0.0.0.0", true)] {
            let config = ConfigPath::new();
            let mut command = command();
            command
                .env("SSH_PROXY_LANG", language)
                .arg("--config")
                .arg(&config.0)
                .args(["web", "--port", "0", "--host", host, "--unsafe"])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            if json_output {
                command.arg("--json");
            }
            let mut child = command.spawn().unwrap();
            let stdout = child.stdout.take().unwrap();
            let expected_lines = if json_output {
                1
            } else if host == "0.0.0.0" {
                3
            } else {
                2
            };
            let (sender, receiver) = mpsc::sync_channel(1);
            let reader = std::thread::spawn(move || {
                let mut startup = String::new();
                let mut reader = BufReader::new(stdout);
                let result = (|| {
                    for _ in 0..expected_lines {
                        if reader.read_line(&mut startup)? == 0 {
                            break;
                        }
                    }
                    Ok::<_, std::io::Error>(startup)
                })();
                let _ = sender.send(result);
            });
            // Always terminate and reap before asserting, even on failed startup.
            let startup = receiver.recv_timeout(Duration::from_secs(10));
            let _ = child.kill();
            let output = child.wait_with_output().unwrap();
            reader.join().unwrap();
            let startup = startup
                .unwrap_or_else(|error| {
                    panic!("Web startup timed out: {error}; {}", text(&output.stderr))
                })
                .unwrap();
            assert!(startup.contains("http://127.0.0.1:"), "{startup}");
            assert!(startup.contains("/#token="), "{startup}");
            assert_eq!(startup.lines().count(), expected_lines, "{startup}");
            if json_output {
                let value: serde_json::Value = serde_json::from_str(&startup).unwrap();
                assert!(value["listen"].as_str().unwrap().starts_with("0.0.0.0:"));
                assert_eq!(value.as_object().unwrap().len(), 2);
                assert!(output.stderr.is_empty());
            } else {
                assert_terminal_blocks(&startup);
                if language == "en" {
                    assert!(
                        startup.starts_with("[+] Web console started\n    Console URL  "),
                        "{startup}"
                    );
                    assert!(!contains_chinese(&startup), "{startup}");
                } else {
                    assert!(
                        startup.starts_with("[+] Web 控制台已启动\n    访问地址  "),
                        "{startup}"
                    );
                }
                assert_eq!(startup.contains("0.0.0.0:"), host == "0.0.0.0", "{startup}");
            }
        }
    }
}
