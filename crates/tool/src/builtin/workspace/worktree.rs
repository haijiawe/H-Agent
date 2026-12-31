//! `worktree`: give one turn its own isolated copy of the workspace.
//!
//! The copy is a git worktree, so nothing is copied: `git worktree add` checks
//! the same repository out again at `<workspace>/.h-agent/worktrees/<name>` on a
//! new branch. That is what makes "edit and build without dirtying the main
//! workspace" cheap enough to do per turn.
//!
//! Every process goes through `h-agent-exec`, exactly like `shell`: the harness
//! never builds a shell command line, so a worktree name is an argv element and
//! never a fragment of a command string.
//!
//! One convention differs from `shell` on purpose. There, a non-zero exit code is
//! data ("the test suite failed"). Here an action either happened or it did not,
//! so a non-zero exit from git is an error: the model must not read "fatal: not a
//! git repository" as a successful listing with empty output.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use h_agent_exec::{
    Command, Pipe, Result as ExecResult, Runner, Sandbox, ERR_SANDBOX, ERR_TIMEOUT,
};
use h_agent_llm::ToolSpec;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::builtin::remote_fs::{RemoteFs, RemoteFsError, RemoteGit, RemoteKind};
use crate::contract::{
    decode_args, Call, Result, CODE_DENIED, CODE_IO_ERROR, CODE_NOT_FOUND, CODE_OUTSIDE_WORKSPACE,
    CODE_TIMEOUT, ERR_BAD_ARGS,
};
use crate::receipt::{self, Lookup, Receipts};
use crate::truncate::{truncate, Limits};
use crate::Tool;

/// git is not installed, or not on the `PATH` the child inherits.
pub const WORKTREE_CODE_GIT_MISSING: &str = "git_missing";
/// git ran and refused the action (a branch that already exists, a path that is
/// not a registered worktree, a lock file, ...).
pub const WORKTREE_CODE_GIT_FAILED: &str = "git_failed";
/// The workspace is not inside a git repository, so no worktree can exist here.
pub const WORKTREE_CODE_NOT_A_REPO: &str = "not_a_git_repo";
/// `git worktree list --porcelain` printed something this tool cannot read.
pub const WORKTREE_CODE_BAD_CONTENT: &str = "bad_content";
/// The target path is already taken.
pub const WORKTREE_CODE_NAME_EXISTS: &str = "already_exists";
/// The parent or child checkout has uncommitted work, so a merge or reclaim
/// would either hide it or discard it.
pub const WORKTREE_CODE_DIRTY: &str = "worktree_dirty";
/// The branch is not fully contained in the current HEAD, so reclaim must not
/// delete it.
pub const WORKTREE_CODE_UNMERGED: &str = "worktree_unmerged";
/// The sandbox enforcer refused to start git.
pub const WORKTREE_CODE_SANDBOX: &str = "sandbox_refused";

/// The executable is looked up on `PATH`; the minimal child environment keeps
/// `PATH`, so this is the same git a terminal would run.
const GIT_PROGRAM: &str = "git";
/// Fixed location: `<workspace>/.h-agent/worktrees/<name>`.
pub(crate) const WORKTREE_DIR: [&str; 2] = [crate::state::DIR, "worktrees"];
/// The name becomes one path component and one branch name. ASCII-only, and
/// short enough for every filesystem this runs on to keep the full path usable.
const MAX_NAME_LEN: usize = 64;
/// `git worktree add` on a large repository is a checkout, not a copy, but a
/// hung git (network filesystem, credential prompt) must still end.
const GIT_TIMEOUT: Duration = Duration::from_secs(120);
/// How much unparseable output an error message quotes back.
const OUTPUT_HEAD_CHARS: usize = 400;
const STDERR_MARKER: &str = "[stderr]";

/// The `worktree` tool.
pub struct WorktreeTool {
    limits: Limits,
    runner: Option<Arc<dyn Runner + Send + Sync>>,
    sandbox: Option<Arc<dyn Sandbox>>,
    /// The harness's own worktree root (`<dataDir>/worktrees`), where a
    /// subagent's isolated checkout lives. The tool can list, merge and reclaim
    /// those too, even though they sit outside the workspace.
    extra_root: Option<PathBuf>,
    receipts: Option<Receipts>,
}

#[derive(Deserialize)]
struct WorktreeArgs {
    action: String,
    #[serde(default)]
    name: String,
    #[serde(default, rename = "idempotencyKey")]
    idempotency_key: String,
}

/// One entry of `git worktree list --porcelain`.
struct WorktreeEntry {
    path: String,
    branch: Option<String>,
    detached: bool,
}

impl WorktreeTool {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            runner: None,
            sandbox: None,
            extra_root: None,
            receipts: None,
        }
    }

    /// Record keyed mutations so a crash retry replays instead of running git
    /// a second time under the same name.
    pub fn with_receipts(mut self, root: PathBuf, session: &str) -> Self {
        self.receipts = Some(Receipts::for_session(root, session));
        self
    }

    /// Also manage the harness's subagent worktrees at `root`.
    pub fn with_extra_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.extra_root = Some(root.into());
        self
    }

    pub fn with_runner(mut self, runner: Arc<dyn Runner + Send + Sync>) -> Self {
        self.runner = Some(runner);
        self
    }

    pub fn with_sandbox(mut self, sandbox: Arc<dyn Sandbox>) -> Self {
        self.sandbox = Some(sandbox);
        self
    }

    fn effective_limits(&self) -> Limits {
        crate::truncate::effective_limits(self.limits)
    }

    /// Run one git command in the workspace and return its captured result.
    ///
    /// A runner that cannot start the process is a tool error, not data: nothing
    /// was attempted, and the model must be told which of the two it is.
    fn run_git(&self, workspace: &Path, argv: &[&str]) -> std::result::Result<ExecResult, Result> {
        let mut command = Command::new(GIT_PROGRAM)
            .args(argv.iter().copied())
            .dir(workspace.to_string_lossy().into_owned())
            .timeout(GIT_TIMEOUT);
        if let Some(sandbox) = &self.sandbox {
            command = command.sandbox(Arc::clone(sandbox));
        }
        let outcome = match &self.runner {
            Some(runner) => runner.run(command),
            None => Pipe.run_with_cancel(command, &AtomicBool::new(false)),
        };
        outcome.map_err(|error| self.exec_failure(error.message()))
    }

    /// git could not be started at all: no action happened, so this is an error
    /// with the exec layer's own words and nothing else.
    fn exec_failure(&self, message: &str) -> Result {
        if message.contains(ERR_TIMEOUT) {
            return bounded_result(self.effective_limits(),
                true,
                CODE_TIMEOUT,
                format!(
                    "worktree: git did not finish within {} seconds and was stopped, so the action did not complete.\n[hint] a worktree add is a checkout; on a huge repository raise the workspace or run git yourself with the shell tool\n",
                    GIT_TIMEOUT.as_secs()
                ),
                Vec::new(),
            );
        }
        if message.contains(ERR_SANDBOX) {
            return bounded_result(self.effective_limits(),
                true,
                WORKTREE_CODE_SANDBOX,
                format!(
                    "worktree: git was not started: {message}\n[hint] the sandbox enforcer refused the process, so no worktree action happened. Do not retry expecting a different result; fix the sandbox mode or the workspace path\n"
                ),
                Vec::new(),
            );
        }
        let code = if missing_program(message) {
            WORKTREE_CODE_GIT_MISSING
        } else {
            CODE_IO_ERROR
        };
        let hint = if code == WORKTREE_CODE_GIT_MISSING {
            "git is not installed, or not on the PATH this child sees. Nothing changed; install git or do the work another way"
        } else {
            "git could not be started, so nothing changed. Read the message above"
        };
        bounded_result(
            self.effective_limits(),
            true,
            code,
            format!("worktree: could not run git: {message}\n[hint] {hint}\n"),
            Vec::new(),
        )
    }

    /// One non-zero git exit, reported with git's own output so the model can
    /// tell "not a repository" from "branch already exists" without guessing.
    fn git_failure(
        &self,
        action: &str,
        argv: &[&str],
        executed: &ExecResult,
        extra: &str,
    ) -> Result {
        let code = classify_git_failure(&executed.stdout, &executed.stderr);
        let details = git_output_text(executed);
        let output = git_failure_body(action, argv, executed.exit_code, &details, code, extra);
        bounded_result(
            self.effective_limits(),
            true,
            code,
            output,
            vec![("exitCode", json!(executed.exit_code))],
        )
    }

    /// Reject output this tool cannot read instead of pretending the list is
    /// empty: "no worktrees" and "I could not parse git" are different answers.
    fn bad_content(&self, message: &str, text: &str) -> Result {
        bounded_result(
            self.effective_limits(),
            true,
            WORKTREE_CODE_BAD_CONTENT,
            bad_content_output(message, text, false),
            Vec::new(),
        )
    }

    /// Resolve a name to the primary workspace checkout or, for a subagent
    /// worktree, the harness root. The primary wins when both exist so a model
    /// can never redirect an action by creating a same-named directory.
    fn path_for(&self, workspace: &Path, name: &str) -> PathBuf {
        let primary = worktree_path(workspace, name);
        if primary.exists() {
            return primary;
        }
        if let Some(root) = &self.extra_root {
            let candidate = root.join(name);
            if candidate.exists() {
                return candidate;
            }
        }
        primary
    }

    /// The branch a worktree is actually on.
    ///
    /// A subagent worktree is created as `h/<name>`, and an operator may
    /// rename any branch later; assuming the worktree name is the branch name
    /// would merge or delete the wrong ref. Ask git instead.
    fn branch_of(&self, path: &Path, action: &str) -> std::result::Result<String, Result> {
        let argv = ["rev-parse", "--abbrev-ref", "HEAD"];
        let executed = self.run_git(path, &argv)?;
        if executed.exit_code != 0 {
            return Err(self.git_failure(action, &argv, &executed, ""));
        }
        let branch = String::from_utf8_lossy(&executed.stdout).trim().to_string();
        if branch.is_empty() || branch == "HEAD" {
            return Err(bounded_result(self.effective_limits(),
                true,
                WORKTREE_CODE_GIT_FAILED,
                format!(
                    "worktree: the checkout at {} is not on a branch (detached HEAD), so there is no branch to {action}.\n[hint] check out a branch there first\n",
                    path.display()
                ),
                vec![("path", json!(path.to_string_lossy()))],
            ));
        }
        Ok(branch)
    }

    fn create(&self, workspace: &Path, name: &str) -> Result {
        let path = worktree_path(workspace, name);
        let path_text = path.to_string_lossy().into_owned();
        if path_exists(&path) {
            return bounded_result(self.effective_limits(),
                true,
                WORKTREE_CODE_NAME_EXISTS,
                format!(
                    "worktree: {name:?} already exists at {path_text}; nothing was created.\n[hint] use that directory, run {{\"action\":\"list\"}} to see the registered worktrees, or pick another name\n"
                ),
                vec![("path", json!(path_text))],
            );
        }

        // The relative path keeps git's printed path and this tool's idea of the
        // location identical: cwd is the workspace.
        let relative = format!(".h-agent/worktrees/{name}");
        let branch_arg = name.to_string();
        let argv = ["worktree", "add", relative.as_str(), "-b", &branch_arg];
        let executed = match self.run_git(workspace, &argv) {
            Ok(executed) => executed,
            Err(result) => return result,
        };
        if executed.exit_code != 0 {
            return self.git_failure(
                "create",
                &argv,
                &executed,
                &format!("[state] {path_text} was not created by git"),
            );
        }

        // git exited 0. Verify before claiming success: a worktree that git
        // registered elsewhere is not the directory the next call will use.
        if !path_exists(&path) {
            return bounded_result(self.effective_limits(),
                true,
                WORKTREE_CODE_GIT_FAILED,
                format!(
                    "worktree: git reported success for {name:?} but {path_text} does not exist.\n[hint] run {{\"action\":\"list\"}} to see where git actually put it\n"
                ),
                vec![("path", json!(path_text))],
            );
        }

        let mut output = format!("created worktree {name:?}\npath: {path_text}\nbranch: {name}\n");
        let details = git_output_text(&executed);
        if !details.is_empty() {
            output.push('\n');
            output.push_str("[git]\n");
            output.push_str(&details);
            output.push('\n');
        }
        output.push_str(&format!(
            "[hint] pass this path as the workspace of later tool calls to work in isolation; commit on branch {name} and merge it from the main workspace with the shell tool. Remove it with {{\"action\":\"remove\",\"name\":{name:?}}} when done\n"
        ));
        bounded_result(
            self.effective_limits(),
            false,
            "",
            output,
            vec![
                ("name", json!(name)),
                ("path", json!(path_text)),
                ("branch", json!(name)),
            ],
        )
    }

    fn list(&self, workspace: &Path) -> Result {
        let argv = ["worktree", "list", "--porcelain"];
        let executed = match self.run_git(workspace, &argv) {
            Ok(executed) => executed,
            Err(result) => return result,
        };
        if executed.exit_code != 0 {
            return self.git_failure("list", &argv, &executed, "");
        }

        let text = String::from_utf8_lossy(&executed.stdout).into_owned();
        let entries = match parse_worktree_list(&text) {
            Ok(entries) => entries,
            Err(message) => return self.bad_content(&message, &text),
        };

        let roots = worktree_roots(workspace, self.extra_root.as_deref());
        let total = entries.len();
        let mut lines: Vec<String> = Vec::new();
        for entry in &entries {
            let Some(name) = name_under(&entry.path, &roots) else {
                continue;
            };
            let branch = match &entry.branch {
                Some(branch) => branch
                    .strip_prefix("refs/heads/")
                    .unwrap_or(branch)
                    .to_string(),
                None if entry.detached => "(detached)".to_string(),
                None => "(no branch)".to_string(),
            };
            lines.push(format!("{name}\t{}\t{branch}", trim_path_text(&entry.path)));
        }
        lines.sort();

        let count = lines.len();
        let mut root = worktree_root(workspace).display().to_string();
        if let Some(extra) = &self.extra_root {
            root.push_str(&format!(" and {}", extra.display()));
        }
        let output = if lines.is_empty() {
            let mut output = format!("no worktrees under {root}\n");
            if total > 0 {
                output.push_str(&format!(
                    "(git reports {total} worktree(s) elsewhere; only this directory is listed)\n"
                ));
            }
            output
        } else {
            let mut output = lines.join("\n");
            output.push('\n');
            output
        };
        bounded_result(
            self.effective_limits(),
            false,
            "",
            output,
            vec![("count", json!(count))],
        )
    }

    fn remove(&self, workspace: &Path, name: &str) -> Result {
        let path = self.path_for(workspace, name);
        let path_text = path.to_string_lossy().into_owned();
        let argv = ["worktree", "remove", "--force", path_text.as_str()];
        let executed = match self.run_git(workspace, &argv) {
            Ok(executed) => executed,
            Err(result) => return result,
        };
        if executed.exit_code != 0 {
            let extra = if path_exists(&path) {
                format!("[state] {path_text} still exists; this call did not delete it")
            } else {
                format!("[state] {path_text} does not exist on disk")
            };
            return self.git_failure("remove", &argv, &executed, &extra);
        }

        // git exited 0. `worktree remove` is supposed to take the directory with
        // it; if the directory survived (a lock, a file in use, a path git did
        // not manage), say so and at least finish the deletion the user asked
        // for. Claiming success while the directory is still there is the one
        // thing this tool must not do.
        let mut remedy = String::new();
        if path_exists(&path) {
            match std::fs::remove_dir_all(&path) {
                Ok(()) => {
                    remedy.push_str(&format!(
                        "[note] git exited 0 but left {path_text} behind; the leftover directory was deleted by this tool\n"
                    ));
                }
                Err(err) => {
                    return bounded_result(self.effective_limits(),
                        true,
                        WORKTREE_CODE_GIT_FAILED,
                        format!(
                            "worktree: git reported {name:?} removed, but {path_text} still exists and could not be deleted: {err}\n[hint] a file in it is probably open or locked. Close whatever holds it and retry, or delete the directory by hand\n"
                        ),
                        vec![("path", json!(path_text))],
                    );
                }
            }
        }

        let mut output = format!("removed worktree {name:?}\npath: {path_text}\n");
        if !remedy.is_empty() {
            output.push_str(&remedy);
        }
        let details = git_output_text(&executed);
        if !details.is_empty() {
            output.push('\n');
            output.push_str("[git]\n");
            output.push_str(&details);
            output.push('\n');
        }
        bounded_result(
            self.effective_limits(),
            false,
            "",
            output,
            vec![("path", json!(path_text))],
        )
    }

    /// Merge the worktree's branch into the branch the parent is on.
    ///
    /// Only a clean parent and a clean child are accepted: an uncommitted change
    /// has no commit for git to merge, and merging over a dirty parent makes the
    /// resulting tree impossible to attribute. A conflict is reported with git's
    /// own output; this call never resolves or aborts it.
    fn merge(&self, workspace: &Path, name: &str) -> Result {
        let path = self.path_for(workspace, name);
        let path_text = path.to_string_lossy().into_owned();
        if !path_exists(&path) {
            return bounded_result(self.effective_limits(),
                true,
                CODE_NOT_FOUND,
                format!(
                    "worktree: no worktree named {name:?} at {path_text}; nothing was merged.\n[hint] run {{\"action\":\"list\"}} to see the registered worktrees\n"
                ),
                vec![("name", json!(name))],
            );
        }
        let parent_status = match self.run_git(workspace, &["status", "--porcelain"]) {
            Ok(executed) if executed.exit_code == 0 => executed,
            Ok(executed) => {
                return self.git_failure("merge", &["status", "--porcelain"], &executed, "")
            }
            Err(result) => return result,
        };
        if !clean_except_untracked_h(&String::from_utf8_lossy(&parent_status.stdout)) {
            return bounded_result(self.effective_limits(),
                true,
                WORKTREE_CODE_DIRTY,
                format!(
                    "worktree: the parent checkout has uncommitted changes; {name:?} was not merged.\n[hint] commit or stash the parent first, so the merge result has one attributable base. Untracked files under .h-agent/ (the tool's own worktrees) are ignored; tracked .h-agent/ changes are not\n"
                ),
                vec![("name", json!(name))],
            );
        }
        let child_status = match self.run_git(&path, &["status", "--porcelain"]) {
            Ok(executed) if executed.exit_code == 0 => executed,
            Ok(executed) => {
                return self.git_failure("merge", &["status", "--porcelain"], &executed, "")
            }
            Err(result) => return result,
        };
        if !String::from_utf8_lossy(&child_status.stdout)
            .trim()
            .is_empty()
        {
            return bounded_result(self.effective_limits(),
                true,
                WORKTREE_CODE_DIRTY,
                format!(
                    "worktree: {name:?} has uncommitted changes, and a merge only carries commits; nothing was merged.\n[hint] commit them on the worktree's branch in {path_text}, then retry\n"
                ),
                vec![("name", json!(name))],
            );
        }
        let branch = match self.branch_of(&path, "merge") {
            Ok(branch) => branch,
            Err(result) => return result,
        };
        let argv = ["merge", "--no-ff", "--no-edit", branch.as_str()];
        let executed = match self.run_git(workspace, &argv) {
            Ok(executed) => executed,
            Err(result) => return result,
        };
        if executed.exit_code != 0 {
            return self.git_failure(
                "merge",
                &argv,
                &executed,
                "[state] if git stopped on a conflict the parent is still mid-merge; resolve it and commit, or run `git merge --abort`, before retrying",
            );
        }
        let mut output = format!(
            "merged worktree {name:?} (branch {branch}) into the current branch\npath: {path_text}\ncommand: git {}\n",
            argv.join(" ")
        );
        let details = git_output_text(&executed);
        if !details.is_empty() {
            output.push('\n');
            output.push_str("[git]\n");
            output.push_str(&details);
            output.push('\n');
        }
        output.push_str(&format!(
            "[hint] the worktree is kept for review; reclaim it with {{\"action\":\"reclaim\",\"name\":{name:?}}} once the merged result is accepted\n"
        ));
        bounded_result(
            self.effective_limits(),
            false,
            "",
            output,
            vec![("name", json!(name))],
        )
    }

    /// Remove a worktree whose branch is already fully merged. Uncommitted work
    /// and unmerged commits are refused, not discarded: `remove` remains the
    /// explicit destructive action.
    fn reclaim(&self, workspace: &Path, name: &str) -> Result {
        let path = self.path_for(workspace, name);
        let path_text = path.to_string_lossy().into_owned();
        if !path_exists(&path) {
            return bounded_result(self.effective_limits(),
                true,
                CODE_NOT_FOUND,
                format!(
                    "worktree: no worktree named {name:?} at {path_text}; nothing was reclaimed.\n[hint] run {{\"action\":\"list\"}} to see the registered worktrees\n"
                ),
                vec![("name", json!(name))],
            );
        }
        let status = match self.run_git(&path, &["status", "--porcelain"]) {
            Ok(executed) if executed.exit_code == 0 => executed,
            Ok(executed) => {
                return self.git_failure("reclaim", &["status", "--porcelain"], &executed, "")
            }
            Err(result) => return result,
        };
        if !String::from_utf8_lossy(&status.stdout).trim().is_empty() {
            return bounded_result(self.effective_limits(),
                true,
                WORKTREE_CODE_DIRTY,
                format!(
                    "worktree: {name:?} has uncommitted changes; reclaim will not discard them.\n[hint] commit them first, or use {{\"action\":\"remove\",\"name\":{name:?}}} if you really mean to discard them\n"
                ),
                vec![("name", json!(name))],
            );
        }
        let branch_name = match self.branch_of(&path, "reclaim") {
            Ok(branch) => branch,
            Err(result) => return result,
        };
        let merged = match self.run_git(
            workspace,
            &["merge-base", "--is-ancestor", branch_name.as_str(), "HEAD"],
        ) {
            Ok(executed) => executed,
            Err(result) => return result,
        };
        if merged.exit_code != 0 {
            return bounded_result(self.effective_limits(),
                true,
                WORKTREE_CODE_UNMERGED,
                format!(
                    "worktree: branch {branch_name:?} is not an ancestor of HEAD; reclaim will not delete unmerged commits.\n[hint] merge it first with {{\"action\":\"merge\",\"name\":{name:?}}}, or keep the worktree for review\n"
                ),
                vec![("name", json!(name))],
            );
        }
        let argv = ["worktree", "remove", "--force", path_text.as_str()];
        let executed = match self.run_git(workspace, &argv) {
            Ok(executed) => executed,
            Err(result) => return result,
        };
        if executed.exit_code != 0 {
            return self.git_failure("reclaim", &argv, &executed, "");
        }
        let branch = ["branch", "-d", branch_name.as_str()];
        let branch_executed = match self.run_git(workspace, &branch) {
            Ok(executed) => executed,
            Err(result) => return result,
        };
        if branch_executed.exit_code != 0 {
            return self.git_failure(
                "reclaim",
                &branch,
                &branch_executed,
                &format!(
                    "[state] the worktree at {path_text} was removed, but branch {branch_name} still exists because git refused to delete it; the work is not lost"
                ),
            );
        }
        let mut output = format!(
            "reclaimed worktree {name:?}\npath: {path_text}\nbranch: {branch_name} (deleted)\n"
        );
        let details = git_output_text(&executed);
        if !details.is_empty() {
            output.push('\n');
            output.push_str("[git]\n");
            output.push_str(&details);
            output.push('\n');
        }
        bounded_result(
            self.effective_limits(),
            false,
            "",
            output,
            vec![("name", json!(name)), ("path", json!(path_text))],
        )
    }
}

/// The same `worktree` tool, with git and the checkout on the `--ssh-fs` host.
///
/// The remote filesystem has no way to re-root `fs_*` at a subdirectory, so a
/// worktree created here is meant to be used through `shell` (`cd` into the
/// printed path). It is still a real git worktree on the remote repository:
/// `create`, `list` and `remove` all run the remote `git`, and the tool never
/// touches the local checkout.
pub struct RemoteWorktreeTool {
    limits: Limits,
    fs: RemoteFs,
    receipts: Option<Receipts>,
}

impl RemoteWorktreeTool {
    pub fn new(limits: Limits, fs: RemoteFs) -> Self {
        Self {
            limits,
            fs,
            receipts: None,
        }
    }

    /// Record keyed remote mutations so a crash retry replays instead of running
    /// remote git a second time under the same name.
    pub fn with_receipts(mut self, root: PathBuf, session: &str) -> Self {
        self.receipts = Some(Receipts::for_session(root, session));
        self
    }

    fn effective_limits(&self) -> Limits {
        crate::truncate::effective_limits(self.limits)
    }

    fn root(&self) -> String {
        remote_worktree_root(self.fs.workspace())
    }

    fn path(&self, name: &str) -> String {
        format!("{}/{}", self.root(), name)
    }

    fn rel(&self, name: &str) -> String {
        format!(".h-agent/worktrees/{name}")
    }

    fn relative_error(&self, action: &str, error: RemoteFsError) -> Result {
        let (code, hint) = match &error {
            RemoteFsError::Invalid(_) => (
                ERR_BAD_ARGS,
                "the remote path was refused before anything ran",
            ),
            RemoteFsError::Outside(_) => (
                CODE_OUTSIDE_WORKSPACE,
                "the remote path was outside the workspace; nothing ran",
            ),
            RemoteFsError::NotFound(_) | RemoteFsError::NotAFile(_) => (
                CODE_NOT_FOUND,
                "the remote path was not found; nothing was created or removed",
            ),
            RemoteFsError::Denied(_) => (
                CODE_DENIED,
                "the remote host refused access; nothing was created or removed",
            ),
            RemoteFsError::Unsupported(_)
            | RemoteFsError::Connection(_)
            | RemoteFsError::Io(_) => (
                CODE_IO_ERROR,
                "the remote host could not be reached or did not answer; the worktree action did not complete",
            ),
        };
        bounded_result(
            self.effective_limits(),
            true,
            code,
            format!(
                "worktree: {action} could not use the remote filesystem: {error}\n[hint] {hint}\n"
            ),
            Vec::new(),
        )
    }

    fn run_git(&self, action: &str, argv: &[&str]) -> std::result::Result<RemoteGit, Result> {
        self.fs
            .git(argv)
            .map_err(|error| self.relative_error(action, error))
    }

    fn git_failure(
        &self,
        action: &str,
        argv: &[&str],
        executed: &RemoteGit,
        extra: &str,
    ) -> Result {
        let code = classify_remote_git_failure(&executed.stdout, &executed.stderr);
        let details = remote_git_output_text(executed);
        let output = git_failure_body(action, argv, executed.exit_code, &details, code, extra);
        bounded_result(
            self.effective_limits(),
            true,
            code,
            output,
            vec![("exitCode", json!(executed.exit_code))],
        )
    }

    fn create(&self, name: &str) -> Result {
        let rel = self.rel(name);
        let path = self.path(name);
        match self.fs.stat(&rel) {
            Ok(_) => {
                return bounded_result(self.effective_limits(),
                    true,
                    WORKTREE_CODE_NAME_EXISTS,
                    format!(
                        "worktree: {name:?} already exists at {path}; nothing was created.\n[hint] use that directory through shell, run {{\"action\":\"list\"}} to see the registered worktrees, or pick another name\n"
                    ),
                    vec![("path", json!(path))],
                );
            }
            Err(RemoteFsError::NotFound(_)) => {}
            Err(error) => return self.relative_error("create", error),
        }

        let relative = format!(".h-agent/worktrees/{name}");
        let argv = ["worktree", "add", relative.as_str(), "-b", name];
        let executed = match self.run_git("create", &argv) {
            Ok(executed) => executed,
            Err(result) => return result,
        };
        if executed.exit_code != 0 {
            return self.git_failure(
                "create",
                &argv,
                &executed,
                &format!("[state] {path} was not created by git"),
            );
        }

        match self.fs.stat(&rel) {
            Ok(stat) if stat.kind == RemoteKind::Dir => {}
            Ok(_) => {
                return bounded_result(self.effective_limits(),
                    true,
                    WORKTREE_CODE_GIT_FAILED,
                    format!(
                        "worktree: git reported success for {name:?} but {path} is not a directory.\n[hint] run {{\"action\":\"list\"}} to see where git actually put it\n"
                    ),
                    vec![("path", json!(path))],
                );
            }
            Err(_) => {
                return bounded_result(self.effective_limits(),
                    true,
                    WORKTREE_CODE_GIT_FAILED,
                    format!(
                        "worktree: git reported success for {name:?} but {path} does not exist.\n[hint] run {{\"action\":\"list\"}} to see where git actually put it\n"
                    ),
                    vec![("path", json!(path))],
                );
            }
        }

        let mut output = format!("created worktree {name:?}\npath: {path}\nbranch: {name}\n");
        let details = remote_git_output_text(&executed);
        if !details.is_empty() {
            output.push('\n');
            output.push_str("[git]\n");
            output.push_str(&details);
            output.push('\n');
        }
        output.push_str(&format!(
            "[hint] this checkout is on {}; use shell with `cd {path}` to work in it. The fs_* tools stay rooted at {}, so they cannot enter this worktree. Remove it with {{\"action\":\"remove\",\"name\":{name:?}}} when done\n",
            self.fs.target(),
            self.fs.workspace()
        ));
        bounded_result(
            self.effective_limits(),
            false,
            "",
            output,
            vec![
                ("name", json!(name)),
                ("path", json!(path)),
                ("branch", json!(name)),
                ("remote", json!(true)),
            ],
        )
    }

    fn list(&self) -> Result {
        let argv = ["worktree", "list", "--porcelain"];
        let executed = match self.run_git("list", &argv) {
            Ok(executed) => executed,
            Err(result) => return result,
        };
        if executed.exit_code != 0 {
            return self.git_failure("list", &argv, &executed, "");
        }

        let text = String::from_utf8_lossy(&executed.stdout).into_owned();
        let entries = match parse_worktree_list(&text) {
            Ok(entries) => entries,
            Err(message) => return self.bad_content(&message, &text),
        };
        let roots = vec![trim_path_text(&self.root())];
        let total = entries.len();
        let mut lines: Vec<String> = Vec::new();
        for entry in &entries {
            let Some(name) = remote_name_under(&entry.path, &roots) else {
                continue;
            };
            let branch = match &entry.branch {
                Some(branch) => branch
                    .strip_prefix("refs/heads/")
                    .unwrap_or(branch)
                    .to_string(),
                None if entry.detached => "(detached)".to_string(),
                None => "(no branch)".to_string(),
            };
            lines.push(format!("{name}\t{}\t{branch}", trim_path_text(&entry.path)));
        }
        lines.sort();

        let count = lines.len();
        let root = self.root();
        let output = if lines.is_empty() {
            let mut output = format!("no worktrees under {root}\n");
            if total > 0 {
                output.push_str(&format!(
                    "(git reports {total} worktree(s) elsewhere; only this directory is listed)\n"
                ));
            }
            output
        } else {
            let mut output = lines.join("\n");
            output.push('\n');
            output
        };
        bounded_result(
            self.effective_limits(),
            false,
            "",
            output,
            vec![("count", json!(count)), ("remote", json!(true))],
        )
    }

    fn remove(&self, name: &str) -> Result {
        let rel = self.rel(name);
        let path = self.path(name);
        let argv = ["worktree", "remove", "--force", path.as_str()];
        let executed = match self.run_git("remove", &argv) {
            Ok(executed) => executed,
            Err(result) => return result,
        };
        if executed.exit_code != 0 {
            let extra = match self.fs.stat(&rel) {
                Ok(_) => format!("[state] {path} still exists; this call did not delete it"),
                Err(_) => format!("[state] {path} does not exist on the remote host"),
            };
            return self.git_failure("remove", &argv, &executed, &extra);
        }

        match self.fs.stat(&rel) {
            Ok(_) => bounded_result(self.effective_limits(),
                true,
                WORKTREE_CODE_GIT_FAILED,
                format!(
                    "worktree: git reported {name:?} removed, but {path} still exists on the remote host.\n[hint] something in the directory is probably locked; inspect it through shell before deleting it by hand\n"
                ),
                vec![("path", json!(path))],
            ),
            Err(RemoteFsError::NotFound(_)) => {
                let mut output = format!("removed worktree {name:?}\npath: {path}\n");
                let details = remote_git_output_text(&executed);
                if !details.is_empty() {
                    output.push('\n');
                    output.push_str("[git]\n");
                    output.push_str(&details);
                    output.push('\n');
                }
                bounded_result(self.effective_limits(),
                    false,
                    "",
                    output,
                    vec![("path", json!(path)), ("remote", json!(true))],
                )
            }
            Err(error) => self.relative_error("remove", error),
        }
    }

    fn bad_content(&self, message: &str, text: &str) -> Result {
        bounded_result(
            self.effective_limits(),
            true,
            WORKTREE_CODE_BAD_CONTENT,
            bad_content_output(message, text, true),
            Vec::new(),
        )
    }
}

impl Tool for RemoteWorktreeTool {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> ToolSpec {
        let containment = format!(
            "Process: git runs on {} through OpenSSH in the remote workspace; H installs no local sandbox on that process, so the remote host and its account are the boundary. A timeout stops the local ssh client, not a git process that may survive its session.",
            self.fs.target()
        );
        let description = format!(
            "Create, list or remove an isolated git worktree of the remote workspace.\n\n\
When to use: edit, build or experiment on the --ssh-fs host without dirtying its main checkout, or keep two remote jobs from seeing each other's uncommitted changes. The copy is a git worktree on its own branch at <remote-workspace>/.h-agent/worktrees/<name>: committed content only — untracked files are absent, nothing is stashed, and results are not merged back.\n\n\
How to reach it: the remote fs_* tools stay rooted at --ssh-workspace and cannot enter a worktree, so run commands there with the shell tool and `cd <path>`.\n\n\
Actions: create needs name and returns the absolute path and branch; list prints name<TAB>path<TAB>branch for worktrees under that directory; remove needs name and discards uncommitted changes there with `git worktree remove --force`, so commit first.\n\n\
Name: 1-64 characters from A-Z a-z 0-9 . _ - , not \".\" or \"..\"; it becomes both the directory and the branch name.\n\n\
Every failure is is_error and carries git's own message; read it before retrying.\n\n{containment}"
        );
        ToolSpec {
            name: "worktree".to_string(),
            description,
            schema: receipt::with_key_property(
                json!({
                    "type": "object",
                    "properties": {
                        "action": {
                            "type": "string",
                            "enum": ["create", "list", "remove"],
                            "description": "What to do: create a remote worktree, list the ones under <remote-workspace>/.h-agent/worktrees/, or remove one."
                        },
                        "name": {
                            "type": "string",
                            "description": "Worktree name for create and remove: 1-64 characters from A-Z a-z 0-9 . _ - , not \".\" or \"..\". It is both the directory name and the branch name."
                        }
                    },
                    "required": ["action"],
                    "additionalProperties": false
                }),
                self.receipts.is_some(),
            ),
        }
    }

    fn call(&self, call: Call) -> Result {
        let args: WorktreeArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        let action = args.action.trim().to_ascii_lowercase();
        let key = args.idempotency_key.trim().to_string();
        match action.as_str() {
            "create" | "remove" => {
                if let Err(reason) = validate_name(&args.name) {
                    return Result::error(
                        ERR_BAD_ARGS,
                        format!(
                            "worktree: {reason}; nothing was run. A name is one path component and one branch name: up to {MAX_NAME_LEN} characters from A-Z a-z 0-9 . _ - , for example \"turn-1\""
                        ),
                    );
                }
                let run = || {
                    if action == "create" {
                        self.create(&args.name)
                    } else {
                        self.remove(&args.name)
                    }
                };
                if key.is_empty() {
                    return run();
                }
                let Some(receipts) = self.receipts.as_ref() else {
                    return Result::error(
                        receipt::CODE_UNAVAILABLE,
                        "worktree: idempotencyKey is not available in this turn: no receipt store is configured. Run without a key, or use a turn that has a data directory.",
                    );
                };
                if !receipt::valid_key(&key) {
                    return Result::error(
                        ERR_BAD_ARGS,
                        "worktree: idempotencyKey must be 1-128 characters from letters, digits, '.', '_', ':' or '-'.",
                    );
                }
                let workspace_key = format!("{}:{}", self.fs.target(), self.fs.workspace());
                let scope = format!("worktree:remote:{}", call.approved_escalation);
                let command = json!({"action": action, "name": &args.name}).to_string();
                match receipts.begin(&workspace_key, &key, &scope, &command) {
                    Ok(Lookup::Fresh(claim)) => receipt::Claim::finish_tool(
                        claim,
                        run(),
                        &format!("remote worktree {action} finished"),
                        "Inspect {\"action\":\"list\"} before using a new key.",
                    ),
                    Ok(Lookup::Finished(mut result)) => {
                        result
                            .meta
                            .insert("idempotentReplay".into(), json!(true));
                        result
                    }
                    Ok(Lookup::Ambiguous) => Result::error(
                        receipt::CODE_AMBIGUOUS,
                        format!(
                            "worktree: this idempotencyKey was claimed but no result was recorded; the remote {action} may have happened. Inspect {{\"action\":\"list\"}} before doing anything else. Nothing ran now. Use a new key only if you intend to repeat it."
                        ),
                    ),
                    Ok(Lookup::Conflict) => Result::error(
                        receipt::CODE_CONFLICT,
                        "worktree: this idempotencyKey was already used for a different remote action or name. Nothing ran now. Use a different key for this operation.",
                    ),
                    Ok(Lookup::Unreadable(reason)) => Result::error(
                        receipt::CODE_AMBIGUOUS,
                        format!(
                            "worktree: the receipt for this idempotencyKey cannot be read ({reason}); the previous remote outcome is unknown and nothing ran now. Inspect {{\"action\":\"list\"}} instead of guessing."
                        ),
                    ),
                    Err(err) => Result::error(
                        receipt::CODE_AMBIGUOUS,
                        format!(
                            "worktree: could not claim idempotencyKey: {err}. Nothing ran now."
                        ),
                    ),
                }
            }
            "list" => {
                if !key.is_empty() {
                    return Result::error(
                        ERR_BAD_ARGS,
                        "worktree: idempotencyKey only applies to create and remove; list is read-only.",
                    );
                }
                self.list()
            }
            other => Result::error(
                ERR_BAD_ARGS,
                format!(
                    "worktree: unknown action {other:?}; use \"create\", \"list\" or \"remove\" (for example {{\"action\":\"list\"}})"
                ),
            ),
        }
    }
}

/// The remote half of `<workspace>/.h-agent/worktrees`, without a local
/// `PathBuf`: the string is a POSIX path on the SSH host.
fn remote_worktree_root(workspace: &str) -> String {
    format!("{}/.h-agent/worktrees", workspace.trim_end_matches('/'))
}

/// Exact spelling comparison for remote POSIX paths. `name_under` folds case on
/// Windows, which would accept the wrong spelling for a remote checkout.
fn remote_name_under(path: &str, roots: &[String]) -> Option<String> {
    name_under_impl(path, roots, false)
}

/// Compose the failure text shared by local and remote git exits: command,
/// captured output and the per-code hint. The two transports differ only in
/// how they obtain `details` and classify the exit.
fn git_failure_body(
    action: &str,
    argv: &[&str],
    exit_code: i32,
    details: &str,
    code: &str,
    extra: &str,
) -> String {
    let mut output = format!(
        "worktree: {action} failed: git exited with code {exit_code}\ncommand: git {}\n",
        argv.join(" ")
    );
    if details.is_empty() {
        output.push_str("[git] git printed nothing\n");
    } else {
        output.push_str("[git]\n");
        output.push_str(details);
        output.push('\n');
    }
    if !extra.is_empty() {
        output.push_str(extra);
        output.push('\n');
    }
    output.push_str(failure_hint(action, code));
    output
}

fn remote_git_output_text(executed: &RemoteGit) -> String {
    git_output_parts(&executed.stdout, &executed.stderr)
}

fn classify_remote_git_failure(stdout: &[u8], stderr: &str) -> &'static str {
    let mut text = stderr.to_string();
    text.push_str(&String::from_utf8_lossy(stdout));
    let lower = text.to_lowercase();
    if lower.contains("not a git repository") {
        WORKTREE_CODE_NOT_A_REPO
    } else if lower.contains("git: not found")
        || lower.contains("git: command not found")
        || lower.contains("git: not recognized")
    {
        WORKTREE_CODE_GIT_MISSING
    } else {
        WORKTREE_CODE_GIT_FAILED
    }
}

impl Tool for WorktreeTool {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> ToolSpec {
        let containment = match &self.sandbox {
            Some(sandbox) => format!(
                "Process: git is submitted to the {} enforcer before it starts, so the sandbox mode decides what the git process may read or write. If the enforcer refuses it, no worktree action happens and the call reports that refusal.",
                sandbox.name()
            ),
            None => "Process: git runs with the user's own privileges and can read or write any repository the user can reach. Nothing here confines it.".to_string(),
        };
        let description = format!(
            "Create, list, remove, merge or reclaim an isolated workspace git worktree, one per turn.\n\n\
When to use: edit, build or experiment without dirtying the main working tree, or keep two turns from seeing each other's uncommitted changes. It is a git worktree on its own branch at <workspace>/.h-agent/worktrees/<name>, or under <dataDir>/worktrees/<name> for a subagent: committed content only — untracked files are absent and nothing is stashed. A child that committed on the branch can be merged back explicitly; uncommitted changes are never merged.\n\n\
When not to use: the workspace is not a git repository (the call fails and says so), or the job is one file fs_edit can handle in place. Not a backup and not a way to copy files.\n\n\
Actions: create needs name and returns the absolute path and branch; list prints name<TAB>path<TAB>branch for worktrees under that directory; remove needs name and discards uncommitted changes there with `git worktree remove --force`, so commit first; merge needs name, requires clean parent and child checkouts, and merges the branch into the current branch with `git merge --no-ff`; reclaim needs name and removes it only when the child is clean and its branch is already an ancestor of HEAD.\n\n\
Name: 1-64 characters from A-Z a-z 0-9 . _ - , not \".\" or \"..\"; it becomes both the directory and the branch name.\n\n\
Every failure is is_error and carries git's own message; read it before retrying.\n\n{containment}"
        );
        ToolSpec {
            name: "worktree".to_string(),
            description,
            schema: receipt::with_key_property(
                json!({
                    "type": "object",
                    "properties": {
                        "action": {
                            "type": "string",
                            "enum": ["create", "list", "remove", "merge", "reclaim"],
                            "description": "What to do: create a worktree, list the ones under <workspace>/.h-agent/worktrees/, remove one destructively, merge its branch into the current branch, or reclaim a clean already-merged one."
                        },
                        "name": {
                            "type": "string",
                            "description": "Worktree name for create and remove: 1-64 characters from A-Z a-z 0-9 . _ - , not \".\" or \"..\". It is both the directory name and the branch name."
                        }
                    },
                    "required": ["action"],
                    "additionalProperties": false
                }),
                self.receipts.is_some(),
            ),
        }
    }

    fn call(&self, call: Call) -> Result {
        let args: WorktreeArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        let workspace = match workspace_dir(&call) {
            Ok(workspace) => workspace,
            Err(result) => return result,
        };
        let action = args.action.trim().to_ascii_lowercase();
        let key = args.idempotency_key.trim().to_string();
        match action.as_str() {
            "create" | "remove" | "merge" | "reclaim" => {
                // Validation happens before any path is built or any process
                // starts: a rejected name never reaches git as an argument.
                if let Err(reason) = validate_name(&args.name) {
                    return Result::error(
                        ERR_BAD_ARGS,
                        format!(
                            "worktree: {reason}; nothing was run. A name is one path component and one branch name: up to {MAX_NAME_LEN} characters from A-Z a-z 0-9 . _ - , for example \"turn-1\""
                        ),
                    );
                }
                let run = || match action.as_str() {
                    "create" => self.create(&workspace, &args.name),
                    "remove" => self.remove(&workspace, &args.name),
                    "merge" => self.merge(&workspace, &args.name),
                    _ => self.reclaim(&workspace, &args.name),
                };
                if key.is_empty() {
                    return run();
                }
                let Some(receipts) = self.receipts.as_ref() else {
                    return Result::error(
                        receipt::CODE_UNAVAILABLE,
                        "worktree: idempotencyKey is not available in this turn: no receipt store is configured. Run without a key, or use a turn that has a data directory.",
                    );
                };
                if !receipt::valid_key(&key) {
                    return Result::error(
                        ERR_BAD_ARGS,
                        "worktree: idempotencyKey must be 1-128 characters from letters, digits, '.', '_', ':' or '-'.",
                    );
                }
                let workspace_key = if call.workspace.is_empty() {
                    "."
                } else {
                    call.workspace.as_str()
                };
                let scope = format!("worktree:local:{}", call.approved_escalation);
                let command = json!({"action": action, "name": &args.name}).to_string();
                match receipts.begin(workspace_key, &key, &scope, &command) {
                    Ok(Lookup::Fresh(claim)) => receipt::Claim::finish_tool(
                        claim,
                        run(),
                        &format!("worktree {action} finished"),
                        "Inspect {\"action\":\"list\"} before using a new key.",
                    ),
                    Ok(Lookup::Finished(mut result)) => {
                        result
                            .meta
                            .insert("idempotentReplay".into(), json!(true));
                        result
                    }
                    Ok(Lookup::Ambiguous) => Result::error(
                        receipt::CODE_AMBIGUOUS,
                        format!(
                            "worktree: this idempotencyKey was claimed but no result was recorded; the {action} may have happened. Inspect {{\"action\":\"list\"}} before doing anything else. Nothing ran now. Use a new key only if you intend to repeat it."
                        ),
                    ),
                    Ok(Lookup::Conflict) => Result::error(
                        receipt::CODE_CONFLICT,
                        "worktree: this idempotencyKey was already used for a different action or name. Nothing ran now. Use a different key for this operation.",
                    ),
                    Ok(Lookup::Unreadable(reason)) => Result::error(
                        receipt::CODE_AMBIGUOUS,
                        format!(
                            "worktree: the receipt for this idempotencyKey cannot be read ({reason}); the previous outcome is unknown and nothing ran now. Inspect {{\"action\":\"list\"}} instead of guessing."
                        ),
                    ),
                    Err(err) => Result::error(
                        receipt::CODE_AMBIGUOUS,
                        format!(
                            "worktree: could not claim idempotencyKey: {err}. Nothing ran now."
                        ),
                    ),
                }
            }
            "list" => {
                if !key.is_empty() {
                    return Result::error(
                        ERR_BAD_ARGS,
                        "worktree: idempotencyKey only applies to create, remove, merge and reclaim; list is read-only.",
                    );
                }
                self.list(&workspace)
            }
            other => Result::error(
                ERR_BAD_ARGS,
                format!(
                    "worktree: unknown action {other:?}; use \"create\", \"list\", \"remove\", \"merge\" or \"reclaim\" (for example {{\"action\":\"list\"}})"
                ),
            ),
        }
    }
}

/// The absolute workspace of this call. An empty workspace falls back to the
/// harness's own directory, which is what the loop means by "no workspace".
fn workspace_dir(call: &Call) -> std::result::Result<PathBuf, Result> {
    let raw = if call.workspace.trim().is_empty() {
        std::env::current_dir().map_err(|err| {
            Result::error(
                CODE_IO_ERROR,
                format!("worktree: the call has no workspace and the current directory is unavailable: {err}"),
            )
        })?
    } else {
        PathBuf::from(&call.workspace)
    };
    std::path::absolute(&raw).map_err(|err| {
        Result::error(
            CODE_IO_ERROR,
            format!(
                "worktree: cannot resolve the workspace path {}: {err}",
                raw.display()
            ),
        )
    })
}

/// The one place a name becomes a path member. The caller has already validated
/// the name, so this cannot escape the worktree root.
fn worktree_path(workspace: &Path, name: &str) -> PathBuf {
    worktree_root(workspace).join(name)
}

fn worktree_root(workspace: &Path) -> PathBuf {
    let mut root = workspace.to_path_buf();
    for part in WORKTREE_DIR {
        root.push(part);
    }
    root
}

/// A name is exactly one path component and exactly one branch name. Anything
/// else is refused here, so it is never joined into a path or handed to git.
fn validate_name(raw: &str) -> std::result::Result<(), String> {
    if raw.is_empty() {
        return Err("the name is empty".to_string());
    }
    if raw.len() > MAX_NAME_LEN {
        return Err(format!(
            "the name is {} bytes, above the {MAX_NAME_LEN}-byte maximum",
            raw.len()
        ));
    }
    if raw == "." || raw == ".." {
        return Err(format!(
            "the name {raw:?} is a directory reference, not a worktree name"
        ));
    }
    for character in raw.chars() {
        if !(character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-')) {
            return Err(format!(
                "the name {raw:?} contains {character:?}; only ASCII letters, digits, '.', '_' and '-' are allowed"
            ));
        }
    }
    Ok(())
}

fn path_exists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// Read `git worktree list --porcelain`.
///
/// The format is one attribute per line, entries separated by a blank line, and
/// the first attribute of an entry is `worktree <path>`. Parsing is line-based
/// so an unknown attribute is reported rather than silently dropped: an empty
/// result from a failed parse would look exactly like "there are no worktrees".
fn parse_worktree_list(text: &str) -> std::result::Result<Vec<WorktreeEntry>, String> {
    if text.trim().is_empty() {
        return Err("the output was empty, so no worktree entry can be read".to_string());
    }
    let mut entries: Vec<WorktreeEntry> = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        if let Some(path) = line.strip_prefix("worktree ") {
            let path = path.trim();
            if path.is_empty() {
                return Err(format!("an entry has an empty worktree path ({line:?})"));
            }
            entries.push(WorktreeEntry {
                path: path.to_string(),
                branch: None,
                detached: false,
            });
            continue;
        }
        let Some(current) = entries.last_mut() else {
            return Err(format!(
                "the first non-empty line is not a \"worktree\" line ({line:?})"
            ));
        };
        if let Some(branch) = line.strip_prefix("branch ") {
            let branch = branch.trim();
            if branch.is_empty() {
                return Err(format!("an entry has an empty branch line ({line:?})"));
            }
            current.branch = Some(branch.to_string());
        } else if line == "detached" {
            current.detached = true;
        } else if let Some(head) = line.strip_prefix("HEAD ") {
            if head.trim().is_empty() {
                return Err(format!("an entry has an empty HEAD line ({line:?})"));
            }
        } else if line == "bare" || line.starts_with("locked") || line.starts_with("prunable") {
            // Git bookkeeping that does not change name, path or branch.
        } else {
            return Err(format!("unrecognised line {line:?}"));
        }
    }
    Ok(entries)
}

/// Normalise a path as printed by git (or held by us) for comparison: forward
/// slashes, no trailing separator, no Windows verbatim prefix.
fn trim_path_text(text: &str) -> String {
    let mut out = text.replace('\\', "/");
    while out.len() > 1 && out.ends_with('/') {
        out.pop();
    }
    if let Some(rest) = out.strip_prefix("//?/UNC/") {
        out = format!("//{rest}");
    } else if let Some(rest) = out.strip_prefix("//?/") {
        out = rest.to_string();
    }
    out
}

/// Windows path comparison is case-insensitive; every other platform is not.
fn fold_case(text: &str) -> String {
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text.to_string()
    }
}

/// Is `git status --porcelain` clean apart from untracked entries under
/// `.h-agent/`?
///
/// The tool creates `<workspace>/.h-agent/worktrees/...`, so a literal "empty
/// status" would make `merge` permanently refuse. Excluding the whole `.h-agent`
/// path is too broad: a tracked file there is real work. This ignores only `??`
/// entries whose path is exactly `.h-agent` or starts with `.h-agent/`.
fn clean_except_untracked_h(status: &str) -> bool {
    for line in status.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            continue;
        }
        if line.len() < 2 {
            return false;
        }
        let (code, rest) = line.split_at(2);
        let path = rest.trim_start().trim_matches('"');
        if code == "??" && (path == ".h-agent" || path.starts_with(".h-agent/")) {
            continue;
        }
        return false;
    }
    true
}

/// Every spelling of the worktree roots git might print: the workspace root and,
/// when configured, the harness's subagent root. Each is included as given and
/// canonicalised, because git reports resolved paths and a symlinked directory
/// or a short name would otherwise never match.
fn worktree_roots(workspace: &Path, extra: Option<&Path>) -> Vec<String> {
    let mut roots: Vec<String> = Vec::new();
    let mut bases = vec![workspace.to_path_buf()];
    if let Ok(canonical) = std::fs::canonicalize(workspace) {
        bases.push(canonical);
    }
    for base in bases {
        let root = fold_case(&trim_path_text(&worktree_root(&base).to_string_lossy()));
        if !root.is_empty() && !roots.contains(&root) {
            roots.push(root);
        }
    }
    if let Some(extra) = extra {
        let mut bases = vec![extra.to_path_buf()];
        if let Ok(canonical) = std::fs::canonicalize(extra) {
            bases.push(canonical);
        }
        for base in bases {
            let root = fold_case(&trim_path_text(&base.to_string_lossy()));
            if !root.is_empty() && !roots.contains(&root) {
                roots.push(root);
            }
        }
    }
    roots
}

/// The worktree name for a `git worktree list` path, or `None` when the path is
/// not one direct child of the worktree root (the main checkout lands here, and
/// so does anything a user created by hand).
fn name_under(path: &str, roots: &[String]) -> Option<String> {
    name_under_impl(path, roots, true)
}

fn name_under_impl(path: &str, roots: &[String], fold: bool) -> Option<String> {
    let raw = trim_path_text(path);
    let name = raw.rsplit('/').next()?;
    if name.is_empty() {
        return None;
    }
    let (raw, name_cmp) = if fold {
        (fold_case(&raw), fold_case(name))
    } else {
        (raw.to_string(), name.to_string())
    };
    for root in roots {
        if raw == format!("{root}/{name_cmp}") {
            return Some(name.to_string());
        }
    }
    None
}

/// Explain unreadable `git worktree list --porcelain` output without
/// pretending the worktree list is empty.
fn bad_content_output(message: &str, text: &str, remote: bool) -> String {
    let head: String = text.chars().take(OUTPUT_HEAD_CHARS).collect();
    let host = if remote { " on the remote host" } else { "" };
    format!(
        "worktree: cannot read the output of `git worktree list --porcelain`{host}: {message}\nfirst {OUTPUT_HEAD_CHARS} characters:\n{head}\n"
    )
}

/// Shape one result: bounded output, `truncated` set in the field and in meta.
fn bounded_result(
    limits: Limits,
    is_error: bool,
    code: &str,
    output: String,
    meta: Vec<(&'static str, Value)>,
) -> Result {
    let (text, truncated) = truncate(&output, limits);
    let mut result = if is_error {
        Result::error(code, text)
    } else {
        Result::ok(text)
    };
    result.truncated = truncated;
    if truncated {
        result = result.with_meta("truncated", json!(true));
    }
    for (key, value) in meta {
        result = result.with_meta(key, value);
    }
    result
}

fn git_output_text(executed: &ExecResult) -> String {
    let stderr = String::from_utf8_lossy(&executed.stderr);
    git_output_parts(&executed.stdout, &stderr)
}

/// Merge git stdout and stderr the way every worktree result prints them.
fn git_output_parts(stdout: &[u8], stderr: &str) -> String {
    let mut out = String::new();
    let stdout = String::from_utf8_lossy(stdout);
    let stdout = stdout.trim();
    if !stdout.is_empty() {
        out.push_str(stdout);
    }
    let stderr = stderr.trim();
    if !stderr.is_empty() {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(STDERR_MARKER);
        out.push('\n');
        out.push_str(stderr);
    }
    out
}

/// Which stable code one failed git run gets. Matching on git's English text is
/// the only signal available; when it does not match, the generic code is still
/// honest and the raw output is in the message either way.
fn classify_git_failure(stdout: &[u8], stderr: &[u8]) -> &'static str {
    let mut text = String::from_utf8_lossy(stderr).into_owned();
    text.push_str(&String::from_utf8_lossy(stdout));
    if text.to_lowercase().contains("not a git repository") {
        WORKTREE_CODE_NOT_A_REPO
    } else {
        WORKTREE_CODE_GIT_FAILED
    }
}

fn missing_program(message: &str) -> bool {
    let lower = message.to_lowercase();
    // std formats a failed spawn as "<os text> (os error 2)" on Windows; the OS
    // text is localised, the "os error 2" suffix is not.
    lower.contains("os error 2")
        || lower.contains("no such file")
        || lower.contains("program not found")
        || lower.contains("not recognized")
        || lower.contains("cannot find")
        || lower.contains("not found")
}

fn failure_hint(action: &str, code: &str) -> &'static str {
    if code == WORKTREE_CODE_NOT_A_REPO {
        return "[hint] the workspace is not a git repository, and this tool only works inside one. Run git init in it (or pass a workspace that is inside a repository) and retry\n";
    }
    match action {
        "create" => {
            "[hint] no worktree was created by this call. Run {\"action\":\"list\"} to see what is registered: a branch with the same name, a leftover directory, or a lock is the usual cause\n"
        }
        "remove" => {
            "[hint] the worktree was not removed. Run {\"action\":\"list\"} to see whether it is still registered, then retry with the exact name it lists\n"
        }
        _ => {
            "[hint] run {\"action\":\"list\"} to see what this workspace can offer; if that fails too, the workspace is not a repository git can read\n"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn tool() -> WorktreeTool {
        WorktreeTool::new(Limits::default())
    }

    fn call(workspace: &Path, args: Value) -> Call {
        Call {
            id: "c1".to_string(),
            name: "worktree".to_string(),
            args,
            workspace: workspace.to_string_lossy().into_owned(),
            approved_escalation: false,
            deadline: None,
        }
    }

    /// A fresh empty directory under the system temp directory.
    fn scratch(tag: &str) -> PathBuf {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let tail = COUNTER.fetch_add(1, Ordering::SeqCst);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "agent-worktree-{tag}-{}-{nanos}-{tail}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create scratch directory");
        dir
    }

    /// `git worktree list` prints the resolved long form of a path, while
    /// `std::env::temp_dir()` on Windows may hand out the 8.3 short form
    /// (`ADMINI~1`), so plain string equality is not the right comparison.
    fn same_dir(listed: &str, expected: &Path) -> bool {
        let listed = PathBuf::from(listed);
        let resolve = |path: &Path| {
            std::fs::canonicalize(path)
                .map(|resolved| fold_case(&trim_path_text(&resolved.to_string_lossy())))
                .unwrap_or_else(|_| fold_case(&trim_path_text(&path.to_string_lossy())))
        };
        resolve(&listed) == resolve(expected)
    }

    fn git_works() -> bool {
        std::process::Command::new("git")
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }

    fn git(workspace: &Path, args: &[&str]) {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(workspace)
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// A repository with one commit: `git worktree add -b` needs a commit-ish.
    fn init_repo(workspace: &Path) {
        git(workspace, &["init", "-q"]);
        git(
            workspace,
            &["config", "user.email", "worktree@example.invalid"],
        );
        git(workspace, &["config", "user.name", "worktree test"]);
        git(workspace, &["config", "commit.gpgsign", "false"]);
        std::fs::write(workspace.join("README.md"), "hello\n").expect("write README");
        git(workspace, &["add", "README.md"]);
        git(workspace, &["commit", "-q", "-m", "init"]);
    }

    #[test]
    fn validate_name_rejects_every_escape_and_separator() {
        assert!(validate_name("turn-1_a.b").is_ok());
        assert!(validate_name("T").is_ok());
        assert!(validate_name("0123456789").is_ok());

        let longest = "x".repeat(MAX_NAME_LEN);
        assert!(validate_name(&longest).is_ok());
        let too_long = "x".repeat(MAX_NAME_LEN + 1);

        for bad in [
            "",
            ".",
            "..",
            "a/b",
            "a\\b",
            "a b",
            " turn",
            "turn ",
            "café",
            "a:b",
            "a*b",
            too_long.as_str(),
        ] {
            let error = validate_name(bad).expect_err("name should be rejected");
            assert!(!error.is_empty(), "rejection of {bad:?} needs a reason");
        }
    }

    #[test]
    fn bad_names_fail_the_call_before_any_git_run() {
        let workspace = scratch("bad-names");
        let too_long = "x".repeat(MAX_NAME_LEN + 1);
        for name in ["", "..", "a/b", "a\\b", "a b", too_long.as_str()] {
            let result = tool().call(call(&workspace, json!({"action":"create","name":name})));
            assert!(result.is_error, "name {name:?} must be refused");
            assert_eq!(
                result.code, ERR_BAD_ARGS,
                "name {name:?}: {}",
                result.output
            );
            assert!(
                result.output.contains("nothing was run"),
                "name {name:?}: {}",
                result.output
            );
        }
        // remove validates through the same path
        let result = tool().call(call(
            &workspace,
            json!({"action":"remove","name":"../boom"}),
        ));
        assert_eq!(result.code, ERR_BAD_ARGS);
        assert!(result.is_error);
        // and an unknown action is a bad argument, not a git failure
        let result = tool().call(call(&workspace, json!({"action":"destroy","name":"x"})));
        assert_eq!(result.code, ERR_BAD_ARGS);
        let _ = std::fs::remove_dir_all(&workspace);
    }

    #[test]
    fn spec_names_the_tool_and_its_actions() {
        let spec = tool().spec();
        assert_eq!(spec.name, "worktree");
        assert_eq!(spec.schema["type"], json!("object"));
        assert_eq!(
            spec.schema["properties"]["action"]["enum"],
            json!(["create", "list", "remove", "merge", "reclaim"])
        );
        assert_eq!(spec.schema["properties"]["name"]["type"], json!("string"));
        assert_eq!(spec.schema["required"], json!(["action"]));
        assert_eq!(spec.schema["additionalProperties"], json!(false));

        let description = &spec.description;
        // The budget diet moved the exact git command lines into the code and
        // kept the facts a caller must know before running one: where the
        // checkout lands, what it does not carry, and that failures are data.
        assert!(description.contains(".h-agent/worktrees/"), "{description}");
        assert!(
            description.contains("<dataDir>/worktrees/"),
            "a subagent root is discoverable from the tool text: {description}"
        );
        assert!(
            description.contains("committed content only"),
            "{description}"
        );
        assert!(description.contains("is_error"), "{description}");
    }

    #[test]
    fn create_list_remove_roundtrip() {
        if !git_works() {
            println!("skipping create_list_remove_roundtrip: git is not available");
            return;
        }
        let workspace = scratch("roundtrip");
        init_repo(&workspace);
        let worktree = workspace.join(".h-agent").join("worktrees").join("wt-one");

        let created = tool().call(call(&workspace, json!({"action":"create","name":"wt-one"})));
        assert!(!created.is_error, "create failed: {}", created.output);
        assert!(worktree.is_dir(), "{} should exist", worktree.display());
        assert!(
            worktree.join(".git").exists(),
            "the worktree should carry a .git link"
        );
        assert!(
            created
                .output
                .contains(&worktree.to_string_lossy().into_owned()),
            "create should name the path: {}",
            created.output
        );
        assert_eq!(created.meta.get("name"), Some(&json!("wt-one")));
        assert_eq!(created.meta.get("branch"), Some(&json!("wt-one")));

        let listed = tool().call(call(&workspace, json!({"action":"list"})));
        assert!(!listed.is_error, "list failed: {}", listed.output);
        let rows: Vec<&str> = listed
            .output
            .lines()
            .filter(|line| !line.trim().is_empty())
            .collect();
        assert_eq!(rows.len(), 1, "one entry expected, got: {}", listed.output);
        let columns: Vec<&str> = rows[0].split('\t').collect();
        assert_eq!(columns.len(), 3, "row: {:?}", rows[0]);
        assert_eq!(columns[0], "wt-one");
        assert!(
            same_dir(columns[1], &worktree),
            "listed path {:?} should be {}",
            columns[1],
            worktree.display()
        );
        assert_eq!(columns[2], "wt-one");
        assert_eq!(listed.meta.get("count"), Some(&json!(1)));

        // The same name cannot be created twice.
        let again = tool().call(call(&workspace, json!({"action":"create","name":"wt-one"})));
        assert!(again.is_error);
        assert_eq!(again.code, WORKTREE_CODE_NAME_EXISTS, "{}", again.output);

        let removed = tool().call(call(&workspace, json!({"action":"remove","name":"wt-one"})));
        assert!(!removed.is_error, "remove failed: {}", removed.output);
        assert!(!worktree.exists(), "{} should be gone", worktree.display());

        let listed = tool().call(call(&workspace, json!({"action":"list"})));
        assert!(!listed.is_error, "list failed: {}", listed.output);
        assert!(
            !listed.output.contains("wt-one"),
            "the removed worktree must not be listed: {}",
            listed.output
        );
        assert_eq!(listed.meta.get("count"), Some(&json!(0)));

        let _ = std::fs::remove_dir_all(&workspace);
    }

    #[test]
    fn a_committed_worktree_merges_and_then_reclaims() {
        if !git_works() {
            println!(
                "skipping a_committed_worktree_merges_and_then_reclaims: git is not available"
            );
            return;
        }
        let workspace = scratch("merge");
        init_repo(&workspace);
        let worktree = workspace
            .join(".h-agent")
            .join("worktrees")
            .join("wt-merge");

        let created = tool().call(call(
            &workspace,
            json!({"action":"create","name":"wt-merge"}),
        ));
        assert!(!created.is_error, "create failed: {}", created.output);
        std::fs::write(worktree.join("child.txt"), "from the child\n").expect("write");
        git(&worktree, &["add", "child.txt"]);
        git(&worktree, &["commit", "-q", "-m", "child work"]);

        let merged = tool().call(call(
            &workspace,
            json!({"action":"merge","name":"wt-merge"}),
        ));
        assert!(!merged.is_error, "merge failed: {}", merged.output);
        assert!(workspace.join("child.txt").exists(), "{}", merged.output);

        let reclaimed = tool().call(call(
            &workspace,
            json!({"action":"reclaim","name":"wt-merge"}),
        ));
        assert!(!reclaimed.is_error, "reclaim failed: {}", reclaimed.output);
        assert!(!worktree.exists(), "{} should be gone", worktree.display());
        let branches = std::process::Command::new("git")
            .args(["branch", "--list", "wt-merge"])
            .current_dir(&workspace)
            .output()
            .expect("git branch");
        assert!(
            String::from_utf8_lossy(&branches.stdout).trim().is_empty(),
            "the reclaimed branch must be deleted"
        );

        let _ = std::fs::remove_dir_all(&workspace);
    }

    #[test]
    fn a_subagent_worktree_outside_the_workspace_can_be_merged_and_reclaimed() {
        if !git_works() {
            println!("skipping a_subagent_worktree_outside_the_workspace_can_be_merged_and_reclaimed: git is not available");
            return;
        }
        let workspace = scratch("subagent-wt");
        init_repo(&workspace);
        let extra = scratch("subagent-root");
        std::fs::create_dir_all(&extra).expect("create extra root");
        let path = extra.join("child");
        let path_text = path.to_string_lossy().into_owned();
        git(
            &workspace,
            &["worktree", "add", "-b", "h/child", path_text.as_str()],
        );
        std::fs::write(path.join("child.txt"), "from the subagent\n").expect("write");
        git(&path, &["add", "child.txt"]);
        git(&path, &["commit", "-q", "-m", "subagent work"]);

        let tool = WorktreeTool::new(Limits::default()).with_extra_root(extra.clone());
        let listed = tool.call(call(&workspace, json!({"action":"list"})));
        assert!(!listed.is_error, "list failed: {}", listed.output);
        assert!(
            listed.output.contains("child\t") && listed.output.contains("h/child"),
            "{}",
            listed.output
        );

        let merged = tool.call(call(&workspace, json!({"action":"merge","name":"child"})));
        assert!(!merged.is_error, "merge failed: {}", merged.output);
        assert!(workspace.join("child.txt").exists(), "{}", merged.output);

        let reclaimed = tool.call(call(&workspace, json!({"action":"reclaim","name":"child"})));
        assert!(!reclaimed.is_error, "reclaim failed: {}", reclaimed.output);
        assert!(!path.exists(), "{} should be gone", path.display());
        let branches = std::process::Command::new("git")
            .args(["branch", "--list", "h/child"])
            .current_dir(&workspace)
            .output()
            .expect("git branch");
        assert!(
            String::from_utf8_lossy(&branches.stdout).trim().is_empty(),
            "the reclaimed branch must be deleted"
        );

        let _ = std::fs::remove_dir_all(&workspace);
        let _ = std::fs::remove_dir_all(&extra);
    }

    #[test]
    fn untracked_dot_h_is_ignored_but_tracked_changes_are_not() {
        assert!(clean_except_untracked_h(
            "?? .h-agent/\n?? .h-agent/worktrees/wt\n"
        ));
        assert!(!clean_except_untracked_h(" M .h-agent/state.json\n"));
        assert!(!clean_except_untracked_h("?? notes.txt\n"));
        assert!(!clean_except_untracked_h("A  .h-agent/new.txt\n"));
    }

    #[test]
    fn merge_refuses_a_tracked_change_under_dot_h() {
        if !git_works() {
            println!("skipping merge_refuses_a_tracked_change_under_dot_h: git is not available");
            return;
        }
        let workspace = scratch("agent-tracked");
        init_repo(&workspace);
        std::fs::create_dir_all(workspace.join(".h-agent")).expect("create .h-agent");
        std::fs::write(workspace.join(".h-agent").join("state.txt"), "one\n").expect("write");
        git(&workspace, &["add", ".h-agent/state.txt"]);
        git(&workspace, &["commit", "-q", "-m", "track h state"]);

        let created = tool().call(call(&workspace, json!({"action":"create","name":"wt-h"})));
        assert!(!created.is_error, "create failed: {}", created.output);
        let worktree = workspace.join(".h-agent").join("worktrees").join("wt-h");
        std::fs::write(worktree.join("child.txt"), "child\n").expect("write");
        git(&worktree, &["add", "child.txt"]);
        git(&worktree, &["commit", "-q", "-m", "child work"]);

        std::fs::write(workspace.join(".h-agent").join("state.txt"), "two\n").expect("modify");
        let merged = tool().call(call(&workspace, json!({"action":"merge","name":"wt-h"})));
        assert!(merged.is_error, "{}", merged.output);
        assert_eq!(merged.code, WORKTREE_CODE_DIRTY, "{}", merged.output);
        assert!(
            !workspace.join("child.txt").exists(),
            "a dirty parent must stop the merge before it changes the tree"
        );

        let _ = std::fs::remove_dir_all(&workspace);
    }

    #[test]
    fn reclaim_refuses_unmerged_work_and_merge_refuses_a_dirty_child() {
        if !git_works() {
            println!("skipping reclaim_refuses_unmerged_work_and_merge_refuses_a_dirty_child: git is not available");
            return;
        }
        let workspace = scratch("reclaim-guard");
        init_repo(&workspace);
        let worktree = workspace
            .join(".h-agent")
            .join("worktrees")
            .join("wt-guard");

        let created = tool().call(call(
            &workspace,
            json!({"action":"create","name":"wt-guard"}),
        ));
        assert!(!created.is_error, "create failed: {}", created.output);

        // Uncommitted child work is not merged, and reclaim must not delete it.
        std::fs::write(worktree.join("draft.txt"), "uncommitted\n").expect("write");
        let merged = tool().call(call(
            &workspace,
            json!({"action":"merge","name":"wt-guard"}),
        ));
        assert!(merged.is_error, "{}", merged.output);
        assert_eq!(merged.code, WORKTREE_CODE_DIRTY, "{}", merged.output);

        let reclaimed = tool().call(call(
            &workspace,
            json!({"action":"reclaim","name":"wt-guard"}),
        ));
        assert!(reclaimed.is_error, "{}", reclaimed.output);
        assert_eq!(reclaimed.code, WORKTREE_CODE_DIRTY, "{}", reclaimed.output);
        assert!(
            worktree.join("draft.txt").exists(),
            "reclaim must not discard uncommitted work"
        );

        // A committed but unmerged branch is also refused.
        git(&worktree, &["add", "draft.txt"]);
        git(&worktree, &["commit", "-q", "-m", "draft"]);
        let reclaimed = tool().call(call(
            &workspace,
            json!({"action":"reclaim","name":"wt-guard"}),
        ));
        assert!(reclaimed.is_error, "{}", reclaimed.output);
        assert_eq!(
            reclaimed.code, WORKTREE_CODE_UNMERGED,
            "{}",
            reclaimed.output
        );

        let _ = std::fs::remove_dir_all(&workspace);
    }

    #[test]
    fn every_answer_is_bounded() {
        if !git_works() {
            println!("skipping every_answer_is_bounded: git is not available");
            return;
        }
        let workspace = scratch("bounded");
        init_repo(&workspace);
        let created = tool().call(call(&workspace, json!({"action":"create","name":"tight"})));
        assert!(!created.is_error, "create failed: {}", created.output);

        let tight = WorktreeTool::new(Limits {
            max_bytes: 16,
            max_lines: -1,
        });
        let listed = tight.call(call(&workspace, json!({"action":"list"})));
        assert!(!listed.is_error, "list failed: {}", listed.output);
        assert!(
            listed.truncated,
            "list output should be cut: {}",
            listed.output
        );
        assert_eq!(listed.meta.get("truncated"), Some(&json!(true)));

        let _ = std::fs::remove_dir_all(&workspace);
    }

    #[test]
    fn workspace_with_spaces_and_non_ascii_roundtrip() {
        if !git_works() {
            println!(
                "skipping workspace_with_spaces_and_non_ascii_roundtrip: git is not available"
            );
            return;
        }
        // `git worktree list --porcelain` prints such a path unquoted, as the
        // rest of the "worktree " line, so the parser must keep spaces and
        // non-ASCII bytes instead of splitting on whitespace.
        let workspace = scratch("spaces").join("工作 目录");
        std::fs::create_dir_all(&workspace).expect("create non-ASCII scratch");
        init_repo(&workspace);

        let created = tool().call(call(&workspace, json!({"action":"create","name":"cn-one"})));
        assert!(!created.is_error, "create failed: {}", created.output);

        let listed = tool().call(call(&workspace, json!({"action":"list"})));
        assert!(!listed.is_error, "list failed: {}", listed.output);
        let rows: Vec<&str> = listed
            .output
            .lines()
            .filter(|line| !line.trim().is_empty())
            .collect();
        assert_eq!(rows.len(), 1, "one entry expected: {}", listed.output);
        let columns: Vec<&str> = rows[0].split('\t').collect();
        assert_eq!(columns[0], "cn-one", "row: {:?}", rows[0]);
        assert!(
            same_dir(
                columns[1],
                &workspace.join(".h-agent").join("worktrees").join("cn-one")
            ),
            "listed path {:?} lost its spaces or non-ASCII bytes",
            columns[1]
        );

        let removed = tool().call(call(&workspace, json!({"action":"remove","name":"cn-one"})));
        assert!(!removed.is_error, "remove failed: {}", removed.output);
        assert!(!workspace
            .join(".h-agent")
            .join("worktrees")
            .join("cn-one")
            .exists());

        let _ = std::fs::remove_dir_all(workspace.parent().unwrap_or(&workspace));
    }

    #[test]
    fn workspace_without_a_repository_reports_git_itself() {
        if !git_works() {
            println!(
                "skipping workspace_without_a_repository_reports_git_itself: git is not available"
            );
            return;
        }
        let workspace = scratch("no-repo");
        // If the temp directory happens to live inside a repository, git walks
        // up and finds it; the case cannot be constructed then.
        let inside_repo = std::process::Command::new("git")
            .args(["rev-parse", "--git-dir"])
            .current_dir(&workspace)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false);
        if inside_repo {
            println!("skipping: the temp directory is inside a git repository");
            let _ = std::fs::remove_dir_all(&workspace);
            return;
        }

        let result = tool().call(call(&workspace, json!({"action":"list"})));
        assert!(
            result.is_error,
            "a non-repository must fail: {}",
            result.output
        );
        // git's own words, not a paraphrase: "fatal: not a git repository ..."
        assert!(
            result.output.contains("fatal:") || result.output.contains("not a git repository"),
            "git's output must be in the message: {}",
            result.output
        );
        assert!(
            matches!(
                result.code.as_str(),
                WORKTREE_CODE_NOT_A_REPO | WORKTREE_CODE_GIT_FAILED
            ),
            "unexpected code: {}",
            result.code
        );

        let created = tool().call(call(&workspace, json!({"action":"create","name":"nope"})));
        assert!(created.is_error, "create must fail outside a repo");
        assert!(
            !workspace.join(".h-agent").exists(),
            "nothing should be left behind"
        );

        let _ = std::fs::remove_dir_all(&workspace);
    }

    #[test]
    fn remote_paths_are_exact_posix_names_under_the_worktree_root() {
        assert_eq!(
            remote_worktree_root("/srv/repo"),
            "/srv/repo/.h-agent/worktrees"
        );
        assert_eq!(
            remote_worktree_root("/srv/repo/"),
            "/srv/repo/.h-agent/worktrees"
        );
        assert_eq!(
            remote_worktree_root("/"),
            "/.h-agent/worktrees",
            "the root must not become an empty prefix"
        );

        let roots = vec!["/srv/repo/.h-agent/worktrees".to_string()];
        assert_eq!(
            remote_name_under("/srv/repo/.h-agent/worktrees/turn-1", &roots),
            Some("turn-1".to_string())
        );
        assert_eq!(
            remote_name_under("/srv/repo/.h-agent/worktrees/turn-1/", &roots),
            Some("turn-1".to_string())
        );
        assert_eq!(
            remote_name_under("/srv/repo/.h-agent/worktrees/TURN-1", &roots),
            Some("TURN-1".to_string()),
            "the entry keeps the name the remote filesystem actually has"
        );
        assert_eq!(
            remote_name_under("/srv/repo/.H/worktrees/turn-1", &roots),
            None,
            "a differently-cased root is not this worktree root on a POSIX host"
        );
        assert_eq!(
            remote_name_under("/srv/repo/.h-agent/worktrees/../escape", &roots),
            None,
            "only a direct child of the root is a worktree name"
        );
        assert_eq!(
            remote_name_under("/srv/repo/.h-agent/worktrees/turn/child", &roots),
            None,
            "nested paths are not worktree names"
        );
    }

    #[test]
    fn keyed_worktree_calls_replay_ambig_and_reject_a_different_request() {
        if !git_works() {
            println!("skipping keyed_worktree_calls: git is not available");
            return;
        }
        let workspace = scratch("keyed");
        init_repo(&workspace);
        let receipts_root = scratch("keyed-receipts");
        let keyed = tool().with_receipts(receipts_root.clone(), "s1");

        assert!(tool().spec().schema["properties"]
            .get("idempotencyKey")
            .is_none());
        assert!(keyed.spec().schema["properties"]
            .get("idempotencyKey")
            .is_some());

        // A bad name is rejected before a key is claimed, so the same key still
        // works for the corrected request.
        let invalid = keyed.call(call(
            &workspace,
            json!({"action":"create","name":"../bad","idempotencyKey":"k-bad"}),
        ));
        assert_eq!(invalid.code, ERR_BAD_ARGS);
        let created = keyed.call(call(
            &workspace,
            json!({"action":"create","name":"wt-key","idempotencyKey":"k-bad"}),
        ));
        assert!(!created.is_error, "create failed: {}", created.output);
        let worktree = workspace.join(".h-agent").join("worktrees").join("wt-key");
        assert!(worktree.is_dir());

        // Remove the checkout behind git's back: a replay must return the
        // recorded create without running git a second time (which would fail
        // with already_exists / a stale registration).
        let _ = std::fs::remove_dir_all(&worktree);
        let replay = keyed.call(call(
            &workspace,
            json!({"action":"create","name":"wt-key","idempotencyKey":"k-bad"}),
        ));
        assert!(!replay.is_error, "replay failed: {}", replay.output);
        assert_eq!(replay.meta.get("idempotentReplay"), Some(&json!(true)));
        assert!(!worktree.exists(), "replay must not recreate the worktree");

        let conflict = keyed.call(call(
            &workspace,
            json!({"action":"create","name":"wt-other","idempotencyKey":"k-bad"}),
        ));
        assert_eq!(conflict.code, receipt::CODE_CONFLICT);
        assert!(!workspace
            .join(".h-agent")
            .join("worktrees")
            .join("wt-other")
            .exists());

        // Invalid syntax and read-only list keys are refused without claiming.
        let invalid_key = keyed.call(call(
            &workspace,
            json!({"action":"create","name":"wt-other","idempotencyKey":"a/b"}),
        ));
        assert_eq!(invalid_key.code, ERR_BAD_ARGS);
        let list_key = keyed.call(call(
            &workspace,
            json!({"action":"list","idempotencyKey":"k-list"}),
        ));
        assert_eq!(list_key.code, ERR_BAD_ARGS);

        // No receipt store means keyed calls are refused and nothing runs.
        let no_store = tool().call(call(
            &workspace,
            json!({"action":"create","name":"wt-nostore","idempotencyKey":"k-n"}),
        ));
        assert_eq!(no_store.code, receipt::CODE_UNAVAILABLE);
        assert!(!workspace
            .join(".h-agent")
            .join("worktrees")
            .join("wt-nostore")
            .exists());

        // Claiming a key and stopping before a result leaves an ambiguous
        // receipt: the retry must not run git again.
        let probes =
            WorktreeTool::new(Limits::default()).with_receipts(receipts_root.clone(), "s2");
        let receipts = Receipts::for_session(receipts_root.clone(), "s2");
        let probe_call = call(&workspace, json!({"action":"create","name":"wt-amb"}));
        let workspace_key = probe_call.workspace.clone();
        let claim = receipts
            .begin(
                &workspace_key,
                "k-amb",
                "worktree:local:false",
                &json!({"action":"create","name":"wt-amb"}).to_string(),
            )
            .expect("claim should be fresh");
        assert!(matches!(claim, Lookup::Fresh(_)));
        drop(claim);
        let ambiguous = probes.call(call(
            &workspace,
            json!({"action":"create","name":"wt-amb","idempotencyKey":"k-amb"}),
        ));
        assert_eq!(ambiguous.code, receipt::CODE_AMBIGUOUS);
        assert!(!workspace
            .join(".h-agent")
            .join("worktrees")
            .join("wt-amb")
            .exists());

        // Replaying a keyed remove after the checkout is already gone succeeds
        // from the receipt instead of reporting "no worktree named ...".
        let removed = keyed.call(call(
            &workspace,
            json!({"action":"remove","name":"wt-key","idempotencyKey":"k-remove"}),
        ));
        assert!(!removed.is_error, "remove failed: {}", removed.output);
        let remove_replay = keyed.call(call(
            &workspace,
            json!({"action":"remove","name":"wt-key","idempotencyKey":"k-remove"}),
        ));
        assert!(
            !remove_replay.is_error,
            "remove replay: {}",
            remove_replay.output
        );
        assert_eq!(
            remove_replay.meta.get("idempotentReplay"),
            Some(&json!(true))
        );

        let _ = std::fs::remove_dir_all(&workspace);
        let _ = std::fs::remove_dir_all(&receipts_root);
    }

    #[test]
    fn keyed_remote_worktree_replays_from_receipt_without_running_ssh() {
        use crate::remote::RemoteShell;

        let shell =
            RemoteShell::new("user@example.invalid", "/srv/repo").expect("remote shell config");
        let fs = RemoteFs::new(shell);
        let workspace = Path::new("/srv/repo");
        let bare = RemoteWorktreeTool::new(Limits::default(), fs.clone());
        assert!(bare.spec().schema["properties"]
            .get("idempotencyKey")
            .is_none());

        let root = scratch("remote-receipts");
        let tool = RemoteWorktreeTool::new(Limits::default(), fs.clone())
            .with_receipts(root.clone(), "s1");
        assert!(tool.spec().schema["properties"]
            .get("idempotencyKey")
            .is_some());

        // Invalid names and missing stores are refused before any SSH call.
        let invalid = tool.call(call(
            workspace,
            json!({"action":"create","name":"../bad","idempotencyKey":"k-bad"}),
        ));
        assert_eq!(invalid.code, ERR_BAD_ARGS);
        let no_store = bare.call(call(
            workspace,
            json!({"action":"create","name":"turn-1","idempotencyKey":"k-done"}),
        ));
        assert_eq!(no_store.code, receipt::CODE_UNAVAILABLE);

        // Seed a completed receipt: the replay must come from disk without
        // contacting the unreachable SSH host.
        let workspace_key = format!("{}:{}", fs.target(), fs.workspace());
        let receipts = Receipts::for_session(root.clone(), "s1");
        let command = json!({"action":"create","name":"turn-1"}).to_string();
        let claim = receipts
            .begin(&workspace_key, "k-done", "worktree:remote:false", &command)
            .expect("claim");
        let Lookup::Fresh(claim) = claim else {
            panic!("seeded key should be fresh");
        };
        let seeded = Result::ok("remote create output")
            .with_meta("path", json!("/srv/repo/.h-agent/worktrees/turn-1"))
            .with_meta("remote", json!(true))
            .with_meta("name", json!("turn-1"));
        claim.finish(&seeded).expect("finish seeded receipt");

        let replay = tool.call(call(
            workspace,
            json!({"action":"create","name":"turn-1","idempotencyKey":"k-done"}),
        ));
        assert!(!replay.is_error, "replay failed: {}", replay.output);
        assert_eq!(replay.output, "remote create output");
        assert_eq!(replay.meta.get("idempotentReplay"), Some(&json!(true)));
        assert_eq!(
            replay.meta.get("path"),
            Some(&json!("/srv/repo/.h-agent/worktrees/turn-1"))
        );

        let conflict = tool.call(call(
            workspace,
            json!({"action":"remove","name":"turn-1","idempotencyKey":"k-done"}),
        ));
        assert_eq!(conflict.code, receipt::CODE_CONFLICT);

        let list_key = tool.call(call(
            workspace,
            json!({"action":"list","idempotencyKey":"k-list"}),
        ));
        assert_eq!(list_key.code, ERR_BAD_ARGS);

        let stale = receipts
            .begin(&workspace_key, "k-amb", "worktree:remote:false", &command)
            .expect("claim");
        assert!(matches!(stale, Lookup::Fresh(_)));
        drop(stale);
        let ambiguous = tool.call(call(
            workspace,
            json!({"action":"create","name":"turn-1","idempotencyKey":"k-amb"}),
        ));
        assert_eq!(ambiguous.code, receipt::CODE_AMBIGUOUS);

        let _ = std::fs::remove_dir_all(&root);
    }
}
