use super::{Listener, handle};
use crate::{
    lifecycle::Scope,
    store::{Store, random_hex},
};
use std::io;
use tokio::sync::mpsc;

pub(crate) fn pipe_prefix() -> io::Result<String> {
    Ok(format!(
        r"\\.\pipe\ssh-proxy-{}-",
        crate::windows_security::current_sid()?
    ))
}

pub fn listen(_store: &Store) -> io::Result<Listener> {
    let endpoint = format!("{}{}", pipe_prefix()?, random_hex(12));
    let first = crate::windows_security::create_pipe(&endpoint, true)?;
    let (sender, commands) = mpsc::channel(8);
    let name = endpoint.clone();
    let scope = Scope::new();
    let cancel = scope.token().clone();
    scope.spawn(async move {
        let mut server = first;
        let mut tasks = tokio::task::JoinSet::new();
        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => break,
                connected = server.connect() => {
                    if connected.is_err() {
                        break;
                    }
                }
                _ = tasks.join_next(), if !tasks.is_empty() => continue,
            }
            while tasks.try_join_next().is_some() {}
            // Keep one of the 17 pipe instances available for accepting peers.
            // Reuse it when saturated instead of attempting an 18th instance.
            if tasks.len() >= 16
                || crate::windows_security::verify_pipe_peer(&server, true).is_err()
            {
                if server.disconnect().is_err() {
                    break;
                }
                continue;
            }
            let next = match crate::windows_security::create_pipe(&name, false) {
                Ok(pipe) => pipe,
                Err(_) => break,
            };
            let connected = std::mem::replace(&mut server, next);
            let sender = sender.clone();
            tasks.spawn(async move {
                let _ = handle(connected, sender).await;
            });
        }
        tasks.shutdown().await;
    });
    Ok(Listener {
        endpoint,
        commands,
        scope,
    })
}

pub(crate) async fn connect(
    endpoint: &str,
) -> io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    let prefix = pipe_prefix()?;
    if !endpoint.starts_with(&prefix) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "invalid account IPC namespace",
        ));
    }
    let stream = tokio::net::windows::named_pipe::ClientOptions::new()
        .security_qos_flags(windows_sys::Win32::Storage::FileSystem::SECURITY_IDENTIFICATION)
        .open(endpoint)?;
    crate::windows_security::verify_pipe_peer(&stream, false)?;
    Ok(stream)
}
