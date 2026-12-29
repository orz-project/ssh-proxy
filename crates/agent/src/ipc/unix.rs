use super::{Listener, handle};
use crate::{
    lifecycle::Scope,
    store::{Store, random_hex},
};
use std::io;
use tokio::sync::mpsc;

pub fn listen(store: &Store) -> io::Result<Listener> {
    use std::os::unix::fs::PermissionsExt;
    let path = store.directory.join(format!("ipc-{}.sock", random_hex(12)));
    if path.as_os_str().len() > 100 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "private runtime path exceeds Unix socket limit",
        ));
    }
    let listener = tokio::net::UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    let endpoint = path
        .to_str()
        .ok_or_else(|| io::Error::other("IPC path must be UTF-8"))?
        .to_owned();
    let (sender, commands) = mpsc::channel(8);
    let scope = Scope::new();
    let cancel = scope.token().clone();
    scope.spawn(async move {
        let mut tasks = tokio::task::JoinSet::new();
        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => break,
                accepted = listener.accept() => match accepted {
                    Ok((stream, _)) => {
                        if stream.peer_cred().map(|cred| cred.uid() == unsafe { libc::geteuid() }).unwrap_or(false) && tasks.len() < 16 {
                            let sender = sender.clone();
                            tasks.spawn(async move { let _ = handle(stream, sender).await; });
                        }
                    }
                    Err(_) => break,
                },
                _ = tasks.join_next(), if !tasks.is_empty() => {},
            }
        }
        tasks.shutdown().await;
    });
    Ok(Listener {
        endpoint,
        commands,
        scope,
    })
}

pub(super) async fn connect(endpoint: &str) -> io::Result<tokio::net::UnixStream> {
    let stream = tokio::net::UnixStream::connect(endpoint).await?;
    if stream.peer_cred()?.uid() != unsafe { libc::geteuid() } {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "IPC peer belongs to a different user",
        ));
    }
    Ok(stream)
}
