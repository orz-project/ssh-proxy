use crate::{CoreError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RelayShell {
    Posix,
    PowerShell,
    Cmd,
}

pub(crate) fn validate_agent_path(path: &str) -> Result<()> {
    if path.is_empty() || path.len() > 4096 || path.chars().any(char::is_control) {
        return Err(CoreError::config(
            "Agent path must be a valid executable path",
        ));
    }
    Ok(())
}

/// Shell quoting for one executable path. The path is never combined with user-supplied shell fragments.
pub(crate) fn agent_command(path: &str, shell: RelayShell) -> Result<String> {
    Ok(format!("{} stdio", quote_agent_path(path, shell)?))
}

pub(crate) fn quote_agent_path(path: &str, shell: RelayShell) -> Result<String> {
    validate_agent_path(path)?;
    Ok(match shell {
        RelayShell::Posix => format!("'{}'", path.replace('\'', "'\\''")),
        RelayShell::PowerShell => format!("& '{}'", path.replace('\'', "''")),
        RelayShell::Cmd => {
            if path.contains(['"', '%', '!']) {
                return Err(CoreError::config(
                    "Agent path contains a character that cannot be quoted in cmd.exe",
                ));
            }
            format!("\"{path}\"")
        }
    })
}
