//! Ask the operating system whether a process id is still alive.
//!
//! This is deliberately only a liveness probe: it does not prove the pid still
//! belongs to the program that owned it (Windows and Unix both reuse pids), and
//! it cannot reap a process this one did not spawn. Callers that use it to
//! recover a manifest must still treat the recorded state as a claim by another
//! process, not as an exit status.

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn GetExitCodeProcess(process: *mut c_void, code: *mut u32) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;

    pub fn alive(pid: u32) -> bool {
        if pid == 0 {
            return false;
        }
        // SAFETY: the call takes a plain pid and returns an owned handle or
        // null; every returned handle is closed exactly once below.
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return false;
            }
            let mut code = 0u32;
            let queried = GetExitCodeProcess(handle, &mut code);
            CloseHandle(handle);
            queried != 0 && code == STILL_ACTIVE
        }
    }
}

#[cfg(unix)]
mod imp {
    use std::io::Error;

    unsafe extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
    }

    /// Unix `EPERM`: the process exists but belongs to another user. That is
    /// still alive, even though this process may not signal it.
    const EPERM: i32 = 1;

    pub fn alive(pid: u32) -> bool {
        if pid == 0 || pid > i32::MAX as u32 {
            return false;
        }
        // SAFETY: signal 0 performs only the existence/permission check; no
        // signal is delivered.
        let rc = unsafe { kill(pid as i32, 0) };
        if rc == 0 {
            return true;
        }
        Error::last_os_error().raw_os_error() == Some(EPERM)
    }
}

#[cfg(not(any(windows, unix)))]
mod imp {
    pub fn alive(_pid: u32) -> bool {
        false
    }
}

/// Whether `pid` names a live process. A false result can also mean the process
/// exists but cannot be queried; callers must not use this as an exit status.
pub fn process_alive(pid: u32) -> bool {
    imp::alive(pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_current_process_is_alive_and_zero_is_not() {
        assert!(process_alive(std::process::id()));
        assert!(!process_alive(0));
    }

    #[test]
    fn an_impossible_pid_is_not_alive() {
        assert!(!process_alive(u32::MAX));
    }
}
