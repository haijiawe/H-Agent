//! Choosing a workspace folder with the operating system's own dialog.
//!
//! A browser cannot name a directory on this machine: the File System Access
//! API hands back a handle whose `name` is one component, and no web page may
//! read an absolute path. The process that serves the page does run on the
//! same machine, so it is the only party that can put a native chooser on
//! screen and receive the answer.
//!
//! A dialog blocks until a person answers, so the request does not: `POST`
//! starts a job and answers with an id, `GET .../{id}` reports whether the
//! chooser is still open. That is the same shape as the browser-login route,
//! for the same reason — a request that waits for a human would hold a
//! connection and a worker thread for as long as they take.
//!
//! The server only knows the wire: the CLI is the side that spawns the dialog
//! and checks the answer is a directory. `None` here means the process was
//! embedded without a CLI, and the route answers 501 rather than pretending to
//! have opened a window it cannot open.

use serde::{Deserialize, Serialize};
use std::sync::Arc;

use crate::providers_route::AdminError;

/// `POST /api/workspaces/pick`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PickRequest {
    /// Where the chooser opens. Empty or missing means "wherever the platform
    /// decides"; a path this process cannot see is ignored by the picker rather
    /// than failing the request, because the dialog is still usable from its
    /// own default location.
    #[serde(default)]
    pub start: String,
}

/// The handle a caller polls with.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PickStart {
    pub id: String,
    /// Always `waiting` on this answer: the dialog has just been asked for.
    pub state: String,
}

/// `GET /api/workspaces/pick/{id}`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PickStatus {
    pub id: String,
    /// `waiting`, `done`, `cancelled` or `failed`.
    pub state: String,
    /// The absolute folder. Empty unless `state` is `done`.
    #[serde(default)]
    pub path: String,
    pub message: String,
}

impl PickStatus {
    /// The one place that says which states are final; a poller uses it instead
    /// of spelling the four words itself.
    pub fn finished(&self) -> bool {
        matches!(self.state.as_str(), "done" | "cancelled" | "failed")
    }
}

/// The dialog half of the workspace route. Implemented by
/// `haijiawe-cli`, which is the only crate allowed to spawn a process
/// for this; the server validates HTTP shape and maps errors.
pub trait Admin: Send + Sync {
    /// Ask for a chooser and return at once. The dialog lives in the CLI's
    /// process, so a poller can wait without holding this request open.
    fn begin_pick(&self, request: PickRequest) -> Result<PickStart, AdminError>;
    /// What the chooser has answered so far.
    fn pick_status(&self, id: &str) -> Result<PickStatus, AdminError>;
}

pub type AdminHandle = Arc<dyn Admin>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_three_states_are_final() {
        let status = |state: &str| PickStatus {
            id: "p1".to_string(),
            state: state.to_string(),
            path: String::new(),
            message: String::new(),
        };
        assert!(!status("waiting").finished());
        assert!(status("done").finished());
        assert!(status("cancelled").finished());
        assert!(status("failed").finished());
    }
}
