use crate::store::{Store, random_hex};
use crate::windows_security::*;
use std::{ffi::OsStr, io, os::windows::fs::OpenOptionsExt, ptr::null_mut};
use windows_sys::Win32::Security::{
    Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW,
        SDDL_REVISION_1, SE_FILE_OBJECT,
    },
    DACL_SECURITY_INFORMATION, GetSecurityDescriptorControl, OWNER_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, SE_DACL_PROTECTED, SetFileSecurityW,
};

#[test]
fn ancestor_owners_allow_standard_windows_system_principals_only() {
    let account = "S-1-5-21-100-200-300-1001";
    for owner in [
        account,
        "S-1-5-18",
        "S-1-5-32-544",
        "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
    ] {
        assert!(trusted_owner(owner, account));
    }
    for owner in [
        "S-1-5-21-100-200-300-1002",
        "S-1-5-32-545",
        "S-1-5-80-1-2-3-4-5",
        "S-1-1-0",
    ] {
        assert!(!trusted_owner(owner, account));
    }
}

#[test]
fn lock_and_replaced_registry_have_explicit_private_security() {
    let directory = std::env::temp_dir().join(format!("ssh-proxy-test-{}", random_hex(8)));
    let store = Store::at(directory.clone()).unwrap();
    store
        .with_lock(|account| {
            account.generation += 1;
            Ok(())
        })
        .unwrap();
    assert_eq!(store.generation().unwrap(), 1);

    let sid = current_sid().unwrap();
    for file_name in ["account.lock", "account.json"] {
        let path = wide(store.directory.join(file_name).as_os_str());
        let mut owner = null_mut();
        let mut descriptor = null_mut();
        let result = unsafe {
            GetNamedSecurityInfoW(
                path.as_ptr(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                null_mut(),
                null_mut(),
                &mut descriptor,
            )
        };
        assert_eq!(result, 0, "{file_name}");
        let descriptor = LocalAllocation(descriptor);
        assert_eq!(sid_string(owner).unwrap(), sid, "{file_name}");

        // With a non-elevated token the default owner can already match.
        // A protected DACL distinguishes explicit creation from inheritance.
        let mut control = 0;
        let mut revision = 0;
        assert_ne!(
            unsafe { GetSecurityDescriptorControl(descriptor.0, &mut control, &mut revision) },
            0
        );
        assert_ne!(control & SE_DACL_PROTECTED, 0, "{file_name}");
    }
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn refuses_account_state_with_access_for_other_accounts() {
    let directory = std::env::temp_dir().join(format!("ssh-proxy-test-{}", random_hex(8)));
    let store = Store::at(directory.clone()).unwrap();
    assert_eq!(store.generation().unwrap(), 0);
    let sddl = wide(OsStr::new("D:P(A;;GA;;;WD)"));
    let mut descriptor = null_mut();
    assert_ne!(
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            )
        },
        0
    );
    let descriptor = LocalAllocation(descriptor);
    let private = private_descriptor(false).unwrap();
    for file_name in ["account.json", "account.lock"] {
        let path = wide(directory.join(file_name).as_os_str());
        assert_ne!(
            unsafe {
                SetFileSecurityW(
                    path.as_ptr(),
                    DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                    descriptor.0,
                )
            },
            0
        );
        assert_eq!(
            store.generation().unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_ne!(
            unsafe {
                SetFileSecurityW(
                    path.as_ptr(),
                    DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                    private.0,
                )
            },
            0
        );
        assert_eq!(store.generation().unwrap(), 0);
    }
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn refuses_state_under_a_parent_that_other_accounts_can_replace_children_in() {
    let base = std::env::temp_dir().join(format!("ssh-proxy-test-{}", random_hex(8)));
    private_directory(&base).unwrap();
    let sid = current_sid().unwrap();
    // DELETE_CHILD on the parent overrides the private child's delete DACL.
    let sddl = wide(OsStr::new(&format!(
        "D:P(A;;GA;;;{sid})(A;;0x00000040;;;WD)"
    )));
    let mut descriptor = null_mut();
    assert_ne!(
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            )
        },
        0
    );
    let descriptor = LocalAllocation(descriptor);
    let name = wide(base.as_os_str());
    assert_ne!(
        unsafe {
            SetFileSecurityW(
                name.as_ptr(),
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                descriptor.0,
            )
        },
        0
    );
    let directory = base.join("ssh-proxy/relay");
    assert_eq!(
        Store::at(directory.clone()).err().unwrap().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert!(!directory.exists());
    // Existing parent ACLs must not be silently changed to make them trusted.
    assert_eq!(
        trusted_ancestors(&base).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
fn accepts_non_destructive_access_for_other_accounts_on_existing_parents() {
    let base = std::env::temp_dir().join(format!("ssh-proxy-test-{}", random_hex(8)));
    private_directory(&base).unwrap();
    let sid = current_sid().unwrap();
    let sddl = wide(OsStr::new(&format!(
        "D:P(A;;GA;;;{sid})(A;;GR;;;WD)(A;;0x00000004;;;WD)"
    )));
    let mut descriptor = null_mut();
    assert_ne!(
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            )
        },
        0
    );
    let descriptor = LocalAllocation(descriptor);
    let name = wide(base.as_os_str());
    assert_ne!(
        unsafe {
            SetFileSecurityW(
                name.as_ptr(),
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                descriptor.0,
            )
        },
        0
    );
    let directory = base.join("ssh-proxy/relay");
    let store = Store::at(directory.clone()).unwrap();
    assert_eq!(store.directory, std::fs::canonicalize(&directory).unwrap());
    assert_eq!(store.generation().unwrap(), 0);
    for path in [base.join("ssh-proxy"), directory] {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
            .unwrap();
        verify_file(&file).unwrap();
    }
    std::fs::remove_dir_all(base).unwrap();
}
