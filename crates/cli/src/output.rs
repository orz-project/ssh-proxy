use serde_json::json;
use ssh_proxy_app::diagnostic::LocalizedText;
#[cfg(test)]
pub use ssh_proxy_app::presentation::display_width;
use ssh_proxy_app::presentation::{Language, state_label_in, state_message_in};
pub use ssh_proxy_app::presentation::{
    TerminalBlock, TerminalTag, render_terminal, sanitize_terminal, stderr_color, stdout_color,
};
use ssh_proxy_app::{AppError, config::AppConfig};

pub(crate) mod diagnostics;
pub(crate) mod parse;
pub(crate) mod progress;
pub(crate) mod results;
#[cfg(test)]
pub use parse::format_clap_error;
pub use parse::{format_help, render_clap_error};
pub use progress::{RuntimeContext, TaskProgress, format_runtime_paths};
use ssh_proxy_core::{AuthPrompt, State, TaskResult};
use std::io::{self, Write};
use std::sync::mpsc::{self, SyncSender};

pub type EventOutput = (
    SyncSender<String>,
    SyncSender<String>,
    tokio::sync::mpsc::UnboundedReceiver<String>,
    tokio::sync::oneshot::Receiver<Result<(), String>>,
    tokio::sync::oneshot::Receiver<()>,
);

pub fn start_event_output(json_output: bool) -> Result<EventOutput, LocalizedText> {
    let (result_sender, result_receiver) = mpsc::sync_channel::<String>(128);
    let (status_sender, status_receiver) = mpsc::sync_channel::<String>(512);
    let (failure_sender, failure_receiver) = tokio::sync::mpsc::unbounded_channel();
    let (done_sender, done_receiver) = tokio::sync::oneshot::channel();
    let (status_done_sender, status_done_receiver) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("ssh-proxy-cli-status".into())
        .spawn(move || {
            let stderr = io::stderr();
            let color = stderr_color();
            for line in status_receiver {
                // Progress output is best-effort and cannot stall or cancel the SSH task.
                let _ = write_line(&mut stderr.lock(), &render_terminal(&line, color));
            }
            let _ = status_done_sender.send(());
        })
        .map_err(|error| {
            LocalizedText::wrap(
                "cli.output.status_worker_start",
                "error",
                LocalizedText::literal(error.to_string()),
            )
        })?;
    std::thread::Builder::new()
        .name("ssh-proxy-cli-output".into())
        .spawn(move || {
            let stdout = io::stdout();
            let color = !json_output && stdout_color();
            let mut result = Ok(());
            for line in result_receiver {
                let line = render_result_output(line, json_output, color);
                let write_result = write_line(&mut stdout.lock(), &line);
                if let Err(error) = write_result {
                    let message = error.to_string();
                    let _ = failure_sender.send(message.clone());
                    result = Err(message);
                    break;
                }
            }
            let _ = done_sender.send(result);
        })
        .map_err(|error| {
            LocalizedText::wrap(
                "cli.output.output_worker_start",
                "error",
                LocalizedText::literal(error.to_string()),
            )
        })?;
    Ok((
        result_sender,
        status_sender,
        failure_receiver,
        done_receiver,
        status_done_receiver,
    ))
}

fn write_line(stream: &mut impl Write, line: &str) -> io::Result<()> {
    stream.write_all(line.as_bytes())?;
    stream.flush()
}

pub(crate) fn render_result_output(line: String, json_output: bool, color: bool) -> String {
    if json_output {
        line
    } else {
        render_terminal(&line, color)
    }
}

/// Compact effective settings for people; --json retains the original object.
pub fn format_config(
    settings: &AppConfig,
    json_output: bool,
    language: Language,
) -> Result<String, String> {
    if json_output {
        return serde_json::to_string_pretty(settings)
            .map(|text| format!("{text}\n"))
            .map_err(|error| error.to_string());
    }
    let value = serde_json::to_value(settings).map_err(|error| error.to_string())?;
    let mut rows = Vec::new();
    for key in [
        "log_level",
        "known_hosts",
        "identity",
        "retry",
        "retry_delay",
        "web_port",
        "host",
        "unsafe",
        "disable_auth",
    ] {
        let value = match &value[key] {
            serde_json::Value::Null => continue,
            serde_json::Value::String(text) => text.clone(),
            value => value.to_string(),
        };
        rows.push((key, value));
    }
    let title = language.text(if rows.is_empty() {
        "cli.output.default_config"
    } else {
        "cli.output.current_config"
    });
    let mut block = TerminalBlock::new(TerminalTag::Success, title);
    for (key, value) in rows {
        block.kv(key, value);
    }
    Ok(block.finish())
}

pub fn format_state(
    state: State,
    message: &str,
    retry_ms: Option<u64>,
    address: Option<&str>,
    verbose: bool,
    language: Language,
) -> Option<String> {
    let installing = state == State::AgentNegotiating
        && matches!(message, "Installing relay agent" | "Updating relay agent");
    if !verbose
        && !installing
        && !matches!(
            state,
            State::Connecting | State::Ready | State::Backoff | State::Reclaiming | State::Stopped
        )
    {
        return None;
    }
    let mut line = if matches!(state, State::Backoff | State::Reclaiming) && !message.is_empty() {
        language.message(
            "cli.output.state_reason",
            &[
                ("state", state_label_in(state, language).into()),
                ("reason", message.into()),
            ],
        )
    } else {
        state_message_in(state, message, language)
    };
    if let Some(address) = address {
        line.push_str(&format!("  {address}"));
    }
    if let Some(milliseconds) = retry_ms {
        let seconds = milliseconds as f64 / 1000.0;
        line.push_str(&language.message(
            "cli.output.retry_delay",
            &[("seconds", format!("{seconds:.1}"))],
        ));
    }
    let tag = TerminalTag::for_state_message(state, message);
    Some(TerminalBlock::new(tag, &line).finish())
}

pub fn format_result(
    result: &TaskResult,
    json: bool,
    verbose: bool,
    language: Language,
) -> Result<String, String> {
    if json {
        return json_line(json!({
            "type": "result",
            "result": result_value(result),
        }));
    }
    Ok(results::format_result_block(result, verbose, language))
}

pub fn format_unreported_result(
    result: Option<&TaskResult>,
    reported: bool,
    json: bool,
    verbose: bool,
    language: Language,
) -> Result<Option<String>, String> {
    if reported {
        Ok(None)
    } else {
        result
            .map(|result| format_result(result, json, verbose, language))
            .transpose()
    }
}

pub fn json_state(
    state: State,
    message: &str,
    retry_ms: Option<u64>,
    address: Option<&str>,
) -> Result<String, String> {
    json_line(json!({
        "type": "state",
        "state": state,
        "message": message,
        "retry_ms": retry_ms,
        "address": address,
    }))
}

pub fn json_warning(code: &str, message: &str) -> Result<String, String> {
    json_line(json!({
        "type": "warning",
        "code": code,
        "message": message,
    }))
}

pub fn json_error(error: &AppError) -> Result<String, String> {
    json_line(json!({
        "type": "error",
        "code": error.code,
        "summary": error.summary,
        "detail": error.detail,
        "hint": error.hint,
        "exit_code": error.exit_code,
    }))
}

pub fn json_auth(request_id: u64, prompt: &AuthPrompt) -> Result<String, String> {
    json_line(json!({
        "type": "auth",
        "request_id": request_id,
        "prompt": prompt,
    }))
}

fn json_line(value: serde_json::Value) -> Result<String, String> {
    let mut line = serde_json::to_string(&value).map_err(|error| error.to_string())?;
    line.push('\n');
    Ok(line)
}

fn result_value(result: &TaskResult) -> serde_json::Value {
    match result {
        TaskResult::List { records } => serde_json::to_value(records).unwrap_or_default(),
        TaskResult::Kill(kill) => serde_json::to_value(kill).unwrap_or_default(),
        TaskResult::Speed(speed) => serde_json::to_value(speed).unwrap_or_default(),
        TaskResult::AgentCheck(check) => serde_json::to_value(check).unwrap_or_default(),
        TaskResult::AgentInstall(install) => serde_json::to_value(install).unwrap_or_default(),
    }
}

pub fn format_warning(code: &str, message: &str, language: Language) -> String {
    let message = if language == Language::Chinese && code == "MAX_CONNECTIONS" {
        message
            .strip_prefix("Local access connection limit (")
            .and_then(|limit| limit.strip_suffix(") reached"))
            .map(|limit| {
                language.message("cli.output.connection_limit", &[("limit", limit.into())])
            })
            .unwrap_or_else(|| message.into())
    } else {
        message.into()
    };
    let safe = sanitize_terminal(&message);
    let mut lines = safe.lines().filter(|line| !line.trim().is_empty());
    let first = lines.next().unwrap_or_default();
    let code = sanitize_terminal(code).replace('\n', " ");
    let title = if first.is_empty() {
        format!("[{code}]")
    } else {
        format!("{first} [{code}]")
    };
    let mut block = TerminalBlock::new(TerminalTag::Warn, &title);
    for line in lines {
        block.lines(line);
    }
    block.finish()
}

pub fn format_app_error(error: &AppError, language: Language) -> String {
    diagnostics::format_app_error_block(error, language)
}

pub fn report_app_error(
    error: &AppError,
    json_output: bool,
    language: Language,
    color: bool,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> io::Result<()> {
    // A timed-out output worker may still own the stdout/stderr lock while
    // blocked on an unread pipe. Do not undo the output timeout by attempting
    // another synchronous write here; run() has already logged this failure.
    if error.code == "OUTPUT_ERROR" {
        return Ok(());
    }
    if json_output {
        if let Ok(line) = json_error(error) {
            return write_line(stdout, &line);
        }
        return Ok(());
    }
    write_line(
        stderr,
        &render_terminal(&format_app_error(error, language), color),
    )
}
