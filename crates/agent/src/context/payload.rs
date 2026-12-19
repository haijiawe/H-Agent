//! Payload builders for the frozen events-v1 vocabulary.
//!
//! Payload member sets are normative: a silently added or renamed member is a
//! compatibility break. Every builder here returns a `serde_json::Value` whose
//! object has exactly the members the contract lists.

use h_agent_core::EventType;
use h_agent_llm::{CachePolicy, Request, Usage};
use serde_json::{json, Map, Value};

use crate::stream::StreamRecord;

pub const CODE_CONTEXT_OVERFLOW: &str = "context_overflow";

pub const STOP_END_TURN: &str = "end_turn";
pub const STOP_TOOL_USE: &str = "tool_use";
pub const STOP_CANCELLED: &str = "cancelled";
pub const STOP_MAX_TOKENS: &str = "max_tokens";
pub const STOP_ERROR: &str = "error";
pub const STOP_BLOCKED: &str = "blocked";
/// Internal decision for a pre-step that left no message at all. It is not a
/// step end reason: no step is opened, and the turn closes completed.
pub const STOP_EMPTY: &str = "empty";

pub const TURN_COMPLETED: &str = "completed";
pub const TURN_CANCELLED: &str = "cancelled";
pub const TURN_ERROR: &str = "error";
pub const TURN_BLOCKED: &str = "blocked";
/// A host died while the turn was open, and a later writer closed it. This is
/// not a person's cancellation: recovery and retry write it, never the loop.
pub const TURN_INTERRUPTED: &str = "interrupted";

pub const CODE_CANCELLED: &str = "cancelled";

/// A call that never ran because an earlier result in the same step ended the
/// turn. It is an error for the model's purposes (`tool/result.ok` is false) but
/// its own code, so a reader can tell "this never happened" from "this failed".
pub const CODE_SKIPPED: &str = "skipped";

/// Meta key a tool result may carry to end the turn at this point:
/// `{"conclude": true}`. The loop never invents it.
pub const CONCLUDE_META: &str = "conclude";
/// Meta key a concluding tool uses to hand the evaluator an exact value.
/// `final_answer` sets it together with [`CONCLUDE_META`]; other tools that
/// merely end a turn (for example `goal_end`) do not.
pub const FINAL_ANSWER_META: &str = "finalAnswer";
/// Cap on the system body written to `session/start` / `session/system`.
///
/// This is a log-size bound, not a model-context bound: the request itself
/// carries the full prompt regardless. It was 8 KiB, which cut a 13 KiB
/// `AGENTS.md`-bearing prompt before the log could replay it even though the
/// request had sent every byte. 128 KiB leaves room for the 32 KiB project
/// instruction cap plus a normal workbench prompt, while still refusing to let
/// an accidental megabyte become one event.
pub const MAX_SYSTEM_BYTES: usize = 128 << 10;

/// Map the provider's own stop vocabulary onto the harness vocabulary.
pub fn normalize_stop(stop: Option<&str>) -> &'static str {
    match stop.unwrap_or("") {
        "tool_calls" | "function_call" | "tool_use" => STOP_TOOL_USE,
        "length" | "max_tokens" => STOP_MAX_TOKENS,
        "cancelled" | "canceled" => STOP_CANCELLED,
        _ => STOP_END_TURN,
    }
}

/// A model that asks for tools while stopping normally is a tool-use step.
pub fn stop_with_calls(stop: &'static str, call_count: usize) -> &'static str {
    if call_count > 0 && stop == STOP_END_TURN {
        STOP_TOOL_USE
    } else {
        stop
    }
}

pub fn turn_reason(stop: &str) -> &'static str {
    match stop {
        STOP_END_TURN | STOP_MAX_TOKENS | STOP_EMPTY => TURN_COMPLETED,
        STOP_CANCELLED => TURN_CANCELLED,
        STOP_BLOCKED => TURN_BLOCKED,
        _ => TURN_ERROR,
    }
}

/// Usage as the events-v1 object: only members that carry a value, camelCase.
/// An all-zero usage is not recorded at all (the caller omits the member).
pub fn usage_payload(u: &Usage) -> Value {
    let mut m = Map::new();
    if u.input_tokens != 0 {
        m.insert("inputTokens".into(), json!(u.input_tokens));
    }
    if u.output_tokens != 0 {
        m.insert("outputTokens".into(), json!(u.output_tokens));
    }
    if u.cache_read_tokens != 0 {
        m.insert("cacheReadTokens".into(), json!(u.cache_read_tokens));
    }
    if u.cache_write_tokens != 0 {
        m.insert("cacheWriteTokens".into(), json!(u.cache_write_tokens));
    }
    // Zero is a value here, unlike the members above: "all of the input was a
    // cache hit" is a fact worth recording, and omitting it would look the
    // same as "this provider did not report a split".
    if let Some(uncached) = u.uncached_input_tokens {
        m.insert("uncachedInputTokens".into(), json!(uncached));
    }
    Value::Object(m)
}

/// Clip a system prompt to `cap` bytes without splitting a UTF-8 rune.
/// Returns (kept, truncated).
pub fn clip_system(s: &str, cap: usize) -> (String, bool) {
    if s.len() <= cap {
        return (s.to_string(), false);
    }
    let end = h_agent_core::text::truncate_utf8(s, cap).len();
    (s[..end].to_string(), true)
}

/// Convenience constructors that keep turn/step attribution in one place.
pub fn turn_start(number: u32) -> (EventType, Value) {
    turn_start_attempt(number, 0, 0)
}

/// Open a turn that is a retry of an earlier one.
///
/// `attempt` is 1 based; zero means "do not record it", which is what every
/// first attempt and every log written before retries existed carries. A retry
/// also names the turn it retries, so a reader can tell a second attempt apart
/// from a second question. Both fields are omitted at their defaults to keep
/// old logs byte-identical.
pub fn turn_start_attempt(number: u32, attempt: u32, retry_of: u32) -> (EventType, Value) {
    let mut payload = json!({"number": number});
    if attempt > 1 {
        payload["attempt"] = json!(attempt);
    }
    if retry_of > 0 {
        payload["retryOf"] = json!(retry_of);
    }
    (EventType::TURN_START, payload)
}

pub fn user_message(text: &str) -> (EventType, Value) {
    (
        EventType::USER_MESSAGE,
        json!({"text": text, "attachments": []}),
    )
}

/// The same row, saying which earlier event it answers.
///
/// A quotation is a reference, not a copy: the payload holds a seq into the
/// same log, so a reader resolves it against the row it names and an edited
/// earlier row would show as edited rather than silently disagreeing with a
/// pasted copy. `None` writes exactly what [`user_message`] writes, so a
/// session that never quotes keeps its golden bytes.
pub fn user_message_with_quote(text: &str, quote: Option<u64>) -> (EventType, Value) {
    match quote {
        None => user_message(text),
        Some(seq) => (
            EventType::USER_MESSAGE,
            json!({"text": text, "attachments": [], "quoteSeq": seq}),
        ),
    }
}

/// Why a turn stopped, and how many steps it took.
///
/// `cancelledBy` is written only when a turn was cancelled **and** the token knew
/// why — the operator, a parent going away, a deadline, a hook, a disposed
/// owner. `cancelled` alone is not an answer: several paths stop a turn, and a
/// reader cannot tell a decision from a bug without the reason.
///
/// The member already existed in the contract (imported logs and older recovery
/// rows carry `cli:recovery`), so this extends its vocabulary rather than
/// inventing a second field that would say the same thing under a different
/// name. A turn that ended `interrupted` has no `cancelledBy`: no person stopped
/// it, the host died.
pub fn turn_end(reason: &str, steps: usize, cancelled_by: Option<&str>) -> (EventType, Value) {
    let mut m = Map::new();
    m.insert("reason".into(), json!(reason));
    m.insert("steps".into(), json!(steps));
    if let Some(who) = cancelled_by {
        m.insert("cancelledBy".into(), json!(who));
    }
    (EventType::TURN_END, Value::Object(m))
}

pub fn step_start(index: u32, model: &str) -> (EventType, Value) {
    (
        EventType::STEP_START,
        json!({"index": index, "model": model}),
    )
}

pub fn llm_call(model: &str, messages: usize, tools: &[String]) -> (EventType, Value) {
    (
        EventType::LLM_CALL,
        json!({"model": model, "messages": messages, "tools": tools}),
    )
}

pub fn step_end(index: u32, reason: &str) -> (EventType, Value) {
    (
        EventType::STEP_END,
        json!({"index": index, "reason": reason}),
    )
}

/// One row per request the loop builds, before it is sent. `reason` says why a
/// fresh request exists: `initial` (the first of a turn), `resume` (adopting a
/// turn the HTTP layer already recorded), `change` (the tool set differs from
/// the previous request), or `series` (a continuation of the same series).
///
/// The message bodies are deliberately absent: they are already on earlier rows,
/// and copying them would make this row as large as the request itself.
pub fn request_header(
    reason: &str,
    model: &str,
    messages: usize,
    tools: &[String],
) -> (EventType, Value) {
    (
        EventType::REQUEST_HEADER,
        json!({"reason": reason, "model": model, "messages": messages, "tools": tools}),
    )
}

/// The body a run passed as its own system prompt, when it differs from the
/// configured one. `bytes` is the length before clipping, so a reader can tell
/// a short prompt from a long one that this row only quotes in part.
pub fn system_message(message: &str, bytes: usize, truncated: bool) -> (EventType, Value) {
    (
        EventType::SYSTEM_MESSAGE,
        json!({"message": message, "bytes": bytes, "truncated": truncated}),
    )
}

/// The tools that entered and left the set between two requests. Both lists
/// keep the order they had in the request (added) or in the previous set
/// (removed), so a reader shows the change the way the model received it.
pub fn developer_message(added: &[String], removed: &[String]) -> (EventType, Value) {
    (
        EventType::DEVELOPER_MESSAGE,
        json!({"added": added, "removed": removed}),
    )
}

/// The model the session now runs. `from` is omitted when there is nothing to
/// leave behind: a session whose `session/start` never named a model has a
/// first selection rather than a switch.
pub fn model_selection(model: &str, from: &str) -> (EventType, Value) {
    let mut payload = Map::new();
    payload.insert("model".into(), json!(model));
    if !from.is_empty() {
        payload.insert("from".into(), json!(from));
    }
    (EventType::MODEL_SELECTION, Value::Object(payload))
}

/// The planning switch, written when it moves. `from` is null rather than absent
/// when the log recorded no earlier value: a reader must be able to tell "never
/// was in plan mode" from "turned it off", and an absent member cannot say that.
pub fn plan_mode(active: bool, from: Option<bool>) -> (EventType, Value) {
    (
        EventType::PLAN_MODE,
        json!({"active": active, "from": from}),
    )
}

/// The facts a `request/context` row describes, bundled so the one call site
/// cannot swap two same-shaped numbers by accident.
pub(crate) struct RequestFacts<'a> {
    pub request: &'a Request,
    pub provider: &'a str,
    pub context_window: usize,
    pub estimated_tokens: usize,
    pub compact_at_tokens: usize,
    pub system_bytes: usize,
    pub system_fingerprint: &'a str,
    pub tools_fingerprint: &'a str,
    pub tools_bytes: usize,
    pub pruned: crate::agent::Pruned,
    pub policy: &'a CachePolicy,
    /// The prompt-side context block this request carried, as one row per
    /// segment. Empty when the turn had no block.
    pub context_parts: &'a [h_agent_context::sources::Segment],
    /// How many references the block refused. Zero omits the member.
    pub context_refused: usize,
}

/// One row per request, saying what the request actually carried.
///
/// `request/header` answers "why is this request being made". This answers "what
/// is in it", which is the question you ask when two runs against the same log
/// disagree. Everything here is either a scalar or a digest: the system prompt
/// itself already sits on `session/start`, so repeating it per step would make
/// this row as large as the thing it describes.
///
/// Both digests describe the request **as sent** — after the hook seams have had
/// their say — because that is the prefix a provider caches. `session/system`
/// records what was configured; the two rows answer different questions.
///
/// `provider` is the caller's, not ours: the loop does not know what endpoint a
/// `Provider` talks to, and inventing a name here would be a guess written into
/// a log.
pub(crate) fn request_context(facts: RequestFacts<'_>) -> (EventType, Value) {
    let request = facts.request;
    let mut m = Map::new();
    if !facts.provider.is_empty() {
        m.insert("provider".into(), json!(facts.provider));
    }
    m.insert("model".into(), json!(request.model));
    m.insert("messages".into(), json!(request.messages.len()));
    m.insert("tools".into(), json!(request.tools.len()));
    if let Some(temperature) = request.temperature {
        m.insert("temperature".into(), json!(temperature));
    }
    if let Some(top_p) = request.top_p {
        m.insert("topP".into(), json!(top_p));
    }
    if let Some(reasoning_effort) = request.reasoning_effort.as_deref() {
        if !reasoning_effort.trim().is_empty() {
            m.insert("reasoningEffort".into(), json!(reasoning_effort.trim()));
        }
    }
    if let Some(max_tokens) = request.max_tokens {
        m.insert("maxTokens".into(), json!(max_tokens));
    }
    // Zero is "the operator did not state a window", not a window of zero. The
    // loop never guesses one from the model name, and a reader must be able to
    // tell the difference between "small window" and "unrecorded".
    if facts.context_window > 0 {
        m.insert("contextWindow".into(), json!(facts.context_window));
    }
    // Token-based compaction has two numbers a reader cannot derive from the
    // message count: how large the request is under the loop's own estimator,
    // and where the loop will compact. Both are absent when no token budget was
    // stated, so logs written before this member existed keep their shape.
    if facts.compact_at_tokens > 0 {
        m.insert("estimatedTokens".into(), json!(facts.estimated_tokens));
        m.insert("compactAtTokens".into(), json!(facts.compact_at_tokens));
    }
    if !request.stop.is_empty() {
        m.insert("stop".into(), json!(request.stop));
    }
    m.insert("systemBytes".into(), json!(facts.system_bytes));
    m.insert("systemFingerprint".into(), json!(facts.system_fingerprint));
    // Only when the request actually carried a table. A tool-less request has
    // no table to describe, and a constant digest on every such row would be
    // weight for nothing.
    if !facts.tools_fingerprint.is_empty() {
        m.insert("toolsFingerprint".into(), json!(facts.tools_fingerprint));
        m.insert("toolsBytes".into(), json!(facts.tools_bytes));
    }
    // The policy this request was actually built under. `h-agent trace` prefers
    // these three members over its own built-in table, because a log has to be
    // readable on a machine that never saw the operator's `[cache]` section:
    // re-deriving the policy there would make the same bytes mean two things.
    m.insert("cacheMode".into(), json!(facts.policy.mode.label()));
    m.insert("cacheScope".into(), json!(facts.policy.scope.label()));
    m.insert(
        "cacheRewrite".into(),
        json!(facts.policy.allows_history_rewrite),
    );
    // The trim is a property of this request, not of the session, so it is
    // reported here and nowhere else. Absent means "the history went out as the
    // log folded it" — which is also what a reader sees in a log written before
    // the knob existed.
    if facts.pruned.results > 0 {
        m.insert("pruned".into(), json!(facts.pruned.results));
        m.insert("prunedBytes".into(), json!(facts.pruned.bytes_saved));
    }
    if facts.pruned.blocked {
        m.insert("pruneBlocked".into(), json!(true));
    }
    // The prompt-side context block: one row per segment, with the digest of the
    // bytes the model was handed. This is what makes a replay checkable — the
    // time line is not derivable from the log (the clock moved), so without a
    // digest a later reader cannot tell "the same block" from "a block with the
    // same shape". Bodies stay out: a copied file body would be a second truth.
    if !facts.context_parts.is_empty() {
        let parts: Vec<Value> = facts
            .context_parts
            .iter()
            .map(|part| json!({"id": part.id, "bytes": part.bytes, "digest": part.digest}))
            .collect();
        m.insert("contextParts".into(), json!(parts));
    }
    // A refused reference is still something the model was told. Counting them
    // here keeps the number out of the block's own bytes, which a reader is
    // comparing by digest.
    if facts.context_refused > 0 {
        m.insert("contextRefused".into(), json!(facts.context_refused));
    }
    (EventType::REQUEST_CONTEXT, Value::Object(m))
}

/// One row per provider attempt that did **not** become the visible answer.
///
/// What one failed provider attempt consumed and how long it took. Kept as a
/// struct because the values travel together and `assistant_attempt` would
/// otherwise cross the argument-count lint for no readability gain.
#[derive(Debug, Clone, Copy, Default)]
pub struct AttemptAccounting {
    pub usage: Usage,
    pub duration_ms: i64,
    pub first_token_ms: Option<i64>,
}

/// The successful attempt still lands as exactly one `assistant/message`; this
/// row exists so a retried or abandoned attempt is on the record instead of
/// leaving a turn that looks like a single call.
pub fn assistant_attempt(
    attempt: u32,
    outcome: &str,
    message: &str,
    code: &str,
    retryable: bool,
    accounting: &AttemptAccounting,
    stream: &[StreamRecord],
) -> (EventType, Value) {
    let mut m = Map::new();
    m.insert("attempt".into(), json!(attempt));
    m.insert("outcome".into(), json!(outcome));
    m.insert("retryable".into(), json!(retryable));
    if !message.is_empty() {
        m.insert("message".into(), json!(message));
    }
    if !code.is_empty() {
        m.insert("code".into(), json!(code));
    }
    if accounting.duration_ms > 0 {
        m.insert("durationMs".into(), json!(accounting.duration_ms));
    }
    if let Some(first) = accounting.first_token_ms {
        if first > 0 && first <= accounting.duration_ms {
            m.insert("firstTokenMs".into(), json!(first));
        }
    }
    // A failed attempt can still have consumed tokens before it failed. Keep
    // its own consumption on its own row; the successful attempt's usage
    // remains on `assistant/message`, and the two must not be added together
    // by a reader that does not know this rule.
    if accounting.usage.total() > 0 {
        m.insert("usage".into(), usage_payload(&accounting.usage));
    }
    // A failed attempt keeps the fragments it managed to receive. Absent
    // means it never opened or sent no fragment; an empty array would be a
    // second way to say the same thing and is deliberately not written.
    if !stream.is_empty() {
        m.insert("stream".into(), json!(stream));
    }
    (EventType::ASSISTANT_ATTEMPT, Value::Object(m))
}

pub fn error_event(message: &str, code: &str, retryable: bool) -> (EventType, Value) {
    let (category, next_action) = error_class(code, retryable);
    let mut m = Map::new();
    m.insert("message".into(), json!(message));
    if !code.is_empty() {
        m.insert("code".into(), json!(code));
    }
    m.insert("retryable".into(), json!(retryable));
    m.insert("category".into(), json!(category));
    m.insert("nextAction".into(), json!(next_action));
    (EventType::ERROR, Value::Object(m))
}

/// What an operator should do about a runtime error. The three categories are
/// deliberately about the *next action*, not about who raised the error:
///
/// - `retryable`: the loop still has a retry budget, so waiting is the action.
/// - `configuration`: the request, tool set, or hook is wrong and must change
///   before another turn can succeed.
/// - `terminal`: retrying the same turn unchanged will hit the same wall.
///
/// `code` is the stable code already recorded on the event; an unknown code
/// is terminal, because inventing a retry is the expensive mistake.
pub fn error_class(code: &str, retryable: bool) -> (&'static str, &'static str) {
    if retryable {
        return (
            "retryable",
            "wait for the retry budget; if it persists, check the provider status and the network path",
        );
    }
    match code {
        "invalid_request" => (
            "configuration",
            "fix the request before retrying (an empty message is the usual cause)",
        ),
        "tool_unavailable" => (
            "configuration",
            "enable this tool for the turn, or stop asking for a tool the turn does not carry",
        ),
        "no_tool_calls" => (
            "configuration",
            "check that the model supports tool calls, or run the turn without tools",
        ),
        "hook_failed" => (
            "configuration",
            "fix or remove the failing hook, then retry the turn",
        ),
        "max_steps" => (
            "terminal",
            "split the task or raise --max-steps; retrying unchanged will hit the same wall",
        ),
        "context_overflow" => (
            "configuration",
            "compact the session, prune old tool results, or raise context.contextWindowTokens; the request was not sent",
        ),
        _ => (
            "terminal",
            "stop retrying; read the message and change the request or the environment",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_first_turn_leaves_retry_fields_out_and_a_retry_names_them() {
        let (_, first) = turn_start(3);
        assert_eq!(first, json!({"number": 3}));

        let (_, retry) = turn_start_attempt(4, 2, 3);
        assert_eq!(retry, json!({"number": 4, "attempt": 2, "retryOf": 3}));
    }

    #[test]
    fn an_all_cache_hit_split_is_recorded_as_zero_not_omitted() {
        let usage = Usage {
            cache_read_tokens: 40,
            uncached_input_tokens: Some(0),
            ..Default::default()
        };
        let value = usage_payload(&usage);
        assert_eq!(value["uncachedInputTokens"], json!(0));
        assert_eq!(value["cacheReadTokens"], json!(40));
        assert!(value.get("inputTokens").is_none());
    }

    #[test]
    fn an_unreported_split_stays_absent() {
        let usage = Usage {
            input_tokens: 11,
            output_tokens: 3,
            ..Default::default()
        };
        let value = usage_payload(&usage);
        assert!(value.get("uncachedInputTokens").is_none());
        assert_eq!(value["inputTokens"], json!(11));
    }

    #[test]
    fn a_failed_attempt_keeps_its_own_usage_and_timing() {
        let usage = Usage {
            input_tokens: 21,
            output_tokens: 7,
            ..Default::default()
        };
        let accounting = AttemptAccounting {
            usage,
            duration_ms: 84,
            first_token_ms: Some(13),
        };
        let (typ, value) = assistant_attempt(1, "retry", "reset", "io", true, &accounting, &[]);
        assert_eq!(typ, EventType::ASSISTANT_ATTEMPT);
        assert_eq!(value["attempt"], json!(1));
        assert_eq!(value["usage"]["inputTokens"], json!(21));
        assert_eq!(value["usage"]["outputTokens"], json!(7));
        assert_eq!(value["durationMs"], json!(84));
        assert_eq!(value["firstTokenMs"], json!(13));
    }

    #[test]
    fn an_attempt_without_usage_or_timing_keeps_those_members_absent() {
        let (_, value) = assistant_attempt(
            0,
            "error",
            "boom",
            "",
            false,
            &AttemptAccounting::default(),
            &[],
        );
        assert!(value.get("usage").is_none());
        assert!(value.get("durationMs").is_none());
        assert!(value.get("firstTokenMs").is_none());
    }

    #[test]
    fn a_project_instruction_sized_system_survives_the_log_cap() {
        // 32 KiB AGENTS.md + a normal prompt used to cross the old 8 KiB cap;
        // the request carried the bytes while the log could not replay them.
        let body = "x".repeat(48 * 1024);
        let (kept, truncated) = clip_system(&body, MAX_SYSTEM_BYTES);
        assert!(!truncated, "48 KiB must fit the 128 KiB log cap");
        assert_eq!(kept.len(), body.len());
    }

    #[test]
    fn a_megabyte_system_is_still_clipped_at_a_rune_boundary() {
        let body = format!("{}é", "x".repeat(MAX_SYSTEM_BYTES));
        let (kept, truncated) = clip_system(&body, MAX_SYSTEM_BYTES);
        assert!(truncated);
        assert!(kept.len() <= MAX_SYSTEM_BYTES);
        assert!(kept.is_char_boundary(kept.len()));
    }

    #[test]
    fn an_error_event_carries_a_category_and_a_next_action() {
        let (_, value) = error_event("h-agent: turn exceeded 3 steps", "max_steps", false);
        assert_eq!(value["category"], json!("terminal"));
        assert!(value["nextAction"]
            .as_str()
            .unwrap_or_default()
            .contains("--max-steps"));
    }

    #[test]
    fn a_retryable_error_is_not_reported_as_terminal() {
        assert_eq!(error_class("", true).0, "retryable");
        assert_eq!(error_class("invalid_request", false).0, "configuration");
        assert_eq!(error_class("context_overflow", false).0, "configuration");
        assert_eq!(error_class("something_new", false).0, "terminal");
    }
}
