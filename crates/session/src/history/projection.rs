//! Folding an event log into the state a view renders.
//!
//! The projection is deliberately forgiving in one direction and strict in the
//! other: an unknown *event type* is counted and skipped (a newer writer may
//! know more than this build), while a malformed payload of a *known* type is
//! an error (the event was supposed to be understandable, so guessing would
//! silently change the state). Duplicate seqs are ignored rather than refused:
//! replaying a log twice is a supported recovery path.

use std::collections::HashMap;

use agent_evolution_core::{Error, ErrorKind, Event, Result};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const TURN_RUNNING: &str = "running";
pub const TURN_COMPLETE: &str = "complete";
pub const TURN_ABORTED: &str = "aborted";

pub const MESSAGE_USER: &str = "user";
pub const MESSAGE_ASSISTANT: &str = "assistant";
pub const MESSAGE_TOOL: &str = "tool";
pub const MESSAGE_SUMMARY: &str = "summary";
pub const MESSAGE_ERROR: &str = "error";

pub const CALL_PENDING: &str = "pending";
pub const CALL_OK: &str = "ok";
pub const CALL_ERROR: &str = "error";

fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

fn is_zero_u64(value: &u64) -> bool {
    *value == 0
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// One message in the visible transcript. `tool_calls` is only populated for
/// assistant messages: it is what the model asked to run, before the result
/// arrives as a separate tool message.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub kind: String,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub turn: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub step: u32,
    pub seq: u64,
    pub ts: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub call_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_error: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<AssistantCall>,
    /// Attachments named by this message: metadata only, never the bytes.
    ///
    /// The bodies live in the blob store and are fetched on demand. Carrying
    /// them here would make every log read pay for them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    /// The event seq this message answers, when the writer recorded one
    /// (`quoteSeq`, events-v1 §4.0.30). `None` means the message stands alone;
    /// the projection does not resolve the seq to a text, because the reader
    /// that wants the quotation already has the whole log.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote_seq: Option<u64>,
    /// Structured details the writer recorded for this message. Only
    /// `tool/result` currently carries any: the loop needs `meta.imagePath` on
    /// the next turn to re-read an image a tool already fetched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<Value>,
}

/// One attachment as the projection sees it: what it is called, how big it is,
/// and — for references the sender named rather than uploaded — where it points.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Attachment {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    #[serde(
        rename = "mediaType",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub media_type: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub bytes: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AssistantCall {
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<Value>,
}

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
    ///
    /// A preview, not the message: it exists so a rail can list turns without
    /// loading every event, and it is bounded by [`PROMPT_PREVIEW_CHARS`]. The
    /// message itself stays the only copy of the text. Empty means the turn has
    /// no human prompt yet, or its prompt was blank; skipped when empty so a
    /// log folded before previews existed keeps its bytes.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prompt: String,
    /// What the turn answered, folded to a few lines.
    ///
    /// Committed at `turn/end` from the newest text-bearing `assistant/message`,
    /// so a turn that is still running advertises no answer. Bounded by
    /// [`RESPONSE_PREVIEW_CHARS`] for the same reason as [`Turn::prompt`].
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub response: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub call_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub turn: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub step: u32,
    pub seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<Value>,
    pub status: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub output: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error_code: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub orphan: bool,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub result_seq: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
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
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Counters {
    pub turns: usize,
    pub steps: usize,
    pub messages: usize,
    pub tool_calls: usize,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
    pub skipped: usize,
    pub duplicates: usize,
}

/// The folded state. Serialization order is the struct order; golden tests
/// compare canonical bytes, so key order in this declaration is not the
/// contract, the member set and values are.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub session_id: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub profile: String,
    /// The workbench (capability pack) in force, folded from
    /// `session/start.workbench` and then every `workbench/switch` in order.
    ///
    /// Empty means *not recorded*, never "general": a log written before
    /// workbenches existed must not be reported as running a pack it never
    /// named. The default belongs to the process that starts the next turn.
    /// Skipped when empty so every golden snapshot taken before this member
    /// existed keeps its bytes.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub workbench: String,
    /// The approval mode in force, folded from `session/start.approve` and then
    /// every `session/approve` in order. Empty means the log recorded none; the
    /// process that starts the next turn decides. Skipped when empty so every
    /// golden snapshot taken before this member existed keeps its bytes.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub approve: String,
    /// The sandbox mode in force, folded from `session/start.sandbox` and then
    /// every `sandbox/mode` in order. Empty means the log recorded none; the
    /// process that starts the next turn decides. Skipped when empty so every
    /// golden snapshot taken before this member existed keeps its bytes.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sandbox: String,
    /// Whether plan mode was in force, folded from every `plan/mode` in order.
    ///
    /// `None` means *never recorded*, which is not the same as `Some(false)`: a
    /// log written before this row existed cannot be said to have turned plan
    /// mode off, and the process that starts the next turn decides. Skipped when
    /// absent so every golden snapshot taken before this member existed keeps
    /// its bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<bool>,
    /// The title the operator gave this session, from the **last**
    /// `session/renamed` row (events-v1 §4.0.18).
    ///
    /// Empty means *never renamed*, not "untitled": a session that was never
    /// renamed keeps the title folded from its first `user/message`, and that
    /// fold belongs to the server (it needs the 60-character clipping rule and
    /// the request's own view of the log). Storing "the renamed title" here and
    /// letting the server fall back keeps the two kinds of title apart instead
    /// of pretending a derived one was written down.
    ///
    /// Skipped when empty so every golden snapshot taken before this member
    /// existed keeps its bytes.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub renamed_to: String,
    /// The title the model proposed, from the **last** `session/titled` row
    /// (events-v1 §4.0.28). Kept apart from [`Snapshot::renamed_to`] because
    /// a guess and a human decision are different facts; readers resolve the
    /// precedence (rename wins) in one place, `history::view`.
    ///
    /// Skipped when empty so every golden snapshot taken before this member
    /// existed keeps its bytes.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub titled: String,
    /// What the model said each turn amounted to, one entry per turn, folded
    /// from `turn/outline` rows (events-v1 §4.0.29).
    ///
    /// This is deliberately not a re-derivation of the transcript: `trace`
    /// already projects what happened, and this is the model's sentence about
    /// it. Keeping both, labelled by event type, is what lets a reader tell a
    /// claim from a record.
    ///
    /// Skipped when empty so every golden snapshot taken before this member
    /// existed keeps its bytes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outlines: Vec<TurnOutline>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cwd: String,
    pub ended: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub end_reason: String,
    pub last_seq: u64,
    pub turns: Vec<Turn>,
    pub messages: Vec<Message>,
    pub tool_calls: Vec<ToolCall>,
    pub pending_approvals: Vec<Approval>,
    pub counters: Counters,
}

/// One turn's model-written summary. `turn` is the number the writer put in the
/// payload, or the row's own turn when the payload left it zero.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TurnOutline {
    pub turn: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<String>,
}

/// Characters a turn's prompt preview may spend. One rail line at the sizes the
/// client uses; the ASCII worst case is included.
pub const PROMPT_PREVIEW_CHARS: usize = 50;

/// Characters a turn's response preview may spend: three rail lines.
pub const RESPONSE_PREVIEW_CHARS: usize = 120;

/// One line of preview: text blocks space-joined, runs of whitespace collapsed,
/// clipped on a character boundary with `…` when it did not fit.
///
/// A fold runs on every message, so a multi-megabyte block must not be copied
/// whole for a 50-character result: the take is bounded before any allocation.
fn preview(text: &str, limit: usize) -> String {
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
        // Spend the last character on the ellipsis, so the result still fits
        // the budget the caller sized for. Trailing space before `…` reads as a
        // typo, so it is trimmed.
        let keep: String = out.chars().take(limit.saturating_sub(1)).collect();
        return format!("{}…", keep.trim_end());
    }
    out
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

/// `plan/mode` (events-v1 §4.0.36). `from` is the transition; `active` is the
/// state, and it is the only member folded.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct PlanModePayload {
    active: bool,
}

/// `model/selection` (events-v1 §4.0.35). `from` is the transition and is not
/// kept, for the same reason the switches above drop theirs.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ModelSelectionPayload {
    model: String,
}

/// `workbench/switch` (events-v1 §4.0.14). Only `workbench` is folded: `from`
/// is there for a reader that wants to show the transition, and a projection
/// that stored it would have to decide which of two rows' `from` to keep.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct WorkbenchSwitchPayload {
    workbench: String,
}

/// `session/approve` (events-v1 §4.0.20). Same split as the pack switch: only
/// the mode now in force is folded; `from` belongs to the transition.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct SessionApprovePayload {
    approve: String,
}

/// `sandbox/mode` (events-v1 §4.0.23). Same split: only the mode now in force.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct SandboxModePayload {
    sandbox: String,
}

/// `session/renamed` (events-v1 §4.0.18).
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct SessionRenamedPayload {
    title: String,
}

/// `session/titled` (events-v1 §4.0.28). `model` and `usage` are accounting,
/// not part of the fold: the row says who guessed, not what the guess is worth.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct SessionTitledPayload {
    title: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TurnOutlinePayload {
    turn: u32,
    points: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct MessagePayload {
    text: String,
    content: String,
    model: String,
    usage: Option<UsagePayload>,
    /// The references the writer put in the payload. A log written before
    /// attachments existed has none, which is why this is `default`.
    attachments: Vec<Attachment>,
    /// The event this message answers. A log written before quoting existed
    /// has none, which is why this is `default`.
    #[serde(rename = "quoteSeq")]
    quote_seq: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct UsagePayload {
    #[serde(rename = "inputTokens")]
    input_tokens_camel: i64,
    #[serde(rename = "outputTokens")]
    output_tokens_camel: i64,
    prompt_tokens: i64,
    completion_tokens: i64,
    input_tokens: i64,
    output_tokens: i64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TurnStartPayload {
    number: u32,
    attempt: u32,
    #[serde(rename = "retryOf")]
    retry_of_camel: u32,
    #[serde(rename = "retry_of")]
    retry_of_snake: u32,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TurnEndPayload {
    reason: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ToolCallPayload {
    #[serde(rename = "callId")]
    call_id_camel: String,
    #[serde(rename = "call_id")]
    call_id_snake: String,
    id: String,
    name: String,
    #[serde(rename = "tool")]
    tool_name: String,
    args: Option<Value>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ToolResultPayload {
    #[serde(rename = "callId")]
    call_id_camel: String,
    #[serde(rename = "call_id")]
    call_id_snake: String,
    id: String,
    ok: Option<bool>,
    output: String,
    text: String,
    content: String,
    error: String,
    #[serde(rename = "error_code")]
    error_code_snake: String,
    code: String,
    /// Structured details the writer put on the event. Read back so a later
    /// turn can find, for example, the path a `read_image` call returned
    /// without re-parsing the whole log line.
    meta: Option<Value>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ApprovalRequestPayload {
    #[serde(rename = "approvalId")]
    approval_id_camel: String,
    #[serde(rename = "approval_id")]
    approval_id_snake: String,
    id: String,
    #[serde(rename = "callId")]
    call_id_camel: String,
    #[serde(rename = "call_id")]
    call_id_snake: String,
    kind: String,
    title: String,
    detail: String,
    reason: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ApprovalDecisionPayload {
    #[serde(rename = "approvalId")]
    approval_id_camel: String,
    #[serde(rename = "approval_id")]
    approval_id_snake: String,
    id: String,
    #[serde(rename = "callId")]
    call_id_camel: String,
    #[serde(rename = "call_id")]
    call_id_snake: String,
    decision: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct CompactionPayload {
    text: String,
    summary: String,
    replaces: Option<CompactionRange>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct CompactionRange {
    from: u64,
    to: u64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct PrunePayload {
    items: Vec<PruneItem>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct PruneItem {
    seq: u64,
    #[serde(rename = "callId")]
    call_id: String,
    output: String,
    #[serde(rename = "bytesBefore")]
    bytes_before: u64,
    #[serde(rename = "bytesAfter")]
    bytes_after: u64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ErrorPayload {
    message: String,
    error: String,
}

/// Fold state so far. `apply` is the only mutator; `snapshot` is a deep copy so
/// callers cannot accidentally share the internal vectors.
#[derive(Default)]
pub struct Projection {
    skipped: usize,
    duplicates: usize,
    last_seq: u64,
    session_id: String,
    model: String,
    profile: String,
    workbench: String,
    approve: String,
    sandbox: String,
    plan: Option<bool>,
    renamed_to: String,
    titled: String,
    outlines: Vec<TurnOutline>,
    /// The newest text-bearing assistant message of the open turn. Held here,
    /// not on the turn, until `turn/end`: a running turn advertising an answer
    /// it may still revise would make a rail flicker.
    draft: String,
    cwd: String,
    ended: bool,
    end_reason: String,
    turns: Vec<Turn>,
    turn_index: HashMap<u32, usize>,
    messages: Vec<Message>,
    tool_calls: Vec<ToolCall>,
    call_index: HashMap<String, usize>,
    pending_approvals: Vec<Approval>,
    approval_index: HashMap<String, usize>,
    steps: usize,
    prompt_tokens: i64,
    completion_tokens: i64,
}

impl Projection {
    pub fn new() -> Projection {
        Projection::default()
    }

    /// Fold a whole log. Convenience for callers that already have the events
    /// in memory (fork validation, tests).
    pub fn fold(events: &[Event]) -> Result<Projection> {
        let mut projection = Projection::new();
        for event in events {
            projection.apply(event)?;
        }
        Ok(projection)
    }

    /// Fold a log straight to the renderable snapshot. This is the common
    /// read path; `fold` remains available when the intermediate projection's
    /// counters are needed.
    pub fn project(events: &[Event]) -> Result<Snapshot> {
        Ok(Projection::fold(events)?.into_snapshot())
    }

    /// Fold a store's log straight into a snapshot.
    ///
    /// The store reads one line at a time and hands each `Event` to `apply`;
    /// nothing keeps the parsed events alive after the callback returns. This
    /// is the product resume path: `Store::read_from` used to load the whole
    /// file, and `EventLog::read_all` then cloned every event before
    /// `Projection::project` even started folding.
    pub fn from_store(store: &crate::store::Store) -> Result<Snapshot> {
        let mut projection = Projection::new();
        store.read_from(0, |event| projection.apply(event))?;
        Ok(projection.into_snapshot())
    }

    pub fn apply(&mut self, event: &Event) -> Result<()> {
        // A duplicated seq is what a replay of the same log looks like. It is
        // not corruption; applying it twice would double every counter and
        // append every message again.
        if event.seq != 0 && event.seq <= self.last_seq {
            self.duplicates += 1;
            return Ok(());
        }
        if event.seq != 0 {
            self.last_seq = event.seq;
        }
        match event.typ.as_str() {
            "session/start" | "session/renamed" | "session/titled" | "session/end"
            | "workbench/switch" | "session/approve" | "sandbox/mode" | "model/selection"
            | "plan/mode" => self.apply_session_event(event),
            // Rows this projection understands and deliberately folds into
            // nothing. `system/message` describes one run's prompt body and
            // `developer/message` explains a tool-set change the header row and
            // the call rows already carry; keeping either in the snapshot would
            // mean inventing a place for a per-run echo. They are not counted as
            // skipped: skipped means "a type this build cannot interpret".
            "system/message" | "developer/message" => Ok(()),
            "turn/start" | "turn/end" | "turn/outline" => self.apply_turn_event(event),
            "user/message" | "assistant/message" => self.apply_message_event(event),
            "tool/call" | "tool/result" => self.apply_tool_event(event),
            "approval/request" | "approval/decision" => self.apply_approval_event(event),
            "compaction/summary" => self.apply_compaction_event(event),
            "compaction/prune" => self.apply_prune_event(event),
            "error" => self.apply_error_event(event),
            _ => {
                // Forward compatibility includes types this build knows in the
                // envelope but has no fold rule for (step/start, step/end,
                // llm/call): they are counted as skipped, exactly like a type
                // from a newer writer, because the projection cannot claim to
                // have understood them.
                self.skipped += 1;
                Ok(())
            }
        }
    }

    fn apply_session_event(&mut self, event: &Event) -> Result<()> {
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
                    self.cwd = payload.workspace;
                } else if !payload.cwd.is_empty() {
                    self.cwd = payload.cwd;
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
            // `model/selection` (events-v1 §4.0.35). Only the model now in
            // force is folded; `from` belongs to the transition, exactly as the
            // pack and approve switches treat theirs.
            "model/selection" => {
                let payload: ModelSelectionPayload = decode(event)?;
                if !payload.model.is_empty() {
                    self.model = payload.model;
                }
            }
            // `plan/mode` (events-v1 §4.0.36). The flag itself is what a replay
            // needs; `from` is the transition and is dropped like the others.
            "plan/mode" => {
                let payload: PlanModePayload = decode(event)?;
                self.plan = Some(payload.active);
            }
            "session/renamed" => {
                let payload: SessionRenamedPayload = decode(event)?;
                // The last rename wins. An empty title is refused by the writer
                // (the contract requires one), so an empty one here is a row
                // that cannot name anything: keep the title we already have
                // rather than erasing a real name with a blank.
                if !payload.title.is_empty() {
                    self.renamed_to = payload.title;
                }
            }
            "session/titled" => {
                let payload: SessionTitledPayload = decode(event)?;
                // Last one wins, same rule as a rename: the newest statement
                // about the name is the one in force. An empty title is refused
                // by the writer, so it cannot erase a name here either.
                if !payload.title.is_empty() {
                    self.titled = payload.title;
                }
            }
            "workbench/switch" => {
                let payload: WorkbenchSwitchPayload = decode(event)?;
                // The last row wins. An empty slug is not a slug (the contract
                // requires non empty), so it is ignored rather than erasing the
                // pack the session really is running.
                if !payload.workbench.is_empty() {
                    self.workbench = payload.workbench;
                }
            }
            "session/approve" => {
                let payload: SessionApprovePayload = decode(event)?;
                // The last row wins. An empty value is not a mode, so it is
                // ignored instead of erasing the decision already in force.
                if !payload.approve.is_empty() {
                    self.approve = payload.approve;
                }
            }
            "sandbox/mode" => {
                let payload: SandboxModePayload = decode(event)?;
                // Same rule as the approval row: an empty value names no
                // containment, so it must not erase the one in force.
                if !payload.sandbox.is_empty() {
                    self.sandbox = payload.sandbox;
                }
            }
            "session/end" => {
                let payload: TurnEndPayload = decode(event)?;
                self.ended = true;
                self.end_reason = payload.reason;
            }
            _ => {}
        }
        Ok(())
    }

    fn apply_turn_event(&mut self, event: &Event) -> Result<()> {
        match event.typ.as_str() {
            "turn/start" => {
                let payload: TurnStartPayload = decode(event)?;
                let retry_of = if payload.retry_of_camel != 0 {
                    payload.retry_of_camel
                } else {
                    payload.retry_of_snake
                };
                self.start_turn(event, payload.number, payload.attempt, retry_of);
            }
            "turn/end" => {
                let payload: TurnEndPayload = decode(event)?;
                self.end_turn(event, &payload.reason);
            }
            "turn/outline" => {
                let payload: TurnOutlinePayload = decode(event)?;
                // A row with no points says nothing, so it is counted as
                // skipped rather than stored as an empty claim.
                if payload.points.is_empty() {
                    self.skipped += 1;
                    return Ok(());
                }
                let turn = if payload.turn == 0 {
                    event.turn
                } else {
                    payload.turn
                };
                // The newest statement about a turn is the one in force, the
                // same rule a rename and a title follow. Re-writing a turn
                // replaces its entry instead of appending a second opinion.
                let outline = TurnOutline {
                    turn,
                    points: payload.points,
                };
                match self.outlines.iter_mut().find(|o| o.turn == turn) {
                    Some(slot) => *slot = outline,
                    None => self.outlines.push(outline),
                }
                self.outlines.sort_by_key(|o| o.turn);
            }
            _ => {}
        }
        Ok(())
    }

    fn apply_message_event(&mut self, event: &Event) -> Result<()> {
        match event.typ.as_str() {
            "user/message" => {
                let payload: MessagePayload = decode(event)?;
                let text = take_first_non_empty([payload.text, payload.content]);
                // The first non-blank human message names the turn. A steering
                // message later in the same turn does not overwrite it: the rail
                // lists what the turn was opened to do.
                if let Some(&index) = self.turn_index.get(&event.turn) {
                    if self.turns[index].prompt.is_empty() {
                        let line = preview(&text, PROMPT_PREVIEW_CHARS);
                        if !line.is_empty() {
                            self.turns[index].prompt = line;
                        }
                    }
                }
                self.push_message(Message {
                    kind: MESSAGE_USER.to_string(),
                    turn: event.turn,
                    step: event.step,
                    seq: event.seq,
                    ts: event.ts,
                    text,
                    attachments: payload.attachments,
                    quote_seq: payload.quote_seq,
                    ..Message::default()
                });
            }
            "assistant/message" => {
                let payload: MessagePayload = decode(event)?;
                self.steps += 1;
                if let Some(&index) = self.turn_index.get(&event.turn) {
                    self.turns[index].steps += 1;
                }
                if let Some(usage) = &payload.usage {
                    self.prompt_tokens += first_non_zero(&[
                        usage.input_tokens_camel,
                        usage.prompt_tokens,
                        usage.input_tokens,
                    ]);
                    self.completion_tokens += first_non_zero(&[
                        usage.output_tokens_camel,
                        usage.completion_tokens,
                        usage.output_tokens,
                    ]);
                }
                if !payload.model.is_empty() {
                    self.model = payload.model;
                }
                let text = take_first_non_empty([payload.text, payload.content]);
                // The newest text-bearing message wins; `turn/end` commits it.
                let line = preview(&text, RESPONSE_PREVIEW_CHARS);
                if !line.is_empty() {
                    self.draft = line;
                }
                self.push_message(Message {
                    kind: MESSAGE_ASSISTANT.to_string(),
                    turn: event.turn,
                    step: event.step,
                    seq: event.seq,
                    ts: event.ts,
                    text,
                    ..Message::default()
                });
            }
            _ => {}
        }
        Ok(())
    }

    fn apply_tool_event(&mut self, event: &Event) -> Result<()> {
        match event.typ.as_str() {
            "tool/call" => self.apply_tool_call(event),
            "tool/result" => self.apply_tool_result(event),
            _ => Ok(()),
        }
    }

    fn apply_tool_call(&mut self, event: &Event) -> Result<()> {
        let payload: ToolCallPayload = decode(event)?;
        let call_id = Self::call_id_of(
            [payload.call_id_camel, payload.call_id_snake, payload.id],
            event.seq,
        );
        if self.call_index.contains_key(&call_id) {
            return Ok(());
        }
        let name = take_first_non_empty([payload.name, payload.tool_name]);
        let index = self.tool_calls.len();
        self.tool_calls.push(ToolCall {
            call_id: call_id.clone(),
            name: name.clone(),
            turn: event.turn,
            step: event.step,
            seq: event.seq,
            args: payload.args.clone(),
            status: CALL_PENDING.to_string(),
            ..ToolCall::default()
        });
        self.call_index.insert(call_id.clone(), index);
        self.attach_call(&call_id, &name, payload.args, event.turn, event.step);
        Ok(())
    }

    fn apply_tool_result(&mut self, event: &Event) -> Result<()> {
        let payload: ToolResultPayload = decode(event)?;
        let call_id = Self::call_id_of(
            [payload.call_id_camel, payload.call_id_snake, payload.id],
            event.seq,
        );
        let error_code = take_first_non_empty([payload.error_code_snake, payload.code]);
        let status =
            if !error_code.is_empty() || !payload.error.is_empty() || payload.ok == Some(false) {
                CALL_ERROR
            } else {
                CALL_OK
            };
        let mut output = take_first_non_empty([payload.output, payload.text, payload.content]);
        if output.is_empty() && status == CALL_ERROR {
            output = payload.error;
        }
        let is_error = status == CALL_ERROR;
        if let Some(&index) = self.call_index.get(&call_id) {
            let call = &mut self.tool_calls[index];
            call.status = status.to_string();
            call.output = output.clone();
            call.error_code = error_code;
            call.result_seq = event.seq;
            let name = call.name.clone();
            self.push_message(Message {
                kind: MESSAGE_TOOL.to_string(),
                turn: event.turn,
                step: event.step,
                seq: event.seq,
                ts: event.ts,
                text: output,
                call_id,
                name,
                is_error,
                meta: payload.meta,
                ..Message::default()
            });
        } else {
            // A result without its call is still shown. Hiding it would make
            // "the tool ran but the log lost the request" indistinguishable
            // from "nothing happened".
            let index = self.tool_calls.len();
            self.tool_calls.push(ToolCall {
                call_id: call_id.clone(),
                name: String::new(),
                turn: event.turn,
                step: event.step,
                seq: event.seq,
                status: status.to_string(),
                output: output.clone(),
                error_code,
                orphan: true,
                result_seq: event.seq,
                ..ToolCall::default()
            });
            self.call_index.insert(call_id.clone(), index);
            self.push_message(Message {
                kind: MESSAGE_TOOL.to_string(),
                turn: event.turn,
                step: event.step,
                seq: event.seq,
                ts: event.ts,
                text: output,
                call_id,
                is_error,
                meta: payload.meta,
                ..Message::default()
            });
        }
        Ok(())
    }

    fn apply_approval_event(&mut self, event: &Event) -> Result<()> {
        match event.typ.as_str() {
            "approval/request" => {
                let payload: ApprovalRequestPayload = decode(event)?;
                let id = take_first_non_empty([
                    payload.approval_id_camel,
                    payload.id,
                    payload.approval_id_snake,
                ]);
                let id = if id.is_empty() {
                    format!("seq-{}", event.seq)
                } else {
                    id
                };
                if self.approval_index.contains_key(&id) {
                    return Ok(());
                }
                let call_id = take_first_non_empty([payload.call_id_camel, payload.call_id_snake]);
                let index = self.pending_approvals.len();
                self.pending_approvals.push(Approval {
                    id: id.clone(),
                    call_id,
                    kind: payload.kind,
                    title: payload.title,
                    detail: take_first_non_empty([payload.detail, payload.reason]),
                    turn: event.turn,
                    seq: event.seq,
                    ts: event.ts,
                });
                self.approval_index.insert(id, index);
            }
            "approval/decision" => {
                let payload: ApprovalDecisionPayload = decode(event)?;
                let id = first_non_empty(&[
                    payload.approval_id_camel.as_str(),
                    payload.id.as_str(),
                    payload.approval_id_snake.as_str(),
                ]);
                if !id.is_empty() {
                    self.remove_approval(&id);
                } else {
                    let call_id = first_non_empty(&[
                        payload.call_id_camel.as_str(),
                        payload.call_id_snake.as_str(),
                    ]);
                    if !call_id.is_empty() {
                        let ids: Vec<String> = self
                            .pending_approvals
                            .iter()
                            .filter(|approval| approval.call_id == call_id)
                            .map(|approval| approval.id.clone())
                            .collect();
                        for id in ids {
                            self.remove_approval(&id);
                        }
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn apply_compaction_event(&mut self, event: &Event) -> Result<()> {
        // A summary hides only the range its `replaces` field names. It is
        // written after the current turn's `user/message` when auto-compaction
        // runs at a turn boundary, so clearing every message here would also
        // drop the prompt that just arrived. Insert the summary where the
        // first replaced record sat and keep everything outside the range.
        let payload: CompactionPayload = decode(event)?;
        let summary = Message {
            kind: MESSAGE_SUMMARY.to_string(),
            turn: event.turn,
            seq: event.seq,
            ts: event.ts,
            text: take_first_non_empty([payload.text, payload.summary]),
            ..Message::default()
        };
        match payload.replaces {
            Some(range) => {
                // Locate the first message the summary actually replaces.
                // Scanning by `seq >= from` alone would land on an older
                // summary, whose own seq is newer than the range it stands
                // for, and put this summary before it.
                let insert_at = self
                    .messages
                    .iter()
                    .position(|message| message.seq >= range.from && message.seq <= range.to)
                    .or_else(|| {
                        self.messages.iter().position(|message| {
                            message.kind != MESSAGE_SUMMARY && message.seq > range.to
                        })
                    })
                    .unwrap_or(self.messages.len());
                self.messages
                    .retain(|message| message.seq < range.from || message.seq > range.to);
                let insert_at = insert_at.min(self.messages.len());
                self.messages.insert(insert_at, summary);
            }
            // Old summaries without a readable range were written as a new
            // visible beginning; keep that behaviour for them.
            None => {
                self.messages.clear();
                self.push_message(summary);
            }
        }
        Ok(())
    }

    /// Apply the surface replacements a prune pass wrote down. The original
    /// `tool/result` rows stay where they are; only the message the model would
    /// see is replaced, exactly like a summary replaces a range.
    fn apply_prune_event(&mut self, event: &Event) -> Result<()> {
        let payload: PrunePayload = decode(event)?;
        if payload.items.is_empty() {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!(
                    "session: project compaction/prune event (seq {}): no items",
                    event.seq
                ),
            ));
        }
        for item in payload.items {
            if item.seq == 0 || (event.seq != 0 && item.seq >= event.seq) {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!(
                        "session: project compaction/prune event (seq {}): target seq {} is not earlier",
                        event.seq, item.seq
                    ),
                ));
            }
            let index = self
                .messages
                .iter()
                .position(|message| message.seq == item.seq)
                .ok_or_else(|| {
                    Error::new(
                        ErrorKind::Invalid,
                        format!(
                            "session: project compaction/prune event (seq {}): no message at seq {}",
                            event.seq, item.seq
                        ),
                    )
                })?;
            {
                let message = &mut self.messages[index];
                if message.kind != MESSAGE_TOOL {
                    return Err(Error::new(
                        ErrorKind::Invalid,
                        format!(
                            "session: project compaction/prune event (seq {}): message at seq {} is {}, not a tool result",
                            event.seq, item.seq, message.kind
                        ),
                    ));
                }
                if !item.call_id.is_empty() && message.call_id != item.call_id {
                    return Err(Error::new(
                        ErrorKind::Invalid,
                        format!(
                            "session: project compaction/prune event (seq {}): call id {} does not match {} at seq {}",
                            event.seq, item.call_id, message.call_id, item.seq
                        ),
                    ));
                }
                if item.bytes_before != 0 && message.text.len() as u64 != item.bytes_before {
                    return Err(Error::new(
                        ErrorKind::Invalid,
                        format!(
                            "session: project compaction/prune event (seq {}): bytesBefore {} does not match {} at seq {}",
                            event.seq, item.bytes_before, message.text.len(), item.seq
                        ),
                    ));
                }
                if item.bytes_after != 0 && item.output.len() as u64 != item.bytes_after {
                    return Err(Error::new(
                        ErrorKind::Invalid,
                        format!(
                            "session: project compaction/prune event (seq {}): bytesAfter {} does not match {} at seq {}",
                            event.seq, item.bytes_after, item.output.len(), item.seq
                        ),
                    ));
                }
                if item.output.is_empty() {
                    return Err(Error::new(
                        ErrorKind::Invalid,
                        format!(
                            "session: project compaction/prune event (seq {}): empty replacement at seq {}",
                            event.seq, item.seq
                        ),
                    ));
                }
                message.text = item.output.clone();
            }
            if let Some(call) = self
                .tool_calls
                .iter_mut()
                .find(|call| call.result_seq == item.seq)
            {
                call.output = item.output;
            }
        }
        Ok(())
    }

    fn apply_error_event(&mut self, event: &Event) -> Result<()> {
        let payload: ErrorPayload = decode(event)?;
        self.push_message(Message {
            kind: MESSAGE_ERROR.to_string(),
            turn: event.turn,
            step: event.step,
            seq: event.seq,
            ts: event.ts,
            text: take_first_non_empty([payload.message, payload.error]),
            is_error: true,
            ..Message::default()
        });
        Ok(())
    }
    fn call_id_of(parts: [String; 3], seq: u64) -> String {
        let call_id = take_first_non_empty(parts);
        if call_id.is_empty() {
            format!("seq-{seq}")
        } else {
            call_id
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            session_id: self.session_id.clone(),
            model: self.model.clone(),
            profile: self.profile.clone(),
            workbench: self.workbench.clone(),
            approve: self.approve.clone(),
            sandbox: self.sandbox.clone(),
            plan: self.plan,
            renamed_to: self.renamed_to.clone(),
            titled: self.titled.clone(),
            outlines: self.outlines.clone(),
            cwd: self.cwd.clone(),
            ended: self.ended,
            end_reason: self.end_reason.clone(),
            last_seq: self.last_seq,
            turns: self.turns.clone(),
            messages: self.messages.clone(),
            tool_calls: self.tool_calls.clone(),
            pending_approvals: self.pending_approvals.clone(),
            counters: self.counters(),
        }
    }

    /// Consume the projection and move its vectors into the snapshot.
    ///
    /// `project` is the common read path: it folds a log and immediately drops
    /// the projection. Calling `snapshot` there deep-copied every message and
    /// tool result (including their 4 KiB texts) only to throw the source away
    /// on the next line. This is the same shape with ownership transfer.
    pub fn into_snapshot(self) -> Snapshot {
        let counters = self.counters();
        Snapshot {
            session_id: self.session_id,
            model: self.model,
            profile: self.profile,
            workbench: self.workbench,
            approve: self.approve,
            sandbox: self.sandbox,
            plan: self.plan,
            renamed_to: self.renamed_to,
            titled: self.titled,
            outlines: self.outlines,
            cwd: self.cwd,
            ended: self.ended,
            end_reason: self.end_reason,
            last_seq: self.last_seq,
            turns: self.turns,
            messages: self.messages,
            tool_calls: self.tool_calls,
            pending_approvals: self.pending_approvals,
            counters,
        }
    }

    fn counters(&self) -> Counters {
        Counters {
            turns: self.turns.len(),
            steps: self.steps,
            messages: self.messages.len(),
            tool_calls: self.tool_calls.len(),
            prompt_tokens: self.prompt_tokens,
            completion_tokens: self.completion_tokens,
            total_tokens: self.prompt_tokens + self.completion_tokens,
            skipped: self.skipped,
            duplicates: self.duplicates,
        }
    }

    pub fn skipped(&self) -> usize {
        self.skipped
    }

    pub fn duplicates(&self) -> usize {
        self.duplicates
    }

    fn start_turn(&mut self, event: &Event, number: u32, attempt: u32, retry_of: u32) {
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
            // start seq but keep the first one authoritative. A retry can,
            // however, be the first row to name the attempt when an older
            // producer wrote a bare repeat.
            if self.turns[index].start_seq == 0 {
                self.turns[index].start_seq = event.seq;
            }
            if self.turns[index].attempt == 0 {
                self.turns[index].attempt = attempt;
            }
            if self.turns[index].retry_of == 0 {
                self.turns[index].retry_of = retry_of;
            }
            return;
        }
        let index = self.turns.len();
        // A new turn starts with no answer in hand.
        self.draft.clear();
        self.turns.push(Turn {
            number,
            status: TURN_RUNNING.to_string(),
            steps: 0,
            start_seq: event.seq,
            attempt,
            retry_of,
            ..Turn::default()
        });
        self.turn_index.insert(number, index);
    }

    fn end_turn(&mut self, event: &Event, reason: &str) {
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
                // dropped: a log that lost only the opening record should not
                // lose the fact that work happened.
                self.start_turn(event, event.turn, 0, 0);
                self.turns.len() - 1
            }
        };
        let turn = &mut self.turns[index];
        turn.status = status.to_string();
        turn.end_seq = event.seq;
        turn.end_reason = reason.to_string();
        // The draft is only now an answer. A turn that ended with no assistant
        // text keeps an empty response rather than the previous turn's words.
        if !self.draft.is_empty() && turn.response.is_empty() {
            turn.response = std::mem::take(&mut self.draft);
        }
        self.draft.clear();
    }

    fn attach_call(
        &mut self,
        call_id: &str,
        name: &str,
        args: Option<Value>,
        turn: u32,
        step: u32,
    ) {
        // Walk back to the assistant message this call belongs to. The first
        // assistant message found is the boundary: if it is for another
        // turn/step, the call was emitted outside a step and stays unattached.
        for message in self.messages.iter_mut().rev() {
            if message.kind != MESSAGE_ASSISTANT {
                continue;
            }
            if message.turn == turn && message.step == step {
                message.tool_calls.push(AssistantCall {
                    id: call_id.to_string(),
                    name: name.to_string(),
                    args,
                });
            }
            return;
        }
    }

    fn push_message(&mut self, message: Message) {
        self.messages.push(message);
    }

    fn remove_approval(&mut self, id: &str) {
        if let Some(index) = self.approval_index.remove(id) {
            self.pending_approvals.remove(index);
            // Re-index everything after the removed element; approvals are
            // few, so the linear pass is cheaper than a sorted map.
            for (new_index, approval) in self.pending_approvals.iter().enumerate() {
                self.approval_index.insert(approval.id.clone(), new_index);
            }
        }
    }
}

fn decode<T: DeserializeOwned + Default>(event: &Event) -> Result<T> {
    match &event.payload {
        None => Ok(T::default()),
        Some(Value::Null) => Ok(T::default()),
        // Borrow the tree instead of cloning it. The old `from_value(value.clone())`
        // copied the whole payload — on a 4 KiB message that is the largest
        // allocation in projection — only to deserialize it into owned fields
        // that copy the strings a second time. `&Value` is a Deserializer too.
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

fn first_non_empty(values: &[&str]) -> String {
    values
        .iter()
        .find(|value| !value.is_empty())
        .map(|value| (*value).to_string())
        .unwrap_or_default()
}

/// Take the first non-empty string instead of copying it out of a payload
/// that is about to be dropped.
fn take_first_non_empty<const N: usize>(values: [String; N]) -> String {
    for value in values {
        if !value.is_empty() {
            return value;
        }
    }
    String::new()
}

fn first_non_zero(values: &[i64]) -> i64 {
    values
        .iter()
        .copied()
        .find(|value| *value != 0)
        .unwrap_or(0)
}

/// Reasons that mean the turn did not finish normally. The list is a deny-list
/// on purpose: an unknown reason read as "complete" would hide a failure,
/// while an unknown reason read as "aborted" is merely cautious.
pub fn is_abort_reason(reason: &str) -> bool {
    // The store already trimmed and lowercased before matching; the projection
    // did not, so an uppercase `"Abort"` could make the same log `ended` in
    // one reader and `aborted` in another. Normalize once here.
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

#[cfg(test)]
mod tests {
    use super::*;
    use agent_evolution_core::EventType;
    use serde_json::json;

    fn event(seq: u64, turn: u32, typ: EventType, payload: Value) -> Event {
        let mut event = Event::new("s1", typ, Some(payload));
        event.seq = seq;
        event.turn = turn;
        event
    }

    #[test]
    fn a_preview_collapses_whitespace_and_clips_on_a_character_boundary() {
        assert_eq!(preview("  a \n\t b  ", 50), "a b");
        assert_eq!(preview("", 50), "");
        assert_eq!(preview("界".repeat(60).as_str(), 50).chars().count(), 50);
        assert!(preview("界".repeat(60).as_str(), 50).ends_with('…'));
        // Exactly the budget is not a clip: no ellipsis, nothing lost.
        let exact = "x".repeat(50);
        assert_eq!(preview(&exact, 50), exact);
    }

    #[test]
    fn a_turn_previews_its_first_prompt_and_commits_its_answer_at_the_end() {
        let mut projection = Projection::new();
        projection
            .apply(&event(1, 1, EventType::TURN_START, json!({"number": 1})))
            .expect("turn/start");
        projection
            .apply(&event(
                2,
                1,
                EventType::USER_MESSAGE,
                json!({"text": "read notes.txt"}),
            ))
            .expect("user/message");
        // A steering message in the same turn does not rename the turn.
        projection
            .apply(&event(
                3,
                1,
                EventType::USER_MESSAGE,
                json!({"text": "and also the log"}),
            ))
            .expect("steering");
        projection
            .apply(&event(
                4,
                1,
                EventType::ASSISTANT_MESSAGE,
                json!({"text": "the file says hi"}),
            ))
            .expect("assistant/message");

        let running = projection.snapshot();
        assert_eq!(running.turns[0].prompt, "read notes.txt");
        assert_eq!(
            running.turns[0].response, "",
            "an answer is committed at turn/end, not while the turn runs"
        );

        projection
            .apply(&event(
                5,
                1,
                EventType::TURN_END,
                json!({"reason": "completed"}),
            ))
            .expect("turn/end");
        let done = projection.snapshot();
        assert_eq!(done.turns[0].response, "the file says hi");
    }
}
