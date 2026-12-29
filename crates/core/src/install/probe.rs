use super::{
    AgentAsset, LEGACY_AGENT,
    managed::managed_paths,
    relay, resolves_managed_agent,
    sftp::{SftpConnection, check_managed_home, check_managed_path},
};
use crate::{
    Action, AgentCheckResult, Config, Context, CoreError, RelayShell, Result,
    transport::{self, SshHandle},
};
use serde::Deserialize;
use std::time::Duration;

#[derive(Deserialize)]
struct AgentDigestInfo {
    version: String,
    size: u64,
    sha256: String,
}

pub(crate) async fn detect_shell(config: &Config, handle: &SshHandle) -> Result<RelayShell> {
    match relay::Relay::detect(config, handle).await {
        Ok(relay) => Ok(relay.shell),
        Err(error) if error.code == "AGENT_RELAY_PROBE" => Ok(RelayShell::Posix),
        Err(error) => Err(error),
    }
}

pub(crate) async fn query_digest(
    handle: &SshHandle,
    path: &str,
    shell: RelayShell,
    duration: Duration,
) -> Result<Option<(u64, String, String)>> {
    let command = format!("{} digest", transport::quote_agent_path(path, shell)?);
    let Some(output) = relay::capture(handle, &command, duration).await? else {
        return Ok(None);
    };
    Ok(parse_agent_digest(&output))
}

fn valid_agent_version(version: &str) -> bool {
    !version.is_empty()
        && version.len() <= 128
        && !version
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
}

pub(crate) fn parse_agent_digest(output: &str) -> Option<(u64, String, String)> {
    for line in output.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Ok(info) = serde_json::from_str::<AgentDigestInfo>(line)
            && valid_agent_version(&info.version)
            && info.size > 0
            && info.sha256.len() == 64
            && info.sha256.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some((info.size, info.sha256, info.version));
        }
    }
    None
}

async fn query_version(
    handle: &SshHandle,
    path: &str,
    shell: RelayShell,
    duration: Duration,
) -> Result<Option<String>> {
    let command = format!("{} --version", transport::quote_agent_path(path, shell)?);
    let Some(output) = relay::capture(handle, &command, duration).await? else {
        return Ok(None);
    };
    Ok(parse_agent_version(&output))
}

pub(crate) fn parse_agent_version(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        // New agents tag human-readable version output; manually managed older
        // agents may still print the untagged form.
        let line = line.trim();
        let line = line.strip_prefix("[I] ").unwrap_or(line);
        let version = line.strip_prefix("ssh-proxy-agent ")?.trim();
        valid_agent_version(version).then(|| version.to_owned())
    })
}

async fn query_agent_status(
    handle: &SshHandle,
    path: &str,
    shell: RelayShell,
    duration: Duration,
    managed: bool,
    embedded: Option<&AgentAsset>,
) -> Result<AgentCheckResult> {
    let digest = query_digest(handle, path, shell, duration).await?;
    let (version, sha256, up_to_date) = match digest {
        Some((size, sha256, version)) => {
            let up_to_date = embedded.map(|asset| {
                size == asset.size && sha256.eq_ignore_ascii_case(&hex::encode(asset.sha256))
            });
            (Some(version), Some(sha256), up_to_date)
        }
        None => {
            let version = query_version(handle, path, shell, duration).await?;
            let up_to_date = if version.is_none() && managed {
                Some(false)
            } else {
                None
            };
            (version, None, up_to_date)
        }
    };
    Ok(AgentCheckResult {
        installed: version.is_some(),
        managed,
        path: path.to_owned(),
        version,
        sha256,
        up_to_date,
    })
}

pub(crate) async fn check_agent_status(
    config: &Config,
    context: &Context,
    handle: &SshHandle,
) -> Result<AgentCheckResult> {
    let duration = Duration::from_secs(config.connect_timeout_secs);
    if !resolves_managed_agent(config, &Action::AgentCheck) {
        let detected_shell = detect_shell(config, handle).await?;
        return query_agent_status(
            handle,
            &config.agent_path,
            detected_shell,
            duration,
            false,
            None,
        )
        .await;
    }

    let cancel = context.cancelled();
    let detected = cancel
        .run_until_cancelled(relay::Relay::detect(config, handle))
        .await
        .ok_or_else(CoreError::cancelled)?;
    let relay = match detected {
        Ok(relay) => relay,
        Err(error) if error.code == "AGENT_RELAY_PROBE" => {
            return query_agent_status(
                handle,
                LEGACY_AGENT,
                RelayShell::Posix,
                duration,
                false,
                None,
            )
            .await;
        }
        Err(error) => return Err(error),
    };

    let mut sftp = SftpConnection::new(config, handle);
    let path_check = async {
        let home = check_managed_home(sftp.open().await?, &relay).await?;
        let resolved = relay::Relay {
            home,
            ..relay.clone()
        };
        let (exec_path, parent, directory, destination) = managed_paths(&resolved)?;
        check_managed_path(
            sftp.open().await?,
            &parent,
            &directory,
            &destination,
            relay.shell == RelayShell::Posix,
            relay.uid,
        )
        .await?;
        Ok::<_, CoreError>(exec_path)
    }
    .await;
    sftp.close().await;
    let exec_path = path_check?;
    let embedded = relay.target.and_then(|target| {
        config
            .agent_assets
            .iter()
            .find(|asset| asset.target == target)
    });
    let managed =
        query_agent_status(handle, &exec_path, relay.shell, duration, true, embedded).await?;
    if managed.installed {
        return Ok(managed);
    }
    if relay.legacy {
        let legacy =
            query_agent_status(handle, LEGACY_AGENT, relay.shell, duration, false, None).await?;
        if legacy.installed {
            return Ok(legacy);
        }
    }
    Ok(managed)
}
