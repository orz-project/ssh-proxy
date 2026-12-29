use super::connect;
use crate::{
    ipc,
    store::{self, Store, random_hex},
};
use ssh_proxy_protocol::{
    ConnectRegister, Empty, ErrorPayload, KillRequest, KillResult, KillTarget, Kind, ListResponse,
    SessionRole,
};

#[tokio::test]
async fn delayed_registration_without_generation_cannot_cross_global_kill() {
    let directory = std::env::temp_dir().join(format!("spx-{}", random_hex(8)));
    let store = Store::at(directory.clone()).unwrap();
    let (mut delayed, delayed_task, generation) = connect(&store).await;
    let (mut kill, kill_task, _) = connect(&store).await;
    kill.send(
        Kind::Kill,
        2,
        &KillRequest {
            target: KillTarget::All,
        },
    )
    .await
    .unwrap();
    let result = kill.recv().await.unwrap().decode::<KillResult>().unwrap();
    assert_eq!(result.generation, generation + 1);
    kill_task.await.unwrap().unwrap();
    delayed
        .send(
            Kind::ConnectRegister,
            2,
            &ConnectRegister {
                session_id: random_hex(16),
                resume_secret: random_hex(32),
                generation: None,
                relay_port: 9000,
                host: "127.0.0.1".into(),
                port: 9000,
                device: "viewer".into(),
            },
        )
        .await
        .unwrap();
    let rejected = delayed.recv().await.unwrap();
    assert_eq!(rejected.kind, Kind::Error);
    assert_eq!(
        rejected.decode::<ErrorPayload>().unwrap().code,
        "REMOTE_STOPPED"
    );
    delayed_task.await.unwrap().unwrap();
    assert!(store.registrations().unwrap().is_empty());
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn registration_recovers_slots_from_crashed_sessions_when_full() {
    let directory = std::env::temp_dir().join(format!("spx-{}", random_hex(8)));
    let store = Store::at(directory.clone()).unwrap();
    let (mut first, first_task, generation) = connect(&store).await;
    let mut registration = ConnectRegister {
        session_id: random_hex(16),
        resume_secret: random_hex(32),
        generation: Some(generation),
        relay_port: 9000,
        host: "127.0.0.1".into(),
        port: 9000,
        device: "viewer".into(),
    };
    first
        .send(Kind::ConnectRegister, 2, &registration)
        .await
        .unwrap();
    assert_eq!(first.recv().await.unwrap().kind, Kind::Ready);
    let stale_listener = ipc::listen(&store).unwrap();
    let stale_endpoint = stale_listener.endpoint.clone();
    drop(stale_listener);
    tokio::task::yield_now().await;
    store
        .with_lock(|account| {
            for _ in account.registrations.len()..store::MAX_REGISTRATIONS {
                account.registrations.push(store::Registration {
                    session_id: random_hex(16),
                    instance_id: random_hex(16),
                    generation,
                    endpoint: stale_endpoint.clone(),
                    record: None,
                    stopping: false,
                });
            }
            Ok(())
        })
        .unwrap();
    let (mut second, second_task, _) = connect(&store).await;
    registration.session_id = random_hex(16);
    registration.resume_secret = random_hex(32);
    second
        .send(Kind::ConnectRegister, 2, &registration)
        .await
        .unwrap();
    assert_eq!(second.recv().await.unwrap().kind, Kind::Ready);
    let entries = store.registrations().unwrap();
    assert_eq!(entries.len(), 2);
    for entry in entries {
        assert!(ipc::alive(&entry).await.unwrap());
    }
    drop(first);
    drop(second);
    first_task.await.unwrap().unwrap();
    second_task.await.unwrap().unwrap();
    assert!(store.registrations().unwrap().is_empty());
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn list_cleans_crashed_access_sessions_and_preserves_live_access_sessions() {
    let directory = std::env::temp_dir().join(format!("spx-{}", random_hex(8)));
    let store = Store::at(directory.clone()).unwrap();
    let (mut client, task, generation) = connect(&store).await;
    client
        .send(
            Kind::ConnectRegister,
            2,
            &ConnectRegister {
                session_id: random_hex(16),
                resume_secret: random_hex(32),
                generation: Some(generation),
                relay_port: 9000,
                host: "127.0.0.1".into(),
                port: 9000,
                device: "viewer".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(client.recv().await.unwrap().kind, Kind::Ready);
    let mut stale = store.registrations().unwrap().pop().unwrap();
    stale.instance_id = random_hex(16);
    stale.session_id = random_hex(16);
    #[cfg(unix)]
    {
        stale.endpoint = directory.join("ipc-crashed.sock").to_str().unwrap().into();
    }
    #[cfg(windows)]
    {
        stale.endpoint = format!(
            r"\\.\pipe\ssh-proxy-{}-{}",
            crate::windows_security::current_sid().unwrap(),
            random_hex(12)
        );
    }
    let stale_instance = stale.instance_id.clone();
    store
        .with_lock(|account| {
            account.registrations.push(stale);
            Ok(())
        })
        .unwrap();
    assert_eq!(store.registrations().unwrap().len(), 2);
    let (mut list, list_task, _) = connect(&store).await;
    list.send(Kind::List, 2, &Empty {}).await.unwrap();
    let response = list.recv().await.unwrap();
    assert_eq!(response.kind, Kind::ListResult);
    let listed = response.decode::<ListResponse>().unwrap();
    assert_eq!(listed.records.len(), 1);
    assert_eq!(listed.records[0].role, SessionRole::Connect);
    assert_eq!(listed.records[0].relay_port, 9000);
    list_task.await.unwrap().unwrap();
    let remaining = store.registrations().unwrap();
    assert_eq!(remaining.len(), 1);
    assert_ne!(remaining[0].instance_id, stale_instance);
    assert!(ipc::alive(&remaining[0]).await.unwrap());
    drop(client);
    task.await.unwrap().unwrap();
    assert!(store.registrations().unwrap().is_empty());
    std::fs::remove_dir_all(directory).unwrap();
}
