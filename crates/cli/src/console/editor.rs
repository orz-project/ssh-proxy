//! Terminal editing is restricted to the application's own command prompt.

use super::{Read, completion};
use crate::{args, locale::Language, output};
use rustyline::{
    Changeset, Cmd, CompletionType, ConditionalEventHandler, Config, Context, Editor, Event,
    EventContext, EventHandler, Helper, KeyCode, KeyEvent, Modifiers, RepeatCount,
    completion::{Completer, Pair},
    config::ColorMode,
    error::ReadlineError,
    highlight::Highlighter,
    hint::Hinter,
    history::MemHistory,
    line_buffer::LineBuffer,
    validate::Validator,
};
use ssh_proxy_app::diagnostic::{LocalizedError, LocalizedText};
use ssh_proxy_app::errors::EXIT_SIGINT;
use ssh_proxy_app::presentation::stdout_color;
use std::{
    borrow::Cow,
    io,
    sync::{Arc, Mutex},
};

pub(crate) const COMMAND_HISTORY_LIMIT: usize = 500;

pub(crate) fn command_prompt(color: bool) -> String {
    output::render_terminal("[?] ssh-proxy> ", color)
}

pub(crate) fn numeric_prompt(prompt: &str, color: bool) -> Option<String> {
    let number = prompt.strip_prefix("(arg: ")?.strip_suffix(") ")?;
    number.parse::<i16>().ok()?;
    // Rustyline computes its layout from the original ASCII prompt before
    // highlighting. Replace, rather than prepend, so both have n.len() + 8
    // visible columns and the editing cursor remains correctly positioned.
    Some(output::render_terminal(&format!("[?] {number}    "), color))
}

fn unsafe_terminal_character(character: char) -> bool {
    character.is_control() || matches!(character, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

pub(crate) struct CommandHelper {
    command: clap::Command,
}

impl CommandHelper {
    pub(crate) fn new(language: Language) -> Self {
        let mut command = args::command_for_language(language);
        command.build();
        Self { command }
    }
}

impl Completer for CommandHelper {
    type Candidate = Pair;

    fn complete(
        &self,
        line: &str,
        position: usize,
        _context: &Context<'_>,
    ) -> rustyline::Result<(usize, Vec<Pair>)> {
        let (start, candidates) = completion::complete(line, position, &self.command);
        let candidates = candidates
            .into_iter()
            // Local filenames must never inject terminal control sequences.
            .filter(|candidate| !candidate.replacement.chars().any(unsafe_terminal_character))
            .map(|candidate| Pair {
                display: output::sanitize_terminal(&candidate.display),
                replacement: candidate.replacement,
            })
            .collect();
        Ok((start, candidates))
    }

    fn update(&self, line: &mut LineBuffer, start: usize, elected: &str, changes: &mut Changeset) {
        // Replacing only up to the cursor would duplicate the rest of a token
        // when completing in the middle of a command or quoted filename.
        let end = completion::token_end(line.as_str(), line.pos());
        line.replace(start..end, elected, changes);
    }
}

impl Hinter for CommandHelper {
    type Hint = String;
}
impl Highlighter for CommandHelper {
    fn highlight_prompt<'b, 's: 'b, 'p: 'b>(
        &'s self,
        prompt: &'p str,
        default: bool,
    ) -> Cow<'b, str> {
        if !default && let Some(prompt) = numeric_prompt(prompt, stdout_color()) {
            Cow::Owned(prompt)
        } else {
            Cow::Borrowed(prompt)
        }
    }
}
impl Validator for CommandHelper {}
impl Helper for CommandHelper {}

/// Keep pasted/quoted characters out of Rustyline's line buffer until they have
/// been made single-line. A highlighter cannot do this safely: its displayed
/// text must have the same width and cursor positions as the buffer it renders.
#[derive(Default)]
pub(crate) struct SingleLineInput {
    paste: Option<SingleLineText>,
    // A pending quoted character is either valid (true) or discarded (false).
    quoted: Option<bool>,
}

#[derive(Default)]
struct SingleLineText {
    text: String,
    carriage_return: bool,
    invalid: bool,
}

impl SingleLineText {
    fn invalidate(&mut self) {
        self.invalid = true;
        self.text = String::new();
    }

    fn push(&mut self, character: char) {
        if self.invalid {
            return;
        }
        // Treat CRLF as one separator, including when the input event stream
        // splits it into two keys. Other line separators cannot enter history
        // or be interpreted as a second command either.
        if character == '\n' && self.carriage_return {
            self.carriage_return = false;
            return;
        }
        self.carriage_return = character == '\r';
        if matches!(character, '\r' | '\n' | '\u{85}' | '\u{2028}' | '\u{2029}') {
            self.text.push(' ');
        } else if character == '\t' || !unsafe_terminal_character(character) {
            self.text.push(character);
        } else {
            // Literal terminal controls are inert text, never renderer input.
            self.text
                .push_str(&output::sanitize_terminal(&character.to_string()));
        }
    }

    fn push_key(&mut self, key: KeyEvent) {
        match key {
            KeyEvent(KeyCode::Enter, _) => self.push('\r'),
            KeyEvent(KeyCode::Tab, _) => self.push('\t'),
            KeyEvent(KeyCode::Backspace, _) => self.push('\u{7f}'),
            KeyEvent(KeyCode::Null, _) => self.push(' '),
            KeyEvent(KeyCode::Char(character), modifiers) => {
                let character =
                    if modifiers.contains(Modifiers::CTRL) && ('@'..='_').contains(&character) {
                        char::from(character as u8 - b'@')
                    } else {
                        character
                    };
                self.push(character);
            }
            // Unsupported terminal sequences in a paste must not invoke an
            // editing command, move the cursor, or produce a terminal escape.
            _ => {}
        }
    }
}

pub(crate) fn single_line_text(text: &str) -> String {
    let mut line = SingleLineText::default();
    for character in text.chars() {
        line.push(character);
    }
    line.text
}

impl SingleLineInput {
    #[cfg(test)]
    pub(crate) fn pending_paste_len(&self) -> Option<usize> {
        self.paste.as_ref().map(|paste| paste.text.len())
    }

    #[cfg(test)]
    pub(crate) fn handle_key(&mut self, key: KeyEvent) -> Option<Cmd> {
        self.handle_event(key, 1, true)
    }

    pub(crate) fn handle_event(
        &mut self,
        key: KeyEvent,
        count: RepeatCount,
        positive: bool,
    ) -> Option<Cmd> {
        let valid_count = count == 1 && positive;
        if let Some(paste) = &mut self.paste {
            // Emacs parses Alt+digits before custom handlers, even inside a
            // paste. Never return repeatable Insert after such a sequence:
            // Rustyline would redo it with that count and amplify the buffer.
            if !valid_count {
                paste.invalidate();
            }
            if key == KeyEvent(KeyCode::BracketedPasteEnd, Modifiers::NONE) {
                let paste = self.paste.take().expect("active paste");
                return Some(if paste.invalid {
                    Cmd::Noop
                } else {
                    Cmd::Insert(1, paste.text)
                });
            }
            paste.push_key(key);
            return Some(Cmd::Noop);
        }
        if let Some(valid_quote) = self.quoted.take() {
            if !valid_quote || !valid_count {
                return Some(Cmd::Noop);
            }
            let mut text = SingleLineText::default();
            text.push_key(key);
            return Some(Cmd::Insert(1, text.text));
        }
        if key == KeyEvent(KeyCode::BracketedPasteStart, Modifiers::NONE) {
            let mut paste = SingleLineText::default();
            if !valid_count {
                paste.invalidate();
            }
            self.paste = Some(paste);
            return Some(Cmd::Noop);
        }
        if key == KeyEvent::ctrl('Q') || cfg!(unix) && key == KeyEvent::ctrl('V') {
            // Rustyline's QuotedInsert reads the next raw character itself,
            // bypassing event handlers and immediately echoing literal LF.
            self.quoted = Some(valid_count);
            return Some(Cmd::Noop);
        }
        #[cfg(windows)]
        if key == KeyEvent::ctrl('V') {
            if !valid_count {
                return Some(Cmd::Noop);
            }
            // The Windows clipboard path otherwise also bypasses handlers.
            return Some(Cmd::Insert(
                1,
                single_line_text(&clipboard_win::get_clipboard_string().unwrap_or_default()),
            ));
        }
        // Prefix searches retain the application's tagged prompt, unlike
        // Rustyline's built-in incremental-search prompt.
        if key == KeyEvent::ctrl('R') {
            return Some(Cmd::HistorySearchBackward);
        }
        if key == KeyEvent::ctrl('S') {
            return Some(Cmd::HistorySearchForward);
        }
        if let KeyEvent(KeyCode::Char(character), Modifiers::NONE) = key
            && unsafe_terminal_character(character)
        {
            return Some(Cmd::Insert(1, single_line_text(&character.to_string())));
        }
        None
    }
}

struct SingleLineHandler(Arc<Mutex<SingleLineInput>>);

impl ConditionalEventHandler for SingleLineHandler {
    fn handle(
        &self,
        event: &Event,
        count: RepeatCount,
        positive: bool,
        _context: &EventContext<'_>,
    ) -> Option<Cmd> {
        let key = *event.get(0)?;
        match self.0.lock() {
            Ok(mut input) => input.handle_event(key, count, positive),
            // Never fall through to unsafe raw insertion after a failure.
            Err(_) => Some(Cmd::Noop),
        }
    }
}

pub(crate) fn configuration() -> Config {
    Config::builder()
        .max_history_size(COMMAND_HISTORY_LIMIT)
        .expect("valid in-memory command history limit")
        .completion_type(CompletionType::Circular)
        .auto_add_history(false)
        .check_cursor_position(false)
        // Prompt normalization must run even under NO_COLOR. Forced only
        // enables the hooks: stdout_color() still exclusively controls SGR,
        // and the line/hint/candidate highlighters add no styling at all.
        .color_mode(ColorMode::Forced)
        .build()
}

/// One editor and bounded in-memory history per interactive session. The
/// authentication adapter never uses this editor or its history.
pub(crate) struct CommandEditor {
    editor: Editor<CommandHelper, MemHistory>,
    input: Arc<Mutex<SingleLineInput>>,
}

impl CommandEditor {
    pub(crate) fn new(language: Language) -> io::Result<Self> {
        let mut editor = Editor::with_config(configuration()).map_err(io::Error::other)?;
        editor.set_helper(Some(CommandHelper::new(language)));
        let input = Arc::new(Mutex::new(SingleLineInput::default()));
        editor.bind_sequence(
            Event::Any,
            EventHandler::Conditional(Box::new(SingleLineHandler(Arc::clone(&input)))),
        );
        Ok(Self { editor, input })
    }

    pub(crate) fn read(&mut self) -> io::Result<Read> {
        // A partial paste/quoted insertion never leaks into a later prompt.
        *self.input.lock().map_err(|_| {
            LocalizedError::into_io(
                io::ErrorKind::Other,
                LocalizedText::key("cli.console.editor_unavailable"),
            )
        })? = SingleLineInput::default();
        // Rustyline restores terminal mode before returning, even on EOF or
        // Ctrl+C. No raw-mode reader remains active while a command runs.
        let result = self.editor.readline(&command_prompt(stdout_color()));
        self.finish_read(result)
    }

    pub(crate) fn finish_read(&mut self, result: rustyline::Result<String>) -> io::Result<Read> {
        // Defense in depth for history and non-terminal readline fallbacks.
        // The event handler already normalizes before any terminal rendering.
        let result = result.map(|line| single_line_text(&line));
        // Record submitted command text before parsing, so invalid commands can
        // be recalled and fixed. Partial lines, blank lines and auth input are
        // never added; MemHistory handles consecutive duplicates and eviction.
        if let Ok(line) = &result
            && !line.trim().is_empty()
        {
            self.editor
                .add_history_entry(line.as_str())
                .map_err(io::Error::other)?;
        }
        read_result(result)
    }

    #[cfg(test)]
    pub(crate) fn history(&self) -> &MemHistory {
        self.editor.history()
    }
}

pub(crate) fn read_result(result: rustyline::Result<String>) -> io::Result<Read> {
    match result {
        Ok(line) => Ok(Read::Line(line)),
        Err(ReadlineError::Eof) => Ok(Read::End),
        Err(ReadlineError::Interrupted) => Ok(Read::Stopped(EXIT_SIGINT)),
        Err(ReadlineError::Io(error)) if error.kind() == io::ErrorKind::Interrupted => {
            Ok(Read::Stopped(EXIT_SIGINT))
        }
        Err(ReadlineError::Io(error)) => Err(error),
        Err(error) => Err(io::Error::other(error)),
    }
}
