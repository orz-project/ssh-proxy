use crate::forward::connect_speed_target;
use tokio::net::TcpListener;

#[tokio::test]
async fn speed_target_disables_nagle_for_latency_probes() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let target = connect_speed_target(listener.local_addr().unwrap().port())
        .await
        .unwrap();
    let (_peer, _) = listener.accept().await.unwrap();
    assert!(target.nodelay().unwrap());
}
