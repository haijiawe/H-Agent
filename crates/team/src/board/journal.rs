//! Per-Lead transaction order, appended beside the board.
//!
//! A team root holds one shared board (compare-and-set, see [`crate::board`])
//! and, per Lead, one append-only journal. They answer two different questions,
//! and neither replaces the other:
//!
//! * the board's CAS decides **who wins** when two writers touch the same task
//!   at once — a stale `expected_revision` is refused (`conflict`), so a lost
//!   update cannot overwrite a won one;
//! * the journal records **the order in which one Lead's operations happened**.
//!   Two operations by the same Lead can both be valid and still have an order
//!   that matters; the CAS has nothing to say about that order, because the
//!   second write does not conflict with the first.
//!
//! Confusing the two is the failure this module exists to prevent. Swapping the
//! journal for the board's CAS would let a Lead's later operation be reordered
//! ahead of an earlier one — both "succeed", and the record of what happened is
//! wrong. Swapping CAS for the journal would let two workers overwrite each
//! other's task claim as long as the entries are merely numbered in order.
//! **CAS prevents concurrent writes; the journal fixes order. They do not
//! substitute for each other.**
//!
//! # Layout
//!
//! `<root>/journal/<lead>.jsonl`, one JSON [`Entry`] per line, append-only, one
//! file per Lead. A journal is a team file, not a session log: no session event
//! is written here, and `agent-session` never opens it.
//!
//! # Ordering guarantee
//!
//! Every operation of a single Lead passes through the process-local per-Lead
//! lock, an OS file lock on `<root>/journal/<lead>.lock`, and an exclusive
//! lease file `<root>/journal/<lead>.lease` created with atomic create-if-absent.
//! The OS lock fast-paths same-host processes and releases on exit; the lease
//! also orders hosts sharing a filesystem whose create-new operation is atomic
//! (`O_CREAT|O_EXCL` / `FILE_CREATE`). `seq` is strictly increasing and reflects
//! call order across threads, processes, and cooperating hosts. A reopen
//! continues from the highest `seq` already on disk, and a reader holds the same
//! lock so it never observes another writer's half-written append. Lock and lease
//! files are siblings of the journal and are never listed as a Lead.
//!
//! A crashed host can leave a `.lease` file behind. The next writer waits up to
//! [`JOURNAL_LOCK_WAIT`] and then fails closed with the lock path and recorded
//! owner metadata instead of stealing the lease or corrupting sequence order.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use agent_core::{Error, ErrorKind, Result};
use serde::{Deserialize, Serialize};

use crate::{now_millis, valid_name};

/// Directory under the team root holding every Lead's journal.
pub const JOURNAL_DIR: &str = "journal";

/// How long one writer or reader waits for a Lead's cross-process lock.
const JOURNAL_LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

static LEASE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// One recorded operation by one Lead.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Entry {
    /// The Lead this operation belongs to; equals the journal's file stem.
    pub lead: String,
    /// Strictly increasing per Lead, starting at 1.
    pub seq: u64,
    /// A short verb such as `"claim"`, `"complete"` or `"reassign"`.
    pub op: String,
    /// Free-form context for a human. Empty when the operation needs none.
    #[serde(default)]
    pub detail: String,
    /// Epoch milliseconds, or `0` when the clock could not be read.
    pub ts: i64,
}

/// What one read of a journal returned.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JournalRead {
    pub entries: Vec<Entry>,
    /// Complete lines that were not valid entries, and were therefore not
    /// returned. Counted, not thrown: a corrupt line is a fact about the file.
    pub skipped: usize,
    /// A final line without its newline: a torn write, skipped by design and
    /// re-read once the writer commits it.
    pub torn_tail: bool,
}

type LeadLocks = Arc<Mutex<BTreeMap<String, Arc<Mutex<()>>>>>;

/// The journal directory for one team root.
///
/// Cloning is cheap and shares the same per-Lead locks, so a dispatcher can hand
/// a clone to each Lead's thread without coordinating writes.
#[derive(Debug, Clone)]
pub struct Journal {
    root: PathBuf,
    locks: LeadLocks,
}

impl Journal {
    /// Open (or create) `<root>/journal`.
    pub fn open(root: impl AsRef<Path>) -> Result<Journal> {
        let root = root.as_ref().to_path_buf();
        let dir = root.join(JOURNAL_DIR);
        std::fs::create_dir_all(&dir).map_err(|error| {
            Error::new(
                ErrorKind::Io,
                format!("team: cannot create journal dir {}: {error}", dir.display()),
            )
        })?;
        Ok(Journal {
            root,
            locks: Arc::new(Mutex::new(BTreeMap::new())),
        })
    }

    /// The team root this journal lives in.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The leads that have journalled anything, sorted.
    ///
    /// The journal has no index file on purpose (one file per lead means one
    /// lock per lead), so the directory listing is the index. A missing
    /// directory is an empty journal, not an error: a board written by a run
    /// that never journalled is still a board.
    pub fn leads(&self) -> Result<Vec<String>> {
        let dir = self.root.join(JOURNAL_DIR);
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(Error::new(
                    ErrorKind::Io,
                    format!("team: cannot read journal dir {}: {error}", dir.display()),
                ))
            }
        };
        let mut leads = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                leads.push(stem.to_string());
            }
        }
        leads.sort();
        Ok(leads)
    }

    /// `<root>/journal/<lead>.jsonl`.
    pub fn path(&self, lead: &str) -> PathBuf {
        self.root.join(JOURNAL_DIR).join(format!("{lead}.jsonl"))
    }

    /// Record one operation for `lead` as its own transaction.
    ///
    /// Equivalent to a one-entry [`Journal::transact`]; use `transact` when
    /// several entries must land together or not at all.
    pub fn record(&self, lead: &str, op: &str, detail: &str) -> Result<Entry> {
        self.transact(lead, |txn| txn.record(op, detail))
    }

    /// Run `body` as one transaction for `lead`, holding that Lead's lock.
    ///
    /// The per-Lead lock is what serialises this Lead's operations, so `seq` is
    /// assigned and written in call order. Entries staged through
    /// [`LeadTxn::record`] are buffered and written in a single append only if
    /// `body` returns `Ok`; if `body` returns `Err`, nothing is written, so a
    /// failed operation never leaves journal entries claiming it happened.
    ///
    /// `body` must not call back into this journal for the same `lead`: the lock
    /// is held for its whole duration and the lock is not reentrant.
    pub fn transact<T, F>(&self, lead: &str, body: F) -> Result<T>
    where
        F: FnOnce(&mut LeadTxn<'_>) -> Result<T>,
    {
        if !valid_name(lead) {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!("team: lead name {lead:?} is not a usable worker name"),
            ));
        }
        let handle = self.lead_lock(lead);
        let _held = handle.lock().unwrap_or_else(|poison| poison.into_inner());
        let _file = self.lock_file(lead)?;
        let _lease = self.acquire_lease(lead, JOURNAL_LOCK_WAIT)?;
        let mut txn = LeadTxn {
            lead,
            next_seq: self.last_seq_unlocked(lead)? + 1,
            pending: Vec::new(),
        };
        let value = body(&mut txn)?;
        self.append(lead, &txn.pending)?;
        Ok(value)
    }

    /// Every entry recorded for `lead`, in `seq` order.
    pub fn entries(&self, lead: &str) -> Result<Vec<Entry>> {
        Ok(self.read(lead)?.entries)
    }

    /// Read `lead`'s journal, reporting skipped corrupt lines and a torn tail
    /// instead of hiding them.
    pub fn read(&self, lead: &str) -> Result<JournalRead> {
        self.with_lead_lock(lead, |board| board.read_entries(lead))
    }

    /// The highest `seq` recorded for `lead`, or `0` when the journal is empty.
    pub fn last_seq(&self, lead: &str) -> Result<u64> {
        self.with_lead_lock(lead, |board| board.last_seq_unlocked(lead))
    }

    fn with_lead_lock<T>(
        &self,
        lead: &str,
        f: impl FnOnce(&Self) -> Result<T>,
    ) -> Result<T> {
        if !valid_name(lead) {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!("team: lead name {lead:?} is not a usable worker name"),
            ));
        }
        let handle = self.lead_lock(lead);
        let _held = handle.lock().unwrap_or_else(|poison| poison.into_inner());
        let _file = self.lock_file(lead)?;
        let _lease = self.acquire_lease(lead, JOURNAL_LOCK_WAIT)?;
        f(self)
    }

    fn last_seq_unlocked(&self, lead: &str) -> Result<u64> {
        Ok(self
            .read_entries(lead)?
            .entries
            .last()
            .map_or(0, |entry| entry.seq))
    }

    /// Append every staged entry in one `write_all`.
    ///
    /// One concatenated buffer rather than a write per entry: a crash can still
    /// tear the final line, but it cannot leave a transaction half-written
    /// between two complete entries.
    fn append(&self, lead: &str, entries: &[Entry]) -> Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        let mut buffer = String::new();
        for entry in entries {
            let line = serde_json::to_string(entry).map_err(|error| {
                Error::new(
                    ErrorKind::Json,
                    format!("team: cannot encode a journal entry: {error}"),
                )
            })?;
            buffer.push_str(&line);
            buffer.push('\n');
        }
        let path = self.path(lead);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|error| {
                Error::new(
                    ErrorKind::Io,
                    format!("team: cannot open journal {}: {error}", path.display()),
                )
            })?;
        file.write_all(buffer.as_bytes())?;
        file.flush()?;
        Ok(())
    }

    /// Read entries from disk. No locking: callers hold the Lead's lock.
    fn read_entries(&self, lead: &str) -> Result<JournalRead> {
        let path = self.path(lead);
        let mut file = match std::fs::File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                // A Lead that has never recorded anything has an empty journal,
                // not an error. Nothing has to have run for that.
                return Ok(JournalRead::default());
            }
            Err(error) => {
                return Err(Error::new(
                    ErrorKind::Io,
                    format!("team: cannot open journal {}: {error}", path.display()),
                ))
            }
        };
        let mut data = Vec::new();
        file.read_to_end(&mut data)?;

        let mut out = JournalRead::default();
        let mut position = 0;
        while position < data.len() {
            let Some(relative) = data[position..].iter().position(|&byte| byte == b'\n') else {
                // No newline left: the final line was never committed. Skip it
                // and say so, rather than parse a partial entry.
                out.torn_tail = true;
                break;
            };
            let end = position + relative;
            let line = &data[position..end];
            position = end + 1;
            if line.iter().all(|byte| byte.is_ascii_whitespace()) {
                continue;
            }
            let text = match std::str::from_utf8(line) {
                Ok(text) => text,
                Err(_) => {
                    out.skipped += 1;
                    continue;
                }
            };
            match serde_json::from_str::<Entry>(text.trim()) {
                Ok(entry) => out.entries.push(entry),
                Err(_) => out.skipped += 1,
            }
        }
        Ok(out)
    }

    fn lead_lock(&self, lead: &str) -> Arc<Mutex<()>> {
        crate::keyed_lock(&self.locks, lead)
    }

    /// Cross-process lock for one Lead, a sibling of `<lead>.jsonl`. The file
    /// handle releases the OS lock on drop or process exit.
    fn lease_path(&self, lead: &str) -> PathBuf {
        self.root.join(JOURNAL_DIR).join(format!("{lead}.lease"))
    }

    /// Acquire the cross-host lease with an atomic create-if-absent. The file is
    /// never stolen: a stale lease fails closed after `wait` with its path and
    /// recorded owner, because safely breaking a lease needs consensus this
    /// crate does not have.
    fn acquire_lease(&self, lead: &str, wait: std::time::Duration) -> Result<LeaseGuard> {
        let dir = self.root.join(JOURNAL_DIR);
        std::fs::create_dir_all(&dir).map_err(|error| {
            Error::new(
                ErrorKind::Io,
                format!("team: cannot create journal dir {}: {error}", dir.display()),
            )
        })?;
        let path = self.lease_path(lead);
        let started = std::time::Instant::now();
        loop {
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    let token = lease_token();
                    let host = host_label();
                    let owner = format!(
                        "pid={} host={} token={} acquiredMs={}\n",
                        std::process::id(),
                        host,
                        token,
                        now_millis()
                    );
                    if let Err(error) = file
                        .write_all(owner.as_bytes())
                        .and_then(|()| file.flush())
                    {
                        drop(file);
                        let _ = std::fs::remove_file(&path);
                        return Err(Error::new(
                            ErrorKind::Io,
                            format!("team: cannot write journal lease {}: {error}", path.display()),
                        ));
                    }
                    return Ok(LeaseGuard {
                        path,
                        token,
                        file: Some(file),
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    if started.elapsed() >= wait {
                        let owner = std::fs::read_to_string(&path)
                            .unwrap_or_default()
                            .trim()
                            .to_string();
                        let owner = if owner.is_empty() {
                            "unknown owner (metadata empty or unreadable)".to_string()
                        } else {
                            owner
                        };
                        return Err(Error::new(
                            ErrorKind::Io,
                            format!(
                                "team: timed out waiting for journal lease {} ({owner}); if that owner is gone, remove the stale lease file",
                                path.display()
                            ),
                        ));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                Err(error) => {
                    return Err(Error::new(
                        ErrorKind::Io,
                        format!("team: cannot create journal lease {}: {error}", path.display()),
                    ))
                }
            }
        }
    }

    fn lock_file(&self, lead: &str) -> Result<JournalLock> {
        let dir = self.root.join(JOURNAL_DIR);
        std::fs::create_dir_all(&dir).map_err(|error| {
            Error::new(
                ErrorKind::Io,
                format!("team: cannot create journal dir {}: {error}", dir.display()),
            )
        })?;
        let path = dir.join(format!("{lead}.lock"));
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|error| {
                Error::new(
                    ErrorKind::Io,
                    format!("team: cannot open journal lock {}: {error}", path.display()),
                )
            })?;
        let started = std::time::Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(JournalLock { _file: file }),
                Err(std::fs::TryLockError::WouldBlock) => {
                    if started.elapsed() > JOURNAL_LOCK_WAIT {
                        return Err(Error::new(
                            ErrorKind::Io,
                            format!(
                                "team: timed out waiting for journal lock {}",
                                path.display()
                            ),
                        ));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                Err(std::fs::TryLockError::Error(error)) => {
                    return Err(Error::new(
                        ErrorKind::Io,
                        format!("team: cannot lock journal {}: {error}", path.display()),
                    ))
                }
            }
        }
    }
}

struct JournalLock {
    _file: File,
}

/// Exclusive cross-host lease represented by an existing `<lead>.lease` file.
#[derive(Debug)]
struct LeaseGuard {
    path: PathBuf,
    token: String,
    file: Option<File>,
}

impl Drop for LeaseGuard {
    fn drop(&mut self) {
        // Close our handle before unlinking so Windows removes it reliably.
        drop(self.file.take());
        let ours = std::fs::read_to_string(&self.path)
            .map(|content| content.contains(&format!("token={}", self.token)))
            .unwrap_or(false);
        if ours {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn lease_token() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    let count = LEASE_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{:x}-{:x}-{:x}", nanos, std::process::id(), count)
}

fn host_label() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "unknown-host".to_string())
}

/// The staging area handed to a [`Journal::transact`] body.
///
/// Entries recorded here get their `seq` assigned immediately, in order, but are
/// only written to disk when the transaction body returns `Ok`.
pub struct LeadTxn<'a> {
    lead: &'a str,
    next_seq: u64,
    pending: Vec<Entry>,
}

impl<'a> LeadTxn<'a> {
    /// Stage one operation and return the entry that will be written.
    ///
    /// An empty (or whitespace-only) `op` is refused: a journal line that does
    /// not say what happened is worse than no line.
    pub fn record(&mut self, op: &str, detail: &str) -> Result<Entry> {
        if op.trim().is_empty() {
            return Err(Error::new(
                ErrorKind::Invalid,
                "team: journal operation name must not be empty".to_string(),
            ));
        }
        let entry = Entry {
            lead: self.lead.to_string(),
            seq: self.next_seq,
            op: op.to_string(),
            detail: detail.to_string(),
            ts: now_millis(),
        };
        self.next_seq += 1;
        self.pending.push(entry.clone());
        Ok(entry)
    }

    /// The `seq` the next [`LeadTxn::record`] will use.
    pub fn next_seq(&self) -> u64 {
        self.next_seq
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "agent-team-journal-unit-{}-{}-{}",
            label,
            std::process::id(),
            LEASE_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch");
        dir
    }

    #[test]
    fn a_lease_is_exclusive_and_removed_on_drop() {
        let root = scratch("lease");
        let journal = Journal::open(&root).expect("journal");
        let lease = journal
            .acquire_lease("lead-a", std::time::Duration::from_millis(50))
            .expect("first lease");
        assert!(journal.lease_path("lead-a").is_file());
        let error = journal
            .acquire_lease("lead-a", std::time::Duration::from_millis(20))
            .expect_err("second lease must time out, not steal");
        assert!(
            error.message().contains("timed out waiting for journal lease"),
            "{}",
            error.message()
        );
        assert!(
            error.message().contains(&format!("pid={}", std::process::id())),
            "the timeout names the recorded owner: {}",
            error.message()
        );
        drop(lease);
        assert!(!journal.lease_path("lead-a").exists());
        let again = journal
            .acquire_lease("lead-a", std::time::Duration::from_millis(50))
            .expect("lease after release");
        drop(again);
    }

    #[test]
    fn a_stale_empty_lease_fails_closed_with_its_path() {
        let root = scratch("stale");
        let journal = Journal::open(&root).expect("journal");
        std::fs::create_dir_all(root.join(JOURNAL_DIR)).expect("dir");
        let path = journal.lease_path("lead-b");
        std::fs::write(&path, "").expect("stale lease");
        let error = journal
            .acquire_lease("lead-b", std::time::Duration::from_millis(15))
            .expect_err("stale lease is not stolen");
        assert!(error.message().contains(&path.display().to_string()));
        assert!(error.message().contains("unknown owner"));
        assert!(path.exists(), "fail closed leaves the lease for an operator");
        let _ = std::fs::remove_dir_all(&root);
    }
}
