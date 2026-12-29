use super::{
    AgentAsset, LEGACY_AGENT, ManagedAgentOutcome, agent_error, missing_agent,
    probe::query_digest,
    relay::{self, Relay},
    sftp::{
        SftpConnection, Upload, check_directory, check_managed_home, check_managed_path,
        ensure_directory, matches_digest_sftp, regular_file, upload_agent,
    },
};
use crate::{
    Action, AuthPrompt, AuthResponse, Config, Context, CoreError, RelayShell, Result, State,
    transport::{self, SshHandle},
};
use lzma_rust2::XzReader;
use sha2::Digest;
use std::io::{Cursor, Read};

pub(crate) async fn managed_agent(
    config: &Config,
    action: &Action,
    context: &Context,
    handle: &SshHandle,
) -> Result<ManagedAgentOutcome> {
    let cancel = context.cancelled();
    let explicit = matches!(action, Action::AgentInstallEmbedded);
    let detected = cancel
        .run_until_cancelled(Relay::detect(config, handle))
        .await
        .ok_or_else(CoreError::cancelled)?;
    let relay = match detected {
        Ok(relay) => relay,
        Err(error) if error.code == "AGENT_RELAY_PROBE" && !explicit => {
            return Ok(ManagedAgentOutcome {
                path: LEGACY_AGENT.into(),
                shell: RelayShell::Posix,
                changed: None,
                sha256: None,
            });
        }
        Err(error) => return Err(error),
    };
    let result = prepare_managed_agent(config, action, context, handle, &relay).await;
    match result {
        Ok(outcome) => Ok(outcome),
        Err(error)
            if relay.legacy
                && !explicit
                && matches!(
                    error.code.as_str(),
                    "AGENT_MISSING" | "AGENT_TARGET_UNSUPPORTED" | "SFTP_OPEN"
                ) =>
        {
            Ok(ManagedAgentOutcome {
                path: LEGACY_AGENT.into(),
                shell: relay.shell,
                changed: None,
                sha256: None,
            })
        }
        Err(error) => Err(error),
    }
}

async fn prepare_managed_agent(
    config: &Config,
    action: &Action,
    context: &Context,
    handle: &SshHandle,
    relay: &Relay,
) -> Result<ManagedAgentOutcome> {
    let target = relay.target.ok_or_else(|| {
        agent_error(
            "AGENT_TARGET_UNSUPPORTED",
            "Embedded relay agent does not support this relay platform; install a matching binary manually",
        )
    })?;
    let cancel = context.cancelled();
    let mut sftp = SftpConnection::new(config, handle);
    let duration = sftp.duration;
    let result = async {
        let embedded = config
            .agent_assets
            .iter()
            .find(|asset| asset.target == target)
            .ok_or_else(|| {
                agent_error(
                    "AGENT_ASSET_MISSING",
                    "This client build has no embedded relay agent for the relay platform",
                )
            })?;
        let home = cancel
            .run_until_cancelled(async { check_managed_home(sftp.open().await?, relay).await })
            .await
            .ok_or_else(CoreError::cancelled)??;
        let relay = Relay {
            home,
            ..relay.clone()
        };
        let (exec_path, parent, directory, destination) = managed_paths(&relay)?;
        let explicit = matches!(action, Action::AgentInstallEmbedded);
        let writer = explicit || matches!(action, Action::Publish { .. });
        let posix = relay.shell == RelayShell::Posix;

        // Validate the managed path before executing it, including on a digest match.
        let existing = cancel
            .run_until_cancelled(async {
                let session = sftp.open().await?;
                check_managed_path(session, &parent, &directory, &destination, posix, relay.uid)
                    .await
            })
            .await
            .ok_or_else(CoreError::cancelled)??
            .is_some();
        sftp.close().await;
        if existing
            && let Some((size, sha256, _)) = cancel
                .run_until_cancelled(query_digest(handle, &exec_path, relay.shell, duration))
                .await
                .ok_or_else(CoreError::cancelled)??
            && size == embedded.size
            && sha256.eq_ignore_ascii_case(&hex::encode(embedded.sha256))
        {
            return Ok(ManagedAgentOutcome {
                path: exec_path,
                shell: relay.shell,
                changed: None,
                sha256: Some(sha256),
            });
        }

        let asset = cancel
            .run_until_cancelled(async {
                let mut directories_exist = true;
                let session = sftp.open().await?;
                for ancestor in [&parent, &directory] {
                    directories_exist &= check_directory(session, ancestor, posix).await?;
                }
                let existing = regular_file(session, &destination).await?.is_some();
                if !existing && relay.legacy && !explicit {
                    return Err(missing_agent(&exec_path));
                }
                if !writer {
                    return if existing {
                        Ok(None)
                    } else {
                        Err(missing_agent(&exec_path))
                    };
                }
                if !existing && !explicit && !config.agent_install_approved {
                    confirm_install(config, context, &exec_path).await?;
                }
                if !directories_exist {
                    if posix {
                        sftp.close().await;
                        let path = transport::quote_agent_path(&directory, relay.shell)?;
                        let command = format!("umask 077; mkdir -p -m 700 {path}");
                        if relay::capture(handle, &command, duration).await?.is_none() {
                            return Err(agent_error(
                                "AGENT_PATH_TYPE",
                                format!(
                                    "Unable to create relay installation directory {directory}"
                                ),
                            ));
                        }
                    } else {
                        for ancestor in [&parent, &directory] {
                            ensure_directory(sftp.open().await?, ancestor).await?;
                        }
                    }
                }
                // Check after the prompt too, since another publisher may have installed the file.
                let session = sftp.open().await?;
                check_managed_home(session, &relay).await?;
                for ancestor in [&parent, &directory] {
                    if !check_directory(session, ancestor, posix).await? {
                        return Err(agent_error(
                            "AGENT_PATH_TYPE",
                            format!("Relay installation directory missing: {ancestor}"),
                        ));
                    }
                }
                let file = check_managed_path(
                    session,
                    &parent,
                    &directory,
                    &destination,
                    posix,
                    relay.uid,
                )
                .await?;
                if file.is_some()
                    && matches_digest_sftp(session, &destination, embedded.size, &embedded.sha256)
                        .await?
                {
                    return Ok(None);
                }
                Ok(Some((
                    Upload {
                        reader: Cursor::new(unpack_agent(embedded)?),
                        size: embedded.size,
                        digest: embedded.sha256,
                        permissions: posix.then_some(0o700),
                        stage_check: Some(relay.shell),
                    },
                    file.is_some(),
                )))
            })
            .await
            .ok_or_else(CoreError::cancelled)??;
        let changed = if let Some((asset, replace)) = asset {
            let message = if replace {
                "Updating relay agent"
            } else {
                "Installing relay agent"
            };
            context.state(State::AgentNegotiating, message).await;
            upload_agent(&mut sftp, &destination, asset, replace, context).await?;
            Some(replace)
        } else {
            None
        };
        Ok(ManagedAgentOutcome {
            path: exec_path,
            shell: relay.shell,
            changed,
            sha256: Some(hex::encode(embedded.sha256)),
        })
    }
    .await;
    sftp.close().await;
    result
}

pub(crate) fn unpack_agent(asset: &AgentAsset) -> Result<Vec<u8>> {
    let invalid = || {
        agent_error(
            "AGENT_HASH",
            "Embedded agent decompression or SHA-256 verification failed",
        )
    };
    let limit = asset.size.checked_add(1).ok_or_else(invalid)?;
    // Preset 6 uses an 8 MiB dictionary; reject excessive decoder allocation.
    let mut decoder = XzReader::new_mem_limit(asset.xz, false, 32 * 1024);
    let mut bytes = Vec::new();
    (&mut decoder)
        .take(limit)
        .read_to_end(&mut bytes)
        .map_err(|_| invalid())?;
    if bytes.is_empty()
        || bytes.len() as u64 != asset.size
        || !decoder.into_inner().is_empty()
        || sha2::Sha256::digest(&bytes)[..] != asset.sha256
    {
        return Err(invalid());
    }
    Ok(bytes)
}

pub(crate) fn managed_paths(relay: &Relay) -> Result<(String, String, String, String)> {
    let (base, name) = if relay.shell == RelayShell::Posix && relay.home.starts_with('/') {
        (relay.home.trim_end_matches('/').to_owned(), LEGACY_AGENT)
    } else if relay.shell != RelayShell::Posix
        && matches!(relay.home.as_bytes(), [drive, b':', b'\\' | b'/', ..] if drive.is_ascii_alphabetic())
    {
        (
            format!("/{}", relay.home.replace('\\', "/").trim_end_matches('/')),
            "ssh-proxy-agent.exe",
        )
    } else {
        return Err(agent_error(
            "AGENT_PATH_TYPE",
            "Relay login user does not have an absolute home directory",
        ));
    };
    let parent = format!("{base}/.ssh-proxy");
    let directory = format!("{parent}/bin");
    let destination = format!("{directory}/{name}");
    let exec_path = command_path(&destination, relay.shell);
    transport::agent_command(&exec_path, relay.shell)?;
    Ok((exec_path, parent, directory, destination))
}

pub(super) fn command_path(sftp_path: &str, shell: RelayShell) -> String {
    if shell == RelayShell::Posix {
        sftp_path.to_owned()
    } else {
        sftp_path.trim_start_matches('/').replace('/', "\\")
    }
}

async fn confirm_install(config: &Config, context: &Context, path: &str) -> Result<()> {
    let relay = &config.relay;
    let address = if relay.host.contains(':') {
        format!("[{}]:{}", relay.host, relay.port)
    } else {
        format!("{}:{}", relay.host, relay.port)
    };
    let response = context
        .ask(AuthPrompt::AgentInstall {
            host: format!("{}@{address}", relay.user),
            path: path.to_owned(),
        })
        .await;
    match response {
        Ok(AuthResponse::Install) => Ok(()),
        Err(error) if error.code == "CANCELLED" => Err(error),
        Err(error) if error.code == "AUTH_TIMEOUT" => Err(agent_error(
            "AGENT_INSTALL_DECLINED",
            "Timed out waiting for relay agent install confirmation",
        )),
        _ => Err(agent_error(
            "AGENT_INSTALL_DECLINED",
            "Relay agent installation was not confirmed",
        )),
    }
}
