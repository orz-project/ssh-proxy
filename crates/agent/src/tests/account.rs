use crate::account::*;
use crate::{
    ipc,
    store::{Registration, Store, random_hex},
};
use ssh_proxy_protocol::{KillTarget, SessionRecord, SessionRole};
use std::{sync::Arc, time::Duration};
use tokio::{net::TcpListener, time::timeout};

struct StopFixture {
    directory: std::path::PathBuf,
    store: Arc<Store>,
    listener: ipc::Listener,
    relay: TcpListener,
    registration: Registration,
}

impl StopFixture {
    async fn new() -> Self {
        let directory = std::env::temp_dir().join(format!("spx-{}", random_hex(8)));
        let store = Store::at(directory.clone()).unwrap();
        let listener = ipc::listen(&store).unwrap();
        let relay = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let session_id = random_hex(16);
        let instance_id = random_hex(16);
        let registration = Registration {
            session_id: session_id.clone(),
            instance_id: instance_id.clone(),
            generation: 0,
            endpoint: listener.endpoint.clone(),
            record: Some(SessionRecord {
                session_id,
                instance_id,
                role: SessionRole::Publish,
                relay_port: relay.local_addr().unwrap().port(),
                host: Some("127.0.0.1".into()),
                port: Some(9000),
                device: Some("test".into()),
                speed_port: Some(9001),
                started_at: 0,
            }),
            stopping: false,
        };
        store
            .with_lock(|account| {
                account.registrations.push(registration.clone());
                Ok(())
            })
            .unwrap();
        Self {
            directory,
            store,
            listener,
            relay,
            registration,
        }
    }
}

#[tokio::test]
async fn kill_confirms_released_instance_when_safety_cleanup_loses_ipc_ack() {
    let mut fixture = StopFixture::new().await;
    let store = fixture.store.clone();
    let target = KillTarget::Session {
        session_id: fixture.registration.session_id.clone(),
    };
    let task = tokio::spawn(async move { stop_sessions(&store, target).await });
    // Keep the reply sender alive: closing IPC must produce EOF, not a deliberate
    // negative ACK. This is the safety-check path racing with an in-flight kill.
    let command = timeout(Duration::from_secs(2), fixture.listener.commands.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(command, ipc::Command::Stop { .. }));
    assert!(fixture.store.registrations().unwrap()[0].stopping);
    let relay_port = fixture.relay.local_addr().unwrap().port();
    drop(fixture.relay);
    let released = TcpListener::bind(("127.0.0.1", relay_port)).await.unwrap();
    // Active::close always releases forwarding before unregistering the instance.
    fixture
        .store
        .unregister_async(fixture.registration.instance_id)
        .await
        .unwrap();
    fixture.listener.close_and_wait().await;
    let outcome = timeout(Duration::from_secs(2), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap_or_else(|error| panic!("released session reported {}", error.code));
    assert_eq!(outcome.stopped, 1);
    assert_eq!(outcome.generation, 0);
    assert!(fixture.store.registrations().unwrap().is_empty());
    drop(command);
    drop(released);
    drop(fixture.listener);
    std::fs::remove_dir_all(fixture.directory).unwrap();
}

#[tokio::test]
async fn kill_does_not_confirm_lost_ipc_ack_while_instance_and_port_remain() {
    let mut fixture = StopFixture::new().await;
    let store = fixture.store.clone();
    let relay_port = fixture.relay.local_addr().unwrap().port();
    let task =
        tokio::spawn(
            async move { stop_sessions(&store, KillTarget::RelayPort { relay_port }).await },
        );
    let command = timeout(Duration::from_secs(2), fixture.listener.commands.recv())
        .await
        .unwrap()
        .unwrap();
    fixture.listener.close_and_wait().await;
    let outcome = timeout(Duration::from_secs(2), task)
        .await
        .unwrap()
        .unwrap();
    let error = match outcome {
        Ok(_) => panic!("unreleased instance was falsely confirmed stopped"),
        Err(error) => error,
    };
    assert_eq!(error.code, "STOP_TIMEOUT");
    assert!(TcpListener::bind(("127.0.0.1", relay_port)).await.is_err());
    let registrations = fixture.store.registrations().unwrap();
    assert_eq!(registrations.len(), 1);
    assert!(registrations[0].stopping);
    assert_eq!(
        registrations[0].instance_id,
        fixture.registration.instance_id
    );
    assert!(
        fixture
            .store
            .is_revoked_async(fixture.registration.session_id)
            .await
            .unwrap()
    );
    drop(command);
    drop(fixture.relay);
    drop(fixture.listener);
    std::fs::remove_dir_all(fixture.directory).unwrap();
}

#[tokio::test]
async fn kill_confirms_unregister_after_ipc_deadline_without_extending_deadline() {
    let mut fixture = StopFixture::new().await;
    let store = fixture.store.clone();
    let started = tokio::time::Instant::now();
    let task = tokio::spawn(async move { stop_sessions(&store, KillTarget::All).await });
    let command = timeout(Duration::from_secs(2), fixture.listener.commands.recv())
        .await
        .unwrap()
        .unwrap();
    drop(fixture.relay);
    fixture
        .store
        .unregister_async(fixture.registration.instance_id)
        .await
        .unwrap();
    // Leave IPC connected but never reply. The outer deadline cancels the read;
    // completed unregistration is nevertheless independent release evidence.
    let outcome = timeout(Duration::from_secs(4), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap_or_else(|error| panic!("released session reported {}", error.code));
    assert_eq!(outcome.stopped, 1);
    assert_eq!(outcome.generation, 1);
    assert!(started.elapsed() < Duration::from_secs(4));
    assert!(fixture.store.registrations().unwrap().is_empty());
    drop(command);
    fixture.listener.close_and_wait().await;
    drop(fixture.listener);
    std::fs::remove_dir_all(fixture.directory).unwrap();
}
