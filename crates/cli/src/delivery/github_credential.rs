//! The GitHub token, kept in the operating system's credential store.
//!
//! A PR publish used to take a request-scoped token and pass it to the child on
//! stdin. That is still supported, but an operator who publishes more than once
//! should not have to paste a token each time. This module is the durable half:
//! on Windows it stores one generic credential under [`TARGET`] through
//! `CredWriteW`/`CredReadW`, and never writes the token to a file.
//!
//! The store is deliberately narrow. It holds one token for one account, returns
//! no token from its status shape, and deleting it is a real deletion (`false`
//! when there was nothing to delete). On a platform without an implementation
//! the status says `available:false`; saving is refused instead of silently
//! falling back to an unprotected file.

use serde::Serialize;

/// The credential target shown in Windows Credential Manager. Stable: changing
/// it would orphan the token an earlier build saved.
pub const TARGET: &str = "haijiawe:github:token";

/// What a caller may know about the stored token without receiving it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// A credential store exists on this host.
    pub available: bool,
    /// A token is present and can be read.
    pub saved: bool,
    /// The store's stable name, for a UI sentence. Never a path.
    pub backend: String,
    /// One sentence that says what is true, including why it is unavailable.
    pub note: String,
}

/// The only token shapes this command accepts: one line of printable ASCII.
///
/// GitHub tokens are ASCII (`ghp_…`, `github_pat_…`, and enterprise variants).
/// Rejecting whitespace and controls here keeps a pasted line break from
/// becoming part of the secret and keeps the value safe to put in a header.
pub fn validate(token: &str) -> Result<&str, String> {
    let token = token.trim();
    if token.len() < 20 {
        return Err("a GitHub token must be at least 20 characters".to_string());
    }
    if token.len() > 4096 {
        return Err("a GitHub token must be at most 4096 characters".to_string());
    }
    if !token.is_ascii() {
        return Err("a GitHub token must be ASCII".to_string());
    }
    if token
        .chars()
        .any(|ch| ch.is_ascii_whitespace() || ch.is_control())
    {
        return Err("a GitHub token must not contain whitespace or control characters".to_string());
    }
    Ok(token)
}

/// Whether a token is stored, without returning it.
pub fn status() -> Result<Status, String> {
    platform::status(TARGET)
}

/// Read the stored token for a publish. `Ok(None)` means none is saved.
pub fn load() -> Result<Option<String>, String> {
    platform::read(TARGET)
}

/// Save (or replace) the one token.
pub fn save(token: &str) -> Result<Status, String> {
    let token = validate(token)?;
    platform::write(TARGET, token)?;
    platform::status(TARGET)
}

/// Remove the token. `false` means there was nothing to remove.
pub fn remove() -> Result<bool, String> {
    platform::delete(TARGET)
}

#[cfg(windows)]
mod platform {
    use super::Status;
    use std::ffi::c_void;

    use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, FILETIME};
    use windows_sys::Win32::Security::Credentials::{
        CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE,
        CRED_TYPE_GENERIC,
    };

    const BACKEND: &str = "windows-credential-manager";
    const NOT_FOUND: i32 = ERROR_NOT_FOUND as i32;

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn last_error(action: &str) -> String {
        format!(
            "Windows Credential Manager could not {action}: {}",
            std::io::Error::last_os_error()
        )
    }

    /// Read one generic credential. The returned bytes are the token exactly as
    /// written; callers must not log them.
    #[allow(unsafe_code)]
    pub(super) fn read(target: &str) -> Result<Option<String>, String> {
        let target = wide(target);
        let mut raw: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: `target` is a live NUL-terminated UTF-16 buffer for the call;
        // on success Windows allocates `raw`, which is copied and freed below.
        let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut raw) };
        if ok == 0 {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() == Some(NOT_FOUND) {
                return Ok(None);
            }
            return Err(format!(
                "Windows Credential Manager could not read the GitHub token: {error}"
            ));
        }
        if raw.is_null() {
            return Ok(None);
        }
        // SAFETY: a successful CredReadW returned a live CREDENTIALW whose blob
        // stays valid until CredFree. The bytes are copied before that.
        let credential = unsafe { &*raw };
        let bytes = if credential.CredentialBlob.is_null() || credential.CredentialBlobSize == 0 {
            Vec::new()
        } else {
            unsafe {
                std::slice::from_raw_parts(
                    credential.CredentialBlob,
                    credential.CredentialBlobSize as usize,
                )
                .to_vec()
            }
        };
        unsafe { CredFree(raw as *const c_void) };
        let token = String::from_utf8(bytes)
            .map_err(|_| "the saved GitHub credential is not UTF-8".to_string())?;
        if token.is_empty() {
            return Ok(None);
        }
        Ok(Some(token))
    }

    #[allow(unsafe_code)]
    pub(super) fn write(target: &str, token: &str) -> Result<(), String> {
        let mut target = wide(target);
        let mut user = wide("github");
        let mut blob = token.as_bytes().to_vec();
        let credential = CREDENTIALW {
            Flags: 0,
            Type: CRED_TYPE_GENERIC,
            TargetName: target.as_mut_ptr(),
            Comment: std::ptr::null_mut(),
            LastWritten: FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            },
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            AttributeCount: 0,
            Attributes: std::ptr::null_mut(),
            TargetAlias: std::ptr::null_mut(),
            UserName: user.as_mut_ptr(),
        };
        // SAFETY: every pointer in `credential` refers to a live buffer that
        // outlives the call. `CredWriteW` copies the blob before returning.
        let ok = unsafe { CredWriteW(&credential, 0) };
        if ok == 0 {
            return Err(last_error("save the GitHub token"));
        }
        Ok(())
    }

    #[allow(unsafe_code)]
    pub(super) fn delete(target: &str) -> Result<bool, String> {
        let target = wide(target);
        // SAFETY: `target` is a live NUL-terminated UTF-16 buffer.
        let ok = unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) };
        if ok == 0 {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() == Some(NOT_FOUND) {
                return Ok(false);
            }
            return Err(format!(
                "Windows Credential Manager could not remove the GitHub token: {error}"
            ));
        }
        Ok(true)
    }

    pub(super) fn status(target: &str) -> Result<Status, String> {
        let saved = read(target)?.is_some();
        Ok(Status {
            available: true,
            saved,
            backend: BACKEND.to_string(),
            note: if saved {
                "saved in Windows Credential Manager for this Windows account".to_string()
            } else {
                "no GitHub token is saved in Windows Credential Manager".to_string()
            },
        })
    }
}

#[cfg(not(windows))]
mod platform {
    use super::Status;

    const NOTE: &str =
        "the system credential store is only implemented on Windows in this build; use --token-stdin";

    pub(super) fn read(_target: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    pub(super) fn write(_target: &str, _token: &str) -> Result<(), String> {
        Err(NOTE.to_string())
    }

    pub(super) fn delete(_target: &str) -> Result<bool, String> {
        Ok(false)
    }

    pub(super) fn status(_target: &str) -> Result<Status, String> {
        Ok(Status {
            available: false,
            saved: false,
            backend: "unavailable".to_string(),
            note: NOTE.to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_is_trimmed_and_checked_before_it_reaches_a_store() {
        assert_eq!(
            validate("  ghp_123456789012345678901234567890123456  ").unwrap(),
            "ghp_123456789012345678901234567890123456"
        );
        assert!(validate("short").unwrap_err().contains("20"));
        assert!(validate(&"x".repeat(4097)).unwrap_err().contains("4096"));
        assert!(validate("ghp_123456789012345678901234\n567890123456")
            .unwrap_err()
            .contains("whitespace"));
        assert!(validate("ghp_123456789012345678901234567890123456é")
            .unwrap_err()
            .contains("ASCII"));
    }

    #[cfg(windows)]
    #[test]
    fn save_status_load_and_remove_before_after() {
        let target = format!(
            "haijiawe:github:token:test:{}:{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        );
        let token = "ghp_123456789012345678901234567890123456";
        // The public API uses the fixed target; the platform layer is exercised
        // here with a unique one so a test never overwrites the operator's.
        assert_eq!(platform::read(&target).expect("read absent"), None);
        assert!(!platform::delete(&target).expect("delete absent"));
        platform::write(&target, token).expect("write");
        assert_eq!(
            platform::read(&target).expect("read back").as_deref(),
            Some(token)
        );
        assert!(platform::status(&target).expect("status").saved);
        assert!(platform::delete(&target).expect("delete"));
        assert_eq!(platform::read(&target).expect("read removed"), None);
    }

    #[cfg(not(windows))]
    #[test]
    fn the_status_is_honest_when_there_is_no_store() {
        let status = status().expect("status");
        assert!(!status.available);
        assert!(!status.saved);
        assert!(status.note.contains("Windows"));
    }
}
