mod i18n;

use clap::{Args, CommandFactory, Parser, Subcommand};
use i18n::{argument_help, command_about, command_after_help};
use ssh_proxy_app::{config::AppConfig, logging::LogLevel, presentation::Language};
use ssh_proxy_core::{KillTarget, Retry, RetryDelay};
use std::{net::Ipv6Addr, num::NonZeroU16, path::PathBuf, str::FromStr};

#[derive(Parser)]
#[command(name = "ssh-proxy", version, disable_help_subcommand = true)]
pub struct Cli {
    #[command(flatten)]
    pub common: Common,
    #[command(subcommand)]
    pub command: Option<Command>,
}

/// Use the same language for the root command, nested commands and generated help.
pub fn localized_command() -> clap::Command {
    command_for_language(crate::locale::language())
}

pub fn command_for_language(language: Language) -> clap::Command {
    fn localize(mut command: clap::Command, language: Language) -> clap::Command {
        let has_version = command.get_version().is_some();
        let name = command.get_name().to_owned();
        command = command
            .about(command_about(language, &name))
            .after_help(command_after_help(language, &name))
            .help_template(language.text("cli.help.template"))
            .subcommand_help_heading(language.text("cli.help.commands_heading"))
            .subcommand_value_name(language.text("cli.help.command_value"))
            .mut_args(|mut arg| {
                if let Some(help) = argument_help(language, &name, arg.get_id().as_str()) {
                    arg = arg.help(help);
                }
                if arg.get_id().as_str() == "local" {
                    arg = arg.value_parser(move |value: &str| {
                        value
                            .parse::<LocalEndpoint>()
                            .map_err(|key| language.text(key))
                    });
                }
                if arg.get_id().as_str() == "log_level" {
                    arg = arg.value_parser(move |value: &str| {
                        value
                            .parse::<LogLevel>()
                            .map_err(|_| language.text("cli.parse.log_level").to_owned())
                    });
                }
                if arg.get_id().as_str() == "retry" {
                    arg = arg.value_parser(move |value: &str| {
                        value
                            .parse::<Retry>()
                            .map_err(|_| language.text("cli.parse.retry").to_owned())
                    });
                }
                if arg.get_id().as_str() == "retry_delay" {
                    arg = arg.value_parser(move |value: &str| {
                        value
                            .parse::<RetryDelay>()
                            .map_err(|_| language.text("cli.parse.retry_delay").to_owned())
                    });
                }
                if arg.is_positional() {
                    arg.help_heading(language.text("cli.help.arguments_heading"))
                } else {
                    arg.help_heading(language.text("cli.help.options_heading"))
                }
            })
            .disable_help_flag(true)
            .disable_version_flag(true)
            .arg(
                clap::Arg::new("help")
                    .short('h')
                    .long("help")
                    .help(language.text("cli.help.show_help"))
                    .help_heading(language.text("cli.help.options_heading"))
                    .action(clap::ArgAction::Help),
            );
        if has_version {
            command = command.arg(
                clap::Arg::new("version")
                    .short('V')
                    .long("version")
                    .help(language.text("cli.help.show_version"))
                    .help_heading(language.text("cli.help.options_heading"))
                    .action(clap::ArgAction::Version),
            );
        }
        command.mut_subcommands(|command| localize(command, language))
    }
    localize(Cli::command(), language)
}

#[derive(Args, Default)]
pub struct Common {
    #[arg(long, global = true, value_name = "DEST")]
    pub relay: Option<String>,
    #[arg(long, global = true, value_name = "FILE", conflicts_with = "password")]
    pub identity: Option<PathBuf>,
    #[arg(long, global = true, value_name = "FILE")]
    pub known_hosts: Option<PathBuf>,
    #[arg(long, global = true)]
    pub password: bool,
    #[arg(long, global = true, value_name = "on|off|N")]
    pub retry: Option<Retry>,
    #[arg(long, global = true, value_name = "auto|SECONDS")]
    pub retry_delay: Option<RetryDelay>,
    #[arg(long, global = true, value_name = "LEVEL")]
    pub log_level: Option<LogLevel>,
    #[arg(long, global = true, value_name = "FILE")]
    pub config: Option<PathBuf>,
    #[arg(long = "relay-agent-path", global = true, value_name = "PATH")]
    pub agent_path: Option<String>,
    #[arg(long, global = true)]
    pub json: bool,
    #[arg(long, global = true)]
    pub verbose: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct LocalEndpoint {
    pub(crate) host: String,
    pub(crate) port: u16,
}

impl FromStr for LocalEndpoint {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        const INVALID: &str = "cli.parse.local";
        let (host, port) = value.rsplit_once(':').unwrap_or(("127.0.0.1", value));
        let host = if let Some(address) = host.strip_prefix('[') {
            let address = address.strip_suffix(']').ok_or(INVALID)?;
            if address.len() > 253 {
                return Err(INVALID);
            }
            let ipv6 = if let Some((ipv6, scope)) = address.split_once('%') {
                if ipv6.is_empty()
                    || scope.is_empty()
                    || scope.contains('%')
                    || scope.chars().any(|ch| {
                        ch.is_control()
                            || ch.is_whitespace()
                            || matches!(
                                ch,
                                '[' | ']'
                                    | ','
                                    | '*'
                                    | '?'
                                    | '!'
                                    | '@'
                                    | '|'
                                    | '#'
                                    | '/'
                                    | '\\'
                                    | ':'
                            )
                    })
                {
                    return Err(INVALID);
                }
                ipv6
            } else {
                address
            };
            ipv6.parse::<Ipv6Addr>().map_err(|_| INVALID)?;
            address
        } else {
            if host.is_empty()
                || host.len() > 253
                || !host
                    .chars()
                    .all(|ch| ch.is_alphanumeric() || matches!(ch, '.' | '-' | '_'))
            {
                return Err(INVALID);
            }
            host
        };
        if !port.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(INVALID);
        }
        Ok(Self {
            host: host.to_owned(),
            port: port.parse::<NonZeroU16>().map_err(|_| INVALID)?.get(),
        })
    }
}

#[derive(Args)]
#[group(id = "kill_target", required = true, multiple = false)]
pub struct KillArgs {
    #[arg(long = "proxy-port", value_name = "PORT", value_parser = clap::value_parser!(u16).range(1..))]
    pub relay_port: Option<u16>,
    #[arg(long, value_name = "ID")]
    pub session: Option<String>,
    #[arg(long)]
    pub all: bool,
}

impl KillArgs {
    pub fn into_target(self) -> KillTarget {
        if let Some(relay_port) = self.relay_port {
            KillTarget::RelayPort { relay_port }
        } else if let Some(session_id) = self.session {
            KillTarget::Session { session_id }
        } else {
            KillTarget::All
        }
    }
}

#[derive(Subcommand)]
pub enum Command {
    Interactive,

    Web {
        #[arg(long, value_name = "PORT")]
        port: Option<u16>,
        #[arg(long, value_name = "HOST")]
        host: Option<String>,
        #[arg(long = "unsafe")]
        unsafe_mode: bool,
        #[arg(long = "disable-auth")]
        disable_auth: bool,
    },

    Publish {
        #[arg(long, value_name = "[HOST:]PORT")]
        local: LocalEndpoint,
        #[arg(long = "proxy-port", value_name = "PORT", value_parser = clap::value_parser!(u16).range(1..))]
        relay_port: u16,
        #[arg(long)]
        install_agent: bool,
        #[arg(long)]
        device: Option<String>,
    },

    Connect {
        #[arg(long, value_name = "[HOST:]PORT")]
        local: LocalEndpoint,
        #[arg(long = "proxy-port", value_name = "PORT", value_parser = clap::value_parser!(u16).range(1..))]
        relay_port: u16,
        #[arg(long)]
        device: Option<String>,
    },

    List,

    Kill {
        #[command(flatten)]
        target: KillArgs,
    },

    Speed {
        #[arg(long = "proxy-port", value_name = "PORT", value_parser = clap::value_parser!(u16).range(1..))]
        relay_port: Option<u16>,
    },

    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },

    Agent {
        #[command(subcommand)]
        command: AgentCommand,
    },
}

#[derive(Subcommand)]
pub enum ConfigCommand {
    Show,
}

#[derive(Subcommand)]
pub enum AgentCommand {
    Check,

    Install {
        #[arg(value_name = "AGENT_FILE")]
        path: Option<PathBuf>,
    },
}

impl Command {
    pub fn apply_web_options(&self, settings: &mut AppConfig) -> Result<(), clap::Error> {
        self.apply_web_options_for_language(settings, crate::locale::language())
    }

    pub(crate) fn apply_web_options_for_language(
        &self,
        settings: &mut AppConfig,
        language: Language,
    ) -> Result<(), clap::Error> {
        if let Self::Web {
            port,
            host,
            unsafe_mode,
            disable_auth,
        } = self
        {
            let unsafe_enabled = settings.unsafe_mode || *unsafe_mode;
            if !unsafe_enabled && (host.is_some() || *disable_auth) {
                let message = language.text("cli.parse.unsafe_web");
                let mut command = command_for_language(language);
                let usage = command.render_usage();
                let mut error = command.error(clap::error::ErrorKind::ArgumentConflict, message);
                error.insert(
                    clap::error::ContextKind::Custom,
                    clap::error::ContextValue::String(message.into()),
                );
                error.insert(
                    clap::error::ContextKind::Usage,
                    clap::error::ContextValue::StyledStr(usage),
                );
                return Err(error);
            }
            settings.web_port = port.unwrap_or(settings.web_port);
            settings.unsafe_mode = unsafe_enabled;
            settings.disable_auth |= *disable_auth;
            if let Some(host) = host {
                settings.host.clone_from(host);
            }
        }
        Ok(())
    }
}
