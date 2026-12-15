//! Windows containment: a write-restricted token inside a job object.
//!
//! This is the DSH/Codex-shaped replacement for the AppContainer backend. It
//! starts from the user's own primary token, creates a `WRITE_RESTRICTED` token
//! whose restricting SIDs are the logon SID, `Everyone`, and one capability SID
//! per writable root, then lowers the token to Low integrity. Reads, network and
//! process visibility are deliberately *not* restricted; only writes and deletes
//! are. That is a weaker boundary than an AppContainer, and `support()` says so
//! instead of hiding it.
//!
//! Two facts shape the implementation:
//!
//! * A primary token cannot be lowered in place. The enforcer re-executes the
//!   harness as a wrapper (`maybe_exec_helper`); the wrapper builds the restricted
//!   token, starts the real command with `CreateProcessAsUserW`, waits for it and
//!   mirrors its exit code. The wrapper itself runs no user code.
//! * `WRITE_RESTRICTED` only intersects write access. The grant side is therefore
//!   one inheritable ACE naming the workspace's deterministic `S-1-4-*` SID, plus a
//!   Low no-write-up label on the same root. `Everyone`'s ambient write ACEs and
//!   hard links remain documented boundaries, not accidents.
//!
//! Bindings are hand-written, like the rest of this crate. The surface is larger
//! than the AppContainer one because token creation, token integrity and the
//! mandatory-label ACE are all part of the mechanism.

#![allow(unsafe_code)]

use std::ffi::{c_void, OsStr};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

use haijiawe_core::{Error, ErrorKind, Result as CoreResult};

use crate::job_windows::close_handle;

/// The channel the harness uses to tell its own re-executed self what to confine.
pub(crate) const HELPER_ENV: &str = "HAIJIWE_SANDBOX_ACL_SPEC";

type Sid = *mut c_void;
type Acl = *mut c_void;
type Handle = isize;

const SE_FILE_OBJECT: u32 = 1;
const DACL_SECURITY_INFORMATION: u32 = 0x0000_0004;
const LABEL_SECURITY_INFORMATION: u32 = 0x0000_0010;
/// Tell `SetNamedSecurityInfoW` the DACL is not protected, so inheritable ACEs
/// are propagated to existing children instead of only to future ones.
const UNPROTECTED_DACL_SECURITY_INFORMATION: u32 = 0x2000_0000;
const TREE_SEC_INFO_SET: u32 = 0x0000_0001;
const PROGRESS_INVOKE_NEVER: u32 = 1;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
const ACL_REVISION: u32 = 2;
const SYSTEM_MANDATORY_LABEL_NO_WRITE_UP: u32 = 0x0000_0001;
const CONTAINER_INHERIT_ACE: u32 = 0x0000_0002;
const OBJECT_INHERIT_ACE: u32 = 0x0000_0001;
const NO_INHERITANCE: u32 = 0;
const GRANT_ACCESS: u32 = 1;
const DENY_ACCESS: u32 = 3;
const TRUSTEE_IS_SID: u32 = 0;
const TRUSTEE_IS_UNKNOWN: u32 = 0;

/// Write data, append data, write attributes/EA, delete, delete child, and
/// synchronize. `STANDARD_RIGHTS_WRITE` is stripped so this does not smuggle
/// `READ_CONTROL` or `WRITE_DAC` through `FILE_GENERIC_WRITE`.
const GRANT_MASK: u32 = 0x0011_0156;
const FILE_DELETE_CHILD: u32 = 0x0000_0040;
const FILE_ALL_ACCESS: u32 = 0x001F_01FF;

const TOKEN_QUERY: u32 = 0x0008;
const TOKEN_DUPLICATE: u32 = 0x0002;
const TOKEN_ADJUST_DEFAULT: u32 = 0x0080;
const TOKEN_ASSIGN_PRIMARY: u32 = 0x0001;
const TOKEN_GROUPS_CLASS: u32 = 2;
const TOKEN_USER_CLASS: u32 = 1;
const TOKEN_DEFAULT_DACL_CLASS: u32 = 6;
const TOKEN_INTEGRITY_LEVEL_CLASS: u32 = 25;
const SE_GROUP_LOGON_ID: u32 = 0xC000_0000;
const SE_GROUP_INTEGRITY: u32 = 0x0000_0020;
const DISABLE_MAX_PRIVILEGE: u32 = 0x0000_0001;
const WRITE_RESTRICTED: u32 = 0x0000_0008;

const STARTF_USESTDHANDLES: u32 = 0x0000_0100;
const STARTF_USESHOWWINDOW: u32 = 0x0000_0001;
const SW_HIDE: u16 = 0;
const STD_INPUT_HANDLE: u32 = 0xFFFF_FFF6;
const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF7;
const STD_ERROR_HANDLE: u32 = 0xFFFF_FFF8;
const INVALID_HANDLE_VALUE: isize = -1;
const INFINITE: u32 = 0xFFFF_FFFF;
const HANDLE_FLAG_INHERIT: u32 = 0x0000_0001;
const LPTR: u32 = 0x0040;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SidAndAttributes {
    sid: Sid,
    attributes: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct TokenMandatoryLabel {
    label: SidAndAttributes,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct TrusteeW {
    multiple_trustee: *mut c_void,
    multiple_trustee_operation: u32,
    trustee_form: u32,
    trustee_type: u32,
    name: *mut u16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ExplicitAccessW {
    access_permissions: u32,
    access_mode: u32,
    inheritance: u32,
    trustee: TrusteeW,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct StartupInfoW {
    cb: u32,
    reserved: *mut u16,
    desktop: *mut u16,
    title: *mut u16,
    x: u32,
    y: u32,
    x_size: u32,
    y_size: u32,
    x_count_chars: u32,
    y_count_chars: u32,
    fill_attribute: u32,
    flags: u32,
    show_window: u16,
    reserved2_size: u16,
    reserved2: *mut u8,
    std_input: isize,
    std_output: isize,
    std_error: isize,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ProcessInformation {
    process: isize,
    thread: isize,
    process_id: u32,
    thread_id: u32,
}

#[link(name = "advapi32")]
extern "system" {
    fn ConvertStringSidToSidW(text: *const u16, sid: *mut Sid) -> i32;
    fn ConvertSidToStringSidW(sid: Sid, text: *mut *mut u16) -> i32;
    fn GetNamedSecurityInfoW(
        object: *mut u16,
        object_type: u32,
        security_info: u32,
        owner: *mut Sid,
        group: *mut Sid,
        dacl: *mut Acl,
        sacl: *mut Acl,
        descriptor: *mut *mut c_void,
    ) -> u32;
    fn SetNamedSecurityInfoW(
        object: *mut u16,
        object_type: u32,
        security_info: u32,
        owner: Sid,
        group: Sid,
        dacl: Acl,
        sacl: Acl,
    ) -> u32;
    fn TreeSetNamedSecurityInfoW(
        object: *mut u16,
        object_type: u32,
        security_info: u32,
        owner: Sid,
        group: Sid,
        dacl: Acl,
        sacl: Acl,
        action: u32,
        progress: *mut c_void,
        invoke: u32,
        args: *mut c_void,
    ) -> u32;
    fn SetEntriesInAclW(
        count: u32,
        entries: *const ExplicitAccessW,
        old_acl: Acl,
        new_acl: *mut Acl,
    ) -> u32;
    fn GetExplicitEntriesFromAclW(
        acl: Acl,
        count: *mut u32,
        entries: *mut *mut ExplicitAccessW,
    ) -> u32;
    fn InitializeAcl(acl: Acl, length: u32, revision: u32) -> i32;
    fn AddMandatoryAce(acl: Acl, revision: u32, flags: u32, mask: u32, sid: Sid) -> i32;
    fn GetLengthSid(sid: Sid) -> u32;
    fn CopySid(length: u32, destination: Sid, source: Sid) -> i32;
    fn EqualSid(left: Sid, right: Sid) -> i32;
    fn CreateRestrictedToken(
        existing_token: Handle,
        flags: u32,
        disable_sid_count: u32,
        sids_to_disable: *const SidAndAttributes,
        delete_privilege_count: u32,
        privileges_to_delete: *const c_void,
        restricted_sid_count: u32,
        sids_to_restrict: *const SidAndAttributes,
        new_token: *mut Handle,
    ) -> i32;
    fn SetTokenInformation(token: Handle, class: u32, information: *mut c_void, length: u32)
        -> i32;
    fn OpenProcessToken(process: Handle, access: u32, token: *mut Handle) -> i32;
    fn GetTokenInformation(
        token: Handle,
        class: u32,
        information: *mut c_void,
        length: u32,
        returned: *mut u32,
    ) -> i32;
    fn GetSidSubAuthorityCount(sid: Sid) -> *mut u8;
    fn GetSidSubAuthority(sid: Sid, index: u32) -> *mut u32;
    fn CreateProcessAsUserW(
        token: Handle,
        application: *const u16,
        command_line: *mut u16,
        process_attributes: *mut c_void,
        thread_attributes: *mut c_void,
        inherit_handles: i32,
        creation_flags: u32,
        environment: *mut c_void,
        current_directory: *const u16,
        startup: *mut StartupInfoW,
        process: *mut ProcessInformation,
    ) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> Handle;
    fn GetStdHandle(which: u32) -> Handle;
    fn GetHandleInformation(handle: Handle, flags: *mut u32) -> i32;
    fn SetHandleInformation(handle: Handle, mask: u32, flags: u32) -> i32;
    fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
    fn GetExitCodeProcess(handle: Handle, code: *mut u32) -> i32;
    fn GetLastError() -> u32;
    fn LocalAlloc(flags: u32, bytes: usize) -> *mut c_void;
    fn LocalFree(memory: *mut c_void) -> *mut c_void;
}

/// Everything one wrapped execution needs. Mirrors `linux.rs`'s payload and the
/// legacy AppContainer payload; `raw_cmd_line` is taken out of the environment by
/// the enforcer so a shell's own quoting survives.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct WrapperSpec {
    pub mode: String,
    pub workspace: String,
    #[serde(default)]
    pub extra_write: Vec<String>,
    #[serde(default)]
    pub extra_read: Vec<String>,
    #[serde(default)]
    pub allow_net: bool,
    #[serde(default)]
    pub raw_cmd_line: Option<String>,
}

/// `CommandLineToArgvW`'s inverse. Same rules as the AppContainer backend: quote
/// only when needed, and double backslashes only when they precede a quote.
pub(crate) fn quote_argument(argument: &str) -> String {
    if !argument.is_empty() && !argument.contains([' ', '\t', '\n', '\x0b', '"']) {
        return argument.to_string();
    }
    let mut out = String::with_capacity(argument.len() + 2);
    out.push('"');
    let mut backslashes = 0;
    for character in argument.chars() {
        match character {
            '\\' => {
                backslashes += 1;
                continue;
            }
            '"' => {
                out.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                backslashes = 0;
                out.push('"');
                continue;
            }
            _ => {}
        }
        out.extend(std::iter::repeat_n('\\', backslashes));
        backslashes = 0;
        out.push(character);
    }
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
    out
}

fn child_command_line(program: &OsStr, args: &[String], raw: Option<&str>) -> String {
    let mut command_line = quote_argument(&program.to_string_lossy());
    match raw {
        Some(raw) => {
            if !raw.is_empty() {
                command_line.push(' ');
                command_line.push_str(raw);
            }
        }
        None => {
            for argument in args {
                command_line.push(' ');
                command_line.push_str(&quote_argument(argument));
            }
        }
    }
    command_line
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain(std::iter::once(0)).collect()
}

fn last_error(what: &str) -> Error {
    Error::new(
        ErrorKind::Io,
        format!(
            "sandbox: windows acl: {}: {}",
            what,
            io::Error::from_raw_os_error(unsafe { GetLastError() } as i32)
        ),
    )
}

fn win32_error(what: &str, code: u32) -> Error {
    Error::new(
        ErrorKind::Io,
        format!(
            "sandbox: windows acl: {}: {}",
            what,
            io::Error::from_raw_os_error(code as i32)
        ),
    )
}

fn free(memory: *mut c_void) {
    if !memory.is_null() {
        unsafe { LocalFree(memory) };
    }
}

fn sid_from_text(text: &str) -> CoreResult<Sid> {
    let text = wide(OsStr::new(text));
    let mut sid: Sid = std::ptr::null_mut();
    let ok = unsafe { ConvertStringSidToSidW(text.as_ptr(), &mut sid) };
    if ok == 0 || sid.is_null() {
        return Err(last_error(&format!("ConvertStringSidToSidW({text:?})")));
    }
    Ok(sid)
}

/// Stable identity for a workspace, formatted as a two-subauthority `S-1-4-*`
/// SID. FNV-1a is an identity, not a cryptographic secret: the SID's power is
/// defined by the ACEs that name it, and a collision would only make two
/// workspaces share a write allowlist. A stable algorithm is required because
/// the ACE has to survive a restart.
fn normalize_path(path: &str) -> String {
    let mut normalized = path.replace('/', "\\").to_ascii_lowercase();
    while normalized.len() > 3 && normalized.ends_with('\\') {
        normalized.pop();
    }
    normalized
}

fn workspace_sid_text(workspace: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in normalize_path(workspace).bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    sid_text(hash, false)
}

fn temp_sid_text(temp: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in b"temp\0" {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    for byte in normalize_path(temp).bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    sid_text(hash, true)
}

fn sid_text(hash: u64, temp: bool) -> String {
    let first = (hash & 0x3fff_ffff) % (0x3fff_ffff - 1) + 1;
    let second = ((hash >> 32) & 0x3fff_ffff) % (0x3fff_ffff - 1) + 1;
    if temp {
        format!("S-1-4-{first}-{second}-1")
    } else {
        format!("S-1-4-{first}-{second}")
    }
}

fn is_temp_dir(path: &Path) -> bool {
    let Some(temp) = std::env::var_os("TEMP")
        .or_else(|| std::env::var_os("TMP"))
        .map(PathBuf::from)
        .or_else(|| Some(std::env::temp_dir()))
    else {
        return false;
    };
    match (std::fs::canonicalize(path), std::fs::canonicalize(temp)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

fn workspace_hash(workspace: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in normalize_path(workspace).bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// A sidecar that records a completed one-time label propagation for a workspace.
/// The workspace ACL itself cannot tell us whether every existing child was
/// labelled, and re-walking a large tree on every start is too expensive.
fn label_marker(workspace: &str) -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    // Include the root's creation time so deleting and recreating a workspace at
    // the same path does not inherit a marker that claims the new tree is labelled.
    let created = std::fs::metadata(workspace)
        .and_then(|metadata| metadata.created())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    base.join("haijiawe-sandbox-labels").join(format!(
        "{:016x}-{created:016x}.done",
        workspace_hash(workspace)
    ))
}

fn scratch_dir(workspace: &str) -> PathBuf {
    let hash = workspace_hash(workspace);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    // `%TEMP%` on this machine carries hundreds of inherited AppContainer
    // package ACEs; a Low restricted token is denied write access there even
    // when the directory grants Everyone full control. `%LOCALAPPDATA%` does
    // not carry that ACL, so the private scratch root lives there instead.
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("haijiawe-scratch")
        .join(format!("{hash:016x}-{}-{nanos}", std::process::id()))
}

/// Open the current process token with the rights token creation and integrity
/// adjustment need.
fn open_current_token() -> CoreResult<Handle> {
    let mut token: Handle = 0;
    let ok = unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ADJUST_DEFAULT | TOKEN_ASSIGN_PRIMARY,
            &mut token,
        )
    };
    if ok == 0 {
        return Err(last_error("OpenProcessToken"));
    }
    Ok(token)
}

/// Copy the logon SID (`S-1-5-5-x-y`, attribute `SE_GROUP_LOGON_ID`) out of the
/// token's group list. It keeps WinSta0/desktop and early DLL initialization
/// working under the restricted token.
fn token_info_bytes(token: Handle, class: u32) -> CoreResult<Vec<u8>> {
    let mut needed = 0u32;
    unsafe {
        GetTokenInformation(token, class, std::ptr::null_mut(), 0, &mut needed);
    }
    if needed == 0 {
        return Err(last_error("GetTokenInformation(size)"));
    }
    let mut buffer = vec![0u8; needed as usize];
    let ok = unsafe {
        GetTokenInformation(
            token,
            class,
            buffer.as_mut_ptr().cast(),
            needed,
            &mut needed,
        )
    };
    if ok == 0 {
        return Err(last_error("GetTokenInformation"));
    }
    buffer.truncate(needed as usize);
    Ok(buffer)
}

/// Copy the token's user SID. The directory DACL needs an explicit
/// full-control ACE for this SID before a mandatory label can be written:
/// an owner gets implicit `READ_CONTROL`/`WRITE_DAC`, but not the
/// `WRITE_OWNER`-class access that `SetNamedSecurityInfoW` requires for the
/// SACL. `Authenticated Users: Modify` is not enough either.
fn user_sid(token: Handle) -> CoreResult<Sid> {
    let buffer = token_info_bytes(token, TOKEN_USER_CLASS)?;
    if buffer.len() < std::mem::size_of::<usize>() {
        return Err(Error::new(
            ErrorKind::Refused,
            "sandbox: windows acl: TokenUser buffer is too small",
        ));
    }
    let sid = usize::from_ne_bytes(
        buffer[..std::mem::size_of::<usize>()]
            .try_into()
            .expect("pointer"),
    ) as Sid;
    if sid.is_null() {
        return Err(Error::new(
            ErrorKind::Refused,
            "sandbox: windows acl: TokenUser has no SID",
        ));
    }
    let length = unsafe { GetLengthSid(sid) };
    if length == 0 {
        return Err(last_error("GetLengthSid(user)"));
    }
    let copy = unsafe { LocalAlloc(LPTR, length as usize) }.cast::<c_void>();
    if copy.is_null() {
        return Err(last_error("LocalAlloc(user SID)"));
    }
    if unsafe { CopySid(length, copy, sid) } == 0 {
        free(copy);
        return Err(last_error("CopySid(user)"));
    }
    Ok(copy)
}

fn logon_sid(token: Handle) -> CoreResult<Sid> {
    let mut needed = 0u32;
    unsafe {
        GetTokenInformation(
            token,
            TOKEN_GROUPS_CLASS,
            std::ptr::null_mut(),
            0,
            &mut needed,
        )
    };
    if needed == 0 {
        return Err(last_error("GetTokenInformation(TokenGroups size)"));
    }
    let mut buffer = vec![0u8; needed as usize];
    let ok = unsafe {
        GetTokenInformation(
            token,
            TOKEN_GROUPS_CLASS,
            buffer.as_mut_ptr().cast(),
            needed,
            &mut needed,
        )
    };
    if ok == 0 {
        return Err(last_error("GetTokenInformation(TokenGroups)"));
    }
    // TOKEN_GROUPS: DWORD GroupCount, then SID_AND_ATTRIBUTES[] at the
    // pointer-aligned offset 8 on 64-bit Windows.
    let count = u32::from_ne_bytes(buffer[0..4].try_into().expect("u32"));
    let stride = std::mem::size_of::<SidAndAttributes>();
    let offset = 8usize;
    for index in 0..count as usize {
        let base = offset + index * stride;
        if base + stride > buffer.len() {
            break;
        }
        let sid = usize::from_ne_bytes(
            buffer[base..base + std::mem::size_of::<usize>()]
                .try_into()
                .expect("pointer"),
        ) as Sid;
        let attributes = u32::from_ne_bytes(
            buffer[base + std::mem::size_of::<usize>()..base + std::mem::size_of::<usize>() + 4]
                .try_into()
                .expect("attributes"),
        );
        if attributes & SE_GROUP_LOGON_ID != SE_GROUP_LOGON_ID || sid.is_null() {
            continue;
        }
        let length = unsafe { GetLengthSid(sid) };
        if length == 0 {
            return Err(last_error("GetLengthSid(logon)"));
        }
        let copy = unsafe { LocalAlloc(LPTR, length as usize) }.cast::<c_void>();
        if copy.is_null() {
            return Err(last_error("LocalAlloc(logon SID)"));
        }
        if unsafe { CopySid(length, copy, sid) } == 0 {
            free(copy);
            return Err(last_error("CopySid(logon)"));
        }
        return Ok(copy);
    }
    Err(Error::new(
        ErrorKind::Refused,
        format!("sandbox: windows acl: no logon SID among {count} token groups"),
    ))
}

fn create_restricted_token(
    current: Handle,
    logon: Sid,
    world: Sid,
    write_sids: &[Sid],
    mode: &str,
) -> CoreResult<Handle> {
    let mut restricting: Vec<SidAndAttributes> = vec![
        SidAndAttributes {
            sid: logon,
            attributes: 0,
        },
        SidAndAttributes {
            sid: world,
            attributes: 0,
        },
    ];
    if mode == "workspace-write" {
        for sid in write_sids {
            restricting.push(SidAndAttributes {
                sid: *sid,
                attributes: 0,
            });
        }
    }
    let flags = DISABLE_MAX_PRIVILEGE | WRITE_RESTRICTED;
    let mut token: Handle = 0;
    let ok = unsafe {
        CreateRestrictedToken(
            current,
            flags,
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            restricting.len() as u32,
            restricting.as_ptr(),
            &mut token,
        )
    };
    if ok == 0 {
        return Err(last_error("CreateRestrictedToken"));
    }
    Ok(token)
}

fn set_low_integrity(token: Handle, low: Sid) -> CoreResult<()> {
    let label = TokenMandatoryLabel {
        label: SidAndAttributes {
            sid: low,
            attributes: SE_GROUP_INTEGRITY,
        },
    };
    let ok = unsafe {
        SetTokenInformation(
            token,
            TOKEN_INTEGRITY_LEVEL_CLASS,
            &label as *const _ as *mut c_void,
            std::mem::size_of::<TokenMandatoryLabel>() as u32,
        )
    };
    if ok == 0 {
        return Err(last_error("SetTokenInformation(TokenIntegrityLevel)"));
    }
    Ok(())
}

fn token_integrity_level(token: Handle) -> Option<u32> {
    let mut needed = 0u32;
    unsafe {
        GetTokenInformation(
            token,
            TOKEN_INTEGRITY_LEVEL_CLASS,
            std::ptr::null_mut(),
            0,
            &mut needed,
        )
    };
    if needed == 0 {
        return None;
    }
    let mut buffer = vec![0u8; needed as usize];
    let ok = unsafe {
        GetTokenInformation(
            token,
            TOKEN_INTEGRITY_LEVEL_CLASS,
            buffer.as_mut_ptr().cast(),
            needed,
            &mut needed,
        )
    };
    if ok == 0 {
        return None;
    }
    let label = unsafe { &*(buffer.as_ptr() as *const TokenMandatoryLabel) };
    let count = unsafe { *GetSidSubAuthorityCount(label.label.sid) };
    if count < 2 {
        return None;
    }
    Some(unsafe { *GetSidSubAuthority(label.label.sid, 1) })
}

/// Extend the token's default DACL with a full-access ACE for one restricting
/// SID. Every new object the confined child creates (anonymous pipes, events,
/// grandchildren's stdio) takes its DACL from this default; without the ACE, the
/// second access-check pass of `WRITE_RESTRICTED` denies the creation.
fn set_default_dacl(token: Handle, sid: Sid) -> CoreResult<()> {
    let mut needed = 0u32;
    unsafe {
        GetTokenInformation(
            token,
            TOKEN_DEFAULT_DACL_CLASS,
            std::ptr::null_mut(),
            0,
            &mut needed,
        )
    };
    if needed == 0 {
        return Err(last_error("GetTokenInformation(TokenDefaultDacl size)"));
    }
    let mut buffer = vec![0u8; needed as usize];
    let ok = unsafe {
        GetTokenInformation(
            token,
            TOKEN_DEFAULT_DACL_CLASS,
            buffer.as_mut_ptr().cast(),
            needed,
            &mut needed,
        )
    };
    if ok == 0 {
        return Err(last_error("GetTokenInformation(TokenDefaultDacl)"));
    }
    if buffer.len() < std::mem::size_of::<usize>() {
        return Err(Error::new(
            ErrorKind::Refused,
            "sandbox: windows acl: token default DACL buffer is too short",
        ));
    }
    let old_acl = usize::from_ne_bytes(
        buffer[..std::mem::size_of::<usize>()]
            .try_into()
            .expect("pointer"),
    ) as Acl;
    let entry = ExplicitAccessW {
        access_permissions: FILE_ALL_ACCESS,
        access_mode: GRANT_ACCESS,
        inheritance: NO_INHERITANCE,
        trustee: TrusteeW {
            multiple_trustee: std::ptr::null_mut(),
            multiple_trustee_operation: 0,
            trustee_form: TRUSTEE_IS_SID,
            trustee_type: TRUSTEE_IS_UNKNOWN,
            name: sid.cast::<u16>(),
        },
    };
    let mut new_acl: Acl = std::ptr::null_mut();
    let code = unsafe { SetEntriesInAclW(1, &entry, old_acl, &mut new_acl) };
    if code != 0 {
        return Err(win32_error("SetEntriesInAclW(default DACL)", code));
    }
    let ok = unsafe {
        SetTokenInformation(
            token,
            TOKEN_DEFAULT_DACL_CLASS,
            &new_acl as *const _ as *mut c_void,
            std::mem::size_of::<Acl>() as u32,
        )
    };
    free(new_acl.cast());
    if ok == 0 {
        return Err(last_error("SetTokenInformation(TokenDefaultDacl)"));
    }
    Ok(())
}

fn grant_state(path: &Path, sid: Sid, world: Sid, user: Sid, is_dir: bool) -> (bool, bool, bool) {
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
        return (false, false, false);
    }
    let mut count = 0u32;
    let mut entries: *mut ExplicitAccessW = std::ptr::null_mut();
    let code = unsafe { GetExplicitEntriesFromAclW(dacl, &mut count, &mut entries) };
    let mut granted = false;
    let mut denied = false;
    let mut user_full = false;
    if code == 0 && !entries.is_null() {
        for index in 0..count as usize {
            let entry = unsafe { &*entries.add(index) };
            if entry.trustee.trustee_form != TRUSTEE_IS_SID {
                continue;
            }
            let trustee = entry.trustee.name.cast::<c_void>();
            if entry.access_mode == GRANT_ACCESS
                && unsafe { EqualSid(sid, trustee) } != 0
                && entry.access_permissions & GRANT_MASK == GRANT_MASK
            {
                granted = true;
            }
            if entry.access_mode == DENY_ACCESS
                && unsafe { EqualSid(world, trustee) } != 0
                && entry.access_permissions & FILE_DELETE_CHILD == FILE_DELETE_CHILD
            {
                denied = true;
            }
            if entry.access_mode == GRANT_ACCESS
                && unsafe { EqualSid(user, trustee) } != 0
                && entry.access_permissions & FILE_ALL_ACCESS == FILE_ALL_ACCESS
            {
                user_full = true;
            }
        }
        free(entries.cast());
    }
    free(descriptor);
    (granted, denied || !is_dir, user_full)
}

fn sid_to_string(sid: Sid) -> Option<String> {
    let mut text: *mut u16 = std::ptr::null_mut();
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 || text.is_null() {
        return None;
    }
    let length = unsafe {
        let mut length = 0usize;
        while *text.add(length) != 0 {
            length += 1;
        }
        length
    };
    let value = unsafe { String::from_utf16_lossy(std::slice::from_raw_parts(text, length)) };
    free(text.cast());
    Some(value)
}

/// A legacy AppContainer package SID in the workspace DACL makes a Low token
/// fail even when the same ACL grants the user FullControl. Detect it up front
/// and refuse with the exact removal command instead of surfacing a bare
/// `Access is denied` from the child process.
fn legacy_package_sid(path: &Path) -> Option<String> {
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
        return None;
    }
    let mut count = 0u32;
    let mut entries: *mut ExplicitAccessW = std::ptr::null_mut();
    let code = unsafe { GetExplicitEntriesFromAclW(dacl, &mut count, &mut entries) };
    let mut found = None;
    if code == 0 && !entries.is_null() {
        for index in 0..count as usize {
            let entry = unsafe { &*entries.add(index) };
            if entry.trustee.trustee_form != TRUSTEE_IS_SID {
                continue;
            }
            let Some(text) = sid_to_string(entry.trustee.name.cast::<c_void>()) else {
                continue;
            };
            if text.starts_with("S-1-15-2-") {
                found = Some(text);
                break;
            }
        }
        free(entries.cast());
    }
    free(descriptor);
    found
}

fn low_label_acl(low: Sid, inherit: bool) -> CoreResult<Acl> {
    let sid_length = unsafe { GetLengthSid(low) };
    if sid_length == 0 {
        return Err(last_error("GetLengthSid(low)"));
    }
    let bytes = 8 + 8 + sid_length as usize;
    let acl = unsafe { LocalAlloc(LPTR, bytes) }.cast::<c_void>();
    if acl.is_null() {
        return Err(last_error("LocalAlloc(label ACL)"));
    }
    if unsafe { InitializeAcl(acl, bytes as u32, ACL_REVISION) } == 0 {
        free(acl);
        return Err(last_error("InitializeAcl(label ACL)"));
    }
    let flags = if inherit {
        CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE
    } else {
        0
    };
    if unsafe {
        AddMandatoryAce(
            acl,
            ACL_REVISION,
            flags,
            SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
            low,
        )
    } == 0
    {
        free(acl);
        return Err(last_error("AddMandatoryAce"));
    }
    Ok(acl)
}

fn apply_label_tree(root: &Path, low: Sid) -> CoreResult<()> {
    // `TreeSetNamedSecurityInfoW` walks the tree itself and can follow a junction
    // into another volume, stalling or touching objects outside the workspace.
    // Detect reparse points first and fall back to an explicit walk that skips
    // them. A tree without reparse points is the common case and takes one fast
    // native pass.
    if contains_reparse_point(root) {
        return label_existing_tree_manual(root, low);
    }
    let label = low_label_acl(low, true)?;
    let mut object = wide(root.as_os_str());
    let code = unsafe {
        TreeSetNamedSecurityInfoW(
            object.as_mut_ptr(),
            SE_FILE_OBJECT,
            LABEL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            label,
            TREE_SEC_INFO_SET,
            std::ptr::null_mut(),
            PROGRESS_INVOKE_NEVER,
            std::ptr::null_mut(),
        )
    };
    free(label);
    if code != 0 {
        return Err(win32_error("TreeSetNamedSecurityInfoW(label)", code));
    }
    Ok(())
}

fn contains_reparse_point(root: &Path) -> bool {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            // Unknown enumeration is treated as unsafe for the native tree walk.
            return true;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(metadata) = std::fs::symlink_metadata(&path) else {
                return true;
            };
            if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return true;
            }
            if metadata.is_dir() {
                stack.push(path);
            }
        }
    }
    false
}

fn set_label_only(path: &Path, low: Sid, is_dir: bool) -> CoreResult<()> {
    let label = low_label_acl(low, is_dir)?;
    let mut object = wide(path.as_os_str());
    let code = unsafe {
        SetNamedSecurityInfoW(
            object.as_mut_ptr(),
            SE_FILE_OBJECT,
            LABEL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            label,
        )
    };
    free(label);
    if code != 0 {
        return Err(win32_error("SetNamedSecurityInfoW(label)", code));
    }
    Ok(())
}

fn label_existing_tree_manual(root: &Path, low: Sid) -> CoreResult<()> {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = std::fs::read_dir(&dir).map_err(|error| {
            Error::new(
                ErrorKind::Io,
                format!("read_dir {}: {error}", dir.display()),
            )
            .with_source(error)
        })?;
        for entry in entries {
            let entry = entry.map_err(|error| {
                Error::new(
                    ErrorKind::Io,
                    format!("read_dir {}: {error}", dir.display()),
                )
                .with_source(error)
            })?;
            let path = entry.path();
            let metadata = std::fs::symlink_metadata(&path).map_err(|error| {
                Error::new(
                    ErrorKind::Io,
                    format!("symlink_metadata {}: {error}", path.display()),
                )
                .with_source(error)
            })?;
            if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                continue;
            }
            let is_dir = metadata.is_dir();
            set_label_only(&path, low, is_dir)?;
            if is_dir {
                stack.push(path);
            }
        }
    }
    Ok(())
}

/// Grant `sid` write/delete rights on `path`, deny `Everyone` the ambient
/// `FILE_DELETE_CHILD` right, and apply the Low no-write-up label. This is one
/// `SetNamedSecurityInfoW` call. The grant is idempotent: an existing exact grant
/// plus deny pair skips the expensive inheritance propagation.
fn grant_write(
    path: &Path,
    sid: Sid,
    low: Sid,
    world: Sid,
    marker: Option<&Path>,
) -> CoreResult<()> {
    if let Some(package) = legacy_package_sid(path) {
        return Err(Error::new(
            ErrorKind::Refused,
            format!(
                "sandbox: windows acl: {} carries an AppContainer package SID {package}; a Low \
                 token cannot read or write objects with this ACE. If it is a legacy \
                 h profile, remove it with `icacls {} /remove:g *{package} /T /C` \
                 before workspace-write",
                path.display(),
                path.display()
            ),
        ));
    }
    let current = open_current_token()?;
    let user = match user_sid(current) {
        Ok(user) => user,
        Err(error) => {
            let _ = close_handle(current);
            return Err(error);
        }
    };
    let _ = close_handle(current);
    let is_dir = path.is_dir();
    let (_, _, user_full) = grant_state(path, sid, world, user, is_dir);
    let needs_tree = !user_full || marker.is_some_and(|path| !path.exists());
    let mut result = grant_write_with_user(path, sid, low, world, user, is_dir);
    if result.is_ok() && needs_tree {
        // The root grant is inheritable and also carries the capability ACE and
        // delete-child deny, so the DACL reaches the whole existing tree. Windows
        // does not propagate the Low label through a second `SetNamedSecurityInfoW`
        // call; `TreeSetNamedSecurityInfoW` labels the existing tree in one pass.
        result = apply_label_tree(path, low);
    }
    if result.is_ok() {
        if let Some(marker) = marker {
            if let Some(parent) = marker.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(marker, b"1");
        }
    }
    free(user);
    result
}

/// Add inheritable user FullControl, capability and delete-child deny ACEs to
/// `path` in one DACL-only call. This is separate from the label because the
/// access check for writing a mandatory label runs against the pre-existing DACL;
/// the DACL-only call is also what propagates the capability to existing children.
fn add_user_full_control(
    path: &Path,
    user: Sid,
    sid: Sid,
    world: Sid,
    is_dir: bool,
) -> CoreResult<()> {
    let inheritance = if is_dir {
        CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE
    } else {
        0
    };
    let mut object = wide(path.as_os_str());
    let mut old_dacl: Acl = std::ptr::null_mut();
    let mut descriptor: *mut c_void = std::ptr::null_mut();
    let code = unsafe {
        GetNamedSecurityInfoW(
            object.as_mut_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut old_dacl,
            std::ptr::null_mut(),
            &mut descriptor,
        )
    };
    if code != 0 {
        return Err(win32_error("GetNamedSecurityInfoW(user FullControl)", code));
    }
    let mut entries = Vec::with_capacity(3);
    if is_dir {
        entries.push(ExplicitAccessW {
            access_permissions: FILE_DELETE_CHILD,
            access_mode: DENY_ACCESS,
            inheritance: CONTAINER_INHERIT_ACE,
            trustee: TrusteeW {
                multiple_trustee: std::ptr::null_mut(),
                multiple_trustee_operation: 0,
                trustee_form: TRUSTEE_IS_SID,
                trustee_type: TRUSTEE_IS_UNKNOWN,
                name: world.cast::<u16>(),
            },
        });
    }
    entries.push(ExplicitAccessW {
        access_permissions: GRANT_MASK,
        access_mode: GRANT_ACCESS,
        inheritance,
        trustee: TrusteeW {
            multiple_trustee: std::ptr::null_mut(),
            multiple_trustee_operation: 0,
            trustee_form: TRUSTEE_IS_SID,
            trustee_type: TRUSTEE_IS_UNKNOWN,
            name: sid.cast::<u16>(),
        },
    });
    entries.push(ExplicitAccessW {
        access_permissions: FILE_ALL_ACCESS,
        access_mode: GRANT_ACCESS,
        inheritance,
        trustee: TrusteeW {
            multiple_trustee: std::ptr::null_mut(),
            multiple_trustee_operation: 0,
            trustee_form: TRUSTEE_IS_SID,
            trustee_type: TRUSTEE_IS_UNKNOWN,
            name: user.cast::<u16>(),
        },
    });
    let mut new_acl: Acl = std::ptr::null_mut();
    let code = unsafe {
        SetEntriesInAclW(
            entries.len() as u32,
            entries.as_ptr(),
            old_dacl,
            &mut new_acl,
        )
    };
    free(descriptor);
    if code != 0 {
        return Err(win32_error("SetEntriesInAclW(user FullControl)", code));
    }
    let code = unsafe {
        SetNamedSecurityInfoW(
            object.as_mut_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | UNPROTECTED_DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            new_acl,
            std::ptr::null_mut(),
        )
    };
    free(new_acl.cast());
    if code != 0 {
        return Err(win32_error("SetNamedSecurityInfoW(user FullControl)", code));
    }
    Ok(())
}

fn grant_write_with_user(
    path: &Path,
    sid: Sid,
    low: Sid,
    world: Sid,
    user: Sid,
    is_dir: bool,
) -> CoreResult<()> {
    let (granted, denied, user_full) = grant_state(path, sid, world, user, is_dir);
    if !user_full {
        // `SetNamedSecurityInfoW` checks access against the DACL that exists
        // *before* it applies the new one. Adding FullControl and the label in
        // one call therefore cannot work: the label write needs `WRITE_OWNER`,
        // which the old DACL does not grant. Grant it first, then label.
        add_user_full_control(path, user, sid, world, is_dir)?;
    }
    if granted && denied {
        return Ok(());
    }
    let mut object = wide(path.as_os_str());
    let mut old_dacl: Acl = std::ptr::null_mut();
    let mut descriptor: *mut c_void = std::ptr::null_mut();
    let code = unsafe {
        GetNamedSecurityInfoW(
            object.as_mut_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut old_dacl,
            std::ptr::null_mut(),
            &mut descriptor,
        )
    };
    if code != 0 {
        return Err(win32_error("GetNamedSecurityInfoW", code));
    }
    let mut entries = Vec::with_capacity(2);
    if is_dir {
        entries.push(ExplicitAccessW {
            access_permissions: FILE_DELETE_CHILD,
            access_mode: DENY_ACCESS,
            inheritance: CONTAINER_INHERIT_ACE,
            trustee: TrusteeW {
                multiple_trustee: std::ptr::null_mut(),
                multiple_trustee_operation: 0,
                trustee_form: TRUSTEE_IS_SID,
                trustee_type: TRUSTEE_IS_UNKNOWN,
                name: world.cast::<u16>(),
            },
        });
    }
    entries.push(ExplicitAccessW {
        access_permissions: GRANT_MASK,
        access_mode: GRANT_ACCESS,
        inheritance: if is_dir {
            CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE
        } else {
            0
        },
        trustee: TrusteeW {
            multiple_trustee: std::ptr::null_mut(),
            multiple_trustee_operation: 0,
            trustee_form: TRUSTEE_IS_SID,
            trustee_type: TRUSTEE_IS_UNKNOWN,
            name: sid.cast::<u16>(),
        },
    });
    let label = match low_label_acl(low, is_dir) {
        Ok(label) => label,
        Err(error) => {
            free(descriptor);
            return Err(error);
        }
    };
    let mut new_acl: Acl = std::ptr::null_mut();
    let code = unsafe {
        SetEntriesInAclW(
            entries.len() as u32,
            entries.as_ptr(),
            old_dacl,
            &mut new_acl,
        )
    };
    free(descriptor);
    if code != 0 {
        free(label);
        return Err(win32_error("SetEntriesInAclW", code));
    }
    let code = unsafe {
        SetNamedSecurityInfoW(
            object.as_mut_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION
                | LABEL_SECURITY_INFORMATION
                | UNPROTECTED_DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            new_acl,
            label,
        )
    };
    free(new_acl.cast());
    free(label);
    if code != 0 {
        return Err(win32_error("SetNamedSecurityInfoW", code));
    }
    Ok(())
}

fn grant_path(
    path: &Path,
    sid: Sid,
    low: Sid,
    world: Sid,
    marker: Option<&Path>,
) -> CoreResult<()> {
    grant_write(path, sid, low, world, marker)
}

struct Inheritable {
    handle: Handle,
    changed: bool,
}

impl Inheritable {
    fn new(handle: Handle) -> Self {
        let mut flags = 0u32;
        let known = unsafe { GetHandleInformation(handle, &mut flags) };
        if known == 0 || flags & HANDLE_FLAG_INHERIT != 0 {
            return Self {
                handle,
                changed: false,
            };
        }
        let set = unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) };
        Self {
            handle,
            changed: set != 0,
        }
    }

    fn restore(&self) {
        if self.changed {
            unsafe { SetHandleInformation(self.handle, HANDLE_FLAG_INHERIT, 0) };
        }
    }
}

/// Start `program args…` with the restricted token and return its exit code.
pub fn run_in_restricted(
    spec: &WrapperSpec,
    program: &OsStr,
    args: &[String],
    raw_cmd_line: Option<&str>,
) -> CoreResult<u32> {
    let workspace = Path::new(&spec.workspace);
    if !workspace.is_absolute() {
        return Err(Error::new(
            ErrorKind::Invalid,
            format!(
                "sandbox: windows acl: workspace must be absolute, got \"{}\"",
                spec.workspace
            ),
        ));
    }
    let writable = spec.mode == "workspace-write";
    let scratch = if writable {
        let directory = scratch_dir(&spec.workspace);
        std::fs::create_dir_all(&directory).map_err(|error| {
            Error::new(
                ErrorKind::Io,
                format!(
                    "sandbox: windows acl: create scratch directory {}: {error}",
                    directory.display()
                ),
            )
        })?;
        Some(directory)
    } else {
        None
    };

    let current = open_current_token()?;
    let logon = match logon_sid(current) {
        Ok(sid) => sid,
        Err(error) => {
            let _ = close_handle(current);
            return Err(error);
        }
    };
    let world = match sid_from_text("S-1-1-0") {
        Ok(sid) => sid,
        Err(error) => {
            free(logon.cast());
            let _ = close_handle(current);
            return Err(error);
        }
    };
    let low = match sid_from_text("S-1-16-4096") {
        Ok(sid) => sid,
        Err(error) => {
            free(logon.cast());
            free(world.cast());
            let _ = close_handle(current);
            return Err(error);
        }
    };

    let workspace_sid = if writable {
        let text = workspace_sid_text(&spec.workspace);
        match sid_from_text(&text) {
            Ok(sid) => Some(sid),
            Err(error) => {
                free(logon.cast());
                free(world.cast());
                free(low.cast());
                let _ = close_handle(current);
                return Err(error);
            }
        }
    } else {
        None
    };
    let temp_sid = match scratch.as_deref() {
        Some(path) => match sid_from_text(&temp_sid_text(&path.to_string_lossy())) {
            Ok(sid) => Some(sid),
            Err(error) => {
                free(logon.cast());
                free(world.cast());
                free(low.cast());
                if let Some(sid) = workspace_sid {
                    free(sid.cast());
                }
                let _ = close_handle(current);
                return Err(error);
            }
        },
        None => None,
    };

    let mut write_sids: Vec<Sid> = Vec::new();
    if let Some(sid) = workspace_sid {
        write_sids.push(sid);
    }
    if let Some(sid) = temp_sid {
        write_sids.push(sid);
    }

    let outcome = (|| -> CoreResult<Handle> {
        if writable {
            let sid = workspace_sid.ok_or_else(|| {
                Error::new(
                    ErrorKind::Refused,
                    "sandbox: windows acl: workspace SID missing in workspace-write",
                )
            })?;
            let marker = label_marker(&spec.workspace);
            grant_path(workspace, sid, low, world, Some(&marker))?;
            for extra in &spec.extra_write {
                let path = Path::new(extra);
                if !path.is_absolute() {
                    return Err(Error::new(
                        ErrorKind::Invalid,
                        format!(
                            "sandbox: windows acl: extra write path must be absolute, got \"{extra}\""
                        ),
                    ));
                }
                if is_temp_dir(path) {
                    let scratch = scratch.as_ref().ok_or_else(|| {
                        Error::new(
                            ErrorKind::Conflict,
                            "sandbox: windows acl: temp grant without a scratch directory",
                        )
                    })?;
                    let temp = temp_sid.ok_or_else(|| {
                        Error::new(
                            ErrorKind::Refused,
                            "sandbox: windows acl: temp SID missing in workspace-write",
                        )
                    })?;
                    grant_path(scratch, temp, low, world, None)?;
                } else if std::fs::canonicalize(path).ok() != std::fs::canonicalize(workspace).ok()
                {
                    grant_path(path, sid, low, world, None)?;
                }
            }
        }

        let token = create_restricted_token(current, logon, world, &write_sids, &spec.mode)?;
        if let Err(error) = set_low_integrity(token, low) {
            let _ = close_handle(token);
            return Err(error);
        }
        let default_sid = temp_sid.unwrap_or(workspace_sid.unwrap_or(world));
        if let Err(error) = set_default_dacl(token, default_sid) {
            let _ = close_handle(token);
            return Err(error);
        }
        Ok(token)
    })();

    let token = match outcome {
        Ok(token) => token,
        Err(error) => {
            free(logon.cast());
            free(world.cast());
            free(low.cast());
            if let Some(sid) = workspace_sid {
                free(sid.cast());
            }
            if let Some(sid) = temp_sid {
                free(sid.cast());
            }
            let _ = close_handle(current);
            if let Some(scratch) = scratch.as_ref() {
                let _ = std::fs::remove_dir_all(scratch);
            }
            return Err(error);
        }
    };

    let result = spawn(
        token,
        workspace,
        program,
        args,
        raw_cmd_line,
        scratch.as_deref(),
    );

    let _ = close_handle(token);
    let _ = close_handle(current);
    free(logon.cast());
    free(world.cast());
    free(low.cast());
    if let Some(sid) = workspace_sid {
        free(sid.cast());
    }
    if let Some(sid) = temp_sid {
        free(sid.cast());
    }
    if let Some(scratch) = scratch.as_ref() {
        let _ = std::fs::remove_dir_all(scratch);
    }
    result
}

fn spawn(
    token: Handle,
    workspace: &Path,
    program: &OsStr,
    args: &[String],
    raw_cmd_line: Option<&str>,
    scratch: Option<&Path>,
) -> CoreResult<u32> {
    if let Some(scratch) = scratch {
        // `CreateProcessAsUserW` inherits the wrapper's environment block when
        // `lpEnvironment` is null; DSH measured that an explicit block is rejected
        // by this API. Mutating the wrapper's own block is therefore the reliable
        // way to point the child at its private temp directory.
        std::env::set_var("TEMP", scratch);
        std::env::set_var("TMP", scratch);
    }

    let command_line = child_command_line(program, args, raw_cmd_line);
    let mut command_line = wide(OsStr::new(&command_line));
    let directory = wide(workspace.as_os_str());

    let mut startup = StartupInfoW {
        cb: std::mem::size_of::<StartupInfoW>() as u32,
        flags: STARTF_USESHOWWINDOW,
        show_window: SW_HIDE,
        ..StartupInfoW::default()
    };

    let std_input = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    let std_output = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
    let std_error = unsafe { GetStdHandle(STD_ERROR_HANDLE) };
    let real = |handle: Handle| handle != 0 && handle != INVALID_HANDLE_VALUE;
    let redirect = real(std_input) && real(std_output) && real(std_error);
    let mut inherits = Vec::new();
    if redirect {
        startup.flags |= STARTF_USESTDHANDLES;
        startup.std_input = std_input;
        startup.std_output = std_output;
        startup.std_error = std_error;
        inherits = vec![
            Inheritable::new(std_input),
            Inheritable::new(std_output),
            Inheritable::new(std_error),
        ];
    }

    let mut process = ProcessInformation::default();
    let created = unsafe {
        CreateProcessAsUserW(
            token,
            std::ptr::null(),
            command_line.as_mut_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            i32::from(redirect),
            0,
            std::ptr::null_mut(),
            directory.as_ptr(),
            &mut startup,
            &mut process,
        )
    };
    for inherit in &inherits {
        inherit.restore();
    }
    if created == 0 {
        let code = unsafe { GetLastError() };
        return Err(win32_error("CreateProcessAsUserW", code));
    }
    let _ = close_handle(process.thread);
    let waited = unsafe { WaitForSingleObject(process.process, INFINITE) };
    let mut code = 1u32;
    let read = unsafe { GetExitCodeProcess(process.process, &mut code) };
    let _ = close_handle(process.process);
    if read == 0 {
        return Err(last_error("GetExitCodeProcess"));
    }
    if waited != 0 {
        return Err(Error::new(
            ErrorKind::Io,
            format!("sandbox: windows acl: wait failed with status {waited}"),
        ));
    }
    Ok(code)
}

/// The wrapper role: called from `main`'s first statement. Returns the process
/// exit code when this process *is* the wrapper.
pub(crate) fn helper_code() -> Option<i32> {
    let raw = std::env::var(HELPER_ENV).ok()?;
    let spec: WrapperSpec = match serde_json::from_str(&raw) {
        Ok(spec) => spec,
        Err(error) => {
            eprintln!("haijiawe: sandbox wrapper: bad spec: {error}");
            return Some(1);
        }
    };
    std::env::remove_var(HELPER_ENV);

    let mut arguments = std::env::args_os().skip(1);
    let Some(program) = arguments.next() else {
        eprintln!("haijiawe: sandbox wrapper: no program to run");
        return Some(1);
    };
    let args: Vec<String> = arguments
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();
    match run_in_restricted(&spec, &program, &args, spec.raw_cmd_line.as_deref()) {
        Ok(code) => Some(code as i32),
        Err(error) => {
            eprintln!("haijiawe: sandbox: {}", error.message());
            Some(1)
        }
    }
}

/// Whether this host can create a restricted token. This is a capability probe,
/// not a state change: it creates a token with no restricting SIDs and closes it.
pub fn available() -> bool {
    let current = match open_current_token() {
        Ok(token) => token,
        Err(_) => return false,
    };
    if token_integrity_level(current).is_some_and(|level| level < 0x2000) {
        let _ = close_handle(current);
        return false;
    }
    let mut token: Handle = 0;
    let ok = unsafe {
        CreateRestrictedToken(
            current,
            DISABLE_MAX_PRIVILEGE,
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            &mut token,
        )
    };
    let _ = close_handle(current);
    if ok != 0 {
        let _ = close_handle(token);
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_sid_is_stable_and_spelled_as_s_1_4() {
        let first = workspace_sid_text(r"E:\work\repo");
        let second = workspace_sid_text(r"e:/WORK/repo/");
        assert_eq!(first, second);
        assert!(first.starts_with("S-1-4-"));
        assert_eq!(first.split('-').count(), 5);
    }

    #[test]
    fn temp_sid_has_a_third_subauthority() {
        let sid = temp_sid_text(r"C:\Temp\scratch");
        assert!(sid.starts_with("S-1-4-"));
        assert_eq!(sid.split('-').count(), 6);
    }

    #[test]
    fn quote_argument_matches_command_line_to_argv() {
        assert_eq!(quote_argument("plain"), "plain");
        assert_eq!(quote_argument("two words"), "\"two words\"");
        assert_eq!(quote_argument("a\"b"), "\"a\\\"b\"");
        assert_eq!(quote_argument(""), "\"\"");
    }

    #[test]
    fn legacy_package_sid_is_detected_before_granting() {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let dir = base.join(format!("haijiawe-package-sid-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create test directory");

        let package =
            "S-1-15-2-1234567890-1234567890-1234567890-1234567890-1234567890-1234567890-1234567890";
        let mut sid: Sid = std::ptr::null_mut();
        let text = wide(std::ffi::OsStr::new(package));
        assert_ne!(
            unsafe { ConvertStringSidToSidW(text.as_ptr(), &mut sid) },
            0,
            "convert the package SID"
        );

        let mut object = wide(dir.as_os_str());
        let mut old_dacl: Acl = std::ptr::null_mut();
        let mut descriptor: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            unsafe {
                GetNamedSecurityInfoW(
                    object.as_mut_ptr(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut old_dacl,
                    std::ptr::null_mut(),
                    &mut descriptor,
                )
            },
            0,
            "read the test directory DACL"
        );
        let entry = ExplicitAccessW {
            access_permissions: FILE_ALL_ACCESS,
            access_mode: GRANT_ACCESS,
            inheritance: 0,
            trustee: TrusteeW {
                multiple_trustee: std::ptr::null_mut(),
                multiple_trustee_operation: 0,
                trustee_form: TRUSTEE_IS_SID,
                trustee_type: TRUSTEE_IS_UNKNOWN,
                name: sid.cast::<u16>(),
            },
        };
        let mut new_acl: Acl = std::ptr::null_mut();
        assert_eq!(
            unsafe { SetEntriesInAclW(1, &entry, old_dacl, &mut new_acl) },
            0,
            "build the package ACE"
        );
        assert_eq!(
            unsafe {
                SetNamedSecurityInfoW(
                    object.as_mut_ptr(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION | UNPROTECTED_DACL_SECURITY_INFORMATION,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    new_acl,
                    std::ptr::null_mut(),
                )
            },
            0,
            "write the package ACE"
        );
        free(new_acl.cast());
        free(descriptor);
        free(sid.cast());

        assert_eq!(legacy_package_sid(&dir).as_deref(), Some(package));
        let error = grant_write(
            &dir,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            None,
        )
        .expect_err("grant_write must refuse a package SID before touching the token");
        assert_eq!(error.kind(), ErrorKind::Refused);
        assert!(error.to_string().contains(package));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
