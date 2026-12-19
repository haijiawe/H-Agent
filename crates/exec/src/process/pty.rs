//! A terminal session primitive, not a shell tool.
//!
//! On Windows the session is a real ConPTY (`pty_windows.rs`); on Unix it is
//! an `openpty`/`fork`/`execvp` pseudoterminal (`pty_unix.rs`). Platforms with
//! neither return a typed unsupported error rather than a pipe pretending to
//! be a terminal. The tool layer decides whether the capability is registered;
//! this crate only owns the process and its bytes.
//!
//! A PTY cannot be confined by the existing Windows enforcer: that enforcer
//! installs an AppContainer by rewriting a `std::process::Command`, while ConPTY
//! needs `CreateProcessW` with a startup attribute list. Unix PTYs fork and
//! exec directly, so they cannot be wrapped by the Unix sandbox either. Rather
//! than spawn a child the enforcer cannot see, the tool is registered only in
//! `full-access`.

use std::time::Duration;

use h_agent_core::Result as CoreResult;

use crate::Observer;

/// How to start one terminal session.
#[derive(Clone)]
pub struct PtyOptions {
    pub command: String,
    pub args: Vec<String>,
    pub dir: Option<String>,
    pub cols: u16,
    pub rows: u16,
    /// Called on the reader thread for every chunk of merged terminal output.
    pub observe: Option<Observer>,
}

impl Default for PtyOptions {
    fn default() -> Self {
        Self {
            command: String::new(),
            args: Vec::new(),
            dir: None,
            cols: 120,
            rows: 30,
            observe: None,
        }
    }
}

/// A snapshot of the session's process state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PtyStatus {
    pub pid: u32,
    pub running: bool,
    pub exit_code: Option<i32>,
}

/// A terminal session.
#[cfg(windows)]
pub struct PtySession {
    inner: pty_windows::PtySession,
}

#[cfg(windows)]
impl PtySession {
    /// Start a process attached to a fresh pseudoconsole.
    pub fn start(options: PtyOptions) -> CoreResult<Self> {
        Ok(Self {
            inner: pty_windows::PtySession::start(options)?,
        })
    }

    /// Write bytes to the terminal's input.
    pub fn write(&mut self, bytes: &[u8]) -> CoreResult<()> {
        self.inner.write(bytes)
    }

    /// Resize the terminal; the next screen redraw uses the new size.
    pub fn resize(&mut self, cols: u16, rows: u16) -> CoreResult<()> {
        self.inner.resize(cols, rows)
    }

    /// Ask the session to terminate. Idempotent.
    pub fn kill(&mut self) -> CoreResult<()> {
        self.inner.kill()
    }

    /// Poll the process without blocking.
    pub fn status(&mut self) -> PtyStatus {
        self.inner.status()
    }

    pub fn pid(&self) -> u32 {
        self.inner.pid()
    }

    /// The reader thread's join handle, if it is still owned.
    pub fn reader(&mut self) -> Option<std::thread::JoinHandle<()>> {
        self.inner.take_reader()
    }

    /// How long a caller should wait for output after a write.
    pub fn poll_interval() -> Duration {
        Duration::from_millis(50)
    }

    /// Whether the foreground process group appears to be blocked reading
    /// standard input. Windows has no portable read-blocking probe (DSH reports
    /// false here too), so callers fall back to output silence.
    pub fn input_waiting(&mut self) -> bool {
        false
    }
}

#[cfg(unix)]
pub struct PtySession {
    inner: pty_unix::PtySession,
}

#[cfg(unix)]
impl PtySession {
    /// Start a process attached to a fresh POSIX pseudoterminal.
    pub fn start(options: PtyOptions) -> CoreResult<Self> {
        Ok(Self {
            inner: pty_unix::PtySession::start(options)?,
        })
    }

    pub fn write(&mut self, bytes: &[u8]) -> CoreResult<()> {
        self.inner.write(bytes)
    }

    pub fn resize(&mut self, cols: u16, rows: u16) -> CoreResult<()> {
        self.inner.resize(cols, rows)
    }

    pub fn kill(&mut self) -> CoreResult<()> {
        self.inner.kill()
    }

    pub fn status(&mut self) -> PtyStatus {
        self.inner.status()
    }

    pub fn pid(&self) -> u32 {
        self.inner.pid()
    }

    pub fn reader(&mut self) -> Option<std::thread::JoinHandle<()>> {
        self.inner.take_reader()
    }

    pub fn poll_interval() -> Duration {
        Duration::from_millis(50)
    }

    /// Whether the foreground process group appears to be blocked reading
    /// standard input (Linux `/proc/<pid>/syscall`; false on other Unixes).
    pub fn input_waiting(&mut self) -> bool {
        self.inner.input_waiting()
    }
}

#[cfg(not(any(windows, unix)))]
pub struct PtySession {
    _private: (),
}

#[cfg(not(any(windows, unix)))]
impl PtySession {
    pub fn start(_options: PtyOptions) -> CoreResult<Self> {
        Err(unsupported())
    }

    pub fn write(&mut self, _bytes: &[u8]) -> CoreResult<()> {
        Err(unsupported())
    }

    pub fn resize(&mut self, _cols: u16, _rows: u16) -> CoreResult<()> {
        Err(unsupported())
    }

    pub fn kill(&mut self) -> CoreResult<()> {
        Err(unsupported())
    }

    pub fn status(&mut self) -> PtyStatus {
        PtyStatus {
            pid: 0,
            running: false,
            exit_code: None,
        }
    }

    pub fn pid(&self) -> u32 {
        0
    }

    pub fn reader(&mut self) -> Option<std::thread::JoinHandle<()>> {
        None
    }

    pub fn poll_interval() -> Duration {
        Duration::from_millis(50)
    }

    pub fn input_waiting(&mut self) -> bool {
        false
    }
}

#[cfg(not(any(windows, unix)))]
fn unsupported() -> h_agent_core::Error {
    h_agent_core::Error::new(
        h_agent_core::ErrorKind::Refused,
        "exec: pty is not supported on this platform",
    )
}

#[cfg(windows)]
#[path = "pty_windows.rs"]
mod pty_windows;

#[cfg(unix)]
#[path = "pty_unix.rs"]
mod pty_unix;

/// The process group id (field 5) from a Linux `/proc/<pid>/stat` line. The
/// command name in parentheses can contain spaces, so parsing starts after the
/// last `)`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn process_group_from_stat(stat: &str) -> Option<i32> {
    let tail = &stat[stat.rfind(')')? + 1..];
    let mut fields = tail.split_whitespace();
    let _state = fields.next()?;
    let _ppid = fields.next()?;
    fields.next()?.parse().ok()
}

/// The terminal foreground process group id (field 8) from `/proc/<pid>/stat`.
/// Zero or negative means the process has no controlling terminal foreground.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn foreground_pgrp_from_stat(stat: &str) -> Option<i32> {
    let tail = &stat[stat.rfind(')')? + 1..];
    let mut fields = tail.split_whitespace();
    for _ in 0..5 {
        fields.next()?;
    }
    let tpgid: i32 = fields.next()?.parse().ok()?;
    (tpgid > 0).then_some(tpgid)
}

/// Whether a Linux `/proc/<pid>/syscall` line says this thread is blocked in
/// `read(fd=0, ...)` or `readv(fd=0, ...)`. Numbers are per architecture; an
/// architecture we do not know is reported false rather than guessed.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn syscall_reads_stdin(syscall: &str) -> bool {
    #[cfg(target_arch = "x86_64")]
    const READ_CALLS: &[u32] = &[0, 19];
    #[cfg(target_arch = "aarch64")]
    const READ_CALLS: &[u32] = &[63, 65];
    #[cfg(target_arch = "x86")]
    const READ_CALLS: &[u32] = &[3, 145];
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64", target_arch = "x86")))]
    return {
        let _ = syscall;
        false
    };
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64", target_arch = "x86"))]
    {
        let mut fields = syscall.split_whitespace();
        let Some(call) = fields.next().and_then(|value| value.parse::<u32>().ok()) else {
            return false;
        };
        if !READ_CALLS.contains(&call) {
            return false;
        }
        let Some(fd_text) = fields.next() else {
            return false;
        };
        let fd = if let Some(hex) = fd_text.strip_prefix("0x") {
            u64::from_str_radix(hex, 16).ok()
        } else {
            fd_text.parse::<u64>().ok()
        };
        fd == Some(0)
    }
}

#[cfg(test)]
mod stat_tests {
    use super::*;

    #[test]
    fn parses_proc_stat_fields_past_a_command_with_spaces() {
        let stat = "4242 (bash (interactive)) S 4100 4242 4200 34816 4242 4194304 100 0 0 0 0 0 0 0 20 0 1 0 100 0 0";
        assert_eq!(process_group_from_stat(stat), Some(4242));
        assert_eq!(foreground_pgrp_from_stat(stat), Some(4242));
        let background = "700 (cat) S 4100 4242 4200 34816 500 0 0 0";
        assert_eq!(process_group_from_stat(background), Some(4242));
        assert_eq!(foreground_pgrp_from_stat(background), Some(500));
        let no_tty = "1 (init) S 0 1 1 0 -1 0 0";
        assert_eq!(foreground_pgrp_from_stat(no_tty), None);
    }

    #[test]
    fn only_read_on_fd_zero_counts_as_waiting_for_stdin() {
        #[cfg(target_arch = "x86_64")]
        {
            assert!(syscall_reads_stdin("0 0x0 0x7ffd 0x1000 0 0 0 0"));
            assert!(syscall_reads_stdin("19 0x0 0x7ffd 0x10 0 0 0 0"));
            assert!(!syscall_reads_stdin("0 0x3 0x7ffd 0x1000 0 0 0 0"));
            assert!(!syscall_reads_stdin("1 0x1 0x7ffd 0x10 0 0 0 0"));
        }
        assert!(!syscall_reads_stdin("running"));
        assert!(!syscall_reads_stdin("-1 0x2 0x0"));
    }
}
