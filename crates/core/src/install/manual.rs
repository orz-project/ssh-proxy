use super::sftp::{SftpConnection, Upload, digest_stream, upload_agent};
use crate::{
    AgentInstallResult, Config, Context, CoreError, RelayShell, Result, transport::SshHandle,
};
use std::path::Path;
use tokio::io::AsyncSeekExt;

pub(crate) async fn install_agent(
    config: &Config,
    local_path: &Path,
    expected_sha256: Option<&str>,
    shell: RelayShell,
    context: &Context,
    handle: &SshHandle,
) -> Result<AgentInstallResult> {
    let destination = &config.agent_path;
    if shell == RelayShell::Posix && !destination.contains('/') {
        return Err(CoreError::config(
            "Agent installation requires a remote path. Use ./ssh-proxy-agent for the relay home directory.",
        ));
    }
    let asset = context
        .cancelled()
        .run_until_cancelled(prepare_local_agent(local_path, expected_sha256, shell))
        .await
        .ok_or_else(CoreError::cancelled)??;
    let sha256_hex = hex::encode(asset.digest);
    let mut sftp = SftpConnection::new(config, handle);
    let replaced = upload_agent(&mut sftp, destination, asset, true, context).await;
    sftp.close().await;
    replaced?;
    Ok(AgentInstallResult {
        installed: true,
        updated: true,
        path: destination.clone(),
        version: None,
        sha256: Some(sha256_hex),
    })
}

pub(crate) async fn prepare_local_agent(
    local_path: &Path,
    expected_sha256: Option<&str>,
    shell: RelayShell,
) -> Result<Upload<tokio::fs::File>> {
    let mut options = tokio::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NONBLOCK);
    let mut file = options
        .open(local_path)
        .await
        .map_err(|error| CoreError::io("agent_install", error))?;
    let metadata = file
        .metadata()
        .await
        .map_err(|error| CoreError::io("agent_install", error))?;
    if !metadata.is_file() {
        return Err(CoreError::config(
            "Local agent asset must be a regular file",
        ));
    }
    let (size, digest) = digest_stream(&mut file).await?;
    if size == 0 {
        return Err(CoreError::config("Local agent file is empty"));
    }
    if expected_sha256.is_some_and(|expected| !hex::encode(digest).eq_ignore_ascii_case(expected)) {
        return Err(CoreError::new(
            "AGENT_HASH",
            "configuration",
            false,
            "agent_install",
            "Local agent asset hash does not match the manifest",
        ));
    }
    file.rewind()
        .await
        .map_err(|error| CoreError::io("agent_install", error))?;
    Ok(Upload {
        reader: file,
        size,
        digest,
        permissions: (shell == RelayShell::Posix).then_some(0o700),
        stage_check: Some(shell),
    })
}
