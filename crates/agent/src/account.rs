//! Account-wide registration queries, stale cleanup, and push-IPC stop coordination.

use crate::{
    Failure, StreamResult, ipc,
    session::{validate_identity, validate_session_id},
    store::{Registration, Store},
};
use ssh_proxy_protocol::{
    Frame, KillResult, KillTarget, ListResponse, Reclaim, SessionRecord, StopReason,
};
use std::{collections::HashSet, io, sync::Arc, time::Duration};
use tokio::{task::JoinSet, time::timeout};

pub(crate) async fn explicit_reclaim(store: &Arc<Store>, frame: &Frame) -> StreamResult<()> {
    let request: Reclaim = frame.decode().map_err(|_| Failure::invalid())?;
    validate_identity(&request.session_id, &request.resume_secret)?;
    let entry = store
        .registrations_async()
        .await
        .map_err(Failure::state)?
        .into_iter()
        .find(|entry| {
            entry.session_id == request.session_id && entry.instance_id == request.instance_id
        })
        .ok_or_else(Failure::reclaim)?;
    ipc::reclaim(&entry, &request.resume_secret)
        .await
        .map_err(|_| Failure::reclaim())
}

pub(crate) async fn live_records(store: &Arc<Store>) -> io::Result<ListResponse> {
    let mut pending = JoinSet::new();
    let mut records = Vec::new();
    let mut stale = Vec::new();
    for entry in store.registrations_async().await? {
        pending.spawn(async move { (ipc::alive(&entry).await, entry) });
        if pending.len() >= 32
            && let Some(result) = pending.join_next().await
        {
            add_record(result, &mut records, &mut stale)?;
        }
    }
    while let Some(result) = pending.join_next().await {
        add_record(result, &mut records, &mut stale)?;
    }
    clean_stale(store, stale).await?;
    records.sort_unstable_by_key(|entry| (entry.relay_port, entry.started_at));
    Ok(ListResponse { records })
}

fn add_record(
    result: Result<(io::Result<bool>, Registration), tokio::task::JoinError>,
    records: &mut Vec<SessionRecord>,
    stale: &mut Vec<Registration>,
) -> io::Result<()> {
    match result.map_err(io::Error::other)? {
        (Ok(true), entry) if !entry.stopping => records.extend(entry.record),
        (Ok(true), _) => {}
        (Ok(false), entry) => stale.push(entry),
        (Err(_), _) => {}
    }
    Ok(())
}

pub(crate) async fn clean_stale(store: &Arc<Store>, entries: Vec<Registration>) -> io::Result<()> {
    if entries.is_empty() {
        return Ok(());
    }
    #[cfg(unix)]
    let directory = store.directory.clone();
    store
        .with_lock_async(move |account| {
            let instances: HashSet<_> = entries.iter().map(|entry| &entry.instance_id).collect();
            account
                .registrations
                .retain(|entry| !instances.contains(&entry.instance_id));
            #[cfg(unix)]
            for entry in &entries {
                let endpoint = std::path::Path::new(&entry.endpoint);
                if endpoint.parent() == Some(&directory) {
                    let _ = std::fs::remove_file(endpoint);
                }
            }
            Ok(())
        })
        .await
}

fn matches_target(entry: &Registration, target: &KillTarget) -> bool {
    match target {
        KillTarget::All => true,
        KillTarget::RelayPort { relay_port } => entry
            .record
            .as_ref()
            .is_some_and(|record| record.relay_port == *relay_port),
        KillTarget::Session { session_id } => entry.session_id == *session_id,
    }
}

pub(crate) async fn stop_sessions(
    store: &Arc<Store>,
    target: KillTarget,
) -> StreamResult<KillResult> {
    if let KillTarget::Session { session_id } = &target {
        validate_session_id(session_id)?;
    }
    let (generation, entries) = store
        .with_lock_async(move |account| {
            if matches!(target, KillTarget::All) {
                account.generation = account
                    .generation
                    .checked_add(1)
                    .ok_or_else(|| io::Error::other("account generation exhausted"))?;
                account.revoked_sessions.clear();
            }
            if let KillTarget::Session { session_id } = &target {
                account.revoked_sessions.insert(session_id.clone());
            }
            let mut matched = Vec::new();
            for entry in &mut account.registrations {
                if matches_target(entry, &target) {
                    // Preserve the target metadata until release is confirmed so
                    // callers can retry the same target after an IPC timeout.
                    entry.stopping = true;
                    if !matches!(target, KillTarget::All) {
                        account.revoked_sessions.insert(entry.session_id.clone());
                    }
                    matched.push(entry.clone());
                }
            }
            Ok((account.generation, matched))
        })
        .await
        .map_err(Failure::state)?;

    if entries.is_empty() {
        return Ok(KillResult {
            stopped: 0,
            generation,
        });
    }

    let mut confirmed = HashSet::new();
    let total_matched = entries.len();
    let matched_instances: HashSet<_> = entries
        .iter()
        .map(|entry| entry.instance_id.clone())
        .collect();
    let _ = timeout(Duration::from_secs(3), async {
        let mut tasks = JoinSet::new();
        for entry in entries {
            tasks.spawn(async move {
                let id = entry.instance_id.clone();
                let ok = ipc::stop(&entry, StopReason::RemoteStopped)
                    .await
                    .unwrap_or(false);
                (id, ok)
            });
            if tasks.len() >= 32
                && let Some(res) = tasks.join_next().await
            {
                let (id, ok) = res.map_err(io::Error::other)?;
                if ok {
                    confirmed.insert(id);
                }
            }
        }
        while let Some(res) = tasks.join_next().await {
            let (id, ok) = res.map_err(io::Error::other)?;
            if ok {
                confirmed.insert(id);
            }
        }
        Ok::<_, io::Error>(())
    })
    .await;

    if confirmed.len() < total_matched {
        // Marking a registration as stopping can make its safety check release
        // and unregister it before the in-flight IPC request receives an ACK.
        // Active::close drains forwarding before unregistering, so disappearance
        // of this exact instance independently confirms release. A lost ACK or
        // deadline alone never confirms a still-registered instance.
        let registered: HashSet<_> = store
            .registrations_async()
            .await
            .map_err(Failure::state)?
            .into_iter()
            .map(|entry| entry.instance_id)
            .collect();
        confirmed.extend(
            matched_instances
                .into_iter()
                .filter(|instance| !registered.contains(instance)),
        );
    }

    if !confirmed.is_empty() {
        let confirmed_ids = confirmed.clone();
        store
            .with_lock_async(move |account| {
                account
                    .registrations
                    .retain(|entry| !confirmed_ids.contains(&entry.instance_id));
                Ok(())
            })
            .await
            .map_err(Failure::state)?;
    }

    if confirmed.len() < total_matched {
        return Err(Failure {
            code: "STOP_TIMEOUT",
            message: "could not confirm all matching relay sessions stopped",
            retryable: true,
        });
    }

    Ok(KillResult {
        stopped: confirmed.len(),
        generation,
    })
}
