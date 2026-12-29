use crate::config;
use crate::logging::*;
use ssh_proxy_core::{
    AgentCheckResult, AgentInstallResult, AuthPrompt, CoreError, Event, EventKind, State,
    TaskResult,
};

fn event(kind: EventKind) -> Event {
    Event {
        task_id: "test".into(),
        session_id: "session".into(),
        generation: 0,
        monotonic_ms: 0,
        kind,
    }
}

fn state_event(state: State) -> Event {
    event(EventKind::State {
        state,
        message: "state detail".into(),
        retry_ms: None,
        address: None,
    })
}

#[test]
fn levels_filter_and_append_without_creating_a_file_when_off() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.json");
    let file = dir.path().join("ssh-proxy.log");
    let levels = [
        LogLevel::Off,
        LogLevel::Error,
        LogLevel::Warn,
        LogLevel::Info,
        LogLevel::Debug,
    ];
    for (count, threshold) in levels.into_iter().enumerate() {
        let log = Logger::open(&config, threshold).unwrap();
        for level in levels {
            log.write(level, "test").unwrap();
        }
        if count == 0 {
            assert!(!file.exists());
        } else {
            let text = std::fs::read_to_string(&file).unwrap();
            assert_eq!(text.lines().count(), count * (count + 1) / 2);
        }
    }
}

#[test]
fn log_headers_use_display_tags_without_changing_serialized_levels() {
    let directory = tempfile::tempdir().unwrap();
    let logger = Logger::open(&directory.path().join("config.json"), LogLevel::Debug).unwrap();
    for (level, serialized) in [
        (LogLevel::Off, "off"),
        (LogLevel::Error, "error"),
        (LogLevel::Warn, "warn"),
        (LogLevel::Info, "info"),
        (LogLevel::Debug, "debug"),
    ] {
        assert_eq!(serde_json::to_value(level).unwrap(), serialized);
        assert_eq!(serialized.parse::<LogLevel>().unwrap(), level);
        logger.write(level, "detail").unwrap();
    }
    let text = std::fs::read_to_string(directory.path().join("ssh-proxy.log")).unwrap();
    let tags: Vec<_> = text
        .lines()
        .map(|line| {
            assert!(line.contains(&format!(" pid={} detail", std::process::id())));
            assert_eq!(line.matches('[').count(), 1, "{line}");
            line.split_whitespace().nth(1).unwrap()
        })
        .collect();
    assert_eq!(tags, ["[E]", "[W]", "[I]", "[D]"]);
}

#[test]
fn file_log_tags_align_record_bodies_without_ansi() {
    let directory = tempfile::tempdir().unwrap();
    let logger = Logger::open(&directory.path().join("config.json"), LogLevel::Debug).unwrap();
    for level in [
        LogLevel::Error,
        LogLevel::Warn,
        LogLevel::Info,
        LogLevel::Debug,
    ] {
        logger.write(level, "record detail").unwrap();
    }
    logger.event(&state_event(State::Ready)).unwrap();
    let text = std::fs::read_to_string(directory.path().join("ssh-proxy.log")).unwrap();
    assert!(!text.contains('\x1b'));
    let records: Vec<_> = text
        .lines()
        .map(|line| line.split_once(' ').unwrap().1)
        .collect();
    assert_eq!(records.len(), 5);
    for (record, prefix) in records
        .into_iter()
        .zip(["[E] ", "[W] ", "[I] ", "[D] ", "[I] "])
    {
        assert!(record.starts_with(prefix), "{record}");
        assert_eq!(record.find("pid="), Some(4), "{record}");
    }
}

#[test]
fn event_tags_classify_success_without_logging_authentication_or_result_details() {
    let directory = tempfile::tempdir().unwrap();
    let logger = Logger::open(&directory.path().join("config.json"), LogLevel::Debug).unwrap();
    for state in [
        State::Ready,
        State::Stopped,
        State::Backoff,
        State::Reclaiming,
        State::Connecting,
        State::Authenticating,
        State::Failed,
    ] {
        logger.event(&state_event(state)).unwrap();
    }
    logger
        .event(&event(EventKind::Error {
            error: CoreError {
                code: "TEST_ERROR".into(),
                category: "network".into(),
                retryable: true,
                operation: "connect".into(),
                safe_message: "private diagnostic".into(),
            },
        }))
        .unwrap();
    logger
        .event(&event(EventKind::Auth {
            request_id: 1,
            prompt: AuthPrompt::Secret {
                label: "private auth challenge".into(),
            },
        }))
        .unwrap();
    logger
        .event(&event(EventKind::Result {
            result: TaskResult::AgentCheck(AgentCheckResult {
                installed: true,
                managed: false,
                path: "private result path".into(),
                version: None,
                sha256: None,
                up_to_date: None,
            }),
        }))
        .unwrap();
    let text = std::fs::read_to_string(directory.path().join("ssh-proxy.log")).unwrap();
    let tags: Vec<_> = text
        .lines()
        .map(|line| {
            assert!(line.contains(" task=test "), "{line}");
            assert!(!line.contains("task=test [I]"), "{line}");
            assert!(!line.contains("task=test [D]"), "{line}");
            line.split_whitespace().nth(1).unwrap()
        })
        .collect();
    assert_eq!(
        tags,
        [
            "[I]", "[I]", "[W]", "[W]", "[I]", "[D]", "[D]", "[D]", "[I]"
        ]
    );
    assert!(text.contains("connect TEST_ERROR"));
    assert!(text.contains("Authentication input requested"));
    assert!(text.contains("Result received"));
    assert!(!text.contains("private"));
    assert!(!text.contains("[Failed]"));
}

#[test]
fn display_tags_do_not_bypass_event_level_filtering() {
    let directory = tempfile::tempdir().unwrap();
    let logger = Logger::open(&directory.path().join("config.json"), LogLevel::Info).unwrap();
    logger.event(&state_event(State::Resolving)).unwrap();
    logger
        .event(&event(EventKind::Error {
            error: CoreError {
                code: "TRANSIENT".into(),
                category: "network".into(),
                retryable: true,
                operation: "connect".into(),
                safe_message: "filtered".into(),
            },
        }))
        .unwrap();
    logger
        .event(&event(EventKind::Auth {
            request_id: 1,
            prompt: AuthPrompt::Secret {
                label: "filtered".into(),
            },
        }))
        .unwrap();
    logger.event(&state_event(State::Ready)).unwrap();
    logger
        .event(&event(EventKind::Warning {
            code: "WARNING".into(),
            message: "warning detail".into(),
        }))
        .unwrap();
    let text = std::fs::read_to_string(directory.path().join("ssh-proxy.log")).unwrap();
    assert_eq!(text.lines().count(), 2);
    assert!(text.lines().next().unwrap().contains(" [I] "));
    assert!(text.lines().nth(1).unwrap().contains(" [W] "));
    assert!(!text.contains("TRANSIENT"));
    assert!(!text.contains("Authentication"));
    assert!(!text.contains("Resolving"));
}

#[test]
fn installation_progress_uses_info_tags_but_keeps_original_debug_filtering() {
    for threshold in [LogLevel::Info, LogLevel::Debug] {
        let directory = tempfile::tempdir().unwrap();
        let logger = Logger::open(&directory.path().join("config.json"), threshold).unwrap();
        for message in ["Installing relay agent", "Updating relay agent"] {
            logger
                .event(&event(EventKind::State {
                    state: State::AgentNegotiating,
                    message: message.into(),
                    retry_ms: None,
                    address: None,
                }))
                .unwrap();
        }
        let text = std::fs::read_to_string(directory.path().join("ssh-proxy.log")).unwrap();
        if threshold == LogLevel::Info {
            assert!(text.is_empty());
        } else {
            assert_eq!(text.lines().count(), 2);
            assert!(
                text.lines()
                    .all(|line| line.split_whitespace().nth(1) == Some("[I]"))
            );
        }
    }
}

#[test]
fn warning_results_remain_visible_at_warn_threshold_without_logging_result_details() {
    let directory = tempfile::tempdir().unwrap();
    let logger = Logger::open(&directory.path().join("config.json"), LogLevel::Warn).unwrap();
    for (installed, up_to_date) in [
        (false, None),
        (true, Some(false)),
        (true, None),
        (true, Some(true)),
    ] {
        logger
            .event(&event(EventKind::Result {
                result: TaskResult::AgentCheck(AgentCheckResult {
                    installed,
                    managed: true,
                    path: "private result path".into(),
                    version: None,
                    sha256: None,
                    up_to_date,
                }),
            }))
            .unwrap();
    }
    for installed in [false, true] {
        logger
            .event(&event(EventKind::Result {
                result: TaskResult::AgentInstall(AgentInstallResult {
                    installed,
                    updated: false,
                    path: "private result path".into(),
                    version: None,
                    sha256: None,
                }),
            }))
            .unwrap();
    }
    logger
        .event(&event(EventKind::Result {
            result: TaskResult::List {
                records: Vec::new(),
            },
        }))
        .unwrap();
    let text = std::fs::read_to_string(directory.path().join("ssh-proxy.log")).unwrap();
    assert_eq!(text.lines().count(), 3);
    assert!(
        text.lines()
            .all(|line| line.split_whitespace().nth(1) == Some("[W]"))
    );
    assert!(text.lines().all(|line| line.ends_with("Result received")));
    assert!(!text.contains("private"));
    assert!(!text.contains("[I]"));
}

#[test]
fn existing_message_tags_remain_untrusted_body_text() {
    let directory = tempfile::tempdir().unwrap();
    let logger = Logger::open(&directory.path().join("config.json"), LogLevel::Info).unwrap();
    logger
        .write(LogLevel::Warn, "[OK] [INFO] remote message")
        .unwrap();
    let text = std::fs::read_to_string(directory.path().join("ssh-proxy.log")).unwrap();
    assert_eq!(text.lines().count(), 1);
    assert_eq!(text.split_whitespace().nth(1), Some("[W]"));
    assert!(text.ends_with(" [OK] [INFO] remote message\n"));
}

#[test]
fn disk_settings_refresh_logging_and_preserve_command_line_overrides() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("config.json");
    let file = directory.path().join("ssh-proxy.log");
    let logger = Logger::open(&path, LogLevel::Info).unwrap();
    let mut changes = logger.subscribe_level();
    let mut settings = config::AppConfig {
        log_level: LogLevel::Off,
        ..Default::default()
    };
    config::save(&path, &settings).unwrap();
    assert_eq!(logger.load_settings(&path, None).unwrap(), settings);
    assert_eq!(*changes.borrow_and_update(), LogLevel::Off);
    logger.write(LogLevel::Error, "disabled").unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "");

    settings.log_level = LogLevel::Debug;
    config::save(&path, &settings).unwrap();
    logger.load_settings(&path, None).unwrap();
    logger.write(LogLevel::Debug, "disk debug").unwrap();
    logger.load_settings(&path, Some(LogLevel::Error)).unwrap();
    assert_eq!(*changes.borrow_and_update(), LogLevel::Error);
    logger
        .save_settings(&path, &settings, Some(LogLevel::Error))
        .unwrap();
    assert!(!changes.has_changed().unwrap());
    logger.write(LogLevel::Warn, "filtered").unwrap();
    logger.write(LogLevel::Error, "override error").unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("disk debug"));
    assert!(text.contains("override error"));
    assert!(!text.contains("filtered"));
}

#[test]
fn failed_settings_save_does_not_change_live_log_level() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("config.json");
    let logger = Logger::open(&path, LogLevel::Warn).unwrap();
    let changes = logger.subscribe_level();
    std::fs::create_dir(&path).unwrap();
    let disabled = config::AppConfig {
        log_level: LogLevel::Off,
        ..Default::default()
    };
    assert!(logger.save_settings(&path, &disabled, None).is_err());
    assert!(!changes.has_changed().unwrap());
    assert_eq!(logger.level(), LogLevel::Warn);
}

#[test]
fn untrusted_logs_cannot_inject_terminal_controls_or_add_log_records() {
    let directory = tempfile::tempdir().unwrap();
    let config = directory.path().join("config.json");
    let logger = Logger::open(&config, LogLevel::Info).unwrap();
    logger
        .write(LogLevel::Warn, "诊断\x1b[2J\x07\u{202e}\n伪造记录\r末尾")
        .unwrap();
    let text = std::fs::read_to_string(directory.path().join("ssh-proxy.log")).unwrap();
    assert_eq!(text.lines().count(), 1);
    assert_eq!(text.split_whitespace().nth(1), Some("[W]"));
    assert!(text.contains("诊断"));
    assert!(text.contains("\\u{1b}[2J\\u{7}\\u{202e}"));
    assert!(!text.contains('\x1b'));
}

#[cfg(unix)]
#[test]
fn logging_rejects_symlinks_hardlinks_and_fifos_without_modifying_the_target() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let directory = tempfile::tempdir().unwrap();
    let config = directory.path().join("config.json");
    let log = directory.path().join("ssh-proxy.log");
    std::fs::write(&config, "{}\n").unwrap();
    std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
    symlink(&config, &log).unwrap();
    assert!(Logger::open(&config, LogLevel::Info).is_err());
    std::fs::remove_file(&log).unwrap();
    std::fs::hard_link(&config, &log).unwrap();
    assert!(Logger::open(&config, LogLevel::Info).is_err());
    assert_eq!(std::fs::read_to_string(&config).unwrap(), "{}\n");
    std::fs::remove_file(&log).unwrap();
    let name = std::ffi::CString::new(log.as_os_str().as_encoded_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        sender
            .send(Logger::open(&config, LogLevel::Info).is_err())
            .unwrap();
    });
    assert!(
        receiver
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap()
    );
}
