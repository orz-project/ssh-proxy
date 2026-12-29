#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
use unix::connect;
#[cfg(unix)]
pub use unix::listen;
#[cfg(windows)]
pub(crate) use windows::connect;
#[cfg(windows)]
pub use windows::listen;
#[cfg(all(test, windows))]
pub(crate) use windows::pipe_prefix;

use crate::{lifecycle::Scope, store::Registration};
use ssh_proxy_protocol::{Empty, ErrorPayload, Framed, Kind, Reclaim, StopPayload, StopReason};
use std::{io, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{mpsc, oneshot},
    time::timeout,
};

pub enum Command {
    Reclaim {
        reclaim: Reclaim,
        reply: oneshot::Sender<bool>,
        flushed: oneshot::Receiver<()>,
    },
    Stop {
        reason: StopReason,
        reply: oneshot::Sender<bool>,
        flushed: oneshot::Receiver<()>,
    },
}

pub struct Listener {
    pub endpoint: String,
    pub commands: mpsc::Receiver<Command>,
    pub(crate) scope: Scope,
}

impl Listener {
    /// Called only after the active loop has let stop/reclaim replies flush.
    /// IPC has a separate scope so draining forwarding never cancels its own
    /// release acknowledgement before the requesting peer can receive it.
    pub(crate) async fn close_and_wait(&self) {
        self.scope.close_and_wait().await;
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.endpoint);
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.scope.cancel();
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.endpoint);
    }
}

async fn handle<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    sender: mpsc::Sender<Command>,
) -> io::Result<()> {
    timeout(Duration::from_secs(5), async {
        let mut framed = Framed::new(stream);
        let frame = framed.recv().await.map_err(io::Error::other)?;
        match frame.kind {
            Kind::Ping => framed
                .send(Kind::Pong, frame.request_id, &Empty {})
                .await
                .map_err(io::Error::other)?,
            Kind::Reclaim => {
                let reclaim = frame.decode().map_err(io::Error::other)?;
                let (reply, receive) = oneshot::channel();
                let (flush, flushed) = oneshot::channel();
                sender
                    .send(Command::Reclaim {
                        reclaim,
                        reply,
                        flushed,
                    })
                    .await
                    .map_err(io::Error::other)?;
                if receive.await.unwrap_or(false) {
                    framed
                        .send(Kind::Ack, frame.request_id, &Empty {})
                        .await
                        .map_err(io::Error::other)?;
                } else {
                    framed
                        .send(
                            Kind::Error,
                            frame.request_id,
                            &ErrorPayload {
                                code: "RECLAIM_DENIED".into(),
                                message: "session identity or instance did not match".into(),
                                retryable: false,
                            },
                        )
                        .await
                        .map_err(io::Error::other)?;
                }
                let _ = flush.send(());
            }
            Kind::Stop => {
                let payload: StopPayload = frame.decode().map_err(io::Error::other)?;
                let (reply, receive) = oneshot::channel();
                let (flush, flushed) = oneshot::channel();
                sender
                    .send(Command::Stop {
                        reason: payload.reason,
                        reply,
                        flushed,
                    })
                    .await
                    .map_err(io::Error::other)?;
                if receive.await.unwrap_or(false) {
                    framed
                        .send(Kind::Ack, frame.request_id, &Empty {})
                        .await
                        .map_err(io::Error::other)?;
                } else {
                    framed
                        .send(
                            Kind::Error,
                            frame.request_id,
                            &ErrorPayload {
                                code: "STOP_FAILED".into(),
                                message: "session failed to release resources".into(),
                                retryable: true,
                            },
                        )
                        .await
                        .map_err(io::Error::other)?;
                }
                let _ = flush.send(());
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "unsupported IPC request",
                ));
            }
        }
        Ok(())
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "IPC deadline exceeded"))?
}

pub async fn alive(registration: &Registration) -> io::Result<bool> {
    timeout(Duration::from_secs(1), async {
        let stream = match connect(&registration.endpoint).await {
            Ok(stream) => stream,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                return Ok(false);
            }
            Err(error) => return Err(error),
        };
        let mut framed = Framed::new(stream);
        framed
            .send(Kind::Ping, 1, &Empty {})
            .await
            .map_err(io::Error::other)?;
        let response = framed.recv().await.map_err(io::Error::other)?;
        if response.kind != Kind::Pong || response.request_id != 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid IPC probe response",
            ));
        }
        response.decode::<Empty>().map_err(io::Error::other)?;
        Ok(true)
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "IPC liveness probe timed out"))?
}

pub async fn reclaim(registration: &Registration, secret: &str) -> io::Result<()> {
    timeout(Duration::from_secs(5), async {
        let mut framed = Framed::new(connect(&registration.endpoint).await?);
        framed
            .send(
                Kind::Reclaim,
                1,
                &Reclaim {
                    session_id: registration.session_id.clone(),
                    resume_secret: secret.into(),
                    instance_id: registration.instance_id.clone(),
                },
            )
            .await
            .map_err(io::Error::other)?;
        let response = framed.recv().await.map_err(io::Error::other)?;
        if response.kind != Kind::Ack || response.request_id != 1 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "reclaim denied",
            ));
        }
        response.decode::<Empty>().map_err(io::Error::other)?;
        Ok(())
    })
    .await
    .map_err(|_| {
        io::Error::new(
            io::ErrorKind::TimedOut,
            "reclaim release acknowledgement timed out",
        )
    })?
}

/// Pushes an immediate stop command to an active relay session over IPC.
/// Returns `Ok(true)` if the session acknowledged release or was already gone,
/// or `Err` on timeout / communication error.
pub async fn stop(registration: &Registration, reason: StopReason) -> io::Result<bool> {
    timeout(Duration::from_secs(3), async {
        let stream = match connect(&registration.endpoint).await {
            Ok(stream) => stream,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                return Ok(true);
            }
            Err(error) => return Err(error),
        };
        let mut framed = Framed::new(stream);
        framed
            .send(Kind::Stop, 1, &StopPayload { reason })
            .await
            .map_err(io::Error::other)?;
        let response = framed.recv().await.map_err(io::Error::other)?;
        if response.kind != Kind::Ack || response.request_id != 1 {
            return Err(io::Error::other("stop request rejected by session"));
        }
        response.decode::<Empty>().map_err(io::Error::other)?;
        Ok(true)
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "IPC stop request timed out"))?
}
