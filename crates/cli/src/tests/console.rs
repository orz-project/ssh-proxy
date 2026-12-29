mod completion;
mod editor;
mod input;

use crate::args::{Command, ConfigCommand};
use crate::{args, console::*, locale::Language};
use ssh_proxy_app::errors::EXIT_OK;
use ssh_proxy_app::errors::{EXIT_FAILED, EXIT_SIGINT, EXIT_USAGE};
use std::collections::VecDeque;
use std::io;

fn help(language: Language, arguments: &[&str]) -> String {
    let error = args::command_for_language(language)
        .try_get_matches_from(arguments)
        .unwrap_err();
    let text = crate::output::format_clap_error(&error, language);
    assert!(!text.contains('\x1b'), "{text}");
    for tag in ["[I] ", "[D] ", "[W] ", "[E] "] {
        assert!(!text.lines().any(|line| line.starts_with(tag)), "{text}");
    }
    assert!(text.contains("\n\n"), "{text}");
    assert!(text.lines().any(|line| line.starts_with("    --relay ")));
    text
}

fn introduction(language: Language, color: bool) -> String {
    crate::output::render_terminal(
        &format!(
            "[I] SSH Proxy {}\n{}\n",
            env!("CARGO_PKG_VERSION"),
            language.text("cli.console.introduction")
        ),
        color,
    )
}

#[test]
fn only_a_new_interactive_console_without_arguments_starts_the_prompt() {
    assert!(dedicated_console(1, true, true, 1));
    for argument_count in [0, 1, 2, 3] {
        for stdin_terminal in [false, true] {
            for stdout_terminal in [false, true] {
                for process_count in [0, 1, 2, 10] {
                    assert_eq!(
                        dedicated_console(
                            argument_count,
                            stdin_terminal,
                            stdout_terminal,
                            process_count,
                        ),
                        argument_count == 1
                            && stdin_terminal
                            && stdout_terminal
                            && process_count == 1,
                    );
                }
            }
        }
    }
}

#[cfg(not(windows))]
#[test]
fn other_platforms_do_not_automatically_start_the_prompt() {
    assert!(!should_start());
}

#[tokio::test]
async fn help_invalid_input_and_command_failures_keep_the_prompt_open() {
    for language in [Language::Chinese, Language::English] {
        let mut lines: VecDeque<_> = [
            "",
            "help",
            "publish --help",
            "--version",
            "not-a-command",
            "list --config \"unterminated",
            "list --not-an-option",
            "list --relay office",
            "config show --json",
            "web --port 0",
            "exit",
            "list --relay never-run",
        ]
        .into_iter()
        .collect();
        let mut calls = Vec::new();
        let mut reads = 0;
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let result = session(
            async || {
                reads += 1;
                Ok(Read::Line(lines.pop_front().unwrap().to_owned()))
            },
            async |cli| {
                assert_eq!(cli.common.json, calls.len() == 1);
                calls.push(cli.command.unwrap());
                match calls.len() {
                    1 => EXIT_FAILED,
                    2 => EXIT_USAGE,
                    _ => EXIT_SIGINT,
                }
            },
            language,
            &args::Common::default(),
            ConsoleColors::default(),
            &mut stdout,
            &mut stderr,
        )
        .await
        .unwrap();
        assert_eq!(result, EXIT_OK);
        assert_eq!(calls.len(), 3);
        assert!(matches!(calls[0], Command::List));
        assert!(matches!(
            calls[1],
            Command::Config {
                command: ConfigCommand::Show
            }
        ));
        assert!(matches!(calls[2], Command::Web { port: Some(0), .. }));
        assert_eq!(lines.front(), Some(&"list --relay never-run"));
        let stdout = String::from_utf8(stdout).unwrap();
        let stderr = String::from_utf8(stderr).unwrap();
        assert!(stdout.starts_with("[I] SSH Proxy "));
        assert!(stdout.contains(language.select("用法：", "Usage:")));
        assert!(stderr.contains(language.select("引号未闭合", "unclosed quote")));
        assert!(stderr.contains(language.select(
            "[E] 输入错误：引号未闭合",
            "[E] Input error: unclosed quote",
        )));
        assert!(stderr.contains("not-a-command"));
        assert!(stderr.contains("--not-an-option"));
        assert_eq!(reads, 11);
        assert!(!stderr.contains("ssh-proxy> "));
        assert!(stdout.contains(language.select("按 Tab 补全", "Press Tab to complete")));
        assert_eq!(
            stdout,
            format!(
                "{}{}{}[I] ssh-proxy {}\n",
                introduction(language, false),
                help(language, &["ssh-proxy", "--help"]),
                help(language, &["ssh-proxy", "publish", "--help"]),
                env!("CARGO_PKG_VERSION")
            )
        );
        assert!(
            stderr
                .lines()
                .all(|line| line.starts_with("[E] ") || line.starts_with("    "))
        );
    }
}

#[tokio::test]
async fn explicit_stream_colors_style_non_help_tags_but_never_color_or_tag_help() {
    for language in [Language::Chinese, Language::English] {
        for stdout_color in [false, true] {
            for stderr_color in [false, true] {
                let mut lines: VecDeque<_> = [
                    "help",
                    "--version",
                    "interactive",
                    "list --config \"unterminated",
                    "not-a-command",
                    "exit",
                ]
                .into_iter()
                .collect();
                let mut stdout = Vec::new();
                let mut stderr = Vec::new();
                let code = session(
                    async || Ok(Read::Line(lines.pop_front().unwrap().to_owned())),
                    async |_| panic!("help and invalid commands must not be dispatched"),
                    language,
                    &args::Common::default(),
                    ConsoleColors {
                        stdout: stdout_color,
                        stderr: stderr_color,
                    },
                    &mut stdout,
                    &mut stderr,
                )
                .await
                .unwrap();
                assert_eq!(code, EXIT_OK);
                let stdout = String::from_utf8(stdout).unwrap();
                let stderr = String::from_utf8(stderr).unwrap();
                let info = if stdout_color {
                    "\x1b[36m[I]\x1b[0m "
                } else {
                    "[I] "
                };
                let warn = if stderr_color {
                    "\x1b[33m[W]\x1b[0m "
                } else {
                    "[W] "
                };
                let error = if stderr_color {
                    "\x1b[31m[E]\x1b[0m "
                } else {
                    "[E] "
                };
                assert!(stdout.starts_with(&format!("{info}SSH Proxy ")), "{stdout}");
                assert!(
                    stdout.contains(language.select("用法：", "Usage:")),
                    "{stdout}"
                );
                assert!(
                    stdout.lines().any(
                        |line| line == format!("{info}ssh-proxy {}", env!("CARGO_PKG_VERSION"))
                    )
                );
                let introduction = introduction(language, stdout_color);
                let help = help(language, &["ssh-proxy", "--help"]);
                assert_eq!(
                    stdout,
                    format!(
                        "{introduction}{help}{info}ssh-proxy {}\n",
                        env!("CARGO_PKG_VERSION")
                    )
                );
                assert!(
                    stderr.contains(&format!(
                        "{warn}{}",
                        language.select("已处于交互模式。", "Already in interactive mode.")
                    )),
                    "{stderr}"
                );
                assert!(
                    stderr.contains(&format!(
                        "{error}{}",
                        language.select("输入错误：", "Input error:")
                    )),
                    "{stderr}"
                );
                assert!(
                    stderr.contains(&format!(
                        "{error}{}",
                        language.select("未知命令", "unknown command")
                    )),
                    "{stderr}"
                );
                assert!(
                    stderr.lines().all(|line| line.starts_with(warn)
                        || line.starts_with(error)
                        || line.starts_with("    ")),
                    "{stderr}"
                );
                assert_eq!(
                    stdout.matches('\x1b').count(),
                    if stdout_color { 4 } else { 0 }
                );
                assert_eq!(
                    stderr.matches('\x1b').count(),
                    if stderr_color { 6 } else { 0 }
                );
            }
        }
    }
}

#[tokio::test]
async fn eof_and_prompt_interrupt_exit_without_dispatching_a_command() {
    for (read, expected) in [
        (Read::End, EXIT_OK),
        (Read::Stopped(EXIT_SIGINT), EXIT_SIGINT),
    ] {
        let mut read = Some(read);
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let result = session(
            async || Ok(read.take().unwrap()),
            async |_| panic!("no command should be dispatched"),
            Language::English,
            &args::Common::default(),
            ConsoleColors::default(),
            &mut stdout,
            &mut stderr,
        )
        .await
        .unwrap();
        assert_eq!(result, expected);
        assert!(
            stderr.is_empty(),
            "prompt interruption must not append a blank line"
        );
        assert!(
            String::from_utf8(stdout)
                .unwrap()
                .lines()
                .all(|line| line.starts_with("[I] ") || line.starts_with("    "))
        );
    }
}

#[tokio::test]
async fn input_errors_exit_instead_of_starting_another_reader() {
    let mut reads = 0;
    let error = session(
        async || {
            reads += 1;
            Err(io::Error::other("input closed"))
        },
        async |_| panic!("no command should be dispatched"),
        Language::English,
        &args::Common::default(),
        ConsoleColors::default(),
        &mut Vec::new(),
        &mut Vec::new(),
    )
    .await
    .unwrap_err();
    assert_eq!(error.to_string(), "input closed");
    assert_eq!(reads, 1);
}

#[test]
fn interactive_entry_requires_terminal_input_and_output() {
    assert!(require_terminal(true, true).is_ok());
    for (stdin, stdout) in [(false, false), (true, false), (false, true)] {
        let error = require_terminal(stdin, stdout).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        let text = ssh_proxy_app::diagnostic::extract_localized_io(&error);
        assert!(text.english().contains("terminal"));
        assert!(text.chinese().contains("终端"));
    }
}

#[tokio::test]
async fn session_defaults_apply_to_each_command_and_nested_interactive_does_not_recurse() {
    let defaults = args::Common {
        relay: Some("alice@office:2222".into()),
        config: Some("session.json".into()),
        verbose: true,
        ..Default::default()
    };
    let mut lines: VecDeque<_> = [
        "list",
        "list --relay home --config command.json",
        "interactive",
        "exit",
    ]
    .into_iter()
    .collect();
    let mut calls = Vec::new();
    let mut stderr = Vec::new();
    let code = session(
        async || Ok(Read::Line(lines.pop_front().unwrap().to_owned())),
        async |cli| {
            calls.push(cli.common);
            EXIT_OK
        },
        Language::English,
        &defaults,
        ConsoleColors::default(),
        &mut Vec::new(),
        &mut stderr,
    )
    .await
    .unwrap();
    assert_eq!(code, EXIT_OK);
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].relay.as_deref(), Some("alice@office:2222"));
    assert_eq!(calls[0].config, Some("session.json".into()));
    assert_eq!(calls[1].relay.as_deref(), Some("home"));
    assert_eq!(calls[1].config, Some("command.json".into()));
    assert!(calls.iter().all(|options| options.verbose));
    assert!(
        String::from_utf8(stderr)
            .unwrap()
            .contains("[W] Already in interactive mode")
    );
}

#[test]
fn explicit_authentication_overrides_the_session_selection_without_conflicts() {
    let key_defaults = args::Common {
        identity: Some("default.key".into()),
        ..Default::default()
    };
    let mut password = args::Common {
        password: true,
        ..Default::default()
    };
    inherit_options(&mut password, &key_defaults);
    assert!(password.password);
    assert!(password.identity.is_none());
    let mut key = args::Common {
        identity: Some("command.key".into()),
        ..Default::default()
    };
    inherit_options(&mut key, &password);
    assert!(!key.password);
    assert_eq!(key.identity, Some("command.key".into()));
}

#[tokio::test]
async fn authentication_readers_finish_before_another_prompt_can_read_stdin() {
    let mut tasks = tokio::task::JoinSet::new();
    let (done, wait) = tokio::sync::oneshot::channel();
    tasks.spawn(async move {
        let _ = wait.await;
    });
    {
        let finish = finish_authentication(&mut tasks, Language::English);
        tokio::pin!(finish);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(20), &mut finish)
                .await
                .is_err()
        );
        done.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(1), finish)
            .await
            .unwrap();
    }
    assert!(tasks.is_empty());
}

#[tokio::test]
async fn console_introduction_templates_preserve_each_line_and_explicit_locale() {
    for _ in 0..2 {
        for (language, introduction) in [
            (
                Language::Chinese,
                "输入 help 查看帮助，输入 exit / quit 退出。\n按 Tab 补全，按 ↑/↓ 浏览本次会话历史。",
            ),
            (
                Language::English,
                "Type help for usage, or exit / quit to close.\nPress Tab to complete, or Up/Down to browse session history.",
            ),
        ] {
            let mut stdout = Vec::new();
            let mut stderr = Vec::new();
            assert_eq!(
                session(
                    async || Ok(Read::End),
                    async |_| panic!("EOF must not dispatch a command"),
                    language,
                    &args::Common::default(),
                    ConsoleColors::default(),
                    &mut stdout,
                    &mut stderr,
                )
                .await
                .unwrap(),
                EXIT_OK
            );
            let expected =
                std::iter::once(format!("[I] SSH Proxy {}\n", env!("CARGO_PKG_VERSION")))
                    .chain(introduction.lines().map(|line| format!("    {line}\n")))
                    .collect::<String>();
            assert_eq!(String::from_utf8(stdout).unwrap(), expected);
            assert!(stderr.is_empty());
        }
    }
}
