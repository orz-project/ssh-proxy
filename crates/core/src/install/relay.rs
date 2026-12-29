//! Relay platform and home detection over an authenticated SSH exec channel.

use super::AgentTarget;
use crate::{
    Config, CoreError, RelayShell, Result,
    transport::{self, SshHandle},
};
use russh::ChannelMsg;
use std::time::Duration;
use tokio::time::timeout;

pub(crate) const MARKER: &str = "SSH_PROXY_RELAY";
const POSIX_PROBE: &str = r#"
printf '%s\n' SSH_PROXY_RELAY
if [ -x /system/bin/getprop ] && [ -x /system/bin/linker64 ]; then printf '%s\n' Android; else uname -s; fi
uname -m
printf '%s\n' "$HOME"
if command -v ssh-proxy-agent >/dev/null 2>&1; then printf '%s\n' yes; else printf '%s\n' no; fi
id -u
"#;
const WINDOWS_PROBE: &str = concat!(
    "powershell.exe -NoLogo -NoProfile -NonInteractive -Command \"",
    "[Console]::OutputEncoding=[Text.Encoding]::UTF8; ",
    "[Console]::WriteLine('SSH_PROXY_RELAY'); [Console]::WriteLine('Windows'); ",
    "if ([Environment]::GetEnvironmentVariable('PROCESSOR_ARCHITEW6432')) { ",
    "[Console]::WriteLine([Environment]::GetEnvironmentVariable('PROCESSOR_ARCHITEW6432')) ",
    "} else { [Console]::WriteLine([Environment]::GetEnvironmentVariable('PROCESSOR_ARCHITECTURE')) }; ",
    "[Console]::WriteLine([Environment]::GetFolderPath('UserProfile')); ",
    "[Console]::WriteLine([bool](Get-Command ssh-proxy-agent.exe -CommandType Application -ErrorAction SilentlyContinue))\"",
);

#[derive(Clone)]
pub(crate) struct Relay {
    pub target: Option<AgentTarget>,
    pub shell: RelayShell,
    pub home: String,
    pub legacy: bool,
    pub uid: Option<u32>,
}

impl Relay {
    pub(super) async fn detect(config: &Config, handle: &SshHandle) -> Result<Self> {
        let duration = Duration::from_secs(config.connect_timeout_secs);
        let output = capture(handle, POSIX_PROBE, duration).await?;
        if let Some(relay) = output.and_then(|output| Self::parse(&output, RelayShell::Posix)) {
            return Ok(relay);
        }
        let output = capture(handle, WINDOWS_PROBE, duration).await?;
        let output = output.ok_or_else(detection_error)?;
        // Windows OpenSSH defaults to cmd; it can also run PowerShell as its login shell.
        let shell_output = capture(handle, "echo $env:OS", duration).await?;
        let shell = if shell_output
            .is_some_and(|shell| shell.lines().any(|line| line.trim() == "Windows_NT"))
        {
            RelayShell::PowerShell
        } else {
            RelayShell::Cmd
        };
        Self::parse(&output, shell).ok_or_else(detection_error)
    }

    pub(crate) fn parse(output: &str, shell: RelayShell) -> Option<Self> {
        let mut lines = output.lines();
        lines.find(|line| *line == MARKER)?;
        let os = lines.next()?;
        let arch = lines.next()?;
        let home = lines.next()?.to_owned();
        let legacy = match lines.next()? {
            "yes" | "True" => true,
            "no" | "False" => false,
            _ => return None,
        };
        let uid = if shell == RelayShell::Posix {
            Some(lines.next()?.parse().ok()?)
        } else {
            None
        };
        let target = match (os, arch) {
            ("Linux", "x86_64") => Some(AgentTarget::LinuxX64),
            ("Windows", "AMD64") => Some(AgentTarget::WindowsX64),
            ("Android", "aarch64" | "arm64") => Some(AgentTarget::AndroidArm64),
            _ => None,
        };
        Some(Self {
            target,
            shell,
            home,
            legacy,
            uid,
        })
    }
}

pub(super) async fn capture(
    handle: &SshHandle,
    command: &str,
    duration: Duration,
) -> Result<Option<String>> {
    timeout(duration, async {
        let mut channel = transport::open_session_channel(handle).await?;
        channel.exec(true, command).await?;
        match transport::wait_channel_ready(&mut channel, "AGENT_RELAY_PROBE").await {
            Ok(()) => {}
            Err(error) if error.code == "AGENT_RELAY_PROBE" => return Ok(None),
            Err(error) => return Err(error),
        }
        channel.eof().await?;
        let mut bytes = Vec::new();
        let mut success = true;
        while let Some(message) = channel.wait().await {
            match message {
                ChannelMsg::Data { data } => {
                    if bytes.len() + data.len() > 8 * 1024 {
                        let _ = channel.close().await;
                        return Err(detection_error());
                    }
                    bytes.extend_from_slice(&data);
                }
                ChannelMsg::ExitStatus { exit_status } => success = exit_status == 0,
                ChannelMsg::Close => break,
                _ => {}
            }
        }
        if handle.is_closed() {
            return Err(russh::Error::Disconnect.into());
        }
        Ok(if success {
            String::from_utf8(bytes).ok()
        } else {
            None
        })
    })
    .await
    .map_err(|_| transport::connect_timeout("agent_relay_probe"))?
}

fn detection_error() -> CoreError {
    CoreError::new(
        "AGENT_RELAY_PROBE",
        "environment",
        false,
        "agent_install",
        "Unable to detect relay platform and home directory; specify --agent-path to use an installed agent",
    )
}
