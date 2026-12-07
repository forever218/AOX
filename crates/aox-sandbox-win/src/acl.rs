use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Result};
use sha2::{Digest, Sha256};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{LocalFree, HLOCAL};
use windows::Win32::Security::Authorization::{
    GetNamedSecurityInfoW, SetEntriesInAclW, SetNamedSecurityInfoW, EXPLICIT_ACCESS_W,
    GRANT_ACCESS, NO_MULTIPLE_TRUSTEE, SE_FILE_OBJECT, TRUSTEE_IS_SID, TRUSTEE_IS_UNKNOWN,
    TRUSTEE_W,
};
use windows::Win32::Security::{
    AddAce, AddMandatoryAce, EqualSid, GetAce, InitializeAcl, WinLowLabelSid, WinMediumLabelSid,
    ACCESS_ALLOWED_ACE, ACE_FLAGS, ACE_HEADER, ACL, ACL_REVISION, CONTAINER_INHERIT_ACE,
    DACL_SECURITY_INFORMATION, INHERIT_ONLY_ACE, LABEL_SECURITY_INFORMATION, OBJECT_INHERIT_ACE,
    PSECURITY_DESCRIPTOR, PSID, SUB_CONTAINERS_AND_OBJECTS_INHERIT, SYSTEM_MANDATORY_LABEL_ACE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, LockFileEx, UnlockFileEx, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ,
    FILE_GENERIC_WRITE, FILE_SHARE_READ, FILE_SHARE_WRITE, LOCKFILE_EXCLUSIVE_LOCK, OPEN_ALWAYS,
};
use windows::Win32::System::Memory::{LocalAlloc, LPTR};
use windows::Win32::System::SystemServices::{
    ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE, SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
};
use windows::Win32::System::IO::OVERLAPPED;

use crate::win::{win32, Handle};

const GRANT_MASK: u32 = 0x0011_0156;
// FILE_GENERIC_WRITE | DELETE | FILE_DELETE_CHILD. DELETE prevents renaming or
// removing a protected path directly; FILE_DELETE_CHILD prevents deleting its
// children through the parent's delete-child right.
const DENY_WRITE_MASK: u32 = 0x0013_0156;
const FILE_DELETE_CHILD: u32 = 0x40;
const DENY_ACCESS: windows::Win32::Security::Authorization::ACCESS_MODE =
    windows::Win32::Security::Authorization::ACCESS_MODE(3);

struct OwnedDescriptor(PSECURITY_DESCRIPTOR);

impl Drop for OwnedDescriptor {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            // SAFETY: the descriptor came from GetNamedSecurityInfoW.
            unsafe {
                let _ = LocalFree(Some(HLOCAL(self.0 .0)));
            }
        }
    }
}

struct OwnedAcl(*mut ACL);

impl Drop for OwnedAcl {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: ACL allocations in this module come from LocalAlloc/SetEntriesInAclW.
            unsafe {
                let _ = LocalFree(Some(HLOCAL(self.0.cast())));
            }
        }
    }
}

struct FileLockGuard {
    handle: Handle,
    overlapped: OVERLAPPED,
}

impl Drop for FileLockGuard {
    fn drop(&mut self) {
        // SAFETY: `handle` is valid and `overlapped` matches the LockFileEx range.
        unsafe {
            let _ = UnlockFileEx(self.handle.raw(), None, 1, 0, &mut self.overlapped);
        }
    }
}

fn lock_root() -> PathBuf {
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(local).join("Temp").join("aox-acl-locks");
    }
    std::env::temp_dir().join("aox-acl-locks")
}

fn lock_file_path(path: &Path) -> PathBuf {
    let normalized = path.to_string_lossy().to_ascii_lowercase();
    let digest = Sha256::digest(normalized.as_bytes());
    let hex: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    lock_root().join(format!("{hex}.lock"))
}

fn label_stamp_path(root: &Path) -> PathBuf {
    let normalized = root.to_string_lossy().to_ascii_lowercase();
    let digest = Sha256::digest(normalized.as_bytes());
    let hex: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    lock_root().join(format!("{hex}.v2.labeled"))
}

fn inheritance_flags_for(path: &Path) -> ACE_FLAGS {
    if path.is_dir() {
        CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE
    } else {
        ACE_FLAGS(0)
    }
}

fn with_path_lock<T>(path: &Path, action: impl FnOnce() -> Result<T>) -> Result<T> {
    let lock_path = lock_file_path(path);
    if let Some(parent) = lock_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let wide: Vec<u16> = lock_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `wide` is NUL-terminated; omitting FILE_SHARE_DELETE prevents
    // concurrent processes from unlinking the lock file out from under holders.
    let raw = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    }
    .map_err(|error| anyhow!("CreateFileW(lock {}) failed: {error}", lock_path.display()))?;
    let handle = Handle::new(raw)?;
    let mut overlapped = OVERLAPPED::default();
    // SAFETY: `handle` is valid and synchronous; `overlapped` is zeroed at offset 0.
    unsafe {
        LockFileEx(
            handle.raw(),
            LOCKFILE_EXCLUSIVE_LOCK,
            None,
            1,
            0,
            &mut overlapped,
        )
    }
    .map_err(|error| anyhow!("LockFileEx({}) failed: {error}", lock_path.display()))?;
    let _guard = FileLockGuard { handle, overlapped };
    action()
}

pub fn grant_write(path: &Path, write_sid: PSID, world: PSID) -> Result<()> {
    with_path_lock(path, || grant_write_locked(path, write_sid, world))
}

fn grant_write_locked(path: &Path, write_sid: PSID, world: PSID) -> Result<()> {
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
        return Err(win32("GetNamedSecurityInfoW", status));
    }
    let descriptor = OwnedDescriptor(descriptor);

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
        return Err(win32("SetEntriesInAclW", merge));
    }
    let new_acl = OwnedAcl(new_acl);
    drop(descriptor);

    // SAFETY: new_acl is valid and the path is NUL-terminated.
    let applied = unsafe {
        SetNamedSecurityInfoW(
            PCWSTR(wide.as_ptr()),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(new_acl.0.cast_const()),
            None,
        )
    };
    if applied.0 != 0 {
        return Err(win32("SetNamedSecurityInfoW", applied));
    }
    Ok(())
}

pub fn set_medium_label(path: &Path) -> Result<()> {
    let medium = crate::sid::well_known(WinMediumLabelSid)?;
    with_path_lock(path, || set_mandatory_label(path, medium.as_psid()))
}

pub fn ensure_low_label(path: &Path) -> Result<()> {
    let low = crate::sid::well_known(WinLowLabelSid)?;
    with_path_lock(path, || set_mandatory_label(path, low.as_psid()))
}

/// Protect a control path (`.aox`, `.git` file, `.git/config`, `.git/hooks`) by
/// denying write/delete for the sandbox write SID and pinning it to Medium IL.
pub fn protect_path(path: &Path, write_sid: PSID) -> Result<()> {
    deny_write(path, write_sid)?;
    set_medium_label(path)?;
    if path.is_dir() {
        let medium = crate::sid::well_known(WinMediumLabelSid)?;
        ensure_medium_children(path, medium.as_psid(), 0);
    }
    Ok(())
}

fn ensure_medium_children(dir: &Path, medium: PSID, depth: usize) {
    if depth >= 3 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if crate::is_reparse_path(&path) {
            continue;
        }
        if !label_present(&path, medium) {
            let _ = set_mandatory_label(&path, medium);
        }
        if entry.file_type().is_ok_and(|ft| ft.is_dir()) {
            ensure_medium_children(&path, medium, depth + 1);
        }
    }
}

/// Remove a stale explicit `DENY_WRITE_MASK` ACE for `write_sid` from `path`.
/// Used to self-heal `.git` directories previously locked as a whole by older
/// sandbox runner versions so normal git operations work while `.git/config`
/// and `.git/hooks` remain protected.
pub fn remove_deny_write(path: &Path, write_sid: PSID) -> Result<()> {
    with_path_lock(path, || remove_deny_write_locked(path, write_sid))
}

fn remove_deny_write_locked(path: &Path, write_sid: PSID) -> Result<()> {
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
        return Err(win32("GetNamedSecurityInfoW", status));
    }
    let descriptor = OwnedDescriptor(descriptor);
    if old_acl.is_null() {
        return Ok(());
    }
    let flags = inheritance_flags_for(path).0 as u8;
    if !has_exact(
        old_acl,
        ACCESS_DENIED_ACE_TYPE,
        flags,
        DENY_WRITE_MASK,
        write_sid,
    ) {
        return Ok(());
    }
    // SAFETY: `old_acl` is non-null and owned by `descriptor`.
    let acl_size = unsafe { (*old_acl).AclSize } as usize;
    let ace_count = unsafe { (*old_acl).AceCount } as u32;
    let storage = unsafe { LocalAlloc(LPTR, acl_size) }
        .map_err(|error| anyhow!("LocalAlloc(filtered DACL) failed: {error}"))?;
    let new_acl = OwnedAcl(storage.0.cast::<ACL>());
    // SAFETY: `new_acl` points to `acl_size` writable bytes.
    unsafe { InitializeAcl(new_acl.0, acl_size as u32, ACL_REVISION) }
        .map_err(|error| anyhow!("InitializeAcl(filtered DACL) failed: {error}"))?;
    for index in 0..ace_count {
        let mut ace = std::ptr::null_mut();
        // SAFETY: `old_acl` is valid and `index` is within `AceCount`.
        if unsafe { GetAce(old_acl, index, &mut ace) }.is_err() || ace.is_null() {
            return Err(anyhow!("GetAce({index}) failed while filtering DACL"));
        }
        // SAFETY: every ACE begins with ACE_HEADER.
        let header = unsafe { &*(ace as *const ACE_HEADER) };
        let is_target_deny = header.AceType as u32 == ACCESS_DENIED_ACE_TYPE
            && (header.AceFlags & INHERIT_ONLY_ACE.0 as u8) == 0
            && (header.AceFlags & flags) == flags
            && {
                let denied = unsafe { &*(ace as *const ACCESS_ALLOWED_ACE) };
                let ace_sid = PSID(&denied.SidStart as *const _ as *mut c_void);
                denied.Mask == DENY_WRITE_MASK && unsafe { EqualSid(ace_sid, write_sid) }.is_ok()
            };
        if is_target_deny {
            continue;
        }
        // SAFETY: `ace` points to `header.AceSize` valid bytes inside `old_acl`.
        unsafe {
            AddAce(
                new_acl.0,
                ACL_REVISION,
                u32::MAX,
                ace.cast_const(),
                u32::from(header.AceSize),
            )
        }
        .map_err(|error| anyhow!("AddAce({index}) failed while filtering DACL: {error}"))?;
    }
    drop(descriptor);
    // SAFETY: `new_acl` is a valid DACL and `wide` is NUL-terminated.
    let applied = unsafe {
        SetNamedSecurityInfoW(
            PCWSTR(wide.as_ptr()),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(new_acl.0.cast_const()),
            None,
        )
    };
    if applied.0 != 0 {
        return Err(win32("SetNamedSecurityInfoW", applied));
    }
    Ok(())
}

pub fn ensure_subtree_low_labels(root: &Path, cwd: Option<&Path>, write_sid: PSID) -> Result<()> {
    let low = crate::sid::well_known(WinLowLabelSid)?;
    let low_psid = low.as_psid();
    let stamp = label_stamp_path(root);
    if !stamp.exists() {
        let _ = with_path_lock(root, || {
            if !stamp.exists() {
                apply_low_label_recursive(root, root, low_psid, write_sid);
                if let Some(parent) = stamp.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::write(&stamp, b"v2\n");
            }
            Ok(())
        });
    }
    if let Some(cwd) = cwd {
        ensure_cwd_chain_low_label(root, cwd, low_psid, write_sid);
    }
    ensure_hot_low_labels(root, root, low_psid, write_sid, 0);
    Ok(())
}

fn is_aox_dir_name(name: &std::ffi::OsStr) -> bool {
    name.to_str()
        .is_some_and(|text| text.eq_ignore_ascii_case(".aox"))
}

fn is_git_name(name: &std::ffi::OsStr) -> bool {
    name.to_str()
        .is_some_and(|text| text.eq_ignore_ascii_case(".git"))
}

fn is_git_protected_child(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|text| {
        text.eq_ignore_ascii_case("config") || text.eq_ignore_ascii_case("hooks")
    })
}

fn is_node_modules_name(name: &std::ffi::OsStr) -> bool {
    name.to_str()
        .is_some_and(|text| text.eq_ignore_ascii_case("node_modules"))
}

fn is_node_modules_cache_dir(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|text| {
        matches!(
            text.to_ascii_lowercase().as_str(),
            ".cache" | ".vite" | ".vitepress" | ".bin" | ".tmp"
        )
    })
}

fn is_heavy_skipped_dir(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|text| {
        matches!(
            text.to_ascii_lowercase().as_str(),
            "target" | ".venv" | ".hg" | ".svn"
        )
    })
}

fn ensure_path_low_label_fast(path: &Path, low: PSID) {
    if !label_present(path, low) {
        let _ = set_mandatory_label(path, low);
    }
}

fn apply_git_low_labels(root: &Path, git_dir: &Path, low: PSID) {
    ensure_path_low_label_fast(git_dir, low);
    let Ok(entries) = std::fs::read_dir(git_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if is_git_protected_child(&name) {
            continue;
        }
        let path = entry.path();
        if crate::is_reparse_path(&path) || !path.starts_with(root) {
            continue;
        }
        ensure_path_low_label_fast(&path, low);
        if entry.file_type().is_ok_and(|ft| ft.is_dir()) {
            apply_git_low_labels_inner(root, &path, low);
        }
    }
}

fn apply_git_low_labels_inner(root: &Path, dir: &Path, low: PSID) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if crate::is_reparse_path(&path) || !path.starts_with(root) {
            continue;
        }
        ensure_path_low_label_fast(&path, low);
        if entry.file_type().is_ok_and(|ft| ft.is_dir()) {
            apply_git_low_labels_inner(root, &path, low);
        }
    }
}

fn label_node_modules(root: &Path, nm_dir: &Path, low: PSID, write_sid: PSID) {
    ensure_path_low_label_fast(nm_dir, low);
    let Ok(entries) = std::fs::read_dir(nm_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        if crate::is_reparse_path(&path) || !path.starts_with(root) {
            continue;
        }
        if file_type.is_file() {
            ensure_path_low_label_fast(&path, low);
        } else if file_type.is_dir() && is_node_modules_cache_dir(&entry.file_name()) {
            apply_low_label_recursive(root, &path, low, write_sid);
        }
    }
}

fn apply_low_label_recursive(root: &Path, dir: &Path, low: PSID, write_sid: PSID) {
    if crate::is_reparse_path(dir) || !dir.starts_with(root) {
        return;
    }
    ensure_path_low_label_fast(dir, low);
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let name = entry.file_name();
        let path = entry.path();
        if crate::is_reparse_path(&path) || !path.starts_with(root) {
            continue;
        }
        if is_aox_dir_name(&name) {
            continue;
        }
        if is_git_name(&name) {
            if file_type.is_dir() {
                let _ = remove_deny_write(&path, write_sid);
                apply_git_low_labels(root, &path, low);
            }
            continue;
        }
        if file_type.is_dir() {
            if is_node_modules_name(&name) {
                label_node_modules(root, &path, low, write_sid);
                continue;
            }
            if is_heavy_skipped_dir(&name) {
                continue;
            }
            apply_low_label_recursive(root, &path, low, write_sid);
        } else if file_type.is_file() {
            ensure_path_low_label_fast(&path, low);
        }
    }
}

fn ensure_cwd_chain_low_label(root: &Path, cwd: &Path, low: PSID, write_sid: PSID) {
    let Ok(rel) = cwd.strip_prefix(root) else {
        return;
    };
    let mut current = root.to_path_buf();
    let mut in_git = false;
    for component in rel.components() {
        let std::path::Component::Normal(name) = component else {
            return;
        };
        if is_aox_dir_name(name) || (in_git && is_git_protected_child(name)) {
            return;
        }
        current.push(name);
        if crate::is_reparse_path(&current) {
            return;
        }
        if is_git_name(name) {
            if !current.is_dir() {
                return;
            }
            in_git = true;
            let _ = remove_deny_write(&current, write_sid);
        }
        if !label_present(&current, low) {
            let _ = with_path_lock(&current, || set_mandatory_label(&current, low));
        }
    }
}

fn ensure_hot_low_labels(root: &Path, dir: &Path, low: PSID, write_sid: PSID, depth: usize) {
    if depth >= 4 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() || file_type.is_symlink() {
            continue;
        }
        let name = entry.file_name();
        if is_aox_dir_name(&name) || is_heavy_skipped_dir(&name) {
            continue;
        }
        let path = entry.path();
        if crate::is_reparse_path(&path) || !path.starts_with(root) {
            continue;
        }
        if is_git_name(&name) {
            if depth <= 2 {
                let _ = remove_deny_write(&path, write_sid);
                if !label_present(&path, low) {
                    apply_git_low_labels(root, &path, low);
                }
            }
            continue;
        }
        if is_node_modules_name(&name) {
            if !label_present(&path, low) {
                label_node_modules(root, &path, low, write_sid);
            } else {
                for cache in [".cache", ".vite", ".vitepress", ".tmp"] {
                    let sub = path.join(cache);
                    if sub.is_dir() && !crate::is_reparse_path(&sub) && !label_present(&sub, low) {
                        apply_low_label_recursive(root, &sub, low, write_sid);
                    }
                }
            }
            continue;
        }
        if !label_present(&path, low) {
            // Newly moved-in or extracted directory: label its entire subtree.
            apply_low_label_recursive(root, &path, low, write_sid);
        } else {
            ensure_hot_low_labels(root, &path, low, write_sid, depth + 1);
        }
    }
}

fn set_low_label(path: &Path) -> Result<()> {
    let low = crate::sid::well_known(WinLowLabelSid)?;
    set_mandatory_label(path, low.as_psid())
}

fn set_mandatory_label(path: &Path, level_sid: PSID) -> Result<()> {
    if label_present(path, level_sid) {
        return Ok(());
    }
    let mut outcome = apply_low_label(path, level_sid);
    // A label lives in the SACL and needs WRITE_OWNER; a workspace that
    // grants only modify inherits no WRITE_OWNER. The owner can add it.
    if matches!(&outcome, Err((5, _))) {
        let user = crate::token::current_user_sid()?;
        grant_write_owner(path, user.as_psid())?;
        outcome = apply_low_label(path, level_sid);
    }
    match outcome {
        Ok(()) => Ok(()),
        Err((code, message)) if code != 0 => Err(anyhow!(
            "SetNamedSecurityInfoW(label) failed: code {code}: {message}"
        )),
        Err((_, message)) => Err(anyhow!("{message}")),
    }
}

fn label_present(path: &Path, level: PSID) -> bool {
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
    let _descriptor = OwnedDescriptor(descriptor);
    let flags = inheritance_flags_for(path).0 as u8;
    !label_acl.is_null()
        && has_exact(
            label_acl,
            SYSTEM_MANDATORY_LABEL_ACE_TYPE,
            flags,
            SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
            level,
        )
}

fn apply_low_label(path: &Path, level: PSID) -> std::result::Result<(), (u32, String)> {
    // SAFETY: level is a valid well-known SID.
    let sid_len = unsafe { windows::Win32::Security::GetLengthSid(level) } as usize;
    if sid_len == 0 {
        return Err((0, "GetLengthSid(label) returned 0".to_string()));
    }
    let size = std::mem::size_of::<ACL>() + std::mem::size_of::<SYSTEM_MANDATORY_LABEL_ACE>()
        - std::mem::size_of::<u32>()
        + sid_len;
    // SAFETY: LocalAlloc returns zeroed storage of the requested size.
    let storage = unsafe { LocalAlloc(LPTR, size) }
        .map_err(|error| (error.code().0 as u32, "LocalAlloc(label ACL)".to_string()))?;
    let acl = OwnedAcl(storage.0.cast::<ACL>());
    // SAFETY: acl points to `size` writable bytes.
    unsafe { InitializeAcl(acl.0, size as u32, ACL_REVISION) }
        .map_err(|error| (error.code().0 as u32, "InitializeAcl(label)".to_string()))?;
    let flags = inheritance_flags_for(path);
    // SAFETY: the ACL has room for the mandatory ACE plus the SID.
    unsafe {
        AddMandatoryAce(
            acl.0,
            ACL_REVISION,
            flags,
            SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
            level,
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
            Some(acl.0.cast_const()),
        )
    };
    if applied.0 != 0 {
        return Err((applied.0, "SetNamedSecurityInfoW(label)".to_string()));
    }
    Ok(())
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
    let descriptor = OwnedDescriptor(descriptor);
    let already =
        !old_acl.is_null() && has_exact(old_acl, ACCESS_ALLOWED_ACE_TYPE, 0, WRITE_OWNER, user);
    if already {
        return Ok(());
    }
    let entries = [explicit_access(user, GRANT_ACCESS, WRITE_OWNER, 0)];
    let mut new_acl: *mut ACL = std::ptr::null_mut();
    // SAFETY: entries and the current DACL are valid for the merge.
    let merge =
        unsafe { SetEntriesInAclW(Some(&entries), Some(old_acl.cast_const()), &mut new_acl) };
    if merge.0 != 0 {
        return Err(win32("SetEntriesInAclW(owner)", merge));
    }
    let new_acl = OwnedAcl(new_acl);
    drop(descriptor);
    // SAFETY: new_acl is valid and the path is NUL-terminated.
    let applied = unsafe {
        SetNamedSecurityInfoW(
            PCWSTR(wide.as_ptr()),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(new_acl.0.cast_const()),
            None,
        )
    };
    if applied.0 != 0 {
        return Err(win32("SetNamedSecurityInfoW(owner)", applied));
    }
    Ok(())
}

pub fn deny_write(path: &Path, write_sid: PSID) -> Result<()> {
    with_path_lock(path, || deny_write_locked(path, write_sid))
}

fn deny_write_locked(path: &Path, write_sid: PSID) -> Result<()> {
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
        return Err(win32("GetNamedSecurityInfoW", status));
    }
    let descriptor = OwnedDescriptor(descriptor);
    let flags = inheritance_flags_for(path).0 as u8;
    let already = !old_acl.is_null()
        && has_exact(
            old_acl,
            ACCESS_DENIED_ACE_TYPE,
            flags,
            DENY_WRITE_MASK,
            write_sid,
        );
    if already {
        return Ok(());
    }
    let entries = [explicit_access(
        write_sid,
        DENY_ACCESS,
        DENY_WRITE_MASK,
        flags,
    )];
    let mut new_acl: *mut ACL = std::ptr::null_mut();
    // SAFETY: entries and the current DACL are valid for the merge.
    let merge =
        unsafe { SetEntriesInAclW(Some(&entries), Some(old_acl.cast_const()), &mut new_acl) };
    if merge.0 != 0 {
        return Err(win32("SetEntriesInAclW", merge));
    }
    let new_acl = OwnedAcl(new_acl);
    drop(descriptor);
    // SAFETY: new_acl is valid and the path is NUL-terminated.
    let applied = unsafe {
        SetNamedSecurityInfoW(
            PCWSTR(wide.as_ptr()),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(new_acl.0.cast_const()),
            None,
        )
    };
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
        if header.AceType as u32 != ace_type
            || (header.AceFlags & INHERIT_ONLY_ACE.0 as u8) != 0
            || header.AceFlags & flags != flags
        {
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

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Security::{AddAccessAllowedAceEx, WinWorldSid, ACE_FLAGS};

    #[test]
    fn has_exact_ignores_inherit_only_aces() {
        let sid = crate::sid::well_known(WinWorldSid).unwrap();
        let sid_len = unsafe { windows::Win32::Security::GetLengthSid(sid.as_psid()) } as usize;
        let size = std::mem::size_of::<ACL>() + std::mem::size_of::<ACCESS_ALLOWED_ACE>() + sid_len;
        let storage = unsafe { LocalAlloc(LPTR, size) }.unwrap();
        let acl = OwnedAcl(storage.0.cast::<ACL>());
        unsafe { InitializeAcl(acl.0, size as u32, ACL_REVISION) }.unwrap();
        unsafe {
            AddAccessAllowedAceEx(
                acl.0,
                ACL_REVISION,
                ACE_FLAGS((SUB_CONTAINERS_AND_OBJECTS_INHERIT | INHERIT_ONLY_ACE).0),
                GRANT_MASK,
                sid.as_psid(),
            )
        }
        .unwrap();
        assert!(!has_exact(
            acl.0.cast_const(),
            ACCESS_ALLOWED_ACE_TYPE,
            SUB_CONTAINERS_AND_OBJECTS_INHERIT.0 as u8,
            GRANT_MASK,
            sid.as_psid(),
        ));

        let storage2 = unsafe { LocalAlloc(LPTR, size) }.unwrap();
        let acl2 = OwnedAcl(storage2.0.cast::<ACL>());
        unsafe { InitializeAcl(acl2.0, size as u32, ACL_REVISION) }.unwrap();
        unsafe {
            AddAccessAllowedAceEx(
                acl2.0,
                ACL_REVISION,
                SUB_CONTAINERS_AND_OBJECTS_INHERIT,
                GRANT_MASK,
                sid.as_psid(),
            )
        }
        .unwrap();
        assert!(has_exact(
            acl2.0.cast_const(),
            ACCESS_ALLOWED_ACE_TYPE,
            SUB_CONTAINERS_AND_OBJECTS_INHERIT.0 as u8,
            GRANT_MASK,
            sid.as_psid(),
        ));
    }

    #[test]
    fn concurrent_grant_write_calls_serialize_cleanly() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("shared");
        std::fs::create_dir(&target).unwrap();
        let world = crate::sid::well_known(WinWorldSid).unwrap();
        let mut threads = Vec::new();
        for idx in 0..4 {
            let path = target.clone();
            let world_raw = world.as_psid().0 as usize;
            threads.push(std::thread::spawn(move || {
                let sid_str = crate::sid::write_sid(&path.join(format!("s{idx}")));
                let sid = crate::sid::from_string(&sid_str).unwrap();
                grant_write(&path, sid.as_psid(), PSID(world_raw as *mut c_void)).unwrap();
            }));
        }
        for thread in threads {
            thread.join().unwrap();
        }
    }
}
