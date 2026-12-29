use super::connect;
use crate::{
    ipc,
    store::{self, Store, random_hex},
};
use ssh_proxy_protocol::{
    ConnectRegister, Empty, ErrorPayload, KillRequest, KillResult, KillTarget, Kind, ListResponse,
    Publish, SessionRecord, SessionRole, StopPayload, StopReason,
};
use tokio::net::TcpListener;

#[tokio::test]
async fn contradictory_kill_selectors_are_rejected_without_changing_state() {
    let directory = std::env::temp_dir().join(format!("spx-{}", random_hex(8)));
    let store = Store::at(directory.clone()).unwrap();
    let original = std::fs::read(directory.join("account.json")).unwrap();
    let (mut kill, task, generation) = connect(&store).await;
    kill.send(
        Kind::Kill,
        2,
        &serde_json::json!({"scope": "all", "session_id": random_hex(16)}),
    )
    .await
    .unwrap();
    let rejected = kill.recv().await.unwrap();
    assert_eq!(rejected.kind, Kind::Error);
    assert_eq!(
        rejected.decode::<ErrorPayload>().unwrap().code,
        "INVALID_REQUEST"
    );
    task.await.unwrap().unwrap();
    assert_eq!(store.generation().unwrap(), generation);
    assert_eq!(
        std::fs::read(directory.join("account.json")).unwrap(),
        original
    );
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn reclaim_releases_old_listener_and_kill_rejects_previous_generation() {
    let directory = std::env::temp_dir().join(format!("spx-{}", random_hex(8)));
    let store = Store::at(directory.clone()).unwrap();
    let temporary = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let relay_port = temporary.local_addr().unwrap().port();
    drop(temporary);
    let data = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let speed = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let (mut first, old, generation) = connect(&store).await;
    let mut publication = Publish {
        session_id: random_hex(16),
        resume_secret: random_hex(32),
        generation: Some(generation),
        relay_port,
        data_port: data.local_addr().unwrap().port(),
        speed_port: speed.local_addr().unwrap().port(),
        host: "127.0.0.1".into(),
        port: 3389,
        device: "test".into(),
    };
    first.send(Kind::Publish, 2, &publication).await.unwrap();
    assert_eq!(first.recv().await.unwrap().kind, Kind::Ready);
    let (mut wrong, wrong_task, _) = connect(&store).await;
    let mut wrong_secret = publication.clone();
    wrong_secret.resume_secret = random_hex(32);
    wrong.send(Kind::Publish, 2, &wrong_secret).await.unwrap();
    let denied = wrong.recv().await.unwrap();
    assert_eq!(
        denied.decode::<ErrorPayload>().unwrap().code,
        "RECLAIM_DENIED"
    );
    wrong_task.await.unwrap().unwrap();
    assert!(TcpListener::bind(("127.0.0.1", relay_port)).await.is_err());

    let (mut replacement, new, _) = connect(&store).await;
    replacement
        .send(Kind::Publish, 2, &publication)
        .await
        .unwrap();
    assert_eq!(
        first
            .recv()
            .await
            .unwrap()
            .decode::<StopPayload>()
            .unwrap()
            .reason,
        StopReason::Reclaimed
    );
    old.await.unwrap().unwrap();
    assert_eq!(replacement.recv().await.unwrap().kind, Kind::Ready);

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
    let kill_res = kill.recv().await.unwrap();
    assert_eq!(kill_res.kind, Kind::KillResult);
    assert_eq!(kill_res.decode::<KillResult>().unwrap().stopped, 1);
    assert_eq!(
        replacement
            .recv()
            .await
            .unwrap()
            .decode::<StopPayload>()
            .unwrap()
            .reason,
        StopReason::RemoteStopped
    );
    kill_task.await.unwrap().unwrap();
    new.await.unwrap().unwrap();
    assert!(TcpListener::bind(("127.0.0.1", relay_port)).await.is_ok());

    let (mut reconnect, reconnect_task, current) = connect(&store).await;
    assert_eq!(current, generation + 1);
    reconnect
        .send(Kind::Publish, 2, &publication)
        .await
        .unwrap();
    let rejected = reconnect.recv().await.unwrap();
    assert_eq!(
        rejected.decode::<ErrorPayload>().unwrap().code,
        "REMOTE_STOPPED"
    );
    reconnect_task.await.unwrap().unwrap();

    let (mut later, later_task, _) = connect(&store).await;
    publication.generation = Some(current);
    publication.session_id = random_hex(16);
    publication.resume_secret = random_hex(32);
    later.send(Kind::Publish, 2, &publication).await.unwrap();
    assert_eq!(later.recv().await.unwrap().kind, Kind::Ready);
    drop(later);
    later_task.await.unwrap().unwrap();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn targeted_kill_stops_only_matching_session() {
    let directory = std::env::temp_dir().join(format!("spx-{}", random_hex(8)));
    let store = Store::at(directory.clone()).unwrap();
    let temp1 = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port1 = temp1.local_addr().unwrap().port();
    drop(temp1);
    let temp2 = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port2 = temp2.local_addr().unwrap().port();
    drop(temp2);

    let data1 = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let speed1 = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let data2 = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let speed2 = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();

    let (mut s1, t1, generation) = connect(&store).await;
    let pub1 = Publish {
        session_id: random_hex(16),
        resume_secret: random_hex(32),
        generation: Some(generation),
        relay_port: port1,
        data_port: data1.local_addr().unwrap().port(),
        speed_port: speed1.local_addr().unwrap().port(),
        host: "127.0.0.1".into(),
        port: 3389,
        device: "d1".into(),
    };
    s1.send(Kind::Publish, 2, &pub1).await.unwrap();
    assert_eq!(s1.recv().await.unwrap().kind, Kind::Ready);

    let (mut s2, t2, _) = connect(&store).await;
    let pub2 = Publish {
        session_id: random_hex(16),
        resume_secret: random_hex(32),
        generation: Some(generation),
        relay_port: port2,
        data_port: data2.local_addr().unwrap().port(),
        speed_port: speed2.local_addr().unwrap().port(),
        host: "127.0.0.1".into(),
        port: 3390,
        device: "d2".into(),
    };
    s2.send(Kind::Publish, 2, &pub2).await.unwrap();
    assert_eq!(s2.recv().await.unwrap().kind, Kind::Ready);

    let (mut kill, kill_task, _) = connect(&store).await;
    kill.send(
        Kind::Kill,
        2,
        &KillRequest {
            target: KillTarget::RelayPort { relay_port: port1 },
        },
    )
    .await
    .unwrap();
    let res = kill.recv().await.unwrap().decode::<KillResult>().unwrap();
    assert_eq!(res.stopped, 1);
    assert_eq!(res.generation, generation);
    kill_task.await.unwrap().unwrap();

    assert_eq!(
        s1.recv()
            .await
            .unwrap()
            .decode::<StopPayload>()
            .unwrap()
            .reason,
        StopReason::RemoteStopped
    );
    t1.await.unwrap().unwrap();

    // A client can miss Stopped when the control channel disconnects. Its
    // automatic reconnect must not resurrect the identity a targeted kill revoked.
    let reopened = Store::at(directory.clone()).unwrap();
    let _reused_port = TcpListener::bind(("127.0.0.1", port1)).await.unwrap();
    let (mut reconnect, reconnect_task, _) = connect(&reopened).await;
    reconnect.send(Kind::Publish, 2, &pub1).await.unwrap();
    let rejected = reconnect.recv().await.unwrap();
    assert_eq!(rejected.kind, Kind::Error);
    assert_eq!(
        rejected.decode::<ErrorPayload>().unwrap().code,
        "REMOTE_STOPPED"
    );
    reconnect_task.await.unwrap().unwrap();

    // Sibling session remains alive and listed.
    let (mut list, list_task, _) = connect(&store).await;
    list.send(Kind::List, 2, &Empty {}).await.unwrap();
    let listed = list.recv().await.unwrap().decode::<ListResponse>().unwrap();
    list_task.await.unwrap().unwrap();
    assert_eq!(listed.records.len(), 1);
    assert_eq!(listed.records[0].relay_port, port2);

    drop(s2);
    t2.await.unwrap().unwrap();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn targeted_session_kill_revokes_disconnected_identity() {
    let directory = std::env::temp_dir().join(format!("spx-{}", random_hex(8)));
    let store = Store::at(directory.clone()).unwrap();
    let (mut client, task, generation) = connect(&store).await;
    let registration = ConnectRegister {
        session_id: random_hex(16),
        resume_secret: random_hex(32),
        generation: Some(generation),
        relay_port: 9000,
        host: "127.0.0.1".into(),
        port: 9000,
        device: "viewer".into(),
    };
    client
        .send(Kind::ConnectRegister, 2, &registration)
        .await
        .unwrap();
    assert_eq!(client.recv().await.unwrap().kind, Kind::Ready);
    drop(client);
    task.await.unwrap().unwrap();
    assert!(store.registrations().unwrap().is_empty());

    let (mut kill, task, _) = connect(&store).await;
    kill.send(
        Kind::Kill,
        2,
        &KillRequest {
            target: KillTarget::Session {
                session_id: registration.session_id.clone(),
            },
        },
    )
    .await
    .unwrap();
    let result = kill.recv().await.unwrap().decode::<KillResult>().unwrap();
    assert_eq!(result.stopped, 0);
    assert_eq!(result.generation, generation);
    task.await.unwrap().unwrap();

    let reopened = Store::at(directory.clone()).unwrap();
    let (mut reconnect, task, _) = connect(&reopened).await;
    reconnect
        .send(Kind::ConnectRegister, 2, &registration)
        .await
        .unwrap();
    let rejected = reconnect.recv().await.unwrap();
    assert_eq!(rejected.kind, Kind::Error);
    assert_eq!(
        rejected.decode::<ErrorPayload>().unwrap().code,
        "REMOTE_STOPPED"
    );
    task.await.unwrap().unwrap();

    let original = std::fs::read(directory.join("account.json")).unwrap();
    for session_id in [String::new(), "0".repeat(32), "x".repeat(128)] {
        let (mut kill, task, _) = connect(&reopened).await;
        kill.send(
            Kind::Kill,
            2,
            &KillRequest {
                target: KillTarget::Session { session_id },
            },
        )
        .await
        .unwrap();
        let rejected = kill.recv().await.unwrap();
        assert_eq!(rejected.kind, Kind::Error);
        assert_eq!(
            rejected.decode::<ErrorPayload>().unwrap().code,
            "INVALID_REQUEST"
        );
        task.await.unwrap().unwrap();
    }
    assert_eq!(
        std::fs::read(directory.join("account.json")).unwrap(),
        original
    );
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn kill_keeps_unconfirmed_sessions_for_retry() {
    let directory = std::env::temp_dir().join(format!("spx-{}", random_hex(8)));
    let store = Store::at(directory.clone()).unwrap();
    // The listener answers pings/receives stop, but without a task reading commands it stalls.
    let listener = ipc::listen(&store).unwrap();
    store
        .with_lock(|account| {
            account.registrations.push(store::Registration {
                session_id: random_hex(16),
                instance_id: random_hex(16),
                generation: account.generation,
                endpoint: listener.endpoint.clone(),
                record: Some(SessionRecord {
                    session_id: random_hex(16),
                    role: SessionRole::Connect,
                    relay_port: 9000,
                    host: Some("127.0.0.1".into()),
                    port: Some(9000),
                    device: Some("viewer".into()),
                    speed_port: None,
                    started_at: 0,
                    instance_id: random_hex(16),
                }),
                stopping: false,
            });
            Ok(())
        })
        .unwrap();
    let (mut kill, task, generation) = connect(&store).await;
    kill.send(
        Kind::Kill,
        2,
        &KillRequest {
            target: KillTarget::RelayPort { relay_port: 9000 },
        },
    )
    .await
    .unwrap();
    let reply = kill.recv().await.unwrap();
    assert_eq!(reply.kind, Kind::Error);
    assert_eq!(reply.decode::<ErrorPayload>().unwrap().code, "STOP_TIMEOUT");
    task.await.unwrap().unwrap();
    assert_eq!(store.generation().unwrap(), generation);
    assert_eq!(store.registrations().unwrap().len(), 1);
    assert!(store.registrations().unwrap()[0].stopping);
    let (mut list, list_task, _) = connect(&store).await;
    list.send(Kind::List, 2, &Empty {}).await.unwrap();
    assert!(
        list.recv()
            .await
            .unwrap()
            .decode::<ListResponse>()
            .unwrap()
            .records
            .is_empty()
    );
    list_task.await.unwrap().unwrap();

    drop(listener);
    let (mut retry, task, _) = connect(&store).await;
    retry
        .send(
            Kind::Kill,
            2,
            &KillRequest {
                target: KillTarget::RelayPort { relay_port: 9000 },
            },
        )
        .await
        .unwrap();
    let res = retry.recv().await.unwrap();
    assert_eq!(res.kind, Kind::KillResult);
    assert_eq!(res.decode::<KillResult>().unwrap().stopped, 1);
    task.await.unwrap().unwrap();
    assert!(store.registrations().unwrap().is_empty());
    std::fs::remove_dir_all(directory).unwrap();
}
