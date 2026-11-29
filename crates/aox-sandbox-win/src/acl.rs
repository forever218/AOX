use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use anyhow::{anyhow, Result};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{LocalFree, HLOCAL};
use windows::Win32::Security::Authorization::{
    GetNamedSecurityInfoW, SetEntriesInAclW, SetNamedSecurityInfoW, EXPLICIT_ACCESS_W,
    GRANT_ACCESS, NO_MULTIPLE_TRUSTEE, SE_FILE_OBJECT, TRUSTEE_IS_SID, TRUSTEE_IS_UNKNOWN,
    TRUSTEE_W,
};
use windows::Win32::Security::{
    AddMandatoryAce, EqualSid, GetAce, InitializeAcl, WinLowLabelSid, ACCESS_ALLOWED_ACE,
    ACE_HEADER, ACL, ACL_REVISION, CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION,
    LABEL_SECURITY_INFORMATION, OBJECT_INHERIT_ACE, PSECURITY_DESCRIPTOR, PSID,
    SUB_CONTAINERS_AND_OBJECTS_INHERIT, SYSTEM_MANDATORY_LABEL_ACE,
};
use windows::Win32::System::Memory::{LocalAlloc, LPTR};
use windows::Win32::System::SystemServices::{
    ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE, SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
};

use crate::win::win32;

const GRANT_MASK: u32 = 0x0011_0156;
// FILE_GENERIC_WRITE | DELETE | FILE_DELETE_CHILD. DELETE prevents renaming or
// removing a protected path directly; FILE_DELETE_CHILD prevents deleting its
// children through the parent's delete-child right.
const DENY_WRITE_MASK: u32 = 0x0013_0156;
const FILE_DELETE_CHILD: u32 = 0x40;
const DENY_ACCESS: windows::Win32::Security::Authorization::ACCESS_MODE =
    windows::Win32::Security::Authorization::ACCESS_MODE(3);

pub fn grant_write(path: &Path, write_sid: PSID, world: PSID) -> Result<()> {
    set_low_label(path)?;
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut old_acl: *mut ACL = std::ptr::null_mut();
    let mut descriptor = PSECURITY_DESCRIPTOR(std::ptr::null_mut());
    // SAFETY: the path is NUL-terminated and every output pointer is valid.
    let status = unsafe {
        GetNamedSecurityInfoW(
            PCWSTR(wide.as_ptr()),
            windows::Win32::Security::Authorization::SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(&mut old_acl),
            None,
            &mut descriptor,
        )
    };
    if status.0 != 0 {
        return Err(win32("GetNamedSecurityInfoW", status));
    }

    let already = !old_acl.is_null()
        && has_exact(
            old_acl,
            ACCESS_ALLOWED_ACE_TYPE,
            SUB_CONTAINERS_AND_OBJECTS_INHERIT.0 as u8,
            GRANT_MASK,
            write_sid,
        )
        && has_exact(
            old_acl,
            ACCESS_DENIED_ACE_TYPE,
            CONTAINER_INHERIT_ACE.0 as u8,
            FILE_DELETE_CHILD,
            world,
        )
        && has_exact(
            old_acl,
            ACCESS_DENIED_ACE_TYPE,
            CONTAINER_INHERIT_ACE.0 as u8,
            FILE_DELETE_CHILD,
            write_sid,
        );
    if already {
        free_descriptor(descriptor);
        return Ok(());
    }

    let entries = [
        explicit_access(
            world,
            DENY_ACCESS,
            FILE_DELETE_CHILD,
            CONTAINER_INHERIT_ACE.0 as u8,
        ),
        // Without this the write SID could delete a protected child through
        // the workspace's delete-child right, bypassing the child's DELETE deny.
        explicit_access(
            write_sid,
            DENY_ACCESS,
            FILE_DELETE_CHILD,
            CONTAINER_INHERIT_ACE.0 as u8,
        ),
        explicit_access(
            write_sid,
            GRANT_ACCESS,
            GRANT_MASK,
            SUB_CONTAINERS_AND_OBJECTS_INHERIT.0 as u8,
        ),
    ];
    let mut new_acl: *mut ACL = std::ptr::null_mut();
    // SAFETY: entries and the current DACL are valid for the merge.
    let merge =
        unsafe { SetEntriesInAclW(Some(&entries), Some(old_acl.cast_const()), &mut new_acl) };
    if merge.0 != 0 {
        free_descriptor(descriptor);
        return Err(win32("SetEntriesInAclW", merge));
    }
    free_descriptor(descriptor);

    // SAFETY: new_acl is valid and the path is NUL-terminated.
    let applied = unsafe {
        SetNamedSecurityInfoW(
            PCWSTR(wide.as_ptr()),
            windows::Win32::Security::Authorization::SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(new_acl.cast_const()),
            None,
        )
    };
    free_acl(new_acl);
    if applied.0 != 0 {
        return Err(win32("SetNamedSecurityInfoW", applied));
    }
    Ok(())
}

fn set_low_label(path: &Path) -> Result<()> {
    let low = crate::sid::well_known(WinLowLabelSid)?;
    let result = (|| -> Result<()> {
        if label_present(path, low) {
            return Ok(());
        }
        let mut outcome = apply_low_label(path, low);
        // A label lives in the SACL and needs WRITE_OWNER; a workspace that
        // grants only modify inherits no WRITE_OWNER. The owner can add it.
        if matches!(&outcome, Err((5, _))) {
            let user = crate::token::current_user_sid()?;
            let granted = grant_write_owner(path, user);
            crate::sid::free(user);
            granted?;
            outcome = apply_low_label(path, low);
        }
        match outcome {
            Ok(()) => Ok(()),
            Err((code, message)) if code != 0 => Err(anyhow!(
                "SetNamedSecurityInfoW(label) failed: code {code}: {message}"
            )),
            Err((_, message)) => Err(anyhow!("{message}")),
        }
    })();
    crate::sid::free(low);
    result
}

fn label_present(path: &Path, low: PSID) -> bool {
    const SYSTEM_MANDATORY_LABEL_ACE_TYPE: u32 = 0x11;
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut label_acl: *mut ACL = std::ptr::null_mut();
    let mut descriptor = PSECURITY_DESCRIPTOR(std::ptr::null_mut());
    // SAFETY: the path is NUL-terminated and every output pointer is valid.
    let status = unsafe {
        GetNamedSecurityInfoW(
            PCWSTR(wide.as_ptr()),
            SE_FILE_OBJECT,
            LABEL_SECURITY_INFORMATION,
            None,
            None,
            None,
            Some(&mut label_acl),
            &mut descriptor,
        )
    };
    if status.0 != 0 {
        return false;
    }
    let present = !label_acl.is_null()
        && has_exact(
            label_acl,
            SYSTEM_MANDATORY_LABEL_ACE_TYPE,
            (CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE).0 as u8,
            SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
            low,
        );
    free_descriptor(descriptor);
    present
}

fn apply_low_label(path: &Path, low: PSID) -> std::result::Result<(), (u32, String)> {
    // SAFETY: low is a valid well-known SID.
    let sid_len = unsafe { windows::Win32::Security::GetLengthSid(low) } as usize;
    if sid_len == 0 {
        return Err((0, "GetLengthSid(Low) returned 0".to_string()));
    }
    let size = std::mem::size_of::<ACL>() + std::mem::size_of::<SYSTEM_MANDATORY_LABEL_ACE>()
        - std::mem::size_of::<u32>()
        + sid_len;
    // SAFETY: LocalAlloc returns zeroed storage of the requested size.
    let storage = unsafe { LocalAlloc(LPTR, size) }
        .map_err(|error| (error.code().0 as u32, "LocalAlloc(label ACL)".to_string()))?;
    let acl = storage.0.cast::<ACL>();
    let applied = (|| -> std::result::Result<(), (u32, String)> {
        // SAFETY: acl points to `size` writable bytes.
        unsafe { InitializeAcl(acl, size as u32, ACL_REVISION) }
            .map_err(|error| (error.code().0 as u32, "InitializeAcl(label)".to_string()))?;
        // SAFETY: the ACL has room for the mandatory ACE plus the SID.
        unsafe {
            AddMandatoryAce(
                acl,
                ACL_REVISION,
                CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE,
                SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
                low,
            )
        }
        .map_err(|error| (error.code().0 as u32, "AddMandatoryAce".to_string()))?;
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: the path is NUL-terminated and acl is a valid label ACL.
        let applied = unsafe {
            SetNamedSecurityInfoW(
                PCWSTR(wide.as_ptr()),
                SE_FILE_OBJECT,
                LABEL_SECURITY_INFORMATION,
                None,
                None,
                None,
                Some(acl.cast_const()),
            )
        };
        if applied.0 != 0 {
            return Err((applied.0, "SetNamedSecurityInfoW(label)".to_string()));
        }
        Ok(())
    })();
    // SAFETY: storage came from LocalAlloc.
    unsafe {
        let _ = LocalFree(Some(HLOCAL(storage.0)));
    }
    applied
}

fn grant_write_owner(path: &Path, user: PSID) -> Result<()> {
    const WRITE_OWNER: u32 = 0x0008_0000;
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut old_acl: *mut ACL = std::ptr::null_mut();
    let mut descriptor = PSECURITY_DESCRIPTOR(std::ptr::null_mut());
    // SAFETY: the path is NUL-terminated and every output pointer is valid.
    let status = unsafe {
        GetNamedSecurityInfoW(
            PCWSTR(wide.as_ptr()),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(&mut old_acl),
            None,
            &mut descriptor,
        )
    };
    if status.0 != 0 {
        return Err(win32("GetNamedSecurityInfoW(owner)", status));
    }
    let already =
        !old_acl.is_null() && has_exact(old_acl, ACCESS_ALLOWED_ACE_TYPE, 0, WRITE_OWNER, user);
    if already {
        free_descriptor(descriptor);
        return Ok(());
    }
    let entries = [explicit_access(user, GRANT_ACCESS, WRITE_OWNER, 0)];
    let mut new_acl: *mut ACL = std::ptr::null_mut();
    // SAFETY: entries and the current DACL are valid for the merge.
    let merge =
        unsafe { SetEntriesInAclW(Some(&entries), Some(old_acl.cast_const()), &mut new_acl) };
    free_descriptor(descriptor);
    if merge.0 != 0 {
        return Err(win32("SetEntriesInAclW(owner)", merge));
    }
    // SAFETY: new_acl is valid and the path is NUL-terminated.
    let applied = unsafe {
        SetNamedSecurityInfoW(
            PCWSTR(wide.as_ptr()),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(new_acl.cast_const()),
            None,
        )
    };
    free_acl(new_acl);
    if applied.0 != 0 {
        return Err(win32("SetNamedSecurityInfoW(owner)", applied));
    }
    Ok(())
}

pub fn deny_write(path: &Path, write_sid: PSID) -> Result<()> {
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut old_acl: *mut ACL = std::ptr::null_mut();
    let mut descriptor = PSECURITY_DESCRIPTOR(std::ptr::null_mut());
    // SAFETY: the path is NUL-terminated and every output pointer is valid.
    let status = unsafe {
        GetNamedSecurityInfoW(
            PCWSTR(wide.as_ptr()),
            windows::Win32::Security::Authorization::SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(&mut old_acl),
            None,
            &mut descriptor,
        )
    };
    if status.0 != 0 {
        return Err(win32("GetNamedSecurityInfoW", status));
    }
    let already = !old_acl.is_null()
        && has_exact(
            old_acl,
            ACCESS_DENIED_ACE_TYPE,
            SUB_CONTAINERS_AND_OBJECTS_INHERIT.0 as u8,
            DENY_WRITE_MASK,
            write_sid,
        );
    if already {
        free_descriptor(descriptor);
        return Ok(());
    }
    let entries = [explicit_access(
        write_sid,
        DENY_ACCESS,
        DENY_WRITE_MASK,
        SUB_CONTAINERS_AND_OBJECTS_INHERIT.0 as u8,
    )];
    let mut new_acl: *mut ACL = std::ptr::null_mut();
    // SAFETY: entries and the current DACL are valid for the merge.
    let merge =
        unsafe { SetEntriesInAclW(Some(&entries), Some(old_acl.cast_const()), &mut new_acl) };
    free_descriptor(descriptor);
    if merge.0 != 0 {
        return Err(win32("SetEntriesInAclW", merge));
    }
    // SAFETY: new_acl is valid and the path is NUL-terminated.
    let applied = unsafe {
        SetNamedSecurityInfoW(
            PCWSTR(wide.as_ptr()),
            windows::Win32::Security::Authorization::SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(new_acl.cast_const()),
            None,
        )
    };
    free_acl(new_acl);
    if applied.0 != 0 {
        return Err(win32("SetNamedSecurityInfoW", applied));
    }
    Ok(())
}

fn explicit_access(
    sid: PSID,
    mode: windows::Win32::Security::Authorization::ACCESS_MODE,
    mask: u32,
    inheritance: u8,
) -> EXPLICIT_ACCESS_W {
    EXPLICIT_ACCESS_W {
        grfAccessPermissions: mask,
        grfAccessMode: mode,
        grfInheritance: windows::Win32::Security::ACE_FLAGS(inheritance as u32),
        Trustee: TRUSTEE_W {
            pMultipleTrustee: std::ptr::null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_UNKNOWN,
            ptstrName: PWSTR(sid.0.cast()),
        },
    }
}

fn has_exact(acl: *const ACL, ace_type: u32, flags: u8, mask: u32, sid: PSID) -> bool {
    let count = unsafe { (*acl).AceCount };
    for index in 0..count as u32 {
        let mut ace = std::ptr::null_mut();
        // SAFETY: the ACL is valid and index is within AceCount.
        if unsafe { GetAce(acl, index, &mut ace) }.is_err() || ace.is_null() {
            return false;
        }
        // SAFETY: every ACE starts with ACE_HEADER; allowed/denied share layout.
        let header = unsafe { &*(ace as *const ACE_HEADER) };
        if header.AceType as u32 != ace_type || header.AceFlags & flags != flags {
            continue;
        }
        let allowed = unsafe { &*(ace as *const ACCESS_ALLOWED_ACE) };
        if allowed.Mask != mask {
            continue;
        }
        let ace_sid = PSID(&allowed.SidStart as *const _ as *mut c_void);
        // SAFETY: the ACE embeds a valid SID after the mask.
        if unsafe { EqualSid(ace_sid, sid) }.is_ok() {
            return true;
        }
    }
    false
}

fn free_descriptor(descriptor: PSECURITY_DESCRIPTOR) {
    if !descriptor.0.is_null() {
        // SAFETY: the descriptor came from GetNamedSecurityInfoW.
        unsafe {
            let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        }
    }
}

fn free_acl(acl: *mut ACL) {
    if !acl.is_null() {
        // SAFETY: ACL allocations in this module use LocalAlloc.
        unsafe {
            let _ = LocalFree(Some(HLOCAL(acl.cast())));
        }
    }
}
