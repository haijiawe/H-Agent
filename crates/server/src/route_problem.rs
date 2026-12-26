//! The failure vocabulary shared by the control and maintenance routes.
//!
//! Both routes answer the browser with the same status-code mapping; only the
//! 404 sentence differs because one names a child or board and the other names
//! an item in the workspace.

/// Why a route action could not answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// This process has no CLI behind it, or the required runner is unavailable.
    Unavailable(String),
    NotFound(&'static str),
    /// The action is not legal in the current state (already finished, wrong
    /// child mode, a racing prompt, or uncommitted work that would be hidden).
    Conflict(String),
    /// The request itself is malformed.
    Invalid(String),
    /// The action was attempted and failed at the process, filesystem or log layer.
    Io(String),
}

impl Problem {
    pub fn status(&self) -> u16 {
        match self {
            Self::Unavailable(_) => 501,
            Self::NotFound(_) => 404,
            Self::Conflict(_) => 409,
            Self::Invalid(_) => 422,
            Self::Io(_) => 500,
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::Unavailable(message)
            | Self::Conflict(message)
            | Self::Invalid(message)
            | Self::Io(message) => message,
            Self::NotFound(message) => message,
        }
    }
}
