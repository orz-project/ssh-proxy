//! A built-in command prompt, explicitly entered or opened by Windows launch.

pub(crate) mod completion;
pub(crate) mod editor;
pub(crate) mod input;

use crate::{args, locale::Language, output};
use clap::FromArgMatches;
use input::Input;
use ssh_proxy_app::diagnostic::{LocalizedError, LocalizedText};
use ssh_proxy_app::errors::EXIT_OK;
use ssh_proxy_app::presentation::{
    TerminalBlock, TerminalTag, render_terminal, stderr_color, stdout_color,
};
use std::{
    io::{self, IsTerminal, Write},
    sync::{Arc, Mutex},
};

pub fn should_start() -> bool {
    #[cfg(windows)]
    {
        if std::env::args_os().len() != 1
            || !io::stdin().is_terminal()
            || !io::stdout().is_terminal()
        {
            return false;
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            #[link_name = "GetConsoleProcessList"]
            fn get_console_process_list(processes: *mut u32, count: u32) -> u32;
        }
        let mut processes = [0_u32; 1];
        // The buffer holds one process ID. The API returns the required count
        // when other processes (such as an existing shell) share this console.
        let count = unsafe { get_console_process_list(processes.as_mut_ptr(), 1) };
        dedicated_console(1, true, true, count) && processes[0] == std::process::id()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(any(windows, test))]
pub(crate) fn dedicated_console(
    argument_count: usize,
    stdin_terminal: bool,
    stdout_terminal: bool,
    process_count: u32,
) -> bool {
    argument_count == 1 && stdin_terminal && stdout_terminal && process_count == 1
}

pub async fn run(defaults: args::Common) -> io::Result<i32> {
    require_terminal(io::stdin().is_terminal(), io::stdout().is_terminal())?;
    let language = crate::locale::language();
    let command_editor = Arc::new(Mutex::new(editor::CommandEditor::new(language)?));
    session(
        async || read_console_line(Arc::clone(&command_editor)).await,
        async |cli| crate::execute(cli, true).await,
        language,
        &defaults,
        ConsoleColors {
            stdout: stdout_color(),
            stderr: stderr_color(),
        },
        &mut io::stdout(),
        &mut io::stderr(),
    )
    .await
}

pub(crate) fn require_terminal(stdin_terminal: bool, stdout_terminal: bool) -> io::Result<()> {
    if stdin_terminal && stdout_terminal {
        Ok(())
    } else {
        Err(LocalizedError::into_io(
            io::ErrorKind::InvalidInput,
            LocalizedText::key("cli.console.require_terminal"),
        ))
    }
}

#[derive(Debug)]
pub(crate) enum Read {
    Line(String),
    End,
    Stopped(i32),
}

async fn read_console_line(command_editor: Arc<Mutex<editor::CommandEditor>>) -> io::Result<Read> {
    // Never abandon a raw-mode read: readline restores the terminal before
    // returning, including on Ctrl+C, so subsequent authentication stays safe.
    tokio::task::spawn_blocking(move || {
        let mut editor = command_editor.lock().map_err(|_| {
            LocalizedError::into_io(
                io::ErrorKind::Other,
                LocalizedText::key("cli.console.editor_unavailable"),
            )
        })?;
        editor.read()
    })
    .await
    .map_err(io::Error::other)?
}

#[derive(Clone, Copy, Default)]
pub(crate) struct ConsoleColors {
    pub(crate) stdout: bool,
    pub(crate) stderr: bool,
}

pub(crate) async fn session(
    mut read_line: impl AsyncFnMut() -> io::Result<Read>,
    mut execute: impl AsyncFnMut(args::Cli) -> i32,
    language: Language,
    defaults: &args::Common,
    colors: ConsoleColors,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> io::Result<i32> {
    let mut banner = TerminalBlock::new(
        TerminalTag::Info,
        &language.message(
            "cli.console.heading",
            &[("version", env!("CARGO_PKG_VERSION").to_owned())],
        ),
    );
    banner.lines(language.text("cli.console.introduction"));
    write!(
        stdout,
        "{}",
        render_terminal(&banner.finish(), colors.stdout)
    )?;
    stdout.flush()?;
    loop {
        let line = match read_line().await? {
            Read::Line(line) => line,
            Read::End => return Ok(EXIT_OK),
            Read::Stopped(code) => return Ok(code),
        };
        let arguments = match input::parse(&line) {
            Ok(None) => continue,
            Ok(Some(Input::Exit)) => return Ok(EXIT_OK),
            Ok(Some(Input::Arguments(arguments))) => arguments,
            Err(_) => {
                writeln!(
                    stderr,
                    "{}",
                    render_terminal(
                        &format!(
                            "{} {}",
                            TerminalTag::Error.label(),
                            language.text("cli.console.unclosed_quote")
                        ),
                        colors.stderr,
                    )
                )?;
                continue;
            }
        };
        let result = args::command_for_language(language)
            .try_get_matches_from(std::iter::once("ssh-proxy".to_owned()).chain(arguments))
            .and_then(|matches| args::Cli::from_arg_matches(&matches));
        match result {
            Ok(mut cli) => {
                if matches!(cli.command, Some(args::Command::Interactive)) {
                    writeln!(
                        stderr,
                        "{}",
                        render_terminal(
                            &format!(
                                "{} {}",
                                TerminalTag::Warn.label(),
                                language.text("cli.console.already_interactive")
                            ),
                            colors.stderr,
                        ),
                    )?;
                    continue;
                }
                inherit_options(&mut cli.common, defaults);
                // Commands run in process, using the same SSH core. A failure,
                // help request, or cancelled task must not close the console.
                let _ = execute(cli).await;
            }
            Err(error) => {
                if error.use_stderr() {
                    stderr.write_all(
                        output::render_clap_error(&error, language, colors.stderr).as_bytes(),
                    )?;
                } else {
                    stdout.write_all(
                        output::render_clap_error(&error, language, colors.stdout).as_bytes(),
                    )?;
                }
            }
        }
        stdout.flush()?;
        stderr.flush()?;
    }
}

pub(crate) fn inherit_options(options: &mut args::Common, defaults: &args::Common) {
    macro_rules! inherit {
        ($($field:ident),+ $(,)?) => {
            $(if options.$field.is_none() {
                options.$field.clone_from(&defaults.$field);
            })+
        };
    }
    inherit!(
        relay,
        known_hosts,
        retry,
        retry_delay,
        log_level,
        config,
        agent_path
    );
    // Explicit authentication selection overrides the session's selection.
    if options.identity.is_none() && !options.password {
        options.identity.clone_from(&defaults.identity);
    }
    if options.identity.is_none() {
        options.password |= defaults.password;
    }
    options.json |= defaults.json;
    options.verbose |= defaults.verbose;
}

pub async fn finish_authentication(tasks: &mut tokio::task::JoinSet<()>, language: Language) {
    while tasks.try_join_next().is_some() {}
    if !tasks.is_empty() {
        // spawn_blocking cannot be aborted. Do not let a cancelled command's
        // authentication reader consume the next command entered at the prompt.
        eprintln!(
            "{}",
            render_terminal(
                &format!(
                    "{} {}",
                    TerminalTag::Warn.label(),
                    language.text("cli.console.pending_authentication")
                ),
                stderr_color(),
            )
        );
        while tasks.join_next().await.is_some() {}
    }
}
