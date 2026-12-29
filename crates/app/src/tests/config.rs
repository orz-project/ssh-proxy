use crate::config::*;
use std::{
    fs::{self, OpenOptions},
    io,
    time::{Duration, Instant},
};

#[test]
fn client_and_web_settings_are_persisted_with_defaults() {
    let defaults = AppConfig::default();
    assert_eq!(parse(b"{}").unwrap(), defaults);
    assert_eq!(
        serde_json::to_value(defaults).unwrap(),
        serde_json::json!({
            "log_level": "info", "known_hosts": null, "identity": null,
            "retry": "on", "retry_delay": "auto", "web_port": 8787,
            "host": "127.0.0.1", "unsafe": false, "disable_auth": false
        })
    );
    assert!(parse(br#"{"retry":"on","retry":"off"}"#).is_err());
    assert!(parse(br#"{"version":1}"#).is_err());
    assert!(parse(br#"[]"#).is_err());
    assert_eq!(
        parse(&vec![b' '; MAX_CONFIG_BYTES + 1]).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
}

#[test]
fn web_settings_preserve_types_and_accept_ephemeral_ports() {
    let settings = parse(br#"{"web_port":0,"host":"0.0.0.0","unsafe":true}"#).unwrap();
    assert_eq!(settings.web_port, 0);
    assert_eq!(settings.host, "0.0.0.0");
    assert!(settings.unsafe_mode);
    assert!(!settings.disable_auth);
    for invalid in [
        br#"{"web_port":65536}"#.as_slice(),
        br#"{"web_port":"8787"}"#.as_slice(),
        br#"{"unsafe":"true"}"#.as_slice(),
        br#"{"host":null}"#.as_slice(),
        br#"{"host":"::1"}"#.as_slice(),
        br#"{"disable_auth":true}"#.as_slice(),
        br#"{"unsafe":true,"disable_auth":"true"}"#.as_slice(),
    ] {
        assert!(parse(invalid).is_err());
    }
}

#[test]
fn save_rejects_oversized_configuration_without_replacing_existing_file() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("config.json");
    let original = parse(br#"{"log_level":"warn","retry":3,"retry_delay":5}"#).unwrap();
    save(&path, &original).unwrap();
    let oversized = AppConfig {
        identity: Some("x".repeat(MAX_CONFIG_BYTES).into()),
        ..AppConfig::default()
    };
    assert_eq!(
        save(&path, &oversized).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(load(&path).unwrap(), original);
}

#[test]
fn held_configuration_lock_has_a_bounded_wait_and_recovers_after_release() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("config.json.lock");
    let owner = OpenOptions::new()
        .create_new(true)
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    owner.lock().unwrap();
    let contender = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    let start = Instant::now();
    assert_eq!(
        lock_with_timeout(&contender, Duration::from_millis(30))
            .unwrap_err()
            .kind(),
        io::ErrorKind::TimedOut
    );
    assert!(start.elapsed() < Duration::from_secs(1));
    drop(owner);
    lock_with_timeout(&contender, Duration::from_millis(30)).unwrap();
}

#[test]
fn save_bounds_backup_io_and_preserves_existing_files() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("config.json");
    let backup = path.with_extension("json.bak");
    fs::write(&path, vec![b' '; MAX_CONFIG_BYTES + 1]).unwrap();
    fs::write(&backup, "previous backup").unwrap();
    assert_eq!(
        save(&path, &AppConfig::default()).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(
        fs::metadata(&path).unwrap().len(),
        MAX_CONFIG_BYTES as u64 + 1
    );
    assert_eq!(fs::read_to_string(backup).unwrap(), "previous backup");
}

#[cfg(unix)]
#[test]
fn configuration_fifos_are_rejected_without_blocking_reads_or_backups() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("config.json");
    let name = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        sender
            .send((
                load(&path).unwrap_err().kind(),
                save(&path, &AppConfig::default()).unwrap_err().kind(),
            ))
            .unwrap();
    });
    assert_eq!(
        receiver.recv_timeout(Duration::from_secs(1)).unwrap(),
        (io::ErrorKind::InvalidInput, io::ErrorKind::InvalidInput)
    );
}

#[cfg(unix)]
#[test]
fn save_rejects_symlinked_or_public_lock_files() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("config.json");
    let lock_path = path.with_extension("json.lock");
    let target = directory.path().join("target");
    fs::write(&target, "do not modify").unwrap();
    symlink(&target, &lock_path).unwrap();
    assert!(save(&path, &AppConfig::default()).is_err());
    assert_eq!(fs::read_to_string(&target).unwrap(), "do not modify");
    fs::remove_file(&lock_path).unwrap();
    fs::write(&lock_path, "").unwrap();
    fs::set_permissions(&lock_path, fs::Permissions::from_mode(0o666)).unwrap();
    assert_eq!(
        save(&path, &AppConfig::default()).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert!(!path.exists());
}

#[cfg(unix)]
#[test]
fn save_rejects_symlinked_config_and_backup_paths_and_isolates_custom_extensions() {
    use std::os::unix::fs::symlink;
    let directory = tempfile::tempdir().unwrap();
    let secret = directory.path().join("secret.txt");
    fs::write(&secret, "secret payload").unwrap();
    let path = directory.path().join("config.json");
    let backup = path.with_extension("json.bak");
    symlink(&secret, &path).unwrap();
    assert_eq!(
        save(&path, &AppConfig::default()).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert!(!backup.exists());
    assert_eq!(fs::read_to_string(&secret).unwrap(), "secret payload");

    fs::remove_file(&path).unwrap();
    save(&path, &AppConfig::default()).unwrap();
    symlink(&secret, &backup).unwrap();
    assert_eq!(
        save(&path, &AppConfig::default()).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert_eq!(fs::read_to_string(&secret).unwrap(), "secret payload");

    let custom_a = directory.path().join("profile.yaml");
    let custom_b = directory.path().join("profile.toml");
    let first = parse(br#"{"web_port":8111}"#).unwrap();
    let second = parse(br#"{"web_port":8222}"#).unwrap();
    save(&custom_a, &first).unwrap();
    save(&custom_a, &second).unwrap();
    save(&custom_b, &first).unwrap();
    assert!(directory.path().join("profile.yaml.bak").exists());
    assert!(directory.path().join("profile.yaml.lock").exists());
    assert!(directory.path().join("profile.toml.lock").exists());
    assert_eq!(
        load(&directory.path().join("profile.yaml.bak")).unwrap(),
        first
    );
}

#[cfg(unix)]
#[test]
fn save_preserves_existing_parent_permissions_and_previous_configuration() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir().unwrap();
    fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o750)).unwrap();
    let path = directory.path().join("config.json");
    let original = AppConfig::default();
    let changed = AppConfig {
        identity: Some("~/.ssh/id_work".into()),
        known_hosts: Some("~/.ssh/hosts".into()),
        ..AppConfig::default()
    };
    save(&path, &original).unwrap();
    save(&path, &changed).unwrap();
    assert_eq!(load(&path).unwrap(), changed);
    assert_eq!(load(&path.with_extension("json.bak")).unwrap(), original);
    assert_eq!(
        fs::metadata(directory.path()).unwrap().permissions().mode() & 0o777,
        0o750
    );
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
}
