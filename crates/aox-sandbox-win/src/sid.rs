use std::path::Path;

use anyhow::{anyhow, Result};
use sha2::{Digest, Sha256};
use windows::core::PCWSTR;
use windows::Win32::Security::Authorization::ConvertStringSidToSidW;
use windows::Win32::Security::{
    CreateWellKnownSid, PSID, SECURITY_MAX_SID_SIZE, WELL_KNOWN_SID_TYPE,
};

use crate::win;

pub fn write_sid(path: &Path) -> String {
    let digest = Sha256::digest(path.to_string_lossy().as_bytes());
    let first = u32::from_le_bytes(digest[0..4].try_into().unwrap()) % (2u32.pow(30) - 1) + 1;
    let second = u32::from_le_bytes(digest[4..8].try_into().unwrap()) % (2u32.pow(30) - 1) + 1;
    format!("S-1-4-{first}-{second}")
}

pub fn temp_sid(path: &Path) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"temp\0");
    hasher.update(path.to_string_lossy().as_bytes());
    let digest = hasher.finalize();
    let first = u32::from_le_bytes(digest[0..4].try_into().unwrap()) % (2u32.pow(30) - 1) + 1;
    let second = u32::from_le_bytes(digest[4..8].try_into().unwrap()) % (2u32.pow(30) - 1) + 1;
    format!("S-1-4-{first}-{second}-1")
}

pub fn from_string(value: &str) -> Result<PSID> {
    let wide: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
    let mut sid = PSID(std::ptr::null_mut());
    // SAFETY: the string is NUL-terminated and the output is a LocalAlloc SID.
    unsafe { ConvertStringSidToSidW(PCWSTR(wide.as_ptr()), &mut sid) }
        .map_err(|error| anyhow!("ConvertStringSidToSidW({value}) failed: {error}"))?;
    if sid.0.is_null() {
        return Err(anyhow!("ConvertStringSidToSidW({value}) returned null"));
    }
    Ok(sid)
}

pub fn well_known(kind: WELL_KNOWN_SID_TYPE) -> Result<PSID> {
    let mut size = SECURITY_MAX_SID_SIZE;
    // SAFETY: LocalAlloc returns zeroed storage of the requested size.
    let storage = unsafe {
        windows::Win32::System::Memory::LocalAlloc(
            windows::Win32::System::Memory::LPTR,
            SECURITY_MAX_SID_SIZE as usize,
        )
    }
    .map_err(|error| anyhow!("LocalAlloc for well-known SID failed: {error}"))?;
    let sid = PSID(storage.0);
    // SAFETY: storage is SECURITY_MAX_SID_SIZE zeroed bytes and suitably aligned.
    unsafe { CreateWellKnownSid(kind, None, Some(sid), &mut size) }
        .map_err(|error| anyhow!("CreateWellKnownSid({}) failed: {error}", kind.0))?;
    Ok(sid)
}

pub fn free(sid: PSID) {
    win::free_sid(sid);
}
