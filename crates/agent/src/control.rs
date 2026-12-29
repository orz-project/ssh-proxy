//! Relay control handshake, command dispatch, and framed responses.

use crate::{
    CONTROL_TIMEOUT, Failure, MAX_CONNECTIONS,
    account::{explicit_reclaim, live_records, stop_sessions},
    forward::speed_bridge,
    session::{register, run_active},
    store::Store,
};
use ssh_proxy_protocol::{Empty, ErrorPayload, Frame, Framed, HelloAck, KillRequest, Kind};
use std::{io, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::timeout,
};

pub(crate) async fn serve<S: AsyncRead + AsyncWrite + Unpin>(
    store: &Arc<Store>,
    stream: S,
) -> io::Result<()> {
    let mut framed = Framed::new(stream);
    let hello = receive(&mut framed).await?;
    if hello.kind != Kind::Hello || hello.decode::<Empty>().is_err() {
        return send_error(&mut framed, hello.request_id, Failure::invalid()).await;
    }
    let generation = store.generation_async().await?;
    send(
        &mut framed,
        Kind::HelloAck,
        hello.request_id,
        &HelloAck {
            max_connections: MAX_CONNECTIONS,
            generation: Some(generation),
        },
    )
    .await?;
    let frame = receive(&mut framed).await?;
    let request_id = frame.request_id;
    match frame.kind {
        Kind::Publish | Kind::ConnectRegister => match register(store, &frame, generation).await {
            Ok((active, listener)) => run_active(store, framed, request_id, active, listener).await,
            Err(error) => send_error(&mut framed, request_id, error).await,
        },
        Kind::List => {
            if frame.decode::<Empty>().is_err() {
                return send_error(&mut framed, request_id, Failure::invalid()).await;
            }
            let records = live_records(store).await?;
            if serde_json::to_vec(&records)?.len() > ssh_proxy_protocol::MAX_PAYLOAD {
                return send_error(
                    &mut framed,
                    request_id,
                    Failure {
                        code: "LIST_LIMIT",
                        message: "session list exceeds a single response",
                        retryable: false,
                    },
                )
                .await;
            }
            send(&mut framed, Kind::ListResult, request_id, &records).await
        }
        Kind::Kill => {
            let Ok(request) = frame.decode::<KillRequest>() else {
                return send_error(&mut framed, request_id, Failure::invalid()).await;
            };
            match stop_sessions(store, request.target).await {
                Ok(result) => send(&mut framed, Kind::KillResult, request_id, &result).await,
                Err(error) => send_error(&mut framed, request_id, error).await,
            }
        }
        Kind::Reclaim => match explicit_reclaim(store, &frame).await {
            Ok(()) => send(&mut framed, Kind::Ack, request_id, &Empty {}).await,
            Err(error) => send_error(&mut framed, request_id, error).await,
        },
        Kind::StartSpeed => {
            if frame.decode::<Empty>().is_err() {
                return send_error(&mut framed, request_id, Failure::invalid()).await;
            }
            send(&mut framed, Kind::Ack, request_id, &Empty {}).await?;
            ssh_proxy_protocol::speed::run_server(&mut framed.into_inner()).await
        }
        Kind::StartBridge => match speed_bridge(store, &frame).await {
            Ok(mut target) => {
                send(&mut framed, Kind::Ack, request_id, &Empty {}).await?;
                let mut stream = framed.into_inner();
                timeout(
                    Duration::from_secs(120),
                    tokio::io::copy_bidirectional(&mut stream, &mut target),
                )
                .await
                .map_err(|_| deadline())??;
                Ok(())
            }
            Err(error) => send_error(&mut framed, request_id, error).await,
        },
        _ => send_error(&mut framed, request_id, Failure::invalid()).await,
    }
}

async fn receive<S: AsyncRead + AsyncWrite + Unpin>(framed: &mut Framed<S>) -> io::Result<Frame> {
    timeout(CONTROL_TIMEOUT, framed.recv())
        .await
        .map_err(|_| deadline())?
        .map_err(io::Error::other)
}

pub(crate) async fn send<S: AsyncRead + AsyncWrite + Unpin, T: serde::Serialize>(
    framed: &mut Framed<S>,
    kind: Kind,
    id: u32,
    value: &T,
) -> io::Result<()> {
    timeout(CONTROL_TIMEOUT, framed.send(kind, id, value))
        .await
        .map_err(|_| deadline())?
        .map_err(io::Error::other)
}

pub(crate) async fn send_error<S: AsyncRead + AsyncWrite + Unpin>(
    framed: &mut Framed<S>,
    id: u32,
    failure: Failure,
) -> io::Result<()> {
    send(
        framed,
        Kind::Error,
        id,
        &ErrorPayload {
            code: failure.code.into(),
            message: failure.message.into(),
            retryable: failure.retryable,
        },
    )
    .await
}

pub(crate) fn deadline() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "relay operation timed out")
}
