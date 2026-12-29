use super::{
    LocalAllocation,
    acl::{trusted_ancestors, verify_handle_security, verify_owner},
    attributes, current_sid, private_descriptor, process_sid, wide,
};
use std::{
    fs::File,
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::{Path, PathBuf},
    ptr::null_mut,
};
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE},
    Security::{
        Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT},
        DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
        SECURITY_ATTRIBUTES, SetFileSecurityW,
    },
    Storage::FileSystem::{
        CREATE_NEW, CreateDirectoryW, CreateFileW, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_CREATION_DISPOSITION, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
        MoveFileExW, OPEN_ALWAYS,
    },
    System::{
        Pipes::{GetNamedPipeClientProcessId, GetNamedPipeServerProcessId},
        Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    },
};

pub fn create_pipe(name: &str, first: bool) -> io::Result<NamedPipeServer> {
    let descriptor = private_descriptor(false)?;
    let mut security = attributes(&descriptor);
    let mut options = ServerOptions::new();
    options
        .first_pipe_instance(first)
        .reject_remote_clients(true)
        .max_instances(17);
    // CreateNamedPipe copies the supplied descriptor before returning.
    unsafe {
        options.create_with_security_attributes_raw(
            name,
            (&mut security as *mut SECURITY_ATTRIBUTES).cast(),
        )
    }
}

pub fn verify_pipe_peer<P: AsRawHandle>(pipe: &P, server_side: bool) -> io::Result<()> {
    let handle = pipe.as_raw_handle();
    let mut process_id = 0;
    let result = unsafe {
        if server_side {
            GetNamedPipeClientProcessId(handle, &mut process_id)
        } else {
            GetNamedPipeServerProcessId(handle, &mut process_id)
        }
    };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process_id) };
    if process.is_null() {
        return Err(io::Error::last_os_error());
    }
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    let expected = current_sid()?;
    if process_sid(process.as_raw_handle())? != expected {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "pipe peer SID differs from relay account",
        ));
    }
    if !server_side {
        verify_handle_security(handle, &expected)?;
    }
    Ok(())
}

/// Resolve trusted parent aliases and create every missing component privately.
/// Securing only the final directory leaves it replaceable by parent writers.
pub fn private_directory_tree(path: &Path) -> io::Result<PathBuf> {
    use std::os::windows::fs::MetadataExt;

    let mut existing = path.to_path_buf();
    let mut missing = Vec::new();
    loop {
        match std::fs::symlink_metadata(&existing) {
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
    if missing.is_empty()
        && std::fs::symlink_metadata(&existing)?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT
            != 0
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "relay state directory must not be a reparse point",
        ));
    }
    let mut directory = std::fs::canonicalize(existing)?;
    let parent = if missing.is_empty() {
        directory.parent().unwrap_or(&directory)
    } else {
        &directory
    };
    trusted_ancestors(parent)?;
    for name in missing.into_iter().rev() {
        directory.push(name);
        private_directory(&directory)?;
    }
    private_directory(&directory)?;
    Ok(directory)
}

pub fn private_directory(path: &Path) -> io::Result<()> {
    use std::os::windows::fs::MetadataExt;

    let descriptor = private_descriptor(true)?;
    let security = attributes(&descriptor);
    let name = wide(path.as_os_str());
    if unsafe { CreateDirectoryW(name.as_ptr(), &security) } == 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_ALREADY_EXISTS as i32) {
            return Err(error);
        }
    }
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "relay state must be a private real directory",
        ));
    }
    let mut owner = null_mut();
    let mut provided = null_mut();
    let result = unsafe {
        GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut provided,
        )
    };
    let _provided = LocalAllocation(provided);
    verify_owner(result, owner, &current_sid()?)?;
    if unsafe {
        SetFileSecurityW(
            name.as_ptr(),
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            descriptor.0,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn create_private_file(path: &Path) -> io::Result<File> {
    open_private_file(path, GENERIC_WRITE, CREATE_NEW)
}

pub fn open_lock_file(path: &Path) -> io::Result<File> {
    open_private_file(path, GENERIC_READ | GENERIC_WRITE, OPEN_ALWAYS)
}

fn open_private_file(
    path: &Path,
    access: u32,
    disposition: FILE_CREATION_DISPOSITION,
) -> io::Result<File> {
    // The parent DACL is inheritable, but the owner is not. An elevated
    // token can default to Administrators rather than the relay user's SID.
    // OPEN_ALWAYS ignores the descriptor for an existing lock; the caller
    // still checks the actual owner and DACL on the returned handle.
    let descriptor = private_descriptor(false)?;
    let security = attributes(&descriptor);
    let name = wide(path.as_os_str());
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            &security,
            disposition,
            FILE_FLAG_OPEN_REPARSE_POINT,
            null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: CreateFileW returned a new handle owned exclusively by this File.
    Ok(unsafe { File::from_raw_handle(handle) })
}

pub fn verify_file(file: &File) -> io::Result<()> {
    use std::os::windows::fs::MetadataExt;
    if file.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "relay state file is a reparse point",
        ));
    }
    verify_handle_security(file.as_raw_handle(), &current_sid()?)
}

pub fn replace_file(source: &Path, destination: &Path) -> io::Result<()> {
    let source = wide(source.as_os_str());
    let destination = wide(destination.as_os_str());
    if unsafe {
        MoveFileExW(
            source.as_ptr(),
            destination.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
