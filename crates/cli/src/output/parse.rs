//! Typed presentation of Clap diagnostics without rewriting user-supplied text.

use super::{TerminalBlock, TerminalTag, render_terminal, sanitize_terminal};
use clap::error::{ContextKind, ContextValue, ErrorKind};
use ssh_proxy_app::presentation::{Language, display_width};
use std::error::Error as _;

fn is_help(error: &clap::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::DisplayHelp | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
    )
}

/// Help is plain, formatted text. Every other human diagnostic still goes
/// through the tagged terminal renderer, including version output.
pub fn render_clap_error(error: &clap::Error, language: Language, color: bool) -> String {
    let text = format_clap_error(error, language);
    if is_help(error) {
        text
    } else {
        render_terminal(&text, color)
    }
}

pub fn format_clap_error(error: &clap::Error, language: Language) -> String {
    if is_help(error) {
        return format_help(&error.to_string());
    }
    if error.kind() == ErrorKind::DisplayVersion {
        return TerminalBlock::new(TerminalTag::Info, error.to_string().trim()).finish();
    }
    let mut block = TerminalBlock::new(TerminalTag::Error, &localized_message(error, language));
    for (kind, label_key) in [
        (ContextKind::SuggestedArg, "cli.parse.similar_argument"),
        (
            ContextKind::SuggestedSubcommand,
            "cli.parse.similar_command",
        ),
        (ContextKind::SuggestedValue, "cli.parse.similar_value"),
        (ContextKind::ValidValue, "cli.parse.valid_values"),
        (ContextKind::ValidSubcommand, "cli.parse.available_commands"),
    ] {
        if let Some(value) = context_list(error, kind).filter(|value| !value.is_empty()) {
            block.kv(language.text(label_key), value);
        }
    }
    if error.kind() == ErrorKind::MissingRequiredArgument
        && let Some(value) = context_list(error, ContextKind::InvalidArg)
    {
        block.kv(language.text("cli.parse.required_arguments"), value);
    }
    if let Some(usage) = context(error, ContextKind::Usage) {
        let usage = usage
            .strip_prefix("Usage: ")
            .or_else(|| usage.strip_prefix("用法："))
            .or_else(|| usage.strip_prefix("用法: "))
            .unwrap_or(&usage);
        block.kv(language.text("cli.parse.usage_label"), usage);
    }
    block.finish()
}

/// Normalize each help table independently, using visible Unicode widths.
/// Clap's wrapped descriptions follow the new description column, while blank
/// lines and descriptionless examples remain plain help text.
pub fn format_help(text: &str) -> String {
    fn section(line: &str) -> Option<u8> {
        let heading = line.trim_end().trim_end_matches([':', '：']);
        match heading {
            "Commands" | "命令" => Some(2),
            "Arguments" | "参数" => Some(3),
            "Options" | "选项" => Some(4),
            "Examples" | "Example" | "示例" => Some(5),
            "Exit codes" | "Exit Codes" | "退出码" => Some(6),
            _ if heading.starts_with("Usage: ")
                || heading.starts_with("用法: ")
                || heading.starts_with("用法：") =>
            {
                Some(1)
            }
            _ => None,
        }
    }
    fn entry(line: &str, kind: u8) -> bool {
        let content = line.trim_start_matches(' ');
        let indent = line.len() - content.len();
        matches!(indent, 2 | 4) || (kind == 4 && indent == 6 && content.starts_with("--"))
    }
    let safe = sanitize_terminal(text);
    let mut sections: Vec<(u8, Vec<&str>)> = vec![(0, Vec::new())];
    for line in safe.split_terminator('\n') {
        if let Some(kind) = section(line) {
            sections.push((kind, vec![line]));
        } else {
            sections.last_mut().unwrap().1.push(line);
        }
    }
    sections.sort_by_key(|(kind, _)| *kind);
    let mut output = Vec::new();
    for (kind, lines) in sections {
        if kind < 2 {
            output.extend(lines.into_iter().map(str::to_owned));
            continue;
        }
        let width = lines
            .iter()
            .filter(|line| !line.trim().is_empty() && entry(line, kind))
            .map(|line| {
                display_width(
                    line.trim_start()
                        .split_once("  ")
                        .map_or(line.trim_start(), |(left, _)| left),
                )
            })
            .max()
            .unwrap_or(0);
        for line in lines {
            if line.trim().is_empty() || !line.starts_with(' ') {
                output.push(line.to_owned());
            } else if entry(line, kind) {
                let content = line.trim_start();
                if let Some((left, right)) = content.split_once("  ") {
                    output.push(format!(
                        "    {left}{}{right}",
                        " ".repeat(width - display_width(left) + 2),
                        right = right.trim_start()
                    ));
                } else {
                    output.push(format!("    {content}"));
                }
            } else {
                output.push(format!(
                    "{}{}",
                    " ".repeat(4 + width + 2),
                    line.trim_start()
                ));
            }
        }
    }
    let mut output = output.join("\n");
    if safe.ends_with('\n') {
        output.push('\n');
    }
    output
}

fn context(error: &clap::Error, kind: ContextKind) -> Option<String> {
    error.get(kind).map(ToString::to_string)
}

fn context_list(error: &clap::Error, kind: ContextKind) -> Option<String> {
    match error.get(kind)? {
        ContextValue::Strings(values) => Some(values.join("\n")),
        ContextValue::StyledStrs(values) => Some(
            values
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        value => Some(value.to_string()),
    }
}

fn localized_message(error: &clap::Error, language: Language) -> String {
    if let Some(custom) = context(error, ContextKind::Custom) {
        return custom;
    }
    let argument = context(error, ContextKind::InvalidArg)
        .unwrap_or_else(|| language.text("cli.parse.argument").into());
    let value = context(error, ContextKind::InvalidValue).unwrap_or_default();
    let subcommand = context(error, ContextKind::InvalidSubcommand)
        .unwrap_or_else(|| language.text("cli.parse.command").into());
    let values = [
        ("argument", argument.clone()),
        ("value", value.clone()),
        ("command", subcommand),
    ];
    match error.kind() {
        ErrorKind::UnknownArgument => language.message("cli.parse.unknown_argument", &values),
        ErrorKind::InvalidSubcommand => language.message("cli.parse.unknown_command", &values),
        ErrorKind::MissingRequiredArgument => language.text("cli.parse.missing_argument").into(),
        ErrorKind::MissingSubcommand => language.message("cli.parse.missing_command", &values),
        ErrorKind::ArgumentConflict => match context_list(error, ContextKind::PriorArg) {
            Some(prior) if prior == argument => {
                language.message("cli.parse.duplicate_argument", &values)
            }
            Some(prior) => language.message(
                "cli.parse.conflicting_arguments",
                &[("argument", argument), ("prior", prior)],
            ),
            None => language.message("cli.parse.conflicting_argument", &values),
        },
        ErrorKind::InvalidValue if value.is_empty() => {
            language.message("cli.parse.missing_value", &values)
        }
        ErrorKind::InvalidValue => language.message("cli.parse.invalid_value", &values),
        ErrorKind::ValueValidation => match error.source() {
            Some(source) => language.message(
                "cli.parse.invalid_value_detail",
                &[
                    ("argument", argument),
                    ("value", value),
                    ("source", source.to_string()),
                ],
            ),
            None => language.message("cli.parse.invalid_value", &values),
        },
        ErrorKind::NoEquals => language.message("cli.parse.requires_equals", &values),
        ErrorKind::TooManyValues => language.message("cli.parse.too_many_values", &values),
        ErrorKind::TooFewValues => language.message(
            "cli.parse.too_few_values",
            &[
                ("argument", argument),
                (
                    "expected",
                    context(error, ContextKind::MinValues).unwrap_or_default(),
                ),
                (
                    "actual",
                    context(error, ContextKind::ActualNumValues).unwrap_or_default(),
                ),
            ],
        ),
        ErrorKind::WrongNumberOfValues => language.message(
            "cli.parse.wrong_value_count",
            &[
                ("argument", argument),
                (
                    "expected",
                    context(error, ContextKind::ExpectedNumValues).unwrap_or_default(),
                ),
                (
                    "actual",
                    context(error, ContextKind::ActualNumValues).unwrap_or_default(),
                ),
            ],
        ),
        ErrorKind::InvalidUtf8 => language.text("cli.parse.invalid_utf8").into(),
        ErrorKind::Io => error.source().map_or_else(
            || language.text("cli.parse.read_failure").into(),
            |source| {
                language.message(
                    "cli.parse.read_failure_detail",
                    &[("source", source.to_string())],
                )
            },
        ),
        ErrorKind::Format => language.text("cli.parse.format_failure").into(),
        _ => language.text("cli.parse.failure").into(),
    }
}
