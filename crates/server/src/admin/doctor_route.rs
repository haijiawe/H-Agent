//! `GET /api/doctor`: the same read-only environment report as `haijiawe doctor`.
//!
//! This crate cannot depend on the CLI (both are L3), so the report is produced
//! by a handle the CLI installs at startup. The server only owns the HTTP shape:
//! absent handle means 501, a handle that refuses means 500, and a successful
//! report is returned verbatim. The report itself is a stable JSON object
//! documented by `docs/contracts/api.md`; keeping it as a `Value` here avoids a
//! third copy of the twelve check names while still making the wire shape
//! explicit at the route boundary.

use serde_json::Value;
use std::sync::Arc;

/// One implementation of the doctor, installed by whoever can read config and
/// the data dir. The CLI owns that knowledge; the server owns HTTP.
pub trait Admin: Send + Sync {
    /// Run every check and return the report object.
    ///
    /// The error is a sentence for the panel, never a partial report: a doctor
    /// that cannot run must say so instead of showing eleven green rows it did
    /// not actually observe.
    fn report(&self) -> Result<Value, String>;
}

/// The handle stored in [`crate::api::Options`].
pub type AdminHandle = Arc<dyn Admin>;
