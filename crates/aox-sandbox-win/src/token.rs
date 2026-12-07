use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Result};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{LocalFree, HANDLE, HLOCAL};
use windows::Win32::Security::Authorization::{
    SetEntriesInAclW, EXPLICIT_ACCESS_W, GRANT_ACCESS, NO_MULTIPLE_TRUSTEE, TRUSTEE_IS_SID,
    TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
};
use windows::Win32::Security::{
    CopySid, CreateRestrictedToken, GetLengthSid, GetTokenInformation, ImpersonateLoggedOnUser,
    IsValidSid, RevertToSelf, SetTokenInformation, TokenDefaultDacl, TokenGroups,
    TokenIntegrityLevel, TokenUser, WinLowLabelSid, WinWorldSid, ACL, LUA_TOKEN, PSID,
    SID_AND_ATTRIBUTES, TOKEN_ADJUST_DEFAULT, TOKEN_ASSIGN_PRIMARY, TOKEN_DEFAULT_DACL,
    TOKEN_DUPLICATE, TOKEN_GROUPS, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TOKEN_USER,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_GENERIC_READ, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Memory::{LocalAlloc, LPTR};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, GetThreadDesktop, GetUserObjectInformationW, OpenDesktopW, DESKTOP_CONTROL_FLAGS,
    DESKTOP_READOBJECTS, DESKTOP_WRITEOBJECTS, UOI_NAME,
};
use windows::Win32::System::SystemServices::{SE_GROUP_INTEGRITY, SE_GROUP_LOGON_ID};
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentThreadId, OpenProcessToken};

use crate::win::{Handle, OwnedSid};

const FILE_ALL_ACCESS: u32 = 0x001F_01FF;

pub struct Token {
    handle: Handle,
    desktop_override: Option<&'static str>,
}

struct OwnedAcl(*mut ACL);

impl Drop for OwnedAcl {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: SetEntriesInAclW allocated this ACL with LocalAlloc.
            unsafe {
                let _ = LocalFree(Some(HLOCAL(self.0.cast())));
            }
        }
    }
}

impl Token {
    pub fn create(
        write_sids: &[PSID],
        world: PSID,
        default_sid: PSID,
        workspace: &Path,
        temp: &Path,
        roots: &[PathBuf],
        workspace_write: bool,
    ) -> Result<Self> {
        let current = open_current()?;
        let logon = find_logon_sid(current.raw())?;
        let mut restricting = Vec::with_capacity(write_sids.len() + 2);
        restricting.push(SID_AND_ATTRIBUTES {
            Sid: logon.as_psid(),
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

        let restricted_flags = windows::Win32::Security::DISABLE_MAX_PRIVILEGE
            | windows::Win32::Security::WRITE_RESTRICTED;
        let mut probe_handle = HANDLE::default();
        // SAFETY: same contract as the token below; the probe only checks
        // whether the workspace and additional roots are readable at low integrity.
        unsafe {
            CreateRestrictedToken(
                current.handle.raw(),
                restricted_flags,
                None,
                None,
                Some(&restricting),
                &mut probe_handle,
            )
        }
        .map_err(|error| anyhow!("CreateRestrictedToken(probe) failed: {error}"))?;
        let probe = Self {
            handle: Handle::new(probe_handle)?,
            desktop_override: None,
        };
        let low = crate::sid::well_known(WinLowLabelSid)?;
        let readable = probe.set_integrity(low.as_psid()).is_ok()
            && probe.can_read_path(workspace).unwrap_or(false)
            && probe.can_read_path(temp).unwrap_or(false)
            && roots
                .iter()
                .all(|root| probe.can_read_path(root).unwrap_or(false));
        let current_desk_ok = readable && probe.can_access_current_desktop();
        let default_desk_ok =
            readable && !current_desk_ok && probe.can_access_desktop_named("Default");
        let use_low = readable && (current_desk_ok || default_desk_ok);
        drop(probe);

        let mut restricted = HANDLE::default();
        if workspace_write && use_low {
            drop(logon);
            // Intentional Windows npfs.sys workaround: CreateNamedPipeW(..., NULL)
            // used by Node.js/libuv uv_spawn assigns a hardcoded DACL that only
            // grants read to World/Anonymous and full access to the user SID,
            // ignoring TokenDefaultDacl. With Low integrity verified on workspace
            // and temp roots, MIC NO_WRITE_UP + LUA_TOKEN confines writes while
            // letting sandboxed processes open client ends of their own pipes.
            let lua_flags = windows::Win32::Security::DISABLE_MAX_PRIVILEGE | LUA_TOKEN;
            // SAFETY: current token is valid and restricted receives a new handle.
            unsafe {
                CreateRestrictedToken(
                    current.handle.raw(),
                    lua_flags,
                    None,
                    None,
                    None,
                    &mut restricted,
                )
            }
            .map_err(|error| anyhow!("CreateRestrictedToken(low-lua) failed: {error}"))?;
            let mut token = Self {
                handle: Handle::new(restricted)?,
                desktop_override: None,
            };
            token.set_integrity(low.as_psid())?;
            if default_desk_ok {
                token.desktop_override = Some("WinSta0\\Default");
            }
            return Ok(token);
        }

        // SAFETY: every SID in `restricting` (including `logon`) remains valid
        // for the duration of the call, and the output handle is wrapped in RAII.
        unsafe {
            CreateRestrictedToken(
                current.handle.raw(),
                restricted_flags,
                None,
                None,
                Some(&restricting),
                &mut restricted,
            )
        }
        .map_err(|error| anyhow!("CreateRestrictedToken failed: {error}"))?;
        drop(logon);
        let mut token = Self {
            handle: Handle::new(restricted)?,
            desktop_override: None,
        };
        token.set_default_dacl(default_sid)?;
        if use_low {
            token.set_integrity(low.as_psid())?;
            if default_desk_ok {
                token.desktop_override = Some("WinSta0\\Default");
            }
        }
        Ok(token)
    }

    fn can_read_path(&self, path: &Path) -> Result<bool> {
        let wide: Vec<u16> = path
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

    fn can_access_current_desktop(&self) -> bool {
        // SAFETY: GetCurrentThreadId and GetThreadDesktop take no pointers; the
        // returned handle is owned by the thread and must not be closed.
        let Ok(desktop) = (unsafe { GetThreadDesktop(GetCurrentThreadId()) }) else {
            return false;
        };
        let mut needed = 0u32;
        // SAFETY: size query writes only `needed`.
        let _ = unsafe {
            GetUserObjectInformationW(HANDLE(desktop.0), UOI_NAME, None, 0, Some(&mut needed))
        };
        if needed < 2 {
            return false;
        }
        let words = (needed as usize).div_ceil(std::mem::size_of::<u16>());
        let mut name = vec![0u16; words + 1];
        // SAFETY: `name` holds at least `needed` bytes plus a trailing NUL.
        let ok = unsafe {
            GetUserObjectInformationW(
                HANDLE(desktop.0),
                UOI_NAME,
                Some(name.as_mut_ptr().cast()),
                needed,
                Some(&mut needed),
            )
        };
        if ok.is_err() {
            return false;
        }
        self.can_open_desktop_wide(&name)
    }

    fn can_access_desktop_named(&self, name: &str) -> bool {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        self.can_open_desktop_wide(&wide)
    }

    fn can_open_desktop_wide(&self, wide_name: &[u16]) -> bool {
        // SAFETY: the token is valid and the thread is reverted below.
        if unsafe { ImpersonateLoggedOnUser(self.raw()) }.is_err() {
            return false;
        }
        // SAFETY: `wide_name` is NUL-terminated; any opened desktop handle is closed below.
        let opened = unsafe {
            OpenDesktopW(
                PCWSTR(wide_name.as_ptr()),
                DESKTOP_CONTROL_FLAGS::default(),
                false,
                DESKTOP_READOBJECTS.0 | DESKTOP_WRITEOBJECTS.0,
            )
        };
        // SAFETY: balances ImpersonateLoggedOnUser.
        let _ = unsafe { RevertToSelf() };
        match opened {
            Ok(handle) => {
                // SAFETY: OpenDesktopW returned a newly opened handle.
                let _ = unsafe { CloseDesktop(handle) };
                true
            }
            Err(_) => false,
        }
    }

    pub fn raw(&self) -> HANDLE {
        self.handle.raw()
    }

    pub fn desktop_override(&self) -> Option<&str> {
        self.desktop_override
    }

    fn set_integrity(&self, level: PSID) -> Result<()> {
        // SAFETY: level is a valid well-known SID.
        let sid_len = unsafe { GetLengthSid(level) } as usize;
        if sid_len == 0 {
            return Err(anyhow!("GetLengthSid(Low) returned 0"));
        }
        let label_size = std::mem::size_of::<TOKEN_MANDATORY_LABEL>();
        let size = label_size + sid_len;
        let words = size.div_ceil(std::mem::size_of::<u64>());
        let mut info = vec![0u64; words];
        let base = info.as_mut_ptr().cast::<u8>();
        // SAFETY: info is `words * 8 >= label_size + sid_len` bytes and 8-byte aligned.
        let sid_ptr = unsafe { base.add(label_size) };
        let label = TOKEN_MANDATORY_LABEL {
            Label: SID_AND_ATTRIBUTES {
                Sid: PSID(sid_ptr.cast()),
                Attributes: SE_GROUP_INTEGRITY as u32,
            },
        };
        // SAFETY: base is aligned and large enough for TOKEN_MANDATORY_LABEL + SID bytes.
        unsafe {
            std::ptr::write(base.cast::<TOKEN_MANDATORY_LABEL>(), label);
            std::ptr::copy_nonoverlapping(level.0.cast::<u8>(), sid_ptr, sid_len);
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
        if (needed as usize) < std::mem::size_of::<TOKEN_DEFAULT_DACL>() {
            return Err(anyhow!(
                "GetTokenInformation(TokenDefaultDacl) returned invalid size {needed}"
            ));
        }
        let words = (needed as usize).div_ceil(std::mem::size_of::<u64>());
        let mut buffer = vec![0u64; words];
        // SAFETY: buffer is 8-byte aligned and has at least `needed` bytes.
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
        // SAFETY: buffer contains a TOKEN_DEFAULT_DACL written by GetTokenInformation.
        let current =
            unsafe { std::ptr::read_unaligned(buffer.as_ptr().cast::<TOKEN_DEFAULT_DACL>()) };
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
        let new_acl = OwnedAcl(new_acl);
        let info = TOKEN_DEFAULT_DACL {
            DefaultDacl: new_acl.0,
        };
        // SAFETY: the token accepts TOKEN_DEFAULT_DACL and copies the ACL.
        unsafe {
            SetTokenInformation(
                self.raw(),
                TokenDefaultDacl,
                &info as *const _ as *const c_void,
                std::mem::size_of::<TOKEN_DEFAULT_DACL>() as u32,
            )
        }
        .map_err(|error| anyhow!("SetTokenInformation(TokenDefaultDacl) failed: {error}"))
    }
}

pub struct LowProbe {
    token: Token,
}

impl LowProbe {
    pub fn new() -> Result<Self> {
        let current = open_current()?;
        let logon = find_logon_sid(current.raw())?;
        let world = crate::sid::well_known(WinWorldSid)?;
        let restricting = [
            SID_AND_ATTRIBUTES {
                Sid: logon.as_psid(),
                Attributes: 0,
            },
            SID_AND_ATTRIBUTES {
                Sid: world.as_psid(),
                Attributes: 0,
            },
        ];
        let flags = windows::Win32::Security::DISABLE_MAX_PRIVILEGE
            | windows::Win32::Security::WRITE_RESTRICTED;
        let mut handle = HANDLE::default();
        // SAFETY: restricting SIDs remain valid across the call and handle is owned.
        unsafe {
            CreateRestrictedToken(
                current.raw(),
                flags,
                None,
                None,
                Some(&restricting),
                &mut handle,
            )
        }
        .map_err(|error| anyhow!("CreateRestrictedToken(low probe) failed: {error}"))?;
        let token = Token {
            handle: Handle::new(handle)?,
            desktop_override: None,
        };
        let low = crate::sid::well_known(WinLowLabelSid)?;
        token.set_integrity(low.as_psid())?;
        Ok(Self { token })
    }

    pub fn can_read_path(&self, path: &Path) -> bool {
        self.token.can_read_path(path).unwrap_or(false)
    }
}

pub fn current_user_sid() -> Result<OwnedSid> {
    let current = open_current()?;
    let mut needed = 0u32;
    // SAFETY: the size query only writes `needed`.
    let _ = unsafe { GetTokenInformation(current.raw(), TokenUser, None, 0, &mut needed) };
    if (needed as usize) < std::mem::size_of::<TOKEN_USER>() {
        return Err(anyhow!(
            "GetTokenInformation(TokenUser) returned invalid size {needed}"
        ));
    }
    let words = (needed as usize).div_ceil(std::mem::size_of::<u64>());
    let mut buffer = vec![0u64; words];
    // SAFETY: buffer is 8-byte aligned and has at least `needed` bytes.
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
    // SAFETY: buffer contains a TOKEN_USER written by GetTokenInformation.
    let user = unsafe { std::ptr::read_unaligned(buffer.as_ptr().cast::<TOKEN_USER>()) };
    // SAFETY: user.User.Sid points inside `buffer`.
    let length = unsafe { GetLengthSid(user.User.Sid) };
    if length == 0 {
        return Err(anyhow!("GetLengthSid(TokenUser) returned 0"));
    }
    // SAFETY: LocalAlloc returns zeroed storage for the copy.
    let copy = unsafe { LocalAlloc(LPTR, length as usize) }
        .map_err(|error| anyhow!("LocalAlloc(user SID) failed: {error}"))?;
    let sid = OwnedSid::from_raw(PSID(copy.0))?;
    // SAFETY: destination is `length` bytes and the source SID is valid.
    unsafe { CopySid(length, sid.as_psid(), user.User.Sid) }
        .map_err(|error| anyhow!("CopySid(user SID) failed: {error}"))?;
    Ok(sid)
}

pub fn find_logon_sid(token: HANDLE) -> Result<OwnedSid> {
    let mut needed = 0u32;
    // SAFETY: the size query only writes `needed`.
    let _ = unsafe { GetTokenInformation(token, TokenGroups, None, 0, &mut needed) };
    let groups_offset = std::mem::offset_of!(TOKEN_GROUPS, Groups);
    if (needed as usize) < groups_offset {
        return Err(anyhow!(
            "GetTokenInformation(TokenGroups) returned invalid size {needed}"
        ));
    }
    let words = (needed as usize).div_ceil(std::mem::size_of::<u64>());
    let mut buffer = vec![0u64; words];
    // SAFETY: buffer is 8-byte aligned and has at least `needed` bytes.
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
    let base = buffer.as_ptr().cast::<u8>();
    // SAFETY: buffer is at least `groups_offset` bytes, covering `GroupCount`.
    let group_count = unsafe { std::ptr::read_unaligned(base.cast::<u32>()) } as usize;
    let entry_size = std::mem::size_of::<SID_AND_ATTRIBUTES>();
    let max_entries = (needed as usize).saturating_sub(groups_offset) / entry_size;
    let count = group_count.min(max_entries);
    for index in 0..count {
        // SAFETY: index is bounded by `max_entries`, so the entry is within `buffer`.
        let group = unsafe {
            std::ptr::read_unaligned(
                base.add(groups_offset)
                    .cast::<SID_AND_ATTRIBUTES>()
                    .add(index),
            )
        };
        let logon_flag = SE_GROUP_LOGON_ID as u32;
        if (group.Attributes & logon_flag) != logon_flag {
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
        let sid = OwnedSid::from_raw(PSID(copy.0))?;
        // SAFETY: destination is `length` bytes and the source SID is valid.
        unsafe { CopySid(length, sid.as_psid(), group.Sid) }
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
