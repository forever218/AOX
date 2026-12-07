use anyhow::{anyhow, Result};
use windows::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, HLOCAL, WIN32_ERROR};
use windows::Win32::Security::PSID;

pub struct Handle(HANDLE);

impl Handle {
    pub fn new(handle: HANDLE) -> Result<Self> {
        if handle.is_invalid() {
            return Err(anyhow!("Win32 returned an invalid handle"));
        }
        Ok(Self(handle))
    }

    pub fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: the handle is owned by this wrapper and closed once.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

pub struct OwnedSid(PSID);

impl OwnedSid {
    pub fn from_raw(sid: PSID) -> Result<Self> {
        if sid.0.is_null() {
            return Err(anyhow!("Win32 returned a null SID"));
        }
        Ok(Self(sid))
    }

    pub fn as_psid(&self) -> PSID {
        self.0
    }
}

impl Drop for OwnedSid {
    fn drop(&mut self) {
        free_sid(self.0);
    }
}

pub fn win32(api: &str, code: WIN32_ERROR) -> anyhow::Error {
    let text = std::io::Error::from_raw_os_error(code.0 as i32);
    anyhow!("{api} failed: code {}: {text}", code.0)
}

pub fn free_sid(sid: PSID) {
    if !sid.0.is_null() {
        // SAFETY: ConvertStringSidToSidW/LocalAlloc allocations are freed with LocalFree.
        unsafe {
            let _ = LocalFree(Some(HLOCAL(sid.0)));
        }
    }
}
