//! Shared client service layer: TaskManager, configuration, OpenSSH resolution, errors, logging, and Chinese presentation.

// Every human-readable client catalog is compiled here. Callers always select an
// explicit locale; the process-wide rust-i18n locale is deliberately not changed.
include!(concat!(env!("OUT_DIR"), "/catalog_sources.rs"));
rust_i18n::i18n!("locales");

pub mod config;
pub mod diagnostic;
pub mod errors;
pub mod logging;
pub mod manager;
pub mod presentation;
pub mod request;
pub mod ssh_config;

pub use errors::AppError;
pub use manager::{
    AuthRequest, Delta, Limits, LogEntry, ServiceStop, Snapshot, SnapshotEvent, TaskId,
    TaskManager, TaskOutcome, TaskSnapshot, TaskWarning,
};
pub use request::{Operation, TaskOptions, TaskRequest};

pub const HISTORY_LIMIT: usize = 32;
pub const LOG_LIMIT: usize = 100;
pub const MAX_ACTIVE_TASKS: usize = 64;

#[cfg(test)]
mod tests;
