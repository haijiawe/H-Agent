//! Win32 layouts, constants and small helpers shared by the AppContainer and
//! restricted-token (ACL) backends.
//!
//! Both backends call the same `advapi32`/`kernel32` entry points, so a layout
//! mistake in one place must not be able to drift from the other.

use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;

pub(crate) type Sid = *mut c_void;
pub(crate) type Acl = *mut c_void;
pub(crate) type Handle = isize;

pub(crate) const SE_FILE_OBJECT: u32 = 1;
pub(crate) const DACL_SECURITY_INFORMATION: u32 = 0x0000_0004;

pub(crate) const GRANT_ACCESS: u32 = 1;
/// `EXPLICIT_ACCESS_W.AccessMode` values: 1 grant, 2 set, 3 deny.
pub(crate) const DENY_ACCESS: u32 = 3;
pub(crate) const NO_INHERITANCE: u32 = 0;
pub(crate) const TRUSTEE_IS_SID: u32 = 0;
pub(crate) const TRUSTEE_IS_UNKNOWN: u32 = 0;

pub(crate) const TOKEN_QUERY: u32 = 0x0008;
/// `TOKEN_INFORMATION_CLASS::TokenIntegrityLevel`.
pub(crate) const TOKEN_INTEGRITY_LEVEL: u32 = 25;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct SidAndAttributes {
    pub(crate) sid: Sid,
    pub(crate) attributes: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct TokenMandatoryLabel {
    pub(crate) label: SidAndAttributes,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct TrusteeW {
    pub(crate) multiple_trustee: *mut c_void,
    pub(crate) multiple_trustee_operation: u32,
    pub(crate) trustee_form: u32,
    pub(crate) trustee_type: u32,
    pub(crate) name: *mut u16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct ExplicitAccessW {
    pub(crate) access_permissions: u32,
    pub(crate) access_mode: u32,
    pub(crate) inheritance: u32,
    pub(crate) trustee: TrusteeW,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct StartupInfoW {
    pub(crate) cb: u32,
    pub(crate) reserved: *mut u16,
    pub(crate) desktop: *mut u16,
    pub(crate) title: *mut u16,
    pub(crate) x: u32,
    pub(crate) y: u32,
    pub(crate) x_size: u32,
    pub(crate) y_size: u32,
    pub(crate) x_count_chars: u32,
    pub(crate) y_count_chars: u32,
    pub(crate) fill_attribute: u32,
    pub(crate) flags: u32,
    pub(crate) show_window: u16,
    pub(crate) reserved2_size: u16,
    pub(crate) reserved2: *mut u8,
    pub(crate) std_input: isize,
    pub(crate) std_output: isize,
    pub(crate) std_error: isize,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct ProcessInformation {
    pub(crate) process: isize,
    pub(crate) thread: isize,
    pub(crate) process_id: u32,
    pub(crate) thread_id: u32,
}

pub(crate) fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain(std::iter::once(0)).collect()
}

pub(crate) fn trustee(sid: Sid) -> TrusteeW {
    TrusteeW {
        multiple_trustee: std::ptr::null_mut(),
        multiple_trustee_operation: 0,
        trustee_form: TRUSTEE_IS_SID,
        trustee_type: TRUSTEE_IS_UNKNOWN,
        name: sid.cast::<u16>(),
    }
}

pub(crate) fn access_entry(
    permissions: u32,
    mode: u32,
    inheritance: u32,
    sid: Sid,
) -> ExplicitAccessW {
    ExplicitAccessW {
        access_permissions: permissions,
        access_mode: mode,
        inheritance,
        trustee: trustee(sid),
    }
}
