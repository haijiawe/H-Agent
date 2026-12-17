//! Cross-process live inbox transport for one running agent.
//!
//! While a child runs, its session log is held under a lifetime write lock by
//! the process driving it. Another process cannot append `agent/inbox` rows to
//! that log. This sidecar is the tiny transport that bridges the gap: the
//! sender writes one JSON record per line next to the child log, and the
//! running agent drains the sidecar into its own log at the next step boundary
//! or turn drain. Once copied into the log, the message is an ordinary durable
//! `agent/inbox` row and has the same claim semantics as an in-process send.
//!
//! A separate lock file serialises sender appends and agent drains, so a
//! sender never lands between the reader's snapshot and truncation. The
//! sidecar is empty when no delivery is in flight; it is not a second queue.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use h_agent_core::{Error, ErrorKind, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::inbox::{Msg, Target};

/// One message in flight between processes.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub id: String,
    pub text: String,
    /// `next-step` or `next-turn`, the same spelling as the log payload.
    pub target: String,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub at: Option<i64>,
    #[serde(default)]
    pub plan: Option<bool>,
    #[serde(default)]
    pub attachments: Vec<Value>,
}

impl Record {
    pub fn from_msg(msg: &Msg, target: Target) -> Self {
        Self {
            id: msg.id.clone(),
            text: msg.text.clone(),
            target: target.as_str().to_string(),
            source: msg.source.clone(),
            at: msg.at,
            plan: msg.plan,
            attachments: msg.attachments.clone(),
        }
    }

    pub fn target(&self) -> Option<Target> {
        Target::parse(&self.target)
    }

    pub fn msg(&self) -> Msg {
        Msg {
            id: self.id.clone(),
            text: self.text.clone(),
            source: self.source.clone(),
            at: self.at,
            plan: self.plan,
            attachments: self.attachments.clone(),
        }
    }
}

/// The pair of files behind one agent's cross-process inbox.
pub struct Sidecar {
    path: PathBuf,
    lock_path: PathBuf,
}

/// An exclusive lock over a sidecar. Dropping it unlocks the file.
pub struct SidecarLock {
    file: File,
}

impl Drop for SidecarLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

impl Sidecar {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let mut lock = path.as_os_str().to_owned();
        lock.push(".lock");
        Self {
            path,
            lock_path: PathBuf::from(lock),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Take the cross-process sidecar lock, waiting if a sender is mid-append.
    pub fn lock(&self) -> Result<SidecarLock> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                Error::new(
                    ErrorKind::Io,
                    format!("inbox sidecar: cannot create {}: {error}", parent.display()),
                )
            })?;
        }
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&self.lock_path)
            .map_err(|error| {
                Error::new(
                    ErrorKind::Io,
                    format!(
                        "inbox sidecar: cannot open lock {}: {error}",
                        self.lock_path.display()
                    ),
                )
            })?;
        file.lock().map_err(|error| {
            Error::new(
                ErrorKind::Io,
                format!(
                    "inbox sidecar: cannot lock {}: {error}",
                    self.lock_path.display()
                ),
            )
        })?;
        Ok(SidecarLock { file })
    }

    /// Append one record. The caller must hold [`Sidecar::lock`].
    pub fn append_locked(&self, record: &Record) -> Result<()> {
        let mut line = serde_json::to_string(record).map_err(|error| {
            Error::new(
                ErrorKind::Invalid,
                format!("inbox sidecar: cannot encode message: {error}"),
            )
        })?;
        line.push('\n');
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .map_err(|error| {
                Error::new(
                    ErrorKind::Io,
                    format!(
                        "inbox sidecar: cannot open {}: {error}",
                        self.path.display()
                    ),
                )
            })?;
        file.write_all(line.as_bytes()).map_err(|error| {
            Error::new(
                ErrorKind::Io,
                format!(
                    "inbox sidecar: cannot write {}: {error}",
                    self.path.display()
                ),
            )
        })?;
        file.flush().map_err(|error| {
            Error::new(
                ErrorKind::Io,
                format!(
                    "inbox sidecar: cannot flush {}: {error}",
                    self.path.display()
                ),
            )
        })?;
        Ok(())
    }

    /// Read every decodable record. The caller must hold [`Sidecar::lock`].
    ///
    /// A malformed or torn line is skipped: the sidecar is a short-lived
    /// transport, not a ledger, and a corrupt line must not wedge delivery of
    /// the records after it.
    pub fn read_locked(&self) -> Result<Vec<Record>> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(Error::new(
                    ErrorKind::Io,
                    format!(
                        "inbox sidecar: cannot read {}: {error}",
                        self.path.display()
                    ),
                ))
            }
        };
        Ok(text
            .lines()
            .filter_map(|line| serde_json::from_str::<Record>(line).ok())
            .collect())
    }

    /// Empty the sidecar after its records were copied into the log. The
    /// caller must hold [`Sidecar::lock`].
    pub fn clear_locked(&self) -> Result<()> {
        match OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&self.path)
        {
            Ok(mut file) => file.flush().map_err(|error| {
                Error::new(
                    ErrorKind::Io,
                    format!(
                        "inbox sidecar: cannot clear {}: {error}",
                        self.path.display()
                    ),
                )
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(Error::new(
                ErrorKind::Io,
                format!(
                    "inbox sidecar: cannot clear {}: {error}",
                    self.path.display()
                ),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(label: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "agent-inbox-sidecar-{label}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("temp dir");
        path
    }

    #[test]
    fn a_record_round_trips_through_the_sidecar() {
        let root = dir("roundtrip");
        let sidecar = Sidecar::new(root.join("child.inbox"));
        let msg = Msg::new("hello").expect("msg").with_source("agent:parent");
        let record = Record::from_msg(&msg, Target::NextStep);
        {
            let _guard = sidecar.lock().expect("lock");
            sidecar.append_locked(&record).expect("append");
            let records = sidecar.read_locked().expect("read");
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].target(), Some(Target::NextStep));
            let back = records[0].msg();
            assert_eq!(back.id, msg.id);
            assert_eq!(back.text, "hello");
            assert_eq!(back.source.as_deref(), Some("agent:parent"));
            sidecar.clear_locked().expect("clear");
        }
        assert!(sidecar.read_locked().expect("read empty").is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}
