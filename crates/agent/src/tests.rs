mod account;
mod forward;
mod ipc;
mod kill_reclaim;
mod lifecycle;
mod logging;
mod registration;
mod store;
#[cfg(windows)]
mod windows_security;

use super::*;
use crate::control::serve;
use ssh_proxy_protocol::{Empty, Framed, HelloAck, Kind};
use std::sync::Arc;
use tokio::task::JoinHandle;

async fn connect(
    store: &Arc<Store>,
) -> (
    Framed<tokio::io::DuplexStream>,
    JoinHandle<io::Result<()>>,
    u64,
) {
    let (client, server) = tokio::io::duplex(16_384);
    let store = Arc::clone(store);
    let task = tokio::spawn(async move { serve(&store, server).await });
    let mut client = Framed::new(client);
    client.send(Kind::Hello, 1, &Empty {}).await.unwrap();
    let generation = client
        .recv()
        .await
        .unwrap()
        .decode::<HelloAck>()
        .unwrap()
        .generation
        .unwrap();
    (client, task, generation)
}
