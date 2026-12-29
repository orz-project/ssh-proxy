mod assets;
pub mod auth;
pub mod routes;
pub mod sse;

use axum::http::HeaderMap;
use ssh_proxy_app::{
    AppError, Limits, TaskManager, config,
    diagnostic::LocalizedText,
    logging::{LogLevel, Logger},
    presentation::{Language, TerminalBlock, TerminalTag, render_terminal, stdout_color},
    request::TaskOptions,
};
use ssh_proxy_core::{AgentAsset, Retry, RetryDelay};
use std::{
    future::Future,
    net::{Ipv4Addr, Ipv6Addr},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicI32, Ordering},
    },
};
use tokio::{net::TcpListener, sync::watch};

#[derive(Default)]
pub struct Startup {
    pub defaults: TaskOptions,
    pub log_level: Option<LogLevel>,
    pub retry: Option<Retry>,
    pub retry_delay: Option<RetryDelay>,
    pub host: Option<String>,
    pub unsafe_mode: bool,
    pub disable_auth: bool,
    pub json_output: bool,
    /// Terminal startup text only; the browser UI remains Chinese.
    pub console_language: Option<Language>,
}

#[derive(Clone)]
pub struct AppState {
    pub(crate) config_path: Arc<PathBuf>,
    pub(crate) tasks: TaskManager,
    pub(crate) sessions: Arc<Mutex<auth::SessionPool>>,
    pub(crate) port: u16,
    pub(crate) startup: Arc<Startup>,
    pub(crate) agent_assets: &'static [AgentAsset],
    pub(crate) logger: Logger,
    pub(crate) shutdown: watch::Sender<bool>,
}

impl AppState {
    pub(crate) fn trusted_browser_request(
        &self,
        headers: &HeaderMap,
        origin_is_required: bool,
    ) -> bool {
        auth::trusted_browser_request(
            headers,
            self.port,
            self.startup.unsafe_mode,
            origin_is_required,
        )
    }
}

/// Serves the embedded Web UI until the process receives a shutdown signal.
pub async fn serve(
    config_path: PathBuf,
    port: u16,
    startup: Startup,
    logger: Logger,
    shutdown_signal: impl Future<Output = i32> + Send + 'static,
) -> Result<i32, AppError> {
    serve_with_agent_assets(config_path, port, startup, logger, shutdown_signal, &[]).await
}

/// Serves the Web UI with the relay agent binaries embedded in the client.
pub async fn serve_with_agent_assets(
    config_path: PathBuf,
    port: u16,
    startup: Startup,
    logger: Logger,
    shutdown_signal: impl Future<Output = i32> + Send + 'static,
    agent_assets: &'static [AgentAsset],
) -> Result<i32, AppError> {
    let host = startup.host.as_deref().unwrap_or(config::DEFAULT_WEB_HOST);
    config::validate_web_options(host, startup.unsafe_mode, startup.disable_auth)
        .map_err(|text| AppError::localized_failed("WEB_ERROR", text))?;
    let listener = TcpListener::bind((host, port)).await.map_err(|error| {
        AppError::localized_failed(
            "WEB_ERROR",
            LocalizedText::message("web.cli.start_error", &[("error", error.to_string())]),
        )
    })?;
    let address = listener.local_addr().map_err(|error| {
        AppError::localized_failed(
            "WEB_ERROR",
            LocalizedText::message("web.cli.address_error", &[("error", error.to_string())]),
        )
    })?;
    let bootstrap_capability = if startup.disable_auth {
        None
    } else {
        Some(
            auth::new_session_token()
                .map_err(|text| AppError::localized_failed("WEB_ERROR", text))?,
        )
    };
    let json_output = startup.json_output;
    let language = startup.console_language.unwrap_or(Language::Chinese);
    let state = AppState {
        config_path: Arc::new(config_path),
        tasks: TaskManager::new(logger.clone(), Limits::default()),
        sessions: Arc::new(Mutex::new(auth::SessionPool::new(
            bootstrap_capability.clone(),
        ))),
        port: address.port(),
        startup: Arc::new(startup),
        agent_assets,
        logger,
        shutdown: watch::channel(false).0,
    };

    state
        .logger
        .write(LogLevel::Info, Language::Chinese.text("web.cli.started"))
        .map_err(|error| AppError::failed("WEB_ERROR", error.to_string()))?;
    let mut browser_address = address;
    if address.ip().is_unspecified() {
        browser_address.set_ip(if address.is_ipv4() {
            Ipv4Addr::LOCALHOST.into()
        } else {
            Ipv6Addr::LOCALHOST.into()
        });
    }
    let mut url = format!("http://{browser_address}/");
    if let Some(capability) = bootstrap_capability {
        url.push_str(&format!("#token={capability}"));
    }
    if json_output {
        println!(
            "{}",
            serde_json::json!({
                "url": url,
                "listen": address.to_string(),
            })
        );
    } else {
        let mut block = TerminalBlock::new(TerminalTag::Success, language.text("web.cli.started"));
        block.kv(language.text("web.cli.console_url_label"), &url);
        if address.ip().is_unspecified() {
            block.kv(
                language.text("web.cli.listen_address_label"),
                address.to_string(),
            );
        }
        print!("{}", render_terminal(&block.finish(), stdout_color()));
    }
    let exit_code = Arc::new(AtomicI32::new(0));
    let shutdown_code = Arc::clone(&exit_code);
    let shutdown_state = state.clone();
    let result = axum::serve(listener, routes::router(state.clone()))
        .with_graceful_shutdown(async move {
            shutdown_code.store(shutdown_signal.await, Ordering::Relaxed);
            shutdown_state.shutdown.send_replace(true);
            shutdown_state.tasks.shutdown().await;
        })
        .await
        .map_err(|error| {
            AppError::localized_failed(
                "WEB_ERROR",
                LocalizedText::message("web.cli.stopped_error", &[("error", error.to_string())]),
            )
        });
    state.tasks.shutdown().await;
    result.map(|()| exit_code.load(Ordering::Relaxed))
}

#[cfg(test)]
mod tests;
