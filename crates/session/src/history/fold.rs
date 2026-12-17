//! Shared event decoding and turn/approval state fold for the session readers.
//!
//! `agent-session`, the runtime read model and `agent_agent`'s turn facts all
//! read the same rows. Alias names (`approvalId` / `approval_id`, `callId` /
//! `call_id`, usage camel/snake keys), the approval row shape and the turn /
//! approval state machine live here so there is one vocabulary and one fold
//! instead of one per reader. Readers keep their own output shapes.

use std::collections::{HashMap, HashSet};

use agent_core::Event;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Approval {
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub call_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub turn: u32,
    pub seq: u64,
    pub ts: i64,
    /// Tool name for the host read model; snapshots do not serialize it
    /// because `title`/`kind` already carry the rendered request.
    #[serde(skip)]
    pub tool: String,
    #[serde(skip)]
    pub args: Option<Value>,
    /// The policy reason as a host needs it (`None` when the row had none).
    #[serde(skip)]
    pub reason: Option<String>,
    #[serde(skip)]
    pub timeout_ms: i64,
    /// The one argument a person sees: payload `target`, else the same
    /// preview `turn_facts` used to extract from `args`.
    #[serde(skip)]
    pub target: String,
}

fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

fn is_zero_u64(value: &u64) -> bool {
    *value == 0
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct TurnStartFields {
    pub number: u32,
    pub attempt: u32,
    #[serde(rename = "retryOf")]
    pub retry_of_camel: u32,
    #[serde(rename = "retry_of")]
    pub retry_of_snake: u32,
}

impl TurnStartFields {
    pub fn retry_of(&self) -> u32 {
        if self.retry_of_camel != 0 {
            self.retry_of_camel
        } else {
            self.retry_of_snake
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct TurnEndFields {
    pub reason: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct UserMessageFields {
    pub text: String,
    pub content: String,
    pub model: String,
    pub attachments: Vec<Value>,
    pub steering: bool,
    pub plan: bool,
}

impl UserMessageFields {
    pub fn text(&self) -> String {
        first_non_empty(&[self.text.as_str(), self.content.as_str()])
    }
}

/// Lossy decode of a `user/message` or `assistant/message` payload.
pub fn user_message(event: &Event) -> UserMessageFields {
    event
        .payload
        .as_ref()
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or_default()
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ApprovalRequestFields {
    #[serde(rename = "approvalId")]
    pub approval_id_camel: String,
    #[serde(rename = "approval_id")]
    pub approval_id_snake: String,
    pub id: String,
    #[serde(rename = "callId")]
    pub call_id_camel: String,
    #[serde(rename = "call_id")]
    pub call_id_snake: String,
    pub kind: String,
    pub title: String,
    pub detail: String,
    pub reason: String,
    pub target: String,
    pub tool: String,
    pub args: Option<Value>,
    pub arguments: Option<Value>,
    #[serde(rename = "timeoutMs")]
    pub timeout_ms: i64,
}

impl ApprovalRequestFields {
    pub fn raw_id(&self) -> String {
        first_non_empty(&[
            self.approval_id_camel.as_str(),
            self.id.as_str(),
            self.approval_id_snake.as_str(),
        ])
    }

    pub fn call_id(&self) -> String {
        first_non_empty(&[self.call_id_camel.as_str(), self.call_id_snake.as_str()])
    }

    pub fn args(&self) -> Option<Value> {
        self.args
            .clone()
            .filter(|value| !value.is_null())
            .or_else(|| self.arguments.clone().filter(|value| !value.is_null()))
    }

    /// The approval a snapshot stores: an empty id becomes `seq-{seq}` so two
    /// unnamed requests cannot collide.
    pub fn into_approval(self, event: &Event) -> Approval {
        let raw_id = self.raw_id();
        let id = if raw_id.is_empty() {
            format!("seq-{}", event.seq)
        } else {
            raw_id
        };
        let call_id = self.call_id();
        let tool = first_non_empty(&[self.tool.as_str(), self.title.as_str(), self.kind.as_str()]);
        let args = self.args();
        let target = if !self.target.is_empty() {
            self.target.clone()
        } else if let Some(value) = args.as_ref() {
            target_of_args(value)
        } else {
            "—".to_string()
        };
        let reason = if !self.reason.is_empty() {
            Some(self.reason.clone())
        } else if !self.detail.is_empty() {
            Some(self.detail.clone())
        } else {
            None
        };
        Approval {
            id,
            call_id,
            kind: self.kind,
            title: self.title,
            detail: first_non_empty(&[self.detail.as_str(), self.reason.as_str()]),
            turn: event.turn,
            seq: event.seq,
            ts: event.ts,
            tool,
            args,
            reason,
            timeout_ms: self.timeout_ms,
            target,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ApprovalDecisionFields {
    #[serde(rename = "approvalId")]
    pub approval_id_camel: String,
    #[serde(rename = "approval_id")]
    pub approval_id_snake: String,
    pub id: String,
    #[serde(rename = "callId")]
    pub call_id_camel: String,
    #[serde(rename = "call_id")]
    pub call_id_snake: String,
    pub decision: String,
}

impl ApprovalDecisionFields {
    pub fn id(&self) -> String {
        first_non_empty(&[
            self.approval_id_camel.as_str(),
            self.id.as_str(),
            self.approval_id_snake.as_str(),
        ])
    }

    pub fn call_id(&self) -> String {
        first_non_empty(&[self.call_id_camel.as_str(), self.call_id_snake.as_str()])
    }
}

/// Lossy decoding for readers that never fail on a malformed row. The strict
/// projection uses `decode::<ApprovalRequestFields>` instead.
pub fn approval_request(event: &Event) -> ApprovalRequestFields {
    event
        .payload
        .as_ref()
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or_default()
}

pub fn approval_decision(event: &Event) -> ApprovalDecisionFields {
    event
        .payload
        .as_ref()
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or_default()
}

pub fn turn_start(event: &Event) -> TurnStartFields {
    event
        .payload
        .as_ref()
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or_default()
}

pub fn turn_end(event: &Event) -> TurnEndFields {
    event
        .payload
        .as_ref()
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or_default()
}

pub fn first_non_empty(values: &[&str]) -> String {
    values
        .iter()
        .find(|value| !value.is_empty())
        .map(|value| (*value).to_string())
        .unwrap_or_default()
}

/// Usage buckets as written on `assistant/message.usage`.
///
/// The log has both camelCase (`inputTokens`) and older snake_case
/// (`prompt_tokens`, `input_tokens`) names. The same aliases are used for the
/// input and output buckets no matter which reader asks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UsageRecord {
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_write_tokens: i64,
    pub uncached_input_tokens: Option<i64>,
}

impl UsageRecord {
    pub fn add(&mut self, other: UsageRecord) {
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cache_read_tokens += other.cache_read_tokens;
        self.cache_write_tokens += other.cache_write_tokens;
        if let Some(part) = other.uncached_input_tokens {
            self.uncached_input_tokens = Some(self.uncached_input_tokens.unwrap_or(0) + part);
        }
    }
}

/// Read one `usage` object from a message payload.
pub fn usage_record(value: &Value) -> Option<UsageRecord> {
    if !value.is_object() {
        return None;
    }
    let int = |keys: &[&str]| -> i64 {
        keys.iter()
            .find_map(|key| value.get(*key).and_then(Value::as_i64))
            .unwrap_or(0)
    };
    let input = int(&["inputTokens", "prompt_tokens", "input_tokens"]);
    let output = int(&["outputTokens", "completion_tokens", "output_tokens"]);
    let cache_read = int(&["cacheReadTokens", "cache_read_tokens"]);
    let cache_write = int(&["cacheWriteTokens", "cache_write_tokens"]);
    let uncached = value
        .get("uncachedInputTokens")
        .or_else(|| value.get("uncached_input_tokens"))
        .and_then(Value::as_i64);
    Some(UsageRecord {
        input_tokens: input,
        output_tokens: output,
        cache_read_tokens: cache_read,
        cache_write_tokens: cache_write,
        uncached_input_tokens: uncached,
    })
}

pub fn message_usage(payload: Option<&Value>) -> Option<UsageRecord> {
    payload.and_then(|value| value.get("usage")).and_then(usage_record)
}

/// First useful argument a person sees on an approval or call preview. The
/// tool crate has the richer preview; this is the log-reader fallback.
pub fn target_of_args(args: &Value) -> String {
    let Value::Object(map) = args else {
        return "—".to_string();
    };
    for key in ["path", "file_path", "command", "cmd", "pattern"] {
        if let Some(Value::String(text)) = map.get(key) {
            if !text.trim().is_empty() {
                return clip(text, 160);
            }
        }
        if let Some(Value::Array(items)) = map.get(key) {
            let joined = items
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ");
            if !joined.trim().is_empty() {
                return clip(&joined, 160);
            }
        }
    }
    if let Some(Value::Array(items)) = map.get("paths") {
        let joined = items
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        if !joined.trim().is_empty() {
            return clip(&joined, 160);
        }
    }
    "—".to_string()
}

fn clip(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (index, ch) in text.chars().enumerate() {
        if index == max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}


pub const TURN_RUNNING: &str = "running";
pub const TURN_COMPLETE: &str = "complete";
pub const TURN_ABORTED: &str = "aborted";

/// Characters a turn's prompt preview may spend. One rail line at the sizes the
/// client uses; the ASCII worst case is included.
pub const PROMPT_PREVIEW_CHARS: usize = 50;

/// Characters a turn's response preview may spend: three rail lines.
pub const RESPONSE_PREVIEW_CHARS: usize = 120;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Turn {
    pub number: u32,
    pub status: String,
    pub steps: usize,
    pub start_seq: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub end_seq: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub end_reason: String,
    /// The retry attempt this turn records. Zero means the log did not name
    /// one, which is every first attempt and every turn written before retries
    /// existed; readers treat zero as the first attempt.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub attempt: u32,
    /// The earlier turn this one retries, from `turn/start.retryOf`. Zero means
    /// this turn is not a retry.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub retry_of: u32,
    /// The first thing the person asked in this turn, folded to one line.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prompt: String,
    /// What the turn answered, folded to a few lines.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub response: String,
    /// Full first prompt, kept off the snapshot wire for the host retry path.
    #[serde(skip)]
    pub raw_prompt: String,
    #[serde(skip)]
    pub attachments: Vec<Value>,
    #[serde(skip)]
    pub plan: bool,
    /// Closed by `turn/end` or a session end even when status was not rewritten.
    #[serde(skip)]
    pub open: bool,
}

/// What retrying the newest turn needs: its prompt, attempt and completion.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RetryTurn {
    pub number: u32,
    pub attempt: u32,
    /// Empty while the turn is open, and for a row that recorded no reason.
    pub end_reason: String,
    /// The first user message of the turn. Steering rows also carry this type
    /// and must not replace the question the turn was opened with.
    pub text: String,
    /// Attachment references copied from that row.
    pub attachments: Vec<Value>,
    /// `user/message.plan`: a retry of a read-only turn must stay read-only.
    pub plan: bool,
    pub open: bool,
}

/// One approval decision retained by the fold for turn summaries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApprovalDecisionRecord {
    pub approval_id: String,
    pub call_id: String,
    pub tool: String,
    pub target: String,
    pub reason: String,
    pub decision: String,
    pub turn: u32,
    pub seq: u64,
}

/// One line of preview: text blocks space-joined, runs of whitespace collapsed,
/// clipped on a character boundary with `…` when it did not fit.
pub fn preview(text: &str, limit: usize) -> String {
    if limit == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut truncated = false;
    for word in text.split_whitespace() {
        let used = out.chars().count();
        let gap = usize::from(!out.is_empty());
        if used + gap >= limit {
            truncated = true;
            break;
        }
        let room = limit - used - gap;
        if gap == 1 {
            out.push(' ');
        }
        let mut chars = word.chars();
        for ch in chars.by_ref().take(room) {
            out.push(ch);
        }
        if chars.next().is_some() {
            truncated = true;
            break;
        }
    }
    if truncated {
        let keep: String = out.chars().take(limit.saturating_sub(1)).collect();
        return format!("{}…", keep.trim_end());
    }
    out
}

/// Reasons that mean the turn did not finish normally.
pub fn is_abort_reason(reason: &str) -> bool {
    matches!(
        reason.trim().to_ascii_lowercase().as_str(),
        "abort"
            | "aborted"
            | "cancel"
            | "cancelled"
            | "canceled"
            | "error"
            | "failed"
            | "timeout"
            | "interrupt"
            | "interrupted"
    )
}

/// The one turn/approval state machine shared by the full projection, the
/// runtime read model and turn facts.
#[derive(Debug, Clone, Default)]
pub struct SessionFold {
    pub turns: Vec<Turn>,
    turn_index: HashMap<u32, usize>,
    draft: String,
    pub pending: HashMap<String, Approval>,
    pub answered: HashSet<String>,
    /// Decisions in log order, for turn summaries.
    pub decisions: Vec<ApprovalDecisionRecord>,
    /// Usage parts grouped by the turn number on the message event.
    pub usage_by_turn: HashMap<u32, Vec<UsageRecord>>,
    pub turn_open: bool,
    pub running: u32,
    pub turn_steps: u32,
}

impl SessionFold {
    pub fn turn_count(&self) -> u32 {
        self.turns.len() as u32
    }

    pub fn max_turn(&self) -> u32 {
        self.turns.iter().map(|turn| turn.number).max().unwrap_or(0)
    }

    pub fn last_turn(&self) -> Option<RetryTurn> {
        self.turns.last().map(|turn| RetryTurn {
            number: turn.number,
            attempt: turn.attempt,
            end_reason: turn.end_reason.clone(),
            text: turn.raw_prompt.clone(),
            attachments: turn.attachments.clone(),
            plan: turn.plan,
            open: turn.open,
        })
    }

    pub fn pending_sorted(&self) -> Vec<Approval> {
        let mut approvals: Vec<Approval> = self.pending.values().cloned().collect();
        approvals.sort_by_key(|approval| approval.seq);
        approvals
    }

    /// Apply a row lossily, for readers that never fail on a malformed payload.
    pub fn observe(&mut self, event: &Event) {
        match event.typ.as_str() {
            "session/end" => self.close_open(),
            "turn/start" => {
                let fields = turn_start(event);
                self.start_turn(event, fields.number, fields.attempt, fields.retry_of());
            }
            "turn/end" => self.end_turn(event, &turn_end(event).reason),
            "step/start" => self.step_start(event),
            "user/message" => {
                let message = user_message(event);
                let text = message.text();
                self.user_message(event, &text, message.steering, message.plan, message.attachments);
            }
            "assistant/message" => {
                let message = user_message(event);
                let text = message.text();
                self.assistant_message(event, &text);
            }
            "approval/request" => {
                let fields = approval_request(event);
                self.add_approval(fields.into_approval(event));
            }
            "approval/decision" => {
                let fields = approval_decision(event);
                self.decide(event, &fields.id(), &fields.call_id(), &fields.decision);
            }
            _ => {}
        }
    }

    pub fn start_turn(&mut self, event: &Event, number: u32, attempt: u32, retry_of: u32) {
        // A missing turn number means "the next one". Raise it above the last
        // explicit number as well: payload numbers may be sparse, and reusing a
        // number would merge two turns into one in `turn_index`.
        let number = if number == 0 {
            let next = self.turns.len() as u32 + 1;
            match self.turns.last() {
                Some(last) => next.max(last.number.saturating_add(1)),
                None => next,
            }
        } else {
            number
        };
        if let Some(&index) = self.turn_index.get(&number) {
            // A repeated turn/start is not a second turn: fill in a missing
            // start seq but keep the first one authoritative.
            if self.turns[index].start_seq == 0 {
                self.turns[index].start_seq = event.seq;
            }
            if self.turns[index].attempt == 0 {
                self.turns[index].attempt = attempt;
            }
            if self.turns[index].retry_of == 0 {
                self.turns[index].retry_of = retry_of;
            }
            self.turns[index].open = true;
        } else {
            let index = self.turns.len();
            self.draft.clear();
            self.turns.push(Turn {
                number,
                status: TURN_RUNNING.to_string(),
                steps: 0,
                start_seq: event.seq,
                attempt,
                retry_of,
                open: true,
                ..Turn::default()
            });
            self.turn_index.insert(number, index);
        }
        self.turn_open = true;
        self.running = number;
        self.turn_steps = 0;
    }

    pub fn step_start(&mut self, event: &Event) {
        if event.turn != 0 && event.turn == self.running {
            self.turn_steps = self.turn_steps.saturating_add(1);
        }
    }

    pub fn end_turn(&mut self, event: &Event, reason: &str) {
        let status = if is_abort_reason(reason) {
            TURN_ABORTED
        } else {
            TURN_COMPLETE
        };
        let index = self.turn_index.get(&event.turn).copied().or_else(|| {
            self.turns
                .iter()
                .rposition(|turn| turn.status == TURN_RUNNING)
        });
        let index = match index {
            Some(index) => index,
            None => {
                // A turn/end without turn/start is repaired rather than
                // dropped.
                self.start_turn(event, event.turn, 0, 0);
                self.turns.len() - 1
            }
        };
        let turn = &mut self.turns[index];
        turn.status = status.to_string();
        turn.end_seq = event.seq;
        turn.end_reason = reason.to_string();
        turn.open = false;
        if !self.draft.is_empty() && turn.response.is_empty() {
            turn.response = std::mem::take(&mut self.draft);
        }
        self.draft.clear();
        if event.turn == self.running || self.running == 0 {
            self.turn_open = false;
            self.running = 0;
            self.turn_steps = 0;
        }
    }

    pub fn close_open(&mut self) {
        self.turn_open = false;
        if let Some(turn) = self.turns.last_mut() {
            turn.open = false;
        }
    }

    pub fn clear_pending_for_turn(&mut self, turn: u32) {
        if turn != 0 {
            self.pending.retain(|_, approval| approval.turn != turn);
        }
    }

    pub fn user_message(
        &mut self,
        event: &Event,
        text: &str,
        steering: bool,
        plan: bool,
        attachments: Vec<Value>,
    ) {
        let Some(&index) = self.turn_index.get(&event.turn) else {
            return;
        };
        let turn = &mut self.turns[index];
        if !steering && turn.raw_prompt.is_empty() {
            turn.raw_prompt = text.to_string();
            turn.attachments = attachments;
            turn.plan = plan;
        }
        if turn.prompt.is_empty() && !steering {
            let line = preview(text, PROMPT_PREVIEW_CHARS);
            if !line.is_empty() {
                turn.prompt = line;
            }
        }
    }

    pub fn assistant_message(&mut self, event: &Event, text: &str) {
        if let Some(usage) = message_usage(event.payload.as_ref()) {
            self.usage_by_turn
                .entry(event.turn)
                .or_default()
                .push(usage);
        }
        if let Some(&index) = self.turn_index.get(&event.turn) {
            self.turns[index].steps += 1;
        }
        let line = preview(text, RESPONSE_PREVIEW_CHARS);
        if !line.is_empty() {
            self.draft = line;
        }
    }

    pub fn add_approval(&mut self, approval: Approval) {
        if self.answered.contains(&approval.id) || self.pending.contains_key(&approval.id) {
            return;
        }
        self.pending.insert(approval.id.clone(), approval);
    }

    pub fn decide(&mut self, event: &Event, id: &str, call_id: &str, decision: &str) {
        if !id.is_empty() {
            self.answered.insert(id.to_string());
            if let Some(approval) = self.pending.remove(id) {
                self.record_decision(event, &approval, decision);
            } else {
                self.record_missing_decision(event, id, call_id, decision, 0);
            }
            return;
        }
        if !call_id.is_empty() {
            let ids: Vec<String> = self
                .pending
                .values()
                .filter(|approval| approval.call_id == call_id)
                .map(|approval| approval.id.clone())
                .collect();
            if ids.is_empty() {
                self.record_missing_decision(event, "", call_id, decision, 0);
            } else {
                for id in ids {
                    if let Some(approval) = self.pending.remove(&id) {
                        self.record_decision(event, &approval, decision);
                    }
                }
            }
            return;
        }
        self.record_missing_decision(event, "", "", decision, 0);
    }

    fn record_decision(&mut self, event: &Event, approval: &Approval, decision: &str) {
        let turn = if event.turn != 0 {
            event.turn
        } else {
            approval.turn
        };
        self.decisions.push(ApprovalDecisionRecord {
            approval_id: approval.id.clone(),
            call_id: approval.call_id.clone(),
            tool: approval.tool.clone(),
            target: approval.target.clone(),
            reason: approval.reason.clone().unwrap_or_default(),
            decision: decision.to_string(),
            turn,
            seq: event.seq,
        });
    }

    fn record_missing_decision(
        &mut self,
        event: &Event,
        id: &str,
        call_id: &str,
        decision: &str,
        fallback_turn: u32,
    ) {
        let turn = if event.turn != 0 {
            event.turn
        } else {
            fallback_turn
        };
        self.decisions.push(ApprovalDecisionRecord {
            approval_id: id.to_string(),
            call_id: call_id.to_string(),
            tool: String::new(),
            target: String::new(),
            reason: String::new(),
            decision: decision.to_string(),
            turn,
            seq: event.seq,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_core::EventType;
    use serde_json::json;

    #[test]
    fn usage_accepts_camel_and_legacy_snake_names() {
        let camel = usage_record(&json!({
            "inputTokens": 10,
            "outputTokens": 2,
            "uncachedInputTokens": 6
        }))
        .expect("camel");
        assert_eq!(camel.input_tokens, 10);
        assert_eq!(camel.output_tokens, 2);
        assert_eq!(camel.uncached_input_tokens, Some(6));
        let legacy = usage_record(&json!({
            "prompt_tokens": 7,
            "completion_tokens": 3
        }))
        .expect("legacy");
        assert_eq!(legacy.input_tokens, 7);
        assert_eq!(legacy.output_tokens, 3);
        assert_eq!(legacy.uncached_input_tokens, None);
    }

    #[test]
    fn an_approval_row_carries_host_fields_and_aliases() {
        let mut event = Event::new("s1", EventType::APPROVAL_REQUEST, Some(json!({
            "approvalId": "a1",
            "callId": "c1",
            "tool": "fs_write",
            "args": {"path": "src/main.rs"},
            "reason": "write outside workspace",
            "timeoutMs": 5000
        })));
        event.seq = 9;
        let fields = approval_request(&event);
        let approval = fields.into_approval(&event);
        assert_eq!(approval.id, "a1");
        assert_eq!(approval.call_id, "c1");
        assert_eq!(approval.tool, "fs_write");
        assert_eq!(approval.args.as_ref().and_then(|v| v.get("path")).and_then(Value::as_str), Some("src/main.rs"));
        assert_eq!(approval.reason.as_deref(), Some("write outside workspace"));
        assert_eq!(approval.timeout_ms, 5000);
    }
}


#[cfg(test)]
mod session_fold_tests {
    use super::*;
    use agent_core::EventType;
    use serde_json::json;

    fn event(seq: u64, typ: EventType, turn: u32, payload: Value) -> Event {
        let mut event = Event::new("s1", typ, Some(payload));
        event.seq = seq;
        event.turn = turn;
        event
    }

    #[test]
    fn one_fold_carries_turns_usage_and_approval_decisions() {
        let mut fold = SessionFold::default();
        fold.observe(&event(1, EventType::TURN_START, 1, json!({"number": 1, "attempt": 2})));
        fold.observe(&event(2, EventType::USER_MESSAGE, 1, json!({"text": " first  question "})));
        fold.observe(&event(
            3,
            EventType::ASSISTANT_MESSAGE,
            1,
            json!({"text": "answer", "usage": {"inputTokens": 4, "outputTokens": 2}}),
        ));
        fold.observe(&event(
            4,
            EventType::APPROVAL_REQUEST,
            1,
            json!({"approvalId": "a1", "callId": "c1", "tool": "shell", "args": {"cmd": "ls"}}),
        ));
        fold.observe(&event(5, EventType::APPROVAL_DECISION, 1, json!({"approvalId": "a1", "decision": "allow"})));
        fold.observe(&event(6, EventType::TURN_END, 1, json!({"reason": "complete"})));

        assert_eq!(fold.turn_count(), 1);
        assert_eq!(fold.max_turn(), 1);
        assert_eq!(fold.turns[0].prompt, "first question");
        assert_eq!(fold.turns[0].response, "answer");
        assert_eq!(fold.turns[0].attempt, 2);
        assert_eq!(fold.turns[0].status, TURN_COMPLETE);
        assert!(fold.pending.is_empty());
        assert_eq!(fold.usage_by_turn.get(&1).map(Vec::len), Some(1));
        assert_eq!(fold.decisions.len(), 1);
        assert_eq!(fold.decisions[0].call_id, "c1");
        assert_eq!(fold.decisions[0].tool, "shell");
        assert_eq!(fold.decisions[0].target, "ls");
        let retry = fold.last_turn().expect("retry turn");
        assert_eq!(retry.text, " first  question ");
        assert!(!retry.open);
    }
}
