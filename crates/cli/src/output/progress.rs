use super::format_state;
use ssh_proxy_app::{
    config::AppConfig,
    presentation::{Language, TerminalBlock, TerminalTag},
};
use ssh_proxy_core::{Action, AuthMode, Config, Endpoint, KillTarget, Retry, RetryDelay, State};
use std::path::Path;

/// Local runtime details for the single verbose startup block.
pub struct RuntimeContext<'a> {
    pub config_path: &'a Path,
    pub settings: &'a AppConfig,
    pub task_id: Option<&'a str>,
}

/// Terminal-only context and progress. JSON events keep their original payloads.
pub struct TaskProgress {
    action: Action,
    verbose: bool,
    language: Language,
    last_line: Option<String>,
    stopped: bool,
}

impl TaskProgress {
    pub fn new(action: &Action, verbose: bool, language: Language) -> Self {
        Self {
            action: action.clone(),
            verbose,
            language,
            last_line: None,
            stopped: false,
        }
    }

    pub fn start(&self, config: &Config, runtime: Option<RuntimeContext<'_>>) -> String {
        let language = self.language;
        let title = language.text(match &self.action {
            Action::Publish { .. } => "cli.output.starting_publish",
            Action::Connect { .. } => "cli.output.starting_connect",
            Action::List => "cli.output.starting_list",
            Action::Kill { .. } => "cli.output.starting_kill",
            Action::Speed { .. } => "cli.output.starting_speed",
            Action::AgentCheck => "cli.output.starting_agent_check",
            Action::AgentInstallEmbedded
            | Action::AgentInstall { .. }
            | Action::AgentInstallCli { .. } => "cli.output.starting_agent_install",
        });
        let mut block = TerminalBlock::new(TerminalTag::Info, title);
        block.kv(
            language.text("cli.output.relay"),
            ssh_destination(&config.relay),
        );
        match &self.action {
            Action::Publish {
                relay_port,
                target_host,
                target_port,
                ..
            } => {
                block.kv(
                    language.text("cli.output.proxy_port"),
                    relay_port.to_string(),
                );
                block.kv(
                    language.text("cli.output.target"),
                    socket_address(target_host, *target_port),
                );
            }
            Action::Connect {
                relay_port,
                local_host,
                local_port,
                ..
            } => {
                block.kv(
                    language.text("cli.output.proxy_port"),
                    relay_port.to_string(),
                );
                block.kv(
                    language.text("cli.output.local"),
                    socket_address(local_host, *local_port),
                );
            }
            Action::Kill { target } => match target {
                KillTarget::RelayPort { relay_port } => {
                    block.kv(
                        language.text("cli.output.scope"),
                        format!("{} {relay_port}", language.text("cli.output.proxy_port")),
                    );
                }
                KillTarget::Session { session_id } => {
                    block.kv(
                        language.text("cli.output.scope"),
                        format!("{} {session_id}", language.text("cli.output.session")),
                    );
                }
                KillTarget::All => {
                    block.kv(
                        language.text("cli.output.scope"),
                        language.text("cli.output.all_sessions_for_this_account"),
                    );
                }
            },
            Action::Speed { relay_port } => {
                block.kv_opt(
                    language.text("cli.output.proxy_port"),
                    relay_port.map(|port| port.to_string()),
                );
                block.kv(
                    language.text("cli.output.mode"),
                    language.text(if relay_port.is_some() {
                        "cli.output.local_publisher"
                    } else {
                        "cli.output.local_relay"
                    }),
                );
            }
            _ => {}
        }
        let mut output = block.finish();
        if self.verbose {
            let mut debug = TerminalBlock::new(
                TerminalTag::Debug,
                language.text("cli.output.runtime_parameters"),
            );
            if let Some(runtime) = &runtime {
                append_runtime_paths(&mut debug, runtime.config_path, runtime.settings, language);
            }
            for (index, jump) in config.jumps.iter().enumerate() {
                debug.kv(
                    language.text("cli.output.jump"),
                    format!("{}  {}", index + 1, ssh_destination(jump)),
                );
                append_auth(&mut debug, jump, language, "cli.output.jump_auth");
            }
            debug.kv(
                language.text("cli.output.relay"),
                ssh_destination(&config.relay),
            );
            debug.kv(
                language.text("cli.output.connect_timeout"),
                format!("{} s", config.connect_timeout_secs),
            );
            append_auth(
                &mut debug,
                &config.relay,
                language,
                "cli.output.authentication",
            );
            debug.kv(
                language.text("cli.output.agent_path"),
                if config.agent_path_explicit {
                    config.agent_path.as_str()
                } else {
                    language.text("cli.output.agent_path_auto")
                },
            );
            if self.long_running() {
                let retry = match config.retry {
                    Retry::Off | Retry::Count(0) => language.text("cli.output.off").into(),
                    Retry::On => language.text("cli.output.unlimited").into(),
                    Retry::Count(count) => language.message(
                        if count == 1 {
                            "cli.output.retry_count_one"
                        } else {
                            "cli.output.retry_count_many"
                        },
                        &[("count", count.to_string())],
                    ),
                };
                let delay = match config.retry_delay {
                    RetryDelay::Auto => language.text("cli.output.retry_auto").into(),
                    RetryDelay::Seconds(seconds) => format!("{seconds} s"),
                };
                let retry = if matches!(config.retry, Retry::Off | Retry::Count(0)) {
                    retry
                } else {
                    format!("{retry} / {delay}")
                };
                debug.kv(language.text("cli.output.retry"), retry);
            }
            if let Some(runtime) = runtime {
                debug.kv_opt(language.text("cli.output.task"), runtime.task_id);
            }
            output.push_str(&debug.finish());
        }
        output
    }

    pub fn state(
        &mut self,
        state: State,
        message: &str,
        retry_ms: Option<u64>,
        address: Option<&str>,
        has_result: bool,
    ) -> Option<String> {
        // A final result/error already explains completion. Do not add a
        // generic "stopped" or repeat the failure as a separate status line.
        let installing = state == State::AgentNegotiating
            && matches!(message, "Installing relay agent" | "Updating relay agent");
        if state == State::Failed
            || (!self.verbose && state == State::Connecting)
            || (!self.long_running()
                && (has_result || (!self.verbose && !installing && state != State::Stopped)))
        {
            return None;
        }
        let line = if state == State::Ready {
            self.ready(message, address)?
        } else {
            format_state(
                state,
                message,
                retry_ms,
                address,
                self.verbose,
                self.language,
            )?
        };
        // Authentication updates and lag recovery can replay the last event.
        if self.last_line.as_ref() == Some(&line) {
            return None;
        }
        self.last_line = Some(line.clone());
        if state == State::Stopped {
            self.stopped = true;
        }
        Some(line)
    }

    pub fn finish(&mut self, stopped_message: Option<&str>, has_result: bool) -> Option<String> {
        if self.stopped {
            return None;
        }
        self.state(
            State::Stopped,
            stopped_message.unwrap_or_else(|| Language::English.text("app.message.stopped")),
            None,
            None,
            has_result,
        )
    }

    fn ready(&self, message: &str, address: Option<&str>) -> Option<String> {
        let language = self.language;
        let block = match &self.action {
            Action::Publish {
                target_host,
                target_port,
                ..
            } => {
                let mut block = TerminalBlock::new(
                    TerminalTag::Success,
                    language.text("cli.output.publication_ready"),
                );
                if let Some(address) = address {
                    block.kv(
                        language.text("cli.output.route"),
                        language.message(
                            "cli.output.route_publish",
                            &[
                                ("relay", address.into()),
                                ("target", socket_address(target_host, *target_port)),
                            ],
                        ),
                    );
                }
                block
            }
            Action::Connect { relay_port, .. } => {
                let mut block = TerminalBlock::new(
                    TerminalTag::Success,
                    language.text("cli.output.connection_ready"),
                );
                if let Some(address) = address {
                    block.kv(
                        language.text("cli.output.route"),
                        language.message(
                            "cli.output.route_connect",
                            &[("local", address.into()), ("port", relay_port.to_string())],
                        ),
                    );
                }
                block
            }
            _ => return format_state(State::Ready, message, None, address, self.verbose, language),
        };
        Some(block.finish())
    }

    fn long_running(&self) -> bool {
        matches!(self.action, Action::Publish { .. } | Action::Connect { .. })
    }
}

pub fn format_runtime_paths(path: &Path, settings: &AppConfig, language: Language) -> String {
    let mut block = TerminalBlock::new(
        TerminalTag::Debug,
        language.text("cli.output.runtime_parameters"),
    );
    append_runtime_paths(&mut block, path, settings, language);
    block.finish()
}

fn append_runtime_paths(
    block: &mut TerminalBlock,
    path: &Path,
    settings: &AppConfig,
    language: Language,
) {
    let log = if settings.log_level == ssh_proxy_app::logging::LogLevel::Off {
        language.text("cli.output.off").into()
    } else {
        let level = match settings.log_level {
            ssh_proxy_app::logging::LogLevel::Debug => "debug",
            ssh_proxy_app::logging::LogLevel::Info => "info",
            ssh_proxy_app::logging::LogLevel::Warn => "warn",
            ssh_proxy_app::logging::LogLevel::Error => "error",
            ssh_proxy_app::logging::LogLevel::Off => "off",
        };
        format!(
            "{} ({level})",
            path.with_file_name("ssh-proxy.log").display()
        )
    };
    block.kv(
        language.text("cli.output.config_path"),
        path.display().to_string(),
    );
    block.kv(language.text("cli.output.log_path"), log);
}

fn append_auth(
    block: &mut TerminalBlock,
    endpoint: &Endpoint,
    language: Language,
    auth_label: &str,
) {
    let auth = match endpoint.auth {
        AuthMode::Auto => language.text("cli.output.auto"),
        AuthMode::Key => language.text("cli.output.private_key"),
        AuthMode::Agent => "SSH agent",
        AuthMode::Password => language.text("cli.output.password_interactive"),
    };
    block.kv(language.text(auth_label), auth);
    for identity in &endpoint.identities {
        block.kv(
            language.text("cli.output.identity_file"),
            identity.display().to_string(),
        );
    }
    for path in &endpoint.known_hosts {
        block.kv(
            language.text("cli.output.known_hosts"),
            path.display().to_string(),
        );
    }
}

fn ssh_destination(endpoint: &Endpoint) -> String {
    let address = socket_address(&endpoint.host, endpoint.port);
    if endpoint.user.is_empty() {
        address
    } else {
        format!("{}@{address}", endpoint.user)
    }
}

fn socket_address(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}
