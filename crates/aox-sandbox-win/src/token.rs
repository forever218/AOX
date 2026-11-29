use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;

use anyhow::{anyhow, Result};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Security::Authorization::{
    SetEntriesInAclW, EXPLICIT_ACCESS_W, GRANT_ACCESS, NO_MULTIPLE_TRUSTEE, TRUSTEE_IS_SID,
    TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
};
use windows::Win32::Security::{
    CopySid, CreateRestrictedToken, GetLengthSid, GetTokenInformation, ImpersonateLoggedOnUser,
    IsValidSid, RevertToSelf, SetTokenInformation, TokenDefaultDacl, TokenGroups,
    TokenIntegrityLevel, TokenUser, WinLowLabelSid, PSID, SID_AND_ATTRIBUTES, TOKEN_ADJUST_DEFAULT,
    TOKEN_ASSIGN_PRIMARY, TOKEN_DEFAULT_DACL, TOKEN_DUPLICATE, TOKEN_GROUPS, TOKEN_MANDATORY_LABEL,
    TOKEN_QUERY, TOKEN_USER,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_GENERIC_READ, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Memory::{LocalAlloc, LPTR};
use windows::Win32::System::SystemServices::{SE_GROUP_INTEGRITY, SE_GROUP_LOGON_ID};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use crate::win::Handle;

const FILE_ALL_ACCESS: u32 = 0x001F_01FF;

pub struct Token {
    handle: Handle,
}

impl Token {
    pub fn create(
        write_sids: &[PSID],
        world: PSID,
        default_sid: PSID,
        workspace: &std::path::Path,
    ) -> Result<Self> {
        let current = open_current()?;
        let logon = find_logon_sid(current.raw())?;
        let mut restricting = Vec::with_capacity(write_sids.len() + 2);
        restricting.push(SID_AND_ATTRIBUTES {
            Sid: logon,
            Attributes: 0,
        });
        restricting.push(SID_AND_ATTRIBUTES {
            Sid: world,
            Attributes: 0,
        });
        for sid in write_sids {
            restricting.push(SID_AND_ATTRIBUTES {
                Sid: *sid,
                Attributes: 0,
            });
        }

        let flags = windows::Win32::Security::DISABLE_MAX_PRIVILEGE
            | windows::Win32::Security::WRITE_RESTRICTED;
        let mut restricted = HANDLE::default();
        // SAFETY: every SID is valid for the duration of the call, and the
        // output handle is owned by the resulting Token.
        unsafe {
            CreateRestrictedToken(
                current.handle.raw(),
                flags,
                None,
                None,
                Some(&restricting),
                &mut restricted,
            )
        }
        .map_err(|error| anyhow!("CreateRestrictedToken failed: {error}"))?;
        let mut probe = HANDLE::default();
        // SAFETY: same contract as the token above; the probe only checks
        // whether this workspace is readable at low integrity.
        unsafe {
            CreateRestrictedToken(
                current.handle.raw(),
                flags,
                None,
                None,
                Some(&restricting),
                &mut probe,
            )
        }
        .map_err(|error| anyhow!("CreateRestrictedToken(probe) failed: {error}"))?;
        // SAFETY: both tokens copied the restricting SID list.
        unsafe {
            let _ = windows::Win32::Foundation::LocalFree(Some(
                windows::Win32::Foundation::HLOCAL(logon.0),
            ));
        }
        let probe = Self {
            handle: Handle::new(probe)?,
        };
        let low = crate::sid::well_known(WinLowLabelSid)?;
        let probe_low = probe.set_integrity(low);
        let readable = probe_low.is_ok() && probe.can_read_workspace(workspace).unwrap_or(false);
        crate::sid::free(low);
        drop(probe);

        let token = Self {
            handle: Handle::new(restricted)?,
        };
        token.set_default_dacl(default_sid)?;
        if readable {
            let low = crate::sid::well_known(WinLowLabelSid)?;
            let result = token.set_integrity(low);
            crate::sid::free(low);
            result?;
        }
        Ok(token)
    }

    fn can_read_workspace(&self, workspace: &std::path::Path) -> Result<bool> {
        let wide: Vec<u16> = workspace
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: the token is valid and the thread is reverted below.
        let impersonated = unsafe { ImpersonateLoggedOnUser(self.raw()) };
        if impersonated.is_err() {
            return Ok(false);
        }
        // SAFETY: the path is NUL-terminated; a directory needs the backup flag.
        let opened = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                FILE_GENERIC_READ.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                None,
            )
        };
        // SAFETY: balances ImpersonateLoggedOnUser.
        let _ = unsafe { RevertToSelf() };
        Ok(match opened {
            Ok(handle) => Handle::new(handle).is_ok(),
            Err(_) => false,
        })
    }

    pub fn raw(&self) -> HANDLE {
        self.handle.raw()
    }

    fn set_integrity(&self, level: PSID) -> Result<()> {
        // SAFETY: level is a valid well-known SID.
        let sid_len = unsafe { GetLengthSid(level) } as usize;
        if sid_len == 0 {
            return Err(anyhow!("GetLengthSid(Low) returned 0"));
        }
        let label_size = std::mem::size_of::<TOKEN_MANDATORY_LABEL>();
        let size = label_size + sid_len;
        let mut info = vec![0u8; size];
        // SAFETY: info is `label_size + sid_len` bytes.
        let sid_ptr = unsafe { info.as_mut_ptr().add(label_size) };
        let label = TOKEN_MANDATORY_LABEL {
            Label: SID_AND_ATTRIBUTES {
                Sid: PSID(sid_ptr.cast()),
                Attributes: SE_GROUP_INTEGRITY as u32,
            },
        };
        // SAFETY: info is large enough for the label and the SID; the SID bytes
        // are copied into the same buffer the label points at.
        unsafe {
            std::ptr::copy_nonoverlapping(
                &label as *const TOKEN_MANDATORY_LABEL as *const u8,
                info.as_mut_ptr(),
                label_size,
            );
            std::ptr::copy_nonoverlapping(
                level.0.cast::<u8>(),
                info.as_mut_ptr().add(label_size),
                sid_len,
            );
        }
        // SAFETY: info is a TOKEN_MANDATORY_LABEL followed by the SID it names.
        unsafe {
            SetTokenInformation(
                self.raw(),
                TokenIntegrityLevel,
                info.as_ptr().cast(),
                size as u32,
            )
        }
        .map_err(|error| anyhow!("SetTokenInformation(TokenIntegrityLevel) failed: {error}"))
    }

    fn set_default_dacl(&self, default_sid: PSID) -> Result<()> {
        let mut needed = 0u32;
        // SAFETY: the size query only writes `needed`.
        let _ = unsafe { GetTokenInformation(self.raw(), TokenDefaultDacl, None, 0, &mut needed) };
        if needed == 0 {
            return Err(anyhow!(
                "GetTokenInformation(TokenDefaultDacl) returned no size"
            ));
        }
        let mut buffer = vec![0u8; needed as usize];
        // SAFETY: buffer is `needed` bytes and the call writes at most that.
        unsafe {
            GetTokenInformation(
                self.raw(),
                TokenDefaultDacl,
                Some(buffer.as_mut_ptr().cast()),
                needed,
                &mut needed,
            )
        }
        .map_err(|error| anyhow!("GetTokenInformation(TokenDefaultDacl) failed: {error}"))?;
        // SAFETY: GetTokenInformation wrote a TOKEN_DEFAULT_DACL into the buffer.
        let current = unsafe { &*(buffer.as_ptr() as *const TOKEN_DEFAULT_DACL) };
        let entries = [explicit_access(default_sid, GRANT_ACCESS, FILE_ALL_ACCESS)];
        let mut new_acl = std::ptr::null_mut();
        // SAFETY: entries are valid for the call; current.DefaultDacl may be null.
        unsafe {
            SetEntriesInAclW(
                Some(&entries),
                Some(current.DefaultDacl.cast_const()),
                &mut new_acl,
            )
        }
        .ok()
        .map_err(|error| anyhow!("SetEntriesInAclW(default DACL) failed: {error}"))?;
        let info = TOKEN_DEFAULT_DACL {
            DefaultDacl: new_acl,
        };
        // SAFETY: the token accepts TOKEN_DEFAULT_DACL and copies the ACL.
        let result = unsafe {
            SetTokenInformation(
                self.raw(),
                TokenDefaultDacl,
                &info as *const _ as *const c_void,
                std::mem::size_of::<TOKEN_DEFAULT_DACL>() as u32,
            )
        };
        // SAFETY: SetEntriesInAclW allocated new_acl with LocalAlloc.
        unsafe {
            let _ = windows::Win32::Foundation::LocalFree(Some(
                windows::Win32::Foundation::HLOCAL(new_acl.cast()),
            ));
        }
        result.map_err(|error| anyhow!("SetTokenInformation(TokenDefaultDacl) failed: {error}"))
    }
}

pub fn current_user_sid() -> Result<PSID> {
    let current = open_current()?;
    let mut needed = 0u32;
    // SAFETY: the size query only writes `needed`.
    let _ = unsafe { GetTokenInformation(current.raw(), TokenUser, None, 0, &mut needed) };
    if needed == 0 {
        return Err(anyhow!("GetTokenInformation(TokenUser) returned no size"));
    }
    let mut buffer = vec![0u8; needed as usize];
    // SAFETY: buffer is `needed` bytes and the call writes at most that.
    unsafe {
        GetTokenInformation(
            current.raw(),
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            needed,
            &mut needed,
        )
    }
    .map_err(|error| anyhow!("GetTokenInformation(TokenUser) failed: {error}"))?;
    // SAFETY: GetTokenInformation wrote a TOKEN_USER into the buffer.
    let user = unsafe { &*(buffer.as_ptr() as *const TOKEN_USER) };
    let length = unsafe { GetLengthSid(user.User.Sid) };
    if length == 0 {
        return Err(anyhow!("GetLengthSid(TokenUser) returned 0"));
    }
    // SAFETY: LocalAlloc returns zeroed storage for the copy.
    let copy = unsafe { LocalAlloc(LPTR, length as usize) }
        .map_err(|error| anyhow!("LocalAlloc(user SID) failed: {error}"))?;
    let sid = PSID(copy.0);
    // SAFETY: destination is `length` bytes and the source SID is valid.
    unsafe { CopySid(length, sid, user.User.Sid) }
        .map_err(|error| anyhow!("CopySid(user SID) failed: {error}"))?;
    Ok(sid)
}

pub fn find_logon_sid(token: HANDLE) -> Result<PSID> {
    let mut needed = 0u32;
    // SAFETY: the size query only writes `needed`.
    let _ = unsafe { GetTokenInformation(token, TokenGroups, None, 0, &mut needed) };
    if needed == 0 {
        return Err(anyhow!("GetTokenInformation(TokenGroups) returned no size"));
    }
    let mut buffer = vec![0u8; needed as usize];
    // SAFETY: buffer is `needed` bytes and the call writes at most that.
    unsafe {
        GetTokenInformation(
            token,
            TokenGroups,
            Some(buffer.as_mut_ptr().cast()),
            needed,
            &mut needed,
        )
    }
    .map_err(|error| anyhow!("GetTokenInformation(TokenGroups) failed: {error}"))?;
    // SAFETY: GetTokenInformation wrote a TOKEN_GROUPS header into the buffer.
    let groups = unsafe { &*(buffer.as_ptr() as *const TOKEN_GROUPS) };
    for index in 0..groups.GroupCount as usize {
        // SAFETY: index is within GroupCount and the buffer contains the array.
        let group = unsafe { &*groups.Groups.as_ptr().add(index) };
        if (group.Attributes as i32) & SE_GROUP_LOGON_ID == 0 {
            continue;
        }
        if group.Sid.0.is_null() || !unsafe { IsValidSid(group.Sid) }.as_bool() {
            continue;
        }
        let length = unsafe { GetLengthSid(group.Sid) };
        if length == 0 {
            continue;
        }
        // SAFETY: LocalAlloc returns zeroed storage for the copy.
        let copy = unsafe { LocalAlloc(LPTR, length as usize) }
            .map_err(|error| anyhow!("LocalAlloc(logon SID) failed: {error}"))?;
        let sid = PSID(copy.0);
        // SAFETY: destination is `length` bytes and the source SID is valid.
        unsafe { CopySid(length, sid, group.Sid) }
            .map_err(|error| anyhow!("CopySid(logon SID) failed: {error}"))?;
        return Ok(sid);
    }
    Err(anyhow!("the current token carries no logon SID"))
}

fn open_current() -> Result<TokenHandle> {
    let mut handle = HANDLE::default();
    // SAFETY: the current process pseudo-handle is valid and the output is owned.
    unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ADJUST_DEFAULT | TOKEN_ASSIGN_PRIMARY,
            &mut handle,
        )
    }
    .map_err(|error| anyhow!("OpenProcessToken failed: {error}"))?;
    Ok(TokenHandle {
        handle: Handle::new(handle)?,
    })
}

struct TokenHandle {
    handle: Handle,
}

impl TokenHandle {
    fn raw(&self) -> HANDLE {
        self.handle.raw()
    }
}

fn explicit_access(
    sid: PSID,
    mode: windows::Win32::Security::Authorization::ACCESS_MODE,
    mask: u32,
) -> EXPLICIT_ACCESS_W {
    EXPLICIT_ACCESS_W {
        grfAccessPermissions: mask,
        grfAccessMode: mode,
        grfInheritance: windows::Win32::Security::SUB_CONTAINERS_AND_OBJECTS_INHERIT,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: std::ptr::null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_UNKNOWN,
            ptstrName: PWSTR(sid.0.cast()),
        },
    }
}
