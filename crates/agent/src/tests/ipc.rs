use crate::ipc::*;
#[cfg(windows)]
use crate::store::Registration;
use crate::store::{Store, random_hex};
use ssh_proxy_protocol::{Empty, Framed, Kind};
use std::{io, time::Duration};
#[cfg(windows)]
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};
use tokio::time::timeout;

#[cfg(windows)]
async fn open_client(endpoint: &str) -> NamedPipeClient {
    timeout(Duration::from_secs(2), async {
        loop {
            match ClientOptions::new().open(endpoint) {
                Ok(client) => return client,
                Err(error)
                    if error.raw_os_error()
                        == Some(windows_sys::Win32::Foundation::ERROR_PIPE_BUSY as i32) =>
                {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                Err(error) => panic!("cannot connect to IPC listener: {error}"),
            }
        }
    })
    .await
    .expect("IPC listener stopped accepting clients")
}

#[cfg(unix)]
async fn open_client(endpoint: &str) -> tokio::net::UnixStream {
    tokio::net::UnixStream::connect(endpoint).await.unwrap()
}

#[tokio::test]
async fn listener_close_waits_for_workers_and_closes_idle_connections() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use tokio::io::AsyncReadExt;

    let directory = std::env::temp_dir().join(format!("spx-{}", random_hex(8)));
    let store = Store::at(directory.clone()).unwrap();
    let listener = listen(&store).unwrap();
    let mut idle = open_client(&listener.endpoint).await;
    // The second connection's response proves the accept loop is running and
    // the first connection has been handed to an IPC worker.
    let mut probe = Framed::new(open_client(&listener.endpoint).await);
    probe.send(Kind::Ping, 1, &Empty {}).await.unwrap();
    assert_eq!(probe.recv().await.unwrap().kind, Kind::Pong);
    let done = Arc::new(AtomicBool::new(false));
    let finished = done.clone();
    let cancel = listener.scope.token().clone();
    listener.scope.spawn(async move {
        cancel.cancelled().await;
        tokio::time::sleep(Duration::from_millis(15)).await;
        finished.store(true, Ordering::Release);
    });
    listener.close_and_wait().await;
    assert!(listener.scope.is_empty());
    assert!(listener.commands.is_closed());
    assert!(done.load(Ordering::Acquire));
    let mut byte = [0];
    let closed = timeout(Duration::from_secs(1), idle.read(&mut byte))
        .await
        .expect("IPC connection survived listener cleanup");
    assert!(match closed {
        Ok(count) => count == 0,
        Err(error) => matches!(
            error.kind(),
            io::ErrorKind::BrokenPipe
                | io::ErrorKind::ConnectionReset
                | io::ErrorKind::UnexpectedEof
        ),
    });
    drop(listener);
    std::fs::remove_dir_all(directory).unwrap();
}

async fn assert_session_drains_ipc_on_exit(protocol_error: bool) {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use tokio::io::AsyncWriteExt;

    let directory = std::env::temp_dir().join(format!("spx-{}", random_hex(8)));
    let store = Store::at(directory.clone()).unwrap();
    let request = ssh_proxy_protocol::ConnectRegister {
        session_id: random_hex(16),
        resume_secret: random_hex(32),
        generation: Some(0),
        relay_port: 9000,
        host: "127.0.0.1".into(),
        port: 9000,
        device: "test".into(),
    };
    let frame = ssh_proxy_protocol::Frame {
        kind: Kind::ConnectRegister,
        request_id: 2,
        payload: serde_json::to_vec(&request).unwrap(),
    };
    let (active, listener) = crate::session::register(&store, &frame, 0)
        .await
        .unwrap_or_else(|error| panic!("registration failed: {}", error.code));
    let ipc_scope = listener.scope.clone();
    let done = Arc::new(AtomicBool::new(false));
    let finished = done.clone();
    let cancel = ipc_scope.token().clone();
    ipc_scope.spawn(async move {
        cancel.cancelled().await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        finished.store(true, Ordering::Release);
    });
    let (client, server) = tokio::io::duplex(16_384);
    let serving_store = store.clone();
    let task = tokio::spawn(async move {
        crate::session::run_active(&serving_store, Framed::new(server), 2, active, listener).await
    });
    let mut client = Framed::new(client);
    assert_eq!(client.recv().await.unwrap().kind, Kind::Ready);
    if protocol_error {
        let mut client = client.into_inner();
        client
            .write_all(&[0xff, 0xff, 0, 0, 0, 0, 0, 0, 0, 0])
            .await
            .unwrap();
        assert!(task.await.unwrap().is_err());
    } else {
        drop(client);
        task.await.unwrap().unwrap();
    }
    assert!(ipc_scope.is_empty());
    assert!(done.load(Ordering::Acquire));
    assert!(store.registrations().unwrap().is_empty());
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn session_cleanup_drains_ipc_after_disconnect() {
    assert_session_drains_ipc_on_exit(false).await;
}

#[tokio::test]
async fn session_cleanup_drains_ipc_after_protocol_error() {
    assert_session_drains_ipc_on_exit(true).await;
}

#[cfg(windows)]
#[tokio::test]
async fn pipe_liveness_uses_the_listener_namespace() {
    let directory = std::env::temp_dir().join(format!("spx-{}", random_hex(8)));
    let store = Store::at(directory.clone()).unwrap();
    let listener = listen(&store).unwrap();
    assert!(listener.endpoint.starts_with(&pipe_prefix().unwrap()));
    let registration = Registration {
        session_id: random_hex(16),
        instance_id: random_hex(16),
        generation: 0,
        endpoint: listener.endpoint.clone(),
        record: None,
        stopping: false,
    };
    assert!(alive(&registration).await.unwrap());
    drop(listener);
    std::fs::remove_dir_all(directory).unwrap();
}

#[cfg(windows)]
#[tokio::test]
async fn pipe_connection_rejects_foreign_account_namespaces() {
    for endpoint in [
        r"\\.\pipe\ssh-proxy-foreign-account-instance",
        r"\\.\pipe\unrelated-instance",
    ] {
        assert_eq!(
            connect(endpoint).await.unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
    }
}

#[cfg(windows)]
#[tokio::test]
async fn pipe_listener_survives_connection_limit() {
    let directory = std::env::temp_dir().join(format!("spx-{}", random_hex(8)));
    let store = Store::at(directory.clone()).unwrap();
    let listener = listen(&store).unwrap();
    let mut clients = Vec::new();
    for _ in 0..17 {
        clients.push(open_client(&listener.endpoint).await);
        tokio::task::yield_now().await;
    }
    drop(clients);
    let registration = Registration {
        session_id: random_hex(16),
        instance_id: random_hex(16),
        generation: 0,
        endpoint: listener.endpoint.clone(),
        record: None,
        stopping: false,
    };
    timeout(Duration::from_secs(2), async {
        while !alive(&registration).await.unwrap_or(false) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("IPC listener did not recover after reaching its connection limit");
    drop(listener);
    std::fs::remove_dir_all(directory).unwrap();
}
