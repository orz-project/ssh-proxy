//! Block-oriented human output with line-safe continuations and tag-only colors.

use super::{LogTag, sanitize_terminal};
use ssh_proxy_core::{State, TaskResult};
use std::{ffi::OsStr, io::IsTerminal};
use unicode_width::UnicodeWidthStr;

/// Terminal-only presentation tags, independent of file and WebUI log levels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalTag {
    Info,
    Success,
    Debug,
    Warn,
    Error,
    Prompt,
}

impl TerminalTag {
    pub fn label(self) -> &'static str {
        match self {
            Self::Info => "[I]",
            Self::Success => "[+]",
            Self::Debug => "[D]",
            Self::Warn => "[W]",
            Self::Error => "[E]",
            Self::Prompt => "[?]",
        }
    }

    /// A four-column plain-text prefix with one separator space.
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Info => "[I] ",
            Self::Success => "[+] ",
            Self::Debug => "[D] ",
            Self::Warn => "[W] ",
            Self::Error => "[E] ",
            Self::Prompt => "[?] ",
        }
    }

    pub fn ansi_color(self) -> &'static str {
        match self {
            Self::Info => "\x1b[36m",
            Self::Success => "\x1b[32m",
            Self::Debug => "\x1b[90m",
            Self::Warn => "\x1b[33m",
            Self::Error => "\x1b[31m",
            Self::Prompt => "\x1b[35m",
        }
    }

    pub fn for_state(state: State) -> Self {
        match state {
            State::Ready => Self::Success,
            State::Stopped | State::Connecting => Self::Info,
            State::Backoff | State::Reclaiming => Self::Warn,
            State::Failed => Self::Error,
            _ => Self::Debug,
        }
    }

    pub fn for_state_message(state: State, message: &str) -> Self {
        if state == State::AgentNegotiating
            && matches!(message, "Installing relay agent" | "Updating relay agent")
        {
            Self::Info
        } else {
            Self::for_state(state)
        }
    }

    pub fn for_result(result: &TaskResult) -> Self {
        match result {
            TaskResult::AgentCheck(check)
                if !check.installed || check.up_to_date == Some(false) =>
            {
                Self::Warn
            }
            TaskResult::AgentInstall(install) if !install.installed && !install.updated => {
                Self::Warn
            }
            _ => Self::Success,
        }
    }
}

impl From<LogTag> for TerminalTag {
    fn from(tag: LogTag) -> Self {
        match tag {
            LogTag::Info => Self::Info,
            LogTag::Debug => Self::Debug,
            LogTag::Warn => Self::Warn,
            LogTag::Error => Self::Error,
        }
    }
}

/// Measure visible columns after escaping untrusted terminal controls.
pub fn display_width(text: &str) -> usize {
    UnicodeWidthStr::width(sanitize_terminal(text).as_str())
}

/// Align colon-free key/value rows by Unicode display width. Multiline values
/// continue under the value column, and empty values leave no trailing spaces.
pub fn format_kv_rows(indent: usize, rows: &[(&str, String)]) -> Vec<String> {
    let rows: Vec<_> = rows
        .iter()
        .map(|(key, value)| {
            // Labels belong to one physical row, even if a caller supplies an
            // untrusted multiline label. Values retain safe continuation lines.
            (
                sanitize_terminal(key).replace('\n', " "),
                sanitize_terminal(value),
            )
        })
        .collect();
    let max_key_width = rows
        .iter()
        .map(|(key, _)| display_width(key))
        .max()
        .unwrap_or(0);
    let indent_spaces = " ".repeat(indent);
    let value_indent = " ".repeat(indent + max_key_width + 2);
    let mut formatted = Vec::new();
    for (key, value) in rows {
        let mut values = value.split('\n').filter(|line| !line.trim().is_empty());
        if let Some(first) = values.next() {
            let padding = " ".repeat(max_key_width - display_width(&key) + 2);
            formatted.push(format!("{indent_spaces}{key}{padding}{first}"));
            formatted.extend(values.map(|line| format!("{value_indent}{line}")));
        } else {
            // Empty values must not leave either alignment padding or label
            // whitespace at the end of the physical row.
            formatted.push(format!("{indent_spaces}{}", key.trim_end()));
        }
    }
    formatted
}

#[derive(Clone, Debug)]
enum BlockItem {
    GroupEnd,
    Line(String),
    Kv(String, String),
}

/// A trusted column-zero title followed by four-space continuations. Adjacent
/// key/value items share one alignment group; other items delimit those groups.
#[derive(Clone, Debug)]
pub struct TerminalBlock {
    items: Vec<BlockItem>,
}

impl TerminalBlock {
    pub fn new(tag: TerminalTag, title: &str) -> Self {
        let safe = sanitize_terminal(title);
        let mut lines = safe.split('\n').filter(|line| !line.trim().is_empty());
        let head = match lines.next() {
            Some(first) => format!("{}{first}", tag.prefix()),
            None => tag.label().to_owned(),
        };
        let mut items = vec![BlockItem::Line(head)];
        items.extend(lines.map(|line| BlockItem::Line(format!("    {line}"))));
        Self { items }
    }

    pub fn kv(&mut self, label: impl Into<String>, value: impl Into<String>) -> &mut Self {
        self.items.push(BlockItem::Kv(label.into(), value.into()));
        self
    }

    pub fn kv_opt(
        &mut self,
        label: impl Into<String>,
        value: Option<impl Into<String>>,
    ) -> &mut Self {
        if let Some(value) = value {
            self.kv(label, value);
        }
        self
    }

    /// Add safe four-space continuation lines, omitting whitespace-only lines.
    pub fn line(&mut self, text: impl Into<String>) -> &mut Self {
        self.lines(&text.into())
    }

    /// Add safe four-space continuation lines, omitting whitespace-only lines.
    pub fn lines(&mut self, text: &str) -> &mut Self {
        self.items.push(BlockItem::GroupEnd);
        let safe = sanitize_terminal(text);
        self.items.extend(
            safe.split('\n')
                .filter(|line| !line.trim().is_empty())
                .map(|line| BlockItem::Line(format!("    {line}"))),
        );
        self
    }

    /// Add a four-space heading and eight-space aligned key/value rows.
    pub fn nested_section(
        &mut self,
        heading: impl Into<String>,
        rows: &[(&str, String)],
    ) -> &mut Self {
        self.line(heading);
        self.items
            .extend(format_kv_rows(8, rows).into_iter().map(BlockItem::Line));
        self
    }

    /// Render the block without ANSI colors, always ending in a newline.
    pub fn finish(&self) -> String {
        let mut rendered = String::new();
        let mut items = self.items.iter().peekable();
        while let Some(item) = items.next() {
            match item {
                BlockItem::GroupEnd => {}
                BlockItem::Line(line) => {
                    if !line.trim().is_empty() {
                        rendered.push_str(line);
                        rendered.push('\n');
                    }
                }
                BlockItem::Kv(label, value) => {
                    let mut rows = vec![(label.as_str(), value.clone())];
                    while let Some(BlockItem::Kv(label, value)) = items.peek() {
                        rows.push((label.as_str(), value.clone()));
                        items.next();
                    }
                    for line in format_kv_rows(4, &rows) {
                        if !line.trim().is_empty() {
                            rendered.push_str(&line);
                            rendered.push('\n');
                        }
                    }
                }
            }
        }
        rendered
    }
}

/// Format a prompt body without appending a newline or trimming its trailing
/// spaces. Embedded newlines become spaces so they cannot create extra heads.
pub fn format_prompt(prompt: &str, color: bool) -> String {
    let safe = sanitize_terminal(prompt).replace('\n', " ");
    render_terminal(&format!("{}{safe}", TerminalTag::Prompt.prefix()), color)
}

/// Tag each nonblank line with a trusted severity. Remote tag-like text remains
/// body text, not a severity override. Preserve indentation and the final line
/// terminator; discard whitespace-only lines rather than emitting untagged gaps.
/// JSON and protocol output must bypass all human-output helpers.
pub fn tag_lines(text: &str, tag: LogTag) -> String {
    let safe = sanitize_terminal(text);
    let mut tagged = String::with_capacity(safe.len());
    for line in safe.split_inclusive('\n') {
        if !line.trim().is_empty() {
            tagged.push_str(tag.prefix());
            tagged.push_str(line);
        }
    }
    tagged
}

/// Render once at the final human-output boundary. Only trusted column-zero
/// tags are colored, never their separator or body. Four-space continuations
/// stay untagged; unexpected column-zero text is defensively indented.
/// Whitespace-only lines are omitted, preserving the input's final-newline
/// presence whenever any nonblank output remains. Do not re-render ANSI output.
pub fn render_terminal(text: &str, color: bool) -> String {
    let safe = sanitize_terminal(text);
    let mut rendered = Vec::new();
    for line in safe.split('\n').filter(|line| !line.trim().is_empty()) {
        let tagged = [
            TerminalTag::Info,
            TerminalTag::Success,
            TerminalTag::Debug,
            TerminalTag::Warn,
            TerminalTag::Error,
            TerminalTag::Prompt,
        ]
        .into_iter()
        .find_map(|tag| {
            line.strip_prefix(tag.prefix())
                .map(|body| (tag, Some(body)))
                // Empty block titles have a bare label rather than whitespace.
                .or_else(|| (line == tag.label()).then_some((tag, None)))
        });
        let line = match tagged {
            Some((tag, body)) if color => {
                let mut line = format!("{}{}\x1b[0m", tag.ansi_color(), tag.label());
                if let Some(body) = body {
                    line.push(' ');
                    line.push_str(body);
                }
                line
            }
            Some(_) => line.to_owned(),
            None if line.starts_with("    ") => line.to_owned(),
            None => format!("    {line}"),
        };
        rendered.push(line);
    }
    let mut rendered = rendered.join("\n");
    if !rendered.is_empty() && safe.ends_with('\n') {
        rendered.push('\n');
    }
    rendered
}

pub fn stdout_color() -> bool {
    terminal_color(std::io::stdout().is_terminal(), false)
}

pub fn stderr_color() -> bool {
    terminal_color(std::io::stderr().is_terminal(), true)
}

pub(crate) fn color_allowed(
    is_terminal: bool,
    no_color: Option<&OsStr>,
    term: Option<&OsStr>,
) -> bool {
    is_terminal && no_color.is_none_or(OsStr::is_empty) && term != Some(OsStr::new("dumb"))
}

fn terminal_color(is_terminal: bool, stderr: bool) -> bool {
    if !color_allowed(
        is_terminal,
        std::env::var_os("NO_COLOR").as_deref(),
        std::env::var_os("TERM").as_deref(),
    ) {
        return false;
    }
    #[cfg(windows)]
    {
        windows::enable_color(stderr)
    }
    #[cfg(not(windows))]
    {
        let _ = stderr;
        true
    }
}

#[cfg(windows)]
mod windows {
    use std::ffi::c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        #[link_name = "GetStdHandle"]
        fn get_std_handle(which: u32) -> *mut c_void;
        #[link_name = "GetConsoleMode"]
        fn get_console_mode(handle: *mut c_void, mode: *mut u32) -> i32;
        #[link_name = "SetConsoleMode"]
        fn set_console_mode(handle: *mut c_void, mode: u32) -> i32;
    }

    pub(super) fn enable_color(stderr: bool) -> bool {
        const STD_OUTPUT_HANDLE: u32 = -11_i32 as u32;
        const STD_ERROR_HANDLE: u32 = -12_i32 as u32;
        const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x0004;
        let which = if stderr {
            STD_ERROR_HANDLE
        } else {
            STD_OUTPUT_HANDLE
        };
        // SAFETY: The handle is obtained from Windows and checked before use;
        // GetConsoleMode receives a live writable u32. No handle is owned here.
        unsafe {
            let handle = get_std_handle(which);
            if handle.is_null() || handle == -1_isize as *mut c_void {
                return false;
            }
            let mut mode = 0;
            if get_console_mode(handle, &mut mode) == 0 {
                return false;
            }
            mode & ENABLE_VIRTUAL_TERMINAL_PROCESSING != 0
                || set_console_mode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0
        }
    }
}
