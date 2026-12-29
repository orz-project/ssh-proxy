use crate::Result;
use crate::transport::host_key::*;
use russh::keys;
use russh::keys::ssh_key::public::Ed25519PublicKey;
use std::io::Write;

const ADDRESS: &str = "[relay.example]:1024";
const UNSUPPORTED: &str = "ssh-mldsa44-ed25519 AAAA";

fn key(byte: u8) -> keys::PublicKey {
    keys::PublicKey::from(Ed25519PublicKey([byte; 32]))
}

fn check(entries: &str, key: &keys::PublicKey) -> Result<bool> {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    file.write_all(entries.as_bytes()).unwrap();
    check_host_key("relay.example", 1024, key, file.path())
}

#[test]
fn unsupported_algorithm_does_not_block_a_matching_pin() {
    let key = key(1);
    let pin = format!("{ADDRESS} {}\n", key.to_openssh().unwrap());
    let unsupported = format!("{ADDRESS} {UNSUPPORTED}\n");
    for entries in [format!("{pin}{unsupported}"), format!("{unsupported}{pin}")] {
        assert!(check(&entries, &key).unwrap());
    }
}

#[test]
fn unsupported_algorithm_still_counts_as_a_pin() {
    let error = check(&format!("{ADDRESS} {UNSUPPORTED}\n"), &key(1)).unwrap_err();
    assert_eq!(error.code, "HOST_KEY_CHANGED");
}

#[test]
fn different_key_of_the_same_algorithm_is_rejected() {
    let entries = format!("{ADDRESS} {}\n", key(2).to_openssh().unwrap());
    assert_eq!(
        check(&entries, &key(1)).unwrap_err().code,
        "HOST_KEY_CHANGED"
    );
}

#[test]
fn malformed_matching_algorithm_is_rejected_after_a_matching_pin() {
    let key = key(1);
    let entries = format!(
        "{ADDRESS} {}\n{ADDRESS} ssh-ed25519 invalid\n",
        key.to_openssh().unwrap()
    );
    assert_eq!(check(&entries, &key).unwrap_err().code, "HOST_KEY_FILE");
}

#[test]
fn revocation_is_checked_after_a_matching_pin() {
    let key = key(1);
    let public = key.to_openssh().unwrap();
    let entries = format!("{ADDRESS} {public}\n@revoked {ADDRESS} {public}\n");
    assert_eq!(check(&entries, &key).unwrap_err().code, "HOST_KEY_REVOKED");
}

#[test]
fn multiple_files_accept_a_matching_pin_and_keep_revocations_effective() {
    let directory = tempfile::tempdir().unwrap();
    let first = directory.path().join("first");
    let second = directory.path().join("second");
    let older = key(2);
    let key = key(1);
    std::fs::write(
        &first,
        format!("{ADDRESS} {}\n", older.to_openssh().unwrap()),
    )
    .unwrap();
    std::fs::write(
        &second,
        format!("{ADDRESS} {}\n", key.to_openssh().unwrap()),
    )
    .unwrap();
    for paths in [
        [first.clone(), second.clone()],
        [second.clone(), first.clone()],
    ] {
        assert!(check_host_keys("relay.example", 1024, &key, &paths).unwrap());
    }
    std::fs::write(
        &first,
        format!("@revoked {ADDRESS} {}\n", key.to_openssh().unwrap()),
    )
    .unwrap();
    assert_eq!(
        check_host_keys("relay.example", 1024, &key, &[second, first])
            .unwrap_err()
            .code,
        "HOST_KEY_REVOKED"
    );
}

#[test]
fn unsupported_records_require_a_valid_marker_and_key_fields() {
    for entries in [
        format!("@unknown {ADDRESS} {UNSUPPORTED}\n"),
        format!("{ADDRESS} ssh-mldsa44-ed25519\n"),
        format!("{ADDRESS}\n"),
    ] {
        assert_eq!(check(&entries, &key(1)).unwrap_err().code, "HOST_KEY_FILE");
    }
}

#[cfg(unix)]
#[test]
fn rejects_host_key_records_writable_by_other_users() {
    use std::os::unix::fs::PermissionsExt;
    let key = key(1);
    let mut file = tempfile::NamedTempFile::new().unwrap();
    writeln!(file, "{ADDRESS} {}", key.to_openssh().unwrap()).unwrap();
    for mode in [0o620, 0o602, 0o666] {
        file.as_file()
            .set_permissions(std::fs::Permissions::from_mode(mode))
            .unwrap();
        assert_eq!(
            check_host_key("relay.example", 1024, &key, file.path())
                .unwrap_err()
                .code,
            "HOST_KEY_PERMISSIONS"
        );
        assert_eq!(
            learn_host_key("relay.example", 1024, &key, file.path())
                .unwrap_err()
                .code,
            "HOST_KEY_PERMISSIONS"
        );
    }
    file.as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o644))
        .unwrap();
    assert!(check_host_key("relay.example", 1024, &key, file.path()).unwrap());
}

#[cfg(unix)]
#[test]
fn rejects_records_in_a_directory_writable_by_other_users() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("known_hosts");
    let key = key(1);
    std::fs::write(&path, format!("{ADDRESS} {}\n", key.to_openssh().unwrap())).unwrap();
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o777)).unwrap();
    assert_eq!(
        check_host_key("relay.example", 1024, &key, &path)
            .unwrap_err()
            .code,
        "HOST_KEY_PERMISSIONS"
    );
    assert!(learn_host_key("relay.example", 1024, &key, &path).is_err());
}

#[cfg(unix)]
#[test]
fn trusted_symlinks_and_atomic_learning_remain_supported() {
    use std::os::unix::fs::symlink;
    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("records");
    let path = directory.path().join("known_hosts");
    let key = key(1);
    std::fs::write(
        &target,
        format!("{ADDRESS} {}\n", key.to_openssh().unwrap()),
    )
    .unwrap();
    symlink(&target, &path).unwrap();
    assert!(check_host_key("relay.example", 1024, &key, &path).unwrap());
    learn_host_key("second.example", 22, &key, &path).unwrap();
    assert!(
        std::fs::symlink_metadata(&path)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(check_host_key("relay.example", 1024, &key, &path).unwrap());
    assert!(check_host_key("second.example", 22, &key, &path).unwrap());
    assert!(check_host_key("second.example", 22, &key, &target).unwrap());
}

#[cfg(unix)]
#[test]
fn trusted_path_resolution_freezes_aliases_before_reading() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("records");
    let alias = directory.path().join("known_hosts");
    let unsafe_directory = tempfile::tempdir().unwrap();
    let unsafe_target = unsafe_directory.path().join("records");
    std::fs::write(&target, "trusted").unwrap();
    std::fs::write(&unsafe_target, "untrusted").unwrap();
    symlink(&target, &alias).unwrap();
    let resolved = resolve_trusted_path(&alias).unwrap().unwrap();
    assert_eq!(resolved, std::fs::canonicalize(&target).unwrap());
    std::fs::remove_file(&alias).unwrap();
    symlink(&unsafe_target, &alias).unwrap();
    std::fs::set_permissions(
        unsafe_directory.path(),
        std::fs::Permissions::from_mode(0o777),
    )
    .unwrap();
    assert_eq!(
        read_known_hosts(&resolved).unwrap().as_deref(),
        Some("trusted")
    );
    assert_eq!(
        read_known_hosts(&alias).unwrap_err().code,
        "HOST_KEY_PERMISSIONS"
    );
}

#[cfg(unix)]
#[test]
fn concurrent_alias_updates_preserve_both_new_pins() {
    use std::os::unix::fs::symlink;
    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("records");
    let alias = directory.path().join("known_hosts");
    std::fs::write(&target, "").unwrap();
    symlink(&target, &alias).unwrap();
    let key = key(1);
    std::thread::scope(|scope| {
        scope.spawn(|| learn_host_key("first.example", 22, &key, &alias).unwrap());
        scope.spawn(|| learn_host_key("second.example", 22, &key, &target).unwrap());
    });
    assert!(check_host_key("first.example", 22, &key, &target).unwrap());
    assert!(check_host_key("second.example", 22, &key, &alias).unwrap());
}

#[cfg(unix)]
#[test]
fn rejects_symlink_targets_in_a_directory_writable_by_other_users() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let directory = tempfile::tempdir().unwrap();
    let target_directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("known_hosts");
    let target = target_directory.path().join("records");
    let key = key(1);
    std::fs::write(
        &target,
        format!("{ADDRESS} {}\n", key.to_openssh().unwrap()),
    )
    .unwrap();
    symlink(&target, &path).unwrap();
    std::fs::set_permissions(
        target_directory.path(),
        std::fs::Permissions::from_mode(0o777),
    )
    .unwrap();
    assert_eq!(
        check_host_key("relay.example", 1024, &key, &path)
            .unwrap_err()
            .code,
        "HOST_KEY_PERMISSIONS"
    );
    assert_eq!(
        learn_host_key("relay.example", 1024, &key, &path)
            .unwrap_err()
            .code,
        "HOST_KEY_PERMISSIONS"
    );
}

#[cfg(unix)]
#[test]
fn rejects_an_untrusted_lock_file() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("known_hosts");
    let lock = directory.path().join("known_hosts.lock");
    std::fs::write(&lock, "").unwrap();
    std::fs::set_permissions(&lock, std::fs::Permissions::from_mode(0o666)).unwrap();
    assert_eq!(
        learn_host_key("relay.example", 1024, &key(1), &path)
            .unwrap_err()
            .code,
        "HOST_KEY_PERMISSIONS"
    );
    assert!(!path.exists());
}

#[cfg(unix)]
#[test]
fn learn_host_key_resolves_parent_symlinks_and_rejects_dangling_parent_symlinks() {
    use std::os::unix::fs::symlink;
    let directory = tempfile::tempdir().unwrap();
    let real_parent = directory.path().join("real-ssh");
    std::fs::create_dir(&real_parent).unwrap();
    let alias_parent = directory.path().join("alias-ssh");
    symlink(&real_parent, &alias_parent).unwrap();
    let key = key(1);
    learn_host_key("first.example", 22, &key, &alias_parent.join("known_hosts")).unwrap();
    assert!(check_host_key("first.example", 22, &key, &real_parent.join("known_hosts")).unwrap());
    assert!(real_parent.join("known_hosts.lock").exists());

    let dangling = directory.path().join("dangling-ssh");
    symlink(directory.path().join("missing-target"), &dangling).unwrap();
    assert_eq!(
        learn_host_key("second.example", 22, &key, &dangling.join("known_hosts"))
            .unwrap_err()
            .code,
        "HOST_KEY_FILE"
    );
}
