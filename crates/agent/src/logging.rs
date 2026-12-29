//! Relay diagnostics on stderr; only help/version invocations use human stdout.

use std::{ffi::OsStr, io::IsTerminal};

#[derive(Clone, Copy)]
pub(crate) enum Tag {
    Info,
    Warn,
    Error,
}

impl Tag {
    fn label(self) -> &'static str {
        match self {
            Self::Info => "[I]",
            Self::Warn => "[W]",
            Self::Error => "[E]",
        }
    }

    fn color(self) -> &'static str {
        match self {
            Self::Info => "\x1b[36m",
            Self::Warn => "\x1b[33m",
            Self::Error => "\x1b[31m",
        }
    }
}

pub fn info(message: &str) {
    let rendered = render_message(Tag::Info, message, terminal_color(false));
    if !rendered.is_empty() {
        println!("{rendered}");
    }
}

pub fn warn(message: &str) {
    let rendered = render_message(Tag::Warn, message, terminal_color(true));
    if !rendered.is_empty() {
        eprintln!("{rendered}");
    }
}

pub fn error(message: &str) {
    let rendered = render_message(Tag::Error, message, terminal_color(true));
    if !rendered.is_empty() {
        eprintln!("{rendered}");
    }
}

pub(crate) fn render_message(tag: Tag, message: &str, color: bool) -> String {
    let mut safe = String::with_capacity(message.len());
    for character in message.chars() {
        if (character.is_control() && !matches!(character, '\n' | '\t'))
            || matches!(character, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            safe.extend(character.escape_default());
        } else {
            safe.push(character);
        }
    }
    let prefix = if color {
        format!("{}{}\x1b[0m ", tag.color(), tag.label())
    } else {
        format!("{} ", tag.label())
    };
    safe.split('\n')
        .filter(|line| !line.trim().is_empty())
        .enumerate()
        .map(|(index, line)| {
            if index == 0 {
                format!("{prefix}{line}")
            } else if line.starts_with("    ") {
                line.to_owned()
            } else {
                format!("    {line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn color_allowed(
    is_terminal: bool,
    no_color: Option<&OsStr>,
    term: Option<&OsStr>,
) -> bool {
    is_terminal && no_color.is_none_or(OsStr::is_empty) && term != Some(OsStr::new("dumb"))
}

fn terminal_color(stderr: bool) -> bool {
    let allowed = color_allowed(
        if stderr {
            std::io::stderr().is_terminal()
        } else {
            std::io::stdout().is_terminal()
        },
        std::env::var_os("NO_COLOR").as_deref(),
        std::env::var_os("TERM").as_deref(),
    );
    #[cfg(windows)]
    {
        allowed && windows::enable_color(stderr)
    }
    #[cfg(not(windows))]
    {
        allowed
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
        // SAFETY: Windows supplies the borrowed handle, which is checked before
        // use. GetConsoleMode writes to a live u32; no handle ownership changes.
        unsafe {
            let handle = get_std_handle(if stderr {
                STD_ERROR_HANDLE
            } else {
                STD_OUTPUT_HANDLE
            });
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
