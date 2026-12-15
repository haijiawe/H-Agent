//! Per-child git worktrees: the isolation mechanism for a child that may write.
//!
//! A shared workspace makes `max_active > 1` and team fan-out unsafe: two
//! children can overwrite the same file, and neither the transcript nor the
//! board says which edit won. This module gives one child one worktree, created
//! from a clean HEAD and left in place for review. It deliberately fails closed
//! when the parent tree is dirty: silently copying uncommitted work into a new
//! worktree would make the review diff describe something nobody committed.
//!
//! The worktree is a tool-owned directory under `<dataDir>/worktrees`, not a
//! temporary directory: deleting it after the child exits would delete the only
//! evidence of what the child changed. A caller that has reviewed it can remove
//! it with `git worktree remove`; the returned branch is the durable handle.

use std::path::{Path, PathBuf};
use std::process::Command;

use haijiawe_core::{Error, ErrorKind, Result};

/// One worktree created for a child.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    /// The repository root the worktree belongs to.
    pub repo: PathBuf,
    /// The worktree root; this is the child's workspace.
    pub path: PathBuf,
    /// The branch the child's commits land on, when it commits.
    pub branch: String,
}

impl Worktree {
    /// The child's changes as a review patch, capped by `max_bytes`.
    ///
    /// `git diff HEAD` covers tracked changes; untracked files are named
    /// separately because a diff cannot represent them without add intent. The
    /// report is data for the parent model, not a substitute for reading the
    /// worktree.
    pub fn diff(&self, max_bytes: usize) -> Result<String> {
        let mut out = String::new();
        let status = git(&self.path, &["status", "--porcelain"])?;
        if status.trim().is_empty() {
            return Ok("worktree is unchanged\n".to_string());
        }
        out.push_str("git status --porcelain:\n");
        out.push_str(&status);
        if !out.ends_with('\n') {
            out.push('\n');
        }
        let diff = git(&self.path, &["diff", "--no-ext-diff", "HEAD"])?;
        out.push_str("\ngit diff HEAD:\n");
        out.push_str(&diff);
        if out.len() > max_bytes {
            let cut = haijiawe_core::truncate_utf8(&out, max_bytes);
            let mut clipped = cut.to_string();
            clipped.push_str("\n[worktree diff truncated]\n");
            return Ok(clipped);
        }
        Ok(out)
    }

    /// Remove the worktree and its branch. Used only when setup fails before a
    /// child has produced anything; a successful child's worktree is kept.
    pub fn discard(&self) -> Result<()> {
        let _ = git(
            &self.repo,
            &["worktree", "remove", "--force", path_str(&self.path)?],
        );
        let _ = git(&self.repo, &["branch", "-D", &self.branch]);
        let _ = std::fs::remove_dir_all(&self.path);
        Ok(())
    }
}

/// Create a worktree for a child from `workspace`'s repository HEAD.
///
/// `name` is a filesystem-safe label, normally the child id or a timestamped
/// runner label. The parent tree must be clean: a dirty tree means the review
/// patch cannot be trusted, so this returns `Refused` and starts no child.
pub fn create(data_dir: &Path, workspace: &str, name: &str) -> Result<Worktree> {
    let workspace = Path::new(workspace);
    let repo_text = git(workspace, &["rev-parse", "--show-toplevel"])?;
    let repo = PathBuf::from(repo_text.trim());
    if repo.as_os_str().is_empty() {
        return Err(Error::new(
            ErrorKind::Refused,
            "worktree: git did not report a repository root",
        ));
    }
    let status = git(&repo, &["status", "--porcelain"])?;
    if !status.trim().is_empty() {
        return Err(Error::new(
            ErrorKind::Refused,
            "worktree: the parent tree is dirty; commit or stash it before isolating a writing child",
        ));
    }
    let root = data_dir.join("worktrees");
    std::fs::create_dir_all(&root).map_err(|error| {
        Error::new(
            ErrorKind::Io,
            format!("worktree: create {}: {error}", root.display()),
        )
    })?;
    let safe = safe_name(name)?;
    let path = root.join(&safe);
    if path.exists() {
        return Err(Error::new(
            ErrorKind::Conflict,
            format!("worktree: {} already exists", path.display()),
        ));
    }
    let branch = format!("h/{safe}");
    git(
        &repo,
        &["worktree", "add", "-b", &branch, path_str(&path)?, "HEAD"],
    )?;
    Ok(Worktree { repo, path, branch })
}

/// Reduce a child-supplied label to one filesystem and branch component.
///
/// Replacing separators is not enough: `.` and `..` contain no separator but
/// still escape the worktrees root when joined. Refuse them rather than invent
/// a different name, so a caller that passed a path learns it was wrong.
fn safe_name(name: &str) -> Result<String> {
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '-'
            }
        })
        .collect();
    if safe.is_empty() || safe == "." || safe == ".." {
        return Err(Error::new(
            ErrorKind::Invalid,
            format!("worktree: {name:?} is not a usable worktree name"),
        ));
    }
    Ok(safe)
}

fn git(cwd: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .map_err(|error| {
            Error::new(
                ErrorKind::Io,
                format!("worktree: run git {:?} in {}: {error}", args, cwd.display()),
            )
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(Error::new(
            ErrorKind::Refused,
            format!(
                "worktree: git {:?} failed in {}: {}",
                args,
                cwd.display(),
                stderr.trim()
            ),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn path_str(path: &Path) -> Result<&str> {
    path.to_str().ok_or_else(|| {
        Error::new(
            ErrorKind::Invalid,
            format!("worktree: path is not UTF-8: {}", path.display()),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "haijiawe-worktree-{tag}-{}-{}",
            std::process::id(),
            haijiawe_core::now_millis()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp");
        dir
    }

    fn git_ok(cwd: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(args)
            .current_dir(cwd)
            .status()
            .expect("git available");
        assert!(status.success(), "git {:?}", args);
    }

    #[test]
    fn a_dot_name_cannot_escape_the_worktrees_root() {
        assert!(safe_name("..").is_err());
        assert!(safe_name(".").is_err());
        assert!(safe_name("").is_err());
        assert_eq!(safe_name("a/b").expect("safe"), "a-b");
    }

    #[test]
    fn a_clean_repo_gets_an_isolated_worktree_and_a_review_diff() {
        let base = temp("clean");
        let repo = base.join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        git_ok(&repo, &["init"]);
        git_ok(&repo, &["config", "user.email", "test@example.invalid"]);
        git_ok(&repo, &["config", "user.name", "Test"]);
        std::fs::write(repo.join("README.md"), "hello\n").expect("write");
        git_ok(&repo, &["add", "."]);
        git_ok(&repo, &["commit", "-m", "initial"]);

        let data = base.join("data");
        let tree = create(&data, repo.to_str().expect("utf8"), "child-1").expect("worktree");
        assert!(tree.path.join("README.md").exists());
        std::fs::write(tree.path.join("README.md"), "hello\nworld\n").expect("edit");
        let diff = tree.diff(64 * 1024).expect("diff");
        assert!(diff.contains("+world"), "{diff}");
        assert!(tree
            .repo
            .join(".git")
            .join("worktrees")
            .join("child-1")
            .exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_dirty_repo_is_refused_before_a_child_starts() {
        let base = temp("dirty");
        let repo = base.join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        git_ok(&repo, &["init"]);
        git_ok(&repo, &["config", "user.email", "test@example.invalid"]);
        git_ok(&repo, &["config", "user.name", "Test"]);
        std::fs::write(repo.join("README.md"), "hello\n").expect("write");
        git_ok(&repo, &["add", "."]);
        git_ok(&repo, &["commit", "-m", "initial"]);
        std::fs::write(repo.join("README.md"), "dirty\n").expect("dirty");

        let err = create(&base.join("data"), repo.to_str().expect("utf8"), "child-2")
            .expect_err("dirty tree");
        assert!(err.message().contains("dirty"), "{}", err.message());
        let _ = std::fs::remove_dir_all(&base);
    }
}
