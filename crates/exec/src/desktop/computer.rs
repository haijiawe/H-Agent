//! Real desktop input and screen capture.
//!
//! This lives in `h-agent-exec` because `h-agent-tool` forbids `unsafe`: the
//! syscalls and GDI handles are a platform primitive, not a tool concern. The
//! public surface is deliberately small and safe; every function says what it
//! did or returns the Win32 failure that stopped it.
//!
//! Monitors are enumerated and addressed individually; every monitor's
//! rectangle is in physical virtual-desktop pixels (which can be negative for a
//! display left of or above the primary). Input coordinates are virtual-desktop
//! pixels and must fall inside some monitor. No geometry is guessed.
//!
//! Visible top-level windows can be enumerated and brought to the foreground.
//! Only the Windows backend is implemented.

use std::path::Path;

/// One display in the virtual desktop. `index` is the stable ordinal used by
/// `screenshot` and `monitors`; `primary` marks the display Windows treats as
/// primary (coordinates `0,0` at its top-left).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Monitor {
    pub index: u32,
    pub primary: bool,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Monitor {
    /// Is this virtual-desktop point inside the monitor?
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x
            && y >= self.y
            && (x as i64) < self.x as i64 + self.width as i64
            && (y as i64) < self.y as i64 + self.height as i64
    }
}

/// One visible top-level window.
///
/// The handle is a Win32 `HWND` narrowed to `i64` so callers do not need the
/// platform type. It is only meaningful on the desktop that produced it, and it
/// can be reused by Windows after the window closes; every action re-checks it
/// with `IsWindow`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Window {
    pub handle: i64,
    pub title: String,
    pub process_id: u32,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub minimized: bool,
}

/// Mouse button for [`click`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
}

impl Button {
    /// The wire spelling used by the desktop preview (and its overlay).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Middle => "middle",
        }
    }
}

/// What the last pointer action was. The preview uses it to draw a click pulse
/// and to tell a plain move from a drag step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerAction {
    Move,
    Click,
    Drag,
    Scroll,
}

impl PointerAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Move => "move",
            Self::Click => "click",
            Self::Drag => "drag",
            Self::Scroll => "scroll",
        }
    }
}

/// Where the pointer was last seen and what it just did.
#[derive(Clone, Debug, PartialEq)]
pub struct Pointer {
    pub x: i32,
    pub y: i32,
    pub action: PointerAction,
    pub at_ms: u64,
}

/// The latest drag, kept for a short while after release so a polling preview
/// does not miss a drag that finished between two frames.
#[derive(Clone, Debug, PartialEq)]
pub struct Drag {
    pub from_x: i32,
    pub from_y: i32,
    pub to_x: i32,
    pub to_y: i32,
    pub button: Button,
    /// 0.0 at the press point, 1.0 at the release point.
    pub progress: f64,
    pub active: bool,
    pub started_ms: u64,
    pub updated_ms: u64,
}

/// A small in-process mirror of what the computer tool is doing. It is
/// advisory only: screen capture never reads it, and a lost update only costs
/// one frame of the preview overlay.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Activity {
    pub pointer: Option<Pointer>,
    pub drag: Option<Drag>,
}

/// A finished drag stays visible for this long so the next poll can draw it.
const DRAG_LINGER_MS: u64 = 1_600;

fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

impl Activity {
    #[cfg(any(windows, test))]
    fn note_pointer(&mut self, x: i32, y: i32, action: PointerAction, now: u64) {
        self.pointer = Some(Pointer {
            x,
            y,
            action,
            at_ms: now,
        });
        if self.drag.as_ref().is_some_and(|drag| !drag.active) {
            self.drag = None;
        }
    }

    #[cfg(any(windows, test))]
    fn begin_drag(
        &mut self,
        from_x: i32,
        from_y: i32,
        to_x: i32,
        to_y: i32,
        button: Button,
        now: u64,
    ) {
        self.pointer = Some(Pointer {
            x: from_x,
            y: from_y,
            action: PointerAction::Drag,
            at_ms: now,
        });
        self.drag = Some(Drag {
            from_x,
            from_y,
            to_x,
            to_y,
            button,
            progress: 0.0,
            active: true,
            started_ms: now,
            updated_ms: now,
        });
    }

    #[cfg(any(windows, test))]
    fn advance_drag(&mut self, x: i32, y: i32, progress: f64, now: u64) {
        let progress = progress.clamp(0.0, 1.0);
        self.pointer = Some(Pointer {
            x,
            y,
            action: PointerAction::Drag,
            at_ms: now,
        });
        if let Some(drag) = &mut self.drag {
            drag.progress = progress;
            drag.updated_ms = now;
        }
    }

    #[cfg(any(windows, test))]
    fn finish_drag(&mut self, x: i32, y: i32, progress: f64, now: u64) {
        let progress = progress.clamp(0.0, 1.0);
        self.pointer = Some(Pointer {
            x,
            y,
            action: PointerAction::Drag,
            at_ms: now,
        });
        if let Some(drag) = &mut self.drag {
            drag.active = false;
            drag.progress = progress;
            drag.updated_ms = now;
        }
    }

    fn prune(&mut self, now: u64) {
        if let Some(drag) = &self.drag {
            if !drag.active && now.saturating_sub(drag.updated_ms) > DRAG_LINGER_MS {
                self.drag = None;
            }
        }
    }
}

static ACTIVITY: std::sync::Mutex<Activity> = std::sync::Mutex::new(Activity {
    pointer: None,
    drag: None,
});

fn with_activity<R>(change: impl FnOnce(&mut Activity) -> R) -> R {
    let mut guard = match ACTIVITY.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    change(&mut guard)
}

#[cfg(windows)]
fn note_pointer(x: i32, y: i32, action: PointerAction) {
    let now = unix_ms();
    with_activity(|activity| activity.note_pointer(x, y, action, now));
}

#[cfg(windows)]
fn begin_drag(from_x: i32, from_y: i32, to_x: i32, to_y: i32, button: Button) {
    let now = unix_ms();
    with_activity(|activity| activity.begin_drag(from_x, from_y, to_x, to_y, button, now));
}

#[cfg(windows)]
fn advance_drag(x: i32, y: i32, progress: f64) {
    let now = unix_ms();
    with_activity(|activity| activity.advance_drag(x, y, progress, now));
}

#[cfg(windows)]
fn finish_drag(x: i32, y: i32, progress: f64) {
    let now = unix_ms();
    with_activity(|activity| activity.finish_drag(x, y, progress, now));
}

/// What the computer tool last did on screen. Finished drags are dropped once
/// 1.6 seconds have passed since release.
pub fn activity() -> Activity {
    let now = unix_ms();
    with_activity(|activity| {
        activity.prune(now);
        activity.clone()
    })
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::fs;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{mpsc, Once};
    use std::time::Duration;

    type Hdc = isize;
    type Hbitmap = isize;
    type Hgdiobj = isize;
    type Hwnd = isize;
    type Hmonitor = isize;
    type Hinstance = isize;
    type Lresult = isize;
    type Wparam = usize;
    type Lparam = isize;

    const WM_DISPLAYCHANGE: u32 = 0x007E;
    const WM_DEVICECHANGE: u32 = 0x0219;
    const DBT_DEVICEARRIVAL: usize = 0x8000;
    const DBT_DEVICEREMOVECOMPLETE: usize = 0x8004;
    const DBT_DEVICEREMOVEPENDING: usize = 0x8003;
    const DBT_DEVTYP_DEVICEINTERFACE: u32 = 5;
    const WS_POPUP: u32 = 0x8000_0000;
    const ERROR_CLASS_ALREADY_EXISTS: u32 = 1410;
    const DISPLAY_WATCHER_CLASS: &[u16] = &[
        b'H' as u16,
        b'A' as u16,
        b'g' as u16,
        b'e' as u16,
        b'n' as u16,
        b't' as u16,
        b'D' as u16,
        b'i' as u16,
        b's' as u16,
        b'p' as u16,
        b'l' as u16,
        b'a' as u16,
        b'y' as u16,
        b'W' as u16,
        b'a' as u16,
        b't' as u16,
        b'c' as u16,
        b'h' as u16,
        b'e' as u16,
        b'r' as u16,
        0,
    ];

    const SM_CXSCREEN: i32 = 0;
    const SM_CYSCREEN: i32 = 1;
    const MONITORINFOF_PRIMARY: u32 = 1;
    const SRCCOPY: u32 = 0x00CC_0020;
    const DIB_RGB_COLORS: u32 = 0;
    const BI_RGB: u32 = 0;
    const SW_RESTORE: i32 = 9;
    const MAX_TITLE_UNITS: i32 = 1024;

    const INPUT_KEYBOARD: u32 = 1;
    const KEYEVENTF_KEYUP: u32 = 0x0002;
    const KEYEVENTF_UNICODE: u32 = 0x0004;

    const MOUSEEVENTF_LEFTDOWN: u32 = 0x0002;
    const MOUSEEVENTF_LEFTUP: u32 = 0x0004;
    const MOUSEEVENTF_RIGHTDOWN: u32 = 0x0008;
    const MOUSEEVENTF_RIGHTUP: u32 = 0x0010;
    const MOUSEEVENTF_MIDDLEDOWN: u32 = 0x0020;
    const MOUSEEVENTF_MIDDLEUP: u32 = 0x0040;
    const MOUSEEVENTF_WHEEL: u32 = 0x0800;
    const WHEEL_DELTA: i32 = 120;

    const VK_SHIFT: u8 = 0x10;
    const VK_CONTROL: u8 = 0x11;
    const VK_MENU: u8 = 0x12;
    const VK_LWIN: u8 = 0x5B;
    const VK_RETURN: u8 = 0x0D;
    const VK_TAB: u8 = 0x09;
    const VK_ESCAPE: u8 = 0x1B;
    const VK_SPACE: u8 = 0x20;
    const VK_BACK: u8 = 0x08;
    const VK_DELETE: u8 = 0x2E;
    const VK_LEFT: u8 = 0x25;
    const VK_UP: u8 = 0x26;
    const VK_RIGHT: u8 = 0x27;
    const VK_DOWN: u8 = 0x28;
    const VK_HOME: u8 = 0x24;
    const VK_END: u8 = 0x23;
    const VK_PRIOR: u8 = 0x21;
    const VK_NEXT: u8 = 0x22;
    const VK_INSERT: u8 = 0x2D;
    const DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2: isize = -4;

    #[repr(C)]
    struct BitmapInfoHeader {
        size: u32,
        width: i32,
        height: i32,
        planes: u16,
        bit_count: u16,
        compression: u32,
        size_image: u32,
        x_pels_per_meter: i32,
        y_pels_per_meter: i32,
        clr_used: u32,
        clr_important: u32,
    }

    #[repr(C)]
    struct BitmapInfo {
        header: BitmapInfoHeader,
        colors: [u32; 1],
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct MonitorInfo {
        size: u32,
        monitor: Rect,
        work: Rect,
        flags: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct WndClassExW {
        size: u32,
        style: u32,
        window_proc: Option<extern "system" fn(Hwnd, u32, Wparam, Lparam) -> Lresult>,
        class_extra: i32,
        window_extra: i32,
        instance: Hinstance,
        icon: isize,
        cursor: isize,
        background: isize,
        menu_name: *const u16,
        class_name: *const u16,
        small_icon: isize,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Msg {
        hwnd: Hwnd,
        message: u32,
        wparam: Wparam,
        lparam: Lparam,
        time: u32,
        point: Point,
    }

    #[repr(C)]
    struct BroadcastHeader {
        size: u32,
        device_type: u32,
        reserved: u32,
    }

    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[repr(C)]
    struct BroadcastDeviceInterface {
        size: u32,
        device_type: u32,
        reserved: u32,
        class_guid: Guid,
        name: [u16; 1],
    }

    static DISPLAY_EVENTS: AtomicU64 = AtomicU64::new(0);
    static DISPLAY_WATCHER_READY: AtomicBool = AtomicBool::new(false);
    static DISPLAY_WATCHER_START: Once = Once::new();

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct KeybdInput {
        vk: u16,
        scan: u16,
        flags: u32,
        time: u32,
        extra: usize,
    }

    /// Windows' `INPUT` holds the largest union member (`MOUSEINPUT`, 32
    /// bytes on 64-bit). Only keyboard input is built here, so pad the union to
    /// that size rather than declaring unread mouse fields.
    #[repr(C)]
    union InputUnion {
        ki: KeybdInput,
        _pad: [usize; 4],
    }

    #[repr(C)]
    struct Input {
        kind: u32,
        payload: InputUnion,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetDC(hwnd: Hwnd) -> Hdc;
        fn ReleaseDC(hwnd: Hwnd, hdc: Hdc) -> i32;
        fn GetSystemMetrics(index: i32) -> i32;
        fn SetProcessDpiAwarenessContext(value: isize) -> i32;
        fn SetCursorPos(x: i32, y: i32) -> i32;
        fn mouse_event(flags: u32, dx: i32, dy: i32, data: u32, extra: usize);
        fn keybd_event(vk: u8, scan: u8, flags: u32, extra: usize);
        fn VkKeyScanW(ch: u16) -> i16;
        fn SendInput(count: u32, inputs: *const Input, size: i32) -> u32;
        fn EnumWindows(callback: extern "system" fn(Hwnd, isize) -> i32, param: isize) -> i32;
        fn IsWindowVisible(hwnd: Hwnd) -> i32;
        fn IsWindow(hwnd: Hwnd) -> i32;
        fn IsIconic(hwnd: Hwnd) -> i32;
        fn GetWindowTextLengthW(hwnd: Hwnd) -> i32;
        fn GetWindowTextW(hwnd: Hwnd, buffer: *mut u16, count: i32) -> i32;
        fn GetWindowThreadProcessId(hwnd: Hwnd, process: *mut u32) -> u32;
        fn GetWindowRect(hwnd: Hwnd, rect: *mut Rect) -> i32;
        fn GetForegroundWindow() -> Hwnd;
        fn SetForegroundWindow(hwnd: Hwnd) -> i32;
        fn BringWindowToTop(hwnd: Hwnd) -> i32;
        fn ShowWindow(hwnd: Hwnd, command: i32) -> i32;
        fn SetFocus(hwnd: Hwnd) -> Hwnd;
        fn AttachThreadInput(attach: u32, attach_to: u32, yes: i32) -> i32;
        fn PrintWindow(hwnd: Hwnd, hdc: Hdc, flags: u32) -> i32;
        fn EnumDisplayMonitors(
            hdc: Hdc,
            clip: *const Rect,
            callback: extern "system" fn(Hmonitor, Hdc, *mut Rect, isize) -> i32,
            param: isize,
        ) -> i32;
        fn GetMonitorInfoW(monitor: Hmonitor, info: *mut MonitorInfo) -> i32;
        fn RegisterClassExW(class: *const WndClassExW) -> u16;
        fn CreateWindowExW(
            ex_style: u32,
            class_name: *const u16,
            window_name: *const u16,
            style: u32,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            parent: Hwnd,
            menu: isize,
            instance: Hinstance,
            param: *mut c_void,
        ) -> Hwnd;
        fn DefWindowProcW(hwnd: Hwnd, message: u32, wparam: Wparam, lparam: Lparam) -> Lresult;
        fn GetMessageW(message: *mut Msg, hwnd: Hwnd, min: u32, max: u32) -> i32;
        fn TranslateMessage(message: *const Msg) -> i32;
        fn DispatchMessageW(message: *const Msg) -> Lresult;
        fn DestroyWindow(hwnd: Hwnd) -> i32;
        fn RegisterDeviceNotificationW(
            recipient: Hwnd,
            filter: *const c_void,
            flags: u32,
        ) -> *mut c_void;
        fn UnregisterDeviceNotification(handle: *mut c_void) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThreadId() -> u32;
        fn OpenProcess(access: u32, inherit: i32, process_id: u32) -> *mut c_void;
        fn QueryFullProcessImageNameW(
            process: *mut c_void,
            flags: u32,
            buffer: *mut u16,
            size: *mut u32,
        ) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
        fn GetModuleHandleW(module_name: *const u16) -> Hinstance;
        fn GetLastError() -> u32;
    }

    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn CreateCompatibleDC(hdc: Hdc) -> Hdc;
        fn CreateCompatibleBitmap(hdc: Hdc, width: i32, height: i32) -> Hbitmap;
        fn SelectObject(hdc: Hdc, object: Hgdiobj) -> Hgdiobj;
        fn BitBlt(
            dest: Hdc,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            src: Hdc,
            src_x: i32,
            src_y: i32,
            rop: u32,
        ) -> i32;
        fn GetDIBits(
            hdc: Hdc,
            bitmap: Hbitmap,
            start: u32,
            lines: u32,
            bits: *mut c_void,
            info: *mut BitmapInfo,
            usage: u32,
        ) -> i32;
        fn DeleteObject(object: Hgdiobj) -> i32;
        fn DeleteDC(hdc: Hdc) -> i32;
    }

    fn dpi_aware() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| unsafe {
            // Failure is expected when the host already declared awareness; the
            // coordinates below still describe whatever space Windows reports.
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        });
    }

    pub fn screen_size() -> Result<(i32, i32), String> {
        dpi_aware();
        let (width, height) =
            unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
        if width <= 0 || height <= 0 {
            return Err("the primary monitor reported no pixels".into());
        }
        Ok((width, height))
    }

    extern "system" fn collect_monitor(
        monitor: Hmonitor,
        _hdc: Hdc,
        _clip: *mut Rect,
        param: isize,
    ) -> i32 {
        // SAFETY: `param` is the `&mut Vec<Monitor>` passed by `monitors`
        // below, and it outlives this synchronous enumeration.
        let monitors = unsafe { &mut *(param as *mut Vec<super::Monitor>) };
        let mut info = MonitorInfo {
            size: std::mem::size_of::<MonitorInfo>() as u32,
            ..MonitorInfo::default()
        };
        // SAFETY: `info` is a live out-parameter with its size set; the monitor
        // handle came from EnumDisplayMonitors.
        if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
            return 1;
        }
        let width = info.monitor.right.saturating_sub(info.monitor.left);
        let height = info.monitor.bottom.saturating_sub(info.monitor.top);
        if width > 0 && height > 0 {
            monitors.push(super::Monitor {
                index: 0,
                primary: info.flags & MONITORINFOF_PRIMARY != 0,
                x: info.monitor.left,
                y: info.monitor.top,
                width,
                height,
            });
        }
        1
    }

    /// Every display in the virtual desktop, ordered left-to-right then
    /// top-to-bottom, with stable indices assigned in that order.
    pub fn monitors() -> Result<Vec<super::Monitor>, String> {
        dpi_aware();
        let mut found: Vec<super::Monitor> = Vec::new();
        // SAFETY: EnumDisplayMonitors invokes collect_monitor synchronously;
        // `found` lives for the whole call and the callback only writes to it.
        let ok = unsafe {
            EnumDisplayMonitors(
                0,
                std::ptr::null(),
                collect_monitor,
                (&mut found as *mut Vec<super::Monitor>) as isize,
            )
        };
        if ok == 0 {
            return Err("EnumDisplayMonitors failed; the desktop may be unavailable".into());
        }
        if found.is_empty() {
            return Err("Windows reported no monitors".into());
        }
        found.sort_by_key(|monitor| (monitor.x, monitor.y, monitor.width, monitor.height));
        for (index, monitor) in found.iter_mut().enumerate() {
            monitor.index = index as u32;
        }
        Ok(found)
    }

    /// Count native display/device notifications on the hidden watcher window.
    /// Both `WM_DISPLAYCHANGE` broadcasts and monitor-interface device
    /// notifications are counted; unrelated device broadcasts are ignored.
    fn note_display_event(message: u32, wparam: Wparam, lparam: Lparam) {
        let monitor_device = message == WM_DEVICECHANGE
            && matches!(
                wparam,
                DBT_DEVICEARRIVAL | DBT_DEVICEREMOVECOMPLETE | DBT_DEVICEREMOVEPENDING
            )
            && lparam != 0;
        let relevant = if message == WM_DISPLAYCHANGE {
            true
        } else if monitor_device {
            // SAFETY: for the three device wparams above Windows passes a
            // live DEV_BROADCAST_HDR-compatible pointer; only its size and
            // device type prefix are read, and only when the size covers it.
            unsafe {
                let header = &*(lparam as *const BroadcastHeader);
                header.size >= std::mem::size_of::<BroadcastHeader>() as u32
                    && header.device_type == DBT_DEVTYP_DEVICEINTERFACE
            }
        } else {
            false
        };
        if relevant {
            DISPLAY_EVENTS.fetch_add(1, Ordering::SeqCst);
        }
    }

    extern "system" fn display_wnd_proc(
        hwnd: Hwnd,
        message: u32,
        wparam: Wparam,
        lparam: Lparam,
    ) -> Lresult {
        note_display_event(message, wparam, lparam);
        // SAFETY: every argument came from the message loop for this window.
        unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
    }

    /// Create a hidden top-level window and pump its messages on a detached
    /// thread. A message-only window (`HWND_MESSAGE`) would not receive the
    /// `WM_DISPLAYCHANGE` broadcast, so an ordinary invisible popup is used.
    /// Returns whether the watcher registered successfully.
    fn run_display_watcher(ready: mpsc::Sender<bool>) {
        // SAFETY: Win32 setup below follows the documented call order; the
        // window and notification handle are released when the loop exits.
        unsafe {
            let instance = GetModuleHandleW(std::ptr::null());
            if instance == 0 {
                let _ = ready.send(false);
                return;
            }
            let class = WndClassExW {
                size: std::mem::size_of::<WndClassExW>() as u32,
                style: 0,
                window_proc: Some(display_wnd_proc),
                class_extra: 0,
                window_extra: 0,
                instance,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: std::ptr::null(),
                class_name: DISPLAY_WATCHER_CLASS.as_ptr(),
                small_icon: 0,
            };
            let atom = RegisterClassExW(&class);
            if atom == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                let _ = ready.send(false);
                return;
            }
            let hwnd = CreateWindowExW(
                0,
                DISPLAY_WATCHER_CLASS.as_ptr(),
                std::ptr::null(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                0,
                0,
                instance,
                std::ptr::null_mut(),
            );
            if hwnd == 0 {
                let _ = ready.send(false);
                return;
            }
            let filter = BroadcastDeviceInterface {
                size: std::mem::size_of::<BroadcastDeviceInterface>() as u32,
                device_type: DBT_DEVTYP_DEVICEINTERFACE,
                reserved: 0,
                // GUID_DEVINTERFACE_MONITOR
                // {E6F07B5F-EE97-4A90-B076-33F57BF4EAA7}
                class_guid: Guid {
                    data1: 0xE6F0_7B5F,
                    data2: 0xEE97,
                    data3: 0x4A90,
                    data4: [0xB0, 0x76, 0x33, 0xF5, 0x7B, 0xF4, 0xEA, 0xA7],
                },
                name: [0],
            };
            let handle = RegisterDeviceNotificationW(
                hwnd,
                (&filter as *const BroadcastDeviceInterface).cast(),
                0,
            );
            let _ = ready.send(!handle.is_null());
            let mut message = Msg::default();
            while GetMessageW(&mut message, 0, 0, 0) > 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            if !handle.is_null() {
                UnregisterDeviceNotification(handle);
            }
            DestroyWindow(hwnd);
        }
    }

    /// Start the process-wide OS display watcher once and return
    /// `(event_sequence, watcher_ready)`. `event_sequence` increases whenever
    /// Windows reports a display change or monitor-interface device arrival,
    /// removal, or removal-pending event.
    pub fn display_event_state() -> (u64, bool) {
        DISPLAY_WATCHER_START.call_once(|| {
            let (sender, receiver) = mpsc::channel();
            let spawned = std::thread::Builder::new()
                .name("h-agent-display-events".into())
                .spawn(move || run_display_watcher(sender));
            let ready = match spawned {
                Ok(_) => receiver
                    .recv_timeout(Duration::from_millis(1000))
                    .unwrap_or(false),
                Err(_) => false,
            };
            DISPLAY_WATCHER_READY.store(ready, Ordering::Release);
        });
        (
            DISPLAY_EVENTS.load(Ordering::SeqCst),
            DISPLAY_WATCHER_READY.load(Ordering::Acquire),
        )
    }

    /// Resolve `None` to the primary monitor or `Some(index)` to that display.
    fn monitor_by_index(index: Option<u32>) -> Result<super::Monitor, String> {
        let found = monitors()?;
        let count = found.len();
        match index {
            None => found
                .iter()
                .find(|monitor| monitor.primary)
                .cloned()
                .ok_or_else(|| "Windows reported no primary monitor".into()),
            Some(wanted) => found
                .iter()
                .find(|monitor| monitor.index == wanted)
                .cloned()
                .ok_or_else(|| {
                    format!(
                        "monitor index {wanted} does not exist (valid indices are 0..{})",
                        count.saturating_sub(1)
                    )
                }),
        }
    }

    fn title_of(hwnd: Hwnd) -> Option<String> {
        let length = unsafe { GetWindowTextLengthW(hwnd) };
        if length <= 0 {
            return None;
        }
        let count = length.min(MAX_TITLE_UNITS) + 1;
        let mut buffer = vec![0u16; count as usize];
        let copied = unsafe { GetWindowTextW(hwnd, buffer.as_mut_ptr(), count) };
        if copied <= 0 {
            return None;
        }
        let title = String::from_utf16_lossy(&buffer[..copied as usize]);
        let trimmed = title.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    }

    extern "system" fn collect_window(hwnd: Hwnd, param: isize) -> i32 {
        // SAFETY: `param` is the `&mut Vec<Window>` passed by `windows` below,
        // and it outlives this synchronous enumeration.
        let windows = unsafe { &mut *(param as *mut Vec<super::Window>) };
        // SAFETY: every call receives an HWND from EnumWindows; no Rust memory
        // is handed to the kernel.
        unsafe {
            if IsWindowVisible(hwnd) == 0 {
                return 1;
            }
            let Some(title) = title_of(hwnd) else {
                return 1;
            };
            let mut rect = Rect::default();
            if GetWindowRect(hwnd, &mut rect) == 0 {
                return 1;
            }
            let width = rect.right.saturating_sub(rect.left);
            let height = rect.bottom.saturating_sub(rect.top);
            if width <= 0 || height <= 0 {
                return 1;
            }
            let mut process_id = 0u32;
            GetWindowThreadProcessId(hwnd, &mut process_id);
            windows.push(super::Window {
                handle: hwnd as i64,
                title,
                process_id,
                x: rect.left,
                y: rect.top,
                width,
                height,
                minimized: IsIconic(hwnd) != 0,
            });
        }
        1
    }

    pub fn windows() -> Result<Vec<super::Window>, String> {
        dpi_aware();
        let mut found: Vec<super::Window> = Vec::new();
        // SAFETY: EnumWindows calls `collect_window` synchronously; `found`
        // lives for the whole call, and the callback only writes through the
        // pointer it is given.
        let ok = unsafe {
            EnumWindows(
                collect_window,
                (&mut found as *mut Vec<super::Window>) as isize,
            )
        };
        if ok == 0 {
            return Err("EnumWindows failed; the desktop may be unavailable".into());
        }
        found.sort_by(|left, right| {
            left.title
                .to_lowercase()
                .cmp(&right.title.to_lowercase())
                .then(left.process_id.cmp(&right.process_id))
                .then(left.handle.cmp(&right.handle))
        });
        Ok(found)
    }

    fn describe_window(hwnd: Hwnd) -> Option<super::Window> {
        if hwnd == 0 {
            return None;
        }
        // SAFETY: handles come from Win32; buffers are local and sized before use.
        unsafe {
            if IsWindow(hwnd) == 0 || IsWindowVisible(hwnd) == 0 {
                return None;
            }
            let title = title_of(hwnd)?;
            let mut rect = Rect::default();
            let has_rect = GetWindowRect(hwnd, &mut rect) != 0;
            let mut process_id = 0u32;
            GetWindowThreadProcessId(hwnd, &mut process_id);
            Some(super::Window {
                handle: hwnd as i64,
                title,
                process_id,
                x: if has_rect { rect.left } else { 0 },
                y: if has_rect { rect.top } else { 0 },
                width: if has_rect {
                    rect.right.saturating_sub(rect.left)
                } else {
                    0
                },
                height: if has_rect {
                    rect.bottom.saturating_sub(rect.top)
                } else {
                    0
                },
                minimized: IsIconic(hwnd) != 0,
            })
        }
    }

    /// Describe one live, visible top-level window by handle.
    pub fn window_by_handle(handle: i64) -> Option<super::Window> {
        describe_window(handle as Hwnd)
    }

    /// The window that currently has keyboard focus, when there is one.
    pub fn foreground_window() -> Result<Option<super::Window>, String> {
        // SAFETY: GetForegroundWindow returns an HWND or null; no memory is shared.
        let hwnd = unsafe { GetForegroundWindow() };
        Ok(describe_window(hwnd))
    }

    /// Executable path of `pid` via `QueryFullProcessImageNameW`.
    pub fn process_name(pid: u32) -> Option<String> {
        if pid == 0 {
            return None;
        }
        // PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
        // SAFETY: the handle is closed on every path; the UTF-16 buffer lives
        // until after the call and its length is passed explicitly.
        unsafe {
            let handle = OpenProcess(0x1000, 0, pid);
            if handle.is_null() {
                return None;
            }
            let mut buffer = vec![0u16; 1024];
            let mut size = buffer.len() as u32;
            let ok = QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut size);
            CloseHandle(handle);
            if ok == 0 || size == 0 {
                return None;
            }
            let text = String::from_utf16_lossy(&buffer[..size as usize]);
            let trimmed = text.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
    }

    pub fn focus(handle: i64) -> Result<String, String> {
        let hwnd = handle as Hwnd;
        // SAFETY: all calls take plain handles/ids and return values are
        // checked; no Rust reference escapes.
        unsafe {
            if IsWindow(hwnd) == 0 {
                return Err(format!("window handle {handle} is not a live window"));
            }
            if IsWindowVisible(hwnd) == 0 {
                return Err(format!("window handle {handle} is not visible"));
            }
            let title = title_of(hwnd).unwrap_or_else(|| format!("window {handle}"));
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }
            let foreground = GetForegroundWindow();
            let mut foreground_process = 0u32;
            let foreground_thread = if foreground != 0 {
                GetWindowThreadProcessId(foreground, &mut foreground_process)
            } else {
                0
            };
            let current_thread = GetCurrentThreadId();
            // A background process is normally refused foreground rights. The
            // temporary thread-input attachment is the documented workaround;
            // if Windows still refuses, the check below reports that instead of
            // claiming the window is focused.
            let attached = foreground_thread != 0
                && foreground_thread != current_thread
                && AttachThreadInput(current_thread, foreground_thread, 1) != 0;
            let mut raised = SetForegroundWindow(hwnd) != 0;
            if !raised {
                BringWindowToTop(hwnd);
                raised = SetForegroundWindow(hwnd) != 0;
            }
            SetFocus(hwnd);
            if attached {
                AttachThreadInput(current_thread, foreground_thread, 0);
            }
            if GetForegroundWindow() != hwnd {
                return Err(if raised {
                    "Windows accepted the activation call but kept another window in front; \
                     the target may be elevated or on another desktop"
                        .into()
                } else {
                    "Windows refused to bring the window to the foreground".into()
                });
            }
            Ok(title)
        }
    }

    /// Describe a top-down 32-bit DIB for `GetDIBits`.
    fn bitmap_info(width: i32, height: i32, image_size: usize) -> BitmapInfo {
        BitmapInfo {
            header: BitmapInfoHeader {
                size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                width,
                height: -height,
                planes: 1,
                bit_count: 32,
                compression: BI_RGB,
                size_image: image_size as u32,
                x_pels_per_meter: 0,
                y_pels_per_meter: 0,
                clr_used: 0,
                clr_important: 0,
            },
            colors: [0],
        }
    }

    /// Wrap top-down BGRA pixels in a 32-bit BMP file.
    fn encode_bmp(pixels: &[u8], width: i32, height: i32) -> Vec<u8> {
        let image_size = width as usize * 4 * height as usize;
        let file_size = 14 + 40 + image_size;
        let mut out = Vec::with_capacity(file_size);
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&(file_size as u32).to_le_bytes());
        out.extend_from_slice(&[0, 0, 0, 0]);
        out.extend_from_slice(&54u32.to_le_bytes());
        out.extend_from_slice(&40u32.to_le_bytes());
        out.extend_from_slice(&width.to_le_bytes());
        out.extend_from_slice(&(-height).to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&BI_RGB.to_le_bytes());
        out.extend_from_slice(&(image_size as u32).to_le_bytes());
        out.extend_from_slice(&0i32.to_le_bytes());
        out.extend_from_slice(&0i32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(pixels);
        out
    }

    /// Read the selected bitmap into top-down pixels. The owning `CaptureCanvas`
    /// releases every GDI handle when it drops.
    fn read_bitmap_pixels(
        canvas: &CaptureCanvas,
        width: i32,
        height: i32,
    ) -> Result<Vec<u8>, String> {
        let image_size = width as usize * 4 * height as usize;
        let mut pixels = vec![0u8; image_size];
        let mut info = bitmap_info(width, height, image_size);
        let lines = unsafe {
            GetDIBits(
                canvas.screen,
                canvas.bitmap,
                0,
                height as u32,
                pixels.as_mut_ptr().cast(),
                &mut info,
                DIB_RGB_COLORS,
            )
        };
        if lines != height {
            return Err(format!("GetDIBits returned {lines} of {height} scan lines"));
        }
        Ok(pixels)
    }

    /// A screen-compatible memory DC with a selected bitmap. Dropping it restores
    /// the previous selection and releases the bitmap, DC and screen handles.
    struct CaptureCanvas {
        screen: Hdc,
        memory: Hdc,
        bitmap: Hbitmap,
        old: Hgdiobj,
    }

    impl CaptureCanvas {
        fn new(width: i32, height: i32) -> Result<Self, String> {
            let screen = unsafe { GetDC(0) };
            if screen == 0 {
                return Err("GetDC(NULL) returned no device context".into());
            }
            let memory = unsafe { CreateCompatibleDC(screen) };
            if memory == 0 {
                unsafe { ReleaseDC(0, screen) };
                return Err("CreateCompatibleDC failed".into());
            }
            let bitmap = unsafe { CreateCompatibleBitmap(screen, width, height) };
            if bitmap == 0 {
                unsafe {
                    DeleteDC(memory);
                    ReleaseDC(0, screen);
                }
                return Err("CreateCompatibleBitmap failed".into());
            }
            let old = unsafe { SelectObject(memory, bitmap) };
            Ok(Self {
                screen,
                memory,
                bitmap,
                old,
            })
        }
    }

    impl Drop for CaptureCanvas {
        fn drop(&mut self) {
            // SAFETY: all handles came from `CaptureCanvas::new`; restore the
            // previous selection before deleting the bitmap and both DCs.
            unsafe {
                if self.old != 0 {
                    SelectObject(self.memory, self.old);
                }
                DeleteObject(self.bitmap);
                DeleteDC(self.memory);
                ReleaseDC(0, self.screen);
            }
        }
    }

    /// Capture one monitor as a 32-bit BMP; `None` is the primary monitor.
    /// No temporary file: the Web desktop preview streams the primary bytes
    /// straight to the browser.
    pub fn capture_monitor_bytes(
        index: Option<u32>,
    ) -> Result<(Vec<u8>, i32, i32, super::Monitor), String> {
        let monitor = monitor_by_index(index)?;
        let canvas = CaptureCanvas::new(monitor.width, monitor.height)?;
        let copied = unsafe {
            BitBlt(
                canvas.memory,
                0,
                0,
                monitor.width,
                monitor.height,
                canvas.screen,
                monitor.x,
                monitor.y,
                SRCCOPY,
            )
        };
        if copied == 0 {
            return Err(format!(
                "BitBlt could not copy monitor {} at ({},{})",
                monitor.index, monitor.x, monitor.y
            ));
        }
        let pixels = read_bitmap_pixels(&canvas, monitor.width, monitor.height)?;
        Ok((
            encode_bmp(&pixels, monitor.width, monitor.height),
            monitor.width,
            monitor.height,
            monitor,
        ))
    }

    pub fn capture_monitor(
        path: &Path,
        index: Option<u32>,
    ) -> Result<(i32, i32, super::Monitor), String> {
        let (bytes, width, height, monitor) = capture_monitor_bytes(index)?;
        fs::write(path, bytes).map_err(|err| format!("write {}: {err}", path.display()))?;
        Ok((width, height, monitor))
    }

    pub fn capture_primary_bytes() -> Result<(Vec<u8>, i32, i32), String> {
        let (bytes, width, height, _) = capture_monitor_bytes(None)?;
        Ok((bytes, width, height))
    }

    pub fn capture_primary(path: &Path) -> Result<(i32, i32), String> {
        let (width, height, _) = capture_monitor(path, None)?;
        Ok((width, height))
    }

    /// Capture one top-level window as a 32-bit BMP. `PrintWindow` renders the
    /// window's own subtree instead of whatever happens to be on top of it, so
    /// occluded windows are still captured; `PW_RENDERFULLCONTENT` (2) is tried
    /// first and the legacy flag 0 is the fallback for older surfaces.
    pub fn capture_window_bytes(handle: i64) -> Result<(Vec<u8>, i32, i32), String> {
        dpi_aware();
        if handle == 0 {
            return Err("window handle is zero".into());
        }
        let hwnd = handle as Hwnd;
        // SAFETY: `hwnd` is a plain integer handle supplied by the caller; the
        // Win32 calls below validate it and never dereference Rust memory.
        unsafe {
            if IsWindow(hwnd) == 0 {
                return Err(format!("window handle {handle} is no longer valid"));
            }
            if IsIconic(hwnd) != 0 {
                return Err("window is minimized; restore it before capturing".into());
            }
        }
        let mut rect = Rect::default();
        // SAFETY: `rect` is a live out-parameter for this call.
        if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
            return Err(format!("GetWindowRect({handle}) failed"));
        }
        let width = rect.right.saturating_sub(rect.left);
        let height = rect.bottom.saturating_sub(rect.top);
        if width <= 0 || height <= 0 {
            return Err(format!(
                "window {handle} reported an empty rectangle ({width}x{height})"
            ));
        }
        if width > 16_384 || height > 16_384 {
            return Err(format!(
                "window {handle} is too large to capture ({width}x{height})"
            ));
        }
        let canvas = CaptureCanvas::new(width, height)?;
        // SAFETY: `canvas.memory` owns a bitmap of exactly `width`x`height`;
        // PrintWindow copies the window subtree into that device context.
        let mut printed = unsafe { PrintWindow(hwnd, canvas.memory, 2) };
        if printed == 0 {
            printed = unsafe { PrintWindow(hwnd, canvas.memory, 0) };
        }
        if printed == 0 {
            return Err("PrintWindow could not capture the window".into());
        }
        let pixels = read_bitmap_pixels(&canvas, width, height)?;
        Ok((encode_bmp(&pixels, width, height), width, height))
    }

    pub fn capture_window(path: &Path, handle: i64) -> Result<(i32, i32), String> {
        let (bytes, width, height) = capture_window_bytes(handle)?;
        fs::write(path, bytes).map_err(|err| format!("write {}: {err}", path.display()))?;
        Ok((width, height))
    }

    fn set_cursor(x: i32, y: i32) -> Result<(), String> {
        if unsafe { SetCursorPos(x, y) } == 0 {
            return Err(format!("SetCursorPos({x},{y}) failed"));
        }
        Ok(())
    }

    pub fn move_to(x: i32, y: i32) -> Result<(), String> {
        set_cursor(x, y)?;
        super::note_pointer(x, y, super::PointerAction::Move);
        Ok(())
    }

    pub fn click(x: i32, y: i32, button: super::Button, double: bool) -> Result<(), String> {
        let (down, up) = button_events(button);
        set_cursor(x, y)?;
        let clicks = if double { 2 } else { 1 };
        for _ in 0..clicks {
            unsafe {
                mouse_event(down, 0, 0, 0, 0);
                mouse_event(up, 0, 0, 0, 0);
            }
            if double {
                std::thread::sleep(std::time::Duration::from_millis(60));
            }
        }
        super::note_pointer(x, y, super::PointerAction::Click);
        Ok(())
    }

    fn button_events(button: super::Button) -> (u32, u32) {
        match button {
            super::Button::Left => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
            super::Button::Right => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
            super::Button::Middle => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
        }
    }

    /// Press `button` at the start point, move in small steps to the end point,
    /// and always release the button afterwards (even when a move fails, so a
    /// drag cannot leave the desktop stuck in a pressed state).
    pub fn drag(
        from_x: i32,
        from_y: i32,
        to_x: i32,
        to_y: i32,
        button: super::Button,
        duration_ms: u64,
    ) -> Result<(), String> {
        let (down, up) = button_events(button);
        set_cursor(from_x, from_y)?;
        super::begin_drag(from_x, from_y, to_x, to_y, button);
        let steps = ((duration_ms / 15).clamp(1, 80)) as i32;
        let delay = duration_ms / steps as u64;
        unsafe { mouse_event(down, 0, 0, 0, 0) };
        let mut outcome = Ok(());
        let mut progress = 0.0;
        let mut last_x = from_x;
        let mut last_y = from_y;
        for step in 1..=steps {
            progress = f64::from(step) / f64::from(steps);
            let x = from_x + ((f64::from(to_x) - f64::from(from_x)) * progress).round() as i32;
            let y = from_y + ((f64::from(to_y) - f64::from(from_y)) * progress).round() as i32;
            if let Err(message) = set_cursor(x, y) {
                outcome = Err(message);
                break;
            }
            last_x = x;
            last_y = y;
            super::advance_drag(x, y, progress);
            if delay > 0 {
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
        }
        unsafe { mouse_event(up, 0, 0, 0, 0) };
        super::finish_drag(last_x, last_y, progress);
        outcome
    }

    /// Release every mouse button, modifier key and the Windows key. Used by the
    /// input ledger on cancellation so a cancelled gesture cannot leave the
    /// desktop stuck with a held button or modifier.
    pub fn release_inputs() -> Result<(), String> {
        unsafe {
            mouse_event(MOUSEEVENTF_LEFTUP, 0, 0, 0, 0);
            mouse_event(MOUSEEVENTF_RIGHTUP, 0, 0, 0, 0);
            mouse_event(MOUSEEVENTF_MIDDLEUP, 0, 0, 0, 0);
            keybd_event(VK_SHIFT, 0, KEYEVENTF_KEYUP, 0);
            keybd_event(VK_CONTROL, 0, KEYEVENTF_KEYUP, 0);
            keybd_event(VK_MENU, 0, KEYEVENTF_KEYUP, 0);
            keybd_event(VK_LWIN, 0, KEYEVENTF_KEYUP, 0);
        }
        Ok(())
    }

    pub fn scroll(amount: i32) -> Result<(), String> {
        if amount == 0 {
            return Err("scroll amount must not be zero".into());
        }
        unsafe { mouse_event(MOUSEEVENTF_WHEEL, 0, 0, (amount * WHEEL_DELTA) as u32, 0) };
        super::with_activity(|activity| {
            if let Some(pointer) = &mut activity.pointer {
                pointer.action = super::PointerAction::Scroll;
                pointer.at_ms = super::unix_ms();
            }
        });
        Ok(())
    }

    pub fn type_text(text: &str) -> Result<usize, String> {
        let units: Vec<u16> = text.encode_utf16().collect();
        for unit in &units {
            if *unit == b'\n' as u16 {
                tap(VK_RETURN);
            } else if *unit == b'\t' as u16 {
                tap(VK_TAB);
            } else {
                let down = Input {
                    kind: INPUT_KEYBOARD,
                    payload: InputUnion {
                        ki: KeybdInput {
                            vk: 0,
                            scan: *unit,
                            flags: KEYEVENTF_UNICODE,
                            time: 0,
                            extra: 0,
                        },
                    },
                };
                let up = Input {
                    kind: INPUT_KEYBOARD,
                    payload: InputUnion {
                        ki: KeybdInput {
                            vk: 0,
                            scan: *unit,
                            flags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                            time: 0,
                            extra: 0,
                        },
                    },
                };
                let inputs = [down, up];
                let sent = unsafe {
                    SendInput(
                        inputs.len() as u32,
                        inputs.as_ptr(),
                        std::mem::size_of::<Input>() as i32,
                    )
                };
                if sent != inputs.len() as u32 {
                    return Err("SendInput refused a Unicode keystroke; the focused window may be elevated or the input desktop changed".into());
                }
            }
        }
        Ok(units.len())
    }

    fn tap(vk: u8) {
        unsafe {
            keybd_event(vk, 0, 0, 0);
            keybd_event(vk, 0, KEYEVENTF_KEYUP, 0);
        }
    }

    pub fn press_key(combo: &str) -> Result<(), String> {
        let parts: Vec<&str> = combo
            .split('+')
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .collect();
        if parts.is_empty() {
            return Err("key needs at least one key name".into());
        }
        let mut modifiers = Vec::new();
        for part in &parts[..parts.len() - 1] {
            let vk = match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => VK_CONTROL,
                "shift" => VK_SHIFT,
                "alt" => VK_MENU,
                "win" | "meta" | "super" => VK_LWIN,
                other => {
                    return Err(format!(
                        "unknown modifier {other:?}; use CTRL, SHIFT, ALT or WIN"
                    ))
                }
            };
            modifiers.push(vk);
        }
        let main = key_code(parts[parts.len() - 1])?;
        unsafe {
            for vk in &modifiers {
                keybd_event(*vk, 0, 0, 0);
            }
            keybd_event(main, 0, 0, 0);
            keybd_event(main, 0, KEYEVENTF_KEYUP, 0);
            for vk in modifiers.iter().rev() {
                keybd_event(*vk, 0, KEYEVENTF_KEYUP, 0);
            }
        }
        Ok(())
    }

    fn key_code(name: &str) -> Result<u8, String> {
        let upper = name.to_ascii_uppercase();
        let named = match upper.as_str() {
            "ENTER" | "RETURN" => Some(VK_RETURN),
            "TAB" => Some(VK_TAB),
            "ESC" | "ESCAPE" => Some(VK_ESCAPE),
            "SPACE" => Some(VK_SPACE),
            "BACKSPACE" | "BACK" => Some(VK_BACK),
            "DELETE" | "DEL" => Some(VK_DELETE),
            "INSERT" | "INS" => Some(VK_INSERT),
            "LEFT" => Some(VK_LEFT),
            "UP" => Some(VK_UP),
            "RIGHT" => Some(VK_RIGHT),
            "DOWN" => Some(VK_DOWN),
            "HOME" => Some(VK_HOME),
            "END" => Some(VK_END),
            "PAGEUP" | "PGUP" => Some(VK_PRIOR),
            "PAGEDOWN" | "PGDN" => Some(VK_NEXT),
            _ => {
                if let Some(number) = upper.strip_prefix('F').and_then(|n| n.parse::<u8>().ok()) {
                    if (1..=12).contains(&number) {
                        Some(0x70 + number - 1)
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
        };
        if let Some(code) = named {
            return Ok(code);
        }
        let mut chars = name.chars();
        let Some(ch) = chars.next() else {
            return Err("empty key name".into());
        };
        if chars.next().is_some() {
            return Err(format!(
                "unknown key {name:?}; use ENTER, TAB, ESC, arrows, F1-F12, a letter/digit, or a CTRL/ALT/SHIFT/WIN combo"
            ));
        }
        let mut utf16 = [0u16; 2];
        let encoded = ch.encode_utf16(&mut utf16);
        if encoded.len() != 1 {
            return Err(format!("{name:?} is not a single UTF-16 key"));
        }
        let scan = unsafe { VkKeyScanW(encoded[0]) };
        if scan == -1 {
            return Err(format!("no virtual key produces {name:?}"));
        }
        Ok((scan & 0xFF) as u8)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn key_names_and_combos_are_parsed_without_touching_the_desktop() {
            assert_eq!(key_code("ENTER").unwrap(), VK_RETURN);
            assert_eq!(key_code("f12").unwrap(), 0x7B);
            assert_eq!(key_code("a").unwrap(), b'A');
            assert!(key_code("not-a-key").is_err());
        }

        #[test]
        fn visible_windows_are_listed_and_dead_handles_are_rejected() {
            let windows = super::windows().expect("EnumWindows");
            for window in &windows {
                assert!(!window.title.trim().is_empty());
                assert!(window.width > 0 && window.height > 0);
                assert_ne!(window.handle, 0);
            }
            assert!(super::focus(0).is_err());
            assert!(super::focus(-1).is_err());
        }

        #[test]
        fn display_event_watcher_is_ready_and_counts_native_messages() {
            let (before, ready) = display_event_state();
            assert!(ready, "hidden display watcher window should register");
            note_display_event(WM_DISPLAYCHANGE, 0, 0);
            let (after_resolution, _) = display_event_state();
            assert!(after_resolution > before);

            let monitor_header = BroadcastHeader {
                size: std::mem::size_of::<BroadcastHeader>() as u32,
                device_type: DBT_DEVTYP_DEVICEINTERFACE,
                reserved: 0,
            };
            note_display_event(
                WM_DEVICECHANGE,
                DBT_DEVICEARRIVAL,
                (&monitor_header as *const BroadcastHeader) as Lparam,
            );
            let (after_monitor, _) = display_event_state();
            assert!(after_monitor > after_resolution);

            let unrelated_header = BroadcastHeader {
                size: std::mem::size_of::<BroadcastHeader>() as u32,
                device_type: 2,
                reserved: 0,
            };
            note_display_event(
                WM_DEVICECHANGE,
                DBT_DEVICEARRIVAL,
                (&unrelated_header as *const BroadcastHeader) as Lparam,
            );
            let (after_unrelated, _) = display_event_state();
            assert_eq!(after_unrelated, after_monitor);
        }

        #[test]
        fn focusing_the_window_already_in_front_is_accepted() {
            let foreground = unsafe { GetForegroundWindow() };
            if foreground == 0 || unsafe { IsWindowVisible(foreground) } == 0 {
                return;
            }
            let title =
                super::focus(foreground as i64).expect("refocusing the current foreground window");
            assert!(!title.trim().is_empty());
        }
    }
}

#[cfg(windows)]
pub use imp::{
    capture_monitor, capture_monitor_bytes, capture_primary, capture_primary_bytes, capture_window,
    capture_window_bytes, click, display_event_state, drag, focus, foreground_window, monitors,
    move_to, press_key, process_name, release_inputs, screen_size, scroll, type_text,
    window_by_handle, windows,
};

#[cfg(not(windows))]
mod fallback {
    use std::path::Path;

    const UNSUPPORTED: &str = "desktop input is implemented only on Windows";

    pub fn screen_size() -> Result<(i32, i32), String> {
        Err(UNSUPPORTED.into())
    }

    pub fn monitors() -> Result<Vec<super::Monitor>, String> {
        Err(UNSUPPORTED.into())
    }

    pub fn display_event_state() -> (u64, bool) {
        (0, false)
    }

    pub fn capture_monitor(
        _path: &Path,
        _index: Option<u32>,
    ) -> Result<(i32, i32, super::Monitor), String> {
        Err(UNSUPPORTED.into())
    }

    pub fn capture_monitor_bytes(
        _index: Option<u32>,
    ) -> Result<(Vec<u8>, i32, i32, super::Monitor), String> {
        Err(UNSUPPORTED.into())
    }

    pub fn capture_primary(_path: &Path) -> Result<(i32, i32), String> {
        Err(UNSUPPORTED.into())
    }

    pub fn capture_primary_bytes() -> Result<(Vec<u8>, i32, i32), String> {
        Err(UNSUPPORTED.into())
    }

    pub fn capture_window(_path: &Path, _handle: i64) -> Result<(i32, i32), String> {
        Err(UNSUPPORTED.into())
    }

    pub fn capture_window_bytes(_handle: i64) -> Result<(Vec<u8>, i32, i32), String> {
        Err(UNSUPPORTED.into())
    }

    pub fn move_to(_x: i32, _y: i32) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }

    pub fn click(_x: i32, _y: i32, _button: super::Button, _double: bool) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }

    pub fn drag(
        _from_x: i32,
        _from_y: i32,
        _to_x: i32,
        _to_y: i32,
        _button: super::Button,
        _duration_ms: u64,
    ) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }

    pub fn scroll(_amount: i32) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }

    pub fn release_inputs() -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }

    pub fn type_text(_text: &str) -> Result<usize, String> {
        Err(UNSUPPORTED.into())
    }

    pub fn press_key(_combo: &str) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }

    pub fn windows() -> Result<Vec<super::Window>, String> {
        Err(UNSUPPORTED.into())
    }

    pub fn focus(_handle: i64) -> Result<String, String> {
        Err(UNSUPPORTED.into())
    }

    pub fn window_by_handle(_handle: i64) -> Option<super::Window> {
        None
    }

    pub fn foreground_window() -> Result<Option<super::Window>, String> {
        Err(UNSUPPORTED.into())
    }

    pub fn process_name(_pid: u32) -> Option<String> {
        None
    }
}

#[cfg(not(windows))]
pub use fallback::{
    capture_monitor, capture_monitor_bytes, capture_primary, capture_primary_bytes, capture_window,
    capture_window_bytes, click, display_event_state, drag, focus, foreground_window, monitors,
    move_to, press_key, process_name, release_inputs, screen_size, scroll, type_text,
    window_by_handle, windows,
};

/// Capture the primary monitor as a 32-bit BMP. Returns its physical size.
pub fn screenshot(path: &Path) -> Result<(i32, i32), String> {
    capture_primary(path)
}

/// Capture one monitor (or the primary when `index` is `None`) as a 32-bit BMP.
/// Returns its physical size and the monitor rectangle it came from.
pub fn screenshot_monitor(path: &Path, index: Option<u32>) -> Result<(i32, i32, Monitor), String> {
    capture_monitor(path, index)
}

#[cfg(test)]
mod activity_tests {
    use super::*;

    #[test]
    fn pointer_and_drag_steps_are_recorded_and_old_drags_prune() {
        let mut activity = Activity::default();

        activity.note_pointer(10, 20, PointerAction::Move, 100);
        let pointer = activity.pointer.as_ref().expect("pointer");
        assert_eq!((pointer.x, pointer.y), (10, 20));
        assert_eq!(pointer.action, PointerAction::Move);

        activity.begin_drag(10, 20, 110, 220, Button::Left, 200);
        assert_eq!(activity.drag.as_ref().map(|drag| drag.active), Some(true));

        activity.advance_drag(60, 120, 0.5, 250);
        let drag = activity.drag.as_ref().expect("drag");
        assert_eq!(drag.progress, 0.5);
        assert_eq!(
            activity.pointer.as_ref().map(|p| (p.x, p.y)),
            Some((60, 120))
        );

        activity.finish_drag(110, 220, 1.0, 300);
        assert_eq!(activity.drag.as_ref().map(|drag| drag.active), Some(false));

        activity.prune(300 + DRAG_LINGER_MS);
        assert!(
            activity.drag.is_some(),
            "a fresh finished drag stays visible"
        );
        activity.prune(300 + DRAG_LINGER_MS + 1);
        assert!(activity.drag.is_none(), "a stale finished drag is dropped");
        assert!(activity.pointer.is_some(), "the pointer itself stays");

        activity.note_pointer(1, 2, PointerAction::Click, 5000);
        assert_eq!(
            activity.pointer.as_ref().map(|p| p.action),
            Some(PointerAction::Click)
        );
    }

    #[test]
    fn a_new_move_clears_a_finished_drag() {
        let mut activity = Activity::default();
        activity.begin_drag(0, 0, 10, 10, Button::Right, 10);
        activity.finish_drag(10, 10, 1.0, 20);
        activity.note_pointer(50, 60, PointerAction::Move, 30);
        assert!(activity.drag.is_none());
        assert_eq!(activity.pointer.as_ref().map(|p| p.x), Some(50));
    }
}
