//! Windows ConPTY implementation.
//!
//! The API shape is deliberately small: pipes in, one merged byte stream out.
//! The child is started with `EXTENDED_STARTUPINFO_PRESENT` and a pseudoconsole
//! attribute; it inherits the console instead of three pipes, which is the whole
//! difference between a terminal and a captured command.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::ptr::{null, null_mut};
use std::thread::{self, JoinHandle};

use h_agent_core::{Error, ErrorKind, Result as CoreResult};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, HANDLE, STILL_ACTIVE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows_sys::Win32::System::Console::{
    ClosePseudoConsole, CreatePseudoConsole, ResizePseudoConsole, COORD, HPCON,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess,
    InitializeProcThreadAttributeList, TerminateProcess, UpdateProcThreadAttribute,
    WaitForSingleObject, EXTENDED_STARTUPINFO_PRESENT, PROCESS_INFORMATION,
    PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, STARTF_USESTDHANDLES, STARTUPINFOEXW,
};

use crate::pty::{PtyOptions, PtyStatus};
use crate::{Observer, Stream};

pub struct PtySession {
    input: HANDLE,
    output: HANDLE,
    process: HANDLE,
    pseudo: HPCON,
    pid: u32,
    reader: Option<JoinHandle<()>>,
    closed: bool,
}

// Win32 handles are process-wide kernel object references and may be used or
// closed from any thread; this session only accesses them through `&mut self`
// (or inside a Mutex), so moving it across threads is sound.
unsafe impl Send for PtySession {}

impl PtySession {
    pub fn start(options: PtyOptions) -> CoreResult<Self> {
        if options.command.trim().is_empty() {
            return Err(Error::new(ErrorKind::Invalid, "exec: pty needs a command"));
        }
        if !(1..=i16::MAX as u16).contains(&options.cols)
            || !(1..=i16::MAX as u16).contains(&options.rows)
        {
            return Err(Error::new(
                ErrorKind::Invalid,
                "exec: pty cols and rows must be between 1 and 32767",
            ));
        }

        let mut input_read: HANDLE = null_mut();
        let mut input_write: HANDLE = null_mut();
        if unsafe { CreatePipe(&mut input_read, &mut input_write, null(), 0) } == 0 {
            return Err(last_error("CreatePipe(input)"));
        }
        let mut output_read: HANDLE = null_mut();
        let mut output_write: HANDLE = null_mut();
        if unsafe { CreatePipe(&mut output_read, &mut output_write, null(), 0) } == 0 {
            close(input_read);
            close(input_write);
            return Err(last_error("CreatePipe(output)"));
        }

        let size = COORD {
            X: options.cols as i16,
            Y: options.rows as i16,
        };
        let mut pseudo: HPCON = 0;
        let hr = unsafe { CreatePseudoConsole(size, input_read, output_write, 0, &mut pseudo) };
        if hr < 0 {
            close(input_read);
            close(output_write);
            close(input_write);
            close(output_read);
            return Err(Error::new(
                ErrorKind::Refused,
                format!(
                    "exec: CreatePseudoConsole failed with HRESULT 0x{hr:08x}; Windows 10 1809 or newer is required"
                ),
            ));
        }

        let mut attributes = match AttributeList::new(pseudo) {
            Ok(attributes) => attributes,
            Err(error) => {
                close(input_read);
                close(output_write);
                close(input_write);
                close(output_read);
                unsafe { ClosePseudoConsole(pseudo) };
                return Err(error);
            }
        };

        let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
        startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        // The pseudoconsole attribute supplies the child's console. Null
        // standard handles plus STARTF_USESTDHANDLES is what node-pty passes:
        // it prevents the child from silently inheriting this process's
        // console, and the pseudoconsole fills the console handles instead.
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = null_mut();
        startup.StartupInfo.hStdOutput = null_mut();
        startup.StartupInfo.hStdError = null_mut();
        startup.lpAttributeList = attributes.as_mut_ptr();

        let mut command_line = command_line(&options.command, &options.args);
        let cwd = options.dir.as_deref().map(wide).unwrap_or_default();
        let cwd_ptr = if cwd.is_empty() { null() } else { cwd.as_ptr() };
        let mut process_info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        let created = unsafe {
            CreateProcessW(
                null(),
                command_line.as_mut_ptr(),
                null(),
                null(),
                // node-pty and the Windows sample insist on FALSE: the
                // pseudoconsole attribute is what carries the console; turning
                // inheritance on leaks unrelated handles into the child.
                0,
                EXTENDED_STARTUPINFO_PRESENT,
                null(),
                cwd_ptr,
                &startup.StartupInfo,
                &mut process_info,
            )
        };
        attributes.delete();
        // The console-side ends must stay open until the child exists; the
        // sample closes them immediately after CreateProcess returns.
        close(input_read);
        close(output_write);
        if created == 0 {
            close(input_write);
            close(output_read);
            unsafe { ClosePseudoConsole(pseudo) };
            return Err(last_error("CreateProcessW"));
        }
        close(process_info.hThread);

        let observer = options.observe.clone();
        // Raw HANDLE pointers are not Send; pass its address and rebuild the
        // handle inside the reader thread (the value stays owned by this
        // session until close_console).
        let output_read_addr = output_read as usize;
        let reader = thread::Builder::new()
            .name(format!("agent-pty-{}", process_info.dwProcessId))
            .spawn(move || read_loop(output_read_addr, observer))
            .map_err(|error| {
                unsafe { TerminateProcess(process_info.hProcess, 1) };
                close(process_info.hProcess);
                close(input_write);
                close(output_read);
                unsafe { ClosePseudoConsole(pseudo) };
                Error::new(ErrorKind::Io, format!("exec: pty reader thread: {error}"))
            })?;

        Ok(Self {
            input: input_write,
            output: output_read,
            process: process_info.hProcess,
            pseudo,
            pid: process_info.dwProcessId,
            reader: Some(reader),
            closed: false,
        })
    }

    pub fn write(&mut self, bytes: &[u8]) -> CoreResult<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        if !self.status().running {
            return Err(Error::new(
                ErrorKind::Conflict,
                format!("exec: pty {} already exited", self.pid),
            ));
        }
        let mut written = 0u32;
        let ok = unsafe {
            WriteFile(
                self.input,
                bytes.as_ptr(),
                bytes.len() as u32,
                &mut written,
                null_mut(),
            )
        };
        if ok == 0 {
            return Err(last_error("WriteFile(pty input)"));
        }
        if written as usize != bytes.len() {
            return Err(Error::new(
                ErrorKind::Io,
                format!(
                    "exec: pty wrote {written} of {} bytes; the input pipe may be full",
                    bytes.len()
                ),
            ));
        }
        Ok(())
    }

    pub fn resize(&mut self, cols: u16, rows: u16) -> CoreResult<()> {
        if !(1..=i16::MAX as u16).contains(&cols) || !(1..=i16::MAX as u16).contains(&rows) {
            return Err(Error::new(
                ErrorKind::Invalid,
                "exec: pty cols and rows must be between 1 and 32767",
            ));
        }
        if !self.status().running {
            return Err(Error::new(
                ErrorKind::Conflict,
                format!("exec: pty {} already exited", self.pid),
            ));
        }
        let hr = unsafe {
            ResizePseudoConsole(
                self.pseudo,
                COORD {
                    X: cols as i16,
                    Y: rows as i16,
                },
            )
        };
        if hr < 0 {
            return Err(Error::new(
                ErrorKind::Io,
                format!("exec: ResizePseudoConsole failed with HRESULT 0x{hr:08x}"),
            ));
        }
        Ok(())
    }

    pub fn kill(&mut self) -> CoreResult<()> {
        if self.closed {
            return Ok(());
        }
        if self.status().running {
            if unsafe { TerminateProcess(self.process, 1) } == 0 {
                return Err(last_error("TerminateProcess(pty)"));
            }
            unsafe { WaitForSingleObject(self.process, 5_000) };
        }
        self.close_console();
        Ok(())
    }

    pub fn status(&mut self) -> PtyStatus {
        let wait = unsafe { WaitForSingleObject(self.process, 0) };
        if wait == WAIT_TIMEOUT {
            return PtyStatus {
                pid: self.pid,
                running: true,
                exit_code: None,
            };
        }
        if wait != WAIT_OBJECT_0 {
            return PtyStatus {
                pid: self.pid,
                running: false,
                exit_code: None,
            };
        }
        let mut code = 0u32;
        let ok = unsafe { GetExitCodeProcess(self.process, &mut code) };
        PtyStatus {
            pid: self.pid,
            running: false,
            exit_code: if ok == 0 || code == STILL_ACTIVE as u32 {
                None
            } else {
                Some(code as i32)
            },
        }
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn take_reader(&mut self) -> Option<JoinHandle<()>> {
        self.reader.take()
    }

    fn close_console(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        if self.pseudo != 0 {
            unsafe { ClosePseudoConsole(self.pseudo) };
            self.pseudo = 0;
        }
        close(self.input);
        close(self.output);
        close(self.process);
        self.input = null_mut();
        self.output = null_mut();
        self.process = null_mut();
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        if !self.closed {
            let status = self.status();
            if status.running {
                unsafe { TerminateProcess(self.process, 1) };
                unsafe { WaitForSingleObject(self.process, 2_000) };
            }
            self.close_console();
        }
    }
}

struct AttributeList {
    list: Vec<usize>,
}

impl AttributeList {
    fn new(pseudo: HPCON) -> CoreResult<Self> {
        let mut bytes = 0usize;
        unsafe { InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut bytes) };
        if bytes == 0 {
            return Err(last_error("InitializeProcThreadAttributeList(size)"));
        }
        let words = bytes.div_ceil(std::mem::size_of::<usize>());
        let mut list = vec![0usize; words.max(1)];
        if unsafe {
            InitializeProcThreadAttributeList(
                list.as_mut_ptr() as *mut std::ffi::c_void,
                1,
                0,
                &mut bytes,
            )
        } == 0
        {
            return Err(last_error("InitializeProcThreadAttributeList"));
        }
        let updated = unsafe {
            UpdateProcThreadAttribute(
                list.as_mut_ptr() as *mut std::ffi::c_void,
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                // HPCON is already the handle value; the attribute copies it,
                // it does not copy a pointer to a stack slot.
                pseudo as *const std::ffi::c_void,
                std::mem::size_of::<HPCON>(),
                null_mut(),
                null(),
            )
        };
        if updated == 0 {
            let error = last_error("UpdateProcThreadAttribute(pseudoconsole)");
            unsafe {
                DeleteProcThreadAttributeList(list.as_mut_ptr() as *mut std::ffi::c_void);
            }
            return Err(error);
        }
        Ok(Self { list })
    }

    fn as_mut_ptr(&mut self) -> *mut std::ffi::c_void {
        self.list.as_mut_ptr() as *mut std::ffi::c_void
    }

    fn delete(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.as_mut_ptr()) };
    }
}

fn read_loop(output_addr: usize, observer: Option<Observer>) {
    let output = output_addr as HANDLE;
    let mut buffer = [0u8; 8192];
    loop {
        let mut read = 0u32;
        let ok = unsafe {
            ReadFile(
                output,
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                &mut read,
                null_mut(),
            )
        };
        if ok == 0 || read == 0 {
            break;
        }
        if let Some(observer) = &observer {
            let chunk = &buffer[..read as usize];
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                observer(Stream::Out, chunk);
            }));
        }
    }
}

fn command_line(program: &str, args: &[String]) -> Vec<u16> {
    let mut line = quote(program);
    for arg in args {
        line.push(' ');
        line.push_str(&quote(arg));
    }
    wide(&line)
}

fn quote(value: &str) -> String {
    if value.is_empty() {
        return "\"\"".to_string();
    }
    let needs_quotes = value.chars().any(|ch| ch == ' ' || ch == '\t' || ch == '"');
    if !needs_quotes {
        return value.to_string();
    }
    let mut out = String::from("\"");
    let mut slashes = 0usize;
    for ch in value.chars() {
        match ch {
            '\\' => slashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(slashes * 2 + 1));
                out.push('"');
                slashes = 0;
            }
            other => {
                out.push_str(&"\\".repeat(slashes));
                slashes = 0;
                out.push(other);
            }
        }
    }
    out.push_str(&"\\".repeat(slashes * 2));
    out.push('"');
    out
}

fn wide(value: &str) -> Vec<u16> {
    OsStr::new(value)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn last_error(what: &str) -> Error {
    let code = unsafe { GetLastError() };
    Error::new(
        ErrorKind::Io,
        format!("exec: pty: {what} failed with Win32 error {code}"),
    )
}

fn close(handle: HANDLE) {
    if !handle.is_null() {
        unsafe { CloseHandle(handle) };
    }
}
