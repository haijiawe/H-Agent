//! A terminal session primitive, not a shell tool.
//!
//! On Windows the session is a real ConPTY (`pty_windows.rs`); on every other
//! platform `start` returns a typed unsupported error rather than a pipe
//! pretending to be a terminal. The tool layer decides whether the capability
//! is registered; this crate only owns the process and its bytes.
//!
//! A PTY cannot be confined by the existing Windows enforcer: that enforcer
//! installs an AppContainer by rewriting a `std::process::Command`, while ConPTY
//! needs `CreateProcessW` with a startup attribute list. Rather than spawn a
//! child the enforcer cannot see, the tool is registered only in `full-access`.

use std::time::Duration;

use haijiawe_core::Result as CoreResult;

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
}

#[cfg(not(windows))]
pub struct PtySession {
    _private: (),
}

#[cfg(not(windows))]
impl PtySession {
    pub fn start(_options: PtyOptions) -> CoreResult<Self> {
        Err(haijiawe_core::Error::new(
            haijiawe_core::ErrorKind::Refused,
            "exec: pty is only supported on Windows",
        ))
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
}

#[cfg(not(windows))]
fn unsupported() -> haijiawe_core::Error {
    haijiawe_core::Error::new(
        haijiawe_core::ErrorKind::Refused,
        "exec: pty is only supported on Windows",
    )
}

#[cfg(windows)]
#[path = "pty_windows.rs"]
mod pty_windows;
