//! In-process speed protocol. Every read, phase and complete run has a deadline.

use rand::Rng;
use serde::{Deserialize, Serialize};
use std::{io, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    time::{Instant, timeout},
};

const IDENT: &[u8] = b"SSH-PROXY-SPEED";
const BLOCK: usize = 32_768;
const WARMUP: Duration = Duration::from_millis(500);
const MEASURE: Duration = Duration::from_secs(3);
pub(crate) const ACTIVITY: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpeedResult {
    pub upload_mbps: f64,
    pub download_mbps: f64,
    pub rtt_ms: f64,
    pub jitter_ms: f64,
    pub upload_bytes: u64,
    pub download_bytes: u64,
    pub upload_elapsed_ns: u64,
    pub download_elapsed_ns: u64,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "speed operation timed out")
}

pub(crate) async fn read<S: AsyncRead + Unpin>(stream: &mut S, bytes: &mut [u8]) -> io::Result<()> {
    timeout(ACTIVITY, stream.read_exact(bytes))
        .await
        .map_err(|_| timed_out())??;
    Ok(())
}

pub(crate) async fn write<S: AsyncWrite + Unpin>(stream: &mut S, bytes: &[u8]) -> io::Result<()> {
    timeout(ACTIVITY, stream.write_all(bytes))
        .await
        .map_err(|_| timed_out())??;
    timeout(ACTIVITY, stream.flush())
        .await
        .map_err(|_| timed_out())??;
    Ok(())
}

async fn expect<S: AsyncRead + Unpin>(stream: &mut S, bytes: &[u8]) -> io::Result<()> {
    let mut received = vec![0; bytes.len()];
    read(stream, &mut received).await?;
    if received != bytes {
        return Err(invalid("unexpected speed marker"));
    }
    Ok(())
}

async fn send_phase<S: AsyncWrite + Unpin>(stream: &mut S) -> io::Result<(u64, u64)> {
    let mut frame = vec![0; BLOCK + 5];
    frame[1..5].copy_from_slice(&(BLOCK as u32).to_be_bytes());
    rand::rng().fill_bytes(&mut frame[5..]);
    let warmup_started = Instant::now();
    frame[0] = b'W';
    while warmup_started.elapsed() < WARMUP {
        write(stream, &frame).await?;
    }
    frame[0] = b'M';
    let started = Instant::now();
    let mut bytes = 0_u64;
    while started.elapsed() < MEASURE {
        write(stream, &frame).await?;
        bytes = bytes
            .checked_add(BLOCK as u64)
            .ok_or_else(|| invalid("byte counter overflow"))?;
    }
    write(stream, &[b'E', 0, 0, 0, 0]).await?;
    Ok((
        bytes,
        started.elapsed().as_nanos().max(1).min(u64::MAX as u128) as u64,
    ))
}

async fn receive_phase<S: AsyncRead + Unpin>(stream: &mut S) -> io::Result<(u64, u64)> {
    let mut bytes = 0_u64;
    let mut started: Option<Instant> = None;
    let mut warmed = false;
    let mut payload = vec![0; BLOCK];
    loop {
        let mut header = [0; 5];
        read(stream, &mut header).await?;
        let size = u32::from_be_bytes(header[1..5].try_into().unwrap()) as usize;
        match header[0] {
            b'E' => {
                if size != 0 || bytes == 0 {
                    return Err(invalid("invalid speed end frame"));
                }
                let elapsed = started
                    .ok_or_else(|| invalid("missing measurement"))?
                    .elapsed();
                return Ok((
                    bytes,
                    elapsed.as_nanos().max(1).min(u64::MAX as u128) as u64,
                ));
            }
            b'W' | b'M' if size == BLOCK => {
                if header[0] == b'W' {
                    if started.is_some() {
                        return Err(invalid("warmup after measurement"));
                    }
                    warmed = true;
                } else {
                    if !warmed {
                        return Err(invalid("measurement before warmup"));
                    }
                    started.get_or_insert_with(Instant::now);
                    bytes = bytes
                        .checked_add(size as u64)
                        .ok_or_else(|| invalid("byte counter overflow"))?;
                }
                read(stream, &mut payload).await?;
            }
            _ => return Err(invalid("invalid speed frame or size")),
        }
    }
}

async fn ack<S: AsyncWrite + Unpin>(stream: &mut S, bytes: u64, nanos: u64) -> io::Result<()> {
    let mut acknowledgement = [0_u8; 17];
    acknowledgement[0] = b'U';
    acknowledgement[1..9].copy_from_slice(&bytes.to_be_bytes());
    acknowledgement[9..17].copy_from_slice(&nanos.to_be_bytes());
    write(stream, &acknowledgement).await
}

async fn receive_ack<S: AsyncRead + Unpin>(stream: &mut S, expected_bytes: u64) -> io::Result<u64> {
    let mut acknowledgement = [0; 17];
    read(stream, &mut acknowledgement).await?;
    let bytes = u64::from_be_bytes(acknowledgement[1..9].try_into().unwrap());
    let nanos = u64::from_be_bytes(acknowledgement[9..17].try_into().unwrap());
    if acknowledgement[0] != b'U' || bytes != expected_bytes || nanos == 0 {
        return Err(invalid("invalid upload acknowledgement"));
    }
    Ok(nanos)
}

pub async fn run_server<S: AsyncRead + AsyncWrite + Unpin>(stream: &mut S) -> io::Result<()> {
    timeout(Duration::from_secs(120), async {
        timeout(Duration::from_secs(45), expect(stream, IDENT))
            .await
            .map_err(|_| timed_out())??;
        write(stream, IDENT).await?;
        write(stream, b"R").await?;
        for _ in 0..6 {
            expect(stream, b"P").await?;
            write(stream, b"P").await?;
        }
        let (bytes, nanos) = receive_phase(stream).await?;
        ack(stream, bytes, nanos).await?;
        send_phase(stream).await?;
        Ok(())
    })
    .await
    .map_err(|_| timed_out())?
}

pub async fn run_client<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
) -> io::Result<SpeedResult> {
    timeout(Duration::from_secs(120), async {
        write(stream, IDENT).await?;
        expect(stream, IDENT).await?;
        expect(stream, b"R").await?;
        let mut samples = [0_f64; 6];
        for sample in &mut samples {
            let started = Instant::now();
            write(stream, b"P").await?;
            expect(stream, b"P").await?;
            *sample = started.elapsed().as_secs_f64() * 1000.0;
        }
        let (upload_bytes, _) = send_phase(stream).await?;
        let upload_elapsed_ns = receive_ack(stream, upload_bytes).await?;
        let (download_bytes, download_elapsed_ns) = receive_phase(stream).await?;
        Ok(SpeedResult {
            upload_mbps: upload_bytes as f64 * 8_000.0 / upload_elapsed_ns as f64,
            download_mbps: download_bytes as f64 * 8_000.0 / download_elapsed_ns as f64,
            rtt_ms: samples.iter().sum::<f64>() / samples.len() as f64,
            jitter_ms: samples.windows(2).map(|x| (x[1] - x[0]).abs()).sum::<f64>() / 5.0,
            upload_bytes,
            download_bytes,
            upload_elapsed_ns,
            download_elapsed_ns,
        })
    })
    .await
    .map_err(|_| timed_out())?
}
