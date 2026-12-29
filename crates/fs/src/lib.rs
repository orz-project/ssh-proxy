//! Shared filesystem security checks and bounded OS file locking.

use std::{
    fs::{File, Metadata, TryLockError},
    io,
    time::{Duration, Instant},
};

/// Returns whether `path` is one of Android's standard platform-owned ancestor directories.
pub fn is_android_platform_path(path: &str) -> bool {
    matches!(
        path,
        "/data" | "/data/data" | "/data/user" | "/data/user/0" | "/data/local/tmp"
    )
}

/// Validates exact ownership and permission modes for Android's standard platform ancestors.
///
/// Android's system and shell accounts own these ancestors outside the app UID namespace.
/// Never fall back to permissive exceptions for unexpected platform layouts.
pub fn is_trusted_android_parent(
    path: &str,
    uid: u32,
    gid: u32,
    mode: u32,
    current_uid: u32,
) -> bool {
    const SYSTEM: u32 = 1000;
    const SHELL: u32 = 2000;
    match (path, uid, gid, mode & 0o7777) {
        ("/data" | "/data/data" | "/data/user/0", SYSTEM, SYSTEM, 0o771)
        | ("/data/user", SYSTEM, SYSTEM, 0o511) => true,
        ("/data/local/tmp", SHELL, SHELL, 0o771) => current_uid == SHELL,
        _ => false,
    }
}

/// Acquires an exclusive or shared OS file lock with a bounded deadline.
///
/// Returns `Ok(true)` when the lock was acquired, `Ok(false)` when `timeout` elapsed,
/// or `Err` for underlying OS locking failures.
pub fn lock_file_with_timeout(
    file: &File,
    exclusive: bool,
    timeout: Duration,
    poll_interval: Duration,
) -> io::Result<bool> {
    let deadline = Instant::now() + timeout;
    loop {
        let result = if exclusive {
            file.try_lock()
        } else {
            file.try_lock_shared()
        };
        match result {
            Ok(()) => return Ok(true),
            Err(TryLockError::Error(error)) => return Err(error),
            Err(TryLockError::WouldBlock) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Ok(false);
                }
                std::thread::sleep(remaining.min(poll_interval));
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrivateFileError {
    NotRegularFile,
    UnsafePermissions,
}

/// Validates that `metadata` describes a regular file owned by the current user
/// with private permissions and no extra hard links on Unix.
pub fn check_private_regular_file(metadata: &Metadata) -> Result<(), PrivateFileError> {
    if !metadata.is_file() {
        return Err(PrivateFileError::NotRegularFile);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.uid() != unsafe { libc::geteuid() }
            || metadata.mode() & 0o077 != 0
            || metadata.nlink() != 1
        {
            return Err(PrivateFileError::UnsafePermissions);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
