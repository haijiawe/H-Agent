//! `GET /api/index` and `POST /api/index/rebuild`: the session index, from the
//! same commands as `haijiawe index`.
//!
//! The index is derived data: its rows are a projection of the append-only
//! session logs, so rebuilding it loses nothing and is safe to offer as a
//! button. The server still cannot open it — `haijiawe-store` is a layer this
//! crate does not depend on — so the CLI installs a handle at startup. An
//! embedded server without one answers 501 rather than pretending it has an
//! index it cannot read.

use serde::{Deserialize, Serialize};

/// Totals carried by both `haijiawe index --json` and this route.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stats {
    pub sessions: i64,
    pub events: i64,
    pub bytes: i64,
}

/// What the settings panel renders.
///
/// `available: false` is a normal state on a fresh install: the index file does
/// not exist yet, and the panel should offer a rebuild instead of painting a
/// red error for a file nobody has asked for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub available: bool,
    pub db: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<Stats>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl Report {
    /// The honest answer when there is no index file: point at it, do not
    /// invent zero rows for a directory that may hold a thousand logs.
    pub fn missing(db: impl Into<String>) -> Self {
        Self {
            available: false,
            db: db.into(),
            mode: None,
            stats: None,
            message: None,
        }
    }
}

/// One implementation of the index commands, installed by whoever can resolve
/// the data directory. The CLI owns that knowledge; the server owns HTTP.
pub trait Admin: Send + Sync {
    /// Read the totals without rebuilding. A missing index is `Ok(Report)`
    /// with `available: false`; a real read failure is `Err`.
    fn stats(&self) -> Result<Report, String>;
    /// Drop and re-derive the index from the session logs.
    fn rebuild(&self) -> Result<Report, String>;
}

/// The handle stored in [`crate::api::Options`].
pub type AdminHandle = std::sync::Arc<dyn Admin>;
