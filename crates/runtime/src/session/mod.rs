//! Session read model folded from the event log.
//!
//! Every fact here is a pure fold of an append-only session log, including
//! pending approvals, idempotency keys, retryable turn state and the durable
//! inbox queues. The HTTP server, CLI and embedded hosts read this projection
//! instead of maintaining their own copy of the lifecycle rules.

use std::collections::HashMap;
use std::ops::{Deref, DerefMut};
use std::path::PathBuf;

use h_agent_core::{Event, Result};
use h_agent_session::history::fold::{self, ApprovalProjection, TurnState};
use h_agent_session::history::registry::{Projection, ProjectionStats};
use h_agent_session::{Approval, SessionMeta};
use serde_json::Value;

/// One pending approval remembered by the session projection. The row shape
/// and alias vocabulary live in `h_agent_session::history::fold`.
pub type PendingState = Approval;

pub use h_agent_session::history::fold::RetryTurn;

/// The host read model itself. Fields are public because readers consume it;
/// writes enter through [`SessionProjection::apply`], which feeds the registry.
#[derive(Debug, Clone)]
pub struct HostProjection {
    pub id: String,
    pub path: PathBuf,
    /// Session-level metadata folded by `h_agent_session::SessionMeta`: title
    /// parts, model, workbench, approval, sandbox, plan mode, workspace, end
    /// state, sequence gate and duplicate count.
    pub meta: SessionMeta,
    /// First non-blank `user/message`, used as the title fallback when the
    /// session has neither a rename nor a model-proposed title.
    pub title: Option<String>,
    pub archived: bool,
    pub created_at: i64,
    pub updated_at: i64,
    /// O(1) host turn state: open/running turn, current steps, latest retry.
    pub turns: TurnState,
    /// Pending and answered approvals. Kept separate from turn history so the
    /// host never retains a full turn list or usage table.
    pub approvals: ApprovalProjection,
    pub idem: HashMap<String, u64>,
    /// The two durable input queues folded from `agent/inbox` rows.
    pub inbox: h_agent_agent::Inbox,
}

impl Default for HostProjection {
    fn default() -> Self {
        Self {
            id: String::new(),
            path: PathBuf::new(),
            meta: SessionMeta::new(),
            title: None,
            archived: false,
            created_at: 0,
            updated_at: 0,
            turns: TurnState::default(),
            approvals: ApprovalProjection::default(),
            idem: HashMap::new(),
            inbox: h_agent_agent::Inbox::default(),
        }
    }
}

impl Deref for HostProjection {
    type Target = SessionMeta;

    fn deref(&self) -> &Self::Target {
        &self.meta
    }
}

impl DerefMut for HostProjection {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.meta
    }
}

impl HostProjection {
    /// The operator-visible title with the same precedence as `SessionView`:
    /// rename, then model-proposed title, then the first user message.
    pub fn display_title(&self) -> String {
        self.meta.display_title(self.title.as_deref())
    }

    pub fn status(&self) -> &'static str {
        h_agent_session::status(
            self.meta.ended,
            &self.meta.end_reason,
            self.approvals
                .pending
                .values()
                .any(|approval| !approval.timed),
            self.turns.turn_open,
        )
    }

    fn remember_idem(&mut self, payload: Option<&Value>, seq: u64) {
        let key = payload_str(payload, &["idempotencyKey"]);
        if !key.is_empty() {
            self.idem.entry(key).or_insert(seq);
        }
    }

    fn observe(&mut self, event: &Event) {
        if event.ts > 0 {
            if self.created_at == 0 || event.ts < self.created_at {
                self.created_at = event.ts;
            }
            if event.ts > self.updated_at {
                self.updated_at = event.ts;
            }
        }
        h_agent_agent::inbox::apply(&mut self.inbox, event);
        let payload = event.payload.as_ref();
        if SessionMeta::is_meta_event(&event.typ) {
            let _ = self.meta.apply(event);
            match event.typ.as_str() {
                "workbench/switch" | "session/approve" | "sandbox/mode" | "session/renamed" => {
                    self.remember_idem(payload, event.seq);
                }
                "session/end" => {
                    if !self.meta.ended {
                        self.meta.ended = true;
                        self.meta.end_reason = payload_str(payload, &["reason"]);
                    }
                    self.turns.close_open();
                }
                _ => {}
            }
            return;
        }
        match event.typ.as_str() {
            "agent/inbox" | "command/run" | "feedback/record" => {
                self.remember_idem(payload, event.seq);
            }
            "session/archived" => {
                self.archived = true;
            }
            "turn/start" => {
                let fields = fold::turn_start(event);
                self.turns
                    .start_turn(event, fields.number, fields.attempt, fields.retry_of());
            }
            "step/start" => {
                self.turns.step_start(event);
            }
            "turn/end" => {
                let reason = fold::turn_end(event).reason;
                self.turns.end_turn(event, &reason);
                // Host policy: a cancelled turn releases its pending approvals
                // even though the full snapshot keeps them until a decision.
                self.approvals.clear_pending_for_turn(event.turn);
            }
            "user/message" => {
                let message = fold::user_message(event);
                let text = message.text();
                self.turns.user_message(
                    event,
                    &text,
                    message.steering,
                    message.plan,
                    message.attachments,
                );
                if self.title.is_none() {
                    let folded = h_agent_session::title_from_text(&text).unwrap_or_default();
                    if !folded.is_empty() {
                        self.title = Some(folded);
                    }
                }
                self.remember_idem(payload, event.seq);
            }
            "approval/request" => {
                let fields = fold::approval_request(event);
                if fields.raw_id().is_empty() {
                    return;
                }
                self.approvals.add_approval(fields.into_approval(event));
            }
            "approval/decision" => {
                let fields = fold::approval_decision(event);
                self.approvals
                    .decide(event, &fields.id(), &fields.call_id(), &fields.decision);
            }
            _ => {}
        }
    }
}

impl Projection for HostProjection {
    const KEY: &'static str = "runtime-session";
    const VERSION: u32 = 1;

    fn apply(&mut self, event: &Event) -> Result<()> {
        // The registry already skips repeated sequence rows before calling
        // here; the meta cell still owns the duplicate counter readers compare.
        if self.meta.is_duplicate(event) {
            return Ok(());
        }
        self.observe(event);
        Ok(())
    }

    fn on_duplicate(&mut self, event: &Event) {
        let _ = self.meta.is_duplicate(event);
    }
}

/// The session projection. Reads dereference to [`HostProjection`]; every
/// event enters through [`SessionProjection::apply`]. The host cell is the
/// only projection today, so it is stored inline with the same per-cell
/// counters the shared `ProjectionRegistry` keeps (observed sequence,
/// applied/skipped/failed). Inline storage makes reads total: there is no
/// "registered or not" state to unwrap on the read path.
pub struct SessionProjection {
    host: HostProjection,
    observed_seq: u64,
    applied: u64,
    skipped: u64,
    failed: u64,
    last_error: Option<String>,
}

impl std::fmt::Debug for SessionProjection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionProjection")
            .field("host", &self.host)
            .field("cells", &[(HostProjection::KEY, HostProjection::VERSION)])
            .finish()
    }
}

impl Deref for SessionProjection {
    type Target = HostProjection;

    fn deref(&self) -> &Self::Target {
        &self.host
    }
}

impl DerefMut for SessionProjection {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.host
    }
}

impl SessionProjection {
    pub fn new(id: impl Into<String>, path: PathBuf) -> Self {
        Self {
            host: HostProjection {
                id: id.into(),
                path,
                ..HostProjection::default()
            },
            observed_seq: 0,
            applied: 0,
            skipped: 0,
            failed: 0,
            last_error: None,
        }
    }

    /// Feed one committed event. Repeated sequence rows are skipped and
    /// counted, matching the registry's per-cell cursor; a failing apply is
    /// counted and recorded rather than propagated. The host cell never
    /// returns an error, and the return type stays `()` for existing callers.
    pub fn apply(&mut self, event: &Event) {
        if event.seq != 0 && event.seq <= self.observed_seq {
            self.skipped = self.skipped.saturating_add(1);
            self.host.on_duplicate(event);
            return;
        }
        match self.host.apply(event) {
            Ok(()) => {
                self.applied = self.applied.saturating_add(1);
                if event.seq > self.observed_seq {
                    self.observed_seq = event.seq;
                }
            }
            Err(error) => {
                self.failed = self.failed.saturating_add(1);
                self.last_error = Some(error.message().to_string());
            }
        }
    }

    /// Per-cell counters, for diagnostics and tests. Same shape the shared
    /// registry reports for a single cell.
    pub fn projection_stats(&self) -> Vec<ProjectionStats> {
        vec![ProjectionStats {
            key: HostProjection::KEY,
            version: HostProjection::VERSION,
            observed_seq: self.observed_seq,
            applied: self.applied,
            skipped: self.skipped,
            failed: self.failed,
            last_error: self.last_error.clone(),
        }]
    }
}

impl Clone for SessionProjection {
    fn clone(&self) -> Self {
        Self {
            host: self.host.clone(),
            observed_seq: 0,
            applied: 0,
            skipped: 0,
            failed: 0,
            last_error: None,
        }
    }
}
/// First string value among `keys`, or the empty string when absent.
pub fn payload_str(payload: Option<&Value>, keys: &[&str]) -> String {
    payload_string(payload, keys).unwrap_or_default()
}

/// First string value among `keys`, or `None` when absent or non-string.
pub fn payload_string(payload: Option<&Value>, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| {
            payload
                .and_then(|value| value.get(*key))
                .and_then(Value::as_str)
        })
        .map(str::to_string)
}

/// First integer value among `keys`, or zero when absent.
pub fn payload_number(payload: Option<&Value>, keys: &[&str]) -> i64 {
    keys.iter()
        .find_map(|key| {
            payload
                .and_then(|value| value.get(*key))
                .and_then(Value::as_i64)
        })
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use h_agent_core::EventType;
    use serde_json::json;

    fn event(seq: u64, typ: &str, turn: u32, payload: Value) -> Event {
        let mut event = Event::new("s1", EventType::SESSION_START, Some(payload));
        event.seq = seq;
        event.ts = 1_700_000_000_000 + seq as i64;
        event.turn = turn;
        event.typ = typ.to_string();
        event
    }

    #[test]
    fn folds_title_status_approval_and_retry_prompt() {
        let mut state = SessionProjection::new("s1", PathBuf::from("s1.jsonl"));
        state.apply(&event(
            1,
            "session/start",
            0,
            json!({"workspace": "/w", "model": "m"}),
        ));
        state.apply(&event(2, "user/message", 1, json!({"text": "  "})));
        state.apply(&event(3, "turn/start", 1, json!({"number": 1})));
        state.apply(&event(4, "user/message", 1, json!({"text": "real title"})));
        state.apply(&event(
            5,
            "approval/request",
            1,
            json!({"approvalId": "a1", "tool": "run"}),
        ));
        assert_eq!(state.title.as_deref(), Some("real title"));
        assert_eq!(state.status(), "awaiting_approval");
        let last = state.turns.last_turn().expect("last turn");
        assert_eq!(last.text, "real title");
        assert!(last.open);
        state.apply(&event(
            6,
            "approval/decision",
            1,
            json!({"approvalId": "a1", "decision": "allow"}),
        ));
        assert_eq!(state.status(), "running");
        state.apply(&event(7, "turn/end", 1, json!({"reason": "done"})));
        assert_eq!(state.status(), "idle");
        assert!(!state.turns.last_turn().expect("last turn").open);
    }

    #[test]
    fn titled_and_model_selection_flow_through_shared_meta() {
        let mut state = SessionProjection::new("s1", PathBuf::from("s1.jsonl"));
        state.apply(&event(
            1,
            "session/start",
            0,
            json!({
                "workspace": "/w",
                "model": "base",
                "workbench": "code",
                "approve": "ask",
                "sandbox": "workspace-write"
            }),
        ));
        state.apply(&event(
            2,
            "user/message",
            1,
            json!({"text": "first message"}),
        ));
        assert_eq!(state.display_title(), "first message");

        state.apply(&event(
            3,
            "session/titled",
            0,
            json!({"title": "Model title"}),
        ));
        assert_eq!(state.titled, "Model title");
        assert_eq!(state.display_title(), "Model title");

        state.apply(&event(4, "model/selection", 0, json!({"model": "next"})));
        assert_eq!(state.model, "next");

        state.apply(&event(
            5,
            "session/renamed",
            0,
            json!({"title": "Human title"}),
        ));
        assert_eq!(state.display_title(), "Human title", "rename wins");
        assert_eq!(state.workbench, "code");
        assert_eq!(state.approve, "ask");
        assert_eq!(state.sandbox, "workspace-write");
    }

    #[test]
    fn duplicate_sequences_are_counted_and_not_reapplied() {
        let mut state = SessionProjection::new("s1", PathBuf::from("s1.jsonl"));
        state.apply(&event(1, "session/start", 0, json!({"workspace": "/w"})));
        state.apply(&event(2, "user/message", 1, json!({"text": "first"})));
        state.apply(&event(2, "user/message", 1, json!({"text": "replay"})));
        state.apply(&event(
            2,
            "session/titled",
            0,
            json!({"title": "Replayed title"}),
        ));
        assert_eq!(state.duplicates, 2);
        assert_eq!(state.last_seq, 2);
        assert_eq!(state.title.as_deref(), Some("first"));
        assert!(state.titled.is_empty());
        assert_eq!(state.display_title(), "first");
        let stats = state.projection_stats();
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].key, "runtime-session");
        assert_eq!(stats[0].applied, 2);
        assert_eq!(
            stats[0].skipped, 2,
            "duplicates are skipped by the registry"
        );
        assert_eq!(stats[0].failed, 0);
    }

    #[test]
    fn session_end_closes_an_open_turn_even_when_the_payload_is_bad() {
        let mut state = SessionProjection::new("s1", PathBuf::from("s1.jsonl"));
        state.apply(&event(1, "session/start", 0, json!({"workspace": "/w"})));
        state.apply(&event(2, "turn/start", 1, json!({"number": 1})));
        assert!(state.turns.turn_open);
        state.apply(&event(3, "session/end", 1, Value::Null));
        assert!(state.ended);
        assert!(!state.turns.turn_open);
    }
}
