//! Shared file and Web log policy. Authentication prompts, results and session data are never logged.

use crate::{
    config,
    diagnostic::{LocalizedError, LocalizedText},
    presentation::{Language, LogTag},
};
use serde::{Deserialize, Serialize};
use ssh_proxy_core::{Event, EventKind, State};
use std::{
    fs::{File, OpenOptions},
    io::{self, Write},
    path::Path,
    str::FromStr,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase", try_from = "String")]
pub enum LogLevel {
    Off,
    Error,
    Warn,
    #[default]
    Info,
    Debug,
}

impl LogLevel {
    pub(crate) fn allows(self, level: Self) -> bool {
        level != Self::Off && level <= self
    }
}

/// The display tag can differ from the threshold used to admit an event.
#[derive(Clone, Copy)]
pub(crate) struct LogClass {
    pub level: LogLevel,
    pub tag: LogTag,
}

impl From<LogTag> for LogClass {
    fn from(tag: LogTag) -> Self {
        let level = match tag {
            LogTag::Error => LogLevel::Error,
            LogTag::Warn => LogLevel::Warn,
            LogTag::Info => LogLevel::Info,
            LogTag::Debug => LogLevel::Debug,
        };
        Self { level, tag }
    }
}

impl LogClass {
    pub(crate) fn for_event(event: &EventKind) -> Self {
        match event {
            // Installation progress is tagged [I], but negotiation is debug-only.
            EventKind::State { state, message, .. } => Self {
                tag: LogTag::for_state_message(*state, message),
                ..Self::from(LogTag::for_state(*state))
            },
            EventKind::Auth { .. } | EventKind::Error { .. } => LogTag::Debug.into(),
            EventKind::Warning { .. } => LogTag::Warn.into(),
            EventKind::Result { result } => LogTag::for_result(result).into(),
        }
    }
}

impl FromStr for LogLevel {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "info" => Ok(Self::Info),
            "debug" => Ok(Self::Debug),
            "error" => Ok(Self::Error),
            "warn" => Ok(Self::Warn),
            "off" => Ok(Self::Off),
            _ => Err(Language::Chinese.text("app.diagnostic.log_level").into()),
        }
    }
}

impl TryFrom<String> for LogLevel {
    type Error = String;

    fn try_from(value: String) -> Result<Self, String> {
        value.parse()
    }
}

/// Web tasks share the active output, including changes made while a task is running.
#[derive(Clone, Default)]
pub struct Logger {
    file: Arc<Mutex<Option<File>>>,
    level: watch::Sender<LogLevel>,
}

impl Logger {
    pub fn open(config_path: &Path, level: LogLevel) -> io::Result<Self> {
        Ok(Self {
            file: Arc::new(Mutex::new(Self::open_file(config_path, level)?)),
            level: watch::Sender::new(level),
        })
    }

    fn open_file(config_path: &Path, level: LogLevel) -> io::Result<Option<File>> {
        if level == LogLevel::Off {
            return Ok(None);
        }
        let path = config_path.with_file_name("ssh-proxy.log");
        if path == config_path {
            return Err(LocalizedError::into_io(
                io::ErrorKind::Other,
                LocalizedText::key("app.diagnostic.log.path_conflict"),
            ));
        }
        config::ensure_parent(&path)?;
        let mut options = OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options
                .mode(0o600)
                .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
        }
        let file = options
            .open(&path)
            .map_err(|error| io::Error::new(error.kind(), format!("{} {error}", path.display())))?;
        config::check_private_file(&file, "app.diagnostic.log_file")?;
        Ok(Some(file))
    }

    pub(crate) fn level(&self) -> LogLevel {
        *self.level.borrow()
    }

    /// Notify live views only when a successful settings change affects the active level.
    pub(crate) fn subscribe_level(&self) -> watch::Receiver<LogLevel> {
        self.level.subscribe()
    }

    pub fn save_settings(
        &self,
        path: &Path,
        settings: &config::AppConfig,
        level_override: Option<LogLevel>,
    ) -> io::Result<()> {
        let mut output = self.file.lock().unwrap_or_else(|error| error.into_inner());
        let level = level_override.unwrap_or(settings.log_level);
        let next = Self::open_file(path, level)?;
        config::save(path, settings)?;
        *output = next;
        if self.level() != level {
            self.level.send_replace(level);
        }
        Ok(())
    }

    pub fn load_settings(
        &self,
        path: &Path,
        level_override: Option<LogLevel>,
    ) -> io::Result<config::AppConfig> {
        let mut output = self.file.lock().unwrap_or_else(|error| error.into_inner());
        let settings = config::load(path)?;
        let level = level_override.unwrap_or(settings.log_level);
        let changed = self.level() != level;
        if changed || (output.is_none() && level != LogLevel::Off) {
            *output = Self::open_file(path, level)?;
        }
        if changed {
            self.level.send_replace(level);
        }
        Ok(settings)
    }

    pub fn write(&self, level: LogLevel, message: &str) -> io::Result<()> {
        let tag = match level {
            LogLevel::Error => LogTag::Error,
            LogLevel::Warn => LogTag::Warn,
            LogLevel::Debug => LogTag::Debug,
            LogLevel::Off | LogLevel::Info => LogTag::Info,
        };
        self.write_tagged(level, tag, message)
    }

    fn write_tagged(&self, level: LogLevel, tag: LogTag, message: &str) -> io::Result<()> {
        let mut output = self.file.lock().unwrap_or_else(|error| error.into_inner());
        let Some(output) = output.as_mut() else {
            return Ok(());
        };
        if !self.level().allows(level) {
            return Ok(());
        }
        let timestamp = jiff::Timestamp::now();
        let pid = std::process::id();
        let message = crate::presentation::sanitize_terminal(&message.replace(['\r', '\n'], " "));
        let line = format!("{timestamp:.3} {}pid={pid} {message}\n", tag.prefix());
        output.write_all(line.as_bytes())
    }

    pub fn event(&self, event: &Event) -> io::Result<()> {
        let class = LogClass::for_event(&event.kind);
        let detail = match &event.kind {
            // Completion carries the final error code and message.
            EventKind::State {
                state: State::Failed,
                ..
            } => return Ok(()),
            EventKind::State {
                state,
                message,
                retry_ms,
                address,
            } => {
                let mut text = format!("[{state:?}] {message}");
                if let Some(address) = address {
                    text.push_str(&format!(" {address}"));
                }
                if let Some(ms) = retry_ms {
                    text.push_str(
                        &Language::English.message("app.log.retry", &[("ms", ms.to_string())]),
                    );
                }
                text
            }
            EventKind::Error { error } => format!("{} {}", error.operation, error.code),
            EventKind::Auth { .. } => Language::English.text("app.log.auth_requested").into(),
            EventKind::Warning { code, message } => format!("{code}: {message}"),
            EventKind::Result { .. } => Language::English.text("app.log.result_received").into(),
        };
        self.write_tagged(
            class.level,
            class.tag,
            &format!("task={} {detail}", event.task_id),
        )
    }
}
