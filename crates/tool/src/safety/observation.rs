//! Per-turn file observation state for read-before-write protection.
//!
//! When enabled, `fs_write` refuses to overwrite an existing file the model has
//! not read in this turn, and `fs_write` / `fs_edit` / `fs_apply_patch` refuse
//! to mutate a file whose bytes changed after the model last observed it. A
//! read of a missing path records an authoritative absence, so a subsequent
//! `fs_write` may create it while a concurrent creation is still caught.
//!
//! This mirrors DSH's `fs-observation-policy`: the state is intentionally
//! process-local and is not persisted. A resumed host starts with an empty map
//! and the model must observe the file again before mutating it.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::contract::CODE_NOT_FOUND;

pub const CODE_NOT_OBSERVED: &str = "fs_not_observed";
pub const CODE_VERSION_CONFLICT: &str = "fs_version_conflict";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Present([u8; 32]),
    Absent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardError {
    pub code: &'static str,
    pub message: String,
}

impl GuardError {
    fn new(code: &'static str, message: String) -> Self {
        Self { code, message }
    }
}

/// Observed state shared by the local filesystem tools of one runtime.
#[derive(Default)]
pub struct ObservedFiles {
    states: Mutex<HashMap<PathBuf, State>>,
}

impl ObservedFiles {
    pub fn new() -> Self {
        Self::default()
    }

    /// Canonicalize an existing path, or canonicalize its parent and append the
    /// file name for a path that does not exist yet. This keeps "read missing
    /// path" and "write that path after creating it" on the same key.
    fn key(path: &Path) -> PathBuf {
        if let Ok(canonical) = fs::canonicalize(path) {
            return canonical;
        }
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        match fs::canonicalize(parent) {
            Ok(canonical_parent) => canonical_parent.join(
                path.file_name()
                    .map(|name| name.to_os_string())
                    .unwrap_or_default(),
            ),
            Err(_) => path.to_path_buf(),
        }
    }

    fn current(path: &Path) -> io::Result<State> {
        match fs::read(path) {
            Ok(bytes) => Ok(State::Present(h_agent_core::sha256_bytes(&bytes))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(State::Absent),
            Err(error) => Err(error),
        }
    }

    fn set(&self, path: &Path, state: State) {
        if let Ok(mut states) = self.states.lock() {
            states.insert(Self::key(path), state);
        }
    }

    /// Record an authoritative read. Missing paths record an absence; other
    /// unreadable paths (permission denied, directory) leave state untouched.
    pub fn record_read(&self, path: &Path) -> io::Result<()> {
        let state = Self::current(path)?;
        self.set(path, state);
        Ok(())
    }

    /// Record that the tool just wrote `bytes` to `path`.
    pub fn record_written(&self, path: &Path, bytes: &[u8]) {
        self.set(path, State::Present(h_agent_core::sha256_bytes(bytes)));
    }

    /// Record that the tool just removed `path`.
    pub fn record_deleted(&self, path: &Path) {
        self.set(path, State::Absent);
    }

    /// Check before creating or overwriting a whole file.
    pub fn check_write(&self, path: &Path, display: &str) -> Result<(), GuardError> {
        let prior = self
            .states
            .lock()
            .ok()
            .and_then(|states| states.get(&Self::key(path)).copied());
        let current = match Self::current(path) {
            Ok(state) => state,
            Err(error) => {
                return Err(GuardError::new(
                    CODE_NOT_OBSERVED,
                    format!(
                        "fs_write: cannot verify {display:?} before writing: {error}; nothing was written"
                    ),
                ))
            }
        };
        match (prior, current) {
            // Brand-new paths may be created without a prior read. The provider
            // rechecks the absence here, which is the same guard DSH's
            // `createIfAbsent` intent supplies.
            (None, State::Absent) => Ok(()),
            (None, State::Present(_)) => Err(GuardError::new(
                CODE_NOT_OBSERVED,
                format!(
                    "fs_write: {display:?} already exists and has not been read in this turn; read it with fs_read before overwriting, or choose a new path. Nothing was written."
                ),
            )),
            (Some(State::Absent), State::Absent) => Ok(()),
            (Some(State::Absent), State::Present(_)) => Err(GuardError::new(
                CODE_VERSION_CONFLICT,
                format!(
                    "fs_write: {display:?} did not exist when it was read, but now exists (created concurrently); re-read it with fs_read and retry. Nothing was written."
                ),
            )),
            (Some(State::Present(_)), State::Absent) => Err(GuardError::new(
                CODE_VERSION_CONFLICT,
                format!(
                    "fs_write: {display:?} was removed since it was read; re-read it with fs_read and retry. Nothing was written."
                ),
            )),
            (Some(State::Present(expected)), State::Present(actual)) if expected == actual => Ok(()),
            (Some(State::Present(_)), State::Present(_)) => Err(GuardError::new(
                CODE_VERSION_CONFLICT,
                format!(
                    "fs_write: {display:?} changed on disk since it was read; re-read it with fs_read and retry. Nothing was written."
                ),
            )),
        }
    }

    /// Check before editing, patching, or deleting an existing file.
    pub fn check_present(&self, path: &Path, display: &str, tool: &str) -> Result<(), GuardError> {
        let prior = self
            .states
            .lock()
            .ok()
            .and_then(|states| states.get(&Self::key(path)).copied());
        let Some(prior) = prior else {
            return Err(GuardError::new(
                CODE_NOT_OBSERVED,
                format!(
                    "{tool}: {display:?} has not been read in this turn; read it with fs_read before changing it. Nothing was written."
                ),
            ));
        };
        let current = match Self::current(path) {
            Ok(state) => state,
            Err(error) => {
                return Err(GuardError::new(
                    CODE_VERSION_CONFLICT,
                    format!(
                        "{tool}: cannot verify {display:?} before writing: {error}; nothing was written"
                    ),
                ))
            }
        };
        match (prior, current) {
            (State::Absent, _) => Err(GuardError::new(
                CODE_NOT_FOUND,
                format!("{tool}: {display:?} was not found when it was read; nothing was written"),
            )),
            (State::Present(_), State::Absent) => Err(GuardError::new(
                CODE_VERSION_CONFLICT,
                format!(
                    "{tool}: {display:?} was removed since it was read; re-read it with fs_read and retry. Nothing was written."
                ),
            )),
            (State::Present(expected), State::Present(actual)) if expected == actual => Ok(()),
            (State::Present(_), State::Present(_)) => Err(GuardError::new(
                CODE_VERSION_CONFLICT,
                format!(
                    "{tool}: {display:?} changed on disk since it was read; re-read it with fs_read and retry. Nothing was written."
                ),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(tag: &str, content: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("h-agent-observation-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("file.txt");
        fs::write(&path, content).expect("seed file");
        path
    }

    #[test]
    fn existing_file_requires_a_prior_read() {
        let path = temp_file("unread", "old");
        let guard = ObservedFiles::new();
        let error = guard.check_write(&path, "file.txt").unwrap_err();
        assert_eq!(error.code, CODE_NOT_OBSERVED);

        guard.record_read(&path).unwrap();
        guard.check_write(&path, "file.txt").unwrap();
    }

    #[test]
    fn missing_path_can_be_created_without_a_prior_read() {
        let dir =
            std::env::temp_dir().join(format!("h-agent-observation-{}-new", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("new.txt");
        let guard = ObservedFiles::new();
        guard.check_write(&path, "new.txt").unwrap();
    }

    #[test]
    fn changed_bytes_are_refused_until_reread() {
        let path = temp_file("changed", "one");
        let guard = ObservedFiles::new();
        guard.record_read(&path).unwrap();
        fs::write(&path, "two").expect("external edit");
        let error = guard.check_write(&path, "file.txt").unwrap_err();
        assert_eq!(error.code, CODE_VERSION_CONFLICT);

        guard.record_read(&path).unwrap();
        guard.check_write(&path, "file.txt").unwrap();
    }

    #[test]
    fn absent_read_detects_concurrent_creation() {
        let dir =
            std::env::temp_dir().join(format!("h-agent-observation-{}-race", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("race.txt");
        let guard = ObservedFiles::new();
        guard.record_read(&path).unwrap();
        guard.check_write(&path, "race.txt").unwrap();
        fs::write(&path, "intruder").expect("concurrent create");
        let error = guard.check_write(&path, "race.txt").unwrap_err();
        assert_eq!(error.code, CODE_VERSION_CONFLICT);
    }

    #[test]
    fn edit_requires_present_observation() {
        let path = temp_file("edit", "abc");
        let guard = ObservedFiles::new();
        let error = guard
            .check_present(&path, "file.txt", "fs_edit")
            .unwrap_err();
        assert_eq!(error.code, CODE_NOT_OBSERVED);
        guard.record_read(&path).unwrap();
        guard.check_present(&path, "file.txt", "fs_edit").unwrap();
    }
}
