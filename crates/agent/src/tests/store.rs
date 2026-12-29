use crate::store::{MAX_ACCOUNT_SIZE, Store, acquire_lock, random_hex, secure_open};
use std::{
    fs, io,
    time::{Duration, Instant},
};

#[test]
fn contended_account_lock_has_a_deadline_for_readers_and_writers() {
    let directory = std::env::temp_dir().join(format!("ssh-proxy-test-{}", random_hex(8)));
    let _store = Store::at(directory.clone()).unwrap();
    let path = directory.join("account.lock");
    let held = secure_open(&path, true).unwrap();
    held.lock().unwrap();
    for write in [false, true] {
        let waiting = secure_open(&path, true).unwrap();
        let started = Instant::now();
        let error = acquire_lock(&waiting, write, Duration::from_millis(40)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(1));
    }
    drop(held);
    let available = secure_open(&path, true).unwrap();
    acquire_lock(&available, true, Duration::from_secs(1)).unwrap();
    drop(available);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn account_lock_wait_recovers_after_contention() {
    let directory = std::env::temp_dir().join(format!("ssh-proxy-test-{}", random_hex(8)));
    let _store = Store::at(directory.clone()).unwrap();
    let path = directory.join("account.lock");
    let held = secure_open(&path, true).unwrap();
    held.lock().unwrap();
    let waiting = secure_open(&path, true).unwrap();
    let task = std::thread::spawn(move || acquire_lock(&waiting, false, Duration::from_secs(1)));
    std::thread::sleep(Duration::from_millis(40));
    drop(held);
    task.join().unwrap().unwrap();
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn generation_is_persistent_and_updates_are_serialized() {
    let directory = std::env::temp_dir().join(format!("ssh-proxy-test-{}", random_hex(8)));
    let store = Store::at(directory.clone()).unwrap();
    assert_eq!(store.generation().unwrap(), 0);
    store
        .with_lock(|account| {
            account.generation += 1;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        Store::at(directory.clone()).unwrap().generation().unwrap(),
        1
    );
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn oversized_update_preserves_readable_account_state() {
    let directory = std::env::temp_dir().join(format!("ssh-proxy-test-{}", random_hex(8)));
    let store = Store::at(directory.clone()).unwrap();
    let original = fs::read(directory.join("account.json")).unwrap();
    let result = store.with_lock(|account| {
        account.generation = 1;
        account
            .revoked_sessions
            .insert("x".repeat(MAX_ACCOUNT_SIZE));
        Ok(())
    });
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
    assert_eq!(fs::read(directory.join("account.json")).unwrap(), original);
    assert_eq!(store.generation().unwrap(), 0);
    assert_eq!(
        Store::at(directory.clone()).unwrap().generation().unwrap(),
        0
    );
    fs::remove_dir_all(directory).unwrap();
}

#[cfg(unix)]
#[test]
fn refuses_symlinked_account_state() {
    use std::os::unix::fs::symlink;
    let directory = std::env::temp_dir().join(format!("ssh-proxy-test-{}", random_hex(8)));
    let store = Store::at(directory.clone()).unwrap();
    fs::remove_file(directory.join("account.json")).unwrap();
    symlink("/etc/passwd", directory.join("account.json")).unwrap();
    assert!(store.generation().is_err());
    fs::remove_dir_all(directory).unwrap();
}

#[cfg(unix)]
#[test]
fn refuses_fifo_account_state_without_waiting_for_a_writer() {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};

    let directory = std::env::temp_dir().join(format!("ssh-proxy-test-{}", random_hex(8)));
    let store = Store::at(directory.clone()).unwrap();
    let path = directory.join("account.json");
    fs::remove_file(&path).unwrap();
    let path = CString::new(path.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    assert!(store.generation().is_err());
    fs::remove_dir_all(directory).unwrap();
}

#[cfg(unix)]
#[test]
fn refuses_state_under_a_writable_nonsticky_parent() {
    use std::os::unix::fs::PermissionsExt;
    let base = std::env::temp_dir().join(format!("ssh-proxy-test-{}", random_hex(8)));
    fs::create_dir(&base).unwrap();
    fs::set_permissions(&base, fs::Permissions::from_mode(0o777)).unwrap();
    let directory = base.join("ssh-proxy/relay");
    assert_eq!(
        Store::at(directory.clone()).err().unwrap().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert!(!directory.exists());
    assert_eq!(
        fs::metadata(&base).unwrap().permissions().mode() & 0o777,
        0o777
    );
    fs::remove_dir_all(base).unwrap();
}

#[cfg(unix)]
#[test]
fn canonicalizes_trusted_parent_aliases_and_secures_new_components() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let base = std::env::temp_dir().join(format!("ssh-proxy-test-{}", random_hex(8)));
    fs::create_dir(&base).unwrap();
    fs::set_permissions(&base, fs::Permissions::from_mode(0o700)).unwrap();
    let target = base.join("target");
    fs::create_dir(&target).unwrap();
    let alias = base.join("alias");
    symlink(&target, &alias).unwrap();
    let directory = alias.join("ssh-proxy/relay");
    let store = Store::at(directory).unwrap();
    assert_eq!(
        store.directory,
        fs::canonicalize(target.join("ssh-proxy/relay")).unwrap()
    );
    for path in [target.join("ssh-proxy"), store.directory.clone()] {
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
    assert_eq!(store.generation().unwrap(), 0);
    fs::remove_dir_all(base).unwrap();
}

#[cfg(unix)]
#[test]
fn refuses_a_symlinked_final_state_directory() {
    use std::os::unix::fs::symlink;
    let base = std::env::temp_dir().join(format!("ssh-proxy-test-{}", random_hex(8)));
    fs::create_dir(&base).unwrap();
    let target = base.join("target");
    fs::create_dir(&target).unwrap();
    let alias = base.join("relay");
    symlink(&target, &alias).unwrap();
    assert_eq!(
        Store::at(alias).err().unwrap().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert!(!target.join("account.json").exists());
    fs::remove_dir_all(base).unwrap();
}
