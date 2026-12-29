//! Bounded TCP forwarding and published-endpoint speed bridges.

use crate::{
    CONTROL_TIMEOUT, COPY_BUFFER, Failure, MAX_CONNECTIONS, StreamResult, account::live_records,
    control::deadline, lifecycle::Scope, store::Store,
};
use ssh_proxy_protocol::{Bridge, Frame, SessionRole};
use std::{io, sync::Arc, time::Duration};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    time::{Instant, timeout},
};

pub(crate) async fn speed_bridge(store: &Arc<Store>, frame: &Frame) -> StreamResult<TcpStream> {
    let request: Bridge = frame.decode().map_err(|_| Failure::invalid())?;
    if request.relay_port == 0 {
        return Err(Failure::invalid());
    }
    let record = live_records(store)
        .await
        .map_err(Failure::state)?
        .records
        .into_iter()
        .find(|record| {
            record.role == SessionRole::Publish && record.relay_port == request.relay_port
        })
        .ok_or_else(Failure::missing)?;
    let speed_port = record.speed_port.ok_or_else(Failure::missing)?;
    connect_speed_target(speed_port)
        .await
        .map_err(|_| Failure::missing())
}

pub(crate) async fn connect_speed_target(speed_port: u16) -> io::Result<TcpStream> {
    let stream = timeout(
        CONTROL_TIMEOUT,
        TcpStream::connect(("127.0.0.1", speed_port)),
    )
    .await
    .map_err(|_| deadline())??;
    // Like ordinary forwarding, the speed bridge carries small latency probes
    // as well as bulk data; do not hold them behind Nagle's algorithm.
    stream.set_nodelay(true)?;
    Ok(stream)
}

pub(crate) async fn proxy_listener(
    listener: TcpListener,
    port: u16,
    scope: Scope,
) -> io::Result<()> {
    let permits = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let cancel = scope.token().clone();
    let mut last_cap_log: Option<Instant> = None;
    let result = loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => break Ok(()),
            accepted = listener.accept() => {
                let (mut incoming, _) = match accepted {
                    Ok(connection) => connection,
                    Err(error) => break Err(error),
                };
                if let Ok(permit) = permits.clone().try_acquire_owned() {
                    let conn_cancel = cancel.clone();
                    scope.spawn(async move {
                        let _permit = permit;
                        let _ = conn_cancel
                            .run_until_cancelled(proxy_connection(incoming, port))
                            .await;
                    });
                } else {
                    let now = Instant::now();
                    if last_cap_log.is_none_or(|prev| now.duration_since(prev) >= Duration::from_secs(5)) {
                        crate::logging::warn(&format!("active connection limit ({MAX_CONNECTIONS}) reached on relay forward port {port}"));
                        last_cap_log = Some(now);
                    }
                    let _ = tokio::io::AsyncWriteExt::shutdown(&mut incoming).await;
                }
            }
        }
    };
    drop(listener);
    result
}

async fn proxy_connection(mut incoming: TcpStream, port: u16) -> io::Result<()> {
    let mut outgoing = timeout(
        Duration::from_secs(15),
        TcpStream::connect(("127.0.0.1", port)),
    )
    .await
    .map_err(|_| deadline())??;
    incoming.set_nodelay(true)?;
    outgoing.set_nodelay(true)?;
    tokio::io::copy_bidirectional_with_sizes(
        &mut incoming,
        &mut outgoing,
        COPY_BUFFER,
        COPY_BUFFER,
    )
    .await?;
    Ok(())
}
