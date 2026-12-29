mod args;
mod auth;
mod console;
mod locale;
mod output;

use super::*;
use clap::{CommandFactory, Parser};
use runner::{receive_task_delta, snapshot_task_delta};
use ssh_proxy_app::{Delta, Limits, TaskManager, config::AppConfig, request::TaskRequest};
use ssh_proxy_core::{Action, AuthPrompt, KillTarget};

fn start_unreachable_task(manager: &TaskManager) -> String {
    let mut config = ssh_proxy_core::Config::default();
    config.relay.host = "127.0.0.1".into();
    config.relay.port = 1;
    config.relay.user = "cli-test".into();
    config.retry = ssh_proxy_core::Retry::Off;
    config.connect_timeout_secs = 1;
    manager
        .start(TaskRequest::new(config, Action::AgentCheck))
        .unwrap()
}

#[tokio::test]
async fn lagged_cli_receiver_recovers_the_only_terminal_task_delta() {
    let manager = TaskManager::new(Logger::default(), Limits::default());
    let (_, mut deltas) = manager.subscribe();
    let id = start_unreachable_task(&manager);
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(3), manager.wait(&id))
            .await
            .unwrap()
            .is_some()
    );
    // Overwrite every terminal delta; no more task events will arrive.
    for _ in 0..300 {
        manager.clear_logs();
    }
    let recovered = receive_task_delta(&manager, &id, &mut deltas)
        .await
        .unwrap();
    match recovered {
        Delta::TaskUpsert(task) => {
            assert_eq!(task.id, id);
            assert!(!task.active);
        }
        _ => panic!("expected the retained terminal task"),
    }
    manager.shutdown().await;
}

#[tokio::test]
async fn snapshot_recovery_replays_a_pending_authentication_request() {
    let manager = TaskManager::new(Logger::default(), Limits::default());
    let id = start_unreachable_task(&manager);
    let (mut snapshot, _) = manager.subscribe();
    let task = snapshot
        .tasks
        .iter_mut()
        .find(|task| task.id == id)
        .unwrap();
    task.auth = Some(ssh_proxy_app::AuthRequest {
        request_id: 42,
        prompt: AuthPrompt::Secret {
            label: "password".into(),
        },
    });
    let recovered = snapshot_task_delta(snapshot, &id).unwrap();
    match recovered {
        Delta::AuthRequested { task_id, request } => {
            assert_eq!(task_id, id);
            assert_eq!(request.request_id, 42);
        }
        _ => panic!("expected the pending authentication request"),
    }
    manager.shutdown().await;
}

fn web_settings(args: &str, mut settings: AppConfig) -> Result<AppConfig, clap::Error> {
    let cli = Cli::try_parse_from(std::iter::once("ssh-proxy").chain(args.split_whitespace()))?;
    cli.command.unwrap().apply_web_options(&mut settings)?;
    Ok(settings)
}

#[test]
fn explicit_web_options_override_config_and_preserve_omitted_values() {
    let defaults = AppConfig::default();
    assert_eq!(web_settings("web", defaults.clone()).unwrap(), defaults);
    let saved =
        config::parse(br#"{"web_port":9000,"host":"::1","unsafe":true,"disable_auth":true}"#)
            .unwrap();
    assert_eq!(web_settings("web", saved.clone()).unwrap(), saved);
    let settings = web_settings(
        "web --unsafe --disable-auth --host ::1 --port 9000",
        defaults,
    )
    .unwrap();
    assert_eq!(settings, saved);
    let disabled = config::parse(br#"{"web_port":9000}"#).unwrap();
    let settings = web_settings("web --unsafe", disabled.clone()).unwrap();
    assert!(settings.unsafe_mode);
    assert!(!settings.disable_auth);
    let settings = web_settings("web", disabled).unwrap();
    assert!(!settings.unsafe_mode);
    assert_eq!(settings.host, "127.0.0.1");
    assert_eq!(settings.web_port, 9000);
    assert!(
        web_settings(
            "web --disable-auth",
            config::parse(br#"{"unsafe":true}"#).unwrap()
        )
        .unwrap()
        .disable_auth
    );
}

#[test]
fn web_port_accepts_zero_and_unsafe_gates_host_and_auth_options() {
    let saved = config::parse(br#"{"web_port":9000,"host":"::1","unsafe":true}"#).unwrap();
    let settings = web_settings("web --port 0", saved.clone()).unwrap();
    assert_eq!(
        settings,
        AppConfig {
            web_port: 0,
            ..saved
        }
    );
    for args in [
        "web --port 65536",
        "web --disable-auth",
        "web --host 127.0.0.1",
        "web --host ::1",
        "web --unsafe --disable-auth=false",
        "list --disable-auth",
        "web --unsafe=false",
        "web --unsafe=true",
        "web --unsafe false",
        "web --web-port 0",
        "--web-port 0 web",
        "--port 0 web",
        "config show --port 0",
        "list --unsafe",
    ] {
        assert!(web_settings(args, AppConfig::default()).is_err(), "{args}");
    }
}

#[test]
fn renamed_flags_and_global_json_work_and_removed_flags_fail() {
    assert!(
        Cli::try_parse_from([
            "ssh-proxy",
            "--json",
            "publish",
            "--local",
            "127.0.0.1:80",
            "--proxy-port",
            "9000",
            "--relay",
            "alice@office:2222",
        ])
        .is_ok()
    );
    assert!(
        Cli::try_parse_from([
            "ssh-proxy",
            "connect",
            "--local",
            "18080",
            "--proxy-port",
            "9000",
            "--json",
        ])
        .is_ok()
    );

    // Removed flags must be rejected.
    for args in [
        "publish --port 80 --proxy-port 9000",
        "publish --local 80 --proxy-port 9000 --mode ssh",
        "publish --local 80 --proxy-port 9000 --agent-shell posix",
        "publish --local 80 --proxy-port 9000 --e2e-service work",
        "connect --port 80 --proxy-port 9000",
        "list --ssh-user alice",
        "create --local 80 --proxy-port 9000",
        "kill",
        "kill --all --proxy-port 9000",
        "kill --session s1 --all",
    ] {
        assert!(
            Cli::try_parse_from(std::iter::once("ssh-proxy").chain(args.split_whitespace()))
                .is_err(),
            "{args}"
        );
    }

    let parsed =
        Cli::try_parse_from(["ssh-proxy", "kill", "--proxy-port", "9000", "--json"]).unwrap();
    assert!(parsed.common.json);
    match parsed.command.unwrap() {
        Command::Kill { target } => {
            assert_eq!(
                target.into_target(),
                KillTarget::RelayPort { relay_port: 9000 }
            );
        }
        _ => unreachable!(),
    }
}

#[test]
fn help_flags_work_and_help_subcommands_are_absent() {
    let mut root = Cli::command();
    root.build();
    let mut commands = vec![&root];
    let flag_help = Cli::try_parse_from(["ssh-proxy", "--help"])
        .err()
        .expect("--help should return the help output");
    assert_eq!(flag_help.kind(), clap::error::ErrorKind::DisplayHelp);
    let nested_help = Cli::try_parse_from(["ssh-proxy", "agent", "--help"])
        .err()
        .expect("agent --help should return the help output");
    assert_eq!(nested_help.kind(), clap::error::ErrorKind::DisplayHelp);
    while let Some(command) = commands.pop() {
        let subcommands: Vec<_> = command.get_subcommands().collect();
        assert!(subcommands.iter().all(|cmd| cmd.get_name() != "help"));
        commands.extend(subcommands);
        let Some(examples) = command.get_after_help() else {
            continue;
        };
        let examples = examples.to_string();
        for line in examples
            .lines()
            .map(str::trim)
            .filter(|s| s.starts_with("ssh-proxy "))
        {
            Cli::try_parse_from(line.split_whitespace())
                .unwrap_or_else(|error| panic!("{line}\n{error}"));
        }
    }
}

#[test]
fn localized_help_covers_nested_commands_and_preserves_examples_and_flags() {
    for args in [
        vec!["ssh-proxy", "--help"],
        vec!["ssh-proxy", "publish", "--help"],
        vec!["ssh-proxy", "agent", "install", "--help"],
    ] {
        let error = crate::args::command_for_language(Language::Chinese)
            .try_get_matches_from(&args)
            .unwrap_err();
        assert_eq!(error.kind(), clap::error::ErrorKind::DisplayHelp);
        let help = error.to_string();
        assert!(help.contains("用法："));
        assert!(help.contains("选项:"));
        assert!(help.contains("显示帮助"));
        assert!(!help.contains("Options:"));
        assert!(!help.contains("Usage:"));
        assert!(help.contains("--relay"));
        if args == ["ssh-proxy", "--help"] {
            assert!(help.contains("退出码"));
        } else {
            assert!(help.contains("示例") || help.contains("发布和访问示例"));
        }
    }
    let version = crate::args::command_for_language(Language::Chinese)
        .try_get_matches_from(["ssh-proxy", "--version"])
        .unwrap_err();
    assert_eq!(version.kind(), clap::error::ErrorKind::DisplayVersion);
}
