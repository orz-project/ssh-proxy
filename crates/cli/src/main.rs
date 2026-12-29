mod args;
mod auth;
mod console;
mod locale;
mod output;
mod runner;

use args::{Cli, Command, ConfigCommand};
use clap::FromArgMatches;
use locale::Language;
use runner::{RunMode, embedded_agent_assets, run_task};
use ssh_proxy_app::{
    AppError,
    config::{self},
    diagnostic::{LocalizedText, extract_localized_io},
    errors::{EXIT_OK, EXIT_SIGINT, EXIT_USAGE},
    logging::{LogLevel, Logger},
    request::TaskOptions,
};
use ssh_proxy_core::AuthMode;
use std::io::{self, Write};

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() {
    if console::should_start() {
        std::process::exit(execute_console(args::Common::default()).await);
    }
    let language = locale::language();
    let matches = match args::localized_command().try_get_matches() {
        Ok(matches) => matches,
        Err(error) => exit_cli_error(error, language),
    };
    let cli =
        Cli::from_arg_matches(&matches).unwrap_or_else(|error| exit_cli_error(error, language));
    if matches!(cli.command, Some(Command::Interactive)) {
        std::process::exit(execute_console(cli.common).await);
    }
    std::process::exit(execute(cli, false).await);
}

async fn execute_console(defaults: args::Common) -> i32 {
    match console::run(defaults).await {
        Ok(code) => code,
        Err(error) => {
            let error = AppError::localized_failed("IO_ERROR", extract_localized_io(&error));
            let _ = output::report_app_error(
                &error,
                false,
                locale::language(),
                output::stderr_color(),
                &mut io::stdout(),
                &mut io::stderr(),
            );
            error.exit_code
        }
    }
}

async fn execute(cli: Cli, interactive: bool) -> i32 {
    let language = locale::language();
    let json_output = cli.common.json;
    match run(cli, interactive).await {
        Ok(code) => code,
        Err(error) => {
            let _ = output::report_app_error(
                &error,
                json_output,
                language,
                output::stderr_color(),
                &mut io::stdout(),
                &mut io::stderr(),
            );
            error.exit_code
        }
    }
}

fn exit_cli_error(error: clap::Error, language: Language) -> ! {
    let _ = print_cli_error(&error, language);
    std::process::exit(error.exit_code());
}

fn print_cli_error(error: &clap::Error, language: Language) -> io::Result<()> {
    if error.use_stderr() {
        io::stderr().write_all(
            output::render_clap_error(error, language, output::stderr_color()).as_bytes(),
        )
    } else {
        io::stdout().write_all(
            output::render_clap_error(error, language, output::stdout_color()).as_bytes(),
        )
    }
}

async fn run(cli: Cli, interactive: bool) -> Result<i32, AppError> {
    let language = locale::language();
    let Some(command) = cli.command else {
        let help = args::localized_command().render_help().to_string();
        io::stdout()
            .write_all(output::format_help(&help).as_bytes())
            .map_err(|error| AppError::failed("IO_ERROR", error.to_string()))?;
        return Ok(EXIT_OK);
    };
    let path = cli
        .common
        .config
        .clone()
        .unwrap_or_else(config::default_path);
    let mut settings = config::load(&path).map_err(|error| {
        AppError::localized_failed(
            "CONFIG_ERROR",
            LocalizedText::with_path_prefix(path.display(), extract_localized_io(&error)),
        )
    })?;
    let common = cli.common;
    if let Err(error) = command.apply_web_options(&mut settings) {
        print_cli_error(&error, language)
            .map_err(|err| AppError::failed("IO_ERROR", err.to_string()))?;
        return Ok(error.exit_code());
    }
    if let Some(level) = common.log_level {
        settings.log_level = level;
    }
    if let Some(retry) = common.retry {
        settings.retry = retry;
    }
    if let Some(delay) = common.retry_delay {
        settings.retry_delay = delay;
    }
    if let Command::Config {
        command: ConfigCommand::Show,
    } = command
    {
        if common.identity.is_some() {
            settings.identity = common.identity;
        }
        if common.known_hosts.is_some() {
            settings.known_hosts = common.known_hosts;
        }
        if !common.json {
            let mut block = output::TerminalBlock::new(
                output::TerminalTag::Info,
                language.text("cli.output.configuration_file"),
            );
            block.kv(language.text("cli.output.path"), path.display().to_string());
            if common.verbose {
                block.kv(
                    language.text("cli.output.note"),
                    language.text("cli.output.effective_config"),
                );
            }
            eprint!(
                "{}",
                output::render_terminal(&block.finish(), output::stderr_color())
            );
        }
        let text = output::format_config(&settings, common.json, language)
            .map_err(|error| AppError::failed("SERIALIZE_ERROR", error))?;
        io::stdout()
            .write_all(
                output::render_result_output(text, common.json, output::stdout_color()).as_bytes(),
            )
            .map_err(|error| AppError::failed("IO_ERROR", error.to_string()))?;
        return Ok(EXIT_OK);
    }

    let logger = Logger::open(&path, settings.log_level).map_err(|error| {
        AppError::localized_failed(
            "LOG_ERROR",
            LocalizedText::wrap("cli.output.log_open", "error", extract_localized_io(&error)),
        )
    })?;
    let auth = if common.password {
        AuthMode::Password
    } else if common.identity.is_some() {
        AuthMode::Key
    } else {
        AuthMode::Auto
    };
    let mut options = TaskOptions {
        relay: common.relay.unwrap_or_default(),
        identity: common.identity,
        known_hosts: common.known_hosts,
        auth,
        ..TaskOptions::default()
    };
    if let Some(agent_path) = common.agent_path {
        options.agent_path = agent_path;
        options.agent_path_explicit = true;
    }
    let result = if let Command::Web { .. } = command {
        if common.verbose && !common.json {
            eprint!(
                "{}",
                output::render_terminal(
                    &output::format_runtime_paths(&path, &settings, language),
                    output::stderr_color()
                )
            );
        }
        let startup = ssh_proxy_web::Startup {
            defaults: options,
            log_level: common.log_level,
            retry: common.retry,
            retry_delay: common.retry_delay,
            host: Some(settings.host),
            unsafe_mode: settings.unsafe_mode,
            disable_auth: settings.disable_auth,
            json_output: common.json,
            console_language: Some(language),
        };
        ssh_proxy_web::serve_with_agent_assets(
            path,
            settings.web_port,
            startup,
            logger.clone(),
            register_stop_signal(),
            embedded_agent_assets(),
        )
        .await
    } else {
        run_task(
            command,
            options,
            &settings,
            &logger,
            &path,
            RunMode {
                json_output: common.json,
                verbose: common.verbose,
                interactive,
            },
        )
        .await
    };
    if let Err(error) = &result {
        let _ = logger.write(LogLevel::Error, &error.formatted());
    }
    result
}

#[cfg(unix)]
pub(crate) fn register_stop_signal() -> impl std::future::Future<Output = i32> + Send + 'static {
    use tokio::signal::unix::{SignalKind, signal};
    let mut interrupt = signal(SignalKind::interrupt()).expect("SIGINT registration");
    let mut terminate = signal(SignalKind::terminate()).expect("SIGTERM registration");
    async move {
        tokio::select! {
            _ = interrupt.recv() => EXIT_SIGINT,
            _ = terminate.recv() => ssh_proxy_app::errors::EXIT_SIGTERM,
        }
    }
}

#[cfg(not(unix))]
pub(crate) fn register_stop_signal() -> impl std::future::Future<Output = i32> + Send + 'static {
    let mut ctrl_c = tokio::signal::windows::ctrl_c().expect("Ctrl+C registration");
    async move {
        let _ = ctrl_c.recv().await;
        EXIT_SIGINT
    }
}

#[allow(dead_code)]
const _: i32 = EXIT_USAGE;

#[cfg(test)]
mod tests;
