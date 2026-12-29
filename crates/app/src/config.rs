use crate::{
    diagnostic::{LocalizedError, LocalizedText},
    logging::LogLevel,
    presentation::Language,
};
use serde::{Deserialize, Serialize};
use ssh_proxy_core::{Retry, RetryDelay};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::net::Ipv6Addr;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const MAX_CONFIG_BYTES: usize = 1024 * 1024;
pub const DEFAULT_WEB_HOST: &str = "127.0.0.1";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppConfig {
    pub log_level: LogLevel,
    pub known_hosts: Option<PathBuf>,
    pub identity: Option<PathBuf>,
    pub retry: Retry,
    pub retry_delay: RetryDelay,
    pub web_port: u16,
    pub host: String,
    #[serde(rename = "unsafe")]
    pub unsafe_mode: bool,
    pub disable_auth: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            log_level: LogLevel::default(),
            known_hosts: None,
            identity: None,
            retry: Retry::default(),
            retry_delay: RetryDelay::default(),
            web_port: 8787,
            host: DEFAULT_WEB_HOST.into(),
            unsafe_mode: false,
            disable_auth: false,
        }
    }
}

pub fn default_path() -> PathBuf {
    ssh_proxy_core::paths::default_config_path()
}

pub fn load(path: &Path) -> io::Result<AppConfig> {
    ssh_proxy_core::check_config_path(path)?;
    let file = match open_config(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(AppConfig::default()),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take(MAX_CONFIG_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    parse(&bytes)
}

pub fn parse(bytes: &[u8]) -> io::Result<AppConfig> {
    if bytes.len() > MAX_CONFIG_BYTES {
        return Err(LocalizedError::into_io(
            io::ErrorKind::InvalidData,
            LocalizedText::key("app.diagnostic.config.too_large"),
        ));
    }
    if !bytes.trim_ascii_start().starts_with(b"{") {
        return Err(LocalizedError::into_io(
            io::ErrorKind::InvalidData,
            LocalizedText::key("app.diagnostic.config.json_object"),
        ));
    }
    ssh_proxy_protocol::strict_json(bytes).map_err(io::Error::other)?;
    let config: AppConfig = serde_json::from_slice(bytes).map_err(localize_serde_error)?;
    config.validate_web_options()?;
    Ok(config)
}

fn localize_serde_error(error: serde_json::Error) -> io::Error {
    let raw = error.to_string();
    // Serde appends a stable line/column suffix to LogLevel validation errors.
    if let Some((diagnostic, location)) = raw.rsplit_once(" at line ")
        && let Some((line, column)) = location.split_once(" column ")
        && line.parse::<u64>().is_ok()
        && column.parse::<u64>().is_ok()
        && diagnostic == Language::Chinese.text("app.diagnostic.log_level")
    {
        return LocalizedError::into_io(
            io::ErrorKind::Other,
            LocalizedText::key("app.diagnostic.log_level")
                .with_suffix(&format!(" at line {location}")),
        );
    }
    io::Error::other(error)
}

fn companion_path(path: &Path, suffix: &str) -> PathBuf {
    if path.extension().and_then(|ext| ext.to_str()) == Some("json") {
        path.with_extension(format!("json.{suffix}"))
    } else {
        let mut raw = path.as_os_str().to_os_string();
        raw.push(".");
        raw.push(suffix);
        PathBuf::from(raw)
    }
}

pub(crate) fn lock_path(path: &Path) -> PathBuf {
    companion_path(path, "lock")
}

pub(crate) fn backup_path(path: &Path) -> PathBuf {
    companion_path(path, "bak")
}

fn reject_symlink_or_special_destination(path: &Path, label_key: &str) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err(LocalizedError::into_io(
                    io::ErrorKind::PermissionDenied,
                    LocalizedText::key(&format!("{label_key}.symlink")),
                ));
            }
            if !metadata.is_file() {
                return Err(LocalizedError::into_io(
                    io::ErrorKind::InvalidInput,
                    LocalizedText::key(&format!("{label_key}.regular_destination")),
                ));
            }
            Ok(true)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub fn save(path: &Path, config: &AppConfig) -> io::Result<()> {
    config.validate_web_options()?;
    let bytes = serde_json::to_vec_pretty(config).map_err(io::Error::other)?;
    if bytes.len() + 1 > MAX_CONFIG_BYTES {
        return Err(LocalizedError::into_io(
            io::ErrorKind::InvalidData,
            LocalizedText::key("app.diagnostic.config.too_large"),
        ));
    }
    let parent = ensure_parent(path)?;
    let lock_path = lock_path(path);
    let mut lock_options = OpenOptions::new();
    lock_options
        .create(true)
        .read(true)
        .write(true)
        .truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        lock_options
            .mode(0o600)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    let lock = lock_options.open(lock_path)?;
    check_private_file(&lock, "app.diagnostic.config_lock")?;
    lock_with_timeout(&lock, Duration::from_secs(5))?;
    let exists = reject_symlink_or_special_destination(path, "app.diagnostic.config_file")?;
    let backup_target = backup_path(path);
    reject_symlink_or_special_destination(&backup_target, "app.diagnostic.config_backup")?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(&bytes)?;
    temporary.write_all(b"\n")?;
    temporary.as_file().sync_all()?;
    if exists {
        let mut backup = tempfile::NamedTempFile::new_in(parent)?;
        let copied = io::copy(
            &mut open_config_no_follow(path)?.take(MAX_CONFIG_BYTES as u64 + 1),
            &mut backup,
        )?;
        if copied > MAX_CONFIG_BYTES as u64 {
            return Err(LocalizedError::into_io(
                io::ErrorKind::InvalidData,
                LocalizedText::key("app.diagnostic.config.existing_too_large"),
            ));
        }
        backup.as_file().sync_all()?;
        backup
            .persist(&backup_target)
            .map_err(|error| error.error)?;
    }
    temporary.persist(path).map_err(|error| error.error)?;
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    Ok(())
}

fn open_config(path: &Path) -> io::Result<File> {
    open_config_inner(path, true)
}

fn open_config_no_follow(path: &Path) -> io::Result<File> {
    open_config_inner(path, false)
}

fn open_config_inner(path: &Path, follow_symlinks: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let flags = if follow_symlinks {
            libc::O_NONBLOCK
        } else {
            libc::O_NONBLOCK | libc::O_NOFOLLOW
        };
        options.custom_flags(flags);
    }
    #[cfg(not(unix))]
    if !follow_symlinks {
        reject_symlink_or_special_destination(path, "app.diagnostic.config_file")?;
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(LocalizedError::into_io(
            io::ErrorKind::InvalidInput,
            LocalizedText::key("app.diagnostic.config.regular_file"),
        ));
    }
    Ok(file)
}

pub(crate) fn check_private_file(file: &File, label_key: &str) -> io::Result<()> {
    match ssh_proxy_fs::check_private_regular_file(&file.metadata()?) {
        Ok(()) => Ok(()),
        Err(ssh_proxy_fs::PrivateFileError::NotRegularFile) => Err(LocalizedError::into_io(
            io::ErrorKind::InvalidInput,
            LocalizedText::key(&format!("{label_key}.regular")),
        )),
        Err(ssh_proxy_fs::PrivateFileError::UnsafePermissions) => Err(LocalizedError::into_io(
            io::ErrorKind::PermissionDenied,
            LocalizedText::key(&format!("{label_key}.private")),
        )),
    }
}

/// A crashed or unresponsive peer must not indefinitely block the shared logger
/// mutex and, consequently, every CLI/Web task that emits a log event.
pub(crate) fn lock_with_timeout(lock: &File, timeout: Duration) -> io::Result<()> {
    if ssh_proxy_fs::lock_file_with_timeout(lock, true, timeout, Duration::from_millis(25))? {
        Ok(())
    } else {
        Err(LocalizedError::into_io(
            io::ErrorKind::TimedOut,
            LocalizedText::key("app.diagnostic.config.lock_timeout"),
        ))
    }
}

impl AppConfig {
    fn validate_web_options(&self) -> io::Result<()> {
        validate_web_options(&self.host, self.unsafe_mode, self.disable_auth)
            .map_err(LocalizedError::invalid_data_text)
    }
}

pub fn validate_web_options(
    host: &str,
    unsafe_mode: bool,
    disable_auth: bool,
) -> Result<(), LocalizedText> {
    if !unsafe_mode && host != DEFAULT_WEB_HOST {
        return Err(LocalizedText::key("app.diagnostic.web.unsafe_host"));
    }
    if disable_auth && !unsafe_mode {
        return Err(LocalizedText::key("app.diagnostic.web.unsafe_auth"));
    }
    if host.is_empty()
        || host.len() > 253
        || (!host
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
            && host.parse::<Ipv6Addr>().is_err())
    {
        return Err(LocalizedText::key("app.diagnostic.web.invalid_host"));
    }
    Ok(())
}

pub(crate) fn ensure_parent(path: &Path) -> io::Result<&Path> {
    ssh_proxy_core::check_config_path(path)?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)?;
    }
    #[cfg(not(unix))]
    fs::create_dir_all(parent)?;
    ssh_proxy_core::check_config_path(path)?;
    Ok(parent)
}
