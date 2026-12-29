use crate::transport::auth::keys::load_identity;
#[cfg(unix)]
use crate::transport::auth::keys::read_private_key;
use russh::keys::{self, ssh_key::LineEnding, ssh_key::private::Ed25519Keypair};

#[tokio::test]
async fn configured_identities_skip_unusable_candidates_in_order() {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("missing");
    let malformed = directory.path().join("malformed");
    std::fs::write(&malformed, "invalid private key").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&malformed, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let valid = directory.path().join("valid");
    let key: keys::PrivateKey = Ed25519Keypair::from_seed(&[7; 32]).into();
    key.write_openssh_file(&valid, LineEnding::LF).unwrap();
    let (context, _events) = crate::tests::task::context();
    let mut loaded = Vec::new();
    for path in [&missing, &malformed, &valid] {
        if let Some(key) = load_identity(path, false, &context).await.unwrap() {
            loaded.push(key.public_key().clone());
        }
    }
    assert_eq!(loaded, vec![key.public_key().clone()]);
    for path in [&missing, &malformed] {
        assert_eq!(
            load_identity(path, true, &context).await.unwrap_err().code,
            "KEY_LOAD"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn configured_identities_skip_bad_permissions_but_explicit_paths_fail() {
    use std::os::unix::fs::PermissionsExt;
    let file = tempfile::NamedTempFile::new().unwrap();
    file.as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o644))
        .unwrap();
    let (context, _events) = crate::tests::task::context();
    assert!(
        load_identity(file.path(), false, &context)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        load_identity(file.path(), true, &context)
            .await
            .unwrap_err()
            .code,
        "KEY_PERMISSIONS"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn private_keys_reject_writable_parents_and_symlink_targets() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let directory = tempfile::tempdir().unwrap();
    let private = directory.path().join("identity");
    let key: keys::PrivateKey = Ed25519Keypair::from_seed(&[7; 32]).into();
    key.write_openssh_file(&private, LineEnding::LF).unwrap();
    let alias_directory = tempfile::tempdir().unwrap();
    let alias = alias_directory.path().join("identity");
    symlink(&private, &alias).unwrap();
    assert!(read_private_key(&private).await.is_ok());
    assert!(read_private_key(&alias).await.is_ok());
    for mode in [0o720, 0o702, 0o777] {
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(mode)).unwrap();
        for path in [&private, &alias] {
            assert_eq!(
                read_private_key(path).await.unwrap_err().code,
                "KEY_PERMISSIONS"
            );
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn private_key_reads_use_the_validated_alias_target() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let directory = tempfile::tempdir().unwrap();
    let private = directory.path().join("identity");
    let alias = directory.path().join("alias");
    let key: keys::PrivateKey = Ed25519Keypair::from_seed(&[7; 32]).into();
    key.write_openssh_file(&private, LineEnding::LF).unwrap();
    let expected = read_private_key(&private).await.unwrap();
    symlink(&private, &alias).unwrap();
    let resolved = crate::transport::host_key::resolve_trusted_path(&alias)
        .unwrap()
        .unwrap();
    let unsafe_directory = tempfile::tempdir().unwrap();
    let replacement = unsafe_directory.path().join("identity");
    let other: keys::PrivateKey = Ed25519Keypair::from_seed(&[8; 32]).into();
    other
        .write_openssh_file(&replacement, LineEnding::LF)
        .unwrap();
    std::fs::remove_file(&alias).unwrap();
    symlink(&replacement, &alias).unwrap();
    std::fs::set_permissions(
        unsafe_directory.path(),
        std::fs::Permissions::from_mode(0o777),
    )
    .unwrap();
    assert_eq!(read_private_key(&resolved).await.unwrap(), expected);
    assert_eq!(
        read_private_key(&alias).await.unwrap_err().code,
        "KEY_PERMISSIONS"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn private_keys_reject_other_owners_even_with_private_modes() {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    // A privileged client can read another account's mode-0600 file; that must
    // not turn that account into an authority for an E2E host/identity key.
    if unsafe { libc::geteuid() } != 0 {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("identity");
    let key: keys::PrivateKey = Ed25519Keypair::from_seed(&[7; 32]).into();
    key.write_openssh_file(&path, LineEnding::LF).unwrap();
    let raw_path = CString::new(path.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::chown(raw_path.as_ptr(), 65534, 65534) }, 0);
    assert_eq!(
        read_private_key(&path).await.unwrap_err().code,
        "KEY_PERMISSIONS"
    );
}
