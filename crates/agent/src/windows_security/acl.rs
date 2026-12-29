use super::{LocalAllocation, current_sid, sid_string, wide};
use std::{io, path::Path, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::{GENERIC_ALL, GENERIC_WRITE, HANDLE},
    Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL,
        Authorization::{GetNamedSecurityInfoW, GetSecurityInfo, SE_FILE_OBJECT},
        DACL_SECURITY_INFORMATION, GetAce, INHERIT_ONLY_ACE, OWNER_SECURITY_INFORMATION, PSID,
    },
    Storage::FileSystem::{
        DELETE, FILE_ADD_FILE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DELETE_CHILD,
        FILE_WRITE_ATTRIBUTES, FILE_WRITE_EA, WRITE_DAC, WRITE_OWNER,
    },
    System::SystemServices::{ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE},
};

pub(super) fn verify_handle_security(handle: HANDLE, expected: &str) -> io::Result<()> {
    let mut owner = null_mut();
    let mut dacl = null_mut();
    let mut descriptor = null_mut();
    let result = unsafe {
        GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut dacl,
            null_mut(),
            &mut descriptor,
        )
    };
    let _descriptor = LocalAllocation(descriptor);
    verify_owner(result, owner, expected)?;
    verify_private_acl(dacl, expected)
}

pub(super) fn verify_owner(result: u32, owner: PSID, expected: &str) -> io::Result<()> {
    if result != 0 {
        return Err(io::Error::from_raw_os_error(result as i32));
    }
    if sid_string(owner)? != expected {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "relay state owner differs from relay account",
        ));
    }
    Ok(())
}

fn verify_private_acl(dacl: *const ACL, expected: &str) -> io::Result<()> {
    verify_acl(dacl, |trustee, mask| mask == 0 || trustee == expected)
}

fn verify_acl(dacl: *const ACL, permitted: impl Fn(&str, u32) -> bool) -> io::Result<()> {
    if dacl.is_null() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "relay state must have a private DACL",
        ));
    }
    for index in 0..unsafe { (*dacl).AceCount } {
        let mut ace = null_mut();
        if unsafe { GetAce(dacl, u32::from(index), &mut ace) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let header = unsafe { &*ace.cast::<ACE_HEADER>() };
        if header.AceFlags & INHERIT_ONLY_ACE as u8 != 0
            || u32::from(header.AceType) == ACCESS_DENIED_ACE_TYPE
        {
            continue;
        }
        if u32::from(header.AceType) != ACCESS_ALLOWED_ACE_TYPE {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "relay state has an unsupported access ACE",
            ));
        }
        let allowed = unsafe { &*ace.cast::<ACCESS_ALLOWED_ACE>() };
        let trustee = (&allowed.SidStart as *const u32).cast_mut().cast();
        if !permitted(&sid_string(trustee)?, allowed.Mask) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "relay state grants access to another account",
            ));
        }
    }
    Ok(())
}

pub(crate) fn trusted_owner(owner: &str, expected: &str) -> bool {
    // These principals already have system-wide authority. TrustedInstaller
    // can own the drive root on standard Windows installations.
    owner == expected
        || matches!(
            owner,
            "S-1-5-18"
                | "S-1-5-32-544"
                | "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"
        )
}

pub(crate) fn trusted_ancestors(path: &Path) -> io::Result<()> {
    use std::os::windows::fs::MetadataExt;

    const MUTATING_ACCESS: u32 = GENERIC_ALL
        | GENERIC_WRITE
        | DELETE
        | WRITE_DAC
        | WRITE_OWNER
        | FILE_ADD_FILE
        | FILE_DELETE_CHILD
        | FILE_WRITE_ATTRIBUTES
        | FILE_WRITE_EA;
    let expected = current_sid()?;
    for ancestor in path.ancestors() {
        let metadata = std::fs::symlink_metadata(ancestor)?;
        if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "relay state has an untrusted directory ancestor",
            ));
        }
        let name = wide(ancestor.as_os_str());
        let mut owner = null_mut();
        let mut dacl = null_mut();
        let mut descriptor = null_mut();
        let result = unsafe {
            GetNamedSecurityInfoW(
                name.as_ptr(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                &mut dacl,
                null_mut(),
                &mut descriptor,
            )
        };
        let _descriptor = LocalAllocation(descriptor);
        if result != 0 {
            return Err(io::Error::from_raw_os_error(result as i32));
        }
        if !trusted_owner(&sid_string(owner)?, &expected) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "relay state has an untrusted directory owner",
            ));
        }
        // A private child's DACL does not prevent deletion/replacement by a
        // parent writer with FILE_DELETE_CHILD. Read-only ancestor ACLs are
        // safe. CREATE_SUBDIRECTORY alone (used by standard drive-root ACLs)
        // cannot replace existing children; raced creations are owner-checked
        // by private_directory before we use them.
        verify_acl(dacl, |trustee, mask| {
            mask & MUTATING_ACCESS == 0 || trusted_owner(trustee, &expected)
        })?;
    }
    Ok(())
}
