//! POSIX PTY implementation (Linux, macOS, BSD).
//!
//! `openpty` allocates the master/slave pair, `fork` gives us the child, and
//! the child makes the slave its controlling terminal before `execvp`. The
//! parent keeps only the master fd: writes go straight to it and one reader
//! thread turns everything the terminal echoes or prints into the observer's
//! byte stream. Resize is `TIOCSWINSZ`; kill signals the child's process group
//! so a shell's foreground job goes with it.

use std::ffi::CString;
use std::os::fd::RawFd;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use h_agent_core::{Error, ErrorKind, Result as CoreResult};

use super::{exited_error, validate_size};
use crate::pty::{PtyOptions, PtyStatus};
use crate::{Observer, Stream};

/// Upper bound on one `write` into the pty master. The fd is non-blocking so a
/// full input buffer cannot park the caller forever; bytes written before the
/// deadline still count, and the error reports how far the write got.
const PTY_WRITE_TIMEOUT: Duration = Duration::from_secs(5);

pub struct PtySession {
    master: RawFd,
    pid: libc::pid_t,
    exit_code: Option<i32>,
    reaped: bool,
    closed: bool,
    reader: Option<JoinHandle<()>>,
}

impl PtySession {
    pub fn start(options: PtyOptions) -> CoreResult<Self> {
        if options.command.trim().is_empty() {
            return Err(Error::new(ErrorKind::Invalid, "exec: pty needs a command"));
        }
        validate_size(options.cols, options.rows)?;

        // Everything the child touches after fork is prepared here: allocating
        // in a forked child of a multi-threaded process can deadlock on a lock
        // another thread held at fork time.
        let program = CString::new(options.command.as_str())
            .map_err(|_| Error::new(ErrorKind::Invalid, "exec: pty command contains a NUL byte"))?;
        let mut argv: Vec<CString> = Vec::with_capacity(options.args.len() + 1);
        argv.push(program.clone());
        for arg in &options.args {
            argv.push(CString::new(arg.as_str()).map_err(|_| {
                Error::new(ErrorKind::Invalid, "exec: pty arg contains a NUL byte")
            })?);
        }
        let mut argv_ptrs: Vec<*const libc::c_char> = argv.iter().map(|arg| arg.as_ptr()).collect();
        argv_ptrs.push(std::ptr::null());
        let dir = match &options.dir {
            Some(dir) => Some(CString::new(dir.as_str()).map_err(|_| {
                Error::new(ErrorKind::Invalid, "exec: pty dir contains a NUL byte")
            })?),
            None => None,
        };

        let (master, slave) = open_pair(options.cols, options.rows)?;
        if set_window_size(master, options.cols, options.rows).is_err() {
            let error = last_error("ioctl(TIOCSWINSZ)");
            close_fd(master);
            close_fd(slave);
            return Err(error);
        }

        let pid = unsafe { libc::fork() };
        if pid < 0 {
            let error = last_error("fork");
            close_fd(master);
            close_fd(slave);
            return Err(error);
        }
        if pid == 0 {
            // Child: async-signal-safe calls only, then execvp or _exit.
            unsafe {
                close_fd(master);
                libc::setsid();
                libc::ioctl(slave, libc::TIOCSCTTY as _, 0);
                libc::dup2(slave, 0);
                libc::dup2(slave, 1);
                libc::dup2(slave, 2);
                if slave > 2 {
                    close_fd(slave);
                }
                if let Some(dir) = &dir {
                    libc::chdir(dir.as_ptr());
                }
                libc::execvp(argv_ptrs[0], argv_ptrs.as_ptr());
                let message = b"exec: pty: execvp failed\n";
                libc::write(2, message.as_ptr() as *const libc::c_void, message.len());
                libc::_exit(127);
            }
        }

        // Parent: the slave belongs to the child now; keeping it open here
        // would hide EOF from the reader thread after the child exits.
        close_fd(slave);
        // Non-blocking is shared by `master` and the dup used by the reader
        // thread: writes get a deadline via poll(POLLOUT), and the reader waits
        // with poll(POLLIN) instead of spinning on EAGAIN.
        if let Err(error) = set_nonblocking(master) {
            terminate_and_reap(pid);
            close_fd(master);
            return Err(Error::new(
                ErrorKind::Io,
                format!("exec: pty: fcntl(O_NONBLOCK) failed: {error}"),
            ));
        }
        let read_fd = unsafe { libc::dup(master) };
        if read_fd < 0 {
            let error = last_error("dup");
            terminate_and_reap(pid);
            close_fd(master);
            return Err(error);
        }
        let observer = options.observe.clone();
        let reader = match thread::Builder::new()
            .name(format!("agent-pty-{pid}"))
            .spawn(move || read_loop(read_fd, observer))
        {
            Ok(reader) => reader,
            Err(error) => {
                close_fd(read_fd);
                terminate_and_reap(pid);
                close_fd(master);
                return Err(Error::new(
                    ErrorKind::Io,
                    format!("exec: pty reader thread: {error}"),
                ));
            }
        };

        Ok(Self {
            master,
            pid,
            exit_code: None,
            reaped: false,
            closed: false,
            reader: Some(reader),
        })
    }

    pub fn write(&mut self, bytes: &[u8]) -> CoreResult<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        if !self.status().running {
            return Err(exited_error(self.pid as u32));
        }
        let deadline = Instant::now() + PTY_WRITE_TIMEOUT;
        let mut offset = 0usize;
        let timed_out = |offset: usize| {
            Error::new(
                ErrorKind::Io,
                format!(
                    "exec: pty write timed out after {}s; wrote {offset} of {} bytes",
                    PTY_WRITE_TIMEOUT.as_secs(),
                    bytes.len()
                ),
            )
        };
        while offset < bytes.len() {
            let written = unsafe {
                libc::write(
                    self.master,
                    bytes[offset..].as_ptr() as *const libc::c_void,
                    bytes.len() - offset,
                )
            };
            if written < 0 {
                let error = std::io::Error::last_os_error();
                match error.kind() {
                    std::io::ErrorKind::Interrupted => continue,
                    std::io::ErrorKind::WouldBlock => {
                        if !poll_ready(self.master, libc::POLLOUT, deadline).map_err(
                            |poll_error| {
                                Error::new(
                                    ErrorKind::Io,
                                    format!("exec: pty poll(POLLOUT) failed: {poll_error}"),
                                )
                            },
                        )? {
                            return Err(timed_out(offset));
                        }
                        continue;
                    }
                    _ => {
                        return Err(Error::new(
                            ErrorKind::Io,
                            format!("exec: pty write failed: {error}"),
                        ));
                    }
                }
            }
            if written == 0 {
                break;
            }
            offset += written as usize;
        }
        if offset != bytes.len() {
            return Err(Error::new(
                ErrorKind::Io,
                format!(
                    "exec: pty wrote {offset} of {} bytes; the input buffer may be full",
                    bytes.len()
                ),
            ));
        }
        Ok(())
    }

    pub fn resize(&mut self, cols: u16, rows: u16) -> CoreResult<()> {
        validate_size(cols, rows)?;
        if !self.status().running {
            return Err(exited_error(self.pid as u32));
        }
        set_window_size(self.master, cols, rows).map_err(|_| last_error("ioctl(TIOCSWINSZ)"))?;
        Ok(())
    }

    pub fn kill(&mut self) -> CoreResult<()> {
        if self.closed {
            return Ok(());
        }
        self.closed = true;
        if self.status().running {
            // Signal the whole process group: setsid made the child its leader.
            unsafe { libc::kill(-self.pid, libc::SIGTERM) };
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                if !self.status().running {
                    break;
                }
                thread::sleep(Duration::from_millis(20));
            }
            if self.status().running {
                unsafe { libc::kill(-self.pid, libc::SIGKILL) };
                self.reap_blocking();
            }
        }
        close_fd(self.master);
        self.master = -1;
        Ok(())
    }

    pub fn status(&mut self) -> PtyStatus {
        if self.reaped {
            return PtyStatus {
                pid: self.pid as u32,
                running: false,
                exit_code: self.exit_code,
            };
        }
        let mut raw = 0;
        let waited = loop {
            let rc = unsafe { libc::waitpid(self.pid, &mut raw, libc::WNOHANG) };
            if rc < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            break rc;
        };
        if waited == 0 {
            return PtyStatus {
                pid: self.pid as u32,
                running: true,
                exit_code: None,
            };
        }
        self.reaped = true;
        self.exit_code = if waited == self.pid {
            decode_status(raw)
        } else {
            None
        };
        PtyStatus {
            pid: self.pid as u32,
            running: false,
            exit_code: self.exit_code,
        }
    }

    pub fn pid(&self) -> u32 {
        self.pid as u32
    }

    pub fn take_reader(&mut self) -> Option<JoinHandle<()>> {
        self.reader.take()
    }

    /// Whether the foreground process group on this pty looks blocked reading
    /// standard input. Linux exposes the info through procfs: the pty's own
    /// `/proc/<pid>/stat` names the foreground process group (tpgid), and a
    /// task in that group blocked in `read(0, ...)`/`readv(0, ...)` is waiting
    /// for input. Other Unixes (and restricted procfs) answer false, so the
    /// caller falls back to output silence rather than guessing.
    pub fn input_waiting(&mut self) -> bool {
        if !self.status().running {
            return false;
        }
        #[cfg(target_os = "linux")]
        {
            let self_stat = match std::fs::read_to_string(format!("/proc/{}/stat", self.pid)) {
                Ok(stat) => stat,
                Err(_) => return false,
            };
            let Some(tpgid) = super::foreground_pgrp_from_stat(&self_stat) else {
                return false;
            };
            let Ok(proc_entries) = std::fs::read_dir("/proc") else {
                return false;
            };
            for entry in proc_entries.flatten() {
                let name = entry.file_name();
                let Some(text) = name.to_str() else {
                    continue;
                };
                if !text.bytes().all(|byte| byte.is_ascii_digit()) {
                    continue;
                }
                let process_dir = entry.path();
                let Ok(stat) = std::fs::read_to_string(process_dir.join("stat")) else {
                    continue;
                };
                if super::process_group_from_stat(&stat) != Some(tpgid) {
                    continue;
                }
                if task_waits_for_stdin(process_dir.join("task").join(text).join("syscall")) {
                    return true;
                }
                if let Ok(tasks) = std::fs::read_dir(process_dir.join("task")) {
                    for task in tasks.flatten() {
                        if task_waits_for_stdin(task.path().join("syscall")) {
                            return true;
                        }
                    }
                }
            }
            false
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }

    fn reap_blocking(&mut self) {
        if self.reaped {
            return;
        }
        let mut raw = 0;
        loop {
            let rc = unsafe { libc::waitpid(self.pid, &mut raw, 0) };
            if rc < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            self.reaped = true;
            self.exit_code = if rc == self.pid {
                decode_status(raw)
            } else {
                None
            };
            break;
        }
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        if !self.closed {
            let _ = self.kill();
        }
    }
}

/// Open a master/slave pseudoterminal pair.
///
/// Linux uses `posix_openpt` so the binary does not depend on `libutil` (on
/// glibc older than 2.34 `openpty` lives there, and glibc 2.34+ moved it into
/// libc). The BSDs and macOS keep `openpty` in libSystem/libc, so they use it
/// directly.
#[cfg(target_os = "linux")]
fn open_pair(_cols: u16, _rows: u16) -> CoreResult<(RawFd, RawFd)> {
    let master = unsafe { libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY) };
    if master < 0 {
        return Err(last_error("posix_openpt"));
    }
    if unsafe { libc::grantpt(master) } != 0 {
        let error = last_error("grantpt");
        close_fd(master);
        return Err(error);
    }
    if unsafe { libc::unlockpt(master) } != 0 {
        let error = last_error("unlockpt");
        close_fd(master);
        return Err(error);
    }
    let mut name = [0 as libc::c_char; 128];
    if unsafe { libc::ptsname_r(master, name.as_mut_ptr(), name.len()) } != 0 {
        let error = last_error("ptsname_r");
        close_fd(master);
        return Err(error);
    }
    let slave = unsafe { libc::open(name.as_ptr(), libc::O_RDWR | libc::O_NOCTTY) };
    if slave < 0 {
        let error = last_error("open(pty slave)");
        close_fd(master);
        return Err(error);
    }
    Ok((master, slave))
}

#[cfg(all(unix, not(target_os = "linux")))]
fn open_pair(cols: u16, rows: u16) -> CoreResult<(RawFd, RawFd)> {
    let mut master: libc::c_int = -1;
    let mut slave: libc::c_int = -1;
    let mut size = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let opened = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size as *mut libc::winsize,
        )
    };
    if opened != 0 {
        return Err(last_error("openpty"));
    }
    Ok((master, slave))
}

fn set_window_size(fd: RawFd, cols: u16, rows: u16) -> std::io::Result<()> {
    let size = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let rc = unsafe { libc::ioctl(fd, libc::TIOCSWINSZ as _, &size as *const libc::winsize) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

fn read_loop(fd: RawFd, observer: Option<Observer>) {
    let mut buffer = [0u8; 8192];
    loop {
        // The fd is non-blocking, so wait in bounded slices instead of
        // spinning on EAGAIN. POLLHUP/POLLERR also wake the poll, letting the
        // read below observe EOF or EIO and exit.
        match poll_ready(
            fd,
            libc::POLLIN,
            Instant::now() + Duration::from_millis(200),
        ) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(_) => break,
        }
        let read =
            unsafe { libc::read(fd, buffer.as_mut_ptr() as *mut libc::c_void, buffer.len()) };
        if read < 0 {
            let kind = std::io::Error::last_os_error().kind();
            if kind == std::io::ErrorKind::Interrupted || kind == std::io::ErrorKind::WouldBlock {
                continue;
            }
            break;
        }
        if read == 0 {
            break;
        }
        if let Some(observer) = &observer {
            let chunk = &buffer[..read as usize];
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                observer(Stream::Out, chunk);
            }));
        }
    }
    close_fd(fd);
}

/// Wait until `fd` is ready for `events` or `deadline` passes. Returns `false`
/// on timeout; `POLLHUP`/`POLLERR`/`POLLNVAL` count as ready so the caller's
/// read or write surfaces the real condition.
fn poll_ready(fd: RawFd, events: libc::c_short, deadline: Instant) -> std::io::Result<bool> {
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let timeout_ms = remaining.as_millis().min(i32::MAX as u128) as libc::c_int;
        let mut descriptor = libc::pollfd {
            fd,
            events,
            revents: 0,
        };
        let rc = unsafe { libc::poll(&mut descriptor, 1, timeout_ms) };
        if rc < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        return Ok(rc > 0);
    }
}

fn set_nonblocking(fd: RawFd) -> std::io::Result<()> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return Err(std::io::Error::last_os_error());
    }
    if unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn task_waits_for_stdin(path: std::path::PathBuf) -> bool {
    match std::fs::read_to_string(path) {
        Ok(text) => super::syscall_reads_stdin(&text),
        Err(_) => false,
    }
}

fn decode_status(raw: libc::c_int) -> Option<i32> {
    if libc::WIFEXITED(raw) {
        Some(libc::WEXITSTATUS(raw))
    } else if libc::WIFSIGNALED(raw) {
        Some(128 + libc::WTERMSIG(raw))
    } else {
        None
    }
}

fn terminate_and_reap(pid: libc::pid_t) {
    unsafe {
        libc::kill(-pid, libc::SIGKILL);
        libc::kill(pid, libc::SIGKILL);
        libc::waitpid(pid, std::ptr::null_mut(), 0);
    }
}

fn close_fd(fd: RawFd) {
    if fd >= 0 {
        unsafe { libc::close(fd) };
    }
}

fn last_error(what: &str) -> Error {
    Error::new(
        ErrorKind::Io,
        format!(
            "exec: pty: {what} failed: {}",
            std::io::Error::last_os_error()
        ),
    )
}
