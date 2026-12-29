mod auth;
mod host_key;

use crate::Scope;
use crate::transport::*;
use std::io;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::{net::TcpStream, sync::Semaphore, time::timeout};
use tokio_util::sync::CancellationToken;

async fn tcp_pair() -> (TcpStream, TcpStream) {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let (client, server) = tokio::join!(
        TcpStream::connect(listener.local_addr().unwrap()),
        listener.accept(),
    );
    (client.unwrap(), server.unwrap().0)
}

#[tokio::test]
async fn tcp_transport_preserves_bidirectional_io_and_half_close() {
    timeout(Duration::from_secs(2), async {
        let (client, mut peer) = tcp_pair().await;
        let mut stream = TransportStream::Tcp(client);
        peer.write_all(b"request").await.unwrap();
        let mut buffer = [0_u8; 7];
        stream.read_exact(&mut buffer).await.unwrap();
        assert_eq!(&buffer, b"request");

        stream.write_all(b"response").await.unwrap();
        stream.flush().await.unwrap();
        stream.shutdown().await.unwrap();
        let mut response = [0_u8; 8];
        peer.read_exact(&mut response).await.unwrap();
        assert_eq!(&response, b"response");
        assert_eq!(peer.read(&mut buffer).await.unwrap(), 0);

        // Closing the write half must not prevent subsequent reads.
        peer.write_all(b"trailer").await.unwrap();
        peer.shutdown().await.unwrap();
        stream.read_exact(&mut buffer).await.unwrap();
        assert_eq!(&buffer, b"trailer");
        assert_eq!(stream.read(&mut buffer).await.unwrap(), 0);
    })
    .await
    .expect("TCP transport forwarding stalled");
}

#[tokio::test]
async fn cancelling_transport_wakes_pending_read_and_rejects_writes() {
    let (client, _peer) = tcp_pair().await;
    let cancel = CancellationToken::new();
    let mut stream = CancelStream::new(TransportStream::Tcp(client), cancel.clone());
    let mut buffer = [0_u8; 1];
    let (started, waiting) = tokio::sync::oneshot::channel();
    let cancel_task = tokio::spawn(async move {
        waiting.await.unwrap();
        cancel.cancel();
    });
    let error = {
        let mut started = Some(started);
        let mut read = Box::pin(stream.read(&mut buffer));
        timeout(
            Duration::from_secs(1),
            std::future::poll_fn(|context| {
                let result = read.as_mut().poll(context);
                if let Some(started) = started.take() {
                    assert!(result.is_pending());
                    started.send(()).unwrap();
                }
                result
            }),
        )
        .await
        .expect("cancelled transport read did not wake")
        .unwrap_err()
    };
    cancel_task.await.unwrap();
    assert_eq!(error.kind(), io::ErrorKind::ConnectionAborted);
    assert_eq!(
        stream.write(b"x").await.unwrap_err().kind(),
        io::ErrorKind::ConnectionAborted,
    );
    assert_eq!(
        stream.flush().await.unwrap_err().kind(),
        io::ErrorKind::ConnectionAborted,
    );
    assert_eq!(
        stream.shutdown().await.unwrap_err().kind(),
        io::ErrorKind::ConnectionAborted,
    );
}

#[tokio::test]
async fn close_waits_for_worker_cleanup_and_rejects_late_workers() {
    let cancel = CancellationToken::new();
    let forwarding = Forwarding {
        targets: Arc::new(Mutex::new(Vec::new())),
        scope: Scope::new(cancel.clone()),
        permits: Arc::new(Semaphore::new(1)),
        speed_permits: Arc::new(Semaphore::new(1)),
    };
    let mut connected = Connected {
        handle: None,
        jumps: Vec::new(),
        forwarding,
        closed: CancellationToken::new(),
    };
    let cleaned = CancellationToken::new();
    let guard = cleaned.clone().drop_guard();
    let (started, ready) = tokio::sync::oneshot::channel();
    connected.track_worker(async move {
        let _guard = guard;
        let _ = started.send(());
        cancel.cancelled().await;
    });
    ready.await.unwrap();
    timeout(Duration::from_secs(1), connected.close())
        .await
        .expect("worker shutdown stalled");
    assert!(cleaned.is_cancelled());
    connected.track_worker(std::future::pending());
    assert!(connected.forwarding.scope.is_empty());
}

#[tokio::test]
async fn dropping_connected_cancels_an_independent_transport_scope() {
    let cancel = CancellationToken::new();
    let scope = Scope::new(cancel.clone());
    let connected = Connected {
        handle: None,
        jumps: Vec::new(),
        forwarding: Forwarding {
            targets: Arc::new(Mutex::new(Vec::new())),
            scope: scope.clone(),
            permits: Arc::new(Semaphore::new(1)),
            speed_permits: Arc::new(Semaphore::new(1)),
        },
        closed: CancellationToken::new(),
    };
    let (done, cleaned) = tokio::sync::oneshot::channel();
    connected.track_worker(async move {
        cancel.cancelled().await;
        let _ = done.send(());
    });
    drop(connected);
    timeout(Duration::from_secs(1), cleaned)
        .await
        .expect("dropped transport left a worker running")
        .unwrap();
    scope.close_and_wait().await;
}
