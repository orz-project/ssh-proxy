//! Pinned host key verification and atomic known_hosts updates.

use crate::{CoreError, Result};
use russh::keys;
use std::{io, path::Path};

const MAX_KNOWN_HOSTS: u64 = 16 * 1024 * 1024;

pub(super) fn host_key_changed() -> CoreError {
    CoreError::new(
        "HOST_KEY_CHANGED",
        "identity",
        false,
        "known_hosts",
        "The server key differs from the key recorded for this address",
    )
}

pub(crate) fn check_host_key(
    host: &str,
    port: u16,
    key: &keys::PublicKey,
    path: &Path,
) -> Result<bool> {
    let Some(entries) = read_known_hosts(path)? else {
        return Ok(false);
    };
    check_entries(host, port, key, &entries)
}

pub(crate) fn check_host_keys(
    host: &str,
    port: u16,
    key: &keys::PublicKey,
    paths: &[std::path::PathBuf],
) -> Result<bool> {
    let mut matched = false;
    let mut changed = false;
    for path in paths {
        match check_host_key(host, port, key, path) {
            Ok(found) => matched |= found,
            Err(error) if error.code == "HOST_KEY_CHANGED" => changed = true,
            Err(error) => return Err(error),
        }
    }
    if changed && !matched {
        return Err(host_key_changed());
    }
    Ok(matched)
}

pub(super) async fn check_host_keys_async(
    host: &str,
    port: u16,
    key: &keys::PublicKey,
    paths: &[std::path::PathBuf],
) -> Result<bool> {
    let host = host.to_owned();
    let key = key.clone();
    let paths = paths.to_vec();
    tokio::task::spawn_blocking(move || check_host_keys(&host, port, &key, &paths))
        .await
        .map_err(|error| CoreError::io("known_hosts", io::Error::other(error)))?
}

pub(super) async fn learn_host_key_async(
    host: &str,
    port: u16,
    key: &keys::PublicKey,
    path: &Path,
) -> Result<()> {
    let host = host.to_owned();
    let key = key.clone();
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || learn_host_key(&host, port, &key, &path))
        .await
        .map_err(|error| CoreError::io("known_hosts", io::Error::other(error)))?
}

fn invalid_file() -> CoreError {
    CoreError::new(
        "HOST_KEY_FILE",
        "identity",
        false,
        "known_hosts",
        "The known_hosts file could not be read",
    )
}

pub(crate) fn read_known_hosts(path: &Path) -> Result<Option<String>> {
    use std::{fs::OpenOptions, io::Read};
    crate::check_config_path(path).map_err(|error| CoreError::io("known_hosts", error))?;
    #[cfg(unix)]
    let resolved = resolve_trusted_path(path)?;
    #[cfg(unix)]
    let Some(path) = resolved.as_deref() else {
        return Ok(None);
    };
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(CoreError::io("known_hosts", error)),
    };
    let metadata = file.metadata().map_err(|_| invalid_file())?;
    if !metadata.is_file() || metadata.len() > MAX_KNOWN_HOSTS {
        return Err(CoreError::config(
            "known_hosts must be a regular file of at most 16 MiB",
        ));
    }
    #[cfg(unix)]
    check_trusted_metadata(&metadata)?;
    let mut entries = String::new();
    file.take(MAX_KNOWN_HOSTS + 1)
        .read_to_string(&mut entries)
        .map_err(|_| invalid_file())?;
    if entries.len() as u64 > MAX_KNOWN_HOSTS {
        return Err(CoreError::config(
            "known_hosts must be a regular file of at most 16 MiB",
        ));
    }
    Ok(Some(entries))
}

/// Freeze aliases before checking and opening a file. A symlink in a sticky
/// directory can be changed by its owner even when both old and new targets
/// are owned by the current account.
#[cfg(unix)]
pub(crate) fn resolve_trusted_path(path: &Path) -> Result<Option<std::path::PathBuf>> {
    check_trusted_parents(path)?;
    let resolved = match std::fs::canonicalize(path) {
        Ok(resolved) => resolved,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(CoreError::io("known_hosts", error)),
    };
    check_trusted_parents(&resolved)?;
    Ok(Some(resolved))
}

#[cfg(unix)]
fn check_trusted_metadata(metadata: &std::fs::Metadata) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let owner = metadata.uid();
    if (owner != unsafe { libc::geteuid() } && owner != 0) || metadata.mode() & 0o022 != 0 {
        return Err(CoreError::new(
            "HOST_KEY_PERMISSIONS",
            "identity",
            false,
            "known_hosts",
            "Host key records must be protected from changes by other users",
        ));
    }
    Ok(())
}

#[cfg(unix)]
pub(super) fn check_trusted_parents(path: &Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let canonical = std::fs::canonicalize(parent).ok();
    for directory in parent
        .ancestors()
        .chain(canonical.as_deref().into_iter().flat_map(Path::ancestors))
        .filter(|directory| !directory.as_os_str().is_empty())
    {
        let metadata = match std::fs::metadata(directory) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(CoreError::io("known_hosts", error)),
        };
        if !metadata.is_dir() {
            return Err(CoreError::config("known_hosts parent must be a directory"));
        }
        #[cfg(target_os = "android")]
        if let Some(directory_str) = directory.to_str()
            && ssh_proxy_fs::is_trusted_android_parent(
                directory_str,
                metadata.uid(),
                metadata.gid(),
                metadata.mode(),
                unsafe { libc::geteuid() },
            )
        {
            continue;
        }
        // Sticky directories protect existing account-owned children, such as /tmp.
        if metadata.mode() & 0o1000 != 0 {
            let owner = metadata.uid();
            if owner == unsafe { libc::geteuid() } || owner == 0 {
                continue;
            }
        }
        check_trusted_metadata(&metadata)?;
    }
    Ok(())
}

fn check_entries(host: &str, port: u16, key: &keys::PublicKey, entries: &str) -> Result<bool> {
    use keys::ssh_key::known_hosts::{Entry, HostPatterns, Marker};
    let host_port = if port == 22 {
        host.to_owned()
    } else {
        format!("[{host}]:{port}")
    };
    let mut pinned = false;
    let mut matches = false;
    for line in entries
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
    {
        let mut fields = line.split_ascii_whitespace();
        let Some(first) = fields.next() else {
            continue;
        };
        let host_field = if first.starts_with('@') {
            fields.next().ok_or_else(invalid_file)?
        } else {
            first
        };
        let patterns = host_field
            .parse::<HostPatterns>()
            .map_err(|_| invalid_file())?;
        if !matches_host(&host_port, &patterns) {
            continue;
        }
        let marker = if first.starts_with('@') {
            Some(first.parse::<Marker>().map_err(|_| invalid_file())?)
        } else {
            None
        };
        let algorithm = fields.next().ok_or_else(invalid_file)?;
        fields.next().ok_or_else(invalid_file)?;
        if marker.is_none() {
            pinned = true;
        }
        // Other algorithms cannot match this key, including algorithms this build cannot decode.
        if algorithm != key.algorithm().as_str() {
            continue;
        }
        let record = line.parse::<Entry>().map_err(|_| invalid_file())?;
        let same_key = record.public_key().key_data() == key.key_data();
        match record.marker() {
            Some(Marker::Revoked) if same_key => {
                return Err(CoreError::new(
                    "HOST_KEY_REVOKED",
                    "identity",
                    false,
                    "known_hosts",
                    "The server key is revoked",
                ));
            }
            Some(_) => {}
            None => {
                matches |= same_key;
            }
        }
    }
    if pinned && !matches {
        return Err(host_key_changed());
    }
    Ok(matches)
}

fn matches_host(host: &str, patterns: &keys::ssh_key::known_hosts::HostPatterns) -> bool {
    use keys::ssh_key::known_hosts::HostPatterns;
    match patterns {
        HostPatterns::HashedName { salt, hash } => {
            let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, salt);
            ring::hmac::verify(&key, host.as_bytes(), hash).is_ok()
        }
        HostPatterns::Patterns(patterns) => {
            let mut found = false;
            for pattern in patterns {
                if let Some(pattern) = pattern.strip_prefix('!') {
                    if crate::matches_host_pattern(host.as_bytes(), pattern.as_bytes()) {
                        return false;
                    }
                } else if crate::matches_host_pattern(host.as_bytes(), pattern.as_bytes()) {
                    found = true;
                }
            }
            found
        }
    }
}

fn resolve_learn_target(path: &Path) -> Result<std::path::PathBuf> {
    use std::{ffi::OsString, fs};
    let mut existing = path.to_path_buf();
    let mut missing: Vec<OsString> = Vec::new();
    loop {
        match fs::symlink_metadata(&existing) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() {
                    match fs::canonicalize(&existing) {
                        Ok(resolved) => existing = resolved,
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {
                            return Err(invalid_file());
                        }
                        Err(error) => return Err(CoreError::io("known_hosts", error)),
                    }
                } else {
                    existing = fs::canonicalize(&existing)
                        .map_err(|error| CoreError::io("known_hosts", error))?;
                }
                break;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let Some(name) = existing.file_name().map(ToOwned::to_owned) else {
                    return Err(invalid_file());
                };
                missing.push(name);
                if !existing.pop() {
                    return Err(invalid_file());
                }
                if existing.as_os_str().is_empty() {
                    existing = std::env::current_dir()
                        .map_err(|error| CoreError::io("known_hosts", error))?;
                }
            }
            Err(error) => return Err(CoreError::io("known_hosts", error)),
        }
    }
    for name in missing.into_iter().rev() {
        existing.push(name);
    }
    Ok(existing)
}

pub(crate) fn learn_host_key(
    host: &str,
    port: u16,
    key: &keys::PublicKey,
    path: &Path,
) -> Result<()> {
    use std::{
        fs::{self, OpenOptions},
        io::Write,
        time::Duration,
    };
    #[cfg(unix)]
    check_trusted_parents(path)?;
    // Resolve existing file or ancestor aliases before selecting both the lock
    // and replacement paths so concurrent writers update the same target and
    // dangling symlinks anywhere in the path are rejected.
    let resolved = resolve_learn_target(path)?;
    let path = resolved.as_path();
    #[cfg(unix)]
    check_trusted_parents(path)?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)
            .and_then(|_| crate::check_config_path(path))
            .map_err(|error| CoreError::io("known_hosts", error))?;
    }
    #[cfg(not(unix))]
    fs::create_dir_all(parent).map_err(|error| CoreError::io("known_hosts", error))?;
    #[cfg(unix)]
    check_trusted_parents(path)?;
    let mut lock_path = path.as_os_str().to_os_string();
    lock_path.push(".lock");
    let mut options = OpenOptions::new();
    options.create(true).read(true).write(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    let lock = options
        .open(lock_path)
        .map_err(|error| CoreError::io("known_hosts", error))?;
    #[cfg(unix)]
    {
        let metadata = lock.metadata().map_err(|_| invalid_file())?;
        if !metadata.is_file() {
            return Err(CoreError::config("known_hosts lock must be a regular file"));
        }
        check_trusted_metadata(&metadata)?;
    }
    if !ssh_proxy_fs::lock_file_with_timeout(
        &lock,
        true,
        Duration::from_secs(5),
        Duration::from_millis(25),
    )
    .unwrap_or(false)
    {
        return Err(CoreError::new(
            "HOST_KEY_LOCK",
            "identity",
            false,
            "known_hosts",
            "Another process is updating known_hosts",
        ));
    }
    let existing = read_known_hosts(path)?.unwrap_or_default();
    if check_entries(host, port, key, &existing)? {
        return Ok(());
    }
    let host_entry = if port == 22 {
        host.to_owned()
    } else {
        format!("[{host}]:{port}")
    };
    let line = format!(
        "{host_entry} {}\n",
        key.to_openssh().map_err(|error| CoreError::new(
            "HOST_KEY_FORMAT",
            "identity",
            false,
            "known_hosts",
            error.to_string()
        ))?
    );
    let mut file = tempfile::NamedTempFile::new_in(parent)
        .map_err(|error| CoreError::io("known_hosts", error))?;
    file.write_all(existing.as_bytes())
        .map_err(|error| CoreError::io("known_hosts", error))?;
    if !existing.is_empty() && !existing.ends_with('\n') {
        file.write_all(b"\n")
            .map_err(|error| CoreError::io("known_hosts", error))?;
    }
    file.write_all(line.as_bytes())
        .map_err(|error| CoreError::io("known_hosts", error))?;
    file.as_file()
        .sync_all()
        .map_err(|error| CoreError::io("known_hosts", error))?;
    file.persist(path)
        .map_err(|error| CoreError::io("known_hosts", error.error))?;
    Ok(())
}
