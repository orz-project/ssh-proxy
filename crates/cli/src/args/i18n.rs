//! YAML-backed help metadata; parser identifiers and examples remain unchanged.

use ssh_proxy_app::presentation::Language;

pub(super) fn command_about(language: Language, command: &str) -> &'static str {
    language.text(&format!("cli.help.commands.{command}.about"))
}

pub(super) fn command_after_help(language: Language, command: &str) -> &'static str {
    language.text(&format!("cli.help.commands.{command}.after"))
}

pub(super) fn argument_help(
    language: Language,
    command: &str,
    argument: &str,
) -> Option<&'static str> {
    let argument = match argument {
        "relay" | "identity" | "known_hosts" | "password" | "retry" | "retry_delay"
        | "log_level" | "config" | "agent_path" | "json" | "verbose" | "port" | "host"
        | "unsafe_mode" | "disable_auth" | "install_agent" | "device" | "session" | "all"
        | "path" => argument.to_owned(),
        "local" | "relay_port" => format!("{command}_{argument}"),
        _ => return None,
    };
    Some(language.text(&format!("cli.help.arguments.{argument}")))
}
