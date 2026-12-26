//! Small, deterministic text helpers for byte-stable diagnostics.

use std::path::Path;

/// Render a path with forward slashes on every platform.
///
/// Messages that reach tests, `doctor` and golden files are asserted verbatim;
/// normalising the separator here means one expected string works on Windows
/// and Unix instead of two.
pub fn display(path: &Path) -> String {
    let text = path.as_os_str().to_string_lossy().into_owned();
    if std::path::MAIN_SEPARATOR == '\\' {
        text.replace('\\', "/")
    } else {
        text
    }
}

/// A fixed English rendering of the I/O errors a loader can hit.
///
/// `std::io::Error`'s own `Display` includes platform wording that changes with
/// the OS locale; a refusal message that changes with the locale cannot be
/// matched by a test or a runbook.
pub fn describe_io(err: &std::io::Error) -> String {
    use std::io::ErrorKind;
    match err.kind() {
        ErrorKind::NotFound => "no such file or directory".to_string(),
        ErrorKind::PermissionDenied => "permission denied".to_string(),
        ErrorKind::AlreadyExists => "file exists".to_string(),
        ErrorKind::InvalidInput => "invalid argument".to_string(),
        ErrorKind::UnexpectedEof => "unexpected EOF".to_string(),
        _ => err.to_string(),
    }
}

/// Quote a value the way the rest of this workspace's diagnostics do.
pub fn quote(value: &str) -> String {
    format!("{value:?}")
}

/// `filepath.Clean` for the fallback canonical key, without touching the disk.
///
/// Collapses duplicate separators and resolves `.` / `..` lexically. It is the
/// fallback identity when `canonicalize` fails.
pub fn clean_path(text: &str) -> String {
    let absolute = text.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in text.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if let Some(last) = parts.last() {
                    if *last != ".." {
                        parts.pop();
                    } else {
                        parts.push(part);
                    }
                } else if !absolute {
                    parts.push(part);
                }
            }
            _ => parts.push(part),
        }
    }
    let body = parts.join("/");
    if absolute {
        format!("/{body}")
    } else if body.is_empty() {
        ".".to_string()
    } else {
        body
    }
}

/// Drop an incomplete UTF-8 sequence at the end of a capped byte slice.
///
/// Go scans backwards at most `utf8.UTFMax` bytes, skips continuation bytes,
/// and cuts at the first rune start that is not a complete rune.
pub fn trim_incomplete_rune(data: &[u8]) -> &[u8] {
    let from = data.len().saturating_sub(4);
    for index in (from..data.len()).rev() {
        let byte = data[index];
        if byte & 0b1100_0000 == 0b1000_0000 {
            continue;
        }
        if full_rune(&data[index..]) {
            return data;
        }
        return &data[..index];
    }
    data
}

/// Mirrors `utf8.FullRune`: is the first character of `data` complete?
fn full_rune(data: &[u8]) -> bool {
    let Some(&first) = data.first() else {
        return false;
    };
    if first < 0x80 {
        return true;
    }
    let needed = if first >= 0xF0 {
        4
    } else if first >= 0xE0 {
        3
    } else if first >= 0xC0 {
        2
    } else {
        return false;
    };
    if data.len() < needed {
        return false;
    }
    data[1..needed]
        .iter()
        .all(|byte| byte & 0b1100_0000 == 0b1000_0000)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn display_uses_forward_slashes() {
        let path = Path::new("a").join("b").join("SKILL.md");
        assert_eq!(display(&path), "a/b/SKILL.md");
    }

    #[test]
    fn clean_path_resolves_dot_segments() {
        assert_eq!(clean_path("a/b/../c"), "a/c");
        assert_eq!(clean_path("/a//b/./c/"), "/a/b/c");
        assert_eq!(clean_path("../a"), "../a");
        assert_eq!(clean_path("."), ".");
        assert_eq!(clean_path(""), ".");
    }

    #[test]
    fn describe_io_has_a_fixed_vocabulary() {
        let missing = std::io::Error::from(std::io::ErrorKind::NotFound);
        assert_eq!(describe_io(&missing), "no such file or directory");
        let denied = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        assert_eq!(describe_io(&denied), "permission denied");
    }

    #[test]
    fn quote_wraps_in_double_quotes() {
        assert_eq!(quote("coding"), "\"coding\"");
    }

    #[test]
    fn trim_incomplete_rune_keeps_valid_utf8() {
        assert_eq!(trim_incomplete_rune(b"abc"), b"abc");
        assert_eq!(trim_incomplete_rune("é".as_bytes()), "é".as_bytes());
        assert_eq!(trim_incomplete_rune(&[0xF0, 0x9F, 0x98]), &[]);
        assert_eq!(trim_incomplete_rune(&[b'a', 0xF0, 0x9F, 0x98]), b"a");
    }

    #[test]
    fn display_accepts_a_path_buf() {
        let path = PathBuf::from("a").join("b").join("SKILL.md");
        assert_eq!(display(&path), "a/b/SKILL.md");
    }
}
