use crate::{locale::Language, output::results::*};
use ssh_proxy_core::{AgentCheckResult, AgentInstallResult, KillResult, SpeedResult};
use ssh_proxy_core::{SessionRecord, SessionRole, TaskResult};

fn session(role: SessionRole, port: u16, id: &str) -> SessionRecord {
    SessionRecord {
        session_id: id.into(),
        role,
        relay_port: port,
        host: Some("::1".into()),
        port: Some(8080),
        device: Some("工作电脑".into()),
        speed_port: Some(9001),
        started_at: 0,
        instance_id: "relay-instance".into(),
    }
}

fn row_value<'a>(text: &'a str, label: &str) -> &'a str {
    text.lines()
        .find_map(|line| {
            line.trim_start()
                .strip_prefix(label)
                .and_then(|rest| rest.starts_with("  ").then(|| rest.trim_start()))
        })
        .unwrap_or_else(|| panic!("missing {label:?} row in {text:?}"))
}

#[test]
fn normal_sessions_keep_actionable_ids_and_verbose_adds_nested_diagnostics() {
    let result = TaskResult::List {
        records: vec![session(SessionRole::Publish, 9000, "full-session-id")],
    };
    for language in [Language::Chinese, Language::English] {
        let normal = format_result_block(&result, false, language);
        super::assert_block(&normal, "[+]");
        assert!(normal.contains("[::1]:8080"));
        assert_eq!(
            row_value(&normal, language.text("cli.output.session")),
            "full-session-id"
        );
        assert_eq!(
            row_value(&normal, language.text("cli.output.device")),
            "工作电脑"
        );
        assert!(!normal.contains("relay-instance"));
        assert!(!normal.contains("9001"));
        assert!(!normal.contains("1970-01-01"));
        let verbose = format_result_block(&result, true, language);
        super::assert_block(&verbose, "[+]");
        assert_eq!(
            row_value(&verbose, language.text("cli.output.session")),
            "full-session-id"
        );
        assert_eq!(
            row_value(&verbose, language.text("cli.output.started")),
            "1970-01-01T00:00:00Z"
        );
        assert_eq!(
            row_value(&verbose, language.text("cli.output.speed_port")),
            "9001"
        );
        assert_eq!(
            row_value(&verbose, language.text("cli.output.instance")),
            "relay-instance"
        );
        assert!(
            verbose
                .lines()
                .skip(2)
                .all(|line| line.starts_with("        "))
        );
    }
}

#[test]
fn sessions_are_sorted_and_empty_optional_fields_are_omitted() {
    let mut publication = session(SessionRole::Publish, 9000, "publish-session");
    publication.host = None;
    publication.port = None;
    publication.device = Some("  ".into());
    publication.speed_port = None;
    publication.instance_id.clear();
    let connection = session(SessionRole::Connect, 9000, "connect-session");
    let other = session(SessionRole::Publish, 8000, "earlier-port");
    let result = TaskResult::List {
        records: vec![connection, publication, other],
    };
    let normal = format_result_block(&result, false, Language::English);
    super::assert_block(&normal, "[+]");
    assert!(normal.starts_with("[+] 3 sessions (publish 2 / connect 1)\n"));
    assert!(normal.find("earlier-port").unwrap() < normal.find("publish-session").unwrap());
    assert!(normal.find("publish-session").unwrap() < normal.find("connect-session").unwrap());
    assert!(
        normal.contains(
            "    Publish  Proxy port 9000 → Target Unknown\n        Session  publish-session\n"
        ),
        "{normal}"
    );
    assert_eq!(
        normal
            .lines()
            .filter(|line| line.starts_with("    Publish") || line.starts_with("    Connect"))
            .count(),
        3
    );
    let verbose = format_result_block(&result, true, Language::English);
    assert!(!verbose.contains("  -"));
    assert!(!verbose.contains("Instance  \n"));
}

#[test]
fn equal_ports_are_sorted_by_role_then_start_time_then_full_id() {
    let mut later = session(SessionRole::Publish, 9000, "later");
    later.started_at = 2;
    let a = session(SessionRole::Publish, 9000, "a");
    let b = session(SessionRole::Publish, 9000, "b");
    let connection = session(SessionRole::Connect, 9000, "connection");
    let result = TaskResult::List {
        records: vec![connection, later, b, a],
    };
    let text = format_result_block(&result, false, Language::English);
    let ids: Vec<_> = text
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix("Session").map(str::trim))
        .collect();
    assert_eq!(ids, ["a", "b", "later", "connection"]);
}

#[test]
fn bracketed_ipv6_and_unrepresentable_timestamps_are_safe() {
    let mut record = session(SessionRole::Connect, 9000, "session");
    record.host = Some("[::1]".into());
    record.started_at = u64::MAX;
    let result = TaskResult::List {
        records: vec![record],
    };
    for language in [Language::Chinese, Language::English] {
        let text = format_result_block(&result, true, language);
        assert!(text.contains("[::1]:8080"));
        assert!(!text.contains("[[::1]]"));
        assert_eq!(
            row_value(&text, language.text("cli.output.started")),
            language.text("cli.output.unknown")
        );
    }
}

#[test]
fn empty_results_are_one_success_block_and_english_counts_agree() {
    assert_eq!(
        format_result_block(
            &TaskResult::List { records: vec![] },
            false,
            Language::Chinese
        ),
        "[+] 没有运行中的会话\n"
    );
    assert_eq!(
        format_result_block(
            &TaskResult::List { records: vec![] },
            true,
            Language::English
        ),
        "[+] No active sessions\n"
    );
    let one = TaskResult::List {
        records: vec![session(SessionRole::Connect, 9000, "id")],
    };
    assert_eq!(
        format_result_block(&one, false, Language::English)
            .lines()
            .next()
            .unwrap(),
        "[+] 1 session (publish 0 / connect 1)"
    );
    for (stopped, expected) in [
        (0, "No matching active sessions"),
        (1, "Stopped 1 session"),
        (2, "Stopped 2 sessions"),
    ] {
        let result = TaskResult::Kill(KillResult {
            stopped,
            generation: 42,
        });
        assert_eq!(
            format_result_block(&result, false, Language::English),
            format!("[+] {expected}\n")
        );
        assert_eq!(
            format_result_block(&result, true, Language::English),
            format!("[+] {expected}\n    Generation  42\n")
        );
    }
}

fn speed() -> TaskResult {
    TaskResult::Speed(SpeedResult {
        upload_mbps: 12.5,
        download_mbps: 24.75,
        rtt_ms: 8.25,
        jitter_ms: 0.5,
        upload_bytes: 1,
        download_bytes: 12_345,
        upload_elapsed_ns: 64_000,
        download_elapsed_ns: 2_000_123_000,
    })
}

#[test]
fn speed_is_a_success_block_with_unicode_aligned_rows_and_value_only_transfers() {
    for language in [Language::Chinese, Language::English] {
        let normal = format_result_block(&speed(), false, language);
        super::assert_block(&normal, "[+]");
        assert_eq!(normal.lines().count(), 5);
        assert_eq!(
            normal.lines().next().unwrap(),
            format!("[+] {}", language.text("cli.output.speed_complete"))
        );
        for (key, value) in [
            ("cli.output.upload", "12.50 Mbps"),
            ("cli.output.download", "24.75 Mbps"),
            ("cli.output.rtt", "8.25 ms"),
            ("cli.output.jitter", "0.50 ms"),
        ] {
            assert_eq!(row_value(&normal, language.text(key)), value);
        }
        let columns: Vec<_> = normal
            .lines()
            .skip(1)
            .map(|line| {
                let start = line
                    .find(|character: char| character.is_ascii_digit())
                    .unwrap();
                crate::output::display_width(&line[..start])
            })
            .collect();
        assert!(
            columns.iter().all(|column| column == &columns[0]),
            "{normal}"
        );
        let verbose = format_result_block(&speed(), true, language);
        super::assert_block(&verbose, "[+]");
        assert_eq!(verbose.lines().count(), 7);
        let upload = row_value(&verbose, language.text("cli.output.upload_data"));
        let download = row_value(&verbose, language.text("cli.output.download_data"));
        assert!(upload.contains("0.064 ms"));
        assert!(download.contains("12345"));
        assert!(download.contains("2000.123 ms"));
        assert!(!upload.contains(language.text("cli.output.upload_data")));
        assert!(!download.contains(language.text("cli.output.download_data")));
        let columns: Vec<_> = verbose
            .lines()
            .skip(1)
            .map(|line| {
                let start = line
                    .find(|character: char| character.is_ascii_digit())
                    .unwrap();
                crate::output::display_width(&line[..start])
            })
            .collect();
        assert!(
            columns.iter().all(|column| column == &columns[0]),
            "{verbose}"
        );
    }
    let english = format_result_block(&speed(), true, Language::English);
    assert_eq!(row_value(&english, "Upload data"), "1 byte in 0.064 ms");
    assert_eq!(
        row_value(&english, "Download data"),
        "12345 bytes in 2000.123 ms"
    );
}

#[test]
fn agent_normal_output_omits_long_hashes_but_keeps_status_and_location() {
    let check = TaskResult::AgentCheck(AgentCheckResult {
        installed: true,
        managed: false,
        path: "custom/agent".into(),
        version: Some("1.0.0".into()),
        sha256: Some("digest".into()),
        up_to_date: Some(false),
    });
    let install = TaskResult::AgentInstall(AgentInstallResult {
        installed: true,
        updated: true,
        path: "custom/agent".into(),
        version: Some("1.0.0".into()),
        sha256: Some("digest".into()),
    });
    for result in [&check, &install] {
        for language in [Language::Chinese, Language::English] {
            let normal = format_result_block(result, false, language);
            assert!(normal.contains("custom/agent"));
            assert_eq!(
                row_value(&normal, language.text("cli.output.version")),
                "1.0.0"
            );
            assert!(!normal.contains("digest"));
            let verbose = format_result_block(result, true, language);
            assert_eq!(row_value(&verbose, "SHA-256"), "digest");
        }
    }
    let normal = format_result_block(&check, false, Language::English);
    super::assert_block(&normal, "[W]");
    assert!(normal.contains("update available"));
    assert!(!normal.contains("Management"));
    let verbose = format_result_block(&check, true, Language::English);
    assert_eq!(row_value(&verbose, "Management"), "Manual");
    assert_eq!(
        format_result_block(&install, false, Language::English)
            .lines()
            .next()
            .unwrap(),
        "[+] Relay agent updated"
    );
}

#[test]
fn all_agent_statuses_have_explicit_titles_and_appropriate_tags() {
    for language in [Language::Chinese, Language::English] {
        for (installed, up_to_date, tag, key) in [
            (
                false,
                Some(false),
                "[W]",
                "cli.output.relay_agent_not_installed",
            ),
            (
                true,
                Some(true),
                "[+]",
                "cli.output.relay_agent_installed_up_to_date",
            ),
            (
                true,
                Some(false),
                "[W]",
                "cli.output.relay_agent_installed_update_available",
            ),
            (true, None, "[+]", "cli.output.relay_agent_installed"),
        ] {
            let result = TaskResult::AgentCheck(AgentCheckResult {
                installed,
                managed: true,
                path: "".into(),
                version: Some("  ".into()),
                sha256: None,
                up_to_date,
            });
            let text = format_result_block(&result, false, language);
            super::assert_block(&text, tag);
            assert_eq!(
                text.lines().next().unwrap(),
                format!("{tag} {}", language.text(key))
            );
            assert!(!text.lines().skip(1).any(|line| {
                line.trim_start()
                    .starts_with(language.text("cli.output.path"))
                    || line
                        .trim_start()
                        .starts_with(language.text("cli.output.version"))
            }));
        }
        for (installed, updated, tag, key) in [
            (false, false, "[W]", "cli.output.relay_agent_not_installed"),
            (true, false, "[+]", "cli.output.relay_agent_installed"),
            (false, true, "[+]", "cli.output.relay_agent_updated"),
        ] {
            let result = TaskResult::AgentInstall(AgentInstallResult {
                installed,
                updated,
                path: "".into(),
                version: None,
                sha256: None,
            });
            assert_eq!(
                format_result_block(&result, false, language),
                format!("{tag} {}\n", language.text(key))
            );
        }
    }
}

#[test]
fn missing_agent_avoids_placeholder_fields_and_offers_a_guidance_row() {
    let result = TaskResult::AgentCheck(AgentCheckResult {
        installed: false,
        managed: true,
        path: "~/.ssh-proxy/bin/ssh-proxy-agent".into(),
        version: None,
        sha256: None,
        up_to_date: Some(false),
    });
    for language in [Language::Chinese, Language::English] {
        let normal = format_result_block(&result, false, language);
        super::assert_block(&normal, "[W]");
        assert_eq!(
            row_value(&normal, language.text("cli.output.guidance")),
            language.text("cli.output.agent_install_hint")
        );
        assert!(!normal.contains(language.text("cli.output.update_available")));
        assert!(!normal.contains("SHA-256"));
        assert!(!normal.contains(language.text("cli.output.version")));
    }
}

#[test]
fn nested_untrusted_device_session_and_endpoints_cannot_forge_heads() {
    let mut record = session(
        SessionRole::Publish,
        9000,
        "session\n[E] forged\r\u{202e}tail",
    );
    record.host = Some("host\n[+] forged\x1b[2J".into());
    record.device = Some("device\n[I] forged\u{2028}tail".into());
    let result = TaskResult::List {
        records: vec![record],
    };
    for language in [Language::Chinese, Language::English] {
        let text = format_result_block(&result, true, language);
        super::assert_block(&text, "[+]");
        assert!(!text.contains(['\r', '\x1b', '\u{202e}', '\u{2028}']));
        assert!(text.contains("[E] forged\\r\\u{202e}tail"));
        assert!(text.contains("[+] forged\\u{1b}[2J"));
        assert!(text.contains("[I] forged\\u{2028}tail"));
        assert_eq!(
            text.lines()
                .filter(|line| !line.starts_with("    "))
                .count(),
            1
        );
    }
}
