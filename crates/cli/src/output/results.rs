use ssh_proxy_app::presentation::{Language, TerminalBlock, TerminalTag};
use ssh_proxy_core::{SessionRecord, SessionRole, TaskResult};

/// Human-readable CLI results. Keep verbose diagnostics out of the WebUI and
/// the machine-readable payloads, which use their own presentation paths.
pub(crate) fn format_result_block(
    result: &TaskResult,
    verbose: bool,
    language: Language,
) -> String {
    let tag = TerminalTag::for_result(result);
    let block = match result {
        TaskResult::List { records } => return format_sessions(records, verbose, language),
        TaskResult::Kill(kill) => {
            let title = if kill.stopped == 0 {
                language
                    .text("cli.output.no_matching_active_sessions")
                    .into()
            } else {
                language.message(
                    if kill.stopped == 1 {
                        "cli.output.stopped_one"
                    } else {
                        "cli.output.stopped_many"
                    },
                    &[("count", kill.stopped.to_string())],
                )
            };
            let mut block = TerminalBlock::new(tag, &title);
            if verbose {
                block.kv(
                    language.text("cli.output.generation"),
                    kill.generation.to_string(),
                );
            }
            block
        }
        TaskResult::Speed(speed) => {
            let mut block = TerminalBlock::new(tag, language.text("cli.output.speed_complete"));
            for (key, value, unit) in [
                ("cli.output.upload", speed.upload_mbps, "Mbps"),
                ("cli.output.download", speed.download_mbps, "Mbps"),
                ("cli.output.rtt", speed.rtt_ms, "ms"),
                ("cli.output.jitter", speed.jitter_ms, "ms"),
            ] {
                block.kv(language.text(key), format!("{value:.2} {unit}"));
            }
            if verbose {
                for (key, bytes, elapsed_ns) in [
                    (
                        "cli.output.upload_data",
                        speed.upload_bytes,
                        speed.upload_elapsed_ns,
                    ),
                    (
                        "cli.output.download_data",
                        speed.download_bytes,
                        speed.download_elapsed_ns,
                    ),
                ] {
                    let elapsed_ms = elapsed_ns as f64 / 1_000_000.0;
                    block.kv(
                        language.text(key),
                        language.message(
                            if bytes == 1 {
                                "cli.output.transfer_one"
                            } else {
                                "cli.output.transfer_many"
                            },
                            &[
                                ("bytes", bytes.to_string()),
                                ("elapsed_ms", format!("{elapsed_ms:.3}")),
                            ],
                        ),
                    );
                }
            }
            block
        }
        TaskResult::AgentCheck(check) => {
            let key = if !check.installed {
                "cli.output.relay_agent_not_installed"
            } else {
                match check.up_to_date {
                    Some(true) => "cli.output.relay_agent_installed_up_to_date",
                    Some(false) => "cli.output.relay_agent_installed_update_available",
                    None => "cli.output.relay_agent_installed",
                }
            };
            let mut block = TerminalBlock::new(tag, language.text(key));
            optional(
                &mut block,
                language.text("cli.output.path"),
                Some(&check.path),
            );
            optional(
                &mut block,
                language.text("cli.output.version"),
                check.version.as_deref(),
            );
            if verbose {
                block.kv(
                    language.text("cli.output.management"),
                    language.text(if check.managed {
                        "cli.output.automatic"
                    } else {
                        "cli.output.manual"
                    }),
                );
                optional(&mut block, "SHA-256", check.sha256.as_deref());
            }
            if !check.installed {
                block.kv(
                    language.text("cli.output.guidance"),
                    language.text("cli.output.agent_install_hint"),
                );
            }
            block
        }
        TaskResult::AgentInstall(install) => {
            let key = if install.updated {
                "cli.output.relay_agent_updated"
            } else if install.installed {
                "cli.output.relay_agent_installed"
            } else {
                "cli.output.relay_agent_not_installed"
            };
            let mut block = TerminalBlock::new(tag, language.text(key));
            optional(
                &mut block,
                language.text("cli.output.path"),
                Some(&install.path),
            );
            optional(
                &mut block,
                language.text("cli.output.version"),
                install.version.as_deref(),
            );
            if verbose {
                optional(&mut block, "SHA-256", install.sha256.as_deref());
            }
            block
        }
    };
    block.finish()
}

fn format_sessions(records: &[SessionRecord], verbose: bool, language: Language) -> String {
    if records.is_empty() {
        return TerminalBlock::new(
            TerminalTag::Success,
            language.text("cli.output.no_active_sessions"),
        )
        .finish();
    }
    let published = records
        .iter()
        .filter(|record| record.role == SessionRole::Publish)
        .count();
    let title = language.message(
        if records.len() == 1 {
            "cli.output.sessions_one"
        } else {
            "cli.output.sessions_many"
        },
        &[
            ("count", records.len().to_string()),
            ("published", published.to_string()),
            ("connected", (records.len() - published).to_string()),
        ],
    );
    let mut block = TerminalBlock::new(TerminalTag::Success, &title);
    let mut sorted: Vec<_> = records.iter().collect();
    sorted.sort_by_key(|record| {
        (
            record.relay_port,
            record.role == SessionRole::Connect,
            record.started_at,
            record.session_id.as_str(),
        )
    });
    for record in sorted {
        let endpoint = match (&record.host, record.port) {
            (Some(host), Some(port)) if host.contains(':') && !host.starts_with('[') => {
                format!("[{host}]:{port}")
            }
            (Some(host), Some(port)) => format!("{host}:{port}"),
            _ => language.text("cli.output.unknown").into(),
        };
        let (heading_key, endpoint_key) = match record.role {
            SessionRole::Publish => ("cli.output.list_publish_heading", "target"),
            SessionRole::Connect => ("cli.output.list_connect_heading", "local"),
        };
        let heading = language.message(
            heading_key,
            &[
                ("port", record.relay_port.to_string()),
                (endpoint_key, endpoint),
            ],
        );
        let mut rows = Vec::new();
        if let Some(device) = record
            .device
            .as_deref()
            .filter(|value| !value.trim().is_empty())
        {
            rows.push((language.text("cli.output.device"), device.into()));
        }
        // Keep the full ID in normal output: users need it for kill --session.
        rows.push((
            language.text("cli.output.session"),
            record.session_id.clone(),
        ));
        if verbose {
            let started = i64::try_from(record.started_at)
                .ok()
                .and_then(|seconds| jiff::Timestamp::from_second(seconds).ok())
                .map(|timestamp| timestamp.to_string())
                .unwrap_or_else(|| language.text("cli.output.unknown").into());
            rows.push((language.text("cli.output.started"), started));
            if let Some(port) = record.speed_port {
                rows.push((language.text("cli.output.speed_port"), port.to_string()));
            }
            if !record.instance_id.trim().is_empty() {
                rows.push((
                    language.text("cli.output.instance"),
                    record.instance_id.clone(),
                ));
            }
        }
        block.nested_section(heading, &rows);
    }
    block.finish()
}

fn optional(block: &mut TerminalBlock, label: &str, value: Option<&str>) {
    block.kv_opt(label, value.filter(|value| !value.trim().is_empty()));
}
