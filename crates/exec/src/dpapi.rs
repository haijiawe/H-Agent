//! Windows DPAPI sealing for small local secret files (CLI tokens, email OAuth
//! profiles). On non-Windows platforms the bytes stay plain and callers rely on
//! file mode 0600; a DPAPI-sealed blob is rejected there instead of being
//! misread as JSON.

const MAGIC: &[u8] = b"H_AGENT_DPAPI_1\n";

/// Seal `data` with the current Windows user's DPAPI key, or return it
/// unchanged on other platforms.
#[cfg(windows)]
pub fn protect(data: &[u8]) -> Result<Vec<u8>, String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // SAFETY: both blobs point at live buffers for the duration of the call;
    // DPAPI allocates `output.pbData` and we copy it before LocalFree.
    let ok = unsafe {
        CryptProtectData(
            &input,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 {
        return Err(format!(
            "DPAPI CryptProtectData failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    let mut sealed = MAGIC.to_vec();
    // SAFETY: DPAPI returned a buffer of `cbData` bytes.
    sealed.extend_from_slice(unsafe {
        std::slice::from_raw_parts(output.pbData, output.cbData as usize)
    });
    unsafe {
        LocalFree(output.pbData as *mut core::ffi::c_void);
    }
    Ok(sealed)
}

#[cfg(not(windows))]
pub fn protect(data: &[u8]) -> Result<Vec<u8>, String> {
    Ok(data.to_vec())
}

/// Open bytes produced by [`protect`]. Plain legacy files are returned as-is on
/// Windows; on other platforms a DPAPI-sealed blob is rejected.
#[cfg(windows)]
pub fn unprotect(data: &[u8], label: &str) -> Result<Vec<u8>, String> {
    if !data.starts_with(MAGIC) {
        return Ok(data.to_vec());
    }
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };
    let sealed = &data[MAGIC.len()..];
    let input = CRYPT_INTEGER_BLOB {
        cbData: sealed.len() as u32,
        pbData: sealed.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // SAFETY: same contract as CryptProtectData in `protect`.
    let ok = unsafe {
        CryptUnprotectData(
            &input,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 {
        return Err(format!(
            "cannot decrypt {label} with this Windows account: {}",
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: DPAPI returned a buffer of `cbData` bytes.
    let plain =
        unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) }.to_vec();
    unsafe {
        LocalFree(output.pbData as *mut core::ffi::c_void);
    }
    Ok(plain)
}

#[cfg(not(windows))]
pub fn unprotect(data: &[u8], label: &str) -> Result<Vec<u8>, String> {
    if data.starts_with(MAGIC) {
        return Err(format!(
            "{label} is DPAPI-encrypted and can only be read by the Windows account that wrote it"
        ));
    }
    Ok(data.to_vec())
}

/// Whether `bytes` carry the DPAPI header prefix.
pub fn is_sealed(bytes: &[u8]) -> bool {
    bytes.starts_with(MAGIC)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_legacy_bytes_are_readable_everywhere() {
        assert_eq!(
            unprotect(b"{\"v\":1}", "test").expect("plain"),
            b"{\"v\":1}"
        );
        assert!(!is_sealed(b"{\"v\":1}"));
    }

    #[cfg(windows)]
    #[test]
    fn dpapi_round_trip_hides_the_plaintext() {
        let secret = b"{\"refreshToken\":\"super-secret\"}";
        let sealed = protect(secret).expect("seal with DPAPI");
        assert!(is_sealed(&sealed));
        assert!(!sealed.windows(secret.len()).any(|window| window == secret));
        assert_eq!(unprotect(&sealed, "test").expect("open"), secret);
    }
}
