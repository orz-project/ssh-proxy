use ssh_proxy_app::{
    AppError,
    errors::error_summary_code_in,
    presentation::{Language, TerminalBlock, TerminalTag, sanitize_terminal},
};

// Exact core-owned diagnostics only: never replace flag-like text in remote
// messages, host names or user-controlled file paths.
pub(crate) const AGENT_PATH_DIAGNOSTICS: &[(&str, &str, &str)] = &[
    (
        "AGENT_EXPLICIT_PATH_NEEDS_FILE",
        "Embedded agent uses the managed path; provide a local file when --agent-path is specified",
        "cli.output.agent_explicit_path",
    ),
    (
        "AGENT_RELAY_PROBE",
        "Unable to detect relay platform and home directory; specify --agent-path to use an installed agent",
        "cli.output.agent_relay_probe",
    ),
];

pub(crate) fn format_app_error_block(error: &AppError, language: Language) -> String {
    let summary = error.summary_in(language);
    let raw_detail = error.detail_in(language);
    let detail = if raw_detail.is_empty() {
        // failed() can keep its only literal diagnostic in summary, while the
        // English head uses the mapped summary. Preserve that source context.
        if language == Language::English
            && error.summary != error_summary_code_in(&error.code, Language::Chinese)
        {
            error.summary.as_str()
        } else {
            ""
        }
    } else if language == Language::English
        && raw_detail == error_summary_code_in(&error.code, Language::Chinese)
    {
        ""
    } else {
        raw_detail
    };
    let summary = core_cli_diagnostic(&error.code, summary, language).unwrap_or(summary);
    let detail = core_cli_diagnostic(&error.code, detail, language).unwrap_or(detail);
    let concise_summary = concise_summary(&error.code, summary, language);
    let code = sanitize_terminal(&error.code).replace('\n', " ");
    let mut block = TerminalBlock::new(TerminalTag::Error, &format!("{concise_summary} [{code}]"));
    if !detail.trim().is_empty() && detail.trim() != summary.trim() {
        block.lines(detail);
    }
    block.finish()
}

pub(crate) fn core_cli_diagnostic(
    code: &str,
    text: &str,
    language: Language,
) -> Option<&'static str> {
    AGENT_PATH_DIAGNOSTICS
        .iter()
        .find(|&&(known_code, raw, _)| code == known_code && text == raw)
        .map(|&(_, _, key)| language.text(key))
}

fn concise_summary<'a>(code: &str, summary: &'a str, language: Language) -> &'a str {
    // Only shorten known application-owned summaries. Custom and remote
    // diagnostics must retain their wording and any useful context.
    if summary != error_summary_code_in(code, language) {
        return summary;
    }
    match code {
        "PORT_CONFLICT" => language.text("cli.output.port_conflict"),
        "RECLAIM_DENIED" => language.text("cli.output.reclaim_denied"),
        "AGENT_MISSING" => language.text("cli.output.agent_missing"),
        "AGENT_ASSET_MISSING" | "AGENT_TARGET_UNSUPPORTED" => {
            language.text("cli.output.agent_asset_missing")
        }
        _ => summary,
    }
}
