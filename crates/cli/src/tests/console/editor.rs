use crate::{
    console::{Read, editor::*},
    locale::Language,
};
use rustyline::{
    Cmd, CompletionType, Context, KeyCode, KeyEvent, Modifiers, RepeatCount,
    completion::Completer,
    config::{ColorMode, HistoryDuplicates},
    error::ReadlineError,
    highlight::Highlighter,
    history::{History, MemHistory, SearchDirection},
};
use ssh_proxy_app::errors::EXIT_SIGINT;
use std::io;

#[test]
fn command_prompt_has_a_tag_with_optional_tag_only_color() {
    assert_eq!(command_prompt(false), "[?] ssh-proxy> ");
    assert_eq!(command_prompt(true), "\x1b[35m[?]\x1b[0m ssh-proxy> ");
}

#[test]
fn numeric_argument_prompt_keeps_exactly_the_original_visible_width() {
    for number in ["0", "1", "12", "32767", "-1", "-32768"] {
        let original = format!("(arg: {number}) ");
        let plain = numeric_prompt(&original, false).unwrap();
        assert_eq!(plain, format!("[?] {number}    "));
        assert_eq!(plain.len(), original.len());
        assert_eq!(
            numeric_prompt(&original, true).unwrap(),
            format!("\x1b[35m[?]\x1b[0m {number}    ")
        );
    }
    for other in ["[?] ssh-proxy> ", "(arg: word) ", "(arg: 99999) "] {
        assert_eq!(numeric_prompt(other, false), None);
    }
    let helper = CommandHelper::new(Language::English);
    assert_eq!(
        helper.highlight_prompt("[?] ssh-proxy> ", true),
        "[?] ssh-proxy> "
    );
    assert_eq!(helper.highlight_prompt("(arg: 1) ", true), "(arg: 1) ");
}

#[test]
fn bracketed_paste_is_normalized_before_any_text_can_be_rendered() {
    let mut input = SingleLineInput::default();
    assert_eq!(
        input.handle_key(KeyEvent(KeyCode::BracketedPasteStart, Modifiers::NONE)),
        Some(Cmd::Noop)
    );
    for character in "config\r\nshow\n--help\r\u{85}\u{2028}\u{2029}".chars() {
        assert_eq!(input.handle_key(KeyEvent::from(character)), Some(Cmd::Noop));
    }
    assert_eq!(
        input.handle_key(KeyEvent(KeyCode::BracketedPasteEnd, Modifiers::NONE)),
        Some(Cmd::Insert(1, "config show --help    ".into()))
    );
    assert_eq!(input.handle_key(KeyEvent::from('x')), None);
}

#[test]
fn paste_controls_never_execute_commands_or_move_the_cursor() {
    let mut input = SingleLineInput::default();
    input.handle_key(KeyEvent(KeyCode::BracketedPasteStart, Modifiers::NONE));
    for key in [
        KeyEvent::ctrl('A'),
        KeyEvent(KeyCode::Left, Modifiers::NONE),
        KeyEvent::ctrl('V'),
        KeyEvent::from('\n'),
    ] {
        assert_eq!(input.handle_key(key), Some(Cmd::Noop));
    }
    let Some(Cmd::Insert(1, text)) =
        input.handle_key(KeyEvent(KeyCode::BracketedPasteEnd, Modifiers::NONE))
    else {
        panic!("paste must be inserted once");
    };
    assert!(!text.chars().any(|character| character.is_control()));
    assert!(text.ends_with(' '));
}

#[test]
fn malformed_numeric_pastes_are_discarded_without_growing_or_repeating_text() {
    let start = KeyEvent(KeyCode::BracketedPasteStart, Modifiers::NONE);
    let end = KeyEvent(KeyCode::BracketedPasteEnd, Modifiers::NONE);
    for count in [0, 2, 9999, RepeatCount::MAX] {
        for invalid_at_start in [false, true] {
            let mut input = SingleLineInput::default();
            assert_eq!(
                input.handle_event(start, if invalid_at_start { count } else { 1 }, true),
                Some(Cmd::Noop)
            );
            for character in "help".chars() {
                assert_eq!(input.handle_key(KeyEvent::from(character)), Some(Cmd::Noop));
            }
            assert_eq!(
                input.handle_event(KeyEvent::from('x'), count, true),
                Some(Cmd::Noop)
            );
            for _ in 0..1000 {
                input.handle_key(KeyEvent::from('x'));
            }
            assert_eq!(input.pending_paste_len(), Some(0));
            assert_eq!(input.handle_event(end, 1, true), Some(Cmd::Noop));
            assert_eq!(input.handle_key(KeyEvent::from('h')), None);
            input.handle_key(start);
            input.handle_key(KeyEvent::from('x'));
            assert_eq!(input.handle_key(end), Some(Cmd::Insert(1, "x".into())));
        }
        let mut input = SingleLineInput::default();
        input.handle_key(start);
        input.handle_key(KeyEvent::from('x'));
        assert_eq!(input.handle_event(end, count, true), Some(Cmd::Noop));
        input.handle_event(KeyEvent::ctrl('Q'), count, true);
        assert_eq!(input.handle_key(KeyEvent::from('\n')), Some(Cmd::Noop));
        input.handle_key(KeyEvent::ctrl('Q'));
        assert_eq!(
            input.handle_event(KeyEvent::from('\n'), count, true),
            Some(Cmd::Noop)
        );
    }
}

#[test]
fn bidi_controls_are_inert_before_rendering_and_history_recording() {
    for character in ('\u{202a}'..='\u{202e}').chain('\u{2066}'..='\u{2069}') {
        let safe = single_line_text(&character.to_string());
        assert_eq!(safe, character.escape_default().to_string());
        let mut input = SingleLineInput::default();
        assert_eq!(
            input.handle_key(KeyEvent::from(character)),
            Some(Cmd::Insert(1, safe.clone()))
        );
        input.handle_key(KeyEvent(KeyCode::BracketedPasteStart, Modifiers::NONE));
        input.handle_key(KeyEvent::from(character));
        assert_eq!(
            input.handle_key(KeyEvent(KeyCode::BracketedPasteEnd, Modifiers::NONE)),
            Some(Cmd::Insert(1, safe))
        );
    }
}

#[test]
fn completion_never_inserts_filenames_with_bidi_controls() {
    struct Directory(std::path::PathBuf);
    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let directory = Directory(std::env::temp_dir().join(format!(
        "ssh-proxy-editor-bidi-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    )));
    std::fs::create_dir(&directory.0).unwrap();
    std::fs::write(directory.0.join("safe.json"), "{}").unwrap();
    for character in ('\u{202a}'..='\u{202e}').chain('\u{2066}'..='\u{2069}') {
        std::fs::write(directory.0.join(format!("unsafe{character}.json")), "{}").unwrap();
    }
    let helper = CommandHelper::new(Language::English);
    let history = MemHistory::new();
    let context = Context::new(&history);
    let line = format!("config show --config \"{}/", directory.0.display());
    let (_, candidates) = helper.complete(&line, line.len(), &context).unwrap();
    assert_eq!(candidates.len(), 1);
    assert!(candidates[0].replacement.contains("safe.json"));
    assert!(!candidates[0].replacement.contains("unsafe"));
}

#[test]
fn quoted_insert_newlines_are_spaces_and_ordinary_editing_still_uses_rustyline() {
    for quote in [KeyEvent::ctrl('Q'), KeyEvent::ctrl('V')] {
        if cfg!(windows) && quote == KeyEvent::ctrl('V') {
            continue;
        }
        let mut input = SingleLineInput::default();
        for character in ['\r', '\n', '\u{2028}', '\u{2029}'] {
            assert_eq!(input.handle_key(quote), Some(Cmd::Noop));
            assert_eq!(
                input.handle_key(KeyEvent::from(character)),
                Some(Cmd::Insert(1, " ".into()))
            );
        }
        assert_eq!(input.handle_key(KeyEvent::from('x')), None);
        assert_eq!(input.handle_key(KeyEvent::from('\t')), None);
        assert_eq!(input.handle_key(KeyEvent::from('\r')), None);
        assert_eq!(input.handle_key(KeyEvent::ctrl('A')), None);
        assert_eq!(
            input.handle_key(KeyEvent(KeyCode::Up, Modifiers::NONE)),
            None
        );
    }
}

#[test]
fn prefix_searches_keep_the_tagged_command_prompt() {
    let mut input = SingleLineInput::default();
    assert_eq!(
        input.handle_key(KeyEvent::ctrl('R')),
        Some(Cmd::HistorySearchBackward)
    );
    assert_eq!(
        input.handle_key(KeyEvent::ctrl('S')),
        Some(Cmd::HistorySearchForward)
    );
}

#[test]
fn history_defensively_normalizes_multiline_input_and_terminal_controls() {
    let mut editor = CommandEditor::new(Language::English).unwrap();
    assert!(matches!(
        editor.finish_read(Ok("config\r\nshow\n--help".into())).unwrap(),
        Read::Line(line) if line == "config show --help"
    ));
    assert_eq!(
        editor.history().into_iter().next().unwrap(),
        "config show --help"
    );
    assert_eq!(single_line_text("a\r\nb\rc\nd\u{2028}e"), "a b c d e");
    assert_eq!(single_line_text("a\t b"), "a\t b");
    assert!(!single_line_text("a\x1b\x00b").chars().any(char::is_control));
}

#[test]
fn helper_completes_from_the_same_localized_command_tree() {
    for language in [Language::Chinese, Language::English] {
        let helper = CommandHelper::new(language);
        let history = MemHistory::new();
        let context = Context::new(&history);
        for (line, start, expected) in [
            ("pub", 0, "publish"),
            ("agent ch", 6, "check"),
            ("config sh", 7, "show"),
            ("publish --loc", 8, "--local"),
            ("list --log-level d", 17, "debug"),
        ] {
            let (actual_start, candidates) = helper.complete(line, line.len(), &context).unwrap();
            assert_eq!(actual_start, start, "{line}");
            assert!(
                candidates
                    .iter()
                    .any(|candidate| candidate.replacement == expected),
                "{line}",
            );
        }
    }
}

#[test]
fn completion_cycles_candidates_with_bounded_manually_recorded_history() {
    let config = configuration();
    assert_eq!(config.completion_type(), CompletionType::Circular);
    assert!(!config.auto_add_history());
    assert!(!config.check_cursor_position());
    assert_eq!(config.color_mode(), ColorMode::Forced);
    assert_eq!(config.max_history_size(), COMMAND_HISTORY_LIMIT);
    assert_eq!(
        config.history_duplicates(),
        HistoryDuplicates::IgnoreConsecutive
    );
}

#[test]
fn command_editor_can_move_between_blocking_read_workers() {
    fn assert_send<T: Send>() {}
    assert_send::<CommandEditor>();
}

#[test]
fn submitted_commands_are_retained_including_invalid_commands_without_blank_or_duplicate_entries() {
    let mut editor = CommandEditor::new(Language::English).unwrap();
    for line in [
        "",
        " \t ",
        "list --relay office",
        "list --relay office",
        "not-a-command",
        "list --config \"unclosed",
    ] {
        assert!(
            matches!(editor.finish_read(Ok(line.into())).unwrap(), Read::Line(read) if read == line)
        );
    }
    let history: Vec<_> = editor.history().into_iter().map(String::as_str).collect();
    assert_eq!(
        history,
        [
            "list --relay office",
            "not-a-command",
            "list --config \"unclosed"
        ]
    );
}

#[test]
fn command_history_is_bounded_and_does_not_leak_between_sessions() {
    let mut editor = CommandEditor::new(Language::English).unwrap();
    for index in 0..COMMAND_HISTORY_LIMIT + 2 {
        editor
            .finish_read(Ok(format!("list --relay office-{index}")))
            .unwrap();
    }
    assert_eq!(editor.history().len(), COMMAND_HISTORY_LIMIT);
    assert_eq!(
        editor
            .history()
            .get(0, SearchDirection::Forward)
            .unwrap()
            .unwrap()
            .entry,
        "list --relay office-2"
    );
    assert_eq!(
        editor
            .history()
            .get(COMMAND_HISTORY_LIMIT - 1, SearchDirection::Forward)
            .unwrap()
            .unwrap()
            .entry,
        format!("list --relay office-{}", COMMAND_HISTORY_LIMIT + 1)
    );
    let next_session = CommandEditor::new(Language::English).unwrap();
    assert!(next_session.history().is_empty());
}

#[test]
fn incomplete_interrupted_or_failed_reads_never_enter_command_history() {
    let mut editor = CommandEditor::new(Language::English).unwrap();
    editor.finish_read(Ok("config show --json".into())).unwrap();
    for error in [
        ReadlineError::Interrupted,
        ReadlineError::Eof,
        ReadlineError::Io(io::ErrorKind::Interrupted.into()),
    ] {
        assert!(editor.finish_read(Err(error)).is_ok());
    }
    assert!(
        editor
            .finish_read(Err(ReadlineError::Io(io::Error::other("input closed"))))
            .is_err()
    );
    assert_eq!(editor.history().len(), 1);
    assert_eq!(
        editor
            .history()
            .get(0, SearchDirection::Forward)
            .unwrap()
            .unwrap()
            .entry,
        "config show --json"
    );
}

#[test]
fn completed_input_eof_and_interrupt_are_mapped_after_readline_returns() {
    assert!(matches!(
        read_result(Ok("list --relay office".into())).unwrap(),
        Read::Line(line) if line == "list --relay office"
    ));
    assert!(matches!(
        read_result(Err(ReadlineError::Eof)).unwrap(),
        Read::End
    ));
    for result in [
        Err(ReadlineError::Interrupted),
        Err(ReadlineError::Io(io::ErrorKind::Interrupted.into())),
    ] {
        assert!(matches!(
            read_result(result).unwrap(),
            Read::Stopped(EXIT_SIGINT)
        ));
    }
    let error =
        read_result(Err(ReadlineError::Io(io::Error::other("closed terminal")))).unwrap_err();
    assert_eq!(error.to_string(), "closed terminal");
}
