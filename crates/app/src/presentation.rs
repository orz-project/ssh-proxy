//! Shared presentation mappings. Existing entry points keep the WebUI in Chinese.

mod terminal;

#[cfg(test)]
pub(crate) use terminal::color_allowed;
pub use terminal::{
    TerminalBlock, TerminalTag, display_width, format_kv_rows, format_prompt, render_terminal,
    stderr_color, stdout_color, tag_lines,
};

use ssh_proxy_core::{Action, State, TaskResult};
use std::{borrow::Cow, collections::HashMap, sync::LazyLock};

/// Human-readable log tags, independent of serialized log levels and states.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogTag {
    Info,
    Debug,
    Warn,
    Error,
}

impl LogTag {
    pub fn label(self) -> &'static str {
        match self {
            Self::Info => "[I]",
            Self::Debug => "[D]",
            Self::Warn => "[W]",
            Self::Error => "[E]",
        }
    }

    /// A four-column plain-text prefix with one separator space.
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Info => "[I] ",
            Self::Debug => "[D] ",
            Self::Warn => "[W] ",
            Self::Error => "[E] ",
        }
    }

    pub fn for_state(state: State) -> Self {
        match state {
            State::Ready | State::Stopped | State::Connecting => Self::Info,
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
            _ => Self::Info,
        }
    }

    /// Presentation level stored in Web log entries, not a file-log filter level.
    pub fn level_name(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Debug => "debug",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

/// Language used for human-readable output; protocol and JSON values are unaffected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    Chinese,
    English,
}

type Messages = HashMap<Cow<'static, str>, Cow<'static, str>>;

// The generated backend owns the embedded catalog for the process lifetime.
// Cache its finite set of messages once so the static text API can also support
// owned backend values without leaking a string on each lookup.
static MESSAGES: LazyLock<[Messages; 2]> = LazyLock::new(|| {
    ["zh", "en"].map(|locale| {
        crate::_rust_i18n_backend()
            .messages_for_locale(locale)
            .expect("embedded translation locale must exist")
            .into_iter()
            .collect()
    })
});

impl Language {
    /// Looks up an embedded message using this language, never a global locale.
    /// A missing key is a programming error rather than user-facing fallback text.
    pub fn text(self, key: &str) -> &'static str {
        let index = match self {
            Self::Chinese => 0,
            Self::English => 1,
        };
        MESSAGES[index]
            .get(key)
            .unwrap_or_else(|| panic!("missing embedded translation key: {key}"))
            .as_ref()
    }

    /// Interpolates `%{name}` markers in a catalog message once. Replacements
    /// remain literal, including paths or remote messages containing markers.
    pub fn message(self, key: &str, args: &[(&str, String)]) -> String {
        let (patterns, values): (Vec<_>, Vec<_>) = args
            .iter()
            .map(|(name, value)| (*name, Cow::Borrowed(value.as_str())))
            .unzip();
        rust_i18n::replace_patterns_cow(self.text(key), &patterns, &values)
    }

    pub fn select<'a>(self, chinese: &'a str, english: &'a str) -> &'a str {
        match self {
            Self::Chinese => chinese,
            Self::English => english,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperationKind {
    Publish,
    Connect,
    List,
    Kill,
    Speed,
    Check,
    Install,
}

impl OperationKind {
    pub fn from_action(action: &Action) -> Self {
        match action {
            Action::Publish { .. } => Self::Publish,
            Action::Connect { .. } => Self::Connect,
            Action::List => Self::List,
            Action::Kill { .. } => Self::Kill,
            Action::Speed { .. } => Self::Speed,
            Action::AgentCheck => Self::Check,
            Action::AgentInstall { .. }
            | Action::AgentInstallCli { .. }
            | Action::AgentInstallEmbedded => Self::Install,
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            Self::Publish => "publish",
            Self::Connect => "connect",
            Self::List => "list",
            Self::Kill => "kill",
            Self::Speed => "speed",
            Self::Check => "check",
            Self::Install => "install",
        }
    }

    pub fn label(self) -> &'static str {
        let key = match self {
            Self::Publish => "app.operation.publish",
            Self::Connect => "app.operation.connect",
            Self::List => "app.operation.list",
            Self::Kill => "app.operation.kill",
            Self::Speed => "app.operation.speed",
            Self::Check => "app.operation.check",
            Self::Install => "app.operation.install",
        };
        Language::Chinese.text(key)
    }
}

pub fn state_label(state: State) -> &'static str {
    state_label_in(state, Language::Chinese)
}

pub fn state_label_in(state: State, language: Language) -> &'static str {
    let key = match state {
        State::Idle => "app.state.idle",
        State::Resolving => "app.state.resolving",
        State::Connecting => "app.state.connecting",
        State::VerifyingHost => "app.state.verifying_host",
        State::Authenticating => "app.state.authenticating",
        State::AgentNegotiating => "app.state.agent_negotiating",
        State::Registering => "app.state.registering",
        State::Ready => "app.state.ready",
        State::Backoff => "app.state.backoff",
        State::Reclaiming => "app.state.reclaiming",
        State::Stopping => "app.state.stopping",
        State::Stopped => "app.state.stopped",
        State::Failed => "app.state.failed",
    };
    language.text(key)
}

pub fn state_message(state: State, raw: &str) -> String {
    state_message_in(state, raw, Language::Chinese)
}

pub fn state_message_in(state: State, raw: &str, language: Language) -> String {
    if raw.is_empty() {
        return state_label_in(state, language).into();
    }
    // Core states carry English messages; retained snapshots and outcomes use
    // Chinese. Only translate recognized local stop reasons.
    if state == State::Stopped {
        for key in [
            "app.message.stopped",
            "app.message.ended",
            "app.message.cancelled",
            "app.message.stopped_by_relay",
            "app.message.reclaimed",
        ] {
            if raw == Language::Chinese.text(key) || raw == Language::English.text(key) {
                return language.text(key).into();
            }
        }
    }
    if language == Language::English {
        return match (state, raw) {
            (State::Ready, "Relay publish ready") => {
                language.text("app.message.publication_ready").into()
            }
            (State::Ready, "Relay access ready") => {
                language.text("app.message.connection_ready").into()
            }
            (State::Reclaiming, _) => language.text("app.message.reclaiming").into(),
            _ => raw.to_owned(),
        };
    }
    let key = match state {
        State::Resolving => {
            if let Some(host) = raw.strip_prefix("Resolving ") {
                return language.message("app.message.resolving_host", &[("host", host.into())]);
            }
            "app.message.resolving"
        }
        State::Connecting => {
            if let Some(host) = raw.strip_prefix("Opening SSH jump to ") {
                return language.message("app.message.connecting_jump", &[("host", host.into())]);
            }
            if let Some(host) = raw.strip_prefix("Connecting to ") {
                return language.message("app.message.connecting_host", &[("host", host.into())]);
            }
            "app.message.connecting"
        }
        State::VerifyingHost => {
            if let Some(host) = raw.strip_prefix("Verifying ") {
                return language.message("app.message.verifying_host", &[("host", host.into())]);
            }
            "app.message.verifying"
        }
        State::Authenticating => {
            if let Some(user) = raw.strip_prefix("Authenticating as ") {
                return language
                    .message("app.message.authenticating_user", &[("user", user.into())]);
            }
            "app.message.authenticating"
        }
        State::AgentNegotiating => match raw {
            "Checking relay agent status" => "app.message.checking_agent",
            "Updating relay agent" => "app.message.updating_agent",
            "Installing relay agent" => "app.message.installing_agent",
            _ => "app.message.agent_negotiating",
        },
        State::Registering => match raw {
            "Registering the publication" => "app.message.registering_publication",
            "Registering the connection" => "app.message.registering_connection",
            _ => "app.message.registering",
        },
        State::Ready => match raw {
            "Relay publish ready" => "app.message.publication_ready",
            "Relay access ready" => "app.message.connection_ready",
            _ => "app.message.ready",
        },
        State::Reclaiming => "app.message.reclaiming",
        State::Stopped => "app.message.stopped",
        State::Idle | State::Backoff | State::Stopping | State::Failed => return raw.to_owned(),
    };
    language.text(key).into()
}

/// Escape terminal controls in untrusted diagnostics without losing Chinese text.
pub fn sanitize_terminal(text: &str) -> String {
    let mut safe = String::with_capacity(text.len());
    for character in text.chars() {
        if (character.is_control() && !matches!(character, '\n' | '\t'))
            || matches!(character, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            safe.extend(character.escape_default());
        } else {
            safe.push(character);
        }
    }
    safe
}
