//! Decode the bytes a child wrote on a console.
//!
//! `h-agent-exec` deliberately returns bytes, not text: a caller may want to
//! forward them untouched. But the `shell` tool has to put those bytes into a
//! UTF-8 transcript, and on Windows a console program can still write in the
//! console's code page (GBK on a Chinese host is the common case). Treating
//! those bytes as UTF-8 turns every Chinese line into U+FFFD. This module is
//! the decoder for a stream that has already ended; the streaming state machine
//! in `crates/cli/src/remote/terminal.rs` stays separate because it has to carry
//! half a character across pipe reads, but it shares the code-page helpers here.
//!
//! The rule is conservative: pure ASCII and valid UTF-8 pass through byte for
//! byte; only bytes that cannot be UTF-8 are handed to the code-page decoder.

/// Decode one complete stream written by a child into UTF-8 bytes.
///
/// On Windows the candidate code pages come from the console, the ANSI code
/// page and the OEM code page, with double-byte pages tried before single-byte
/// ones. A page that produces U+FFFD is not the writer of this stream, so the
/// next candidate gets a turn; if every page fails, the first attempt is kept.
/// On other platforms a non-UTF-8 stream is decoded lossily, exactly as before.
pub fn decode_console_bytes(bytes: &[u8]) -> Vec<u8> {
    if bytes.is_empty() || bytes.is_ascii() {
        return bytes.to_vec();
    }
    if std::str::from_utf8(bytes).is_ok() {
        return bytes.to_vec();
    }
    #[cfg(windows)]
    {
        let pages = console_code_pages();
        decode_pages(bytes, &pages)
    }
    #[cfg(not(windows))]
    {
        String::from_utf8_lossy(bytes).into_owned().into_bytes()
    }
}

/// Decode one complete stream into a UTF-8 string.
pub fn decode_console_text(bytes: &[u8]) -> String {
    let decoded = decode_console_bytes(bytes);
    match String::from_utf8(decoded) {
        Ok(text) => text,
        Err(error) => String::from_utf8_lossy(error.as_bytes()).into_owned(),
    }
}

/// The code pages a child's output could be in, best first.
///
/// A console program writes with the console's output code page and a C runtime
/// program with the ANSI one. They part company where the console was switched
/// to UTF-8 (`chcp 65001`) or where the "beta: use UTF-8" option moved the ANSI
/// page: the console then claims 65001 while the program still wrote GBK. UTF-8
/// is not a candidate here because it already failed above; double-byte pages
/// are tried before single-byte ones, because a single-byte page decodes any
/// sequence of bytes without complaint.
#[cfg(windows)]
pub fn console_code_pages() -> Vec<u32> {
    use windows_sys::Win32::Globalization::{GetACP, GetOEMCP};
    use windows_sys::Win32::System::Console::GetConsoleOutputCP;

    // SAFETY: three argument-less kernel32 queries; nothing is borrowed, nothing
    // owned by the caller is touched, and none of them can fail.
    #[allow(unsafe_code)]
    let (console, ansi, oem) = unsafe { (GetConsoleOutputCP(), GetACP(), GetOEMCP()) };

    let mut pages: Vec<u32> = Vec::new();
    for page in [console, ansi, oem] {
        if page != 0 && page != 65001 && !pages.contains(&page) {
            pages.push(page);
        }
    }
    let (double, single): (Vec<u32>, Vec<u32>) = pages.into_iter().partition(|page| is_dbcs(*page));
    double.into_iter().chain(single).collect()
}

#[cfg(not(windows))]
pub fn console_code_pages() -> Vec<u32> {
    Vec::new()
}

/// Whether `page` is a double-byte page (Chinese, Japanese, Korean).
#[cfg(windows)]
fn is_dbcs(page: u32) -> bool {
    use windows_sys::Win32::Globalization::IsDBCSLeadByteEx;

    // SAFETY: a table lookup on two integers; it reads nothing the caller owns.
    #[allow(unsafe_code)]
    unsafe {
        IsDBCSLeadByteEx(page, 0xA1) != 0
    }
}

/// Whether `byte` can start a two-byte character in `page`.
#[cfg(windows)]
pub fn is_lead_byte(page: u32, byte: u8) -> bool {
    use windows_sys::Win32::Globalization::IsDBCSLeadByteEx;

    // SAFETY: a table lookup on two integers; it reads nothing the caller owns.
    #[allow(unsafe_code)]
    unsafe {
        IsDBCSLeadByteEx(page, byte) != 0
    }
}

#[cfg(not(windows))]
pub fn is_lead_byte(_page: u32, _byte: u8) -> bool {
    false
}

/// Decode with the first page that yields text without damage.
#[cfg(windows)]
pub fn decode_pages(bytes: &[u8], pages: &[u32]) -> Vec<u8> {
    let mut first: Option<Vec<u8>> = None;
    for page in pages {
        let text = decode_code_page(bytes, *page);
        if !text.is_empty() && !text.windows(3).any(|window| window == b"\xEF\xBF\xBD") {
            return text;
        }
        if first.is_none() {
            first = Some(text);
        }
    }
    first.unwrap_or_else(|| String::from_utf8_lossy(bytes).into_owned().into_bytes())
}

#[cfg(not(windows))]
pub fn decode_pages(bytes: &[u8], _pages: &[u32]) -> Vec<u8> {
    String::from_utf8_lossy(bytes).into_owned().into_bytes()
}

/// Decode bytes written in one `page` into UTF-8.
#[cfg(windows)]
fn decode_code_page(bytes: &[u8], page: u32) -> Vec<u8> {
    use windows_sys::Win32::Globalization::MultiByteToWideChar;

    if bytes.is_empty() {
        return Vec::new();
    }
    let Ok(len) = i32::try_from(bytes.len()) else {
        return String::from_utf8_lossy(bytes).into_owned().into_bytes();
    };
    // SAFETY: the source pointer is valid for `len` bytes for both calls; the
    // first call passes a null destination and only asks how much room is
    // needed; the second writes into a buffer sized by exactly that answer, and
    // `written` bounds what is handed to from_utf16_lossy.
    #[allow(unsafe_code)]
    let needed =
        unsafe { MultiByteToWideChar(page, 0, bytes.as_ptr(), len, std::ptr::null_mut(), 0) };
    if needed <= 0 {
        return String::from_utf8_lossy(bytes).into_owned().into_bytes();
    }
    let mut wide = vec![0u16; needed as usize];
    #[allow(unsafe_code)]
    let written =
        unsafe { MultiByteToWideChar(page, 0, bytes.as_ptr(), len, wide.as_mut_ptr(), needed) };
    if written <= 0 {
        return String::from_utf8_lossy(bytes).into_owned().into_bytes();
    }
    wide.truncate(written as usize);
    String::from_utf16_lossy(&wide).into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_and_utf8_pass_through_unchanged() {
        assert_eq!(decode_console_bytes(b"plain ascii\n"), b"plain ascii\n");
        assert_eq!(
            decode_console_bytes("世界\n".as_bytes()),
            "世界\n".as_bytes()
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_gbk_stream_is_decoded_with_its_code_page() {
        // "世界" in GBK. The console on this host may report another page, so
        // the table is supplied directly; decode_console_bytes is the caller
        // that asks the console.
        let gbk = [0xCA, 0xC0, 0xBD, 0xE7];
        assert_eq!(decode_pages(&gbk, &[936]), "世界".as_bytes());
    }

    #[cfg(windows)]
    #[test]
    fn utf8_is_never_second_guessed() {
        assert_eq!(decode_console_bytes("世界".as_bytes()), "世界".as_bytes());
    }
}
