//! The crate's one error type, plus the stable codes a CLI branches on.
//!
//! Same shape as `haijiawe-experts`: an enum of refusal kinds, each mapping to one
//! fixed string, so `doctor` and the HTTP error body can name a problem without a
//! human reading prose. The message beside the code always names the file and the
//! fix, because a workbench pack is edited by hand.

use std::fmt;

/// What kind of refusal this is. A closed set: a pack either parses and
/// validates, or it is refused for one of these reasons.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ErrorKind {
    /// The `---` fence is missing, so the file is not a pack at all.
    MissingFrontmatter,
    /// The frontmatter exists but is not the shape this reader accepts.
    BadFrontmatter,
    /// A required key is absent or empty.
    MissingField,
    /// `slug` is not legal, or does not match the directory holding the file.
    BadSlug,
    /// Two files define the same slug.
    DuplicateSlug,
    /// `dock` names a page this build does not have.
    BadDock,
    /// `tabs` names an unknown page, repeats one, or omits the default `dock`.
    BadTabs,
    /// `tools` or `deny` is not a list of tool names this reader can trust.
    BadToolList,
    /// The bytes could not be taken: I/O, size cap, or not UTF-8.
    Unreadable,
}

impl ErrorKind {
    /// The stable code, for machines. Never reworded.
    pub fn as_str(self) -> &'static str {
        match self {
            ErrorKind::MissingFrontmatter => "missing_frontmatter",
            ErrorKind::BadFrontmatter => "bad_frontmatter",
            ErrorKind::MissingField => "missing_field",
            ErrorKind::BadSlug => "bad_slug",
            ErrorKind::DuplicateSlug => "duplicate_slug",
            ErrorKind::BadDock => "bad_dock",
            ErrorKind::BadTabs => "bad_tabs",
            ErrorKind::BadToolList => "bad_tool_list",
            ErrorKind::Unreadable => "unreadable",
        }
    }
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One refusal, with the file it came from already spelled into the message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    kind: ErrorKind,
    message: String,
}

impl Error {
    /// Build a refusal from a kind and a ready-to-print sentence.
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Error {
            kind,
            message: message.into(),
        }
    }

    /// The refusal kind, for callers that match on the enum.
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// The stable code of [`Error::kind`].
    pub fn code(&self) -> &'static str {
        self.kind.as_str()
    }

    /// The human sentence, path and fix included.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for Error {
    /// `code: message`, so a bare `eprintln!("{err}")` is greppable by code.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind.as_str(), self.message)
    }
}

impl std::error::Error for Error {}

/// Convenience alias for the crate's fallible operations.
pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_the_documented_strings() {
        let cases = [
            (ErrorKind::MissingFrontmatter, "missing_frontmatter"),
            (ErrorKind::BadFrontmatter, "bad_frontmatter"),
            (ErrorKind::MissingField, "missing_field"),
            (ErrorKind::BadSlug, "bad_slug"),
            (ErrorKind::DuplicateSlug, "duplicate_slug"),
            (ErrorKind::BadDock, "bad_dock"),
            (ErrorKind::BadTabs, "bad_tabs"),
            (ErrorKind::BadToolList, "bad_tool_list"),
            (ErrorKind::Unreadable, "unreadable"),
        ];
        for (kind, code) in cases {
            assert_eq!(kind.as_str(), code);
            let error = Error::new(kind, "detail");
            assert_eq!(error.code(), code);
            assert_eq!(error.kind(), kind);
            assert_eq!(error.to_string(), format!("{code}: detail"));
        }
    }
}
