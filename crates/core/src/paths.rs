//! Cross-platform configuration and known_hosts path resolution.

use std::{
    io,
    path::{Path, PathBuf},
};

pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .filter(|path| {
            !cfg!(target_os = "android") || (path.is_absolute() && path.parent().is_some())
        })
}

/// Resolves the user-private configuration directory across Windows, Android, and Unix.
pub fn config_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(path) = std::env::var_os("LOCALAPPDATA") {
            return PathBuf::from(path).join("SshProxy");
        }
        if let Some(path) = std::env::var_os("XDG_CONFIG_HOME") {
            return PathBuf::from(path).join("ssh-proxy");
        }
        if let Some(path) = home_dir() {
            return path.join(".config").join("ssh-proxy");
        }
        temporary_config_dir()
    }

    #[cfg(target_os = "android")]
    {
        if let Some(path) = std::env::var_os("XDG_CONFIG_HOME") {
            return PathBuf::from(path).join("ssh-proxy");
        }
        if let Some(path) = std::env::var_os("PREFIX") {
            return PathBuf::from(path).join("var/lib/ssh-proxy");
        }
        if let Some(path) = home_dir() {
            return path.join(".config").join("ssh-proxy");
        }
        temporary_config_dir()
    }

    #[cfg(not(any(windows, target_os = "android")))]
    {
        if let Some(path) = std::env::var_os("XDG_CONFIG_HOME") {
            return PathBuf::from(path).join("ssh-proxy");
        }
        if let Some(path) = home_dir() {
            return path.join(".config").join("ssh-proxy");
        }
        if let Some(path) = std::env::var_os("PREFIX") {
            return PathBuf::from(path).join("var/ssh-proxy");
        }
        temporary_config_dir()
    }
}

pub fn default_config_path() -> PathBuf {
    config_dir().join("config.json")
}

pub fn default_known_hosts_path() -> PathBuf {
    home_dir()
        .map(|path| path.join(".ssh").join("known_hosts"))
        .unwrap_or_else(|| config_dir().join("known_hosts"))
}

#[cfg(unix)]
fn temporary_config_dir() -> PathBuf {
    let uid = unsafe { libc::geteuid() };
    std::env::temp_dir().join(format!("ssh-proxy-{uid}"))
}

#[cfg(not(unix))]
fn temporary_config_dir() -> PathBuf {
    std::env::temp_dir().join(format!("ssh-proxy-{}", std::process::id()))
}

/// Checks that the shared temporary fallback is owned by and private to this account.
pub fn check_config_path(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    if path.starts_with(temporary_config_dir()) {
        let temporary = temporary_config_dir();
        check_private_directory(&temporary)?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

#[cfg(unix)]
pub(crate) fn check_private_directory(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;

    match std::fs::symlink_metadata(path) {
        Ok(metadata)
            if metadata.is_dir()
                && metadata.uid() == unsafe { libc::geteuid() }
                && metadata.mode() & 0o077 == 0 =>
        {
            Ok(())
        }
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Temporary configuration directory must be owned by the current user and private",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}
