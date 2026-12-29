use crate::{
    args::command_for_language,
    locale::Language,
    output::{format_clap_error, format_help, render_clap_error},
};
use clap::error::{ContextKind, ContextValue, ErrorKind};
use ssh_proxy_app::presentation::display_width;

fn parse_error(language: Language, arguments: &[&str]) -> clap::Error {
    command_for_language(language)
        .try_get_matches_from(arguments)
        .unwrap_err()
}

fn assert_block(text: &str) {
    assert!(text.starts_with("[E] "), "{text}");
    assert!(!text.contains("\n\n"), "{text}");
    assert!(!text.contains('\x1b'), "{text}");
    assert!(!text.contains("--help"), "{text}");
    assert!(
        text.lines().skip(1).all(|line| line.starts_with("    ")),
        "{text}"
    );
}

#[test]
fn every_command_help_is_plain_and_entries_use_four_spaces() {
    for language in [Language::Chinese, Language::English] {
        for path in [
            vec![],
            vec!["interactive"],
            vec!["web"],
            vec!["publish"],
            vec!["connect"],
            vec!["list"],
            vec!["kill"],
            vec!["speed"],
            vec!["config"],
            vec!["config", "show"],
            vec!["agent"],
            vec!["agent", "check"],
            vec!["agent", "install"],
        ] {
            for flag in ["--help", "-h"] {
                let args: Vec<_> = std::iter::once("ssh-proxy")
                    .chain(path.iter().copied())
                    .chain([flag])
                    .collect();
                let error = parse_error(language, &args);
                let output = format_clap_error(&error, language);
                assert_eq!(error.kind(), ErrorKind::DisplayHelp);
                assert!(output.contains("\n\n"));
                assert!(!output.contains('\x1b'));
                assert!(!output.lines().any(|line| line.starts_with('[')));
                let mut options = false;
                for line in output.lines() {
                    if line == "Options:" || line == "选项:" {
                        options = true;
                    } else if line.is_empty() {
                        options = false;
                    } else if options && line.trim_start().starts_with('-') {
                        assert_eq!(line.len() - line.trim_start().len(), 4, "{line}");
                    }
                }
                for color in [false, true] {
                    assert_eq!(render_clap_error(&error, language, color), output);
                }
            }
        }
        let error = parse_error(language, &["ssh-proxy", "agent"]);
        assert_eq!(
            error.kind(),
            ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
        );
        assert!(error.use_stderr());
        assert_eq!(error.exit_code(), 2);
        assert_eq!(
            render_clap_error(&error, language, true),
            format_help(&error.to_string())
        );
        let error = parse_error(language, &["ssh-proxy", "--version"]);
        assert_eq!(
            format_clap_error(&error, language),
            format!("[I] ssh-proxy {}\n", env!("CARGO_PKG_VERSION"))
        );
        assert!(render_clap_error(&error, language, true).starts_with("\x1b[36m[I]\x1b[0m "));
    }
}

#[test]
fn both_locales_use_typed_diagnostics_without_help_footer() {
    for language in [Language::Chinese, Language::English] {
        for args in [
            &["ssh-proxy", "--unknown"][..],
            &["ssh-proxy", "publish"][..],
            &["ssh-proxy", "kill"][..],
            &["ssh-proxy", "kill", "--all", "--session", "s1"][..],
            &["ssh-proxy", "list", "--relay"][..],
            &["ssh-proxy", "list", "--retry", "invalid"][..],
            &["ssh-proxy", "list", "--retry-delay", "0"][..],
            &["ssh-proxy", "list", "--log-level", "invalid"][..],
        ] {
            let error = parse_error(language, args);
            let output = format_clap_error(&error, language);
            assert_block(&output);
            assert_eq!(error.exit_code(), 2);
            assert_eq!(render_clap_error(&error, language, false), output);
            let colored = render_clap_error(&error, language, true);
            assert!(colored.starts_with("\x1b[31m[E]\x1b[0m "));
            assert_eq!(colored.matches('\x1b').count(), 2);
            if error.get(ContextKind::Usage).is_some() {
                assert!(output.contains(language.text("cli.parse.usage_label")));
            }
        }
    }
}

#[test]
fn optional_context_rows_are_aligned_and_only_emitted_when_present() {
    for language in [Language::Chinese, Language::English] {
        let mut error = clap::Error::new(ErrorKind::UnknownArgument);
        error.insert(
            ContextKind::InvalidArg,
            ContextValue::String("--bad".into()),
        );
        assert_eq!(format_clap_error(&error, language).lines().count(), 1);
        for (kind, key) in [
            (ContextKind::SuggestedArg, "cli.parse.similar_argument"),
            (
                ContextKind::SuggestedSubcommand,
                "cli.parse.similar_command",
            ),
            (ContextKind::SuggestedValue, "cli.parse.similar_value"),
            (ContextKind::ValidValue, "cli.parse.valid_values"),
            (ContextKind::ValidSubcommand, "cli.parse.available_commands"),
        ] {
            error.insert(
                kind,
                ContextValue::Strings(vec!["VALUE".into(), "SECOND".into()]),
            );
            assert!(format_clap_error(&error, language).contains(language.text(key)));
        }
        error.insert(
            ContextKind::Usage,
            ContextValue::String("Usage: ssh-proxy list".into()),
        );
        let output = format_clap_error(&error, language);
        assert_block(&output);
        let columns: Vec<_> = output
            .lines()
            .filter_map(|line| line.find("VALUE").map(|i| display_width(&line[..i])))
            .collect();
        assert!(columns.iter().all(|column| *column == columns[0]));
        let error = parse_error(language, &["ssh-proxy", "publish"]);
        let output = format_clap_error(&error, language);
        assert!(output.contains(language.text("cli.parse.required_arguments")));
        assert!(output.contains("--local <[HOST:]PORT>"));
        assert!(output.contains("--proxy-port"));
    }
}

#[test]
fn untrusted_multiline_diagnostics_cannot_spoof_heads() {
    for language in [Language::Chinese, Language::English] {
        let mut error = clap::Error::new(ErrorKind::ArgumentConflict);
        error.insert(
            ContextKind::Custom,
            ContextValue::String("detail\n\n[W] forged\nerror: literal\x1b[2J".into()),
        );
        let text = format_clap_error(&error, language);
        assert_block(&text);
        assert!(text.contains("\n    [W] forged\n    error: literal\\u{1b}[2J"));
        let error = parse_error(language, &["ssh-proxy", "--unknown\n[I] forged\x1b[2J"]);
        assert_block(&format_clap_error(&error, language));
    }
}

#[test]
fn help_tables_use_unicode_width_and_wrapped_description_columns() {
    for heading in [
        "Options:",
        "选项：",
        "Arguments:",
        "参数：",
        "Commands:",
        "命令：",
    ] {
        let raw = format!(
            "{heading}\n  中文  Chinese\n  abc   English\n              Wrapped\n\nExamples\n    example\n"
        );
        assert_eq!(
            format_help(&raw),
            format!(
                "{heading}\n    中文  Chinese\n    abc   English\n          Wrapped\n\nExamples\n    example\n"
            )
        );
    }
    assert_eq!(
        format_help(
            "Options:\n  -h, --help      Help\n      --relay     Relay\n                   Wrapped\n      --verbose\n"
        ),
        "Options:\n    -h, --help  Help\n    --relay     Relay\n                Wrapped\n    --verbose\n"
    );
    assert_eq!(
        format_help("示例\n    example  Description\n               Wrapped\n"),
        "示例\n    example  Description\n             Wrapped\n"
    );
    assert_eq!(
        format_help("Options:\n  -q  Quiet\n    \n"),
        "Options:\n    -q  Quiet\n    \n"
    );
    assert_eq!(format_help("    example"), "    example");
}

#[test]
fn help_sections_have_consistent_order_and_escape_controls() {
    let output = format_help(
        "About\n\nOptions:\n  -h  Help\n\nCommands:\n  list  List\n\nUsage: example\n\nExit codes\n    0 success\n\nExamples\n    example\n",
    );
    let positions: Vec<_> = [
        "About",
        "Usage:",
        "Commands:",
        "Options:",
        "Examples",
        "Exit codes",
    ]
    .iter()
    .map(|heading| output.find(heading).unwrap())
    .collect();
    assert!(positions.windows(2).all(|p| p[0] < p[1]), "{output}");
    assert_eq!(format_help("About\x1b[2J\n\n"), "About\\u{1b}[2J\n\n");
}

#[test]
fn typed_diagnostics_preserve_interpolation_literals_and_value_counts() {
    for (kind, expected) in [
        (ErrorKind::UnknownArgument, "未知参数 '--%{value}'"),
        (
            ErrorKind::InvalidSubcommand,
            "未知命令 'custom-%{argument}'",
        ),
        (
            ErrorKind::MissingSubcommand,
            "'custom-%{argument}' 需要指定子命令",
        ),
        (
            ErrorKind::InvalidValue,
            "参数 '--%{value}' 的值 'user-%{argument}' 无效",
        ),
        (ErrorKind::NoEquals, "参数 '--%{value}' 的值必须使用 = 指定"),
        (
            ErrorKind::TooManyValues,
            "参数 '--%{value}' 收到多余的值 'user-%{argument}'",
        ),
        (
            ErrorKind::TooFewValues,
            "参数 '--%{value}' 至少需要 3 个值，但只提供了 1 个",
        ),
        (
            ErrorKind::WrongNumberOfValues,
            "参数 '--%{value}' 需要 2 个值，但提供了 1 个",
        ),
    ] {
        let mut error = clap::Error::new(kind);
        for (context, value) in [
            (ContextKind::InvalidArg, "--%{value}"),
            (ContextKind::InvalidValue, "user-%{argument}"),
            (ContextKind::InvalidSubcommand, "custom-%{argument}"),
            (ContextKind::MinValues, "3"),
            (ContextKind::ExpectedNumValues, "2"),
            (ContextKind::ActualNumValues, "1"),
        ] {
            error.insert(context, ContextValue::String(value.into()));
        }
        let output = format_clap_error(&error, Language::Chinese);
        assert!(output.contains(expected), "{kind:?}: {output}");
        assert_block(&output);
    }
}

#[test]
fn next_line_help_keeps_wrapped_option_like_text_in_the_description_column() {
    let mut command = clap::Command::new("example")
        .next_line_help(true)
        .arg(
            clap::Arg::new("first")
                .short('f')
                .long("first")
                .action(clap::ArgAction::SetTrue)
                .help("First option\n--continuation is description text"),
        )
        .arg(
            clap::Arg::new("second")
                .long("second")
                .action(clap::ArgAction::SetTrue)
                .help("Second option"),
        )
        .after_help("Examples\n    example --first");
    let raw = command.render_long_help().to_string();
    let output = format_help(&raw);
    for flag in ["-f, --first", "--second", "-h, --help"] {
        assert!(
            output.lines().any(|line| line == format!("    {flag}")),
            "{output}"
        );
    }
    assert!(
        output.contains("                --continuation is description text"),
        "{output}"
    );
    assert_eq!(output.matches("\n\n").count(), raw.matches("\n\n").count());
}
