//! Session-level metadata folded once for every reader.
//!
//! The full [`Snapshot`](super::projection::Snapshot) and the server's
//! lightweight session state both need the same answer for title, model,
//! workbench, approval, sandbox, plan mode, workspace and end reason. Keeping a
//! second copy of those rules in `h-agent-runtime` let the two drift. This module
//! owns the fold; readers embed it instead of re-decoding the same rows.

use h_agent_core::{Error, ErrorKind, Event, Result};
use serde::de::DeserializeOwned;
use serde::Deserialize;

use super::view::resolve_title;

const META_EVENTS: &[&str] = &[
    "session/start",
    "model/selection",
    "plan/mode",
    "session/renamed",
    "session/titled",
    "workbench/switch",
    "session/approve",
    "sandbox/mode",
    "session/end",
];

/// The session metadata every reader derives from one log.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SessionMeta {
    pub session_id: String,
    pub model: String,
    pub profile: String,
    /// Capability pack in force after the last `workbench/switch`.
    pub workbench: String,
    /// Approval mode in force after the last `session/approve`.
    pub approve: String,
    /// Sandbox mode in force after the last `sandbox/mode`.
    pub sandbox: String,
    /// Plan-mode flag, or `None` when no `plan/mode` row was ever written.
    pub plan: Option<bool>,
    /// Last operator rename, empty when never renamed.
    pub renamed_to: String,
    /// Last model-proposed title, empty when none was written.
    pub titled: String,
    /// Revision of the title currently in [`SessionMeta::titled`]. A
    /// `session/titled` row at or below this revision is stale and ignored.
    pub titled_revision: u64,
    /// Workspace recorded by `session/start`.
    pub workspace: String,
    pub ended: bool,
    pub end_reason: String,
    /// Highest sequence seen by [`SessionMeta::is_duplicate`].
    pub last_seq: u64,
    /// Number of repeated sequence rows skipped by [`SessionMeta::is_duplicate`].
    pub duplicates: usize,
}

impl SessionMeta {
    pub fn new() -> Self {
        Self::default()
    }

    /// True when this event type is owned by this module.
    pub fn is_meta_event(typ: &str) -> bool {
        META_EVENTS.contains(&typ)
    }

    /// Fold one row, returning `true` when this module owns its type.
    ///
    /// Duplicate sequence rows are the caller's responsibility through
    /// [`SessionMeta::is_duplicate`]; this method assumes the row is new.
    pub fn apply(&mut self, event: &Event) -> Result<bool> {
        match event.typ.as_str() {
            "session/start" => {
                let payload: SessionStartPayload = decode(event)?;
                if !event.session.is_empty() {
                    self.session_id = event.session.clone();
                }
                if !payload.model.is_empty() {
                    self.model = payload.model;
                }
                if !payload.profile.is_empty() {
                    self.profile = payload.profile;
                }
                if !payload.workspace.is_empty() {
                    self.workspace = payload.workspace;
                } else if !payload.cwd.is_empty() {
                    self.workspace = payload.cwd;
                }
                if !payload.workbench.is_empty() {
                    self.workbench = payload.workbench;
                }
                if !payload.approve.is_empty() {
                    self.approve = payload.approve;
                }
                if !payload.sandbox.is_empty() {
                    self.sandbox = payload.sandbox;
                }
            }
            "model/selection" => {
                let payload: ModelSelectionPayload = decode(event)?;
                if !payload.model.is_empty() {
                    self.model = payload.model;
                }
            }
            "plan/mode" => {
                let payload: PlanModePayload = decode(event)?;
                self.plan = Some(payload.active);
            }
            "session/renamed" => {
                let payload: SessionRenamedPayload = decode(event)?;
                if !payload.title.is_empty() {
                    self.renamed_to = payload.title;
                }
            }
            "session/titled" => {
                let payload: SessionTitledPayload = decode(event)?;
                if !payload.title.is_empty() && payload.revision > self.titled_revision {
                    self.titled = payload.title;
                    self.titled_revision = payload.revision;
                } else if !payload.title.is_empty() && payload.revision == 0 {
                    // Legacy rows carry no revision: keep the historical
                    // last-write-wins reading and advance past them so a later
                    // revisioned row still wins.
                    self.titled = payload.title;
                    self.titled_revision += 1;
                }
            }
            "workbench/switch" => {
                let payload: WorkbenchSwitchPayload = decode(event)?;
                if !payload.workbench.is_empty() {
                    self.workbench = payload.workbench;
                }
            }
            "session/approve" => {
                let payload: SessionApprovePayload = decode(event)?;
                if !payload.approve.is_empty() {
                    self.approve = payload.approve;
                }
            }
            "sandbox/mode" => {
                let payload: SandboxModePayload = decode(event)?;
                if !payload.sandbox.is_empty() {
                    self.sandbox = payload.sandbox;
                }
            }
            "session/end" => {
                let payload: EndPayload = decode(event)?;
                self.ended = true;
                self.end_reason = payload.reason;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Check the sequence gate and advance [`SessionMeta::last_seq`].
    ///
    /// Replaying the same log is a supported recovery path; applying a repeated
    /// row twice would double counters and append duplicate messages. Returns
    /// `true` when the event must be ignored.
    pub fn is_duplicate(&mut self, event: &Event) -> bool {
        if event.seq != 0 && event.seq <= self.last_seq {
            self.duplicates += 1;
            return true;
        }
        if event.seq != 0 {
            self.last_seq = event.seq;
        }
        false
    }

    /// Resolve the operator-visible title: rename, then model title, then the
    /// caller's first-message fallback. All three go through one clipping rule.
    pub fn display_title(&self, fallback: Option<&str>) -> String {
        resolve_title(&self.renamed_to, &self.titled, fallback)
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct SessionStartPayload {
    workspace: String,
    cwd: String,
    model: String,
    profile: String,
    workbench: String,
    approve: String,
    sandbox: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ModelSelectionPayload {
    model: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct PlanModePayload {
    active: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct WorkbenchSwitchPayload {
    workbench: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct SessionApprovePayload {
    approve: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct SandboxModePayload {
    sandbox: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct SessionRenamedPayload {
    title: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct SessionTitledPayload {
    title: String,
    revision: u64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct EndPayload {
    reason: String,
}

/// Decode a known event's payload, refusing a malformed one instead of guessing.
pub(super) fn decode<T: DeserializeOwned + Default>(event: &Event) -> Result<T> {
    match &event.payload {
        None => Ok(T::default()),
        Some(serde_json::Value::Null) => Ok(T::default()),
        Some(value) => T::deserialize(value).map_err(|e| {
            Error::new(
                ErrorKind::Invalid,
                format!(
                    "session: project {} event (seq {}): malformed payload: {e}",
                    event.typ, event.seq
                ),
            )
            .with_source(e)
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn titled(seq: u64, title: &str, revision: Option<u64>) -> Event {
        let mut event = Event::new(
            "s1",
            h_agent_core::EventType::SESSION_TITLED,
            Some(match revision {
                Some(revision) => json!({"title": title, "revision": revision}),
                None => json!({"title": title}),
            }),
        );
        event.seq = seq;
        event
    }

    #[test]
    fn a_stale_title_revision_never_overwrites_a_newer_one() {
        let mut meta = SessionMeta::default();
        assert!(meta.apply(&titled(1, "first", Some(2))).expect("observe"));
        assert!(meta.apply(&titled(2, "older", Some(1))).expect("observe"));
        assert_eq!(meta.titled, "first");
        assert_eq!(meta.titled_revision, 2);
        assert!(meta.apply(&titled(3, "newer", Some(3))).expect("observe"));
        assert_eq!(meta.titled, "newer");
        assert_eq!(meta.titled_revision, 3);
    }

    #[test]
    fn legacy_titles_keep_last_write_wins_and_advance_the_revision_floor() {
        let mut meta = SessionMeta::default();
        meta.apply(&titled(1, "legacy one", None)).expect("observe");
        meta.apply(&titled(2, "legacy two", None)).expect("observe");
        assert_eq!(meta.titled, "legacy two");
        assert_eq!(meta.titled_revision, 2);
        meta.apply(&titled(3, "stale revision", Some(1)))
            .expect("observe");
        assert_eq!(meta.titled, "legacy two");
        meta.apply(&titled(4, "next revision", Some(3)))
            .expect("observe");
        assert_eq!(meta.titled, "next revision");
    }
}
