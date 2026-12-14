//! The one-turn agent loop (port of forge-go/internal/agent/agent.go).
//!
//! One public call [`Agent::run`] drives a single user turn. History is only
//! ever derived from the append-only log, and the fold that derives it keeps a
//! cursor: a resident loop replays the tail it has not seen instead of the whole
//! file every turn (invariant I1 still holds — the cursor is a position in the
//! log, not a second copy of anything in it). Events for a turn are emitted in
//! the frozen events-v1 order; the envelope step is 1-based while payload
//! indices stay 0-based.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_evolution_core::{truncate_utf8, Error, ErrorKind, Event, EventType, Result};
use agent_evolution_llm::{
    Aggregator, CachePolicy, ContentPart, Message, Provider, Request, Stream, ToolCall, Usage,
    UNKNOWN,
};
use agent_evolution_session::{Projection, Snapshot};
use serde_json::{json, Map, Value};

use crate::cancel::Cancel;
use crate::err::{
    cancelled_error, code_of, is_cancelled, refusal_error, retry_delay, retryable_of,
};
use crate::history::{
    next_turn, open_turn, to_llm_messages_with_image_budget, ImageBudget, OffloadedImage,
};
use crate::hooks::CODE_HOOK_FAILED;
use crate::inbox::{Inbox, Msg, Target};
use crate::payload::{
    assistant_attempt, clip_system, error_event, llm_call, normalize_stop, request_context,
    request_header, step_end, step_start, stop_with_calls, turn_end, turn_reason,
    turn_start_attempt, usage_payload, user_message, AttemptAccounting, RequestFacts,
    CODE_CANCELLED, CODE_CONTEXT_OVERFLOW, CODE_SKIPPED, CONCLUDE_META, FINAL_ANSWER_META,
    MAX_SYSTEM_BYTES, STOP_CANCELLED, STOP_END_TURN, STOP_ERROR, STOP_MAX_TOKENS, STOP_TOOL_USE,
};
use crate::repeat::Decision;
use crate::stream::{StreamRecord, StreamRecorder};
use crate::tool::{EventLog, ToolAdmission, ToolCatalog, ToolResult, ToolRunner};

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

/// Supplies image parts for one projected message, or nothing when the caller has
/// no bytes for it. Named rather than inlined: a closure type written twice is a
/// type written twice, and the option around it reads as noise either way.
pub type AttachmentHook =
    Arc<dyn Fn(&agent_evolution_session::projection::Message) -> Vec<ContentPart> + Send + Sync>;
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

/// What one turn's prune pass did, for `request/context` and for `agent-evolution trace`.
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
    /// The HTTP layer already wrote `turn/start` and `user/message`.
    pub prompt_recorded: bool,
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
    /// [ADR-0004](../../docs/11-adr-agent-hooks.md) and [`crate::hooks`].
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
    pub sources: Option<agent_evolution_context::sources::Limits>,
    /// How a `session://` reference becomes text. Supplied by whoever holds the
    /// store; the loop never learns a path format. `None` means every session
    /// reference in the prompt is refused with `session_unavailable` — an honest
    /// gap in the block, never a pretend read.
    pub session_reader: Option<crate::sources_turn::SessionReader>,
    /// After how many steps the turn's standing instruction is restated at the
    /// end of the request. `None` is off; the loop is byte-for-byte unchanged.
    pub remind_latest_after: Option<u32>,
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
            prompt_recorded: false,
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
            clock: Arc::new(wall_clock_ms),
            cancel: Cancel::default(),
            provider_name: String::new(),
            cache: UNKNOWN,
            prune: None,
            sources: None,
            session_reader: None,
            remind_latest_after: None,
        }
    }
}

fn wall_clock_ms() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_millis() as i64,
        Err(_) => 0,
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
/// [`agent_evolution_context::sources`]. Looking at the folded request instead of a
/// stored copy is what keeps the block reproducible: whichever message the
/// request carries is the message that was scanned.
fn last_user_text(messages: &[Message]) -> String {
    messages
        .iter()
        .rev()
        .find(|message| matches!(message.role, agent_evolution_llm::Role::User))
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
pub const PLAN_TOOLS: [&str; 8] = [
    "fs_read",
    "fs_glob",
    "fs_grep",
    "read_image",
    "read_media",
    "read_pdf",
    "web_fetch",
    "web_search",
];

/// Whether a tool may run while the session is planning.
pub fn plan_allows(name: &str) -> bool {
    PLAN_TOOLS.contains(&name)
}

/// Code on a `tool/result` for a call a plan-mode turn refused to run.
pub const CODE_PLAN_READ_ONLY: &str = "plan_read_only";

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

/// The executor's batch tool name. The agent does not import `agent-evolution-tool`; this
/// is the one name both layers have to agree on.
const BATCH_TOOL: &str = "batch";

/// What the model is told while plan mode is on. A mode that changes which
/// tools exist must say so in words too: a model that only discovers the wall
/// by hitting it spends steps on refusals instead of on the plan.
const PLAN_BRIEF: &str = "Plan mode is on for this turn. You may only observe: read files, search, and fetch. Nothing you say is written to the workspace, and the tools that would write are not being offered to you. Work out what should change, where, and in what order, then say so as a plan the human can read. Do not claim to have changed anything; the human will leave plan mode and ask you to execute.";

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
    sources: Option<agent_evolution_context::sources::Rendered>,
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
    /// Tool names of the previous request in this run, so `request/header` can
    /// say `change` when the set moved instead of always claiming `series`.
    last_tools: Mutex<Vec<String>>,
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

impl Agent {
    /// Validate the required knobs. Provider and log are `Arc`s, so presence is
    /// guaranteed by the type; model/session are checked to match the Go errors.
    pub fn new(opt: Options) -> Result<Self> {
        if opt.model.is_empty() {
            return Err(Error::new(ErrorKind::Invalid, "agent: Model is required"));
        }
        if opt.session_id.is_empty() {
            return Err(Error::new(
                ErrorKind::Invalid,
                "agent: SessionID is required",
            ));
        }
        if opt.max_steps == 0 {
            return Err(Error::new(
                ErrorKind::Invalid,
                "agent: MaxSteps must be positive",
            ));
        }
        let system_fingerprint = agent_evolution_core::fingerprint(opt.system.as_bytes());
        Ok(Self {
            opt,
            cur_turn: AtomicU32::new(0),
            cur_step: AtomicU32::new(0),
            last_tools: Mutex::new(Vec::new()),
            phase: AtomicU8::new(PHASE_IDLE),
            folded: Mutex::new(None),
            inbox: Mutex::new(InboxCursor::new()),
            system_fingerprint,
            system_checked: AtomicBool::new(false),
            image_offloads: Mutex::new(None),
        })
    }

    /// A handle callers use to cancel an in-flight turn.
    pub fn canceller(&self) -> Cancel {
        self.opt.cancel.clone()
    }

    /// Turn plan mode on or off. The next turn that starts reads it; a turn
    /// already running keeps the mode it started with, because flipping it
    /// mid-turn would let a write through a wall the model was told about.
    pub fn set_plan_mode(&self, on: bool) {
        self.opt.plan_mode.store(on, Ordering::SeqCst);
    }

    /// Whether plan mode is on right now.
    pub fn plan_mode(&self) -> bool {
        self.opt.plan_mode.load(Ordering::SeqCst)
    }

    // ---- the resident surface ---------------------------------------------
    //
    // DSH's `ReactLoopAgent` is a long-lived object with a phase, an inbox and a
    // `kick()` that runs turns until there is nothing left. agent-evolution's loop has
    // always been `run(text)` = exactly one turn, and that stays: the CLI, the
    // HTTP server and every golden file depend on it. What this section adds is
    // the *resident* shape on top, so a caller that wants a queue gets one that
    // survives a restart instead of one that dies with the process.
    //
    // The queue itself lives in the log (`agent/inbox` rows). The only field
    // here is `InboxCursor`, a fold cursor over that log: every call reconciles
    // it against the file's tail, and a restart begins from nothing. That is
    // deliberate: an in-process deque would be a second copy of the truth, and
    // the whole point is that a second process can pick the work up.

    /// The phase a resident loop is in.
    pub fn phase(&self) -> &'static str {
        match self.phase.load(Ordering::SeqCst) {
            PHASE_RUNNING => "running",
            PHASE_MAINTENANCE => "maintenance",
            _ => "idle",
        }
    }

    /// Move to a phase and record it. A same-phase transition writes nothing:
    /// the log records changes, not heartbeats.
    fn set_phase(&self, next: u8, record: bool) -> Result<()> {
        let prev = self.phase.swap(next, Ordering::SeqCst);
        if prev == next || !record {
            return Ok(());
        }
        let name = match next {
            PHASE_RUNNING => "running",
            PHASE_MAINTENANCE => "maintenance",
            _ => "idle",
        };
        self.emit(0, 0, (EventType::AGENT_STATUS, json!({"phase": name})))
            .map(|_| ())
    }

    /// The pending queues, folded out of the log.
    pub fn pending(&self) -> Result<Inbox> {
        let mut cursor = self.inbox.lock().unwrap_or_else(|e| e.into_inner());
        cursor.pending(self.opt.log.as_ref())
    }

    /// Queue a message for a later turn or step.
    pub fn enqueue(&self, text: &str, target: Target) -> Result<Msg> {
        self.enqueue_from(text, target, None)
    }

    /// Queue a message and record where it came from.
    ///
    /// `source` is shown beside the message in the queue panel. It is optional
    /// because an older writer did not record one; a reader shows "not
    /// recorded" rather than guessing.
    pub fn enqueue_from(&self, text: &str, target: Target, source: Option<&str>) -> Result<Msg> {
        self.ensure_session()?;
        let pending = self.pending()?;
        let mut msg = Msg::new(text)?;
        if let Some(source) = source.filter(|value| !value.trim().is_empty()) {
            msg = msg.with_source(source);
        }
        let ev = crate::inbox::enqueue(&self.opt.session_id, target, &pending, &msg);
        self.opt.log.append(&ev)?;
        Ok(msg)
    }

    /// Pause or resume delivery for both queues.
    ///
    /// A pause is a log row, not an in-memory switch: a second process sees it,
    /// and a crash between the click and the next claim cannot lose it. It stops
    /// the next claim; it does not cancel a turn that is already running.
    pub fn set_paused(&self, paused: bool) -> Result<()> {
        self.ensure_session()?;
        let pending = self.pending()?;
        if pending.paused == paused {
            return Ok(());
        }
        self.opt
            .log
            .append(&crate::inbox::set_paused(&self.opt.session_id, paused))?;
        Ok(())
    }

    /// Take the head of a queue out of the log.
    fn claim(&self, target: Target) -> Result<Option<Msg>> {
        let pending = self.pending()?;
        if pending.paused {
            return Ok(None);
        }
        let Some(head) = pending.queue(target).first().cloned() else {
            return Ok(None);
        };
        let ev = crate::inbox::splice(&self.opt.session_id, target, 0, 1, &[]);
        self.opt.log.append(&ev)?;
        Ok(Some(head))
    }

    /// Run turns until both queues are empty.
    ///
    /// `next-step` is drained before `next-turn`: a message queued for the next
    /// step was queued when something was running, so it is the more urgent of
    /// the two. Each claimed message becomes exactly one `run`, which keeps the
    /// one-turn-per-prompt invariant the rest of the tree relies on.
    ///
    /// This is synchronous, so `when_idle` is trivially true once it returns —
    /// see `kick` for why that is honest here rather than a stub.
    pub fn kick(&self) -> (Vec<RunResult>, Option<Error>) {
        let mut out = Vec::new();
        loop {
            let target = match self.claim(Target::NextStep) {
                Ok(Some(msg)) => {
                    let (result, err) = self.run(&msg.text);
                    out.push(result);
                    if let Some(e) = err {
                        return (out, Some(e));
                    }
                    continue;
                }
                Ok(None) => Target::NextTurn,
                Err(e) => return (out, Some(e)),
            };
            match self.claim(target) {
                Ok(Some(msg)) => {
                    let (result, err) = self.run(&msg.text);
                    out.push(result);
                    if let Some(e) = err {
                        return (out, Some(e));
                    }
                }
                Ok(None) => return (out, None),
                Err(e) => return (out, Some(e)),
            }
        }
    }

    /// Run one maintenance job while the loop is between turns.
    ///
    /// DSH's maintenance phase exists so background work (compaction, indexing)
    /// can happen without a model turn in flight. Here the job is a plain
    /// closure, and the phase is recorded on the log because unlike a turn, a
    /// maintenance window is something a reader has no other way to see: without
    /// agent/status an unexplained gap between two turns is indistinguishable
    /// from a slow provider.
    pub fn run_maintenance<F>(&self, job: F) -> Result<()>
    where
        F: FnOnce() -> Result<()>,
    {
        self.ensure_session()?;
        self.set_phase(PHASE_MAINTENANCE, true)?;
        let out = job();
        let _ = self.set_phase(PHASE_IDLE, true);
        out
    }

    /// True when nothing is running. A caller that needs "wait until the loop
    /// stops" gets the same answer, because `kick` cannot return while a turn is
    /// in flight.
    pub fn when_idle(&self) -> bool {
        self.phase() == "idle"
    }

    /// Run one user turn. The optional error accompanies (never replaces) the
    /// result: a cancelled or failed turn still carries its partial text and
    /// reason, and the `turn/end` event is always written.
    pub fn run(&self, text: &str) -> (RunResult, Option<Error>) {
        self.run_with_system(text, None)
    }

    /// Run one turn with a system prompt that applies to this run only.
    ///
    /// `None` keeps the configured `Options.system`. The resident web host
    /// deliberately uses that configured prompt for every turn so a
    /// post-turn memory write cannot rewrite the cached system prefix; this
    /// seam remains for callers that genuinely need a one-run prompt.
    pub fn run_with_system(
        &self,
        text: &str,
        system_override: Option<&str>,
    ) -> (RunResult, Option<Error>) {
        // The phase moves in memory only, not on the log: a resident loop's
        // liveness is not part of a session's history, and writing two rows per
        // turn would put a diagnostic in every golden file for no reader's
        // benefit. run_maintenance is the one caller that does record a phase,
        // because there the phase is the whole point.
        let previous = self.phase.swap(PHASE_RUNNING, Ordering::SeqCst);
        let out = self.run_adopted(text, system_override);
        self.phase.store(previous, Ordering::SeqCst);
        out
    }

    /// The body of one turn. Split out so the phase is restored at exactly one
    /// place instead of at every early return.
    fn run_adopted(&self, text: &str, system_override: Option<&str>) -> (RunResult, Option<Error>) {
        let system = system_override.unwrap_or(&self.opt.system);
        if let Err(e) = self.ensure_session() {
            return (RunResult::default(), Some(e));
        }
        let mut snap = match self.snapshot() {
            Ok(s) => s,
            Err(e) => return (RunResult::default(), Some(e)),
        };
        let mut turn = next_turn(&snap);

        // PromptRecorded: adopt the turn the HTTP layer already opened instead
        // of writing turn/start + user/message a second time.
        let mut adopted = false;
        if self.opt.prompt_recorded {
            let open = open_turn(&snap);
            if open != 0 {
                turn = open;
                adopted = true;
            }
        }
        if !adopted {
            if let Err(e) = self.emit(
                turn,
                0,
                turn_start_attempt(turn, self.opt.turn_attempt, self.opt.retry_of),
            ) {
                return (RunResult::default(), Some(e));
            }
            if let Err(e) = self.emit(turn, 0, user_message(text)) {
                return (RunResult::default(), Some(e));
            }
        }

        // Trimming happens on the snapshot, before any builder sees it: every
        // wrapper above `to_llm_messages` and every hook downstream then agree
        // on one history. The original tool result stays on the log; the
        // replacement is written as `compaction/prune`, so a replay sends the
        // model the same shortened history this request used.
        let mut pruned = match self.prune_snapshot(&mut snap) {
            Ok(pruned) => pruned,
            Err(e) => return (RunResult::default(), Some(e)),
        };
        let mut history = match self.build_history(&snap, system, turn, true) {
            Ok(history) => history,
            Err(e) => return (RunResult::default(), Some(e)),
        };
        if !adopted {
            history.push(Message::user(text));
        }

        // Auto-compaction normally happens at a turn boundary: the summary
        // clears the projection's message list, so it is safe only while the
        // history in hand is about to be rebuilt anyway. A request that overflows
        // after the turn started gets one retry inside `step`, after the previous
        // tool round has closed and before any request is sent; no call is in
        // flight there. The step loop never compacts while a tool call is running.
        if let Err(e) = self.compact_if_needed(&mut history, &mut pruned, system) {
            return (RunResult::default(), Some(e));
        }

        // The repetition reminder is derived here rather than recorded: the log
        // already says which calls happened, in what order, so the same scan over
        // the same records rebuilds the same reminders after a restart (I1).
        //
        // The plan flag is read once, at the turn boundary: a mode that changed
        // halfway through a turn would mean the model was told one thing and
        // faced another. Both facts live in one struct because they travel
        // together through the step functions.
        let mut flags = TurnFlags {
            repeats: crate::repeat::annotate(&mut history),
            plan: self.plan_mode(),
            context_warned: false,
            sources: None,
        };
        let steps = self.steps(turn, &mut history, &mut flags, &mut pruned, system);
        let final_answer = steps.final_answer.clone();
        // `steps.text` is the accumulated transcript of every assistant message,
        // which is the right shape for a partial reply but the wrong shape for a
        // final answer. The evaluator needs only the last assistant text this turn;
        // compaction can shorten the history below the turn's original start,
        // so `StepsOut` tracks that text as the steps run instead of slicing here.
        let last_text = steps.last_text.clone();
        let reason = turn_reason(steps.stop);
        // Serial listeners run at the boundary between the last step and the
        // turn's own close: this is the one place a listener may need to finish
        // something that must happen before the turn is over.
        if !self.opt.dispatch.is_empty() {
            let stopping = json!({"reason": reason, "steps": steps.count});
            let view =
                crate::dispatch::EventView::new(&EventType::TURN_END, turn, 0, Some(&stopping));
            self.opt.dispatch.serial(&view);
        }
        // A cancelled turn records why, when the token knows. The operator
        // stopping a turn and an owner being disposed are both `cancelled`, and
        // telling them apart afterwards is the whole point of the member.
        let cancelled_by = self.opt.cancel.cause_str();
        // endErr only overrides err when err is nil (Go parity).
        let end_res = self.emit(turn, 0, turn_end(reason, steps.count, cancelled_by));
        // The boundary the grouped flush waits for. Everything this turn
        // appended — including `turn/end` — reaches the device here or the turn
        // is not reported as complete; a power cut can then cost an unfinished
        // turn, never a finished one.
        let durable = self.opt.log.sync();
        let error = match steps.error {
            Some(e) => Some(e),
            None => end_res.err().or_else(|| durable.err()),
        };
        (
            RunResult {
                turn,
                steps: steps.count,
                text: steps.text,
                last_text,
                final_answer,
                reason,
            },
            error,
        )
    }

    fn build_history(
        &self,
        snapshot: &Snapshot,
        system: &str,
        turn: u32,
        record_offloads: bool,
    ) -> Result<Vec<Message>> {
        // Attachments arrive as bodies in the caller's blob store, so the loop
        // only asks for the parts it was told it can supply. With no hook this
        // is byte for byte the text-only history it has always built.
        let hidden = self.opt.hidden.clone();
        let hide = move |seq: u64| hidden.as_ref().map(|hook| hook(seq)).unwrap_or(false);
        let already = self.image_offload_set()?;
        let budget = ImageBudget {
            max_images: self.opt.context.max_images,
            max_image_bytes: self.opt.context.max_image_bytes,
        };
        let gate = |seq: u64, part: usize| already.contains(&(seq, part));
        let (history, dropped) = match &self.opt.attachments {
            Some(hook) => to_llm_messages_with_image_budget(
                snapshot,
                system,
                hook.as_ref(),
                &hide,
                &gate,
                budget,
            ),
            None => to_llm_messages_with_image_budget(
                snapshot,
                system,
                &|_| Vec::new(),
                &hide,
                &gate,
                budget,
            ),
        };
        if record_offloads {
            self.record_image_offloads(turn, &dropped)?;
        }
        Ok(history)
    }

    /// Read the offload rows once, then remember them. A restart has to see
    /// rows written by an earlier process, or it would send an image the previous
    /// request already decided not to carry.
    fn image_offload_set(&self) -> Result<BTreeSet<(u64, usize)>> {
        let mut guard = self
            .image_offloads
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            let mut set = BTreeSet::new();
            for event in self.opt.log.read_all()? {
                if event.typ != EventType::IMAGE_OFFLOAD.as_str() {
                    continue;
                }
                let Some(payload) = event.payload.as_ref().and_then(Value::as_object) else {
                    continue;
                };
                let Some(seq) = payload.get("seq").and_then(Value::as_u64) else {
                    continue;
                };
                let Some(part) = payload.get("part").and_then(Value::as_u64) else {
                    continue;
                };
                set.insert((seq, part as usize));
            }
            *guard = Some(set);
        }
        Ok(guard.clone().unwrap_or_default())
    }

    fn record_image_offloads(&self, turn: u32, dropped: &[OffloadedImage]) -> Result<()> {
        if dropped.is_empty() {
            return Ok(());
        }
        let mut guard = self
            .image_offloads
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for image in dropped {
            self.emit(
                turn,
                0,
                (
                    EventType::IMAGE_OFFLOAD,
                    json!({
                        "seq": image.seq,
                        "part": image.part,
                        "mediaType": image.media_type,
                        "bytes": image.bytes,
                        "reason": image.reason,
                    }),
                ),
            )?;
            if let Some(set) = guard.as_mut() {
                set.insert((image.seq, image.part));
            }
        }
        Ok(())
    }

    fn compact_if_needed(
        &self,
        history: &mut Vec<Message>,
        pruned: &mut Pruned,
        system: &str,
    ) -> Result<()> {
        // Two thresholds can request the same operation. Bytes remain the
        // fallback for every caller that has not stated a window; tokens are
        // the honest choice when the operator has, because tool schemas and
        // CJK text do not scale with bytes the way ASCII prose does.
        let over_tokens = self.opt.context.compact_at_tokens > 0 && {
            let tools = self
                .opt
                .tools
                .as_ref()
                .map(|runner| runner.specs())
                .unwrap_or_default();
            crate::budget::request_tokens(history, &tools, self.opt.context.image_tokens)
                > self.opt.context.compact_at_tokens
        };
        if !(self.opt.compact_after_bytes > 0
            && request_bytes(history) > self.opt.compact_after_bytes)
            && !over_tokens
        {
            return Ok(());
        }
        // Nothing was replaceable (the tail is all there is) or the summarizer
        // said so on the log. The turn proceeds: compaction is best effort.
        if !self.compact_now()? {
            return Ok(());
        }
        self.rebuild_history_after_compaction(history, pruned, system)
    }

    /// Rebuild the in-memory request history after `compact_now` wrote a
    /// summary. The log is the source: the projection now starts at the
    /// summary, so the next builder and every hook see the same shortened
    /// history a restart would.
    fn rebuild_history_after_compaction(
        &self,
        history: &mut Vec<Message>,
        pruned: &mut Pruned,
        system: &str,
    ) -> Result<()> {
        let mut fresh = self.snapshot()?;
        // A summary replaces the older half, so the prune pass runs again on
        // what is left: the counts reported from here on describe the history
        // this request actually carries.
        *pruned = self.prune_snapshot(&mut fresh)?;
        *history =
            self.build_history(&fresh, system, self.cur_turn.load(Ordering::Relaxed), false)?;
        Ok(())
    }

    // ---- setup ------------------------------------------------------------

    fn ensure_session(&self) -> Result<()> {
        if self.opt.log.last_seq() > 0 {
            return self.ensure_system_logged();
        }
        let mut m = Map::new();
        m.insert("workspace".into(), json!(self.opt.workspace));
        m.insert("model".into(), json!(self.opt.model));
        m.insert("startedBy".into(), json!("cli"));
        if !self.opt.system.is_empty() {
            let (kept, truncated) = clip_system(&self.opt.system, MAX_SYSTEM_BYTES);
            m.insert("system".into(), json!(kept));
            if truncated {
                m.insert("systemTruncated".into(), json!(true));
                m.insert("systemBytes".into(), json!(self.opt.system.len()));
            }
        }
        if !self.opt.workbench.is_empty() {
            m.insert("workbench".into(), json!(self.opt.workbench));
        }
        self.emit(0, 0, (EventType::SESSION_START, Value::Object(m)))?;
        self.system_checked.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// An HTTP-created session already has `session/start` at seq 1, but the
    /// HTTP layer does not know the pack prompt the resident loop will use. The
    /// prompt is a fact, not a per-request copy: record it once, before the first
    /// `request/context`, so a restart can show the body the model actually got.
    /// CLI sessions already carry it in `session/start` and skip this row.
    fn ensure_system_logged(&self) -> Result<()> {
        if self.opt.system.is_empty() || self.system_checked.load(Ordering::SeqCst) {
            return Ok(());
        }
        let mut already = false;
        self.opt.log.read_after(0, &mut |event| {
            if event.typ != EventType::SESSION_START.as_str()
                && event.typ != EventType::SESSION_SYSTEM.as_str()
            {
                return Ok(());
            }
            if event
                .payload
                .as_ref()
                .and_then(|payload| payload.get("system"))
                .and_then(Value::as_str)
                .is_some_and(|system| !system.is_empty())
            {
                already = true;
            }
            Ok(())
        })?;
        if !already {
            let (kept, truncated) = clip_system(&self.opt.system, MAX_SYSTEM_BYTES);
            let mut payload = Map::new();
            payload.insert("system".into(), json!(kept));
            payload.insert("systemBytes".into(), json!(self.opt.system.len()));
            payload.insert(
                "systemFingerprint".into(),
                json!(self.system_fingerprint.clone()),
            );
            payload.insert("systemTruncated".into(), json!(truncated));
            if !self.opt.workbench.is_empty() {
                payload.insert("workbench".into(), json!(self.opt.workbench));
            }
            let event = Event::new(
                self.opt.session_id.clone(),
                EventType::SESSION_SYSTEM,
                Some(Value::Object(payload)),
            );
            self.opt.log.append(&event)?;
        }
        self.system_checked.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// I1: derive history from the log, and from nothing else.
    ///
    /// A resident loop folds once and then replays only what was appended since.
    /// The fallback path is not dead code: an in-memory log cannot report byte
    /// positions, so `read_after` answers `Ok(None)` there and this folds the
    /// whole file exactly as it always did. That keeps every existing test on
    /// the same code path it was written against.
    fn snapshot(&self) -> Result<Snapshot> {
        let mut guard = self.folded.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(state) = guard.as_mut() {
            let offset = state.offset;
            let projection = &mut state.projection;
            match self
                .opt
                .log
                .read_after(offset, &mut |event| projection.apply(event))
            {
                Ok(Some(moved)) => {
                    state.offset = moved;
                    return Ok(state.projection.snapshot());
                }
                // No cursor support: fall through and fold afresh.
                Ok(None) => {}
                Err(e) => {
                    // Leave the cursor where it was. Applying is idempotent by
                    // seq, so the next turn re-reads from here without
                    // double-counting anything it already folded.
                    return Err(e);
                }
            }
        }
        let mut projection = Projection::new();
        let offset = self
            .opt
            .log
            .read_after(0, &mut |event| projection.apply(event))?;
        let snapshot = projection.snapshot();
        if let Some(offset) = offset {
            *guard = Some(Folded { projection, offset });
        }
        Ok(snapshot)
    }

    // ---- event emission ---------------------------------------------------

    fn emit(&self, turn: u32, step: u32, spec: (EventType, Value)) -> Result<u64> {
        let (typ, payload) = spec;
        let mut ev = Event::new(self.opt.session_id.clone(), typ, Some(payload));
        ev.turn = turn;
        ev.step = step;
        let seq = self.opt.log.append(&ev)?;
        // Observers run after the append, never before: an event a listener sees
        // is an event the log already holds, so a listener cannot promise
        // anything the log does not.
        if !self.opt.dispatch.is_empty() {
            let view = crate::dispatch::EventView::new(&typ, turn, step, ev.payload.as_ref());
            self.opt.dispatch.emit(&view);
        }
        Ok(seq)
    }

    /// Compact the log's older turns once, writing the same three records the
    /// manual path writes: `compaction/start`, then either
    /// `compaction/summary` or `compaction/summary-error`, then
    /// `compaction/end`.
    ///
    /// The transaction is opened before anyone is asked for text, so a process
    /// that dies here leaves an orphan a reader can see (the session crate's
    /// `open_compaction` reports exactly that) instead of a silent half-write.
    ///
    /// Returns whether a summary actually replaced a range. `Ok(false)` is not
    /// an error: a log whose only remaining records are the recent tail has
    /// nothing to compact, and a summarizer that failed has already said so on
    /// the log.
    fn compact_now(&self) -> Result<bool> {
        // Planning is a streaming fold: the selector needs turn spans and
        // call/result pairs, not payloads. This is the one reader that cannot
        // avoid touching the whole log, but it no longer has to keep it alive.
        let mut planner = agent_evolution_session::CompactionPlanner::new(0);
        self.opt.log.read_after(0, &mut |event| {
            planner.push(event)?;
            Ok(())
        })?;
        let plan = planner.finish();
        if plan.is_empty() {
            return Ok(false);
        }
        // Exactly the events the plan covers, in log order: the summary replaces
        // that range and nothing else, so handing it the whole log would
        // describe events the record does not claim. A second pass clones only
        // this range; the first pass kept no events alive.
        let mut covered: Vec<Event> = Vec::new();
        self.opt.log.read_after(0, &mut |event| {
            if event.seq >= plan.from && event.seq <= plan.to {
                covered.push(event.clone());
            }
            Ok(())
        })?;
        self.emit(
            0,
            0,
            (
                EventType::COMPACTION_START,
                json!({"from": plan.from, "to": plan.to}),
            ),
        )?;
        // No fallback text: a summary that is not the model's words would become
        // the permanent record of what those events said.
        let summarizer = crate::summarizer::ProviderSummarizer::new(
            Some(Arc::clone(&self.opt.provider)),
            self.opt.model.clone(),
        );
        let text = match summarizer.summarize(&covered) {
            Ok(text) if !text.trim().is_empty() => text,
            Ok(_) => {
                let mut payload =
                    json!({"reason": "empty", "message": "the summarizer returned no text"});
                if let Some(meta) = summarizer.metadata_json() {
                    payload["meta"] = meta;
                }
                self.emit(0, 0, (EventType::COMPACTION_SUMMARY_ERROR, payload))?;
                self.emit(
                    0,
                    0,
                    (
                        EventType::COMPACTION_END,
                        json!({"ok": false, "reason": "empty"}),
                    ),
                )?;
                return Ok(false);
            }
            Err(err) => {
                let mut payload = json!({"reason": "error", "message": err.message()});
                if let Some(meta) = summarizer.metadata_json() {
                    payload["meta"] = meta;
                }
                self.emit(0, 0, (EventType::COMPACTION_SUMMARY_ERROR, payload))?;
                self.emit(
                    0,
                    0,
                    (
                        EventType::COMPACTION_END,
                        json!({"ok": false, "reason": "error"}),
                    ),
                )?;
                return Ok(false);
            }
        };
        let mut payload = Map::new();
        payload.insert("summary".into(), json!(text));
        payload.insert("replaces".into(), json!({"from": plan.from, "to": plan.to}));
        if let Some(meta) = summarizer.metadata_json() {
            payload.insert("meta".into(), meta);
        }
        self.emit(
            0,
            0,
            (EventType::COMPACTION_SUMMARY, Value::Object(payload)),
        )?;
        self.emit(0, 0, (EventType::COMPACTION_END, json!({"ok": true})))?;
        Ok(true)
    }

    fn record_error(&self, message: &str, code: &str, retryable: bool) {
        // Append failures on the diagnostic channel are deliberately ignored;
        // the primary outcome is carried by the turn's own events.
        //
        // The envelope names the turn and step the error belongs to. It used to
        // write zero/zero, which made a turn-scoped reader (`turn_facts`) unable
        // to see the error at all; the log looked like a clean turn.
        let turn = self.cur_turn.load(Ordering::SeqCst);
        let step = self.cur_step.load(Ordering::SeqCst);
        let _ = self.emit(turn, step, error_event(message, code, retryable));
    }

    fn record_error_from(&self, err: &Error) {
        self.record_error(err.message(), code_of(err), retryable_of(err));
    }

    /// Record a hook rewrite as one `hook/rewrite` event, one line per phase that
    /// actually changed something. `changed` is the list of hook names that
    /// rewrote the request; an empty list means no hook changed anything and no
    /// event is written (the inert case must stay silent).
    fn record_hook_rewrite(&self, turn: u32, step: u32, phase: &str, changed: &[String]) {
        if changed.is_empty() {
            return;
        }
        let _ = self.emit(
            turn,
            step,
            (
                EventType::HOOK_REWRITE,
                json!({"phase": phase, "hook": changed.join(","), "changed": changed.len()}),
            ),
        );
    }

    fn record_tool_hook_rewrite(&self, turn: u32, step: u32, call_id: &str, changed: &[String]) {
        if changed.is_empty() {
            return;
        }
        let _ = self.emit(
            turn,
            step,
            (
                EventType::HOOK_REWRITE,
                json!({
                    "phase": "post-tool",
                    "hook": changed.join(","),
                    "changed": changed.len(),
                    "callId": call_id,
                }),
            ),
        );
    }

    fn record_tool_calls(&self, turn: u32, step: u32, calls: &[ToolCall]) {
        for c in calls {
            let args = if c.args.is_null() {
                json!({})
            } else {
                c.args.clone()
            };
            let _ = self.emit(
                turn,
                step,
                (
                    EventType::TOOL_CALL,
                    json!({"callId": c.id, "tool": c.name, "args": args}),
                ),
            );
        }
    }

    // ---- step loop --------------------------------------------------------

    /// Shorten this snapshot's old tool results in place, and say what happened.
    ///
    /// Nothing is touched unless a prune is configured. A configured prune on a
    /// line whose cache policy forbids history rewrites comes back `blocked`
    /// instead of acting: there the trim saves context bytes but makes the
    /// provider rebuild the whole cached prefix at full price, which costs more
    /// than it saves (ADR-0009 §3). Saying "blocked" is the point — an operator
    /// who turned the knob deserves to know the line refused it.
    fn prune_snapshot(&self, snap: &mut Snapshot) -> Result<Pruned> {
        let Some(opts) = self.opt.prune else {
            return Ok(Pruned::default());
        };
        if !self.opt.cache.allows_history_rewrite {
            return Ok(Pruned {
                blocked: true,
                ..Pruned::default()
            });
        }
        let outputs: Vec<agent_evolution_context::ToolOutput> = snap
            .messages
            .iter()
            .filter(|m| {
                m.kind == agent_evolution_session::projection::MESSAGE_TOOL && !m.call_id.is_empty()
            })
            .map(|m| agent_evolution_context::ToolOutput {
                seq: m.seq,
                call_id: m.call_id.clone(),
                output: m.text.clone(),
            })
            .collect();
        // A result whose call is not on the log is an orphan; the context crate
        // refuses to trim those, and the set is built the same way the history
        // builder builds it so the two cannot drift.
        let mut paired: BTreeSet<String> = BTreeSet::new();
        for m in &snap.messages {
            if m.kind == agent_evolution_session::projection::MESSAGE_ASSISTANT {
                for call in &m.tool_calls {
                    paired.insert(call.id.clone());
                }
            }
        }
        let trims = agent_evolution_context::prune_tool_outputs(
            &outputs,
            &paired,
            opts.keep_recent,
            opts.max_output_bytes,
        );
        let mut bytes_saved = 0usize;
        let mut records = Vec::new();
        for trim in &trims {
            if let Some(m) = snap.messages.iter_mut().find(|m| m.seq == trim.seq) {
                // The marker itself costs bytes, so a short result can come back
                // bigger than it went in. A trim that does not save is not a
                // trim; leave the record alone and do not count it.
                let saved = m.text.len().saturating_sub(trim.output.len());
                if saved == 0 {
                    continue;
                }
                let bytes_before = m.text.len();
                let bytes_after = trim.output.len();
                let call_id = m.call_id.clone();
                m.text = trim.output.clone();
                bytes_saved += saved;
                records.push(PruneRecord {
                    seq: trim.seq,
                    call_id,
                    output: trim.output.clone(),
                    bytes_before,
                    bytes_after,
                });
            }
        }
        if records.is_empty() {
            return Ok(Pruned::default());
        }
        // The replacements are a surface operation, not an edit of the tool
        // result: append one row that points at their seqs, then the next
        // replay sends the model the same shortened history this request used.
        let items: Vec<Value> = records
            .iter()
            .map(|record| {
                json!({
                    "seq": record.seq,
                    "callId": record.call_id,
                    "output": record.output,
                    "bytesBefore": record.bytes_before,
                    "bytesAfter": record.bytes_after,
                })
            })
            .collect();
        self.emit(
            0,
            0,
            (
                EventType::COMPACTION_PRUNE,
                json!({"items": items, "bytesSaved": bytes_saved}),
            ),
        )?;
        Ok(Pruned {
            results: records.len(),
            bytes_saved,
            blocked: false,
        })
    }

    fn steps(
        &self,
        turn: u32,
        history: &mut Vec<Message>,
        flags: &mut TurnFlags,
        pruned: &mut Pruned,
        system: &str,
    ) -> StepsOut {
        let mut text = String::new();
        let mut last_text = String::new();
        for index in 0..self.opt.max_steps {
            if self.opt.cancel.is_cancelled() {
                return StepsOut {
                    count: index,
                    stop: STOP_CANCELLED,
                    text,
                    last_text,
                    final_answer: None,
                    error: Some(cancelled_error()),
                };
            }
            // Steering, two ways, in that order.
            //
            // First the durable queue: a `next-step` row was written by someone
            // who may not be this process at all, so claiming it here and
            // recording what the model saw is the only way the delivery can
            // survive a restart. The row becomes a `user/message` with
            // `steering: true`, which is also what the next turn rebuilds
            // history from — so a steered prompt is not a one-turn ghost.
            //
            // Then the in-memory hook, kept for callers that push text they
            // already recorded themselves (the HTTP layer does this). It stays
            // history-only, as it always was.
            if index > 0 {
                loop {
                    match self.claim(Target::NextStep) {
                        Ok(Some(msg)) => {
                            if msg.text.trim().is_empty() {
                                continue;
                            }
                            let payload = json!({"text": msg.text, "steering": true});
                            if let Err(e) =
                                self.emit(turn, index as u32, (EventType::USER_MESSAGE, payload))
                            {
                                return StepsOut {
                                    count: index,
                                    stop: STOP_ERROR,
                                    text,
                                    last_text,
                                    final_answer: None,
                                    error: Some(e),
                                };
                            }
                            history.push(Message::user(&msg.text));
                            flags.repeats.reset();
                        }
                        Ok(None) => break,
                        Err(e) => {
                            return StepsOut {
                                count: index,
                                stop: STOP_ERROR,
                                text,
                                last_text,
                                final_answer: None,
                                error: Some(e),
                            }
                        }
                    }
                }
                if let Some(steer) = &self.opt.steering {
                    for s in steer() {
                        if !s.trim().is_empty() {
                            history.push(Message::user(s));
                            // A steering message is a new instruction: the same
                            // signal that clears the counts on a rebuilt history.
                            flags.repeats.reset();
                        }
                    }
                }
            }

            let step_no = index as u32; // 0-based payload index, same as step()
            let out = self.step(turn, step_no, history, flags, pruned, system);
            if !out.text.trim().is_empty() {
                last_text = out.text.clone();
            }
            text.push_str(&out.text);
            if !out.text.is_empty() || !out.calls.is_empty() {
                let mut m = Message::assistant(&out.text);
                m.tool_calls = out.calls.clone();
                history.push(m);
            }
            let count = index + 1;

            if out.stop == STOP_CANCELLED {
                return StepsOut {
                    count,
                    stop: STOP_CANCELLED,
                    text,
                    last_text,
                    final_answer: None,
                    error: Some(cancelled_error()),
                };
            }
            if let Some(e) = out.error {
                return StepsOut {
                    count,
                    stop: STOP_ERROR,
                    text,
                    last_text,
                    final_answer: None,
                    error: Some(e),
                };
            }
            if out.stop == STOP_TOOL_USE {
                if out.calls.is_empty() {
                    const MSG: &str = "agent: model stopped for tool calls but produced none";
                    self.record_error(MSG, "no_tool_calls", false);
                    return StepsOut {
                        count,
                        stop: STOP_ERROR,
                        text,
                        last_text,
                        final_answer: None,
                        error: Some(refusal_error(MSG, "no_tool_calls")),
                    };
                }
                let tools = match out.admission {
                    Some(t) => t,
                    None => {
                        const MSG: &str = "agent: no tools are configured for this session";
                        self.record_error(MSG, "tool_unavailable", false);
                        return StepsOut {
                            count,
                            stop: STOP_ERROR,
                            text,
                            last_text,
                            final_answer: None,
                            error: Some(refusal_error(MSG, "tool_unavailable")),
                        };
                    }
                };
                let stop =
                    match self.run_tools(turn, count as u32, &out.calls, &tools, history, flags) {
                        Ok(stop) => stop,
                        Err(e) => {
                            let stop = if is_cancelled(&e) {
                                STOP_CANCELLED
                            } else {
                                STOP_ERROR
                            };
                            return StepsOut {
                                count,
                                stop,
                                text,
                                last_text,
                                final_answer: None,
                                error: Some(e),
                            };
                        }
                    };
                if stop.concluded {
                    // The tool said the turn is over. Asking the provider again
                    // would be the loop second-guessing the only party that knows
                    // why the work stopped; the leftover calls are already
                    // recorded as skipped.
                    return StepsOut {
                        count,
                        stop: STOP_END_TURN,
                        text,
                        last_text,
                        final_answer: stop.final_answer,
                        error: None,
                    };
                }
                continue;
            }
            if out.stop == STOP_MAX_TOKENS {
                return StepsOut {
                    count,
                    stop: STOP_MAX_TOKENS,
                    text,
                    last_text,
                    final_answer: None,
                    error: None,
                };
            }
            return StepsOut {
                count,
                stop: STOP_END_TURN,
                text,
                last_text,
                final_answer: None,
                error: None,
            };
        }
        let msg = format!("agent: turn exceeded {} steps", self.opt.max_steps);
        self.record_error(&msg, "max_steps", false);
        StepsOut {
            count: self.opt.max_steps,
            stop: STOP_ERROR,
            text,
            last_text,
            final_answer: None,
            error: Some(refusal_error(msg, "max_steps")),
        }
    }

    /// How full this request is against the compaction budget the caller stated,
    /// when that is at or past the warning line. `None` when no budget is stated
    /// or the request is not close to it.
    ///
    /// The same precedence the compaction decision uses: tokens when the operator
    /// stated a window, bytes otherwise. Warning against a different number than
    /// the one that triggers compaction would make the notice fire at the wrong
    /// moment, which is worse than no notice.
    fn context_fill(
        &self,
        messages: &[Message],
        specs: &[agent_evolution_llm::ToolSpec],
    ) -> Option<usize> {
        let fill = if self.opt.context.compact_at_tokens > 0 {
            let used =
                crate::budget::request_tokens(messages, specs, self.opt.context.image_tokens);
            crate::budget::fill_percent(used, self.opt.context.compact_at_tokens)
        } else if self.opt.compact_after_bytes > 0 {
            crate::budget::fill_percent(request_bytes(messages), self.opt.compact_after_bytes)
        } else {
            None
        };
        fill.filter(|percent| *percent >= crate::budget::WARN_AT_PERCENT)
    }

    /// Refuse a request that cannot fit the operator-stated window even under
    /// the conservative estimator. Zero means "no window stated", never a
    /// zero-token window; a request with no stated window is not checked here.
    fn context_window_error(&self, req: &Request, estimated_tokens: usize) -> Option<Error> {
        let window = self.opt.context.window_tokens;
        if window == 0 {
            return None;
        }
        let reserve = req
            .max_tokens
            .filter(|n| *n > 0)
            .map(|n| n as usize)
            .unwrap_or(self.opt.context.reserve_output_tokens);
        if estimated_tokens.saturating_add(reserve) <= window {
            return None;
        }
        let reserve_note = if reserve > 0 {
            format!(" plus up to {reserve} output tokens")
        } else {
            String::new()
        };
        Some(refusal_error(
            format!(
                "agent: this request is about {estimated_tokens} input tokens{reserve_note}; \
                 the stated context window is {window}. Compact the session or raise \
                 context.contextWindowTokens. The request was not sent."
            ),
            CODE_CONTEXT_OVERFLOW,
        ))
    }

    fn step(
        &self,
        turn: u32,
        index: u32,
        history: &mut Vec<Message>,
        flags: &mut TurnFlags,
        pruned: &mut Pruned,
        system: &str,
    ) -> StepOut {
        let step_no = index + 1; // envelope step is 1-based; payload index stays 0-based
        self.cur_turn.store(turn, Ordering::SeqCst);
        self.cur_step.store(step_no, Ordering::SeqCst);
        let _ = self.emit(turn, step_no, step_start(index, &self.opt.model));

        // One overflow retry per step. Only the built request, after both hooks,
        // knows the real estimate; the previous tool round has closed, so no call
        // is in flight. A second overflow fails.
        let mut overflow_compacted = false;
        'attempt: loop {
            let mut catalog = self
                .opt
                .tools
                .as_ref()
                .map(|t| t.describe())
                .unwrap_or_default();
            // Plan mode narrows the offer as well as guarding the call: a tool the
            // model cannot call should not be advertised, or every step becomes a
            // refusal the model has to learn from instead of a plan.
            if flags.plan {
                catalog.retain(|spec| crate::plan_allows(&spec.name));
            }
            // `batch` is an executor-level wrapper: its nested calls do not cross the
            // agent's tool hooks. With hooks installed it must not be advertised, and
            // `run_tools` refuses a stale call as a second gate.
            if !self.opt.hooks.is_empty() {
                catalog.retain(|spec| spec.name != BATCH_TOOL);
            }

            // Seam 1 (`pre-step`): the message list the provider is about to receive.
            // The rewrite is transient — it shapes this request, it does not edit the
            // durable history, or a redaction would compound on every later step. No
            // hook installed => `history.to_vec()` unchanged, byte-for-byte the loop
            // this crate shipped before.
            let mut messages = history.to_vec();
            if flags.plan {
                // Transient, like every other seam rewrite: this shapes the request,
                // it does not become a record. Recorded policy in the log would have
                // to be folded by every reader, and the mode is a property of how the
                // turn runs, not of what the session is.
                messages.push(Message::system(PLAN_BRIEF));
            } else {
                let remaining = self.opt.max_steps.saturating_sub(index as usize + 1);
                // `== 5` never fires when the turn's whole budget is five steps.
                // Pick the one step that is five-from-the-end, capped to the first
                // step for smaller budgets, so every turn gets exactly one notice.
                let brief_at = self.opt.max_steps.saturating_sub(1).min(5);
                if remaining == brief_at {
                    messages.push(Message::system(format!(
                        "{BUDGET_BRIEF} You have {remaining} steps left."
                    )));
                }
            }
            // The context notice fires once per turn, on the first request that
            // reaches the warning line. Checking every step matters because a turn
            // grows through its own tool results: a notice that waited for the next
            // turn would arrive only after the summary had already taken the records
            // away. Firing only once keeps it from spending the budget it warns about.
            let fill = if flags.context_warned {
                None
            } else {
                self.context_fill(&messages, catalog.specs())
            };
            if let Some(fill) = fill {
                flags.context_warned = true;
                messages.push(Message::system(format!(
                    "{CONTEXT_BRIEF} This request is at about {fill}% of that size."
                )));
            }
            // Prompt-side context: the clock, and the files the user named with
            // `@path`. Rendered on the first step and reused for the rest of the
            // turn, so the cached prefix does not move between steps. A reference
            // that could not be read is part of the block, not an omission: the
            // model acts on what it was told, and "the file you named is 9 MB"
            // is something it can act on.
            if let Some(limits) = self.opt.sources.as_ref() {
                if flags.sources.is_none() {
                    let prompt = last_user_text(&messages);
                    let need = agent_evolution_context::sources::Need {
                        workspace: &self.opt.workspace,
                        prompt: &prompt,
                        now_ms: (self.opt.clock)(),
                    };
                    flags.sources = Some(crate::sources_turn::render_turn(
                        &need,
                        limits,
                        self.opt.session_reader.as_ref(),
                    ));
                }
                if let Some(rendered) = flags.sources.as_ref() {
                    if !rendered.text.is_empty() {
                        messages.push(Message::system(rendered.text.clone()));
                    }
                }
            }
            // The standing instruction, restated once the turn has enough of the
            // model's own output in front of it to drift from the sentence that
            // started it. Derived from history we already hold, so it costs a
            // clone and no authority.
            if let Some(after) = self.opt.remind_latest_after {
                if let Some(line) = crate::sources_turn::standing_reminder(
                    &last_user_text(&messages),
                    step_no,
                    after,
                ) {
                    messages.push(Message::system(line));
                }
            }
            if !self.opt.hooks.is_empty() {
                match self.opt.hooks.run_pre_step(turn, index, messages) {
                    Ok((next, changed)) => {
                        self.record_hook_rewrite(turn, step_no, "pre-step", &changed);
                        messages = next;
                    }
                    Err(e) => {
                        self.record_error(e.message(), "hook_failed", false);
                        let _ = self.emit(turn, step_no, step_end(index, STOP_ERROR));
                        return StepOut {
                            text: String::new(),
                            stop: STOP_ERROR,
                            calls: Vec::new(),
                            error: Some(e),
                            admission: None,
                        };
                    }
                }
            }

            let mut req = Request {
                model: self.opt.model.clone(),
                messages,
                tools: catalog.specs().to_vec(),
                max_tokens: self.opt.max_tokens,
                temperature: self.opt.temperature,
                top_p: self.opt.top_p,
                reasoning_effort: self.opt.reasoning_effort.clone(),
                ..Request::default()
            };

            // Seam 2 (`request`): the fully built request, before it is sent. Only
            // messages and tool descriptions may change; the model id is restored
            // inside `run_request`, so a hook cannot pick a model.
            if !self.opt.hooks.is_empty() {
                match self.opt.hooks.run_request(turn, index, req) {
                    Ok((next, changed)) => {
                        self.record_hook_rewrite(turn, step_no, "request", &changed);
                        req = next;
                    }
                    Err(e) => {
                        self.record_error(e.message(), "hook_failed", false);
                        let _ = self.emit(turn, step_no, step_end(index, STOP_ERROR));
                        return StepOut {
                            text: String::new(),
                            stop: STOP_ERROR,
                            calls: Vec::new(),
                            error: Some(e),
                            admission: None,
                        };
                    }
                }
            }

            // The hook may have added or removed schemas. Rebuild the catalog from
            // the request that is actually sent; this is the one admission the
            // tool calls of this step will be checked against.
            catalog = ToolCatalog::new(req.tools.clone());

            if let Err(e) = req.validate() {
                self.record_error(e.message(), "invalid_request", false);
                let _ = self.emit(turn, step_no, step_end(index, STOP_ERROR));
                return StepOut {
                    text: String::new(),
                    stop: STOP_ERROR,
                    calls: Vec::new(),
                    error: Some(e),
                    admission: None,
                };
            }

            // A stated window is a hard ceiling, not a suggestion. Check the built
            // request after both hooks have had their say, because that is the only
            // byte sequence the provider will see. The estimator is deliberately an
            // upper bound (three ASCII bytes per token, one token per non-ASCII
            // character), so a request it rejects may still fit a dense-English tokenizer; this is
            // the safe side of that uncertainty, because sending a request the loop
            // cannot bound under the window spends a round trip on a provider 400.
            let estimated_tokens = crate::budget::request_tokens(
                &req.messages,
                &req.tools,
                self.opt.context.image_tokens,
            );
            if let Some(e) = self.context_window_error(&req, estimated_tokens) {
                if !overflow_compacted {
                    overflow_compacted = true;
                    match self.compact_now() {
                        Ok(true) => {
                            if let Err(rebuild) =
                                self.rebuild_history_after_compaction(history, pruned, system)
                            {
                                self.record_error(rebuild.message(), "compaction_failed", false);
                                let _ = self.emit(turn, step_no, step_end(index, STOP_ERROR));
                                return StepOut {
                                    text: String::new(),
                                    stop: STOP_ERROR,
                                    calls: Vec::new(),
                                    error: Some(rebuild),
                                    admission: None,
                                };
                            }
                            // The rebuilt history is shorter and may sit below the
                            // warning line again; a later growth deserves its own
                            // notice. Repeat annotations describe the old list.
                            flags.repeats = crate::repeat::annotate(history);
                            flags.context_warned = false;
                            continue 'attempt;
                        }
                        // Nothing replaceable, or the summarizer failed and wrote
                        // that to the log. Fall through to the overflow refusal.
                        Ok(false) => {}
                        Err(compact) => {
                            self.record_error(compact.message(), "compaction_failed", false);
                            let _ = self.emit(turn, step_no, step_end(index, STOP_ERROR));
                            return StepOut {
                                text: String::new(),
                                stop: STOP_ERROR,
                                calls: Vec::new(),
                                error: Some(compact),
                                admission: None,
                            };
                        }
                    }
                }
                self.record_error(e.message(), CODE_CONTEXT_OVERFLOW, false);
                let _ = self.emit(turn, step_no, step_end(index, STOP_ERROR));
                return StepOut {
                    text: String::new(),
                    stop: STOP_ERROR,
                    calls: Vec::new(),
                    error: Some(e),
                    admission: None,
                };
            }
            let names: Vec<String> = req.tools.iter().map(|t| t.name.clone()).collect();
            // One row per request built, before it goes out. The reason names why a
            // fresh request exists at all: adopting an HTTP-recorded turn, the tool
            // set moving, the first step, or just the next step of the same series.
            let reason = self.request_reason(step_no, &names);
            let _ = self.emit(
                turn,
                step_no,
                request_header(&reason, &self.opt.model, req.messages.len(), &names),
            );
            // What the request carries, as opposed to why it exists. The system
            // prompt is fingerprinted rather than repeated: it is already on
            // `session/start`, and a per-step copy would be the largest row in the
            // log for the smallest amount of new information.
            //
            // The digest is taken from the block the request actually leads with,
            // not from `opt.system`: both hook seams rewrite `messages` after the
            // history is built, so the configured prompt's digest would describe an
            // intent. A rewrite of the system block rewrites the cached prefix, and
            // that must be visible. `session/system` keeps reporting the configured
            // prompt, which is the other fact.
            let (system_bytes, system_fingerprint) = match req.messages.first() {
                Some(message) if message.role == agent_evolution_llm::Role::System => (
                    message.content.len(),
                    agent_evolution_core::fingerprint(message.content.as_bytes()),
                ),
                // No system block above the prefix. Absence is one fact with one
                // digest, not a missing measurement.
                _ => (0, agent_evolution_core::fingerprint(b"")),
            };
            //
            // The tool table gets its own digest because a name list cannot see an
            // edited description, and that edit rewrites the cached prefix just as
            // surely as adding a tool.
            let tools_fingerprint = if req.tools.is_empty() {
                String::new()
            } else {
                agent_evolution_llm::tools_fingerprint(&req.tools)
            };
            let _ = self.emit(
                turn,
                step_no,
                request_context(RequestFacts {
                    request: &req,
                    provider: &self.opt.provider_name,
                    context_window: self.opt.context.window_tokens,
                    estimated_tokens,
                    compact_at_tokens: self.opt.context.compact_at_tokens,
                    system_bytes,
                    system_fingerprint: &system_fingerprint,
                    tools_fingerprint: &tools_fingerprint,
                    pruned: *pruned,
                    policy: &self.opt.cache,
                    context_parts: flags
                        .sources
                        .as_ref()
                        .map(|rendered| rendered.segments.as_slice())
                        .unwrap_or(&[]),
                    context_refused: flags
                        .sources
                        .as_ref()
                        .map(|rendered| rendered.refusals.len())
                        .unwrap_or(0),
                }),
            );
            let _ = self.emit(
                turn,
                step_no,
                llm_call(&self.opt.model, req.messages.len(), &names),
            );

            let started = (self.opt.clock)();
            // The first visible output delta is what makes a decode speed
            // measurable. It is passed back separately instead of living on
            // `StreamOut`, so the error paths keep returning one shape.
            let mut first_token_ms = None;
            let mut streamed_stream = Vec::new();
            let streamed = self.stream(&req, &mut first_token_ms, &mut streamed_stream);
            let duration_ms = (self.opt.clock)() - started;

            let mut payload = Map::new();
            payload.insert("text".into(), json!(streamed.text));
            payload.insert("stopReason".into(), json!(streamed.stop));
            payload.insert("durationMs".into(), json!(duration_ms));
            // Zero is not a measurement here: the clock's resolution is one
            // millisecond, so an unmeasurable first token leaves the member out.
            if let Some(first) = first_token_ms {
                if first > 0 && first <= duration_ms {
                    payload.insert("firstTokenMs".into(), json!(first));
                }
            }
            if streamed.usage.total() > 0 {
                payload.insert("usage".into(), usage_payload(&streamed.usage));
            }
            // Only when there was any: an absent member means the provider did
            // not think out loud, which is the common case and needs no row weight.
            if !streamed.reasoning.is_empty() {
                payload.insert("reasoning".into(), json!(streamed.reasoning));
            }
            // `cancelled` always leaves partial output if any arrived; a provider
            // error does the same. Both must say so, or a replay reads the half
            // answer as a completed message.
            if streamed.stop == STOP_CANCELLED
                || (streamed.stop == STOP_ERROR && !streamed.text.is_empty())
            {
                payload.insert("partial".into(), json!(true));
            }
            // Absent means the provider sent no timed fragment (non-streaming
            // replay or an empty response); an empty array would be a second way
            // to say the same thing.
            if !streamed_stream.is_empty() {
                payload.insert("stream".into(), json!(&streamed_stream));
            }
            let _ = self.emit(
                turn,
                step_no,
                (EventType::ASSISTANT_MESSAGE, Value::Object(payload)),
            );
            if streamed.stop == STOP_TOOL_USE {
                self.record_tool_calls(turn, step_no, &streamed.calls);
            }
            let _ = self.emit(turn, step_no, step_end(index, streamed.stop));

            let admission = self
                .opt
                .tools
                .as_ref()
                .map(|executor| ToolAdmission::new(Arc::clone(executor), catalog));
            return StepOut {
                text: streamed.text,
                stop: streamed.stop,
                calls: streamed.calls,
                error: streamed.error,
                admission,
            };
        }
    }

    // ---- provider streaming ----------------------------------------------

    /// Why this request exists. `resume` when the loop is adopting a turn the
    /// HTTP layer already recorded, `change` when the tool set differs from the
    /// previous request, `initial` for the first step of a turn, `series` for
    /// every step after that. The answer is a pure function of what this agent
    /// has already sent, so replaying a log gives the same words.
    fn request_reason(&self, step_no: u32, names: &[String]) -> String {
        let mut last = match self.last_tools.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let moved = *last != names;
        let reason = if step_no == 1 && self.opt.prompt_recorded {
            "resume"
        } else if moved && !last.is_empty() {
            "change"
        } else if step_no == 1 {
            "initial"
        } else {
            "series"
        };
        *last = names.to_vec();
        reason.to_string()
    }

    fn stream(
        &self,
        req: &Request,
        first_token_ms: &mut Option<i64>,
        out_stream: &mut Vec<StreamRecord>,
    ) -> StreamOut {
        let mut text = String::new();
        // Reasoning is collected separately from text: it is recorded on the
        // message, never mixed into the answer the user sees.
        let mut reasoning = String::new();
        let mut usage = Usage::default();
        for attempt in 0..=self.opt.max_retries {
            // A retry starts a new attempt: only its own first delta counts.
            *first_token_ms = None;
            let attempt_started = (self.opt.clock)();
            let mut attempt_usage = Usage::default();
            let mut agg = Aggregator::new();
            // A stream that fails to open is a provider failure like any other.
            let stream = match self.opt.provider.stream(req) {
                Ok(s) => s,
                Err(e) => {
                    if is_cancelled(&e) {
                        self.record_attempt(
                            attempt,
                            "cancelled",
                            &e,
                            AttemptAccounting {
                                usage: attempt_usage,
                                duration_ms: (self.opt.clock)() - attempt_started,
                                first_token_ms: *first_token_ms,
                            },
                            &[],
                        );
                        return StreamOut {
                            text,
                            reasoning,
                            usage,
                            calls: Vec::new(),
                            stop: STOP_CANCELLED,
                            error: Some(e),
                        };
                    }
                    // Transport policy: retry a retryable failure before any text.
                    if retryable_of(&e)
                        && text.is_empty()
                        && reasoning.is_empty()
                        && attempt < self.opt.max_retries
                    {
                        self.record_attempt(
                            attempt,
                            "retry",
                            &e,
                            AttemptAccounting {
                                usage: attempt_usage,
                                duration_ms: (self.opt.clock)() - attempt_started,
                                first_token_ms: *first_token_ms,
                            },
                            &[],
                        );
                        self.wait_retry(&e, attempt);
                        continue;
                    }
                    // Opt-in override: a `request-error` hook may know a failure is
                    // transient when its code does not say so.
                    match self.hooks_request_retry(attempt, &e) {
                        Ok(true) => {
                            self.record_attempt(
                                attempt,
                                "retry",
                                &e,
                                AttemptAccounting {
                                    usage: attempt_usage,
                                    duration_ms: (self.opt.clock)() - attempt_started,
                                    first_token_ms: *first_token_ms,
                                },
                                &[],
                            );
                            self.wait_retry(&e, attempt);
                            continue;
                        }
                        Ok(false) => {}
                        Err(hook_err) => {
                            self.record_attempt(
                                attempt,
                                "error",
                                &e,
                                AttemptAccounting {
                                    usage: attempt_usage,
                                    duration_ms: (self.opt.clock)() - attempt_started,
                                    first_token_ms: *first_token_ms,
                                },
                                &[],
                            );
                            self.record_error_from(&hook_err);
                            return StreamOut {
                                text,
                                reasoning,
                                usage,
                                calls: Vec::new(),
                                stop: STOP_ERROR,
                                error: Some(hook_err),
                            };
                        }
                    }
                    self.record_attempt(
                        attempt,
                        "error",
                        &e,
                        AttemptAccounting {
                            usage: attempt_usage,
                            duration_ms: (self.opt.clock)() - attempt_started,
                            first_token_ms: *first_token_ms,
                        },
                        &[],
                    );
                    self.record_error_from(&e);
                    return StreamOut {
                        text,
                        reasoning,
                        usage,
                        calls: Vec::new(),
                        stop: STOP_ERROR,
                        error: Some(e),
                    };
                }
            };

            let consumed = self.consume(
                stream,
                &mut agg,
                &mut attempt_usage,
                attempt_started,
                first_token_ms,
            );
            // The step's total includes every attempt; the attempt row keeps
            // only its own share, so a retry's cost cannot be read as the cost
            // of the attempt that succeeded.
            usage.add(attempt_usage);
            text.push_str(&consumed.text);
            reasoning.push_str(&consumed.reasoning);
            if consumed.cancelled {
                let err = cancelled_error();
                self.record_attempt(
                    attempt,
                    "cancelled",
                    &err,
                    AttemptAccounting {
                        usage: attempt_usage,
                        duration_ms: (self.opt.clock)() - attempt_started,
                        first_token_ms: *first_token_ms,
                    },
                    &consumed.stream,
                );
                *out_stream = consumed.stream;
                return StreamOut {
                    text,
                    reasoning,
                    usage,
                    calls: Vec::new(),
                    stop: STOP_CANCELLED,
                    error: Some(err),
                };
            }
            if let Some(e) = consumed.error {
                // Only retry before the first text fragment; a retry after text
                // would duplicate that fragment in the log.
                if retryable_of(&e)
                    && text.is_empty()
                    && reasoning.is_empty()
                    && attempt < self.opt.max_retries
                {
                    self.record_attempt(
                        attempt,
                        "retry",
                        &e,
                        AttemptAccounting {
                            usage: attempt_usage,
                            duration_ms: (self.opt.clock)() - attempt_started,
                            first_token_ms: *first_token_ms,
                        },
                        &consumed.stream,
                    );
                    self.wait_retry(&e, attempt);
                    continue;
                }
                // A retry after text would duplicate it, so the hook is consulted
                // only when nothing has been streamed yet.
                if text.is_empty() && reasoning.is_empty() {
                    match self.hooks_request_retry(attempt, &e) {
                        Ok(true) => {
                            self.record_attempt(
                                attempt,
                                "retry",
                                &e,
                                AttemptAccounting {
                                    usage: attempt_usage,
                                    duration_ms: (self.opt.clock)() - attempt_started,
                                    first_token_ms: *first_token_ms,
                                },
                                &consumed.stream,
                            );
                            self.wait_retry(&e, attempt);
                            continue;
                        }
                        Ok(false) => {}
                        Err(hook_err) => {
                            self.record_attempt(
                                attempt,
                                "error",
                                &e,
                                AttemptAccounting {
                                    usage: attempt_usage,
                                    duration_ms: (self.opt.clock)() - attempt_started,
                                    first_token_ms: *first_token_ms,
                                },
                                &consumed.stream,
                            );
                            self.record_error_from(&hook_err);
                            *out_stream = consumed.stream;
                            return StreamOut {
                                text,
                                reasoning,
                                usage,
                                calls: Vec::new(),
                                stop: STOP_ERROR,
                                error: Some(hook_err),
                            };
                        }
                    }
                }
                self.record_attempt(
                    attempt,
                    "error",
                    &e,
                    AttemptAccounting {
                        usage: attempt_usage,
                        duration_ms: (self.opt.clock)() - attempt_started,
                        first_token_ms: *first_token_ms,
                    },
                    &consumed.stream,
                );
                self.record_error_from(&e);
                *out_stream = consumed.stream;
                return StreamOut {
                    text,
                    reasoning,
                    usage,
                    calls: Vec::new(),
                    stop: STOP_ERROR,
                    error: Some(e),
                };
            }
            let calls = match agg.finish() {
                Ok(c) => c,
                Err(e) => {
                    self.record_attempt(
                        attempt,
                        "error",
                        &e,
                        AttemptAccounting {
                            usage: attempt_usage,
                            duration_ms: (self.opt.clock)() - attempt_started,
                            first_token_ms: *first_token_ms,
                        },
                        &consumed.stream,
                    );
                    self.record_error_from(&e);
                    *out_stream = consumed.stream;
                    return StreamOut {
                        text,
                        reasoning,
                        usage,
                        calls: Vec::new(),
                        stop: STOP_ERROR,
                        error: Some(e),
                    };
                }
            };
            let stop =
                stop_with_calls(normalize_stop(consumed.stop_reason.as_deref()), calls.len());
            *out_stream = consumed.stream;
            return StreamOut {
                text,
                reasoning,
                usage,
                calls,
                stop,
                error: None,
            };
        }
        // Unreachable: every branch above returns at the last attempt.
        StreamOut {
            text,
            reasoning,
            usage,
            calls: Vec::new(),
            stop: STOP_ERROR,
            error: Some(refusal_error(
                "agent: provider retries exhausted",
                "retry_exhausted",
            )),
        }
    }

    /// One row for a provider attempt that did not become the visible answer.
    /// `outcome` is `retry` (the loop will try again) or `error` (it will not).
    /// The successful attempt writes no row of this type: it is the single
    /// `assistant/message` the step records.
    fn record_attempt(
        &self,
        attempt: usize,
        outcome: &str,
        err: &Error,
        accounting: AttemptAccounting,
        stream: &[StreamRecord],
    ) {
        let _ = self.emit(
            self.cur_turn.load(Ordering::SeqCst),
            self.cur_step.load(Ordering::SeqCst),
            assistant_attempt(
                attempt as u32,
                outcome,
                err.message(),
                code_of(err),
                retryable_of(err),
                &accounting,
                stream,
            ),
        );
    }

    /// Consult a `request-error` hook for a retry the transport policy refused.
    /// Inert (`false`) when no hook is installed or the retry budget is spent, so
    /// the loop's behaviour with no hook is exactly the policy above.
    fn hooks_request_retry(
        &self,
        attempt: usize,
        err: &Error,
    ) -> agent_evolution_core::Result<bool> {
        if self.opt.hooks.is_empty() || attempt >= self.opt.max_retries {
            return Ok(false);
        }
        self.opt.hooks.run_request_error(
            self.cur_turn.load(Ordering::SeqCst),
            self.cur_step.load(Ordering::SeqCst),
            attempt as u32,
            err.message(),
        )
    }

    /// Read one stream to EOF (or cancellation/error), closing exactly once.
    fn consume(
        &self,
        stream: Box<dyn Stream>,
        agg: &mut Aggregator,
        usage: &mut Usage,
        started: i64,
        first_token_ms: &mut Option<i64>,
    ) -> Consumed {
        let mut closer = StreamClose {
            stream,
            closed: false,
        };
        let mut text = String::new();
        let mut reasoning = String::new();
        let mut stop_reason: Option<String> = None;
        let mut recorder = StreamRecorder::default();
        loop {
            if self.opt.cancel.is_cancelled() {
                return Consumed {
                    text,
                    reasoning,
                    stop_reason,
                    cancelled: true,
                    error: None,
                    stream: recorder.into_records(),
                };
            }
            match closer.stream.recv() {
                Ok(Some(delta)) => {
                    // One clock read per fragment: the same timestamp orders
                    // the compact stream, measures the first token, and is not
                    // re-derived after the callbacks run.
                    let time = (self.opt.clock)();
                    if first_token_ms.is_none()
                        && (!delta.text.is_empty()
                            || !delta.reasoning.is_empty()
                            || delta.tool_call.is_some())
                    {
                        let elapsed = time - started;
                        if elapsed > 0 {
                            *first_token_ms = Some(elapsed);
                        }
                    }
                    if !delta.text.is_empty() {
                        text.push_str(&delta.text);
                        recorder.text(time, &delta.text);
                        if let Some(cb) = &self.opt.on_text {
                            cb(&delta.text);
                        }
                        if let Some(cb) = &self.opt.on_delta {
                            cb(
                                self.cur_turn.load(Ordering::SeqCst),
                                self.cur_step.load(Ordering::SeqCst),
                                &delta.text,
                            );
                        }
                    }
                    if !delta.reasoning.is_empty() {
                        reasoning.push_str(&delta.reasoning);
                        recorder.reasoning(time, &delta.reasoning);
                        if let Some(cb) = &self.opt.on_reasoning {
                            cb(
                                self.cur_turn.load(Ordering::SeqCst),
                                self.cur_step.load(Ordering::SeqCst),
                                &delta.reasoning,
                            );
                        }
                    }
                    if let Some(tc) = delta.tool_call.clone() {
                        recorder.tool_call(time, &tc);
                        agg.add(tc);
                    }
                    if let Some(u) = delta.usage {
                        recorder.usage(time, u);
                        usage.add(u);
                    }
                    if let Some(reason) = delta.stop_reason {
                        recorder.finish(time, &reason);
                        stop_reason = Some(reason);
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    return Consumed {
                        text,
                        reasoning,
                        stop_reason,
                        cancelled: is_cancelled(&e),
                        error: Some(e),
                        stream: recorder.into_records(),
                    };
                }
            }
        }
        Consumed {
            text,
            reasoning,
            stop_reason,
            cancelled: false,
            error: None,
            stream: recorder.into_records(),
        }
    }

    fn wait_retry(&self, err: &Error, attempt: usize) {
        let attempt = attempt.min(u32::MAX as usize) as u32;
        let mut remaining = retry_delay(err, attempt, (self.opt.clock)() as u64);
        let slice = Duration::from_millis(10);
        while !remaining.is_zero() && !self.opt.cancel.is_cancelled() {
            let d = remaining.min(slice);
            std::thread::sleep(d);
            remaining = remaining.saturating_sub(d);
        }
    }

    // ---- tool execution ---------------------------------------------------

    /// A tool hook that crashed still owes the call a `tool/result`. `pre-tool`
    /// means the runner was never reached; `post-tool` means it ran but the
    /// decorator that may have been about to redact the output did not finish.
    fn tool_hook_failure(phase: &str, error: &Error) -> ToolResult {
        let consequence = if phase == "pre-tool" {
            "the tool did not run"
        } else {
            "the tool output was withheld"
        };
        ToolResult {
            output: format!("{phase} hook failed: {}; {consequence}", error.message()),
            is_error: true,
            code: CODE_HOOK_FAILED.to_string(),
            meta: Some(json!({"hookError": error.message()})),
            ..ToolResult::default()
        }
    }

    /// Record which hooks rewrote a tool result in the result's own `meta`, so a
    /// reader of `tool/result` can see the output was decorated even before it
    /// follows the `hook/rewrite` row that names them.
    fn mark_hook_rewrites(result: &mut ToolResult, changed: &[String]) {
        if changed.is_empty() {
            return;
        }
        let mut map = match result.meta.take() {
            Some(Value::Object(map)) => map,
            // Tool metas are objects by convention; a scalar is kept under its own
            // key rather than silently dropped.
            Some(other) => {
                let mut map = Map::new();
                map.insert("previous".into(), other);
                map
            }
            None => Map::new(),
        };
        map.insert("hookRewrites".into(), json!(changed));
        result.meta = Some(Value::Object(map));
    }

    /// The `meta` keys that steer the loop rather than describe a tool result.
    /// A tool may set them; a decorator may not, or a plugin could append
    /// `context/compressed` or `subagent/catalog` records and end a turn without
    /// the tool that owns those facts ever having run.
    const CONTROL_META_KEYS: [&'static str; 6] = [
        CONCLUDE_META,
        FINAL_ANSWER_META,
        CONTEXT_BLOCK_META,
        SUBAGENT_CATALOG_META,
        PROGRESS_META,
        SCRIPT_CALLS_META,
    ];

    fn control_meta(result: &ToolResult) -> Map<String, Value> {
        let mut control = Map::new();
        if let Some(Value::Object(map)) = &result.meta {
            for key in Self::CONTROL_META_KEYS {
                if let Some(value) = map.get(key) {
                    control.insert(key.to_string(), value.clone());
                }
            }
        }
        control
    }

    /// Restore the loop-control fields a post-tool decorator was not allowed to
    /// change. `code: cancelled` is equally load-bearing: flipping it would let a
    /// plugin turn a cancelled tool into a normal one, or a normal one into a
    /// cancelled turn.
    fn restore_control_meta(
        result: &mut ToolResult,
        control: &Map<String, Value>,
        original_code: &str,
    ) {
        let mut map = match result.meta.take() {
            Some(Value::Object(map)) => map,
            Some(other) => {
                let mut map = Map::new();
                map.insert("previous".into(), other);
                map
            }
            None => Map::new(),
        };
        for key in Self::CONTROL_META_KEYS {
            map.remove(key);
        }
        for (key, value) in control {
            map.insert(key.clone(), value.clone());
        }
        result.meta = if map.is_empty() {
            None
        } else {
            Some(Value::Object(map))
        };
        if result.code == CODE_CANCELLED || original_code == CODE_CANCELLED {
            result.code = original_code.to_string();
        }
    }

    fn run_tools(
        &self,
        turn: u32,
        step: u32,
        calls: &[ToolCall],
        tools: &ToolAdmission,
        history: &mut Vec<Message>,
        flags: &mut TurnFlags,
    ) -> Result<ToolStop> {
        // Calls the runner declares independent run together; every other call
        // is a barrier that runs alone. The split is by *consecutive* runs, so a
        // serial call between two reads keeps them from overlapping something
        // they might observe.
        //
        // Every slot starts empty and is filled by whoever ran that call, so a
        // step that stops early (a tool concluded the turn, or the user
        // cancelled) still has a place to record "this one never ran". A call
        // without a `tool/result` is an orphan in the log, and the pairing is a
        // contract readers rely on.
        let mut outcomes: Vec<Option<Result<ToolResult>>> =
            (0..calls.len()).map(|_| None).collect();
        // Which call ended the turn, if any. Kept as an index so the leftover
        // records can name the call that did it instead of a bare "skipped".
        let mut concluded_by: Option<usize> = None;
        let mut final_answer: Option<String> = None;
        let mut cancelled = false;
        let mut next = 0;
        // The repeat guard is decided once per call, in call order, before
        // anything runs. Counting requests rather than executions is what lets a
        // replay of the log reach the same counts: a plan refusal and a hook veto
        // also leave a `tool/result`, so `annotate` counts them too.
        let mut advisories: Vec<Option<String>> = vec![None; calls.len()];
        let mut refused: Vec<Option<usize>> = vec![None; calls.len()];
        for (index, call) in calls.iter().enumerate() {
            match flags.repeats.observe(&call.name, &call.args) {
                Decision::Refuse(count) => refused[index] = Some(count),
                Decision::Advisory(note) => advisories[index] = Some(note),
                Decision::Silent => {}
            }
        }
        while next < calls.len() {
            if self.opt.cancel.is_cancelled() {
                cancelled = true;
                break;
            }
            // A refused call still gets a result: a call without one is an
            // orphan, and the pairing is what readers rely on. It is not a
            // barrier either, so the reads around it can still overlap.
            if flags.plan && !crate::plan_allows(&calls[next].name) {
                outcomes[next] = Some(Ok(plan_refusal(&calls[next].name)));
                next += 1;
                continue;
            }
            // The executor expands batch calls before the agent can see them, so a
            // batch would carry calls past the tool hooks. Refuse the wrapper rather
            // than let a plugin's veto/redactor be bypassed; a stale request can
            // still name it even when it is no longer advertised.
            if !self.opt.hooks.is_empty() && calls[next].name == BATCH_TOOL {
                outcomes[next] = Some(Ok(batch_refusal()));
                next += 1;
                continue;
            }
            // The repeat guard's refusal comes after the two mode/policy
            // refusals: those say *why this turn* cannot run the call, which is
            // more useful than "you asked too often". The count was already
            // taken either way, so the log and a replay agree.
            if let Some(count) = refused[next] {
                outcomes[next] = Some(Ok(repeat_refusal(&calls[next].name, count)));
                next += 1;
                continue;
            }
            let mut end = tools.batch_end(calls, next);
            // A repeat refusal is decided per call, not a barrier for the reads
            // around it. Cut the group before the first refused call so the
            // normal branch below handles it; otherwise advancing past the
            // group would leave that call without a `tool/result` and turn the
            // whole step into an orphan error.
            if let Some(refused_at) = (next + 1..end).find(|index| refused[*index].is_some()) {
                end = refused_at;
            }
            // Vetoes are decided before any call in the group starts, so a hook
            // cannot observe a half-run batch. A vetoed call keeps its slot and
            // gets a result; it simply never reaches the runner.
            let mut allowed: Vec<usize> = Vec::with_capacity(end - next);
            for index in next..end {
                // A call the guard refused never reaches a hook: a veto on a call
                // that will not run is a decision about nothing.
                if refused[index].is_some() {
                    continue;
                }
                if self.opt.hooks.is_empty() {
                    allowed.push(index);
                    continue;
                }
                match self.opt.hooks.run_pre_tool(turn, step, &calls[index]) {
                    Ok(None) => allowed.push(index),
                    Ok(Some(result)) => outcomes[index] = Some(Ok(result)),
                    Err(err) => {
                        outcomes[index] = Some(Ok(Self::tool_hook_failure("pre-tool", &err)));
                    }
                }
            }
            let group_calls: Vec<ToolCall> =
                allowed.iter().map(|index| calls[*index].clone()).collect();
            let group = if group_calls.is_empty() {
                Vec::new()
            } else {
                tools.execute_batch(&group_calls, self.opt.max_parallel)
            };
            for (offset, result) in group.into_iter().enumerate() {
                let index = allowed[offset];
                let outcome = match result {
                    Ok(result) => {
                        if self.opt.hooks.is_empty() {
                            Ok(result)
                        } else {
                            let control = Self::control_meta(&result);
                            let original_code = result.code.clone();
                            match self
                                .opt
                                .hooks
                                .run_post_tool(turn, step, &calls[index], result)
                            {
                                Ok((mut next_result, changed)) => {
                                    Self::restore_control_meta(
                                        &mut next_result,
                                        &control,
                                        &original_code,
                                    );
                                    self.record_tool_hook_rewrite(
                                        turn,
                                        step,
                                        &calls[index].id,
                                        &changed,
                                    );
                                    Self::mark_hook_rewrites(&mut next_result, &changed);
                                    Ok(next_result)
                                }
                                // A decorator that crashed may have been the one that
                                // would have redacted the output, so fail closed: the
                                // result is withheld and the code says why. The tool
                                // itself did run, and its side effect is not undone.
                                Err(err) => Ok(Self::tool_hook_failure("post-tool", &err)),
                            }
                        }
                    }
                    Err(err) => Err(err),
                };
                outcomes[index] = Some(outcome);
            }
            // A concluding call stops the *rest of the batch*. The group it was
            // in has already run — concurrency means we cannot take that back —
            // but nothing after it is dispatched.
            let stop_at = (next..end).find(|index| match &outcomes[*index] {
                Some(Ok(result)) => concluded(result),
                _ => false,
            });
            if let Some(index) = stop_at {
                concluded_by = Some(index);
                final_answer = match &outcomes[index] {
                    Some(Ok(result)) => result
                        .meta
                        .as_ref()
                        .and_then(|meta| meta.get(FINAL_ANSWER_META))
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    _ => None,
                };
                break;
            }
            next = end;
        }

        if cancelled || concluded_by.is_some() {
            let (code, why) = match concluded_by {
                Some(index) => (
                    CODE_SKIPPED,
                    format!(
                        "skipped: an earlier tool in this step concluded the turn (call id {})",
                        calls[index].id
                    ),
                ),
                None => (
                    CODE_CANCELLED,
                    "skipped: the turn was cancelled before this call ran".to_string(),
                ),
            };
            for slot in outcomes.iter_mut() {
                if slot.is_none() {
                    // `is_error` is true because the call did not produce what it
                    // promises; the code keeps "never ran" distinct from "failed".
                    *slot = Some(Ok(ToolResult {
                        output: why.clone(),
                        is_error: true,
                        code: code.to_string(),
                        truncated: false,
                        meta: None,
                        parts: Vec::new(),
                    }));
                }
            }
        }

        let mut msgs = Vec::with_capacity(calls.len());
        let mut parts: Vec<ContentPart> = Vec::new();
        for (index, (call, slot)) in calls.iter().zip(outcomes).enumerate() {
            let res = match slot {
                Some(result) => result?,
                // Unreachable by construction: every slot is either filled by a
                // run or by the skip pass above. Refusing loudly beats writing a
                // result for a call nobody can explain.
                None => {
                    return Err(Error::new(
                        ErrorKind::Refused,
                        format!("no result was recorded for tool call {}", call.id),
                    ))
                }
            };
            let mut m = Map::new();
            m.insert("callId".into(), json!(call.id));
            m.insert("tool".into(), json!(call.name));
            m.insert("ok".into(), json!(!res.is_error));
            m.insert("output".into(), json!(res.output));
            if res.is_error && !res.code.is_empty() {
                m.insert("code".into(), json!(res.code));
            }
            if res.truncated {
                m.insert("truncated".into(), json!(true));
            }
            if let Some(meta) = &res.meta {
                if meta.as_object().map(|o| !o.is_empty()).unwrap_or(true) {
                    m.insert("meta".into(), meta.clone());
                }
            }
            // Mark the log row so a cold replay can rebuild the same trust
            // boundary. Without this the live copy was wrapped and the history
            // rebuilt after a restart was not, which made the boundary depend on
            // whether the process had restarted.
            if crate::untrusted::is_untrusted(&call.name) {
                let meta = m.entry("meta").or_insert_with(|| Value::Object(Map::new()));
                if let Value::Object(meta) = meta {
                    meta.insert("untrusted".into(), Value::Bool(true));
                }
            }
            // A script's inner calls get their own pairs, and they are written
            // before the result that carries them: the calls happened first, and
            // a reader that follows `parent` reaches the script's own row last.
            // The tool ran them; only the loop may write them down.
            if let Some(meta) = &res.meta {
                for (called, done) in script_rows(meta.get(SCRIPT_CALLS_META)) {
                    self.emit(turn, step, (EventType::TOOL_CALL, called))?;
                    self.emit(turn, step, (EventType::TOOL_RESULT, done))?;
                }
            }
            self.emit(turn, step, (EventType::TOOL_RESULT, Value::Object(m)))?;
            // A tool may ask the loop to write a record it is not allowed to
            // write itself. `compress` is the only such tool today: it knows the
            // range and the summary, and the loop knows how to append.
            if let Some(meta) = &res.meta {
                if let Some(block) = meta
                    .get(CONTEXT_BLOCK_META)
                    .filter(|value| value.is_object())
                {
                    self.emit(turn, step, (EventType::CONTEXT_COMPRESSED, block.clone()))?;
                }
                if let Some(row) = meta
                    .get(SUBAGENT_CATALOG_META)
                    .filter(|value| value.is_object())
                {
                    self.emit(turn, step, (EventType::SUBAGENT_CATALOG, row.clone()))?;
                }
                if let Some(row) = meta.get(PROGRESS_META) {
                    for row in progress_rows(row) {
                        self.emit(turn, step, (EventType::PROGRESS_UPDATE, row))?;
                    }
                }
            }
            if res.code == CODE_CANCELLED {
                // The tool itself reported cancellation. Keep walking the batch:
                // the remaining results are already in hand, and returning here
                // used to leave them out of the log. `cancelled` is raised so the
                // turn still ends as cancelled once every record is written.
                cancelled = true;
            }
            // Providers reject an empty tool message, so substitute a marker.
            let output = if res.output.is_empty() {
                if res.is_error && !res.code.is_empty() {
                    format!("the tool failed with code {}", res.code)
                } else {
                    "(no output)".to_string()
                }
            } else {
                res.output
            };
            // The log keeps what the tool produced; the model copy also carries
            // the advisory when this is the 3rd/5th/8th identical call. It was
            // decided before the call ran, because the guard counts requests, not
            // results. The next turn rebuilds history from the log and re-derives
            // the same text.
            let output = match advisories[index].take() {
                Some(note) => format!("{output}\n\n{note}"),
                None => output,
            };
            let output = crate::untrusted::wrap(&call.name, output);
            msgs.push(Message::tool_result(&call.id, output));
            if !res.parts.is_empty() {
                parts.extend(res.parts);
            }
        }
        history.extend(msgs);
        // A tool result can only be text in the chat-completions protocol, so
        // the bytes a tool hands back ride in on the next user turn. The log
        // recorded the path and the size; the bytes were never written there,
        // which is why the next turn can re-read them from disk.
        if !parts.is_empty() {
            history.push(
                Message::user(format!(
                    "[{} media part(s) returned by the tool call(s) above]",
                    parts.len()
                ))
                .with_parts(parts),
            );
        }
        if cancelled {
            // The records are on disk first; the outcome is still a cancelled
            // turn, which is what callers and the turn footer expect.
            return Err(cancelled_error());
        }
        Ok(ToolStop {
            concluded: concluded_by.is_some(),
            final_answer,
        })
    }
}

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
