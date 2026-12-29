#[cfg(unix)]
use super::secure_fs::private_directory_tree;
use super::secure_fs::{acquire_lock, secure_create, secure_open};
use rand::TryRng;
use serde::{Deserialize, Serialize};
use ssh_proxy_protocol::{SessionRecord, strict_json};
use std::{
    collections::BTreeSet,
    fs,
    io::{self, Read, Write},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

#[cfg(test)]
pub(crate) const MAX_ACCOUNT_SIZE: usize = 4 * 1024 * 1024;
#[cfg(not(test))]
const MAX_ACCOUNT_SIZE: usize = 4 * 1024 * 1024;
pub(crate) const MAX_REGISTRATIONS: usize = 1024;
const LOCK_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) fn random_hex(bytes: usize) -> String {
    let mut random = vec![0; bytes];
    rand::rngs::SysRng
        .try_fill_bytes(&mut random)
        .expect("system randomness unavailable");
    hex::encode(random)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Registration {
    pub session_id: String,
    pub instance_id: String,
    pub generation: u64,
    pub endpoint: String,
    pub record: Option<SessionRecord>,
    /// A stop request is in flight. Keep the record so a timed-out targeted
    /// kill can be retried by relay port or session id.
    #[serde(default)]
    pub stopping: bool,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Account {
    pub generation: u64,
    pub registrations: Vec<Registration>,
    /// Revoked identities remain fenced until a global kill advances generation.
    #[serde(default)]
    pub revoked_sessions: BTreeSet<String>,
}

pub struct Store {
    pub directory: PathBuf,
}

impl Store {
    pub fn open() -> io::Result<Arc<Self>> {
        #[cfg(windows)]
        let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        #[cfg(not(windows))]
        let base = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state"))
            });
        let base = base.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "private account state directory unavailable",
            )
        })?;
        let directory = base.join("ssh-proxy").join("relay");
        Self::at(directory)
    }

    pub fn at(directory: PathBuf) -> io::Result<Arc<Self>> {
        #[cfg(unix)]
        let directory = private_directory_tree(&directory)?;
        #[cfg(windows)]
        let directory = crate::windows_security::private_directory_tree(&directory)?;
        let store = Arc::new(Self { directory });
        store.with_lock(|_| Ok(()))?;
        Ok(store)
    }

    fn access<T>(
        &self,
        operation: impl FnOnce(&mut Account) -> io::Result<T>,
        write: bool,
    ) -> io::Result<T> {
        let lock = secure_open(&self.directory.join("account.lock"), true)?;
        acquire_lock(&lock, write, LOCK_TIMEOUT)?;
        let path = self.directory.join("account.json");
        let mut account = match secure_open(&path, false) {
            Ok(file) => {
                if file.metadata()?.len() > MAX_ACCOUNT_SIZE as u64 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "account registry too large",
                    ));
                }
                let mut bytes = Vec::new();
                file.take(MAX_ACCOUNT_SIZE as u64 + 1)
                    .read_to_end(&mut bytes)?;
                strict_json(&bytes).map_err(io::Error::other)?;
                serde_json::from_slice(&bytes).map_err(io::Error::other)?
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Account::default(),
            Err(error) => return Err(error),
        };
        let result = operation(&mut account)?;
        if !write {
            return Ok(result);
        }
        if account.registrations.len() > MAX_REGISTRATIONS {
            return Err(io::Error::other("account registration limit reached"));
        }
        let serialized = serde_json::to_vec(&account).map_err(io::Error::other)?;
        if serialized.len() > MAX_ACCOUNT_SIZE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "account registry too large",
            ));
        }
        let temporary = self
            .directory
            .join(format!("account-{}.part", random_hex(12)));
        let write_result: io::Result<()> = (|| {
            let mut file = secure_create(&temporary)?;
            file.write_all(&serialized)?;
            file.sync_all()?;
            drop(file);
            #[cfg(unix)]
            fs::rename(&temporary, &path)?;
            #[cfg(windows)]
            crate::windows_security::replace_file(&temporary, &path)?;
            #[cfg(unix)]
            fs::File::open(&self.directory)?.sync_all()?;
            Ok(())
        })();
        if write_result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        write_result?;
        Ok(result)
    }

    pub fn with_lock<T>(
        &self,
        operation: impl FnOnce(&mut Account) -> io::Result<T>,
    ) -> io::Result<T> {
        self.access(operation, true)
    }

    pub fn registrations(&self) -> io::Result<Vec<Registration>> {
        self.access(|account| Ok(account.registrations.clone()), false)
    }

    pub fn generation(&self) -> io::Result<u64> {
        self.access(|account| Ok(account.generation), false)
    }

    pub async fn with_lock_async<T: Send + 'static>(
        self: &Arc<Self>,
        operation: impl FnOnce(&mut Account) -> io::Result<T> + Send + 'static,
    ) -> io::Result<T> {
        let store = Arc::clone(self);
        tokio::task::spawn_blocking(move || store.with_lock(operation))
            .await
            .map_err(io::Error::other)?
    }

    pub async fn registrations_async(self: &Arc<Self>) -> io::Result<Vec<Registration>> {
        let store = Arc::clone(self);
        tokio::task::spawn_blocking(move || store.registrations())
            .await
            .map_err(io::Error::other)?
    }

    pub async fn generation_async(self: &Arc<Self>) -> io::Result<u64> {
        let store = Arc::clone(self);
        tokio::task::spawn_blocking(move || store.generation())
            .await
            .map_err(io::Error::other)?
    }

    pub async fn is_revoked_async(self: &Arc<Self>, session_id: String) -> io::Result<bool> {
        let store = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            store.access(
                |account| Ok(account.revoked_sessions.contains(&session_id)),
                false,
            )
        })
        .await
        .map_err(io::Error::other)?
    }

    pub async fn is_active_async(
        self: &Arc<Self>,
        expected_generation: u64,
        instance_id: String,
    ) -> io::Result<bool> {
        let store = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            store.access(
                |account| {
                    Ok(account.generation == expected_generation
                        && account.registrations.iter().any(|entry| {
                            entry.instance_id == instance_id
                                && entry.record.is_some()
                                && !entry.stopping
                        }))
                },
                false,
            )
        })
        .await
        .map_err(io::Error::other)?
    }

    pub async fn unregister_async(self: &Arc<Self>, instance_id: String) -> io::Result<()> {
        self.with_lock_async(move |account| {
            account
                .registrations
                .retain(|entry| entry.instance_id != instance_id);
            Ok(())
        })
        .await
    }
}
