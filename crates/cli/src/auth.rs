use crate::locale::Language;
use ssh_proxy_app::presentation::{
    TerminalBlock, TerminalTag, format_prompt, render_terminal, stderr_color,
};
use ssh_proxy_core::{AuthPrompt, AuthResponse};
use std::io::{self, IsTerminal, Write};

pub fn authentication(prompt: AuthPrompt, language: Language) -> AuthResponse {
    if !io::stdin().is_terminal() {
        eprintln!(
            "{}",
            render_terminal(
                noninteractive_message(&prompt, language).trim_end_matches('\n'),
                stderr_color()
            )
        );
        return AuthResponse::Cancel;
    }
    match prompt {
        AuthPrompt::HostKey {
            host,
            port,
            algorithm,
            fingerprint,
        } => {
            eprintln!(
                "{}",
                render_terminal(
                    host_key_message(&host, port, &algorithm, &fingerprint, language)
                        .trim_end_matches('\n'),
                    stderr_color()
                )
            );
            match read_line(language.text("cli.auth.trust_host_key"), true, language) {
                Ok(answer) if answer == "yes" => AuthResponse::Trust,
                _ => AuthResponse::Cancel,
            }
        }
        AuthPrompt::AgentInstall { host, path } => {
            let message = agent_install_message(&host, &path, language);
            eprintln!(
                "{}",
                render_terminal(message.trim_end_matches('\n'), stderr_color())
            );
            match read_line(
                language.text("cli.auth.install_agent_prompt"),
                true,
                language,
            ) {
                Ok(answer)
                    if matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") =>
                {
                    AuthResponse::Install
                }
                _ => AuthResponse::Cancel,
            }
        }
        AuthPrompt::Secret { label } => {
            let label = secret_label(&label, language);
            match read_line(
                &language.message("cli.auth.secret_prompt", &[("label", label)]),
                false,
                language,
            ) {
                Ok(answer) => AuthResponse::Answers(vec![answer]),
                Err(_) => AuthResponse::Cancel,
            }
        }
        AuthPrompt::KeyboardInteractive {
            name,
            instructions,
            prompts,
        } => {
            // These strings belong to the server. Preserve their wording, but
            // never let terminal controls in them affect the local terminal.
            let message = render_auth_message(
                TerminalTag::Info,
                &keyboard_interactive_message(&name, &instructions),
                stderr_color(),
            );
            if !message.is_empty() {
                eprintln!("{message}");
            }
            let mut answers = Vec::new();
            for prompt in prompts {
                match read_line(&prompt.label, prompt.echo, language) {
                    Ok(answer) => answers.push(answer),
                    Err(_) => return AuthResponse::Cancel,
                }
            }
            AuthResponse::Answers(answers)
        }
    }
}

pub(crate) fn host_key_message(
    host: &str,
    port: u16,
    algorithm: &str,
    fingerprint: &str,
    language: Language,
) -> String {
    host_key_block(host, port, algorithm, fingerprint, language, false).finish()
}

fn host_key_block(
    host: &str,
    port: u16,
    algorithm: &str,
    fingerprint: &str,
    language: Language,
    noninteractive: bool,
) -> TerminalBlock {
    let mut block = TerminalBlock::new(
        TerminalTag::Warn,
        language.text(if noninteractive {
            "cli.auth.noninteractive_host_key_title"
        } else {
            "cli.auth.host_key_title"
        }),
    );
    block
        .kv(
            language.text("cli.auth.label_address"),
            host_address(host, port),
        )
        .kv(language.text("cli.auth.label_algorithm"), algorithm)
        .kv(language.text("cli.auth.label_fingerprint"), fingerprint)
        .kv(
            language.text("cli.auth.label_verify"),
            language.text("cli.auth.verify_advice"),
        );
    if noninteractive {
        block.kv(
            language.text("cli.auth.label_note"),
            language.text("cli.auth.noninteractive_host_key_note"),
        );
    }
    block
}

pub(crate) fn host_address(host: &str, port: u16) -> String {
    if host.contains(':') && !(host.starts_with('[') && host.ends_with(']')) {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn agent_install_message(host: &str, path: &str, language: Language) -> String {
    agent_install_block(host, path, language, false).finish()
}

fn agent_install_block(
    host: &str,
    path: &str,
    language: Language,
    noninteractive: bool,
) -> TerminalBlock {
    let mut block = TerminalBlock::new(
        TerminalTag::Warn,
        language.text("cli.auth.agent_install_title"),
    );
    block
        .kv(language.text("cli.auth.label_relay"), host)
        .kv(language.text("cli.auth.label_install_path"), path);
    if noninteractive {
        block.kv(
            language.text("cli.auth.label_note"),
            language.text("cli.auth.noninteractive_agent_install_note"),
        );
    }
    block
}

pub(crate) fn keyboard_interactive_message(name: &str, instructions: &str) -> String {
    [name, instructions]
        .into_iter()
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn noninteractive_message(prompt: &AuthPrompt, language: Language) -> String {
    match prompt {
        AuthPrompt::AgentInstall { host, path } => {
            agent_install_block(host, path, language, true).finish()
        }
        AuthPrompt::HostKey {
            host,
            port,
            algorithm,
            fingerprint,
        } => host_key_block(host, *port, algorithm, fingerprint, language, true).finish(),
        AuthPrompt::Secret { label } => {
            let mut block = TerminalBlock::new(
                TerminalTag::Warn,
                language.text("cli.auth.noninteractive_secret_title"),
            );
            block
                .kv(
                    language.text("cli.auth.label_prompt"),
                    secret_label(label, language),
                )
                .kv(
                    language.text("cli.auth.label_note"),
                    language.text("cli.auth.noninteractive_secret_note"),
                );
            block.finish()
        }
        AuthPrompt::KeyboardInteractive {
            name, instructions, ..
        } => {
            let mut block = TerminalBlock::new(
                TerminalTag::Warn,
                language.text("cli.auth.noninteractive_keyboard_title"),
            );
            block.kv(
                language.text("cli.auth.label_note"),
                language.text("cli.auth.noninteractive_keyboard_note"),
            );
            block.lines(&keyboard_interactive_message(name, instructions));
            block.finish()
        }
    }
}

pub(crate) fn secret_label(label: &str, language: Language) -> String {
    // Only these client-owned labels are translated. The SSH server's
    // keyboard-interactive prompts and other challenges stay verbatim.
    if label == "Private-key passphrase" {
        return language.text("cli.auth.private_key_passphrase").into();
    }
    if let Some(user) = label.strip_prefix("Password for ") {
        return language.message("cli.auth.password_for", &[("user", user.to_owned())]);
    }
    label.into()
}

pub(crate) fn format_auth_message(tag: TerminalTag, message: &str) -> String {
    if message.trim().is_empty() {
        return String::new();
    }
    TerminalBlock::new(tag, message)
        .finish()
        .trim_end_matches('\n')
        .into()
}

pub(crate) fn render_auth_message(tag: TerminalTag, message: &str, color: bool) -> String {
    // Treat every server-supplied line as message text, not a trusted log tag.
    // Empty challenge lines are omitted rather than emitted without a prefix.
    render_terminal(&format_auth_message(tag, message), color)
}

fn read_line(prompt: &str, echo: bool, language: Language) -> io::Result<String> {
    let prompt = render_auth_prompt(prompt, stderr_color(), language);
    read_prompted_line(&prompt, &mut io::stderr(), || {
        let answer = if !echo {
            // rpassword's prompt_password writes UTF-8 bytes to CONOUT$ on
            // Windows. Standard stderr preserves Unicode via WriteConsoleW;
            // keep rpassword only for its hidden, UTF-16-aware console reader.
            // Its default output would also write a bare newline to the TTY,
            // even when this tagged prompt went to redirected stderr.
            rpassword::read_password_with_config(
                rpassword::ConfigBuilder::new().output_discard().build(),
            )
        } else {
            let mut answer = String::new();
            io::stdin()
                .read_line(&mut answer)
                .map(|_| answer.trim_end_matches(['\r', '\n']).into())
        };
        finish_prompt(&mut io::stderr(), echo && shared_prompt_terminal())?;
        answer
    })
}

/// End the already tagged prompt on its own output stream. Visible input only
/// supplies that terminator when stdin and stderr refer to the same terminal.
/// Never add a second, untagged blank line after the terminal's own echo.
pub(crate) fn finish_prompt(output: &mut impl Write, echoed_to_prompt: bool) -> io::Result<()> {
    if !echoed_to_prompt {
        output.write_all(b"\n")?;
        output.flush()?;
    }
    Ok(())
}

#[cfg(unix)]
fn shared_prompt_terminal() -> bool {
    use std::{
        fs::File,
        os::{fd::AsFd, unix::fs::MetadataExt},
    };
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return false;
    }
    let metadata = || -> io::Result<_> {
        let input = File::from(io::stdin().as_fd().try_clone_to_owned()?).metadata()?;
        let output = File::from(io::stderr().as_fd().try_clone_to_owned()?).metadata()?;
        Ok(input.dev() == output.dev()
            && input.ino() == output.ino()
            && input.rdev() == output.rdev())
    };
    metadata().unwrap_or(false)
}

#[cfg(not(unix))]
fn shared_prompt_terminal() -> bool {
    // Windows console input/output handles belong to this process's console;
    // a redirected stderr has no console mode and needs its own line ending.
    io::stdin().is_terminal() && io::stderr().is_terminal()
}

pub(crate) fn render_auth_prompt(prompt: &str, color: bool, language: Language) -> String {
    format_prompt(
        if prompt.trim().is_empty() {
            language.text("cli.auth.input_prompt")
        } else {
            prompt
        },
        color,
    )
}

pub(crate) fn read_prompted_line(
    rendered_prompt: &str,
    output: &mut impl Write,
    read: impl FnOnce() -> io::Result<String>,
) -> io::Result<String> {
    output.write_all(rendered_prompt.as_bytes())?;
    output.flush()?;
    read()
}
