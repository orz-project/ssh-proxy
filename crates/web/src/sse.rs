use crate::AppState;
use axum::{
    extract::State,
    http::{HeaderMap, header},
    response::sse::{Event as SseEvent, KeepAlive, Sse},
};
use ssh_proxy_app::{Delta, Snapshot, TaskManager, logging::LogLevel};
use std::{
    convert::Infallible,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::broadcast::error::RecvError;

pub async fn task_events(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Sse<impl futures_util::Stream<Item = Result<SseEvent, Infallible>>> {
    let log_level = state.tasks.subscribe_log_level();
    let (initial_snapshot, deltas) = state.tasks.subscribe();
    let shutdown = state.shutdown.subscribe();
    let session_changes = state
        .sessions
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .subscribe_changes();

    let stream = futures_util::stream::unfold(
        StreamState {
            deltas,
            tasks: state.tasks,
            shutdown,
            initial_snapshot: Some(initial_snapshot),
            log_level,
            last_log_id: 0,
            sessions: state.sessions,
            session_changes,
            authorization: headers
                .get(header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned),
            disable_auth: state.startup.disable_auth,
        },
        |mut s| async move {
            if *s.shutdown.borrow() || !s.authenticated() {
                return None;
            }
            if let Some(snapshot) = s.initial_snapshot.take()
                && !s.log_level.has_changed().unwrap_or(true)
            {
                s.last_log_id = snapshot.logs.back().map_or(0, |entry| entry.id);
                return Some((Ok(snapshot_event(&snapshot)), s));
            }
            loop {
                tokio::select! {
                    // Replace the history before draining deltas queued at the old level.
                    biased;
                    _ = s.shutdown.changed() => return None,
                    changed = s.session_changes.changed() => {
                        if changed.is_err() || !s.authenticated() {
                            return None;
                        }
                    },
                    changed = s.log_level.changed() => {
                        if changed.is_err() {
                            return None;
                        }
                        break;
                    },
                    recv = s.deltas.recv() => match recv {
                        Ok(delta) => {
                            if !s.authenticated() {
                                return None;
                            }
                            if s.log_level.has_changed().unwrap_or(true) {
                                // The level changed while receiving. Resync on the next poll.
                                continue;
                            }
                            if let Some(event) = delta_to_sse(delta, &mut s.last_log_id) {
                                return Some((Ok(event), s));
                            }
                        }
                        Err(RecvError::Lagged(_)) => break,
                        Err(RecvError::Closed) => return None,
                    },
                }
            }
            if !s.authenticated() {
                return None;
            }
            // A snapshot supersedes the entire old queue, including task and clear events.
            let (snapshot, deltas) = s.tasks.subscribe();
            s.deltas = deltas;
            s.last_log_id = snapshot.logs.back().map_or(0, |entry| entry.id);
            Some((Ok(snapshot_event(&snapshot)), s))
        },
    );

    Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keep-alive"),
    )
}

struct StreamState {
    deltas: tokio::sync::broadcast::Receiver<Delta>,
    tasks: TaskManager,
    shutdown: tokio::sync::watch::Receiver<bool>,
    initial_snapshot: Option<Snapshot>,
    log_level: tokio::sync::watch::Receiver<LogLevel>,
    last_log_id: u64,
    sessions: Arc<Mutex<crate::auth::SessionPool>>,
    session_changes: tokio::sync::watch::Receiver<()>,
    authorization: Option<String>,
    disable_auth: bool,
}

impl StreamState {
    fn authenticated(&self) -> bool {
        self.disable_auth
            || self
                .sessions
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .contains_bearer(self.authorization.as_deref())
    }
}

fn snapshot_event(snapshot: &Snapshot) -> SseEvent {
    SseEvent::default()
        .event("snapshot")
        .data(serde_json::to_string(snapshot).unwrap_or_else(|_| "{}".into()))
}

fn delta_to_sse(delta: Delta, last_log_id: &mut u64) -> Option<SseEvent> {
    match delta {
        Delta::TaskUpsert(task) => Some(
            SseEvent::default()
                .event("task_upsert")
                .data(serde_json::to_string(&task).unwrap_or_else(|_| "{}".into())),
        ),
        Delta::TaskRemove { id } => Some(
            SseEvent::default()
                .event("task_remove")
                .data(serde_json::json!({ "id": id }).to_string()),
        ),
        Delta::LogAppend(entry) => {
            if entry.id <= *last_log_id {
                return None;
            }
            *last_log_id = entry.id;
            Some(
                SseEvent::default()
                    .event("log_append")
                    .data(serde_json::to_string(&entry).unwrap_or_else(|_| "{}".into())),
            )
        }
        Delta::LogsClear => Some(SseEvent::default().event("logs_clear").data("{}")),
        Delta::AuthRequested { .. } => None,
    }
}
