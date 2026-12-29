use crate::presentation::*;
use ssh_proxy_core::{
    AgentCheckResult, AgentInstallResult, KillResult, SpeedResult, State, TaskResult,
};

#[test]
fn log_tags_have_fixed_labels_and_classify_every_state() {
    for (tag, label, level) in [
        (LogTag::Info, "[I]", "info"),
        (LogTag::Debug, "[D]", "debug"),
        (LogTag::Warn, "[W]", "warn"),
        (LogTag::Error, "[E]", "error"),
    ] {
        assert_eq!(tag.label(), label);
        assert_eq!(tag.level_name(), level);
        assert_eq!(tag.prefix().len(), 4);
        assert_eq!(tag.prefix(), format!("{label} "));
        assert_ne!(tag.level_name(), "success");
        // Deliberately exhaustive: adding terminal-only tags here would break
        // the file-log and WebUI severity contract.
        let expected = match tag {
            LogTag::Info => "info",
            LogTag::Debug => "debug",
            LogTag::Warn => "warn",
            LogTag::Error => "error",
        };
        assert_eq!(tag.level_name(), expected);
    }
    for (state, tag) in [
        (State::Idle, LogTag::Debug),
        (State::Resolving, LogTag::Debug),
        (State::Connecting, LogTag::Info),
        (State::VerifyingHost, LogTag::Debug),
        (State::Authenticating, LogTag::Debug),
        (State::AgentNegotiating, LogTag::Debug),
        (State::Registering, LogTag::Debug),
        (State::Ready, LogTag::Info),
        (State::Backoff, LogTag::Warn),
        (State::Reclaiming, LogTag::Warn),
        (State::Stopping, LogTag::Debug),
        (State::Stopped, LogTag::Info),
        (State::Failed, LogTag::Error),
    ] {
        assert_eq!(LogTag::for_state(state), tag, "{state:?}");
    }
}

#[test]
fn terminal_tags_have_six_fixed_labels_prefixes_and_colors() {
    for (tag, label, color) in [
        (TerminalTag::Info, "[I]", "\x1b[36m"),
        (TerminalTag::Success, "[+]", "\x1b[32m"),
        (TerminalTag::Debug, "[D]", "\x1b[90m"),
        (TerminalTag::Warn, "[W]", "\x1b[33m"),
        (TerminalTag::Error, "[E]", "\x1b[31m"),
        (TerminalTag::Prompt, "[?]", "\x1b[35m"),
    ] {
        // Deliberately exhaustive: terminal presentation has exactly six tags,
        // while file and WebUI logging keeps its separate four-variant enum.
        let expected_label = match tag {
            TerminalTag::Info => "[I]",
            TerminalTag::Success => "[+]",
            TerminalTag::Debug => "[D]",
            TerminalTag::Warn => "[W]",
            TerminalTag::Error => "[E]",
            TerminalTag::Prompt => "[?]",
        };
        assert_eq!(label, expected_label);
        assert_eq!(tag.label(), label);
        assert_eq!(tag.prefix(), format!("{label} "));
        assert_eq!(tag.ansi_color(), color);
        assert_eq!(display_width(tag.prefix()), 4);
        let source = format!(
            "{}body [WARN] literal\n    four-space subitem\n",
            tag.prefix()
        );
        assert_eq!(render_terminal(&source, false), source);
        let colored = render_terminal(&source, true);
        assert_eq!(
            colored,
            format!("{color}{label}\x1b[0m body [WARN] literal\n    four-space subitem\n")
        );
        assert_eq!(colored.matches('\x1b').count(), 2);
        assert_eq!(colored.matches(label).count(), 1);
        assert!(!colored.contains("\x1b[1m"));
        assert!(!colored.contains("\x1b[2m"));
    }
    for (log, terminal) in [
        (LogTag::Info, TerminalTag::Info),
        (LogTag::Debug, TerminalTag::Debug),
        (LogTag::Warn, TerminalTag::Warn),
        (LogTag::Error, TerminalTag::Error),
    ] {
        assert_eq!(TerminalTag::from(log), terminal);
    }
}

#[test]
fn terminal_tags_classify_every_state_without_changing_log_tags() {
    for (state, expected) in [
        (State::Idle, TerminalTag::Debug),
        (State::Resolving, TerminalTag::Debug),
        (State::Connecting, TerminalTag::Info),
        (State::VerifyingHost, TerminalTag::Debug),
        (State::Authenticating, TerminalTag::Debug),
        (State::AgentNegotiating, TerminalTag::Debug),
        (State::Registering, TerminalTag::Debug),
        (State::Ready, TerminalTag::Success),
        (State::Backoff, TerminalTag::Warn),
        (State::Reclaiming, TerminalTag::Warn),
        (State::Stopping, TerminalTag::Debug),
        (State::Stopped, TerminalTag::Info),
        (State::Failed, TerminalTag::Error),
    ] {
        assert_eq!(TerminalTag::for_state(state), expected, "{state:?}");
        assert_eq!(
            TerminalTag::for_state_message(state, "other message"),
            expected
        );
        for message in ["Installing relay agent", "Updating relay agent"] {
            assert_eq!(
                TerminalTag::for_state_message(state, message),
                if state == State::AgentNegotiating {
                    TerminalTag::Info
                } else {
                    expected
                },
                "{state:?}: {message}",
            );
        }
    }
    assert_eq!(
        TerminalTag::for_state_message(State::AgentNegotiating, "Checking relay agent status"),
        TerminalTag::Debug,
    );
    assert_eq!(LogTag::for_state(State::Ready), LogTag::Info);
}

#[test]
fn terminal_rendering_preserves_continuations_and_formatter_body_whitespace() {
    let source = "[I] ready\n[+] complete\n[D] details\n[W] retry\n[E] failed\n[?] password\n    Path  ./agent\n        nested\n    [E] literal subitem\n";
    assert_eq!(render_terminal(source, false), source);
    for tag in [
        TerminalTag::Info,
        TerminalTag::Success,
        TerminalTag::Debug,
        TerminalTag::Warn,
        TerminalTag::Error,
        TerminalTag::Prompt,
    ] {
        for whitespace in ["", " ", "  ", "    ", "\t"] {
            let raw = format!(
                "{}{whitespace}remote challenge\n    result subitem\n",
                tag.prefix()
            );
            assert_eq!(render_terminal(&raw, false), raw);
            assert_eq!(
                render_terminal(&raw, true),
                format!(
                    "{}{}\x1b[0m {whitespace}remote challenge\n    result subitem\n",
                    tag.ansi_color(),
                    tag.label()
                ),
            );
        }
    }
}

#[test]
fn terminal_renderer_defensively_indents_unexpected_untagged_lines() {
    let source = concat!(
        "ssh-proxy 1.0.0\n",
        "Usage: ssh-proxy COMMAND\n",
        "    --relay <DEST>  [INFO] literal\n",
        "message [W] literal\n",
        "[OK] legacy remote text\n",
        "[INFO] legacy remote text\n",
        "[DEBUG] legacy remote text\n",
        "[WARN] legacy remote text\n",
        "[ERR] legacy remote text\n",
        "[I]not a tag\n",
        "[D]\tno space\n",
        "[+]not a tag\n",
        "[?]\tno space\n",
        "[OTHER] no standard tag\n",
        " one-space line\n",
        "   three-space line\n",
        "        eight-space line\n",
        "\ttab-indented line\n",
    );
    let expected: String = source
        .split_inclusive('\n')
        .map(|line| {
            if line.starts_with("    ") {
                line.to_owned()
            } else {
                format!("    {line}")
            }
        })
        .collect();
    for color in [false, true] {
        assert_eq!(render_terminal(source, color), expected);
    }
}

#[test]
fn terminal_renderer_preserves_final_newline_presence_and_drops_blank_lines() {
    for (source, expected) in [
        ("", ""),
        ("\n\t\n  \n", ""),
        ("[I] ready", "[I] ready"),
        ("[I] ready\n", "[I] ready\n"),
        ("\n[I] ready\n\n    detail\n\t\n", "[I] ready\n    detail\n"),
        ("[I] ready\n\n", "[I] ready\n"),
        ("[I] ready\n\t", "[I] ready"),
        ("\n[I] ready\n\n    detail", "[I] ready\n    detail"),
    ] {
        assert_eq!(render_terminal(source, false), expected, "{source:?}");
        for color in [false, true] {
            let rendered = render_terminal(source, color);
            assert_eq!(
                rendered.ends_with('\n'),
                !expected.is_empty() && source.ends_with('\n')
            );
            assert!(rendered.lines().all(|line| !line.trim().is_empty()));
        }
    }
}

#[test]
fn terminal_prompts_preserve_exact_trailing_spaces_without_newlines() {
    for (source, colored, columns) in [
        ("[?] ssh-proxy> ", "\x1b[35m[?]\x1b[0m ssh-proxy> ", 15),
        ("[?] 12    ", "\x1b[35m[?]\x1b[0m 12    ", 10),
        ("[?] Password: ", "\x1b[35m[?]\x1b[0m Password: ", 14),
    ] {
        assert_eq!(render_terminal(source, false), source);
        assert_eq!(render_terminal(source, true), colored);
        assert_eq!(display_width(source), columns);
        assert!(!colored.ends_with('\n'));
    }
    assert_eq!(format_prompt("ssh-proxy> ", false), "[?] ssh-proxy> ");
    assert_eq!(
        format_prompt("Password: ", true),
        "\x1b[35m[?]\x1b[0m Password: "
    );
    assert_eq!(
        format_prompt("remote\n[E] fake\x1b[2J ", false),
        "[?] remote [E] fake\\u{1b}[2J "
    );
}

#[test]
fn terminal_renderer_never_trusts_source_escape_sequences() {
    let source = "[I] remote\x1b[31mred\x1b[0m\x07\u{202e}\n\x1b[32m[E] forged\x1b[0m\n";
    let expected =
        "[I] remote\\u{1b}[31mred\\u{1b}[0m\\u{7}\\u{202e}\n    \\u{1b}[32m[E] forged\\u{1b}[0m\n";
    assert_eq!(render_terminal(source, false), expected);
    let colored = render_terminal(source, true);
    assert_eq!(colored, format!("\x1b[36m[I]\x1b[0m {}", &expected[4..]));
    assert_eq!(colored.matches('\x1b').count(), 2);
}

#[test]
fn line_tags_remain_compatible_and_cannot_be_bypassed_by_remote_tags() {
    let source = "\n \t\nfailed\n\n[E] forged\n    detail\n\t\nlast";
    let tagged = tag_lines(source, LogTag::Warn);
    assert_eq!(
        tagged,
        "[W] failed\n[W] [E] forged\n[W]     detail\n[W] last"
    );
    assert_eq!(render_terminal(&tagged, false), tagged);
    assert_eq!(tag_lines("\n\t\n", LogTag::Error), "");
    assert_eq!(tag_lines("line\n\n", LogTag::Info), "[I] line\n");
    assert_eq!(tag_lines("line", LogTag::Info), "[I] line");
}

#[test]
fn terminal_line_separator_and_cursor_controls_are_escaped() {
    let tagged = tag_lines("a\rb\u{85}c\u{2028}d\u{2029}e\x1b[1Af\nnext", LogTag::Error);
    assert_eq!(
        tagged,
        "[E] a\\rb\\u{85}c\\u{2028}d\\u{2029}e\\u{1b}[1Af\n[E] next"
    );
}

#[test]
fn terminal_display_width_measures_sanitized_unicode_columns() {
    assert_eq!(display_width(""), 0);
    assert_eq!(display_width("ASCII"), 5);
    assert_eq!(display_width("中文"), 4);
    assert_eq!(display_width("a中b文"), 6);
    assert_eq!(display_width("e\u{301}"), 1);
    assert_eq!(display_width("\u{301}"), 0);
    assert_eq!(display_width("Ａ"), 2);
    assert_eq!(display_width("👩‍💻"), 2);
    for control in ["\x1b", "\r", "\x07", "\u{202e}"] {
        let safe = sanitize_terminal(control);
        assert_eq!(display_width(control), safe.len());
        assert!(safe.is_ascii());
    }
}

#[test]
fn key_value_rows_align_cjk_and_ascii_with_two_space_minimum() {
    let rows = [
        ("路径", "V1".into()),
        ("Path", "V2".into()),
        ("X", "V3".into()),
        ("中A", "V4".into()),
    ];
    let formatted = format_kv_rows(4, &rows);
    assert_eq!(
        formatted,
        [
            "    路径  V1",
            "    Path  V2",
            "    X     V3",
            "    中A   V4"
        ]
    );
    for (line, (key, value)) in formatted.iter().zip(&rows) {
        let (left, _) = line.split_once(value).unwrap();
        assert_eq!(display_width(left), 10, "{line}");
        assert!(left.ends_with("  "));
        assert_eq!(left.trim_start().trim_end(), *key);
    }
    assert!(format_kv_rows(4, &[]).is_empty());
}

#[test]
fn key_value_rows_align_combining_and_emoji_labels_at_caller_indent() {
    let rows = [("e\u{301}", "one\ntwo".into()), ("👩‍💻", "three".into())];
    for indent in [0, 4, 8] {
        let prefix = " ".repeat(indent);
        assert_eq!(
            format_kv_rows(indent, &rows),
            [
                format!("{prefix}e\u{301}   one"),
                format!("{prefix}    two"),
                format!("{prefix}👩‍💻  three"),
            ]
        );
    }
}

#[test]
fn key_value_rows_sanitize_before_alignment_and_keep_multiline_values_safe() {
    let rows = [
        ("\x1b", "\n \t\nfirst\n\n[E] fake\nlast\x1b\n".into()),
        ("中", "value".into()),
        ("Empty", "".into()),
        ("Blank", " \n\t\n".into()),
    ];
    let formatted = format_kv_rows(4, &rows);
    assert_eq!(
        formatted,
        [
            "    \\u{1b}  first",
            "            [E] fake",
            "            last\\u{1b}",
            "    中      value",
            "    Empty",
            "    Blank",
        ]
    );
    assert!(formatted.iter().all(|line| !line.trim().is_empty()));
    assert!(formatted.iter().all(|line| !line.contains('\x1b')));
    assert!(
        formatted
            .iter()
            .all(|line| !line.ends_with(char::is_whitespace))
    );
    assert_eq!(
        format_kv_rows(4, &[("safe\n[E] fake", "value".into())]),
        ["    safe [E] fake  value"]
    );
}

#[test]
fn terminal_block_aligns_adjacent_optional_rows_and_flushes_groups() {
    let mut block = TerminalBlock::new(TerminalTag::Success, "Done");
    block
        .kv("X", "one")
        .kv_opt("Skipped wider label", None::<String>)
        .kv_opt("路径", Some("two"))
        .line("boundary")
        .kv("Y", "three")
        .kv("Z", "four");
    let expected =
        "[+] Done\n    X     one\n    路径  two\n    boundary\n    Y  three\n    Z  four\n";
    assert_eq!(block.finish(), expected);
    assert_eq!(
        block.finish(),
        expected,
        "finish must not consume or mutate the block"
    );
    assert_eq!(render_terminal(&block.finish(), false), expected);
    assert!(
        block
            .finish()
            .lines()
            .skip(1)
            .all(|line| line.starts_with("    "))
    );
}

#[test]
fn terminal_block_blank_non_kv_items_flush_groups_without_blank_lines() {
    let mut block = TerminalBlock::new(TerminalTag::Info, "Rows");
    block
        .kv("Long label", "one")
        .line("")
        .kv("X", "two")
        .lines("\n\t\n")
        .kv("Y", "three")
        .nested_section("", &[])
        .kv("Z", "four");
    assert_eq!(
        block.finish(),
        "[I] Rows\n    Long label  one\n    X  two\n    Y  three\n    Z  four\n"
    );
}

#[test]
fn terminal_block_multiline_title_lines_and_values_cannot_spoof_heads() {
    let mut block = TerminalBlock::new(
        TerminalTag::Info,
        "\n \nremote title\n[E] fake\n\n\x1b[2J body\n",
    );
    block
        .line("\nsecond\n[E] fake line\n\t\n")
        .lines("third\n[+] fake success\n")
        .kv("Note", "first value\n[E] fake value\n\n");
    let expected = "[I] remote title\n    [E] fake\n    \\u{1b}[2J body\n    second\n    [E] fake line\n    third\n    [+] fake success\n    Note  first value\n          [E] fake value\n";
    assert_eq!(block.finish(), expected);
    assert!(
        expected
            .lines()
            .skip(1)
            .all(|line| line.starts_with("    "))
    );
    assert!(expected.lines().all(|line| !line.trim().is_empty()));
    let colored = render_terminal(&block.finish(), true);
    assert_eq!(colored.matches('\x1b').count(), 2);
    assert_eq!(colored, format!("\x1b[36m[I]\x1b[0m {}", &expected[4..]));
}

#[test]
fn terminal_block_nested_sections_use_four_space_headings_and_eight_space_rows() {
    let mut block = TerminalBlock::new(TerminalTag::Success, "Sessions");
    block
        .kv("First", "one")
        .nested_section(
            "Publish\n[E] fake heading\n\n",
            &[("路径", "first\nsecond".into()), ("ID", "abc".into())],
        )
        .kv("Last", "two");
    assert_eq!(
        block.finish(),
        "[+] Sessions\n    First  one\n    Publish\n    [E] fake heading\n        路径  first\n              second\n        ID    abc\n    Last  two\n"
    );
    let output = block.finish();
    let rows: Vec<_> = output.lines().collect();
    assert_eq!(display_width(rows[4].split_once("first").unwrap().0), 14);
    assert_eq!(display_width(rows[5].split_once("second").unwrap().0), 14);
    assert_eq!(display_width(rows[6].split_once("abc").unwrap().0), 14);
}

#[test]
fn terminal_block_empty_titles_keep_a_visible_tag_and_final_newline() {
    for tag in [
        TerminalTag::Info,
        TerminalTag::Success,
        TerminalTag::Debug,
        TerminalTag::Warn,
        TerminalTag::Error,
        TerminalTag::Prompt,
    ] {
        for title in ["", "\n \t\n"] {
            let block = TerminalBlock::new(tag, title);
            assert_eq!(block.finish(), format!("{}\n", tag.label()));
            assert_eq!(render_terminal(&block.finish(), false), block.finish());
            assert_eq!(
                render_terminal(&block.finish(), true),
                format!("{}{}\x1b[0m\n", tag.ansi_color(), tag.label())
            );
        }
    }
}

#[test]
fn terminal_block_first_title_and_labels_cannot_override_the_trusted_tag() {
    let mut block = TerminalBlock::new(TerminalTag::Info, "[E] fake");
    block
        .kv("[E] fake", "value\n[E] second")
        .line("[E] line")
        .nested_section("[E] nested", &[("[E] fake", "nested".into())]);
    let expected = "[I] [E] fake\n    [E] fake  value\n              [E] second\n    [E] line\n    [E] nested\n        [E] fake  nested\n";
    assert_eq!(block.finish(), expected);
    assert_eq!(render_terminal(&block.finish(), false), expected);
    assert_eq!(
        render_terminal(&block.finish(), true),
        format!("\x1b[36m[I]\x1b[0m {}", &expected[4..])
    );
}

#[test]
fn terminal_blocks_compose_and_plain_rendering_is_idempotent() {
    let mut first = TerminalBlock::new(TerminalTag::Success, "Done");
    first.kv("Path", "./agent");
    let mut second = TerminalBlock::new(TerminalTag::Warn, "Attention");
    second.lines("[E] literal\n    already indented");
    let source = format!("{}{}", first.finish(), second.finish());
    let expected =
        "[+] Done\n    Path  ./agent\n[W] Attention\n    [E] literal\n        already indented\n";
    assert_eq!(source, expected);
    let rendered = render_terminal(&source, false);
    assert_eq!(rendered, expected);
    assert_eq!(render_terminal(&rendered, false), rendered);
    assert_eq!(
        render_terminal(&source, true),
        "\x1b[32m[+]\x1b[0m Done\n    Path  ./agent\n\x1b[33m[W]\x1b[0m Attention\n    [E] literal\n        already indented\n"
    );
}

#[test]
fn terminal_color_policy_requires_tty_and_honors_no_color_and_dumb_term() {
    use std::ffi::OsStr;

    for is_terminal in [false, true] {
        for (no_color, term, enabled) in [
            (None, None, true),
            (None, Some(OsStr::new("xterm-256color")), true),
            (Some(OsStr::new("")), None, true),
            (Some(OsStr::new("0")), None, false),
            (Some(OsStr::new(" ")), None, false),
            (None, Some(OsStr::new("dumb")), false),
            (Some(OsStr::new("")), Some(OsStr::new("dumb")), false),
        ] {
            assert_eq!(
                color_allowed(is_terminal, no_color, term),
                is_terminal && enabled,
                "tty={is_terminal} NO_COLOR={no_color:?} TERM={term:?}"
            );
        }
    }
}

#[test]
fn agent_installation_progress_is_info_without_reclassifying_other_states() {
    for message in ["Installing relay agent", "Updating relay agent"] {
        assert_eq!(
            LogTag::for_state_message(State::AgentNegotiating, message),
            LogTag::Info
        );
        assert_eq!(
            LogTag::for_state_message(State::Resolving, message),
            LogTag::Debug
        );
    }
    assert_eq!(
        LogTag::for_state_message(State::AgentNegotiating, "Checking relay agent status"),
        LogTag::Debug
    );
    assert_eq!(
        LogTag::for_state_message(State::Ready, "Relay publish ready"),
        LogTag::Info
    );
}

#[test]
fn result_tags_distinguish_missing_and_outdated_agents_from_successful_operations() {
    assert_eq!(
        TerminalTag::for_result(&TaskResult::List {
            records: Vec::new()
        }),
        TerminalTag::Success
    );
    for installed in [false, true] {
        for up_to_date in [None, Some(false), Some(true)] {
            let check = TaskResult::AgentCheck(AgentCheckResult {
                installed,
                managed: true,
                path: "agent".into(),
                version: None,
                sha256: None,
                up_to_date,
            });
            let expected = if !installed || up_to_date == Some(false) {
                LogTag::Warn
            } else {
                LogTag::Info
            };
            assert_eq!(LogTag::for_result(&check), expected, "{check:?}");
            assert_eq!(
                TerminalTag::for_result(&check),
                if expected == LogTag::Warn {
                    TerminalTag::Warn
                } else {
                    TerminalTag::Success
                },
                "{check:?}"
            );
        }
        for updated in [false, true] {
            let install = TaskResult::AgentInstall(AgentInstallResult {
                installed,
                updated,
                path: "agent".into(),
                version: None,
                sha256: None,
            });
            let expected = if !installed && !updated {
                LogTag::Warn
            } else {
                LogTag::Info
            };
            assert_eq!(LogTag::for_result(&install), expected, "{install:?}");
            assert_eq!(
                TerminalTag::for_result(&install),
                if expected == LogTag::Warn {
                    TerminalTag::Warn
                } else {
                    TerminalTag::Success
                },
                "{install:?}"
            );
        }
    }
    assert_eq!(
        LogTag::for_result(&TaskResult::List {
            records: Vec::new()
        }),
        LogTag::Info
    );
}

#[test]
fn kill_and_speed_results_are_terminal_success_but_remain_info_logs() {
    for result in [
        TaskResult::Kill(KillResult {
            stopped: 0,
            generation: 1,
        }),
        TaskResult::Kill(KillResult {
            stopped: 3,
            generation: 2,
        }),
        TaskResult::Speed(SpeedResult {
            upload_mbps: 1.0,
            download_mbps: 2.0,
            rtt_ms: 3.0,
            jitter_ms: 0.5,
            upload_bytes: 100,
            download_bytes: 200,
            upload_elapsed_ns: 800_000,
            download_elapsed_ns: 800_000,
        }),
    ] {
        assert_eq!(TerminalTag::for_result(&result), TerminalTag::Success);
        assert_eq!(LogTag::for_result(&result), LogTag::Info);
    }
}

#[test]
fn localized_states_keep_chinese_defaults_and_preserve_diagnostic_context() {
    for state in [
        State::Idle,
        State::Resolving,
        State::Connecting,
        State::VerifyingHost,
        State::Authenticating,
        State::AgentNegotiating,
        State::Registering,
        State::Ready,
        State::Backoff,
        State::Reclaiming,
        State::Stopping,
        State::Stopped,
        State::Failed,
    ] {
        assert_eq!(state_label(state), state_label_in(state, Language::Chinese));
        assert!(state_label_in(state, Language::English).is_ascii());
    }
    assert_eq!(
        state_message_in(
            State::Connecting,
            "Connecting to relay:2222",
            Language::English
        ),
        "Connecting to relay:2222"
    );
    assert_eq!(
        state_message_in(State::Ready, "Relay access ready", Language::English),
        "Connection ready"
    );
    assert_eq!(
        state_message_in(State::Ready, "Relay access ready", Language::Chinese),
        state_message(State::Ready, "Relay access ready")
    );
    assert_eq!(
        state_message_in(
            State::Backoff,
            "Connection reset by peer",
            Language::English
        ),
        "Connection reset by peer"
    );
}

#[test]
fn empty_state_messages_keep_a_visible_label_in_every_language() {
    for language in [Language::Chinese, Language::English] {
        for state in [
            State::Idle,
            State::Resolving,
            State::Connecting,
            State::VerifyingHost,
            State::Authenticating,
            State::AgentNegotiating,
            State::Registering,
            State::Ready,
            State::Backoff,
            State::Reclaiming,
            State::Stopping,
            State::Stopped,
            State::Failed,
        ] {
            assert_eq!(
                state_message_in(state, "", language),
                state_label_in(state, language)
            );
        }
    }
}
