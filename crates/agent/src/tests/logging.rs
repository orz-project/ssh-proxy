use crate::logging::{Tag, color_allowed, render_message};
use std::ffi::OsStr;

#[test]
fn relay_log_tags_align_messages_at_column_four() {
    assert_eq!(render_message(Tag::Info, "version", false), "[I] version");
    assert_eq!(render_message(Tag::Warn, "limit", false), "[W] limit");
    assert_eq!(render_message(Tag::Error, "failure", false), "[E] failure");
}

#[test]
fn relay_log_continuations_preserve_or_add_four_space_indentation() {
    let message = "head\nunindented\n one\n  two\n   three\n    four\n        eight\n\ttab";
    let body = "head\n    unindented\n     one\n      two\n       three\n    four\n        eight\n    \ttab";
    for (tag, label) in [(Tag::Info, "[I]"), (Tag::Warn, "[W]"), (Tag::Error, "[E]")] {
        assert_eq!(
            render_message(tag, message, false),
            format!("{label} {body}")
        );
    }
    assert_eq!(
        render_message(Tag::Info, "    head\n    detail", false),
        "[I]     head\n    detail"
    );
}

#[test]
fn relay_log_colors_only_style_tags_and_escape_untrusted_controls() {
    let message = "remote\x1b[31m\r\x07\u{202e}\n    detail\tvalue";
    let first = "remote\\u{1b}[31m\\r\\u{7}\\u{202e}";
    let second = "    detail\tvalue";
    for (tag, label, color) in [
        (Tag::Info, "[I]", "36"),
        (Tag::Warn, "[W]", "33"),
        (Tag::Error, "[E]", "31"),
    ] {
        assert_eq!(
            render_message(tag, message, false),
            format!("{label} {first}\n{second}")
        );
        let colored = render_message(tag, message, true);
        let prefix = format!("\x1b[{color}m{label}\x1b[0m ");
        assert_eq!(colored, format!("{prefix}{first}\n{second}"));
        assert_eq!(colored.matches('\x1b').count(), 2);
        assert!(!colored.contains("\x1b[1m"));
        assert!(!colored.contains("\x1b[2m"));
    }
}

#[test]
fn relay_multiline_messages_drop_blank_lines_without_repeating_the_head_tag() {
    let message = "\n\nfirst\n \t \n    detail\n\u{2028}\u{2029}\n";
    assert_eq!(
        render_message(Tag::Error, message, false),
        "[E] first\n    detail\n    \\u{2028}\\u{2029}"
    );
    for message in ["", " ", "\n \t \n", "\u{a0}\n\u{2003}\t\n"] {
        for color in [false, true] {
            assert_eq!(render_message(Tag::Error, message, color), "");
        }
    }
}

#[test]
fn relay_multiline_messages_cannot_spoof_a_tag_at_column_zero() {
    let message = "first\n[E] forged\n\x1b[31m[E] forged\n\r[E] forged\n    [W] forged";
    assert_eq!(
        render_message(Tag::Info, message, false),
        "[I] first\n    [E] forged\n    \\u{1b}[31m[E] forged\n    \\r[E] forged\n    [W] forged"
    );
}

#[test]
fn relay_control_sanitization_preserves_existing_escape_semantics() {
    let message = "head\n\0\x08\x7f\u{85}\u{2028}\u{2029}\u{202a}\u{202b}\u{202c}\u{202d}\u{202e}\u{2066}\u{2067}\u{2068}\u{2069}";
    assert_eq!(
        render_message(Tag::Error, message, false),
        "[E] head\n    \\u{0}\\u{8}\\u{7f}\\u{85}\\u{2028}\\u{2029}\\u{202a}\\u{202b}\\u{202c}\\u{202d}\\u{202e}\\u{2066}\\u{2067}\\u{2068}\\u{2069}"
    );
}

#[test]
fn relay_rendering_leaves_the_single_final_newline_to_the_output_caller() {
    for message in ["version", "version\n", "version\n\n"] {
        assert_eq!(render_message(Tag::Info, message, false), "[I] version");
    }
    assert_eq!(
        render_message(Tag::Info, "version\ndetail\n\n", false),
        "[I] version\n    detail"
    );
}

#[test]
fn relay_color_policy_requires_a_terminal_and_honors_environment_controls() {
    for terminal in [false, true] {
        for (no_color, term, enabled) in [
            (None, None, true),
            (None, Some(OsStr::new("")), true),
            (None, Some(OsStr::new("xterm-256color")), true),
            (Some(OsStr::new("")), Some(OsStr::new("xterm")), true),
            (Some(OsStr::new("1")), Some(OsStr::new("xterm")), false),
            (Some(OsStr::new("0")), None, false),
            (Some(OsStr::new(" ")), None, false),
            (None, Some(OsStr::new("dumb")), false),
        ] {
            assert_eq!(color_allowed(terminal, no_color, term), terminal && enabled);
        }
    }
}
