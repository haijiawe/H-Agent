//! Exclusive cross-host lease files shared by the board and per-Lead journals.
//!
//! The OS file lock next to this lease fast-paths processes on one host and is
//! released by the kernel when a process exits. Hosts sharing a filesystem do
//! not share that lock, so writers also create a sibling `<name>.lease` with
//! atomic create-if-absent. The holder writes its pid, hostname and a unique
//! token; dropping closes the handle before unlinking only when the token still
//! matches.
//!
//! A crashed holder leaves a stale lease behind. It is deliberately never
//! stolen: safely breaking a lease needs consensus or liveness knowledge this
//! crate does not have, so acquisition times out, fails closed and tells the
//! operator the path and recorded owner.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use h_agent_core::{Error, ErrorKind, Result};

use crate::now_millis;

static LEASE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Exclusive lease represented by an existing lease file.
#[derive(Debug)]
pub(crate) struct LeaseGuard {
    path: PathBuf,
    token: String,
    file: Option<std::fs::File>,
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

/// Acquire `path` with atomic create-if-absent, waiting up to `wait`.
///
/// `label` names the lease kind in diagnostics (`"journal"` or `"board"`). The
/// parent directory is created if needed.
pub(crate) fn acquire(path: &Path, label: &str, wait: Duration) -> Result<LeaseGuard> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            Error::new(
                ErrorKind::Io,
                format!(
                    "team: cannot create {label} lease dir {}: {error}",
                    parent.display()
                ),
            )
        })?;
    }
    let started = Instant::now();
    loop {
        match OpenOptions::new().write(true).create_new(true).open(path) {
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
                if let Err(error) = file.write_all(owner.as_bytes()).and_then(|()| file.flush()) {
                    drop(file);
                    let _ = std::fs::remove_file(path);
                    return Err(Error::new(
                        ErrorKind::Io,
                        format!(
                            "team: cannot write {label} lease {}: {error}",
                            path.display()
                        ),
                    ));
                }
                return Ok(LeaseGuard {
                    path: path.to_path_buf(),
                    token,
                    file: Some(file),
                });
            }
            // On Windows a lease that another thread is unlinking is briefly
            // "delete pending": CreateFile with CREATE_NEW surfaces that race as
            // ERROR_ACCESS_DENIED (5) rather than ERROR_FILE_EXISTS (80). Treat
            // both as "someone else holds or is releasing it" and keep waiting;
            // a real ACL failure still ends at the bounded timeout with the
            // lease path and owner instead of being silently swallowed.
            Err(error)
                if error.kind() == std::io::ErrorKind::AlreadyExists
                    || (cfg!(windows) && error.raw_os_error() == Some(5)) =>
            {
                if started.elapsed() >= wait {
                    let owner = std::fs::read_to_string(path)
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
                            "team: timed out waiting for {label} lease {} ({owner}); if that owner is gone, remove the stale lease file",
                            path.display()
                        ),
                    ));
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(error) => {
                return Err(Error::new(
                    ErrorKind::Io,
                    format!(
                        "team: cannot create {label} lease {}: {error}",
                        path.display()
                    ),
                ))
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "agent-team-lease-unit-{}-{}-{}",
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
        let root = scratch("exclusive");
        let path = root.join("holder.lease");
        let lease = acquire(&path, "journal", Duration::from_millis(50)).expect("first lease");
        assert!(path.is_file());
        let error = acquire(&path, "journal", Duration::from_millis(20))
            .expect_err("second lease must time out, not steal");
        assert!(
            error
                .message()
                .contains("timed out waiting for journal lease"),
            "{}",
            error.message()
        );
        assert!(
            error
                .message()
                .contains(&format!("pid={}", std::process::id())),
            "the timeout names the recorded owner: {}",
            error.message()
        );
        drop(lease);
        assert!(!path.exists());
        let again = acquire(&path, "journal", Duration::from_millis(50)).expect("after release");
        drop(again);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_stale_empty_lease_fails_closed_with_its_path() {
        let root = scratch("stale");
        let path = root.join("holder.lease");
        std::fs::write(&path, "").expect("stale lease");
        let error = acquire(&path, "board", Duration::from_millis(15))
            .expect_err("stale lease is not stolen");
        assert!(error.message().contains(&path.display().to_string()));
        assert!(error
            .message()
            .contains("timed out waiting for board lease"));
        assert!(error.message().contains("unknown owner"));
        assert!(
            path.exists(),
            "fail closed leaves the lease for an operator"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn contending_leases_do_not_fail_on_delete_pending() {
        let root = scratch("contend");
        let path = root.join("holder.lease");
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    barrier.wait();
                    for _ in 0..100 {
                        let lease = acquire(&path, "board", Duration::from_secs(2))
                            .expect("contending acquire must wait, not fail");
                        drop(lease);
                    }
                });
            }
        });
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
