use super::{SshHandle, auth_error};
use crate::{AuthPrompt, AuthResponse, Context, CoreError, Result};
use russh::keys;
use std::{io, path::Path};
use zeroize::{Zeroize, Zeroizing};

pub(super) const DEFAULT_IDENTITY_FILES: &[&str] = &["id_ed25519", "id_ecdsa", "id_rsa"];

pub(super) fn key_error() -> CoreError {
    CoreError::new(
        "KEY_LOAD",
        "authentication",
        false,
        "authenticate",
        "Unable to load the configured private key",
    )
}

pub(crate) async fn load_identity(
    path: &Path,
    required: bool,
    context: &Context,
) -> Result<Option<keys::PrivateKey>> {
    let result = async {
        let Some(bytes) = read_private_key_optional(path, required).await? else {
            return Ok(None);
        };
        decode_private_key(&bytes, "Private-key passphrase", context)
            .await
            .map(Some)
    }
    .await;
    match result {
        Err(error)
            if !required
                && matches!(
                    error.code.as_str(),
                    "KEY_LOAD" | "KEY_PERMISSIONS" | "KEY_DECRYPTION"
                ) =>
        {
            Ok(None)
        }
        result => result,
    }
}

async fn read_private_key_optional(
    path: &Path,
    required: bool,
) -> Result<Option<Zeroizing<Vec<u8>>>> {
    use tokio::io::AsyncReadExt;

    #[cfg(unix)]
    let resolved = {
        let path = path.to_path_buf();
        tokio::task::spawn_blocking(move || super::super::host_key::resolve_trusted_path(&path))
            .await
            .map_err(|_| key_error())?
            .map_err(|_| key_permissions())?
    };
    #[cfg(unix)]
    let Some(path) = resolved.as_deref() else {
        return if required { Err(key_error()) } else { Ok(None) };
    };
    let mut options = tokio::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NONBLOCK);
    let file = match options.open(path).await {
        Ok(file) => file,
        Err(error) if !required && error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(key_error()),
    };
    let metadata = file.metadata().await.map_err(|_| key_error())?;
    if !metadata.is_file() || metadata.len() > 1024 * 1024 {
        return Err(key_error());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.mode() & 0o077 != 0
            || (metadata.uid() != unsafe { libc::geteuid() } && metadata.uid() != 0)
        {
            return Err(key_permissions());
        }
    }
    let mut bytes = Zeroizing::new(Vec::new());
    file.take(1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| key_error())?;
    if bytes.len() > 1024 * 1024 {
        return Err(key_error());
    }
    Ok(Some(bytes))
}

#[cfg(unix)]
fn key_permissions() -> CoreError {
    CoreError::new(
        "KEY_PERMISSIONS",
        "authentication",
        false,
        "authenticate",
        "Private-key file must be private and protected from changes by other users",
    )
}

#[cfg(all(test, unix))]
pub(crate) async fn read_private_key(path: &Path) -> Result<Zeroizing<Vec<u8>>> {
    read_private_key_optional(path, true)
        .await?
        .ok_or_else(key_error)
}

pub(super) async fn passphrase(prompt: &str, context: &Context) -> Result<Zeroizing<String>> {
    let AuthResponse::Answers(mut answers) = context
        .ask(AuthPrompt::Secret {
            label: prompt.into(),
        })
        .await?
    else {
        return Err(CoreError::cancelled());
    };
    let passphrase = answers.pop().ok_or_else(auth_error)?;
    answers.zeroize();
    Ok(Zeroizing::new(passphrase))
}

pub(super) async fn decode_private_key(
    source: &[u8],
    prompt: &str,
    context: &Context,
) -> Result<keys::PrivateKey> {
    if source.len() > 1024 * 1024 {
        return Err(key_error());
    }
    let text = std::str::from_utf8(source).map_err(|_| key_error())?;
    match keys::decode_secret_key(text, None) {
        Ok(key) => Ok(key),
        Err(keys::Error::KeyIsEncrypted) => {
            let passphrase = passphrase(prompt, context).await?;
            keys::decode_secret_key(text, Some(&passphrase)).map_err(|_| {
                CoreError::new(
                    "KEY_DECRYPTION",
                    "authentication",
                    false,
                    "authenticate",
                    "Unable to unlock the configured private key",
                )
            })
        }
        Err(_) => Err(key_error()),
    }
}

pub(super) async fn signature_hash(
    handle: &SshHandle,
    algorithm: &keys::Algorithm,
) -> Result<Option<keys::HashAlg>> {
    if !matches!(algorithm, keys::Algorithm::Rsa { .. }) {
        return Ok(None);
    }
    match handle.best_supported_rsa_hash().await? {
        Some(Some(hash)) => Ok(Some(hash)),
        None => Ok(Some(keys::HashAlg::Sha256)),
        Some(None) => Err(CoreError::new(
            "RSA_SHA2_REQUIRED",
            "authentication",
            false,
            "authenticate",
            "Relay did not advertise modern RSA signatures",
        )),
    }
}
