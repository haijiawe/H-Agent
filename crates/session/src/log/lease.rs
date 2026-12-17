//! Cross-process ownership of one session.
//!
//! A lease is who may advance a session *now*, not a fact about the
//! conversation: it is a sidecar under `<data_dir>/leases`, never an event row.
//! The log stays the truth for what happened; this file is the truth for who
//! is allowed to write the next row.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The on-disk header for a session lease.
const LEASE_MAGIC: &str = "agent-session-lease-v1";

/// An exclusive claim on one session, held for as long as its host lives.
///
/// The lock is an OS file lock, not a PID in a file. That distinction is the
/// crash story: if a host dies, the kernel drops the lock, so the next host can
/// take over immediately instead of waiting for a timeout to guess whether the
/// old process is alive. A PID file would either block a restart forever or
/// invite a second writer while the first is merely slow.
///
/// The epoch is monotonic and persisted in the same file. It is written while
/// the lock is held, so a new host can only read the previous value after the
/// old host has released it. `ensure_current` re-reads the file before a turn:
/// if somebody replaced the lease under this host, the old host refuses to
/// write rather than appending into a session that now belongs to another
/// process.
#[derive(Debug)]
pub struct SessionLease {
    path: PathBuf,
    epoch: u64,
    file: Mutex<File>,
}

impl SessionLease {
    /// Claim `session_id` under `data_dir`, or report who already owns it.
    ///
    /// The caller must keep the returned value alive for the whole time it can
    /// write the session. Dropping it releases the OS lock.
    pub fn acquire(data_dir: &Path, session_id: &str) -> h_agent_core::Result<Self> {
        if !is_safe_session_id(session_id) {
            return Err(h_agent_core::Error::new(
                h_agent_core::ErrorKind::Invalid,
                format!("lease: session id {session_id:?} is not a safe file name"),
            ));
        }
        let path = lease_path(data_dir, session_id);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                h_agent_core::Error::new(
                    h_agent_core::ErrorKind::Io,
                    format!("lease: could not create {}: {error}", parent.display()),
                )
            })?;
        }
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|error| {
                h_agent_core::Error::new(
                    h_agent_core::ErrorKind::Io,
                    format!("lease: could not open {}: {error}", path.display()),
                )
            })?;
        match file.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(h_agent_core::Error::new(
                    h_agent_core::ErrorKind::Conflict,
                    format!(
                        "lease: session {session_id} is already owned by another host; \
                         close that host or wait for it to exit"
                    ),
                ));
            }
            Err(std::fs::TryLockError::Error(error)) => {
                return Err(h_agent_core::Error::new(
                    h_agent_core::ErrorKind::Io,
                    format!("lease: could not lock {}: {error}", path.display()),
                ));
            }
        }

        let previous = read_epoch(&mut file, &path)?;
        let epoch = previous.saturating_add(1);
        file.set_len(0).map_err(|error| {
            h_agent_core::Error::new(
                h_agent_core::ErrorKind::Io,
                format!("lease: could not reset {}: {error}", path.display()),
            )
        })?;
        file.seek(SeekFrom::Start(0)).map_err(|error| {
            h_agent_core::Error::new(
                h_agent_core::ErrorKind::Io,
                format!("lease: could not seek {}: {error}", path.display()),
            )
        })?;
        let record = format!(
            "{LEASE_MAGIC}\nepoch {epoch}\nowner {}\n",
            std::process::id()
        );
        file.write_all(record.as_bytes()).map_err(|error| {
            h_agent_core::Error::new(
                h_agent_core::ErrorKind::Io,
                format!("lease: could not write {}: {error}", path.display()),
            )
        })?;
        // The lock is already held; syncing the record makes the epoch survive
        // the same crash that releases the lock. Without this a restart could
        // read a torn epoch and hand out a number that never existed.
        file.sync_all().map_err(|error| {
            h_agent_core::Error::new(
                h_agent_core::ErrorKind::Io,
                format!("lease: could not sync {}: {error}", path.display()),
            )
        })?;
        Ok(Self {
            path,
            epoch,
            file: Mutex::new(file),
        })
    }

    /// The generation this host owns. Every successful takeover increments it.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Release the OS lock while keeping this value alive.
    ///
    /// A host being replaced on a live model switch still has `Arc`s to its
    /// `EventLog` (and therefore to this lease) until every turn-scoped reader
    /// has drained. Waiting for the last `Arc` would leave the session locked
    /// against the replacement host. Unlocking here lets the replacement claim
    /// the next epoch; the stale host then fails [`Self::ensure_current`] before
    /// it can write again.
    pub fn release(&self) {
        let file = self
            .file
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let _ = file.unlock();
    }

    /// Refuse to proceed if the lease on disk no longer names this host.
    ///
    /// The OS lock already prevents another process from taking over while this
    /// value is alive. This check is the second half of the contract: it catches
    /// a lease file removed or replaced by an operator, and it makes the
    /// "old host must not write" rule testable without killing a process.
    pub fn ensure_current(&self) -> h_agent_core::Result<()> {
        let mut file = self
            .file
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        file.seek(SeekFrom::Start(0)).map_err(|error| {
            h_agent_core::Error::new(
                h_agent_core::ErrorKind::Conflict,
                format!("lease: could not seek {}: {error}", self.path.display()),
            )
        })?;
        let mut text = String::new();
        file.read_to_string(&mut text).map_err(|error| {
            h_agent_core::Error::new(
                h_agent_core::ErrorKind::Conflict,
                format!("lease: could not read {}: {error}", self.path.display()),
            )
        })?;
        let epoch = parse_epoch(&text, &self.path)?;
        if epoch != self.epoch {
            return Err(h_agent_core::Error::new(
                h_agent_core::ErrorKind::Conflict,
                format!(
                    "lease: session lease moved from epoch {} to {epoch}; \
                     this host no longer owns the session",
                    self.epoch
                ),
            ));
        }
        Ok(())
    }
}

fn is_safe_session_id(session_id: &str) -> bool {
    !session_id.is_empty()
        && session_id != "."
        && session_id != ".."
        && !session_id.contains("..")
        && !session_id.chars().any(|c| {
            c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
}

fn lease_path(data_dir: &Path, session_id: &str) -> PathBuf {
    data_dir.join("leases").join(format!("{session_id}.lease"))
}

fn read_epoch(file: &mut File, path: &Path) -> h_agent_core::Result<u64> {
    let mut text = String::new();
    file.seek(SeekFrom::Start(0)).map_err(|error| {
        h_agent_core::Error::new(
            h_agent_core::ErrorKind::Io,
            format!("lease: could not seek {}: {error}", path.display()),
        )
    })?;
    file.read_to_string(&mut text).map_err(|error| {
        h_agent_core::Error::new(
            h_agent_core::ErrorKind::Io,
            format!("lease: could not read {}: {error}", path.display()),
        )
    })?;
    if text.trim().is_empty() {
        return Ok(0);
    }
    parse_epoch(&text, path)
}

fn parse_epoch(text: &str, path: &Path) -> h_agent_core::Result<u64> {
    let mut lines = text.lines();
    if lines.next() != Some(LEASE_MAGIC) {
        return Err(h_agent_core::Error::new(
            h_agent_core::ErrorKind::Invalid,
            format!(
                "lease: {} is not a {LEASE_MAGIC} file; refusing to guess its epoch",
                path.display()
            ),
        ));
    }
    let epoch = lines
        .find_map(|line| line.strip_prefix("epoch "))
        .and_then(|value| value.trim().parse::<u64>().ok())
        .ok_or_else(|| {
            h_agent_core::Error::new(
                h_agent_core::ErrorKind::Invalid,
                format!("lease: {} has no readable epoch", path.display()),
            )
        })?;
    Ok(epoch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use h_agent_core::ErrorKind;

    fn scratch(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        std::env::temp_dir().join(format!(
            "agent-lease-{name}-{}-{nanos}",
            std::process::id()
        ))
    }

    #[test]
    fn one_session_has_one_host_at_a_time() {
        let dir = scratch("exclusive");
        let session = "lease_exclusive";
        let first = SessionLease::acquire(&dir, session).expect("first host claims the session");
        assert_eq!(first.epoch(), 1);

        let refused = SessionLease::acquire(&dir, session)
            .expect_err("a second host must not own the same session");
        assert_eq!(refused.kind(), ErrorKind::Conflict);
        assert!(
            refused.message().contains("already owned"),
            "the refusal must say why: {}",
            refused.message()
        );

        drop(first);
        let second = SessionLease::acquire(&dir, session).expect("the lease is free after drop");
        assert_eq!(second.epoch(), 2, "a takeover increments the epoch");
        drop(second);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn release_frees_the_lock_while_the_old_handle_is_alive() {
        let dir = scratch("release");
        let session = "lease_release";
        let first = std::sync::Arc::new(
            SessionLease::acquire(&dir, session).expect("first host claims the session"),
        );
        // An event log or a finishing turn can still hold this handle after the
        // host cache lets go of it. That must not keep the lease locked.
        let event_log_handle = std::sync::Arc::clone(&first);
        first.release();

        let second = SessionLease::acquire(&dir, session)
            .expect("a released lease is free while the old Arc lives");
        assert_eq!(second.epoch(), 2, "the replacement takes the next epoch");
        let stale = first
            .ensure_current()
            .expect_err("the old handle must not write");
        assert_eq!(stale.kind(), ErrorKind::Conflict);

        drop(event_log_handle);
        drop(second);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_absent_lease_starts_at_epoch_one() {
        let dir = scratch("fresh");
        let lease = SessionLease::acquire(&dir, "lease_fresh").expect("fresh lease");
        assert_eq!(lease.epoch(), 1);
        drop(lease);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_replaced_epoch_is_refused() {
        let dir = scratch("epoch");
        let lease = SessionLease::acquire(&dir, "lease_epoch").expect("lease");
        lease
            .ensure_current()
            .expect("this host still owns its epoch");

        // Rewrite through the handle that holds the lock. Another process
        // cannot do this while the lock is alive, but an operator or a broken
        // recovery tool can; the epoch check is what refuses to write after it.
        {
            let mut file = lease
                .file
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            file.set_len(0).expect("truncate lease");
            file.seek(SeekFrom::Start(0)).expect("seek lease");
            file.write_all(format!("{LEASE_MAGIC}\nepoch 99\nowner 1\n").as_bytes())
                .expect("replace lease record");
            file.sync_all().expect("sync lease");
        }
        let error = lease
            .ensure_current()
            .expect_err("a replaced epoch must stop this host");
        assert_eq!(error.kind(), ErrorKind::Conflict);
        drop(lease);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unreadable_lease_fails_closed() {
        let dir = scratch("bad");
        std::fs::create_dir_all(dir.join("leases")).expect("leases dir");
        std::fs::write(dir.join("leases").join("lease_bad.lease"), "not a lease\n")
            .expect("bad record");
        let error = SessionLease::acquire(&dir, "lease_bad")
            .expect_err("an unknown lease format must not be guessed");
        assert_eq!(error.kind(), ErrorKind::Invalid);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_session_id_cannot_escape_the_lease_directory() {
        let dir = scratch("path");
        for id in ["", ".", "..", "../out", "a/b", r"a\b", "C:name"] {
            let error = SessionLease::acquire(&dir, id)
                .expect_err("a path-like session id must be refused");
            assert_eq!(error.kind(), ErrorKind::Invalid, "id {id:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}