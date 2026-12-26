//! The small refusal envelope shared by strict Markdown loaders.
//!
//! A loader's refusal kinds are its own closed enum; the envelope around them
//! is always the same: a machine-readable kind, a stable code string, and a
//! human sentence that names the file and the fix.

use std::fmt;

/// A closed refusal-kind enum that can spell itself as a stable code.
pub trait ErrorCode: Copy + fmt::Display {
    /// The stable code string, for machines. Never reworded.
    fn as_str(self) -> &'static str;
}

/// One refusal: a kind plus a ready-to-print sentence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal<K: ErrorCode> {
    kind: K,
    message: String,
}

impl<K: ErrorCode> Refusal<K> {
    /// Build a refusal from a kind and a ready-to-print sentence.
    pub fn new(kind: K, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    /// The refusal kind, for callers that match on the enum.
    pub fn kind(&self) -> K {
        self.kind
    }

    /// The stable code of [`Refusal::kind`], for callers that print it.
    pub fn code(&self) -> &'static str {
        self.kind.as_str()
    }

    /// The human sentence, path and fix included.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl<K: ErrorCode> fmt::Display for Refusal<K> {
    /// `code: message`, so a bare `eprintln!("{err}")` is already greppable by
    /// code and still readable as a sentence.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind, self.message)
    }
}

impl<K: ErrorCode + fmt::Debug> std::error::Error for Refusal<K> {}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Kind {
        BadInput,
    }

    impl ErrorCode for Kind {
        fn as_str(self) -> &'static str {
            match self {
                Kind::BadInput => "bad_input",
            }
        }
    }

    impl fmt::Display for Kind {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(self.as_str())
        }
    }

    #[test]
    fn a_refusal_prints_code_and_message() {
        let err = Refusal::new(Kind::BadInput, "line 2: nope");
        assert_eq!(err.kind(), Kind::BadInput);
        assert_eq!(err.code(), "bad_input");
        assert_eq!(err.message(), "line 2: nope");
        assert_eq!(err.to_string(), "bad_input: line 2: nope");
    }
}
