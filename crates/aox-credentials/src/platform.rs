//! Platform protection for the credential document.

use crate::CredentialError;

#[cfg(windows)]
const ENTROPY: &[u8] = b"aox-credentials-v1";

/// Protects the serialized document for the current user.
pub(crate) fn protect(data: &[u8]) -> Result<Vec<u8>, CredentialError> {
    #[cfg(windows)]
    {
        windows_dpapi::encrypt_data(data, windows_dpapi::Scope::User, Some(ENTROPY))
            .map_err(|error| CredentialError::Io(format!("DPAPI encryption failed: {error}")))
    }
    #[cfg(not(windows))]
    {
        // Non-Windows hosts rely on the owner-only file mode enforced by the
        // local store; this is documented as a platform limitation.
        Ok(data.to_vec())
    }
}

/// Reverses [`protect`].
pub(crate) fn unprotect(data: &[u8]) -> Result<Vec<u8>, CredentialError> {
    #[cfg(windows)]
    {
        windows_dpapi::decrypt_data(data, windows_dpapi::Scope::User, Some(ENTROPY))
            .map_err(|error| CredentialError::Io(format!("DPAPI decryption failed: {error}")))
    }
    #[cfg(not(windows))]
    {
        Ok(data.to_vec())
    }
}
