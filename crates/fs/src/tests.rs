use super::*;
use std::time::Duration;

#[test]
fn android_parents_require_exact_platform_ownership_and_permissions() {
    for path in ["/data", "/data/data", "/data/user/0"] {
        assert!(is_android_platform_path(path));
        assert!(is_trusted_android_parent(path, 1000, 1000, 0o40771, 10100));
        for (uid, gid, mode) in [
            (2000, 2000, 0o771),
            (1000, 3000, 0o771),
            (1000, 1000, 0o777),
            (1000, 1000, 0o1777),
            (1000, 1000, 0o2771),
        ] {
            assert!(!is_trusted_android_parent(path, uid, gid, mode, 10100));
        }
    }
    assert!(is_android_platform_path("/data/user"));
    assert!(is_trusted_android_parent(
        "/data/user",
        1000,
        1000,
        0o511,
        10100
    ));
    assert!(!is_trusted_android_parent(
        "/data/user",
        1000,
        1000,
        0o771,
        10100
    ));
    let tmp = "/data/local/tmp";
    assert!(is_android_platform_path(tmp));
    assert!(is_trusted_android_parent(tmp, 2000, 2000, 0o771, 2000));
    assert!(!is_trusted_android_parent(tmp, 2000, 2000, 0o771, 10100));
    assert!(!is_trusted_android_parent(tmp, 2000, 3000, 0o771, 2000));
    assert!(!is_trusted_android_parent(tmp, 2000, 2000, 0o777, 2000));
    assert!(!is_trusted_android_parent(tmp, 2000, 2000, 0o1777, 2000));
    for path in [
        "/data/system",
        "/data/user/10",
        "/data/local/tmp/state",
        "/data/local/tmp/keys",
    ] {
        assert!(!is_android_platform_path(path));
        assert!(!is_trusted_android_parent(path, 1000, 1000, 0o771, 10100));
        assert!(!is_trusted_android_parent(path, 2000, 2000, 0o771, 2000));
    }
}

#[test]
fn lock_file_with_timeout_reports_contention_and_acquires_when_released() {
    let path = std::env::temp_dir().join(format!(
        "ssh-proxy-fs-lock-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let open = || {
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .unwrap()
    };
    let held = open();
    held.lock().unwrap();
    let waiting = open();
    assert!(
        !lock_file_with_timeout(
            &waiting,
            true,
            Duration::from_millis(30),
            Duration::from_millis(10)
        )
        .unwrap()
    );
    assert!(
        !lock_file_with_timeout(
            &waiting,
            false,
            Duration::from_millis(30),
            Duration::from_millis(10)
        )
        .unwrap()
    );
    drop(held);
    assert!(
        lock_file_with_timeout(
            &waiting,
            true,
            Duration::from_secs(1),
            Duration::from_millis(10)
        )
        .unwrap()
    );
    drop(waiting);
    let _ = std::fs::remove_file(&path);
}

#[cfg(unix)]
#[test]
fn check_private_regular_file_enforces_mode_and_hardlinks() {
    use std::os::unix::fs::PermissionsExt;
    let base = std::env::temp_dir().join(format!(
        "ssh-proxy-fs-priv-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&base).unwrap();
    assert_eq!(
        check_private_regular_file(&std::fs::metadata(&base).unwrap()),
        Err(PrivateFileError::NotRegularFile)
    );
    let file_path = base.join("secret");
    std::fs::write(&file_path, b"x").unwrap();
    std::fs::set_permissions(&file_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(
        check_private_regular_file(&std::fs::metadata(&file_path).unwrap()),
        Ok(())
    );
    std::fs::set_permissions(&file_path, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        check_private_regular_file(&std::fs::metadata(&file_path).unwrap()),
        Err(PrivateFileError::UnsafePermissions)
    );
    std::fs::set_permissions(&file_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let link_path = base.join("secret-link");
    std::fs::hard_link(&file_path, &link_path).unwrap();
    assert_eq!(
        check_private_regular_file(&std::fs::metadata(&file_path).unwrap()),
        Err(PrivateFileError::UnsafePermissions)
    );
    std::fs::remove_dir_all(&base).unwrap();
}
