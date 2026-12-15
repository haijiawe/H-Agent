//! Real desktop input and screen capture.
//!
//! This lives in `haijiawe-exec` because `haijiawe-tool` forbids `unsafe`: the
//! syscalls and GDI handles are a platform primitive, not a tool concern. The
//! public surface is deliberately small and safe; every function says what it
//! did or returns the Win32 failure that stopped it.
//!
//! Only the primary monitor is addressed. Multi-monitor coordinates are not
//! guessed: the caller can ask [`screen_size`] and must stay inside it. Visible
//! top-level windows can be enumerated and brought to the foreground; there is
//! no per-window capture or multi-monitor geometry.

use std::path::Path;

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

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::fs;
    use std::path::Path;
    use std::sync::Once;

    type Hdc = isize;
    type Hbitmap = isize;
    type Hgdiobj = isize;
    type Hwnd = isize;

    const SM_CXSCREEN: i32 = 0;
    const SM_CYSCREEN: i32 = 1;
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
    extern "system" {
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
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentThreadId() -> u32;
    }

    #[link(name = "gdi32")]
    extern "system" {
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

    pub fn capture_primary(path: &Path) -> Result<(i32, i32), String> {
        let (width, height) = screen_size()?;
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
        let copied = unsafe { BitBlt(memory, 0, 0, width, height, screen, 0, 0, SRCCOPY) };
        if copied == 0 {
            unsafe {
                if old != 0 {
                    SelectObject(memory, old);
                }
                DeleteObject(bitmap);
                DeleteDC(memory);
                ReleaseDC(0, screen);
            }
            return Err("BitBlt could not copy the screen".into());
        }

        let row = width as usize * 4;
        let image_size = row * height as usize;
        let mut pixels = vec![0u8; image_size];
        let mut info = BitmapInfo {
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
        };
        let lines = unsafe {
            GetDIBits(
                screen,
                bitmap,
                0,
                height as u32,
                pixels.as_mut_ptr().cast(),
                &mut info,
                DIB_RGB_COLORS,
            )
        };
        unsafe {
            if old != 0 {
                SelectObject(memory, old);
            }
            DeleteObject(bitmap);
            DeleteDC(memory);
            ReleaseDC(0, screen);
        }
        if lines != height {
            return Err(format!("GetDIBits returned {lines} of {height} scan lines"));
        }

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
        out.extend_from_slice(&pixels);
        fs::write(path, out).map_err(|err| format!("write {}: {err}", path.display()))?;
        Ok((width, height))
    }

    pub fn move_to(x: i32, y: i32) -> Result<(), String> {
        if unsafe { SetCursorPos(x, y) } == 0 {
            return Err(format!("SetCursorPos({x},{y}) failed"));
        }
        Ok(())
    }

    pub fn click(x: i32, y: i32, button: super::Button, double: bool) -> Result<(), String> {
        let (down, up) = match button {
            super::Button::Left => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
            super::Button::Right => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
            super::Button::Middle => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
        };
        move_to(x, y)?;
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
        Ok(())
    }

    pub fn scroll(amount: i32) -> Result<(), String> {
        if amount == 0 {
            return Err("scroll amount must not be zero".into());
        }
        unsafe { mouse_event(MOUSEEVENTF_WHEEL, 0, 0, (amount * WHEEL_DELTA) as u32, 0) };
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
    capture_primary, click, focus, move_to, press_key, screen_size, scroll, type_text, windows,
};

#[cfg(not(windows))]
mod fallback {
    use std::path::Path;

    const UNSUPPORTED: &str = "desktop input is implemented only on Windows";

    pub fn screen_size() -> Result<(i32, i32), String> {
        Err(UNSUPPORTED.into())
    }

    pub fn capture_primary(_path: &Path) -> Result<(i32, i32), String> {
        Err(UNSUPPORTED.into())
    }

    pub fn move_to(_x: i32, _y: i32) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }

    pub fn click(_x: i32, _y: i32, _button: super::Button, _double: bool) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }

    pub fn scroll(_amount: i32) -> Result<(), String> {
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
}

#[cfg(not(windows))]
pub use fallback::{
    capture_primary, click, focus, move_to, press_key, screen_size, scroll, type_text, windows,
};

/// Capture the primary monitor as a 32-bit BMP. Returns its physical size.
pub fn screenshot(path: &Path) -> Result<(i32, i32), String> {
    capture_primary(path)
}
