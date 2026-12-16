//! Session read model folded from the event log.
//!
//! Every fact here is a pure fold of an append-only session log, including
//! pending approvals, idempotency keys, retryable turn state and the durable
//! inbox queues. The HTTP server, CLI and embedded hosts read this projection
//! instead of maintaining their own copy of the lifecycle rules.

use std::collections::{HashMap, HashSet};
use std::ops::{Deref, DerefMut};
use std::path::PathBuf;

use agent_core::Event;
use agent_session::SessionMeta;
use serde_json::Value;

/// One pending approval remembered by the session projection.
#[derive(Debug, Clone)]
pub struct PendingState {
    pub id: String,
    pub call_id: String,
    pub tool: String,
    pub args: Option<Value>,
    pub reason: Option<String>,
    pub turn: u32,
    pub seq: u64,
    pub ts: i64,
    pub timeout_ms: i64,
}

/// What retrying the newest turn needs: its prompt, attempt and completion.
#[derive(Debug, Clone, Default)]
pub struct RetryTurn {
    pub number: u32,
    pub attempt: u32,
    /// Empty while the turn is open, and for a row that recorded no reason.
    pub end_reason: String,
    /// The first user message of the turn. Steering rows also carry this type
    /// and must not replace the question the turn was opened with.
    pub text: String,
    /// Attachment references copied from that row. Bodies live in the blob
    /// store and are deliberately not duplicated here.
    pub attachments: Vec<Value>,
    /// `user/message.plan`: a retry of a read-only turn must stay read-only.
    pub plan: bool,
    pub open: bool,
}

/// The session projection. Fields are public because it is a read model; all
/// mutation goes through [`SessionProjection::apply`].
#[derive(Debug, Clone)]
pub struct SessionProjection {
    pub id: String,
    pub path: PathBuf,
    /// Session-level metadata folded by `agent_session::SessionMeta`: title
    /// parts, model, workbench, approval, sandbox, plan mode, workspace, end
    /// state, sequence gate and duplicate count.
    pub meta: SessionMeta,
    /// First non-blank `user/message`, used as the title fallback when the
    /// session has neither a rename nor a model-proposed title.
    pub title: Option<String>,
    pub archived: bool,
    pub created_at: i64,
    pub updated_at: i64,
    pub turns: u32,
    pub max_turn: u32,
    pub last_turn: Option<RetryTurn>,
    pub turn_open: bool,
    pub running: u32,
    pub turn_steps: u32,
    pub pending: HashMap<String, PendingState>,
    pub answered: HashSet<String>,
    pub idem: HashMap<String, u64>,
    /// The two durable input queues folded from `agent/inbox` rows.
    pub inbox: agent_agent::Inbox,
}

impl Deref for SessionProjection {
    type Target = SessionMeta;

    fn deref(&self) -> &Self::Target {
        &self.meta
    }
}

impl DerefMut for SessionProjection {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.meta
    }
}

impl SessionProjection {
    pub fn new(id: impl Into<String>, path: PathBuf) -> Self {
        Self {
            id: id.into(),
            path,
            meta: SessionMeta::new(),
            title: None,
            archived: false,
            created_at: 0,
            updated_at: 0,
            turns: 0,
            max_turn: 0,
            last_turn: None,
            turn_open: false,
            running: 0,
            turn_steps: 0,
            pending: HashMap::new(),
            answered: HashSet::new(),
            idem: HashMap::new(),
            inbox: agent_agent::Inbox::default(),
        }
    }

    /// The operator-visible title with the same precedence as `SessionView`:
    /// rename, then model-proposed title, then the first user message.
    pub fn display_title(&self) -> String {
        self.meta.display_title(self.title.as_deref())
    }

    pub fn status(&self) -> &'static str {
        agent_session::status(
            self.meta.ended,
            &self.meta.end_reason,
            !self.pending.is_empty(),
            self.turn_open,
        )
    }

    fn remember_idem(&mut self, payload: Option<&Value>, seq: u64) {
        let key = payload_str(payload, &["idempotencyKey"]);
        if !key.is_empty() {
            self.idem.entry(key).or_insert(seq);
        }
    }

    pub fn apply(&mut self, event: &Event) {
        // A repeated sequence row is a replay, not a second fact. The shared
        // metadata fold owns the sequence gate so every reader skips it alike.
        if self.meta.is_duplicate(event) {
            return;
        }
        if event.ts > 0 {
            if self.created_at == 0 || event.ts < self.created_at {
                self.created_at = event.ts;
            }
            if event.ts > self.updated_at {
                self.updated_at = event.ts;
            }
        }
        agent_agent::inbox::apply(&mut self.inbox, event);
        let payload = event.payload.as_ref();
        if SessionMeta::is_meta_event(&event.typ) {
            let _ = self.meta.apply(event);
            match event.typ.as_str() {
                "workbench/switch" | "session/approve" | "sandbox/mode" | "session/renamed" => {
                    Self::remember_idem(self, payload, event.seq);
                }
                "session/end" => {
                    if !self.meta.ended {
                        self.meta.ended = true;
                        self.meta.end_reason = payload_str(payload, &["reason"]);
                    }
                    self.turn_open = false;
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
                let turn = if event.turn != 0 {
                    event.turn
                } else {
                    payload_number(payload, &["number"]).max(0) as u32
                };
                self.last_turn = Some(RetryTurn {
                    number: turn,
                    attempt: payload_number(payload, &["attempt"]).max(0) as u32,
                    open: true,
                    ..RetryTurn::default()
                });
                self.turn_open = true;
                self.running = event.turn;
                self.turn_steps = 0;
                self.turns += 1;
                self.max_turn = self.max_turn.max(event.turn);
                self.max_turn = self
                    .max_turn
                    .max(payload_number(payload, &["number"]).max(0) as u32);
            }
            "step/start" => {
                if event.turn != 0 && event.turn == self.running {
                    self.turn_steps = self.turn_steps.saturating_add(1);
                }
            }
            "turn/end" => {
                if let Some(last) = self.last_turn.as_mut() {
                    if event.turn == last.number || last.number == 0 {
                        last.open = false;
                        last.end_reason = payload_str(payload, &["reason"]);
                    }
                }
                if event.turn == self.running || self.running == 0 {
                    self.turn_open = false;
                    self.running = 0;
                    self.turn_steps = 0;
                }
                if event.turn != 0 {
                    self.pending
                        .retain(|_, approval| approval.turn != event.turn);
                }
            }
            "user/message" => {
                let steering = payload
                    .and_then(|value| value.get("steering"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if let Some(last) = self.last_turn.as_mut() {
                    if event.turn == last.number && !steering && last.text.is_empty() {
                        last.text = payload_str(payload, &["text"]);
                        last.attachments = payload
                            .and_then(|value| value.get("attachments"))
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        last.plan = payload
                            .and_then(|value| value.get("plan"))
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                    }
                }
                if self.title.is_none() {
                    let folded = agent_session::title_from_text(&payload_str(payload, &["text"]))
                        .unwrap_or_default();
                    if !folded.is_empty() {
                        self.title = Some(folded);
                    }
                }
                self.remember_idem(payload, event.seq);
            }
            "approval/request" => {
                let id = payload_str(payload, &["approvalId", "id", "approval_id"]);
                if id.is_empty() || self.answered.contains(&id) {
                    return;
                }
                let args = ["args", "arguments"].iter().find_map(|key| {
                    payload
                        .and_then(|value| value.get(*key))
                        .filter(|value| !value.is_null())
                        .cloned()
                });
                let timeout = payload_number(payload, &["timeoutMs"]);
                self.pending.insert(
                    id.clone(),
                    PendingState {
                        id,
                        call_id: payload_str(payload, &["callId", "call_id"]),
                        tool: payload_str(payload, &["tool", "title", "kind"]),
                        args,
                        reason: payload_string(payload, &["reason", "detail"]),
                        turn: event.turn,
                        seq: event.seq,
                        ts: event.ts,
                        timeout_ms: timeout,
                    },
                );
            }
            "approval/decision" => {
                let id = payload_str(payload, &["approvalId", "id", "approval_id"]);
                if !id.is_empty() {
                    self.answered.insert(id.clone());
                    self.pending.remove(&id);
                }
            }
            _ => {}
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
    use agent_core::EventType;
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
        let last = state.last_turn.as_ref().expect("last turn");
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
        assert!(!state.last_turn.as_ref().expect("last turn").open);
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
        state.apply(&event(2, "user/message", 1, json!({"text": "first message"})));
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
    }

    #[test]
    fn session_end_closes_an_open_turn_even_when_the_payload_is_bad() {
        let mut state = SessionProjection::new("s1", PathBuf::from("s1.jsonl"));
        state.apply(&event(1, "session/start", 0, json!({"workspace": "/w"})));
        state.apply(&event(2, "turn/start", 1, json!({"number": 1})));
        assert!(state.turn_open);
        state.apply(&event(3, "session/end", 1, Value::Null));
        assert!(state.ended);
        assert!(!state.turn_open);
    }
}
