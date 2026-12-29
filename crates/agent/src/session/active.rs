use super::{Active, validate_identity};
use crate::{
    CONTROL_TIMEOUT, Failure, HEARTBEAT, LEASE, SAFETY_CHECK,
    control::{send, send_error},
    ipc::{Command, Listener},
    lifecycle::{self, SessionEffect, SessionInput},
    store::Store,
};
use ssh_proxy_protocol::{Empty, Framed, Kind, Ready, StopPayload, StopReason};
use std::{io, sync::Arc};
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::{Instant, MissedTickBehavior, interval, timeout},
};

pub(crate) async fn run_active<S: AsyncRead + AsyncWrite + Unpin>(
    store: &Arc<Store>,
    mut framed: Framed<S>,
    request_id: u32,
    mut active: Active,
    mut listener: Listener,
) -> io::Result<()> {
    let result = active_loop(store, &mut framed, request_id, &mut active, &mut listener).await;
    let cleanup = active.close(store).await;
    // The active loop has already waited for any release reply to flush. Drain
    // IPC on both success and error, without cancelling a stop/reclaim ACK.
    listener.close_and_wait().await;
    let (closed_state, _) = lifecycle::transition(active.state, SessionInput::CloseComplete);
    active.state = closed_state;
    result.and(cleanup)
}

async fn active_loop<S: AsyncRead + AsyncWrite + Unpin>(
    store: &Arc<Store>,
    framed: &mut Framed<S>,
    request_id: u32,
    active: &mut Active,
    listener: &mut Listener,
) -> io::Result<()> {
    let (next_state, effects) = lifecycle::transition(active.state, SessionInput::Registered);
    active.state = next_state;
    if effects.contains(&SessionEffect::SendReady) {
        let record = active
            .entry
            .record
            .clone()
            .ok_or_else(|| io::Error::other("missing session record"))?;
        send(
            framed,
            Kind::Ready,
            request_id,
            &Ready {
                generation: active.entry.generation,
                instance_id: active.entry.instance_id.clone(),
                record,
            },
        )
        .await?;
    }

    let mut expires = Instant::now() + LEASE;
    let mut heartbeat = interval(HEARTBEAT);
    heartbeat.set_missed_tick_behavior(MissedTickBehavior::Skip);
    heartbeat.tick().await;
    let mut safety = interval(SAFETY_CHECK);
    safety.set_missed_tick_behavior(MissedTickBehavior::Skip);
    safety.tick().await;
    let mut ping_id = 0x8000_0000_u32;
    let mut pending_pings = Vec::with_capacity(3);
    let mut closed_early = false;

    let input = loop {
        tokio::select! {
            _ = safety.tick() => {
                if !store.is_active_async(active.entry.generation, active.entry.instance_id.clone()).await? {
                    break SessionInput::Stop(StopReason::RemoteStopped);
                }
            }
            _ = tokio::time::sleep_until(expires) => break SessionInput::Stop(StopReason::LeaseExpired),
            _ = heartbeat.tick() => {
                send(framed, Kind::Ping, ping_id, &Empty {}).await?;
                if pending_pings.len() == 3 { pending_pings.remove(0); }
                pending_pings.push(ping_id);
                ping_id = ping_id.wrapping_add(1) | 0x8000_0000;
            }
            err = async {
                match &mut active.listener_error {
                    Some(rx) => rx.await,
                    None => std::future::pending().await,
                }
            } => {
                active.listener_error = None;
                return Err(err.unwrap_or_else(|_| io::Error::other("relay listener unexpectedly stopped")));
            }
            command = listener.commands.recv() => {
                let Some(command) = command else {
                    return Err(io::Error::other("relay IPC listener stopped"));
                };
                match command {
                    Command::Reclaim { reclaim, reply, flushed } => {
                        let valid = !reply.is_closed()
                            && validate_identity(&reclaim.session_id, &reclaim.resume_secret)
                                .is_ok_and(|secret| bool::from(secret.ct_eq(active.secret.as_ref())))
                            && reclaim.session_id == active.entry.session_id
                            && reclaim.instance_id == active.entry.instance_id;
                        if valid {
                            let released = active.close(store).await.is_ok();
                            let _ = reply.send(released);
                            let _ = timeout(CONTROL_TIMEOUT, flushed).await;
                            if released {
                                closed_early = true;
                                break SessionInput::Reclaim;
                            }
                            return Err(io::Error::other("reclaim cleanup failed"));
                        }
                        let _ = reply.send(false);
                    }
                    Command::Stop { reason, reply, flushed } => {
                        let released = active.close(store).await.is_ok();
                        let _ = reply.send(released);
                        let _ = timeout(CONTROL_TIMEOUT, flushed).await;
                        if released {
                            closed_early = true;
                            break SessionInput::Stop(reason);
                        }
                        return Err(io::Error::other("stop cleanup failed"));
                    }
                }
            }
            frame = framed.recv() => {
                match frame {
                    Ok(frame) if frame.kind == Kind::Pong
                        && frame.decode::<Empty>().is_ok() && pending_pings.contains(&frame.request_id) => {
                        pending_pings.retain(|id| *id != frame.request_id);
                        expires = Instant::now() + LEASE;
                    }
                    Ok(frame) if frame.kind == Kind::Ping && frame.decode::<Empty>().is_ok() => {
                        send(framed, Kind::Pong, frame.request_id, &Empty {}).await?;
                    }
                    Ok(frame) => return send_error(framed, frame.request_id, Failure::invalid()).await,
                    Err(ssh_proxy_protocol::ProtocolError::Io(error)) if matches!(error.kind(), io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset) => {
                        break SessionInput::Disconnect;
                    }
                    Err(error) => return Err(io::Error::other(error)),
                }
            }
        }
    };

    let (next_state, effects) = lifecycle::transition(active.state, input);
    active.state = next_state;
    for effect in effects {
        match effect {
            SessionEffect::DrainAndUnregister if !closed_early => {
                active.close(store).await?;
            }
            SessionEffect::NotifyStopped(reason) => {
                send(framed, Kind::Stopped, 0, &StopPayload { reason: *reason }).await?;
            }
            _ => {}
        }
    }
    Ok(())
}
