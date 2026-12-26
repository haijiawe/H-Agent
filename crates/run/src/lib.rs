//! Durable run records shared by background execution.
//!
//! A run record is the host's handle for one background execution: it names
//! the work, records who owns it, and tells a later reader whether it finished,
//! failed, was cancelled, or was left behind by a process that went away. The
//! board (for workflows) or the process table remains the source of truth for
//! progress; this file only answers "what happened to the run as a whole".
//!
//! Records live at `<root>/<runId>/run.json`, written atomically so a crash
//! leaves either the old record or the new one. Workflow jobs and process jobs
//! share this layout; frozen per-feature manifests remain readable views.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

use h_agent_core::{Error, ErrorKind, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub(crate) use h_agent_core::now_millis;

/// The longest name accepted for a run, worker or task id.
pub const MAX_NAME_LEN: usize = 64;

/// Is `name` usable as a run id or file-backed name?
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_LEN
        && !name.starts_with('.')
        && !name.ends_with('.')
        && !is_windows_device_name(name)
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
}

fn is_windows_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;

    let temp = path.with_extension("tmp");
    {
        let mut handle = std::fs::File::create(&temp)?;
        handle.write_all(bytes)?;
        handle.flush()?;
    }
    if let Err(error) = std::fs::rename(&temp, path) {
        let _ = std::fs::remove_file(&temp);
        return Err(error.into());
    }
    Ok(())
}

/// File name of one durable run record under its run directory.
pub const RUN_FILE: &str = "run.json";

/// Default lease length used by heartbeating background runs.
pub const DEFAULT_LEASE_MS: i64 = 5_000;

fn is_false(value: &bool) -> bool {
    !*value
}

/// Lifecycle of a background run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunStatus {
    Running,
    Completed,
    Incomplete,
    Failed,
    Cancelled,
    /// The record said `running`, but the process that owned it is gone.
    Orphaned,
}

impl RunStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            RunStatus::Running => "running",
            RunStatus::Completed => "completed",
            RunStatus::Incomplete => "incomplete",
            RunStatus::Failed => "failed",
            RunStatus::Cancelled => "cancelled",
            RunStatus::Orphaned => "orphaned",
        }
    }

    pub fn is_terminal(self) -> bool {
        !matches!(self, RunStatus::Running)
    }
}

/// One durable background run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunRecord {
    pub id: String,
    /// What executes the run: `workflow`, later `process`, `goal`, `schedule`.
    pub kind: String,
    pub name: String,
    pub status: RunStatus,
    pub started_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<i64>,
    /// PID that created the run, so a reader can tell a live owner from a
    /// record left behind by a dead process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Wall-clock ms after which a live owner that stopped heartbeating is
    /// treated as gone. Absent on records written by older builds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_until: Option<i64>,
    /// Set by [`RunStore::request_cancel`]; the owning process observes it on
    /// its next heartbeat and flips its local cancellation token.
    #[serde(default, skip_serializing_if = "is_false")]
    pub cancel_requested: bool,
    /// Kind-specific result. A workflow stores its `WorkflowReport` here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
}

impl RunRecord {
    pub fn new(id: impl Into<String>, kind: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            kind: kind.into(),
            name: name.into(),
            status: RunStatus::Running,
            started_at: crate::now_millis(),
            finished_at: None,
            owner_pid: Some(std::process::id()),
            error: None,
            lease_until: None,
            cancel_requested: false,
            result: None,
        }
    }

    /// Settle the record. `Cancelled` and `Orphaned` are terminal too; the
    /// caller supplies the reason in `error` when one is useful.
    pub fn settle(&mut self, status: RunStatus, result: Option<Value>, error: Option<String>) {
        self.status = status;
        self.finished_at = Some(crate::now_millis());
        self.lease_until = None;
        self.result = result;
        self.error = error;
    }

    pub fn is_orphan_candidate(&self) -> bool {
        self.status == RunStatus::Running
    }

    /// Extend the ownership lease from now.
    pub fn renew_lease(&mut self, lease_ms: i64) {
        self.lease_until = Some(crate::now_millis().saturating_add(lease_ms.max(1)));
    }

    /// True when a running record carried a lease and that lease is past.
    pub fn lease_expired(&self, now_ms: i64) -> bool {
        self.status == RunStatus::Running && self.lease_until.is_some_and(|until| now_ms > until)
    }

    /// [`RunRecord::lease_expired`] against the current wall clock.
    pub fn lease_expired_now(&self) -> bool {
        self.lease_expired(crate::now_millis())
    }
}

/// Atomic store for run records under a root directory.
#[derive(Debug, Clone)]
pub struct RunStore {
    root: PathBuf,
}

impl RunStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Validate the run id and return its directory.
    pub fn run_dir(&self, id: &str) -> Result<PathBuf> {
        if !valid_name(id) {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!(
                    "run id {id:?} is not usable (1..={} chars of [A-Za-z0-9._-], not a Windows device name)",
                    crate::MAX_NAME_LEN
                ),
            ));
        }
        Ok(self.root.join(id))
    }

    pub fn record_path(&self, id: &str) -> Result<PathBuf> {
        Ok(self.run_dir(id)?.join(RUN_FILE))
    }

    /// Lock one run's mutation gate. The file handle is released when dropped
    /// (including on process exit), so a crashed owner never leaves a stale lock.
    fn lock_run(&self, id: &str) -> Result<std::fs::File> {
        use std::fs::OpenOptions;
        let dir = self.run_dir(id)?;
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("run.lock");
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|error| {
                Error::new(
                    ErrorKind::Io,
                    format!("run: cannot open lock {}: {error}", path.display()),
                )
            })?;
        let started = std::time::Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(std::fs::TryLockError::WouldBlock) => {
                    if started.elapsed() > std::time::Duration::from_secs(10) {
                        return Err(Error::new(
                            ErrorKind::Io,
                            format!("run: timed out waiting for lock {}", path.display()),
                        ));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                Err(std::fs::TryLockError::Error(error)) => {
                    return Err(Error::new(
                        ErrorKind::Io,
                        format!("run: cannot lock {}: {error}", path.display()),
                    ))
                }
            }
        }
    }

    fn write_record(&self, record: &RunRecord) -> Result<()> {
        let path = self.record_path(&record.id)?;
        let bytes = serde_json::to_vec_pretty(record)?;
        write_atomic(&path, &bytes)
    }

    pub fn save(&self, record: &RunRecord) -> Result<()> {
        let _lock = self.lock_run(&record.id)?;
        self.write_record(record)
    }

    /// Compare-and-save under the run lock. `guard` sees the record currently
    /// on disk and the incoming record; returning `true` keeps the existing
    /// record and reports `Ok(false)` without writing. Returns `Ok(true)` when
    /// the incoming record was written (or was identical to what was on disk).
    pub fn save_with_guard<F>(&self, record: &RunRecord, guard: F) -> Result<bool>
    where
        F: FnOnce(&RunRecord, &RunRecord) -> bool,
    {
        let _lock = self.lock_run(&record.id)?;
        if let Some(existing) = self.load_unlocked(&record.id)? {
            if existing == *record {
                return Ok(false);
            }
            if guard(&existing, record) {
                return Ok(false);
            }
        }
        self.write_record(record)?;
        Ok(true)
    }

    /// Load one record. `Ok(None)` means there is no record with that id.
    ///
    /// Writers replace `run.json` with temp + rename. On Windows a reader can
    /// briefly observe the file as missing or unreadable while the replacement
    /// is in flight or the directory is busy with another process, so retry
    /// before believing the record is gone. A short retry window was not enough
    /// when the machine was under heavy parallel test or build load; a loaded
    /// reader waits up to ~200 ms before reporting `Ok(None)`.
    pub fn load(&self, id: &str) -> Result<Option<RunRecord>> {
        let mut last = Ok(None);
        for attempt in 0..40 {
            match self.load_unlocked(id) {
                Ok(Some(record)) => return Ok(Some(record)),
                other => last = other,
            }
            if attempt < 39 {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        last
    }

    fn load_unlocked(&self, id: &str) -> Result<Option<RunRecord>> {
        let path = self.record_path(id)?;
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let record: RunRecord = serde_json::from_slice(&bytes).map_err(|error| {
            Error::new(
                ErrorKind::Json,
                format!("parse run record {}: {error}", path.display()),
            )
        })?;
        Ok(Some(record))
    }

    /// Renew a running record's lease. A settled or missing record is left alone.
    pub fn heartbeat(&self, id: &str, lease_ms: i64) -> Result<Option<RunRecord>> {
        let path = self.record_path(id)?;
        if !path.exists() {
            return Ok(None);
        }
        let _lock = self.lock_run(id)?;
        let Some(mut record) = self.load_unlocked(id)? else {
            return Ok(None);
        };
        if record.is_orphan_candidate() {
            record.renew_lease(lease_ms);
            self.write_record(&record)?;
        }
        Ok(Some(record))
    }

    /// Ask a running job to stop durably. The owner observes the flag on its next
    /// heartbeat; a settled or missing record is left untouched.
    pub fn request_cancel(&self, id: &str) -> Result<Option<RunRecord>> {
        let path = self.record_path(id)?;
        if !path.exists() {
            return Ok(None);
        }
        let _lock = self.lock_run(id)?;
        let Some(mut record) = self.load_unlocked(id)? else {
            return Ok(None);
        };
        if record.is_orphan_candidate() && !record.cancel_requested {
            record.cancel_requested = true;
            self.write_record(&record)?;
        }
        Ok(Some(record))
    }

    /// Turn a stale `running` record into an explicit orphan. Returns the
    /// updated record, or `None` when there is no record with that id.
    pub fn orphan(&self, id: &str, message: &str) -> Result<Option<RunRecord>> {
        let path = self.record_path(id)?;
        if !path.exists() {
            return Ok(None);
        }
        let _lock = self.lock_run(id)?;
        let Some(mut record) = self.load_unlocked(id)? else {
            return Ok(None);
        };
        if record.is_orphan_candidate() {
            record.settle(RunStatus::Orphaned, None, Some(message.to_string()));
            self.write_record(&record)?;
        }
        Ok(Some(record))
    }

    /// Mark one record orphaned if its owner is gone or its lease expired,
    /// re-checking under the run lock so a live owner settling concurrently
    /// is not overwritten. `active_here` names runs this process is currently
    /// driving; those are never called orphaned even if their lease is stale.
    pub fn orphan_stale<F, A>(
        &self,
        id: &str,
        process_alive: F,
        active_here: A,
        message: &str,
    ) -> Result<Option<RunRecord>>
    where
        F: Fn(u32) -> bool,
        A: Fn(&str) -> bool,
    {
        Ok(self
            .orphan_stale_inner(id, &process_alive, &active_here, message)?
            .map(|(record, _)| record))
    }

    fn orphan_stale_inner(
        &self,
        id: &str,
        process_alive: &dyn Fn(u32) -> bool,
        active_here: &dyn Fn(&str) -> bool,
        message: &str,
    ) -> Result<Option<(RunRecord, bool)>> {
        let path = self.record_path(id)?;
        if !path.exists() {
            return Ok(None);
        }
        let _lock = self.lock_run(id)?;
        let Some(mut record) = self.load_unlocked(id)? else {
            return Ok(None);
        };
        if !record.is_orphan_candidate() || active_here(id) {
            return Ok(Some((record, false)));
        }
        let live_elsewhere = record
            .owner_pid
            .is_some_and(|pid| pid != std::process::id() && process_alive(pid));
        if live_elsewhere && !record.lease_expired_now() {
            return Ok(Some((record, false)));
        }
        record.settle(RunStatus::Orphaned, None, Some(message.to_string()));
        self.write_record(&record)?;
        Ok(Some((record, true)))
    }

    /// Shared orphan settlement for every running record under the root.
    /// Returns only the records this call actually settled, so a caller can
    /// report what changed without pretending it swept live runs.
    pub fn reconcile_orphans<F, A>(
        &self,
        process_alive: F,
        active_here: A,
        message: &str,
    ) -> Result<Vec<RunRecord>>
    where
        F: Fn(u32) -> bool,
        A: Fn(&str) -> bool,
    {
        let entries = match std::fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut ids: Vec<String> = Vec::new();
        for entry in entries {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if entry.path().join(RUN_FILE).is_file() {
                ids.push(name);
            }
        }
        ids.sort();
        let mut settled = Vec::new();
        for id in ids {
            if let Some((record, changed)) =
                self.orphan_stale_inner(&id, &process_alive, &active_here, message)?
            {
                if changed {
                    settled.push(record);
                }
            }
        }
        Ok(settled)
    }

    /// Remove terminal records whose `finished_at` is at or before the cutoff.
    /// The record file is removed under the run lock; the lock file and the
    /// run directory are removed after the lock is released, ignoring failures
    /// when another reader has just created them. Running or undated records
    /// are kept. Returns the ids whose record file was removed.
    pub fn prune_terminal(&self, finished_at_or_before: i64) -> Result<Vec<String>> {
        let entries = match std::fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut ids: Vec<String> = Vec::new();
        for entry in entries {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if entry.path().join(RUN_FILE).is_file() {
                ids.push(name);
            }
        }
        ids.sort();
        let mut removed = Vec::new();
        for id in ids {
            let record_path = self.record_path(&id)?;
            let keep = {
                let _lock = self.lock_run(&id)?;
                let Some(record) = self.load_unlocked(&id)? else {
                    continue;
                };
                if !record.status.is_terminal()
                    || record
                        .finished_at
                        .is_none_or(|at| at > finished_at_or_before)
                {
                    true
                } else {
                    match std::fs::remove_file(&record_path) {
                        Ok(()) => false,
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                        Err(error) => return Err(error.into()),
                    }
                }
            };
            if keep {
                continue;
            }
            if let Ok(dir) = self.run_dir(&id) {
                let _ = std::fs::remove_file(dir.join("run.lock"));
                let _ = std::fs::remove_dir(&dir);
            }
            removed.push(id);
        }
        Ok(removed)
    }

    /// Convenience wrapper: prune terminal records finished at least `age_ms`
    /// before the current clock.
    pub fn prune_terminal_older_than(&self, now_ms: i64, age_ms: i64) -> Result<Vec<String>> {
        self.prune_terminal(now_ms.saturating_sub(age_ms.max(0)))
    }

    /// Remove one named record only when it is already terminal. Used by
    /// owners that clean up a specific job manifest: running or undated
    /// records are kept and reported as `false`, never deleted.
    pub fn remove_terminal(&self, id: &str) -> Result<bool> {
        let record_path = self.record_path(id)?;
        let removed = {
            let _lock = self.lock_run(id)?;
            let Some(record) = self.load_unlocked(id)? else {
                return Ok(false);
            };
            if !record.status.is_terminal() {
                return Ok(false);
            }
            match std::fs::remove_file(&record_path) {
                Ok(()) => true,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
                Err(error) => return Err(error.into()),
            }
        };
        if removed {
            if let Ok(dir) = self.run_dir(id) {
                let _ = std::fs::remove_file(dir.join("run.lock"));
                let _ = std::fs::remove_dir(&dir);
            }
        }
        Ok(removed)
    }

    /// Every readable record under the root, sorted by id. A corrupt record is
    /// an error rather than silently skipped: a list that hides a file is a
    /// confident answer about the wrong directory.
    pub fn list(&self) -> Result<Vec<RunRecord>> {
        let entries = match std::fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut ids: Vec<String> = Vec::new();
        for entry in entries {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            // Do not pre-check `run.json` with `is_file`: a concurrent
            // temp+rename can hide it for a moment. `load` retries instead.
            ids.push(name);
        }
        ids.sort();
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(record) = self.load(&id)? {
                out.push(record);
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn scratch(name: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!(
            "agent-team-run-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("scratch dir");
        base
    }

    #[test]
    fn save_load_and_list_round_trip() {
        let root = scratch("roundtrip");
        let store = RunStore::new(&root);
        let mut record = RunRecord::new("run-1", "workflow", "review");
        record.renew_lease(DEFAULT_LEASE_MS);
        store.save(&record).expect("save running");
        let loaded = store.load("run-1").expect("load").expect("present");
        assert_eq!(loaded.status, RunStatus::Running);
        assert_eq!(loaded.kind, "workflow");
        assert!(loaded.lease_until.is_some());
        assert!(!loaded.lease_expired_now());
        assert!(!loaded.lease_expired(loaded.lease_until.unwrap_or(0)));
        assert!(loaded.lease_expired(loaded.lease_until.unwrap_or(0) + 1));
        let renewed = store
            .heartbeat("run-1", DEFAULT_LEASE_MS)
            .expect("heartbeat")
            .expect("present");
        assert!(renewed.lease_until >= loaded.lease_until);
        assert!(store
            .heartbeat("missing", DEFAULT_LEASE_MS)
            .expect("missing")
            .is_none());
        let requested = store
            .request_cancel("run-1")
            .expect("request cancel")
            .expect("present");
        assert!(requested.cancel_requested);
        let reloaded = store.load("run-1").expect("load").expect("present");
        assert!(reloaded.cancel_requested);

        record.settle(RunStatus::Completed, Some(json!({"steps": 2})), None);
        store.save(&record).expect("save done");
        let loaded = store.load("run-1").expect("load").expect("present");
        assert_eq!(loaded.status, RunStatus::Completed);
        assert_eq!(loaded.result, Some(json!({"steps": 2})));
        assert!(loaded.finished_at.is_some());
        assert_eq!(store.list().expect("list").len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_running_record_can_be_marked_orphaned_once() {
        let root = scratch("orphan");
        let store = RunStore::new(&root);
        let record = RunRecord::new("run-2", "workflow", "review");
        store.save(&record).expect("save");
        let orphaned = store
            .orphan("run-2", "owner process exited")
            .expect("orphan")
            .expect("present");
        assert_eq!(orphaned.status, RunStatus::Orphaned);
        assert_eq!(orphaned.error.as_deref(), Some("owner process exited"));
        // A second read does not rewrite the settled record.
        let again = store.load("run-2").expect("load").expect("present");
        assert_eq!(again, orphaned);
        assert!(store.load("run-missing").expect("missing").is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn orphan_reconciliation_respects_live_owners_active_runs_and_leases() {
        let root = scratch("reconcile");
        let store = RunStore::new(&root);
        let mut dead = RunRecord::new("dead-owner", "workflow", "dead");
        dead.owner_pid = Some(424242);
        store.save(&dead).expect("save dead");
        let mut live = RunRecord::new("live-owner", "workflow", "live");
        live.owner_pid = Some(424243);
        store.save(&live).expect("save live");
        let mut active = RunRecord::new("active-here", "workflow", "active");
        active.owner_pid = Some(424242);
        store.save(&active).expect("save active");
        let mut expired = RunRecord::new("expired-live", "workflow", "expired");
        expired.owner_pid = Some(424243);
        expired.lease_until = Some(1);
        store.save(&expired).expect("save expired");

        let settled = store
            .reconcile_orphans(
                |pid| pid == 424243,
                |id| id == "active-here",
                "owner process is gone",
            )
            .expect("reconcile");
        let ids: Vec<&str> = settled.iter().map(|record| record.id.as_str()).collect();
        assert_eq!(ids, vec!["dead-owner", "expired-live"]);
        assert!(settled
            .iter()
            .all(|record| record.status == RunStatus::Orphaned));
        assert_eq!(
            store.load("live-owner").unwrap().unwrap().status,
            RunStatus::Running
        );
        assert_eq!(
            store.load("active-here").unwrap().unwrap().status,
            RunStatus::Running
        );
        // A second sweep changes nothing.
        assert!(store
            .reconcile_orphans(|pid| pid == 424243, |id| id == "active-here", "again")
            .unwrap()
            .is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn terminal_pruning_keeps_running_and_recent_records() {
        let root = scratch("prune");
        let store = RunStore::new(&root);
        let mut old_done = RunRecord::new("old-done", "workflow", "old");
        old_done.settle(RunStatus::Completed, None, None);
        old_done.finished_at = Some(100);
        store.save(&old_done).expect("save old");
        let mut new_done = RunRecord::new("new-done", "workflow", "new");
        new_done.settle(RunStatus::Failed, None, Some("bad".into()));
        new_done.finished_at = Some(500);
        store.save(&new_done).expect("save new");
        let mut running = RunRecord::new("still-running", "workflow", "run");
        running.started_at = 1;
        store.save(&running).expect("save running");

        let removed = store.prune_terminal(200).expect("prune");
        assert_eq!(removed, vec!["old-done"]);
        assert!(store.load("old-done").unwrap().is_none());
        assert!(!root.join("old-done").exists());
        assert_eq!(
            store.load("new-done").unwrap().unwrap().status,
            RunStatus::Failed
        );
        assert_eq!(
            store.load("still-running").unwrap().unwrap().status,
            RunStatus::Running
        );
        assert!(store
            .prune_terminal_older_than(1000, 500)
            .unwrap()
            .contains(&"new-done".to_string()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn removing_one_record_keeps_live_and_missing_ids_untouched() {
        let root = scratch("remove-terminal");
        let store = RunStore::new(&root);
        let mut done = RunRecord::new("done", "process", "done");
        done.settle(RunStatus::Cancelled, None, Some("killed".into()));
        store.save(&done).expect("save done");
        let mut live = RunRecord::new("live", "process", "live");
        live.renew_lease(60_000);
        store.save(&live).expect("save live");

        assert!(store.remove_terminal("done").expect("remove done"));
        assert!(store.load("done").unwrap().is_none());
        assert!(!root.join("done").exists());

        assert!(!store.remove_terminal("live").expect("keep live"));
        assert_eq!(
            store.load("live").unwrap().unwrap().status,
            RunStatus::Running
        );
        assert!(!store.remove_terminal("missing").expect("missing"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_guarded_save_keeps_a_live_owner_record_under_the_lock() {
        let root = scratch("guard");
        let store = RunStore::new(&root);
        let mut owner = RunRecord::new("guarded", "process", "owner");
        owner.renew_lease(60_000);
        store.save(&owner).expect("save owner");
        let mut stale_view = owner.clone();
        stale_view.status = RunStatus::Failed;
        stale_view.error = Some("recovered view".into());
        let kept = store
            .save_with_guard(&stale_view, |existing, incoming| {
                existing.status == RunStatus::Running && incoming.status != RunStatus::Running
            })
            .expect("guarded save");
        assert!(!kept);
        assert_eq!(
            store.load("guarded").unwrap().unwrap().status,
            RunStatus::Running
        );
        let written = store
            .save_with_guard(&stale_view, |_, _| false)
            .expect("forced save");
        assert!(written);
        assert_eq!(
            store.load("guarded").unwrap().unwrap().status,
            RunStatus::Failed
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_unsafe_run_id_is_refused_before_any_path_is_built() {
        let store = RunStore::new(std::env::temp_dir());
        assert!(store.record_path("../escape").is_err());
        assert!(store.record_path("").is_err());
        assert!(store.record_path("con").is_err());
    }
}
