//! Run with tests/openssh-reliability.py, which supplies isolated OpenSSH servers.

#![cfg(target_os = "linux")]

use serde::{Deserialize, Serialize};
use ssh_proxy_core::{
    Action, Config, EventKind, Retry, SessionRecord, SessionRole, State, Task, TaskResult, start,
};
use std::{
    fs,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::{Instant, timeout},
};

#[derive(Deserialize)]
struct Fixture {
    direct: Config,
    four_jumps: Config,
    cycles: usize,
}

#[derive(Debug, Serialize)]
struct Resources {
    descriptors: usize,
    sockets: usize,
    threads: usize,
    resident_kib: usize,
}

fn resources() -> Resources {
    let descriptors: Vec<_> = fs::read_dir("/proc/self/fd")
        .unwrap()
        .filter_map(|entry| entry.ok())
        .collect();
    let status = fs::read_to_string("/proc/self/status").unwrap();
    let field = |name: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .parse()
            .unwrap()
    };
    Resources {
        sockets: descriptors
            .iter()
            .filter_map(|entry| fs::read_link(entry.path()).ok())
            .filter(|path| path.to_string_lossy().starts_with("socket:"))
            .count(),
        descriptors: descriptors.len(),
        threads: field("Threads:"),
        resident_kib: field("VmRSS:"),
    }
}

fn port() -> u16 {
    std::net::TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn publication_port() -> u16 {
    // Between publication cycles, sshd and outgoing TCP sockets can claim
    // ports assigned by bind(0). Use ports outside Linux's default dynamic range.
    for _ in 0..100 {
        let candidate = 16384 + (getrandom::u32().unwrap() % 16384) as u16;
        if std::net::TcpListener::bind(("127.0.0.1", candidate)).is_ok() {
            return candidate;
        }
    }
    panic!("Failed to allocate a relay port");
}

async fn ready(task: &mut Task) -> String {
    timeout(Duration::from_secs(20), async {
        while let Some(event) = task.events.recv().await {
            match event.kind {
                EventKind::State {
                    state: State::Ready,
                    address,
                    ..
                } => return address.unwrap(),
                EventKind::Error { error } => panic!("Task failed before READY: {error}"),
                EventKind::Auth { .. } => panic!("Fixture unexpectedly requested authentication"),
                _ => {}
            }
        }
        panic!("Task ended before READY");
    })
    .await
    .expect("READY deadline exceeded")
}

async fn stop(mut task: Task) -> u128 {
    let started = Instant::now();
    task.control.cancel();
    timeout(Duration::from_secs(3), async {
        while task.events.recv().await.is_some() {}
        task.completion.await.unwrap().unwrap();
    })
    .await
    .expect("Cancellation cleanup exceeded three seconds");
    started.elapsed().as_micros()
}

async fn list_records(config: &Config) -> Vec<SessionRecord> {
    let mut task = start(config.clone(), Action::List).unwrap();
    let mut result = None;
    timeout(Duration::from_secs(20), async {
        while let Some(event) = task.events.recv().await {
            match event.kind {
                EventKind::Result {
                    result: TaskResult::List { records },
                } => result = Some(records),
                EventKind::Result { result: other } => {
                    panic!("Unexpected result for list: {other:?}")
                }
                EventKind::Error { error } => panic!("Operation failed: {error}"),
                EventKind::Auth { .. } => panic!("Fixture unexpectedly requested authentication"),
                _ => {}
            }
        }
        task.completion.await.unwrap().unwrap();
    })
    .await
    .expect("Operation deadline exceeded");
    result.expect("Operation omitted its result")
}

async fn transfer(address: &str) -> u128 {
    timeout(Duration::from_secs(5), async {
        let payload = b"SSH Proxy reliability\0".repeat(1024);
        let started = Instant::now();
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream.write_all(&payload).await.unwrap();
        stream.shutdown().await.unwrap();
        let mut received = vec![stream.read_u8().await.unwrap()];
        let first_byte_us = started.elapsed().as_micros();
        stream.read_to_end(&mut received).await.unwrap();
        assert_eq!(received, payload, "TCP data or half-close changed");
        first_byte_us
    })
    .await
    .expect("Independent transfer stalled")
}

fn report_latencies(metric: &str, values: &mut [u128]) {
    if values.is_empty() {
        return;
    }
    values.sort_unstable();
    let p50 = values[values.len().div_ceil(2) - 1];
    let p95 = values[(values.len() * 95).div_ceil(100) - 1];
    println!(
        "TIMING {metric} n={} p50_us={p50} p95_us={p95}",
        values.len()
    );
}

async fn streaming_transfer(
    address: &str,
    bytes: usize,
    read_delay: Duration,
    initial_delay: Duration,
) {
    timeout(Duration::from_secs(45), async {
        let mut stream = TcpStream::connect(address).await.unwrap();
        let (mut read, mut write) = stream.split();
        let send = async {
            let block = [0x5a_u8; 32 * 1024];
            let mut remaining = bytes;
            while remaining > 0 {
                let length = remaining.min(block.len());
                write.write_all(&block[..length]).await.unwrap();
                remaining -= length;
            }
            write.shutdown().await.unwrap();
        };
        let receive = async {
            tokio::time::sleep(initial_delay).await;
            let mut block = [0_u8; 32 * 1024];
            let mut received = 0;
            loop {
                let length = read.read(&mut block).await.unwrap();
                if length == 0 {
                    break;
                }
                assert!(block[..length].iter().all(|byte| *byte == 0x5a));
                received += length;
                if !read_delay.is_zero() {
                    tokio::time::sleep(read_delay).await;
                }
            }
            assert_eq!(
                received, bytes,
                "Streaming transfer ended before all bytes arrived"
            );
        };
        tokio::join!(send, receive);
    })
    .await
    .expect("Streaming transfer deadline exceeded");
}

async fn open_streams(address: &str, channels: u16) -> Vec<TcpStream> {
    let target: std::net::SocketAddr = address.parse().unwrap();
    timeout(Duration::from_secs(15), async {
        let mut pending = tokio::task::JoinSet::new();
        for channel in 0..channels {
            pending.spawn(async move {
                let mut stream = TcpStream::connect(target).await.unwrap();
                let payload = channel.to_be_bytes();
                stream.write_all(&payload).await.unwrap();
                let mut reply = [0; 2];
                stream.read_exact(&mut reply).await.unwrap();
                assert_eq!(reply, payload, "TCP channel data crossed streams");
                stream
            });
        }
        // Hold every established connection open at once while counting the bridge.
        let mut connections = Vec::new();
        while let Some(stream) = pending.join_next().await {
            connections.push(stream.unwrap());
        }
        assert_eq!(connections.len(), usize::from(channels));
        connections
    })
    .await
    .expect("Concurrent opens stalled")
}

async fn stall_reader(
    address: &str,
    direction: &str,
    writer: &mut TcpStream,
    reader: &mut TcpStream,
) {
    // Measure all bytes accepted by the path (including kernel TCP buffers).
    // Stop reading exactly one end while siblings still use the same SSH transport.
    let block = [0x5a; 65536];
    let mut sent = 0;
    timeout(Duration::from_secs(15), async {
        while let Ok(result) = timeout(Duration::from_millis(500), writer.write(&block)).await {
            let length = result.unwrap();
            assert_ne!(length, 0, "Stream closed while its reader was stalled");
            sent += length;
        }
    })
    .await
    .expect("Writer never experienced backpressure");
    assert!(sent >= 256 * 1024);
    let mut samples = Vec::new();
    for _ in 0..8 {
        samples.push(transfer(address).await);
    }
    report_latencies(direction, &mut samples);
    let started = Instant::now();
    timeout(Duration::from_secs(15), async {
        writer.shutdown().await.unwrap();
        let mut received = 0;
        let mut buffer = [0; 32768];
        loop {
            let length = reader.read(&mut buffer).await.unwrap();
            if length == 0 {
                break;
            }
            assert_eq!(&buffer[..length], &block[..length]);
            received += length;
        }
        assert_eq!(received, sent, "Stalled stream lost bytes on recovery");
    })
    .await
    .expect("Stalled stream failed to drain after resuming reads");
    println!(
        "PASS {direction} stalled at {sent} bytes, recovered through EOF in {} us",
        started.elapsed().as_micros()
    );
}

async fn wait_for_port_release(relay_port: u16) {
    timeout(Duration::from_secs(3), async {
        loop {
            if TcpListener::bind(("127.0.0.1", relay_port)).await.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("Relay fixed listener was not released within three seconds");
}

fn publication(target_port: u16, relay_port: u16) -> Action {
    Action::Publish {
        target_host: "127.0.0.1".into(),
        target_port,
        relay_port,
        device: "Reliability fixture".into(),
    }
}

fn access(relay_port: u16) -> Action {
    Action::Connect {
        local_host: "127.0.0.1".into(),
        local_port: port(),
        relay_port,
        device: "Reliability accessor".into(),
    }
}

async fn check_publication_loss(relay: &Config, target_port: u16) {
    let relay_port = publication_port();
    let publication = publication(target_port, relay_port);
    let mut publisher = start(relay.clone(), publication.clone()).unwrap();
    ready(&mut publisher).await;
    let mut config = relay.clone();
    config.retry = Retry::Count(3);
    config.retry_delay = "1".parse().unwrap();
    let mut accessor = start(config, access(relay_port)).unwrap();
    let address = ready(&mut accessor).await;
    transfer(&address).await;
    let records = list_records(relay).await;
    assert_eq!(
        records
            .iter()
            .filter(|r| r.role == SessionRole::Publish)
            .count(),
        1
    );
    assert_eq!(
        records
            .iter()
            .filter(|r| r.role == SessionRole::Connect)
            .count(),
        1
    );
    println!(
        "PASS {} SSH jumps, per-hop host keys, forwarding, half-close and list",
        relay.jumps.len()
    );
    for count in [32, 0] {
        let streams = open_streams(&address, count).await;
        let started = Instant::now();
        stop(publisher).await;
        timeout(Duration::from_secs(3), async {
            for mut stream in streams {
                match stream.read(&mut [0]).await {
                    Ok(0) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {}
                    other => panic!("TCP stream survived publication loss: {other:?}"),
                }
            }
        })
        .await
        .expect("TCP connections survived publication loss");
        wait_for_port_release(relay_port).await;
        publisher = start(relay.clone(), publication.clone()).unwrap();
        ready(&mut publisher).await;
        transfer(&address).await;
        println!(
            "PASS publication loss closed {count} streams, republished and echoed after {} us",
            started.elapsed().as_micros()
        );
    }
    stop(accessor).await;
    stop(publisher).await;
}

#[test]
#[ignore = "requires the isolated OpenSSH fixture from tests/openssh-reliability.py"]
fn real_openssh_reliability() {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .max_blocking_threads(4)
        .enable_all()
        .build()
        .unwrap()
        .block_on(run_reliability());
}

async fn run_reliability() {
    let path =
        std::env::var_os("SSH_PROXY_RELIABILITY_CONFIG").expect("fixture configuration path");
    let fixture: Fixture = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let echo = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let target_port = echo.local_addr().unwrap().port();
    let stable_port = publication_port();
    let mut publisher = start(
        fixture.direct.clone(),
        publication(target_port, stable_port),
    )
    .unwrap();
    ready(&mut publisher).await;
    let mut accessor = start(fixture.direct.clone(), access(stable_port)).unwrap();
    let address = ready(&mut accessor).await;
    // Retain both endpoints of the first connection and echo all the others.
    let mut viewer = TcpStream::connect(&address).await.unwrap();
    let (mut target, _) = timeout(Duration::from_secs(5), echo.accept())
        .await
        .unwrap()
        .unwrap();
    let echo_task = tokio::spawn(async move {
        let mut connections = tokio::task::JoinSet::new();
        loop {
            tokio::select! {
                connection = echo.accept() => {
                    let (mut stream, _) = connection.unwrap();
                    connections.spawn(async move {
                        let (mut read, mut write) = stream.split();
                        let _ = tokio::io::copy(&mut read, &mut write).await;
                    });
                }
                _ = connections.join_next(), if !connections.is_empty() => {}
            }
        }
    });

    let mut samples = Vec::new();
    for _ in 0..8 {
        samples.push(transfer(&address).await);
    }
    report_latencies("unblocked_siblings", &mut samples);
    stall_reader(&address, "target_paused", &mut viewer, &mut target).await;
    stall_reader(&address, "viewer_paused", &mut target, &mut viewer).await;
    drop(target);
    drop(viewer);
    let bytes = 32 * 1024 * 1024;
    let started = Instant::now();
    streaming_transfer(&address, bytes, Duration::ZERO, Duration::ZERO).await;
    let mbps = bytes as f64 * 8.0 / started.elapsed().as_secs_f64() / 1_000_000.0;
    println!("TIMING 32 MiB echo in each direction {mbps:.2} Mbps per direction");
    streaming_transfer(
        &address,
        8 * 1024 * 1024,
        Duration::from_millis(2),
        Duration::from_secs(3),
    )
    .await;
    println!(
        "PASS normal 32 MiB simultaneous send/receive and 8 MiB with a slow reader, including half-close"
    );
    let mut blocked = TcpStream::connect(&address).await.unwrap();
    let blocked_bytes = Arc::new(AtomicU64::new(0));
    let written = blocked_bytes.clone();
    let blocked_writer = tokio::spawn(async move {
        let block = [0_u8; 65_536];
        loop {
            if blocked.write_all(&block).await.is_err() {
                break;
            }
            written.fetch_add(block.len() as u64, Ordering::Relaxed);
        }
    });
    timeout(Duration::from_secs(10), async {
        loop {
            let before = blocked_bytes.load(Ordering::Relaxed);
            tokio::time::sleep(Duration::from_millis(500)).await;
            let after = blocked_bytes.load(Ordering::Relaxed);
            assert!(
                !blocked_writer.is_finished(),
                "Backpressure closed the slow TCP channel"
            );
            if after > 256 * 1024 && after == before {
                break;
            }
        }
    })
    .await
    .expect("Non-reading peer did not exert backpressure");
    let blocked_bytes = blocked_bytes.load(Ordering::Relaxed);
    assert!(blocked_bytes >= 256 * 1024);
    for _ in 0..8 {
        transfer(&address).await;
    }
    assert_eq!(
        list_records(&fixture.direct)
            .await
            .into_iter()
            .filter(|r| r.role == SessionRole::Publish)
            .count(),
        1
    );
    let congested_stop_us = stop(accessor).await;
    blocked_writer.abort();
    let _ = blocked_writer.await;
    println!(
        "PASS non-reading channel backpressured after {blocked_bytes} bytes, sibling transfers and control responsive, cleanup {congested_stop_us} us"
    );

    let transient_port = publication_port();
    let mut baseline = None;
    let mut max_stop_us = 0;
    let mut ready_samples = Vec::new();
    let mut first_byte_samples = Vec::new();
    for cycle in 0..fixture.cycles + 20 {
        if cycle % 2 == 0 {
            let mut task = start(
                fixture.direct.clone(),
                publication(target_port, transient_port),
            )
            .unwrap();
            let address = ready(&mut task).await;
            transfer(&address).await;
            max_stop_us = max_stop_us.max(stop(task).await);
            wait_for_port_release(transient_port).await;
        } else {
            let started = Instant::now();
            let mut task = start(fixture.direct.clone(), access(stable_port)).unwrap();
            let address = ready(&mut task).await;
            let ready_us = started.elapsed().as_micros();
            let first_byte_us = transfer(&address).await;
            if cycle >= 20 {
                ready_samples.push(ready_us);
                first_byte_samples.push(first_byte_us);
            }
            max_stop_us = max_stop_us.max(stop(task).await);
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
        if cycle == 19 {
            baseline = Some(resources());
            println!(
                "WARMUP {}",
                serde_json::to_string(baseline.as_ref().unwrap()).unwrap()
            );
        }
        if cycle >= 20 && (cycle - 19) % 100 == 0 {
            let current = resources();
            let baseline = baseline.as_ref().unwrap();
            println!(
                "SAMPLE {} {}",
                cycle - 19,
                serde_json::to_string(&current).unwrap()
            );
            assert!(
                current.descriptors <= baseline.descriptors + 4,
                "File descriptors grew: {current:?}"
            );
            assert!(
                current.sockets <= baseline.sockets + 2,
                "Sockets grew: {current:?}"
            );
            assert!(current.threads <= 10, "Threads grew: {current:?}");
            assert!(
                current.resident_kib <= baseline.resident_kib + 32 * 1024,
                "Resident memory grew over 32 MiB: {current:?}"
            );
            assert_eq!(list_records(&fixture.direct).await.len(), 1);
        }
    }
    stop(publisher).await;
    check_publication_loss(&fixture.direct, target_port).await;
    check_publication_loss(&fixture.four_jumps, target_port).await;
    assert!(list_records(&fixture.direct).await.is_empty());
    echo_task.abort();
    let _ = echo_task.await;
    report_latencies("access_ready", &mut ready_samples);
    report_latencies("first_echo_byte", &mut first_byte_samples);
    println!(
        "PASS {} lifecycle cycles after 20 warmups, alternating publish/access, data and half-close every cycle, max cleanup {max_stop_us} us",
        fixture.cycles
    );
}
