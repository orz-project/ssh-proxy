use crate::speed::{ACTIVITY, read, run_server, write};
use std::{io, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::Instant,
};

#[tokio::test(start_paused = true)]
async fn read_resumes_after_a_retransmission_pause() {
    let (mut client, mut server) = tokio::io::duplex(16);
    let started = Instant::now();
    let send = async {
        tokio::time::sleep(Duration::from_secs(25)).await;
        server.write_all(b"recovered").await.unwrap();
    };
    let receive = async {
        let mut payload = [0; 9];
        read(&mut client, &mut payload).await.unwrap();
        assert_eq!(&payload, b"recovered");
    };
    tokio::join!(send, receive);
    assert_eq!(started.elapsed(), Duration::from_secs(25));
}

#[tokio::test(start_paused = true)]
async fn write_resumes_after_a_retransmission_pause() {
    let (mut client, mut server) = tokio::io::duplex(1);
    let started = Instant::now();
    let send = write(&mut client, b"recovered");
    let receive = async {
        tokio::time::sleep(Duration::from_secs(25)).await;
        let mut payload = [0; 9];
        server.read_exact(&mut payload).await.unwrap();
        assert_eq!(&payload, b"recovered");
    };
    let (result, ()) = tokio::join!(send, receive);
    result.unwrap();
    assert_eq!(started.elapsed(), Duration::from_secs(25));
}

#[tokio::test(start_paused = true)]
async fn silent_peer_expires_read_and_write_activity_deadlines() {
    let (mut client, _server) = tokio::io::duplex(1);
    let started = Instant::now();
    let error = read(&mut client, &mut [0]).await.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert_eq!(started.elapsed(), ACTIVITY);

    let started = Instant::now();
    let error = write(&mut client, b"blocked").await.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert_eq!(started.elapsed(), ACTIVITY);
}

#[tokio::test]
async fn rejects_bad_handshake() {
    let (mut client, mut server) = tokio::io::duplex(100);
    let task = tokio::spawn(async move { run_server(&mut server).await });
    client.write_all(b"INVALID-PROTOCOL").await.unwrap();
    assert!(task.await.unwrap().is_err());
}
