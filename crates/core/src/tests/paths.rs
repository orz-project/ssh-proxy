use crate::paths::*;

#[test]
fn temporary_config_directory_checks_ownership_and_permissions() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let safe = tempfile::tempdir().unwrap();
    std::fs::set_permissions(safe.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let child = safe.path().join("missing");
    assert!(check_private_directory(&child).is_ok());
    assert!(check_private_directory(safe.path()).is_ok());
    symlink(safe.path(), &child).unwrap();
    assert!(check_private_directory(&child).is_err());
    std::fs::set_permissions(safe.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(check_private_directory(safe.path()).is_err());
}
