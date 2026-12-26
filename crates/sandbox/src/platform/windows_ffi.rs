//! Win32 layouts, constants and small helpers shared by the AppContainer and
//! restricted-token (ACL) backends.
//!
//! Both backends call the same `advapi32`/`kernel32` entry points, so a layout
//! mistake in one place must not be able to drift from the other.

use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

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

/// A path's DACL handed out by `GetNamedSecurityInfoW`, together with the
/// owning security descriptor that must outlive it.
pub(crate) struct NamedDacl {
    pub(crate) dacl: Acl,
    descriptor: *mut c_void,
}

impl Drop for NamedDacl {
    fn drop(&mut self) {
        if !self.descriptor.is_null() {
            unsafe { LocalFree(self.descriptor) };
        }
    }
}

/// Read `path`'s DACL. The returned handle frees its security descriptor on
/// drop; `dacl` stays valid for as long as the handle lives.
pub(crate) fn named_dacl(path: &Path) -> Result<NamedDacl, u32> {
    let mut object = wide(path.as_os_str());
    let mut dacl: Acl = std::ptr::null_mut();
    let mut descriptor: *mut c_void = std::ptr::null_mut();
    let code = unsafe {
        GetNamedSecurityInfoW(
            object.as_mut_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut dacl,
            std::ptr::null_mut(),
            &mut descriptor,
        )
    };
    if code != 0 {
        return Err(code);
    }
    Ok(NamedDacl { dacl, descriptor })
}

// `advapi32` is not in rustc's default Windows import set; `kernel32` is, but
// naming it here keeps the shared declarations independent of `std`.
#[link(name = "advapi32")]
unsafe extern "system" {
    pub(crate) fn ConvertStringSidToSidW(text: *const u16, sid: *mut Sid) -> i32;
    pub(crate) fn GetNamedSecurityInfoW(
        object: *mut u16,
        object_type: u32,
        security_info: u32,
        owner: *mut Sid,
        group: *mut Sid,
        dacl: *mut Acl,
        sacl: *mut Acl,
        descriptor: *mut *mut c_void,
    ) -> u32;
    pub(crate) fn SetNamedSecurityInfoW(
        object: *mut u16,
        object_type: u32,
        security_info: u32,
        owner: Sid,
        group: Sid,
        dacl: Acl,
        sacl: Acl,
    ) -> u32;
    pub(crate) fn SetEntriesInAclW(
        count: u32,
        entries: *const ExplicitAccessW,
        old_acl: Acl,
        new_acl: *mut Acl,
    ) -> u32;
    /// Returns the explicit ACEs in an ACL. Unlike `GetEffectiveRightsFromAclW`, this
    /// does not let a broad `Everyone` allow ACE stand in for a grant to an unknown
    /// AppContainer capability SID: Windows' access check does not treat that SID as
    /// a member of `Everyone`, so "effective rights" would answer yes while the child
    /// is still denied.
    pub(crate) fn GetExplicitEntriesFromAclW(
        acl: Acl,
        count: *mut u32,
        entries: *mut *mut ExplicitAccessW,
    ) -> u32;
    pub(crate) fn EqualSid(left: Sid, right: Sid) -> i32;
    pub(crate) fn OpenProcessToken(process: Handle, access: u32, token: *mut Handle) -> i32;
    pub(crate) fn GetTokenInformation(
        token: Handle,
        class: u32,
        information: *mut c_void,
        length: u32,
        returned: *mut u32,
    ) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    pub(crate) fn GetCurrentProcess() -> Handle;
    pub(crate) fn GetStdHandle(which: u32) -> Handle;
    pub(crate) fn GetHandleInformation(handle: Handle, flags: *mut u32) -> i32;
    pub(crate) fn SetHandleInformation(handle: Handle, mask: u32, flags: u32) -> i32;
    pub(crate) fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
    pub(crate) fn GetExitCodeProcess(handle: Handle, code: *mut u32) -> i32;
    pub(crate) fn GetLastError() -> u32;
    pub(crate) fn LocalFree(memory: *mut c_void) -> *mut c_void;
}
