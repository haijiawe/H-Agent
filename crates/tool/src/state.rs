//! The one name a workspace uses for the agent's own state.
//!
//! A workspace keeps jobs, PTY logs, screenshots, checkpoints, worktrees, spill
//! files and the presented manifest under a single directory. Operators read
//! those paths in tool output, and `git status` noise from them is filtered by
//! the same string (see `worktree`), so a rename has to move every use at once.
//! That is only possible if the uses read one constant — this one.
//!
//! Not the same thing as `config::home_dir()`, which is the *product's* state
//! root under `$HOME`. That one is resolved by an environment variable and can
//! point anywhere; this one is always relative to a workspace.

use std::path::{Path, PathBuf};

/// The directory name, relative to a workspace root.
pub const DIR: &str = ".agent-evolution";

/// `<workspace>/.agent-evolution`: the root of a workspace's agent state.
pub fn dir(workspace: &Path) -> PathBuf {
    workspace.join(DIR)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::DIR;

    /// Multi-segment constants cannot be built from [`DIR`] at compile time
    /// without `concat!` (which rejects a non-literal), so they are pinned here
    /// instead: renaming [`DIR`] without moving them fails this test rather than
    /// splitting a workspace's state across two directories.
    #[test]
    fn every_multi_segment_state_path_starts_with_the_one_name() {
        let paths = [
            crate::builtin::checkpoint::CHECKPOINT_DIR,
            crate::builtin::environment::ENVIRONMENT_PATH,
            crate::executor::SPILL_DIR,
        ];
        for path in paths {
            assert!(
                path == DIR || path.starts_with(&format!("{DIR}/")),
                "{path:?} is not under {DIR:?}"
            );
        }
        assert_eq!(
            crate::builtin::worktree::WORKTREE_DIR[0],
            DIR,
            "the worktree directory moved"
        );
    }

    #[test]
    fn the_workspace_directory_hangs_off_the_root_it_is_given() {
        assert_eq!(
            super::dir(Path::new("/w")),
            PathBuf::from("/w").join(DIR),
            "dir() must stay a plain join"
        );
    }
}
