use std::{
    fs::{File, OpenOptions},
    io,
    path::Path,
    time::Duration,
};

#[cfg(unix)]
use std::{fs, path::PathBuf};

// Blocking workers cannot be cancelled by dropping their async join handle.
// Bound OS lock waits here so an interrupted or stalled peer cannot strand the
// active control loop (and its heartbeat / stop / cleanup) indefinitely.
pub(crate) fn acquire_lock(file: &File, write: bool, timeout: Duration) -> io::Result<()> {
    if ssh_proxy_fs::lock_file_with_timeout(file, write, timeout, Duration::from_millis(25))? {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "account state lock deadline exceeded",
        ))
    }
}

#[cfg(unix)]
fn private_options() -> OpenOptions {
    use std::os::unix::fs::OpenOptionsExt;

    let mut options = OpenOptions::new();
    options
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK);
    options
}

pub(super) fn secure_create(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    let file = private_options().write(true).create_new(true).open(path)?;
    #[cfg(windows)]
    let file = crate::windows_security::create_private_file(path)?;
    validate_file(&file)?;
    Ok(file)
}

pub(crate) fn secure_open(path: &Path, create: bool) -> io::Result<File> {
    #[cfg(unix)]
    let file = private_options()
        .read(true)
        .write(create)
        .create(create)
        .open(path)?;
    #[cfg(windows)]
    let file = if create {
        crate::windows_security::open_lock_file(path)?
    } else {
        use std::os::windows::fs::OpenOptionsExt;
        OpenOptions::new()
            .read(true)
            .custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?
    };
    validate_file(&file)?;
    Ok(file)
}

fn validate_file(file: &File) -> io::Result<()> {
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::other("state path must be a regular file"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "state file has unsafe ownership or permissions",
            ));
        }
    }
    #[cfg(windows)]
    crate::windows_security::verify_file(file)?;
    Ok(())
}

/// Keep every path component stable against other relay accounts, not just
/// the final directory. A private child of a writable parent can still be
/// renamed/replaced by that parent's writers. Resolve trusted existing aliases
/// once and use the canonical path for registry files and IPC thereafter.
#[cfg(unix)]
pub(super) fn private_directory_tree(path: &Path) -> io::Result<PathBuf> {
    use std::os::unix::fs::DirBuilderExt;

    let mut existing = path.to_path_buf();
    let mut missing = Vec::new();
    loop {
        match fs::symlink_metadata(&existing) {
            Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                missing.push(
                    existing
                        .file_name()
                        .ok_or_else(|| io::Error::other("invalid state directory"))?
                        .to_owned(),
                );
                if !existing.pop() {
                    return Err(io::Error::other("state directory has no existing ancestor"));
                }
                if existing.as_os_str().is_empty() {
                    existing = std::env::current_dir()?;
                }
            }
            Err(error) => return Err(error),
        }
    }
    // The final state directory itself must never be an alias.
    if missing.is_empty() {
        let metadata = fs::symlink_metadata(&existing)?;
        if metadata.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "state directory must not be a symlink",
            ));
        }
    }
    let mut directory = fs::canonicalize(existing)?;
    // A pre-existing final directory is secured below; do not silently chmod
    // any existing parent directories (they can serve unrelated applications).
    let parent = if missing.is_empty() {
        directory.parent().unwrap_or(&directory)
    } else {
        &directory
    };
    trusted_ancestors(parent)?;
    for name in missing.into_iter().rev() {
        directory.push(name);
        match fs::DirBuilder::new().mode(0o700).create(&directory) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        secure_directory(&directory)?;
    }
    secure_directory(&directory)?;
    Ok(directory)
}

#[cfg(unix)]
fn trusted_ancestors(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let uid = unsafe { libc::geteuid() };
    for ancestor in path.ancestors() {
        let metadata = fs::symlink_metadata(ancestor)?;
        #[cfg(target_os = "android")]
        if let Some(ancestor_str) = ancestor.to_str()
            && ssh_proxy_fs::is_android_platform_path(ancestor_str)
        {
            if metadata.is_dir()
                && ssh_proxy_fs::is_trusted_android_parent(
                    ancestor_str,
                    metadata.uid(),
                    metadata.gid(),
                    metadata.mode(),
                    uid,
                )
            {
                continue;
            }
            // Do not fall back to the generic sticky/current-owner exception
            // for an unexpected (especially world-writable) platform layout.
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "state directory has an unsafe Android platform ancestor",
            ));
        }
        // Root-owned sticky directories such as /tmp protect a newly created
        // account-owned entry from replacement by other users.
        let sticky = metadata.mode() & libc::S_ISVTX != 0;
        if !metadata.is_dir()
            || (metadata.uid() != uid && metadata.uid() != 0)
            || (metadata.mode() & 0o022 != 0 && !sticky)
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "state directory has an untrusted writable ancestor",
            ));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn secure_directory(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "state directory must be a private real directory",
        ));
    }
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    if metadata.uid() != unsafe { libc::geteuid() } {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "state directory belongs to another user",
        ));
    }
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}
