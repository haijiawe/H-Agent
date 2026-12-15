//! Workspace recovery and isolation as wire values.
//!
//! Two things already exist below the HTTP surface:
//!
//! * `checkpoint` snapshots file bytes under `.haijiawe/checkpoints/<id>` before
//!   a write, and can restore them;
//! * `worktree` creates a git checkout under `.haijiawe/worktrees/<name>`.
//!
//! Both were reachable only through a model tool or the CLI. This module is the
//! shape the browser needs, plus the trait boundary that keeps process spawning
//! in `haijiawe-cli`: the server never learns how to run `git`, and a server
//! embedded without a CLI answers 501 rather than pretending it can.
//!
//! The workspace is always the one recorded in the session's `session/start`
//! event. A caller cannot pass a path, so a maintenance route cannot widen the
//! tree the agent was given.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

/// One worktree under the workspace or the harness's own root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeRow {
    pub name: String,
    pub path: String,
    pub branch: String,
    /// True for a checkout the harness created for a subagent rather than one
    /// the workspace's own `worktree` tool created. The UI shows it because it
    /// occupies disk and can be reclaimed, but labels it so a reader does not
    /// confuse it with a branch they made.
    pub managed: bool,
}

/// The answer to `GET /api/sessions/{id}/worktrees` and to a successful write.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeReport {
    pub worktrees: Vec<WorktreeRow>,
    /// `<workspace>/.haijiawe/worktrees`, the directory the rows are relative to.
    pub root: String,
    /// Human sentences; absent when the list is healthy. Never parsed.
    pub diagnostics: Vec<String>,
}

/// One snapshot. `files` and `bytes` are what the manifest claims; a restore
/// still verifies each body, so these are descriptive rather than promises.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointRow {
    pub id: String,
    pub created_at: i64,
    pub reason: String,
    pub source: String,
    pub files: usize,
    pub bytes: u64,
}

/// The answer to `GET /api/sessions/{id}/checkpoints`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointReport {
    pub checkpoints: Vec<CheckpointRow>,
    /// `<workspace>/.haijiawe/checkpoints`, so an operator can find the bodies.
    pub path: String,
    /// A directory that exists but could not be read is a diagnostic, not an
    /// empty list that would read as "nothing was ever saved".
    pub diagnostics: Vec<String>,
}

/// The result of restoring one snapshot. `partial` is true when at least one
/// path failed; the caller must not present that as a complete restore.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreReply {
    pub restored: Vec<String>,
    pub removed: Vec<String>,
    pub partial: bool,
    pub failed: Option<String>,
    /// The list after the restore, so the panel does not need a second GET that
    /// could race another tab's discard.
    pub checkpoints: CheckpointReport,
}

/// `POST /api/sessions/{id}/worktrees`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeRequest {
    /// `create`, `remove`, `merge` or `reclaim`.
    pub action: String,
    #[serde(default)]
    pub name: String,
}

/// Why a maintenance action could not answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// This process has no CLI behind it, or `git` itself is unavailable.
    Unavailable(String),
    NotFound,
    /// The action would discard or hide uncommitted work, or the name is taken.
    Conflict(String),
    /// The request itself is malformed.
    Invalid(String),
    /// The action was attempted and failed at the filesystem or git layer.
    Io(String),
}

impl Problem {
    pub fn status(&self) -> u16 {
        match self {
            Self::Unavailable(_) => 501,
            Self::NotFound => 404,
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
            Self::NotFound => "no such item in this workspace",
        }
    }
}

/// The write and list half of the maintenance panel. Implemented by
/// `haijiawe-cli`, which owns the process runner and the sandbox. The server
/// validates HTTP shape and maps errors; it never reads git or checkpoint
/// bodies itself.
pub trait Admin: Send + Sync {
    fn worktrees(&self, workspace: &str) -> Result<WorktreeReport, Problem>;
    fn worktree_action(
        &self,
        workspace: &str,
        action: &str,
        name: &str,
    ) -> Result<WorktreeReport, Problem>;
    fn checkpoints(&self, workspace: &str) -> Result<CheckpointReport, Problem>;
    fn restore_checkpoint(&self, workspace: &str, id: &str) -> Result<RestoreReply, Problem>;
    fn discard_checkpoint(&self, workspace: &str, id: &str) -> Result<CheckpointReport, Problem>;
}

/// A shared handle stored on [`crate::api::Options`].
pub type AdminHandle = Arc<dyn Admin>;

/// The four actions the worktree route accepts. Kept here so the HTTP layer and
/// the CLI implementation cannot drift on spelling.
pub const WORKTREE_ACTIONS: [&str; 4] = ["create", "remove", "merge", "reclaim"];

pub fn valid_worktree_action(action: &str) -> bool {
    WORKTREE_ACTIONS.contains(&action)
}
