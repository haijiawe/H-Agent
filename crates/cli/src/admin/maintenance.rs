//! The CLI half of `h-agent-server`'s maintenance routes.
//!
//! The server validates HTTP shape but must not spawn `git` or read snapshot
//! manifests; this module owns both. It reuses the same `worktree` tool the
//! model calls and the same checkpoint functions the file tools call, so the
//! browser cannot develop a second, weaker set of rules.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use h_agent_exec::Sandbox;
use h_agent_server::maintenance_route::{
    Admin, CheckpointReport, CheckpointRow, Problem, RestoreReply, WorktreeReport, WorktreeRow,
};
use h_agent_tool::builtin::checkpoint;
use h_agent_tool::builtin::worktree::WorktreeTool;
use h_agent_tool::{Call, Limits, Tool};
use serde_json::json;

/// One process-wide maintenance implementation. `data_dir` supplies the
/// harness worktree root (`<dataDir>/worktrees`) so a subagent checkout can be
/// listed and reclaimed from the same panel.
pub struct Maintenance {
    data_dir: PathBuf,
    sandbox: Option<Arc<dyn Sandbox>>,
}

impl Maintenance {
    pub fn new(data_dir: impl Into<PathBuf>, sandbox: Option<Arc<dyn Sandbox>>) -> Self {
        Self {
            data_dir: data_dir.into(),
            sandbox,
        }
    }

    fn worktree_tool(&self) -> WorktreeTool {
        let mut tool = WorktreeTool::new(Limits::default())
            .with_runner(Arc::new(h_agent_exec::Pipe))
            .with_extra_root(self.data_dir.join("worktrees"));
        if let Some(sandbox) = &self.sandbox {
            tool = tool.with_sandbox(Arc::clone(sandbox));
        }
        tool
    }

    fn call_worktree(&self, workspace: &str, action: &str, name: &str) -> Result<(), Problem> {
        let result = self.worktree_tool().call(Call::new(
            format!("web-worktree-{action}"),
            "worktree",
            json!({ "action": action, "name": name }),
            workspace,
        ));
        if result.is_error {
            return Err(map_worktree_error(&result.code, &result.output));
        }
        Ok(())
    }

    fn checkpoint_rows(&self, workspace: &str) -> Result<CheckpointReport, Problem> {
        let path = Path::new(workspace)
            .join(checkpoint::CHECKPOINT_DIR)
            .display()
            .to_string();
        match checkpoint::list(workspace) {
            Ok(rows) => Ok(CheckpointReport {
                checkpoints: rows
                    .into_iter()
                    .map(|row| CheckpointRow {
                        id: row.id,
                        created_at: row.created_at,
                        reason: row.reason,
                        source: row.source,
                        files: row.files,
                        bytes: row.bytes,
                    })
                    .collect(),
                path,
                diagnostics: Vec::new(),
            }),
            Err(error) => {
                // A missing directory is the ordinary empty state, not a
                // diagnostic. `checkpoint::list` hides that distinction from
                // its caller, so reproduce it here without reading the bodies.
                if !Path::new(workspace)
                    .join(checkpoint::CHECKPOINT_DIR)
                    .exists()
                {
                    return Ok(CheckpointReport {
                        checkpoints: Vec::new(),
                        path,
                        diagnostics: Vec::new(),
                    });
                }
                Err(map_checkpoint_error(&error))
            }
        }
    }
}

impl Admin for Maintenance {
    fn worktrees(&self, workspace: &str) -> Result<WorktreeReport, Problem> {
        let result = self.worktree_tool().call(Call::new(
            "web-worktree-list",
            "worktree",
            json!({ "action": "list" }),
            workspace,
        ));
        if result.is_error {
            return Err(map_worktree_error(&result.code, &result.output));
        }
        let root = Path::new(workspace)
            .join(".h-agent/worktrees")
            .display()
            .to_string();
        let mut worktrees = Vec::new();
        let mut diagnostics = Vec::new();
        for line in result.output.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let mut fields = line.splitn(3, '\t');
            let Some(name) = fields.next() else {
                continue;
            };
            let Some(path) = fields.next() else {
                // The tool also prints human notes such as "no worktrees under
                // ..."; those are diagnostics, not malformed rows.
                diagnostics.push(line.to_string());
                continue;
            };
            let branch = fields.next().unwrap_or("(no branch)").to_string();
            worktrees.push(WorktreeRow {
                name: name.to_string(),
                path: path.to_string(),
                branch,
                managed: is_under(&self.data_dir.join("worktrees"), path),
            });
        }
        Ok(WorktreeReport {
            worktrees,
            root,
            diagnostics,
        })
    }

    fn worktree_action(
        &self,
        workspace: &str,
        action: &str,
        name: &str,
    ) -> Result<WorktreeReport, Problem> {
        self.call_worktree(workspace, action, name)?;
        self.worktrees(workspace)
    }

    fn checkpoints(&self, workspace: &str) -> Result<CheckpointReport, Problem> {
        self.checkpoint_rows(workspace)
    }

    fn restore_checkpoint(&self, workspace: &str, id: &str) -> Result<RestoreReply, Problem> {
        let report =
            checkpoint::restore(workspace, id).map_err(|error| map_checkpoint_error(&error))?;
        let partial = report.is_partial();
        let checkpoints = self.checkpoint_rows(workspace)?;
        Ok(RestoreReply {
            restored: report.restored,
            removed: report.removed,
            partial,
            failed: report.failed,
            checkpoints,
        })
    }

    fn discard_checkpoint(&self, workspace: &str, id: &str) -> Result<CheckpointReport, Problem> {
        checkpoint::discard(workspace, id).map_err(|error| map_checkpoint_error(&error))?;
        self.checkpoint_rows(workspace)
    }
}

fn is_under(root: &Path, candidate: &str) -> bool {
    let root = std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf());
    let candidate = Path::new(candidate);
    candidate.starts_with(&root)
}

fn map_worktree_error(code: &str, message: &str) -> Problem {
    use h_agent_tool::builtin::worktree::{
        WORKTREE_CODE_BAD_CONTENT, WORKTREE_CODE_DIRTY, WORKTREE_CODE_GIT_FAILED,
        WORKTREE_CODE_GIT_MISSING, WORKTREE_CODE_NAME_EXISTS, WORKTREE_CODE_NOT_A_REPO,
        WORKTREE_CODE_SANDBOX, WORKTREE_CODE_UNMERGED,
    };
    let text = message.trim().to_string();
    match code {
        WORKTREE_CODE_GIT_MISSING | WORKTREE_CODE_SANDBOX => Problem::Unavailable(text),
        WORKTREE_CODE_NOT_A_REPO => Problem::Conflict(text),
        WORKTREE_CODE_NAME_EXISTS | WORKTREE_CODE_DIRTY | WORKTREE_CODE_UNMERGED => {
            Problem::Conflict(text)
        }
        WORKTREE_CODE_BAD_CONTENT | WORKTREE_CODE_GIT_FAILED => Problem::Io(text),
        _ => {
            // `bad_args` and any code the tool adds later: the request was
            // rejected before a process ran, so it is a 422 rather than a 500.
            Problem::Invalid(text)
        }
    }
}

fn map_checkpoint_error(error: &checkpoint::CheckpointError) -> Problem {
    use checkpoint::{
        CHECKPOINT_BAD_ID, CHECKPOINT_BAD_MANIFEST, CHECKPOINT_CORRUPT, CHECKPOINT_DUPLICATE,
        CHECKPOINT_FAILED, CHECKPOINT_NOT_FOUND, CHECKPOINT_OUTSIDE, CHECKPOINT_PARTIAL,
        CHECKPOINT_TOO_LARGE,
    };
    let text = error.to_string();
    match error.code() {
        CHECKPOINT_NOT_FOUND => Problem::NotFound("no such item in this workspace"),
        CHECKPOINT_BAD_ID | CHECKPOINT_OUTSIDE | CHECKPOINT_TOO_LARGE => Problem::Invalid(text),
        CHECKPOINT_DUPLICATE => Problem::Conflict(text),
        CHECKPOINT_BAD_MANIFEST | CHECKPOINT_CORRUPT | CHECKPOINT_FAILED | CHECKPOINT_PARTIAL => {
            Problem::Io(text)
        }
        _ => Problem::Io(text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock before epoch")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "agent-maintenance-{label}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("scratch directory");
        dir
    }

    fn git(dir: &Path, args: &[&str]) {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git starts");
        assert!(
            output.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn repository(label: &str) -> PathBuf {
        let dir = scratch(label);
        git(&dir, &["init", "-q", "-b", "main"]);
        git(&dir, &["config", "user.email", "maintenance@test.invalid"]);
        git(&dir, &["config", "user.name", "Maintenance Test"]);
        std::fs::write(dir.join("tracked.txt"), "before\n").expect("tracked file");
        git(&dir, &["add", "tracked.txt"]);
        git(&dir, &["commit", "-q", "-m", "base"]);
        dir
    }

    #[test]
    fn worktrees_are_created_and_removed_through_the_model_tool() {
        let workspace = repository("worktree");
        let maintenance = Maintenance::new(workspace.join(".data"), None);

        let created = maintenance
            .worktree_action(&workspace.display().to_string(), "create", "turn-1")
            .expect("create a worktree");
        assert_eq!(created.worktrees.len(), 1);
        assert_eq!(created.worktrees[0].name, "turn-1");
        assert!(!created.worktrees[0].managed);

        let removed = maintenance
            .worktree_action(&workspace.display().to_string(), "remove", "turn-1")
            .expect("remove a worktree");
        assert!(removed.worktrees.is_empty());
        std::fs::remove_dir_all(&workspace).expect("scratch cleanup");
    }

    #[test]
    fn checkpoints_are_listed_and_discarded_without_leaving_a_snapshot() {
        let workspace = repository("checkpoint");
        std::fs::write(workspace.join("tracked.txt"), "after\n").expect("edit tracked file");
        let saved = checkpoint::create(
            &workspace.display().to_string(),
            &["tracked.txt".to_string()],
            "test",
            "test",
        )
        .expect("save a checkpoint");
        let maintenance = Maintenance::new(workspace.join(".data"), None);

        let listed = maintenance
            .checkpoints(&workspace.display().to_string())
            .expect("list checkpoints");
        assert_eq!(listed.checkpoints.len(), 1);
        assert_eq!(listed.checkpoints[0].id, saved.id);

        std::fs::write(workspace.join("tracked.txt"), "after restore\n")
            .expect("edit tracked file again");
        let restored = maintenance
            .restore_checkpoint(&workspace.display().to_string(), &saved.id)
            .expect("restore a checkpoint");
        assert!(!restored.partial);
        assert_eq!(
            std::fs::read_to_string(workspace.join("tracked.txt")).expect("read restored file"),
            "after\n"
        );

        let left = maintenance
            .discard_checkpoint(&workspace.display().to_string(), &saved.id)
            .expect("discard a checkpoint");
        assert!(left.checkpoints.is_empty());
        std::fs::remove_dir_all(&workspace).expect("scratch cleanup");
    }
}
