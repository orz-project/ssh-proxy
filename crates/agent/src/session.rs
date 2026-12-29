//! Registration, explicit session state machine, lease monitoring, push-IPC stop/reclaim, and deterministic cleanup.

mod active;

pub(crate) use active::run_active;

use crate::{
    Failure, StreamResult,
    account::{clean_stale, live_records},
    forward::proxy_listener,
    ipc::{self, Listener},
    lifecycle::{Scope, SessionState},
    store::{MAX_REGISTRATIONS, Registration, Store, random_hex},
};
use ssh_proxy_protocol::{ConnectRegister, Frame, Kind, Publish, SessionRecord, SessionRole};
use std::{
    io,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{net::TcpListener, sync::oneshot};
use zeroize::Zeroizing;

pub(crate) struct Active {
    entry: Registration,
    secret: Zeroizing<[u8; 32]>,
    scope: Scope,
    listener_error: Option<oneshot::Receiver<io::Error>>,
    registered: bool,
    state: SessionState,
}

impl Drop for Active {
    fn drop(&mut self) {
        self.scope.cancel();
    }
}

impl Active {
    async fn close(&mut self, store: &Arc<Store>) -> io::Result<()> {
        self.scope.close_and_wait().await;
        if self.registered {
            store
                .unregister_async(self.entry.instance_id.clone())
                .await?;
            self.registered = false;
        }
        Ok(())
    }
}

fn unix_timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

async fn bind_relay_port(port: u16, reclaimed: bool) -> StreamResult<TcpListener> {
    let delays_ms: &[u64] = if reclaimed {
        &[0, 10, 20, 50, 100, 150, 170]
    } else {
        &[0]
    };
    for &delay in delays_ms {
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        match TcpListener::bind(("127.0.0.1", port)).await {
            Ok(listener) => return Ok(listener),
            Err(error) if error.kind() == io::ErrorKind::AddrInUse => continue,
            Err(_) => {
                return Err(Failure {
                    code: "BIND_FAILED",
                    message: "cannot bind the fixed relay port",
                    retryable: false,
                });
            }
        }
    }
    Err(Failure::conflict())
}

pub(crate) async fn register(
    store: &Arc<Store>,
    frame: &Frame,
    hello_generation: u64,
) -> StreamResult<(Active, Listener)> {
    let (session_id, resume_secret, generation, publish, connect) = match frame.kind {
        Kind::Publish => {
            let request: Publish = frame.decode().map_err(|_| Failure::invalid())?;
            (
                request.session_id.clone(),
                request.resume_secret.clone(),
                request.generation,
                Some(request),
                None,
            )
        }
        Kind::ConnectRegister => {
            let request: ConnectRegister = frame.decode().map_err(|_| Failure::invalid())?;
            (
                request.session_id.clone(),
                request.resume_secret.clone(),
                request.generation,
                None,
                Some(request),
            )
        }
        _ => return Err(Failure::invalid()),
    };
    // An omitted generation still belongs to the handshake's account epoch.
    // Otherwise a delayed first registration could cross a global kill and
    // silently resurrect forwarding in the new generation.
    let generation = generation.unwrap_or(hello_generation);
    let resume_secret = Zeroizing::new(resume_secret);
    let secret = validate_identity(&session_id, &resume_secret)?;
    let instance_id = random_hex(16);
    let record = match (&publish, &connect) {
        (Some(request), None) => build_publish_record(request, &instance_id)?,
        (None, Some(request)) => build_connect_record(request, &instance_id)?,
        _ => return Err(Failure::invalid()),
    };
    let account_generation = store.generation_async().await.map_err(Failure::state)?;
    if account_generation != generation {
        return Err(Failure::stopped());
    }
    if store
        .is_revoked_async(session_id.clone())
        .await
        .map_err(Failure::state)?
    {
        return Err(Failure::stopped());
    }
    let mut registrations = store.registrations_async().await.map_err(Failure::state)?;
    if registrations.len() >= MAX_REGISTRATIONS {
        // Crashed agents cannot unregister themselves. Recover their slots when
        // the registry is full so starting a new session needs no manual list.
        live_records(store).await.map_err(Failure::state)?;
        registrations = store.registrations_async().await.map_err(Failure::state)?;
    }
    let mut reclaimed = false;
    if let Some(previous) = registrations
        .into_iter()
        .find(|entry| entry.session_id == session_id)
    {
        match ipc::alive(&previous).await {
            Ok(false) => clean_stale(store, vec![previous])
                .await
                .map_err(Failure::state)?,
            Ok(true) => {
                ipc::reclaim(&previous, &resume_secret)
                    .await
                    .map_err(|_| Failure::reclaim())?;
                reclaimed = true;
            }
            Err(_) => return Err(Failure::reclaim()),
        }
    }
    let socket = match &publish {
        Some(request) => Some(bind_relay_port(request.relay_port, reclaimed).await?),
        None => None,
    };
    let listener = ipc::listen(store).map_err(Failure::state)?;
    let endpoint = listener.endpoint.clone();
    let outcome = store
        .with_lock_async(move |account| {
            if generation != account.generation {
                return Ok(Err(Failure::stopped()));
            }
            if account.revoked_sessions.contains(&session_id) {
                return Ok(Err(Failure::stopped()));
            }
            if account
                .registrations
                .iter()
                .any(|entry| entry.session_id == session_id)
            {
                return Ok(Err(Failure::conflict()));
            }
            let entry = Registration {
                session_id,
                instance_id,
                generation: account.generation,
                endpoint,
                record: Some(record),
                stopping: false,
            };
            account.registrations.push(entry.clone());
            Ok(Ok(entry))
        })
        .await
        .map_err(Failure::state)??;

    let scope = Scope::new();
    let listener_error = socket.zip(publish).map(|(socket, request)| {
        let (err_tx, err_rx) = oneshot::channel();
        let child_scope = scope.clone();
        scope.spawn(async move {
            if let Err(error) = proxy_listener(socket, request.data_port, child_scope).await {
                let _ = err_tx.send(error);
            }
        });
        err_rx
    });
    Ok((
        Active {
            entry: outcome,
            secret,
            scope,
            listener_error,
            registered: true,
            state: SessionState::Registering,
        },
        listener,
    ))
}

pub(crate) fn validate_identity(
    session_id: &str,
    secret: &str,
) -> StreamResult<Zeroizing<[u8; 32]>> {
    validate_session_id(session_id)?;
    let mut bytes = Zeroizing::new([0; 32]);
    hex::decode_to_slice(secret, bytes.as_mut()).map_err(|_| Failure::invalid())?;
    if *bytes == [0; 32] {
        return Err(Failure::invalid());
    }
    Ok(bytes)
}

pub(crate) fn validate_session_id(session_id: &str) -> StreamResult<()> {
    let mut id = [0; 16];
    hex::decode_to_slice(session_id, &mut id).map_err(|_| Failure::invalid())?;
    if id == [0; 16] {
        return Err(Failure::invalid());
    }
    Ok(())
}

fn build_publish_record(request: &Publish, instance_id: &str) -> StreamResult<SessionRecord> {
    if request.data_port == 0
        || request.data_port == request.speed_port
        || request.data_port == request.relay_port
        || request.relay_port == request.speed_port
    {
        return Err(Failure::invalid());
    }
    let record = SessionRecord {
        session_id: request.session_id.clone(),
        role: SessionRole::Publish,
        relay_port: request.relay_port,
        host: Some(request.host.clone()),
        port: Some(request.port),
        device: Some(request.device.clone()),
        speed_port: Some(request.speed_port),
        started_at: unix_timestamp(),
        instance_id: instance_id.into(),
    };
    record.validate().map_err(|_| Failure::invalid())?;
    Ok(record)
}

fn build_connect_record(
    request: &ConnectRegister,
    instance_id: &str,
) -> StreamResult<SessionRecord> {
    let record = SessionRecord {
        session_id: request.session_id.clone(),
        role: SessionRole::Connect,
        relay_port: request.relay_port,
        host: Some(request.host.clone()),
        port: Some(request.port),
        device: Some(request.device.clone()),
        speed_port: None,
        started_at: unix_timestamp(),
        instance_id: instance_id.into(),
    };
    record.validate().map_err(|_| Failure::invalid())?;
    Ok(record)
}
