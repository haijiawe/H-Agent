//! The one-turn agent loop (port of forge-go/internal/agent/agent.go).
//!
//! One public call [`Agent::run`] drives a single user turn. History is only
//! ever derived from the append-only log, and the fold that derives it keeps a
//! cursor: a resident loop replays the tail it has not seen instead of the whole
//! file every turn (invariant I1 still holds — the cursor is a position in the
//! log, not a second copy of anything in it). Events for a turn are emitted in
//! the frozen events-v1 order; the envelope step is 1-based while payload
//! indices stay 0-based.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8};
use std::sync::{Arc, Mutex};

use h_agent_core::{truncate_utf8, Error, Result};
use h_agent_llm::{
    CachePolicy, ContentPart, Message, Provider, Stream, ToolCall, ToolSpec, Usage, UNKNOWN,
};
use h_agent_session::Projection;
use serde_json::{json, Map, Value};

use crate::cancel::Cancel;
use crate::inbox::Inbox;
use crate::payload::CONCLUDE_META;
use crate::stream::StreamRecord;
use crate::tool::{EventLog, ToolAdmission, ToolResult, ToolRunner};

/// Callback receiving each streamed text fragment.
pub type TextHook = Arc<dyn Fn(&str) + Send + Sync>;
/// Callback receiving `(turn, step, fragment)` before aggregation.
pub type DeltaHook = Arc<dyn Fn(u32, u32, &str) + Send + Sync>;
/// Callback receiving `(turn, step, fragment)` of the model's reasoning stream.
///
/// Kept beside [`DeltaHook`] instead of folded into it: a thought is not an
/// answer, and a caller that wants one usually needs to render it elsewhere.
pub type ReasoningHook = Arc<dyn Fn(u32, u32, &str) + Send + Sync>;
/// Steering closure, polled before every step after the first.
pub type SteeringHook = Arc<dyn Fn() -> Vec<String> + Send + Sync>;
/// What a human answered when a planning model asked to leave plan mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanDecision {
    /// Approve the plan and let this turn continue with write tools.
    Approve,
    /// Keep planning; the string carries the reviewer's reason for the model.
    KeepPlanning(String),
}
/// Reviews an `exit_plan_mode` call. Arguments are the call id and the plan text.
///
/// The loop never asks a human itself: a surface installs this closure (usually
/// over its approval UI) so headless runs fail closed instead of silently
/// granting themselves write access.
pub type PlanReview =
    Arc<dyn Fn(&str, &str) -> std::result::Result<PlanDecision, String> + Send + Sync>;
/// Asks the host approval surface whether a pre-tool hook's `AskTool` may run.
///
/// Arguments are the call id, tool name, raw arguments and the hook's reason.
/// `Ok(true)` lets the call continue to the executor (its own policy still
/// applies); `Ok(false)` denies it; `Err` is an approval-surface failure and
/// fails closed. `None` in [`Options::tool_review`] denies with a clear code.
pub type ToolReview = Arc<
    dyn Fn(&str, &str, &serde_json::Value, &str) -> std::result::Result<bool, String> + Send + Sync,
>;

/// Supplies image parts for one projected message, or nothing when the caller has
/// no bytes for it. Named rather than inlined: a closure type written twice is a
/// type written twice, and the option around it reads as noise either way.
pub type AttachmentHook =
    Arc<dyn Fn(&h_agent_session::projection::Message) -> Vec<ContentPart> + Send + Sync>;
/// Answers whether a projected message's seq sits behind a compressed block.
///
/// The ledger that knows lives with the surface owning the log, so the loop is
/// told which seqs are hidden instead of being handed a log to fold.
pub type HiddenHook = Arc<dyn Fn(u64) -> bool + Send + Sync>;
/// The member of a tool result's `meta` that asks the loop to append a
/// `context/compressed` record.
///
/// The tool cannot append it itself: the loop is the only writer, and a second
/// writer would race it into two sequences. So `compress` hands back the payload
/// it wants written, exactly as an approver hands back a decision.
pub const CONTEXT_BLOCK_META: &str = "contextBlock";
/// The member of a tool result's `meta` that asks the loop to append a
/// `subagent/catalog` record on this (the parent) log.
///
/// Same reason as [`CONTEXT_BLOCK_META`]: the subagent tool knows which child it
/// started and under what name, but only the loop may write the parent log, so
/// the tool hands back the row and the loop appends it.
pub const SUBAGENT_CATALOG_META: &str = "subagentCatalog";
/// The member of a tool result's `meta` that asks the loop to append a
/// `progress/update` record.
///
/// The tool cannot append it itself — the loop is the only writer — and a hook
/// must not be able to forge or erase it, so this key is control state and not
/// user data. Unlike a tool result, the row never enters model history: the
/// model already has the result that confirms the update.
pub const PROGRESS_META: &str = "progress";
/// The member of a tool result's `meta` that asks the loop to write one
/// `tool/call` + `tool/result` pair for each call a `run_script` script made.
///
/// Same reason as [`CONTEXT_BLOCK_META`]: the script tool ran the inner calls,
/// but only the loop may write this log. Each row names its parent, so a reader
/// can rebuild the script that made them after a restart — an inner call that
/// left no row did not happen, whatever the script returned.
pub const SCRIPT_CALLS_META: &str = "scriptCalls";
/// The member of a tool result's `meta` that carries one row per agent a script
/// started. The loop writes one `workflow/agent` for each, then the run row.
pub const SCRIPT_AGENTS_META: &str = "scriptAgents";
/// The member of a tool result's `meta` that closes a script's orchestration:
/// how many agents ran, how many failed, and how long it took.
pub const SCRIPT_RUN_META: &str = "scriptRun";
/// The most of an agent's note one `workflow/agent` row carries, in bytes. The
/// tool clipped its own copy; this is the log's bound, so a plugin cannot write
/// a longer note than a builtin can by handing back its own `meta`.
pub const MAX_AGENT_NOTE_BYTES: usize = 512;
/// Bytes one `progress/update` row may carry, as §4.0.19 states.
pub const MAX_PROGRESS_BYTES: usize = 512;
/// Deterministic clock returning epoch milliseconds (injectable for goldens).
pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

/// How far a request may shrink the tool results it carries. Only results that
/// are on the log, and only ones whose assistant call is on the log too, are
/// candidates: an orphan result is never touched, because shortening it would
/// hide the only record of what the tool said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PruneOptions {
    /// Tool results kept at full length, counting back from the newest.
    pub keep_recent: usize,
    /// Byte cap for each older result; the rest is replaced by a marker.
    pub max_output_bytes: usize,
}

/// How the loop decides that the next request is too large.
///
/// A zero `compact_at_tokens` disables this path; the byte threshold in
/// [`Options::compact_after_bytes`] remains the fallback. An operator who knows
/// the model's window turns token mode on, and the loop then charges messages,
/// tool schemas and images with [`crate::budget::request_tokens`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextBudget {
    /// The model's context window, when the operator stated it. Zero means
    /// unknown. A stated window is a hard ceiling: a request whose estimated
    /// input plus its output reserve exceeds it is refused before it is sent.
    pub window_tokens: usize,
    /// Estimated input tokens that trigger compaction. Zero disables token mode.
    pub compact_at_tokens: usize,
    /// Output room held back when the request carries no `maxTokens`. Zero
    /// leaves nothing held back.
    pub reserve_output_tokens: usize,
    /// Tokens charged per image part. Zero is treated as one by the estimator.
    pub image_tokens: usize,
    /// Most images one request may carry. Zero means unbounded.
    pub max_images: usize,
    /// Bytes of image data one request may carry. Zero means unbounded.
    pub max_image_bytes: usize,
}

impl Default for ContextBudget {
    fn default() -> Self {
        Self {
            window_tokens: 0,
            compact_at_tokens: 0,
            reserve_output_tokens: 0,
            image_tokens: crate::budget::DEFAULT_IMAGE_TOKENS,
            max_images: 20,
            max_image_bytes: 20 * 1024 * 1024,
        }
    }
}

/// What one turn's prune pass did, for `request/context` and for `h-agent trace`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pruned {
    /// Results shortened in the request history.
    pub results: usize,
    /// Bytes those results would have carried untrimmed.
    pub bytes_saved: usize,
    /// A prune was configured but the cache policy forbids rewriting history,
    /// so nothing was touched. Reported rather than silently doing nothing.
    pub blocked: bool,
}

/// One replacement a prune pass applied. The original `tool/result` row keeps
/// its bytes; this is what the model saw instead, written down so a replay
/// agrees with the process that made the request.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PruneRecord {
    seq: u64,
    call_id: String,
    output: String,
    bytes_before: usize,
    bytes_after: usize,
}

/// Everything [`Agent::run`] needs. No hidden global state; callers own every
/// collaborator and can swap a fake provider or a deterministic clock.
pub struct Options {
    pub provider: Arc<dyn Provider>,
    /// Named providers a resident host may switch to through
    /// [`Agent::select_provider`]. The default `provider` remains the one used
    /// when the selection names no provider.
    pub providers: BTreeMap<String, Arc<dyn Provider>>,
    pub log: Arc<dyn EventLog>,
    pub model: String,
    pub session_id: String,
    pub workspace: String,
    pub system: String,
    /// The capability pack this turn runs under. Recorded in `session/start` so
    /// a later process can fold which pack a session chose without being told
    /// again; empty means the caller recorded none (events-v1 §4.0.14).
    pub workbench: String,
    /// Set later by the W3 tool crate; `None` means the loop refuses tool calls.
    pub tools: Option<Arc<dyn ToolRunner>>,
    pub max_steps: usize,
    pub max_retries: usize,
    /// Upper bound on tool calls in flight at once inside one parallel group.
    /// One is the old behaviour; the default matches the reference
    /// implementation's batch width (10).
    pub max_parallel: usize,
    /// Compact the older half of the log when the next request would exceed
    /// this many bytes. Zero means the loop never compacts by itself and only
    /// the model's own `compress` call or an operator's manual compaction runs.
    pub compact_after_bytes: usize,
    /// Token-based compaction, used instead of [`Options::compact_after_bytes`]
    /// when `compact_at_tokens` is non-zero. The estimate is conservative and
    /// includes the tool table; see [`crate::budget`].
    pub context: ContextBudget,
    /// Sent as `max_tokens` on every request. `None` leaves the provider default
    /// in place, which is what every pre-existing caller did.
    pub max_tokens: Option<i64>,
    /// Sent as `temperature` when the operator saved one for this model.
    pub temperature: Option<f64>,
    /// Sent as `top_p` when the operator saved one for this model.
    pub top_p: Option<f64>,
    /// Sent as `reasoning_effort` on wires that have that field. `None` means the
    /// provider's own default, not a level this loop chose.
    pub reasoning_effort: Option<String>,
    /// Plan mode: the turn may only look, never touch. Shared rather than a
    /// plain `bool` because the surface that flips it (the HTTP route) and the
    /// loop that enforces it are different threads on one resident agent.
    ///
    /// It is deliberately not persisted in the log: a restart comes back in
    /// the normal mode, which can write. Losing the lock is a smaller lie than
    /// showing a lock that is not being enforced.
    pub plan_mode: Arc<AtomicBool>,
    /// Called when a planning model asks to leave plan mode through
    /// `exit_plan_mode`. `None` fails closed: the tool says no reviewer is
    /// configured and the turn keeps observing.
    pub plan_review: Option<PlanReview>,
    /// Called when a pre-tool hook returns `HookOutcome::AskTool`. `None` fails
    /// closed (the call is denied) so headless hosts never silently grant a
    /// plugin-requested approval.
    pub tool_review: Option<ToolReview>,
    /// The HTTP layer already wrote `turn/start` and `user/message`.
    pub prompt_recorded: bool,
    /// The event this turn's `user/message` answers, written as `quoteSeq`.
    ///
    /// A seq, not a copy of the text: the quotation is resolved by whoever
    /// reads the log, so it cannot drift from the row it names. `None` writes
    /// the message exactly as before.
    pub quote: Option<u64>,
    /// The attempt number this turn records in `turn/start`. Zero means "not a
    /// retry" and keeps the field out of the log; a retry writes 2, 3, ...
    pub turn_attempt: u32,
    /// The earlier turn this one retries, recorded as `retryOf`. Zero means
    /// this is not a retry.
    pub retry_of: u32,
    pub steering: Option<SteeringHook>,
    pub on_text: Option<TextHook>,
    pub on_delta: Option<DeltaHook>,
    /// Advisory reasoning stream, separate from [`Self::on_delta`]. `None`
    /// keeps the loop exactly as it was before this channel existed.
    pub on_reasoning: Option<ReasoningHook>,
    /// Supplies image parts for one projected message, or nothing when the
    /// caller has no bytes for it. `None` is the text-only loop this crate
    /// shipped before attachments could reach the model.
    pub attachments: Option<AttachmentHook>,
    /// Which seqs are behind a compressed block. `None` is the whole history,
    /// which is what every caller saw before blocks existed.
    pub hidden: Option<HiddenHook>,
    /// The rewrite / veto seams (`pre-step`, `request`, `request-error`,
    /// `pre-tool`, `post-tool`). Empty by default: the loop is inert and
    /// byte-for-byte what it was until a caller installs a hook. See
    /// [ADR-0004](../../docs/decisions/11-adr-agent-hooks.md) and [`crate::hooks`].
    pub hooks: crate::hooks::Hooks,
    /// Observers, not rewriters: every appended event is offered to `emit`, and
    /// `serial` runs at the turn boundary. Empty by default, so a caller that
    /// installs nothing gets the same behaviour and the same bytes.
    pub dispatch: crate::dispatch::Dispatch,
    pub clock: Clock,
    pub cancel: Cancel,
    /// Where requests go, as far as the caller is willing to say. The loop talks
    /// to a `Provider` and cannot see an endpoint through it, so this is a label
    /// the caller supplies (usually the host of the configured base URL). Empty
    /// means "not stated" and the row omits the field rather than guessing.
    pub provider_name: String,
    /// What this line's prompt cache promises. The loop reads exactly one bit —
    /// `allows_history_rewrite` — and only when [`Options::prune`] is set.
    /// [`UNKNOWN`] is the default and denies the rewrite: a line whose cache
    /// behaviour was never measured is not a licence to spend a full-price
    /// prefix rebuild (ADR-0009 §3).
    pub cache: CachePolicy,
    /// Trim old tool results for the wire only. `None` means the history goes
    /// out exactly as the log folded it.
    pub prune: Option<PruneOptions>,
    /// Prompt-side context for this turn: a time line, and the workspace files
    /// the user named with `@path` in their message. `None` is inert — the loop
    /// is byte-for-byte what it was before this seam existed.
    ///
    /// The block is rendered once per turn and carried as a `system` message,
    /// the same way `PLAN_BRIEF` and `CONTEXT_BRIEF` are: transient, visible
    /// to the request that carried it, never folded into history. It is not part
    /// of `Options::system` because the message it derives from does not exist
    /// when that string is built.
    pub sources: Option<h_agent_context::sources::Limits>,
    /// How a `session://` reference becomes text. Supplied by whoever holds the
    /// store; the loop never learns a path format. `None` means every session
    /// reference in the prompt is refused with `session_unavailable` — an honest
    /// gap in the block, never a pretend read.
    pub session_reader: Option<crate::sources_turn::SessionReader>,
    /// After how many steps the turn's standing instruction is restated at the
    /// end of the request. `None` is off; the loop is byte-for-byte unchanged.
    pub remind_latest_after: Option<u32>,
    /// Cross-process inbox sidecar drained into the durable queues at each
    /// claim boundary. `None` means this agent has no cross-process sender;
    /// in-process callers enqueue directly on the log.
    pub external_inbox: Option<std::path::PathBuf>,
    /// Shared run budget for this turn and anything it delegates to. `None`
    /// keeps the old behaviour (only `max_steps` and `cancel` bound the turn).
    ///
    /// Each model step acquires one call from the budget before the provider
    /// is opened. Nested work given a clone of the same budget spends the same
    /// calls, cost and deadline; see [`crate::run_budget`].
    pub run_budget: Option<crate::run_budget::RunBudget>,
    /// What one model step is expected to cost, stated by the caller. Defaults
    /// to [`crate::run_budget::CostEstimate::Unknown`]: a budget with a cost
    /// limit then refuses the step instead of treating its price as zero.
    pub run_budget_step_cost: crate::run_budget::CostEstimate,
}

impl Options {
    /// Build options with the project defaults (64 steps, 2 retries, wall clock).
    ///
    /// A real project is not four files: it needs writes, a verification loop,
    /// and a browser check. At 24 steps a competent run reaches the first
    /// `verify` and is cut off before it can fix or report. At 48 it reaches
    /// the browser and is cut off while fixing the first real UI failure. 64
    /// leaves room for one repair loop without turning a stuck turn into an
    /// unbounded bill.
    pub fn new(
        provider: Arc<dyn Provider>,
        log: Arc<dyn EventLog>,
        model: impl Into<String>,
        session_id: impl Into<String>,
        workspace: impl Into<String>,
    ) -> Self {
        Self {
            provider,
            providers: BTreeMap::new(),
            log,
            model: model.into(),
            session_id: session_id.into(),
            workspace: workspace.into(),
            system: String::new(),
            workbench: String::new(),
            tools: None,
            max_steps: 64,
            max_retries: 2,
            max_parallel: DEFAULT_MAX_PARALLEL,
            compact_after_bytes: DEFAULT_COMPACT_AFTER_BYTES,
            context: ContextBudget::default(),
            max_tokens: None,
            temperature: None,
            top_p: None,
            reasoning_effort: None,
            plan_mode: Arc::new(AtomicBool::new(false)),
            plan_review: None,
            tool_review: None,
            prompt_recorded: false,
            quote: None,
            turn_attempt: 0,
            retry_of: 0,
            steering: None,
            on_text: None,
            on_delta: None,
            on_reasoning: None,
            attachments: None,
            hidden: None,
            hooks: crate::hooks::Hooks::none(),
            dispatch: crate::dispatch::Dispatch::none(),
            clock: Arc::new(h_agent_core::now_millis),
            cancel: Cancel::default(),
            provider_name: String::new(),
            cache: UNKNOWN,
            prune: None,
            sources: None,
            session_reader: None,
            remind_latest_after: None,
            external_inbox: None,
            run_budget: None,
            run_budget_step_cost: crate::run_budget::CostEstimate::Unknown,
        }
    }
}

/// The model-facing part of an Agent's selection. Provider wiring is fixed by
/// `Options`; this is what a resident host may move between steps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSelection {
    pub provider: Option<String>,
    pub model: String,
    pub reasoning_effort: Option<String>,
    pub max_tokens: Option<i64>,
}

/// Runtime-composable prompt sections, keyed by stable id. The map is shared so
/// a host or runtime scope can add/remove a section while an Agent is resident;
/// the next turn sees the new composition and records a `system/message` row
/// when the body changed.
#[derive(Clone, Default)]
pub struct PromptSections(std::sync::Arc<std::sync::RwLock<Vec<(String, String)>>>);

impl PromptSections {
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert or replace a section. New sections append in call order and an
    /// update keeps its original position, so a host controls the prompt order
    /// by the order it registers sections rather than by section name.
    pub fn set(&self, id: impl Into<String>, text: impl Into<String>) {
        let id = id.into();
        let text = text.into();
        let mut sections = self.0.write().unwrap_or_else(|e| e.into_inner());
        if text.is_empty() {
            sections.retain(|(key, _)| key != &id);
            return;
        }
        if let Some((_, existing)) = sections.iter_mut().find(|(key, _)| key == &id) {
            *existing = text;
        } else {
            sections.push((id, text));
        }
    }

    pub fn remove(&self, id: &str) -> bool {
        let mut sections = self.0.write().unwrap_or_else(|e| e.into_inner());
        let before = sections.len();
        sections.retain(|(key, _)| key != id);
        sections.len() != before
    }

    pub fn get(&self, id: &str) -> Option<String> {
        let sections = self.0.read().unwrap_or_else(|e| e.into_inner());
        sections
            .iter()
            .find(|(key, _)| key == id)
            .map(|(_, text)| text.clone())
    }

    pub fn ids(&self) -> Vec<String> {
        let sections = self.0.read().unwrap_or_else(|e| e.into_inner());
        sections.iter().map(|(key, _)| key.clone()).collect()
    }

    pub fn is_empty(&self) -> bool {
        let sections = self.0.read().unwrap_or_else(|e| e.into_inner());
        sections.is_empty()
    }

    /// Sections in registration order, separated by a blank line.
    pub fn render(&self) -> String {
        let sections = self.0.read().unwrap_or_else(|e| e.into_inner());
        sections
            .iter()
            .map(|(_, text)| text.as_str())
            .filter(|text| !text.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

/// Outcome of one turn. Kept even when `error` is set so callers can render the
/// partial reply, exactly like the Go `(Result, error)` pair.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunResult {
    pub turn: u32,
    pub steps: usize,
    /// Every assistant text in the turn, in order. Kept for callers that render
    /// a partial reply; it is not a final answer.
    pub text: String,
    /// The last assistant message that carried text in this turn. An evaluator
    /// that compares a final answer must use this, never the accumulated `text`.
    pub last_text: String,
    /// The exact value a concluding `final_answer` tool handed back in
    /// `meta.finalAnswer`. `None` means no tool supplied one; `last_text` is
    /// then the best fallback, but it may contain narration.
    pub final_answer: Option<String>,
    /// One of `TURN_COMPLETED`, `TURN_CANCELLED`, `TURN_ERROR`. Recovery writes
    /// `TURN_INTERRUPTED` directly; the loop never returns it.
    pub reason: &'static str,
}

/// The text of the last message the user sent, or empty when the turn carries
/// none (a resumed or kick-driven turn may only have tool results in flight).
///
/// `@path` references are read out of this string by
/// [`h_agent_context::sources`]. Looking at the folded request instead of a
/// stored copy is what keeps the block reproducible: whichever message the
/// request carries is the message that was scanned.
fn last_user_text(messages: &[Message]) -> String {
    messages
        .iter()
        .rev()
        .find(|message| matches!(message.role, h_agent_llm::Role::User))
        .map(|message| message.content.clone())
        .unwrap_or_default()
}

/// The history's size, as the request will carry it: text bytes, tool-call
/// arguments, and the bytes of any image the model is about to be sent.
///
/// This is not a token count: the loop cannot see a tokenizer, and an estimate
/// that errs toward *not* compacting is the honest direction — a needless
/// summary replaces records a reader can no longer see.
fn request_bytes(history: &[Message]) -> usize {
    let mut total = 0usize;
    for message in history {
        total += message.content.len();
        for call in &message.tool_calls {
            total += call.name.len() + call.args.to_string().len();
        }
        for part in &message.parts {
            total += match part {
                ContentPart::Text(text) => text.len(),
                ContentPart::Image { media_type, data } => media_type.len() + data.len(),
                ContentPart::Audio { media_type, data } => media_type.len() + data.len(),
                ContentPart::Video { media_type, data } => media_type.len() + data.len(),
            };
        }
    }
    total
}

/// How many tool calls one parallel group may have in flight. Ten is what the
/// reference implementation batches by; it is a small number on purpose — a
/// model asking for thirty reads does not get thirty threads over a workspace
/// whose filesystem may be on a spinning disk.
pub const DEFAULT_MAX_PARALLEL: usize = 10;

/// When the model's next request would carry more than this many bytes of
/// history, the loop compacts the log's older half before sending it.
///
/// The number is a guess at where providers start refusing, made deliberately
/// large: compaction costs a provider call and replaces records a reader can no
/// longer see in the transcript, so it must only fire on sessions that are
/// genuinely long. Zero turns it off, which is what a caller that wants manual
/// control sets.
pub const DEFAULT_COMPACT_AFTER_BYTES: usize = 512 * 1024;

/// The tools a plan-mode turn may still use: the ones that only observe.
///
/// This is a name allowlist, not a capability query, because the loop has no
/// `Tool` trait to ask. A name that is not listed is refused even if a later
/// build adds something harmless under a new name: the failure direction is
/// "no writes", which is the only safe one for a mode whose whole point is
/// that nothing is touched yet. `batch` is refused on purpose - it can hide a
/// write inside a nested call the executor dispatches, and the loop cannot see
/// through it.
pub const PLAN_TOOLS: [&str; 11] = [
    "fs_read",
    "fs_glob",
    "fs_grep",
    "read_image",
    "read_media",
    "video_understand",
    "read_pdf",
    "office_read",
    "web_fetch",
    "web_search",
    // Searches and fetches only: the same read-only reach as the two above.
    "research",
];

/// Whether a tool may run while the session is planning.
pub fn plan_allows(name: &str) -> bool {
    PLAN_TOOLS.contains(&name)
}

/// Code on a `tool/result` for a call a plan-mode turn refused to run.
pub const CODE_PLAN_READ_ONLY: &str = "plan_read_only";

/// Tool a planning model calls to submit its finished plan for approval.
pub const EXIT_PLAN_TOOL: &str = "exit_plan_mode";

/// Code on a `tool/result` when leaving plan mode was not approved or failed.
pub const CODE_PLAN_REVIEW: &str = "plan_review";

/// The virtual tool advertised while plan mode is on. It is handled by the
/// loop itself: the executor has no such tool, and only the loop may flip the
/// mode and write the `plan_mode` row that explains the switch.
pub fn exit_plan_spec() -> ToolSpec {
    ToolSpec {
        name: EXIT_PLAN_TOOL.to_string(),
        description: "Submit the finished plan for human approval and leave plan mode. \
            Call this only when the plan is complete and specific enough to execute. \
            If approved, plan mode turns off and the full tool set becomes available."
            .to_string(),
        schema: json!({
            "type": "object",
            "properties": {
                "plan": {
                    "type": "string",
                    "description": "The concrete implementation plan: what changes, where, and in what order."
                }
            },
            "required": ["plan"]
        }),
    }
}

/// Code on a `tool/result` for a call the repeat guard refused to run.
///
/// Its own code, not `plan_read_only`: a reader must be able to tell "this turn
/// may not write" from "this exact call has been asked for too many times".
pub const CODE_REPEAT_REFUSED: &str = "repeat_refused";

/// The result code for a `batch` call refused because tool hooks are installed.
/// The executor expands batch calls internally, so the agent-layer `pre-tool` /
/// `post-tool` seams never see the nested calls. Allowing batch would let a
/// plugin's veto or redactor be bypassed by wrapping the call in a batch; the
/// honest failure is to refuse the wrapper, not to claim coverage it does not
/// have.
pub const CODE_BATCH_WITH_HOOKS: &str = "hook_batch_unavailable";

/// The result code for a `run_script` call refused because tool hooks are
/// installed. Scripts execute nested calls inside the executor, below the
/// agent-layer `pre-tool` / `post-tool` seams, so allowing the wrapper would let
/// a plugin's veto or redactor be bypassed. Refuse it for the same reason as
/// `batch`.
pub const CODE_SCRIPT_WITH_HOOKS: &str = "hook_script_unavailable";

/// The executor's batch tool name. The agent does not import `h-agent-tool`; this
/// is the one name both layers have to agree on.
const BATCH_TOOL: &str = "batch";

/// The PTC script tool name, kept in sync with `h_agent_tool::ptc::SCRIPT_TOOL`.
const SCRIPT_TOOL: &str = "run_script";

/// What the model is told while plan mode is on. A mode that changes which
/// tools exist must say so in words too: a model that only discovers the wall
/// by hitting it spends steps on refusals instead of on the plan.
const PLAN_BRIEF: &str = "Plan mode is on for this turn. You may only observe: read files, search, and fetch. Nothing you say is written to the workspace, and the tools that would write are not being offered to you. Work out what should change, where, and in what order. When the plan is complete, call exit_plan_mode with the full plan text for human approval; after approval plan mode turns off and you may execute. Until then do not claim to have changed anything.";

/// The last few requests of a turn get one instruction that is not a new task:
/// land the work. It is transient, like `PLAN_BRIEF`, because the step limit is
/// a property of this turn, not of the session.
const BUDGET_BRIEF: &str = "The turn is near its step limit. Stop starting new searches or new lines of work. If a final_answer tool is available, call it now with the best supported answer; otherwise stop and answer in plain text. If the answer is not established, say in one line what is missing. Do not narrate this decision.";

/// What the model is told while the history is near, but not yet past, the size
/// at which it will be compacted.
///
/// Compaction replaces the older records with a summary at the next turn
/// boundary, and the model cannot choose what goes. A model that only learns the
/// window was full after the fact has usually left the one thing that mattered —
/// an unresolved question, a half-finished edit — in the part that just
/// disappeared. This is the notice that lets it checkpoint first. It is
/// transient, like [`PLAN_BRIEF`]: the size of a request is a property of this
/// turn, and a log row per notice would say nothing a reader cannot recompute.
const CONTEXT_BRIEF: &str = "Context pressure: this session's history is close to the size at which the older part is replaced by a summary at the start of a turn, and the records that go are not chosen by you. Before that happens, checkpoint what matters so a reader holding only the summary can continue: state the durable findings, the open question and the next step plainly in your reply, or in the workspace when you can write. Keep working: do the checkpoint alongside the next step rather than instead of it.";

/// What changes while a turn runs, threaded through the step functions.
///
/// `repeats` is derived from history at the turn boundary and updated as tool
/// calls go out; `plan` is read once at that same boundary so the model is not
/// told one thing and faced with another halfway through. They travel together
/// because every step needs both, and neither is session state: the counts reset
/// on a new user message and the plan flag belongs to that one message.
/// `context_warned` is the one member that moves mid-turn, because the history
/// grows mid-turn.
struct TurnFlags {
    repeats: crate::repeat::RepeatGuard,
    plan: bool,
    /// User-message payloads (initial prompt or claimed steer) that belong to
    /// this step but are only written once `pre-step` admits it. A rejected
    /// pre-step must leave no user/message row behind.
    pending_user: Vec<(u32, Value)>,
    /// The resident driver already claimed the first step's next-step batch and
    /// next-turn head; the first `steps` call must not claim them twice.
    preclaimed_first: bool,
    /// Whether this turn already carried [`CONTEXT_BRIEF`]. The notice is sent
    /// once, on the first request that reaches the warning line: a long turn
    /// grows through its own tool results, so waiting for the next turn would
    /// mean the model is told only after the summary took the records away.
    /// Repeating it every step would spend the budget it warns about.
    context_warned: bool,
    /// The prompt-side context block, rendered on the first step of the turn.
    /// Held so every later step of the same turn sends the same bytes: a block
    /// that re-rendered per step (a clock that moved, a file that changed) would
    /// rewrite the cached prefix on every request and cost more than it carries.
    ///
    /// The whole rendering is kept, not just the text, because `request/context`
    /// names each segment and its digest — the row is what makes the block
    /// checkable after the clock has moved.
    sources: Option<h_agent_context::sources::Rendered>,
}

/// Phase values for [`Agent::phase`]. Kept as `u8` in an atomic because the
/// loop is `&self` and callers may observe the phase from another thread.
const PHASE_IDLE: u8 = 0;
const PHASE_RUNNING: u8 = 1;
const PHASE_MAINTENANCE: u8 = 2;

/// A fold cursor over the log.
///
/// The projection inside is derived state, never truth: it only ever advances
/// by events the store just handed over, and `Projection::apply` drops a record
/// whose `seq` is not newer than the last one it folded. That guard is what
/// makes a stale cursor harmless — re-reading a few events costs a few skips,
/// not double-counted messages.
struct Folded {
    projection: Projection,
    /// Byte position just past the last complete line folded in.
    offset: u64,
}

/// The one-turn loop. Cheap to clone handles; all state is in `Options`.
pub struct Agent {
    opt: Options,
    cur_turn: AtomicU32,
    cur_step: AtomicU32,
    /// The model selection in force for the next unprepared step. `Options`
    /// seeds it at construction; [`Agent::select_model`] moves it without
    /// rebuilding the loop, and every step reads the current value before it
    /// builds its request.
    selection: Mutex<ModelSelection>,
    prompt_sections: Mutex<PromptSections>,
    /// The phase and a condition variable so a caller can wait for idle instead
    /// of polling. The phase stays the truth; the condvar is only a wake-up.
    idle_lock: Mutex<()>,
    idle_cv: std::sync::Condvar,
    /// Tool names of the previous request in this run, so `request/header` can
    /// say `change` when the set moved instead of always claiming `series`.
    last_tools: Mutex<Vec<String>>,
    /// The route (provider label, model) of the previous committed assistant
    /// step, so a model switch can append the DSH-style notice once.
    last_route: Mutex<Option<(String, String)>>,
    /// One background wake drainer at a time for followup/steer.
    driver_running: AtomicBool,
    /// A wake that arrived while maintenance or an aborted activity owned the
    /// loop, replayed once the loop converges back to idle.
    wake_requested: AtomicBool,
    /// The owner was disposed: no wake may start a new driver, even if input is
    /// queued later.
    disposed: AtomicBool,
    /// The cancel token handed to the active maintenance job, aborted by
    /// [`Agent::cancel`] alongside an in-flight turn.
    maintenance_cancel: Mutex<Option<Cancel>>,
    /// Set by `clear_inbox`; a later error path must not return the claim that
    /// the clear already discarded. Reset by the next claim, like DSH.
    claim_discarded: AtomicBool,
    /// The resident phase. `run` moves it to `running` for its duration and back
    /// to `idle`; `kick` drives many `run`s. Nothing else touches it.
    phase: AtomicU8,
    /// The fold cursor behind [`Agent::snapshot`]. Before this existed every turn
    /// read and re-parsed the whole log: at the bench's measured 88,916 projected
    /// events/second that is 1.8 s of work at 100k events, spent before the
    /// first byte reaches the model.
    folded: Mutex<Option<Folded>>,
    /// The fold cursor behind [`Agent::pending`]. Same rule as [`Folded`]:
    /// derived state that advances only by records the log handed over, so a
    /// restart or a second process is still the truth.
    inbox: Mutex<InboxCursor>,
    /// FNV-1a of the system prompt, computed once at construction. It is a
    /// change detector, not a checksum of trust: it lets `request/context` say
    /// "these two requests carried the same prompt" without spending eight
    /// kilobytes per step to say it.
    system_fingerprint: String,
    /// Whether this process already looked for a logged system body. A CLI log
    /// carries it in `session/start`; an HTTP-created log does not, and writes
    /// `session/system` on the first turn. The flag keeps that lookup off every
    /// later turn while still re-checking after a restart.
    system_checked: AtomicBool,
    /// Image parts earlier requests withheld, as `(seq, part)`. Lazy: the first
    /// turn scans the log once, then this is only appended to, so a resident
    /// agent does not re-read every offload row on every request.
    image_offloads: Mutex<Option<BTreeSet<(u64, usize)>>>,
    /// The one-run system body this process last recorded in `system/message`.
    /// A host that passes the same body every turn would otherwise write a row
    /// per turn saying nothing changed. Memory, not log: after a restart the
    /// first run with an override writes one row that repeats a body the log
    /// already holds, which is a true statement about that run rather than a
    /// claim the log got wrong.
    last_system: Mutex<String>,
    /// Whether `session-start` already fired for this Agent instance. A
    /// resident agent runs many turns but the lifecycle edge is once per
    /// process activation.
    session_started: AtomicBool,
    /// Hook-provided context waiting for the next model step: SessionStart and
    /// SubagentStart both inject through this one queue.
    hook_contexts: Mutex<Vec<String>>,
    /// Monotonic counter for title generations. A title written with a lower
    /// revision than the projection's is dropped, so a slow older request can
    /// never overwrite the title a newer one produced.
    title_request: std::sync::atomic::AtomicU64,
    /// Serialises the final "check rename/revision + append session/titled"
    /// window so two concurrent distill passes cannot both believe they won.
    title_write: Mutex<()>,
}

/// A resident fold cursor over `agent/inbox` rows.
///
/// The inbox itself lives in the log. This only remembers the last complete
/// line folded and the queue that prefix produced, so a steady-state
/// [`Agent::pending`] reads what was appended instead of the whole session.
/// Every advance comes from [`EventLog::read_after`]; the cursor is never
/// allowed to invent a queue the log does not contain.
#[derive(Default)]
pub struct InboxCursor {
    inbox: Inbox,
    offset: Option<u64>,
}

impl InboxCursor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Fold the queue as of now, reusing the prefix already folded.
    pub fn pending(&mut self, log: &dyn EventLog) -> Result<Inbox> {
        if let Some(offset) = self.offset {
            // Reconcile against the file's tail before applying anything: an
            // offset past EOF means the queue we hold describes a prefix that
            // no longer exists, and a log that cannot report a tail must not be
            // read with an offset it will ignore.
            let tail = match log.tail_offset() {
                Ok(Some(tail)) => tail,
                _ => {
                    let (inbox, offset) = fold_inbox(log, 0)?;
                    self.inbox = inbox.clone();
                    self.offset = offset;
                    return Ok(inbox);
                }
            };
            if tail == offset {
                return Ok(self.inbox.clone());
            }
            if tail < offset {
                self.inbox = Inbox::default();
                self.offset = Some(0);
            }

            let start = self.offset.unwrap_or(0);
            let mut inbox = self.inbox.clone();
            let next = log.read_after(start, &mut |event| {
                crate::inbox::apply(&mut inbox, event);
                Ok(())
            })?;
            if let Some(next) = next {
                self.inbox = inbox;
                self.offset = Some(next);
                return Ok(self.inbox.clone());
            }
            // The log claimed a tail but then could not report a cursor. Drop
            // the cache and let the next call start from zero.
            self.offset = None;
            return Ok(inbox);
        }

        let (inbox, offset) = fold_inbox(log, 0)?;
        self.inbox = inbox.clone();
        self.offset = offset;
        Ok(inbox)
    }
}

fn fold_inbox(log: &dyn EventLog, offset: u64) -> Result<(Inbox, Option<u64>)> {
    let mut inbox = Inbox::default();
    let next = log.read_after(offset, &mut |event| {
        crate::inbox::apply(&mut inbox, event);
        Ok(())
    })?;
    Ok((inbox, next))
}

/// Fold the `agent/inbox` rows out of a log from byte zero, without
/// materialising the log.
///
/// A resident agent uses [`InboxCursor`] and only reads the tail after its
/// first call; this helper is the cold-start shape and the reference path used
/// when comparing a full replay with the cursor.
pub fn pending_from_log(log: &dyn EventLog) -> Result<Inbox> {
    let (inbox, _) = fold_inbox(log, 0)?;
    Ok(inbox)
}

// The turn is split by phase. It used to be one `impl` block of 2,500 lines,
// which reads as a single function with seven chapters and hides the seams a
// reader needs: what a turn is, what a step is, what the log is. Each module
// below is one seam and nothing else, so a change lands where its cause is.
//
// Visibility stays `pub(super)`: the split is a layout choice, not a wider
// surface. Paths are explicit because lib.rs declares every module with
// `#[path]`, so a child directory is not inferred from this file.
#[path = "agent/distill.rs"]
mod distill;

pub use distill::{DistillError, DistillReport, Distiller, TitleRefresh, Wanted};
#[path = "agent/history.rs"]
mod history;
#[path = "agent/lifecycle.rs"]
mod lifecycle;
#[path = "agent/log.rs"]
mod log;
#[path = "agent/step.rs"]
mod step;
#[path = "agent/stream.rs"]
mod stream;
#[path = "agent/tools.rs"]
mod tools;
#[path = "agent/turn.rs"]
mod turn;

/// Whether a result asked the loop to end the turn at this point.
///
/// Only the tool that produced the result can answer this: the loop never infers
/// a conclusion from an empty output or an error. A malformed `conclude` value
/// (a string, a number) reads as "no", because guessing intent from data the
/// contract does not describe is how a reader starts lying.
fn concluded(result: &ToolResult) -> bool {
    result
        .meta
        .as_ref()
        .and_then(|meta| meta.get(CONCLUDE_META))
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}

/// Turn a tool's `meta.progress` into a row §4.0.19 can describe, or `None`.
///
/// A malformed value writes no row rather than a row a reader would have to
/// guess about: `text` must be a non-blank string (clipped the same way the
/// builtin clips, so a plugin gets the same contract), and `percent` must be a
/// non-negative integer no greater than 100. Only the two contract members are
/// kept; anything else the tool put in the object is dropped, so a plugin
/// cannot grow the payload behind the contract's back.
fn progress_row(value: &Value) -> Option<Value> {
    let object = value.as_object()?;
    let text = object.get("text")?.as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    let text = if text.len() > MAX_PROGRESS_BYTES {
        format!(
            "{}…",
            truncate_utf8(text, MAX_PROGRESS_BYTES - '…'.len_utf8())
        )
    } else {
        text.to_string()
    };
    let mut row = Map::new();
    row.insert("text".into(), json!(text));
    if let Some(percent) = object.get("percent").and_then(Value::as_u64) {
        if percent <= 100 {
            row.insert("percent".into(), json!(percent));
        }
    }
    Some(Value::Object(row))
}

/// A tool result may carry one progress object, or an array when a `batch`
/// forwarded progress from several nested calls. Both shapes produce rows; an
/// unknown member in the array is skipped, not treated as a batch failure.
fn progress_rows(value: &Value) -> Vec<Value> {
    match value {
        Value::Array(rows) => rows.iter().filter_map(progress_row).collect(),
        _ => progress_row(value).into_iter().collect(),
    }
}

/// Turn `meta.scriptCalls` into the pairs the log needs, one per inner call.
///
/// The rows are the tool's facts; the shape below is this log's. A row without a
/// `callId` cannot be paired with anything and is dropped, and the members kept
/// are the ones `tool/call` and `tool/result` already carry plus `parent`, so a
/// script cannot grow the payload behind the contract's back by inventing keys.
fn script_rows(value: Option<&Value>) -> Vec<(Value, Value)> {
    let Some(Value::Array(rows)) = value else {
        return Vec::new();
    };
    let mut pairs = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(object) = row.as_object() else {
            continue;
        };
        let Some(call_id) = object.get("callId").and_then(Value::as_str) else {
            continue;
        };
        let tool = object
            .get("tool")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let parent = object.get("parent").and_then(Value::as_str);
        let mut called = Map::new();
        called.insert("callId".into(), json!(call_id));
        called.insert("tool".into(), json!(tool));
        if let Some(args) = object.get("args") {
            called.insert("args".into(), args.clone());
        }
        if let Some(parent) = parent {
            called.insert("parent".into(), json!(parent));
        }
        let mut done = Map::new();
        done.insert("callId".into(), json!(call_id));
        done.insert("tool".into(), json!(tool));
        done.insert(
            "ok".into(),
            json!(object.get("ok").and_then(Value::as_bool).unwrap_or(false)),
        );
        if let Some(output) = object.get("output").and_then(Value::as_str) {
            done.insert("output".into(), json!(output));
        }
        if let Some(code) = object.get("code").and_then(Value::as_str) {
            if !code.is_empty() {
                done.insert("code".into(), json!(code));
            }
        }
        if object.get("truncated").and_then(Value::as_bool) == Some(true) {
            done.insert("truncated".into(), json!(true));
        }
        if let Some(parent) = parent {
            done.insert("parent".into(), json!(parent));
        }
        pairs.push((Value::Object(called), Value::Object(done)));
    }
    pairs
}

/// Turn `meta.scriptAgents` into the rows §4.0.31 describes, one per agent.
///
/// The parent is taken from the call, not from the row: a tool that named a
/// different parent would be writing about an orchestration that is not this
/// one. A row without a name or an index is dropped, because a row nobody can
/// place in the run is not a fact about it.
fn agent_rows(value: Option<&Value>, parent: &str) -> Vec<Value> {
    let Some(Value::Array(rows)) = value else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(object) = row.as_object() else {
            continue;
        };
        let Some(index) = object.get("index").and_then(Value::as_u64) else {
            continue;
        };
        let Some(name) = object.get("name").and_then(Value::as_str) else {
            continue;
        };
        let mut kept = Map::new();
        kept.insert("parent".into(), json!(parent));
        kept.insert("index".into(), json!(index));
        kept.insert("name".into(), json!(name));
        kept.insert(
            "ok".into(),
            json!(object.get("ok").and_then(Value::as_bool).unwrap_or(false)),
        );
        if let Some(ms) = object.get("ms").and_then(Value::as_i64) {
            kept.insert("ms".into(), json!(ms.max(0)));
        }
        if let Some(bytes) = object.get("bytes").and_then(Value::as_u64) {
            kept.insert("bytes".into(), json!(bytes));
        }
        if let Some(note) = object.get("note").and_then(Value::as_str) {
            let note = note.trim();
            if !note.is_empty() {
                let note = if note.len() > MAX_AGENT_NOTE_BYTES {
                    format!(
                        "{}…",
                        truncate_utf8(note, MAX_AGENT_NOTE_BYTES - '…'.len_utf8())
                    )
                } else {
                    note.to_string()
                };
                kept.insert("note".into(), json!(note));
            }
        }
        out.push(Value::Object(kept));
    }
    out
}

/// The row that closes one script's orchestration (§4.0.32), or `None`.
///
/// It is written only when the tool says agents ran: a call that started none
/// leaves no run row, so "no row" means "no orchestration" rather than "zero
/// agents", which is the same distinction the run row itself makes with `ok`.
fn run_row(value: Option<&Value>, parent: &str) -> Option<Value> {
    let object = value?.as_object()?;
    let agents = object.get("agents").and_then(Value::as_u64)?;
    if agents == 0 {
        return None;
    }
    let mut kept = Map::new();
    kept.insert("parent".into(), json!(parent));
    kept.insert("agents".into(), json!(agents));
    kept.insert(
        "failed".into(),
        json!(object.get("failed").and_then(Value::as_u64).unwrap_or(0)),
    );
    kept.insert(
        "ok".into(),
        json!(object.get("ok").and_then(Value::as_bool).unwrap_or(false)),
    );
    if let Some(ms) = object.get("ms").and_then(Value::as_i64) {
        kept.insert("ms".into(), json!(ms.max(0)));
    }
    if let Some(reason) = object.get("stopReason").and_then(Value::as_str) {
        kept.insert("stopReason".into(), json!(reason));
    }
    if let Some(phases) = object.get("phases").and_then(Value::as_array) {
        kept.insert(
            "phases".into(),
            Value::Array(phases.iter().take(128).cloned().collect()),
        );
    }
    if let Some(logs) = object.get("logs").and_then(Value::as_array) {
        kept.insert(
            "logs".into(),
            Value::Array(logs.iter().take(128).cloned().collect()),
        );
    }
    if let Some(dropped) = object.get("droppedProgress").and_then(Value::as_u64) {
        kept.insert("droppedProgress".into(), json!(dropped));
    }
    Some(Value::Object(kept))
}

/// The result the loop writes for a call plan mode refused to run.
///
/// `is_error` is true because the model asked for something that did not happen:
/// a silent success would leave it believing a file changed. The code is its own
/// so a reader can tell this apart from a tool that failed on its own.
fn plan_refusal(name: &str) -> ToolResult {
    ToolResult {
        output: format!(
            "plan mode: {name} was not run. This turn may only observe ({}); write tools are refused until the session leaves plan mode.",
            PLAN_TOOLS.join(", ")
        ),
        is_error: true,
        code: CODE_PLAN_READ_ONLY.to_string(),
        truncated: false,
        meta: None,
        parts: Vec::new(),
    }
}

/// The result the loop writes for a call the repeat guard refused to run.
///
/// The output names the count and the limit and points at the earlier results:
/// a refusal that does not say what to do next just moves the loop one step
/// over. `is_error` is true because the call did not run; the code keeps this
/// distinct from a tool that failed on its own.
fn repeat_refusal(name: &str, count: usize) -> ToolResult {
    ToolResult {
        output: format!(
            "repeat guard: `{name}` was not run. This exact call has now been asked for {count} times since the last user message (limit {}); the earlier results are above. Read them, change the arguments, or stop and say what is blocking you.",
            crate::repeat::REFUSE_AT
        ),
        is_error: true,
        code: CODE_REPEAT_REFUSED.to_string(),
        truncated: false,
        meta: None,
        parts: Vec::new(),
    }
}

/// The result the loop writes when a `batch` call arrives while tool hooks are
/// installed. The nested calls would run inside the executor, below the agent's
/// `pre-tool` / `post-tool` seams, so the wrapper is refused rather than allowed
/// to carry a call past a plugin's veto or redactor.
fn batch_refusal() -> ToolResult {
    ToolResult {
        output: format!(
            "batch is unavailable while tool hooks are installed: {BATCH_TOOL} is expanded inside the executor, so before_tool/after_tool would not see its nested calls. Call the tools one at a time."
        ),
        is_error: true,
        code: CODE_BATCH_WITH_HOOKS.to_string(),
        truncated: false,
        meta: None,
        parts: Vec::new(),
    }
}

/// The result the loop writes when a `run_script` call arrives while tool hooks
/// are installed. Like `batch`, its inner calls run inside the executor and
/// never cross the agent's tool hooks, so the wrapper is refused rather than
/// allowed to carry calls past a veto or redactor.
fn script_refusal() -> ToolResult {
    ToolResult {
        output: format!(
            "{SCRIPT_TOOL} is unavailable while tool hooks are installed: its inner calls run inside the executor, so before_tool/after_tool would not see them. Call the tools one at a time."
        ),
        is_error: true,
        code: CODE_SCRIPT_WITH_HOOKS.to_string(),
        truncated: false,
        meta: None,
        parts: Vec::new(),
    }
}

// ---- internal result shapes -----------------------------------------------

struct StepsOut {
    count: usize,
    stop: &'static str,
    text: String,
    /// The last non-empty assistant text produced by this turn, not by an
    /// earlier one. Tracked as steps run because compaction can shorten the
    /// history below the turn's original start index.
    last_text: String,
    final_answer: Option<String>,
    error: Option<Error>,
}

struct StepOut {
    text: String,
    stop: &'static str,
    calls: Vec<ToolCall>,
    error: Option<Error>,
    /// The tools actually advertised by the request this step sent. `None`
    /// means the step failed before a request existed.
    admission: Option<ToolAdmission>,
    /// False when the step failed before `step/start` was emitted (a pre-step
    /// hook rejection). Such a step does not count against `max_steps`.
    opened_step: bool,
}

/// What `run_tools` learned at the end of a step: whether a tool concluded the
/// turn, and the exact answer if the tool was `final_answer`.
struct ToolStop {
    concluded: bool,
    final_answer: Option<String>,
}

struct StreamOut {
    text: String,
    reasoning: String,
    usage: Usage,
    calls: Vec<ToolCall>,
    stop: &'static str,
    error: Option<Error>,
}

struct Consumed {
    text: String,
    reasoning: String,
    stop_reason: Option<String>,
    cancelled: bool,
    error: Option<Error>,
    stream: Vec<StreamRecord>,
}

/// Guarantees `Stream::close` is called exactly once on every return path.
struct StreamClose {
    stream: Box<dyn Stream>,
    closed: bool,
}

impl StreamClose {
    fn close_once(&mut self) {
        if !self.closed {
            self.stream.close();
            self.closed = true;
        }
    }
}

impl Drop for StreamClose {
    fn drop(&mut self) {
        self.close_once();
    }
}
