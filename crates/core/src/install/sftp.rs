//! SFTP connection lifecycle, safe paths, verified upload, and atomic replacement.

use super::{AgentTarget, agent_error, command_path, relay};
use crate::{
    Config, Context, CoreError, RelayShell, Result,
    transport::{self, SshHandle},
};
use russh_sftp::{
    client::{SftpSession, error::Error as SftpError},
    protocol::{FileAttributes, OpenFlags, StatusCode},
};
use sha2::Digest;
use std::time::Duration;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    time::timeout,
};

pub(crate) struct Upload<R> {
    pub(crate) reader: R,
    pub(crate) size: u64,
    pub(super) digest: [u8; 32],
    pub(super) permissions: Option<u32>,
    pub(super) stage_check: Option<RelayShell>,
}

pub(super) async fn upload_agent(
    sftp: &mut SftpConnection<'_>,
    destination: &str,
    mut asset: Upload<impl AsyncRead + Unpin>,
    replace: bool,
    context: &Context,
) -> Result<()> {
    let suffix = if asset
        .stage_check
        .is_some_and(|shell| shell != RelayShell::Posix)
    {
        ".exe"
    } else {
        ""
    };
    let part = format!("{destination}.part-{}{suffix}", context.task_id);
    let metadata = FileAttributes {
        permissions: asset.permissions,
        ..FileAttributes::empty()
    };
    let mut clean_part = false;
    let upload = async {
        let session = sftp.open().await?;
        clean_part = true;
        let mut remote = session
            .open_with_flags_and_attributes(
                &part,
                OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE,
                metadata.clone(),
            )
            .await
            .map_err(sftp_error)?;
        let copied = tokio::io::copy(&mut asset.reader, &mut remote)
            .await
            .map_err(sftp_error)?;
        remote.shutdown().await.map_err(sftp_error)?;
        if copied != asset.size {
            return Err(CoreError::config(
                "Local agent asset changed during the upload",
            ));
        }
        if !matches_digest_sftp(session, &part, asset.size, &asset.digest).await? {
            return Err(agent_error(
                "AGENT_UPLOAD_HASH",
                "Remote agent upload failed SHA-256 verification",
            ));
        }
        if metadata.permissions.is_some() {
            session
                .set_metadata(&part, metadata)
                .await
                .map_err(sftp_error)?;
        }
        if let Some(shell) = asset.stage_check {
            sftp.close().await;
            let exec_path = command_path(&part, shell);
            let command = format!(
                "{} --version",
                transport::quote_agent_path(&exec_path, shell)?
            );
            let output = relay::capture(sftp.handle, &command, sftp.duration).await?;
            if !output.is_some_and(|output| super::probe::parse_agent_version(&output).is_some()) {
                return Err(agent_error(
                    "AGENT_ASSET_START",
                    "Uploaded agent could not start on the relay host",
                ));
            }
        }
        let session = sftp.open().await?;
        if replace {
            let renamed = session
                .posix_rename(&part, destination)
                .await
                .map_err(|error| {
                    let transport_error = sftp_error(error.clone());
                    if transport_error.retryable {
                        return transport_error;
                    }
                    let message = if asset.permissions.is_none() {
                        format!("Unable to atomically replace relay agent ({error}); stop active Windows relay sessions first")
                    } else {
                        error.to_string()
                    };
                    agent_error("SFTP_ATOMIC_RENAME", message)
                })?;
            if !renamed {
                return Err(agent_error(
                    "SFTP_ATOMIC_RENAME",
                    "Relay SFTP server does not support atomic agent replacement",
                ));
            }
        } else if let Err(error) = session.rename(&part, destination).await {
            // SFTP v3 rename fails if another first install wins the destination.
            if matches_digest_sftp(session, destination, asset.size, &asset.digest).await? {
                return Ok(());
            }
            return Err(sftp_error(error));
        }
        clean_part = false;
        Ok(())
    };
    let result = context
        .cancelled()
        .run_until_cancelled(upload)
        .await
        .ok_or_else(CoreError::cancelled)
        .and_then(|result| result);
    if clean_part {
        let _ = timeout(Duration::from_secs(1), async {
            sftp.open()
                .await?
                .remove_file(&part)
                .await
                .map_err(sftp_error)
        })
        .await;
    }
    result
}

pub(super) struct SftpConnection<'a> {
    handle: &'a SshHandle,
    pub(super) duration: Duration,
    session: Option<SftpSession>,
}

impl<'a> SftpConnection<'a> {
    pub(super) fn new(config: &Config, handle: &'a SshHandle) -> Self {
        Self {
            handle,
            duration: Duration::from_secs(config.connect_timeout_secs),
            session: None,
        }
    }

    pub(super) async fn open(&mut self) -> Result<&SftpSession> {
        if self.session.is_none() {
            self.session = Some(
                timeout(self.duration, async {
                    let mut channel = transport::open_session_channel(self.handle).await?;
                    channel.request_subsystem(true, "sftp").await?;
                    transport::wait_channel_ready(&mut channel, "SFTP_OPEN").await?;
                    let sftp = SftpSession::new(channel.into_stream())
                        .await
                        .map_err(sftp_error)?;
                    sftp.set_timeout(self.duration.as_secs());
                    Ok::<_, CoreError>(sftp)
                })
                .await
                .map_err(|_| transport::connect_timeout("agent_sftp"))??,
            );
        }
        Ok(self.session.as_ref().expect("open SFTP session"))
    }

    pub(super) async fn close(&mut self) {
        if let Some(sftp) = self.session.take() {
            let _ = timeout(Duration::from_secs(1), sftp.close()).await;
        }
    }
}

async fn lstat(sftp: &SftpSession, path: &str) -> Result<Option<FileAttributes>> {
    match sftp.symlink_metadata(path).await {
        Ok(attributes) => Ok(Some(attributes)),
        Err(SftpError::Status(status)) if status.status_code == StatusCode::NoSuchFile => Ok(None),
        Err(error) => Err(sftp_error(error)),
    }
}

pub(super) async fn regular_file(sftp: &SftpSession, path: &str) -> Result<Option<FileAttributes>> {
    let attributes = lstat(sftp, path).await?;
    if attributes
        .as_ref()
        .is_some_and(|attrs| !attrs.file_type().is_file())
    {
        return Err(agent_error(
            "AGENT_PATH_TYPE",
            format!("Relay agent path must be a regular file: {path}"),
        ));
    }
    Ok(attributes)
}

pub(super) async fn check_directory(sftp: &SftpSession, path: &str, posix: bool) -> Result<bool> {
    let Some(attributes) = lstat(sftp, path).await? else {
        return Ok(false);
    };
    check_directory_attributes(&attributes, path, posix)?;
    Ok(true)
}

fn check_directory_attributes(attributes: &FileAttributes, path: &str, posix: bool) -> Result<()> {
    if !attributes.file_type().is_dir()
        || posix && attributes.permissions.is_none_or(|mode| mode & 0o022 != 0)
    {
        return Err(agent_error(
            "AGENT_PATH_TYPE",
            format!(
                "Relay installation directory must be private and not group/world writable: {path}"
            ),
        ));
    }
    Ok(())
}

fn path_error(path: &str) -> CoreError {
    agent_error(
        "AGENT_PATH_TYPE",
        format!("Relay installation path must be protected from changes by other users: {path}"),
    )
}

fn trusted_owner(attributes: &FileAttributes, uid: u32) -> bool {
    attributes
        .uid
        .is_some_and(|owner| owner == uid || owner == 0)
}

pub(crate) fn trusted_ancestor(
    path: &str,
    attributes: &FileAttributes,
    uid: u32,
    android: bool,
) -> bool {
    if !attributes.file_type().is_dir() {
        return false;
    }
    let Some(mode) = attributes.permissions else {
        return false;
    };
    if android
        && let (Some(owner), Some(group)) = (attributes.uid, attributes.gid)
        && ssh_proxy_fs::is_trusted_android_parent(path, owner, group, mode, uid)
    {
        return true;
    }
    // Sticky parents such as /tmp protect existing account-owned children.
    // The managed children themselves are checked without this exception.
    trusted_owner(attributes, uid) && (mode & 0o022 == 0 || mode & 0o1000 != 0)
}

pub(crate) fn ancestors(path: &str) -> Result<Vec<String>> {
    if !path.starts_with('/') || path.len() > 4096 || path.chars().any(char::is_control) {
        return Err(path_error(path));
    }
    let mut paths = vec![String::from("/")];
    for component in path.split('/').filter(|component| !component.is_empty()) {
        if matches!(component, "." | "..") || paths.len() >= 64 {
            return Err(path_error(path));
        }
        let previous = paths.last().expect("root ancestor").trim_end_matches('/');
        paths.push(format!("{previous}/{component}"));
    }
    Ok(paths)
}

pub(crate) async fn check_managed_home(sftp: &SftpSession, relay: &relay::Relay) -> Result<String> {
    if relay.shell != RelayShell::Posix {
        return Ok(relay.home.clone());
    }
    let uid = relay.uid.ok_or_else(|| path_error(&relay.home))?;
    let resolved = sftp
        .canonicalize(relay.home.as_str())
        .await
        .map_err(sftp_error)?;
    let mut paths = ancestors(&relay.home)?;
    paths.extend(ancestors(&resolved)?);
    paths.extend([relay.home.clone(), resolved.clone()]);
    paths.sort_unstable();
    paths.dedup();
    for path in paths {
        let attributes = sftp.metadata(path.as_str()).await.map_err(sftp_error)?;
        // Apply the stricter home rule to the same metadata used for ancestors.
        // The home must not use the sticky-parent exception: an absent managed
        // child could otherwise be planted between checking and exec.
        let trusted = if path == relay.home || path == resolved {
            attributes.file_type().is_dir()
                && trusted_owner(&attributes, uid)
                && attributes.permissions.is_some_and(|mode| mode & 0o022 == 0)
        } else {
            trusted_ancestor(
                &path,
                &attributes,
                uid,
                relay.target == Some(AgentTarget::AndroidArm64),
            )
        };
        if !trusted {
            return Err(path_error(&path));
        }
    }
    // Use this canonical home for every later exec and SFTP operation. Checking
    // a target and then following the original alias would allow its owner to
    // change the target between verification and execution.
    Ok(resolved)
}

pub(crate) async fn check_managed_path(
    sftp: &SftpSession,
    parent: &str,
    directory: &str,
    destination: &str,
    posix: bool,
    uid: Option<u32>,
) -> Result<Option<FileAttributes>> {
    for ancestor in [parent, directory] {
        let Some(attributes) = lstat(sftp, ancestor).await? else {
            return Ok(None);
        };
        check_directory_attributes(&attributes, ancestor, posix)?;
        if posix && !trusted_owner(&attributes, uid.ok_or_else(|| path_error(ancestor))?) {
            return Err(path_error(ancestor));
        }
    }
    let file = regular_file(sftp, destination).await?;
    if posix
        && file.as_ref().is_some_and(|file| {
            file.permissions.is_none_or(|mode| mode & 0o022 != 0)
                || uid.is_none_or(|uid| !trusted_owner(file, uid))
        })
    {
        return Err(agent_error(
            "AGENT_PATH_TYPE",
            format!("Relay agent must not be group/world writable: {destination}"),
        ));
    }
    Ok(file)
}

pub(super) async fn ensure_directory(sftp: &SftpSession, path: &str) -> Result<()> {
    if !check_directory(sftp, path, false).await?
        && let Err(error) = sftp.create_dir(path).await
        && !check_directory(sftp, path, false).await?
    {
        return Err(sftp_error(error));
    }
    Ok(())
}

pub(super) async fn matches_digest_sftp(
    sftp: &SftpSession,
    path: &str,
    size: u64,
    digest: &[u8; 32],
) -> Result<bool> {
    let Some(attributes) = regular_file(sftp, path).await? else {
        return Ok(false);
    };
    if attributes.size.is_some_and(|remote| remote != size) {
        return Ok(false);
    }
    let mut file = sftp.open(path).await.map_err(sftp_error)?;
    let mut limited = (&mut file).take(size.saturating_add(1));
    let (remote_size, remote_digest) = digest_stream(&mut limited).await?;
    file.close().await.map_err(sftp_error)?;
    Ok(remote_size == size && &remote_digest == digest)
}

pub(super) async fn digest_stream(
    source: &mut (impl AsyncRead + Unpin),
) -> Result<(u64, [u8; 32])> {
    let mut hasher = sha2::Sha256::new();
    let mut bytes = vec![0_u8; 64 * 1024];
    let mut total = 0_u64;
    loop {
        let count = source.read(&mut bytes).await.map_err(sftp_error)?;
        if count == 0 {
            break;
        }
        total = total
            .checked_add(count as u64)
            .ok_or_else(|| CoreError::config("Agent asset is too large"))?;
        hasher.update(&bytes[..count]);
    }
    Ok((total, hasher.finalize().into()))
}

pub(crate) fn sftp_error(error: impl std::error::Error + 'static) -> CoreError {
    let source = &error as &(dyn std::error::Error + 'static);
    let retryable = if let Some(error) = source.downcast_ref::<std::io::Error>() {
        CoreError::io("agent_install", std::io::Error::from(error.kind())).retryable
    } else if let Some(error) = source.downcast_ref::<SftpError>() {
        match error {
            SftpError::IO(_) | SftpError::Timeout => true,
            SftpError::Status(status) => matches!(
                status.status_code,
                StatusCode::NoConnection | StatusCode::ConnectionLost
            ),
            // russh-sftp drops its response sender when the transport closes.
            SftpError::UnexpectedBehavior(message) => {
                message.starts_with("SendError:") || message.starts_with("RecvError:")
            }
            _ => false,
        }
    } else {
        false
    };
    CoreError::new(
        "SFTP_ERROR",
        if retryable { "network" } else { "environment" },
        retryable,
        "agent_install",
        error.to_string(),
    )
}
