//! Small, dependency-free helpers so every diagnostic is byte-stable.
//!
//! Why this file exists instead of a `haijiawe-core` import: this crate is L1 with
//! an empty "may import" column, and a loader for one Markdown format is not a
//! reason to start importing L0 vocabulary it does not need. The helpers below
//! are thirty lines; an edge is forever.

use std::path::Path;

/// Render a path with forward slashes on every platform, so one expected
/// message works on Windows and Unix instead of two.
pub(crate) fn display(path: &Path) -> String {
    let text = path.as_os_str().to_string_lossy().into_owned();
    if std::path::MAIN_SEPARATOR == '\\' {
        text.replace('\\', "/")
    } else {
        text
    }
}

/// A fixed English rendering of the I/O errors a pack can hit.
///
/// `std::io::Error`'s own `Display` includes platform wording that changes with
/// the OS locale; a refusal message that changes with the locale cannot be
/// matched by a test or a runbook.
pub(crate) fn describe_io(err: &std::io::Error) -> String {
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
pub(crate) fn quote(value: &str) -> String {
    format!("{value:?}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_uses_forward_slashes() {
        let path = Path::new("workbenches").join("coding").join("WORKBENCH.md");
        assert_eq!(display(&path), "workbenches/coding/WORKBENCH.md");
    }

    #[test]
    fn quote_wraps_in_double_quotes() {
        assert_eq!(quote("coding"), "\"coding\"");
    }
}
