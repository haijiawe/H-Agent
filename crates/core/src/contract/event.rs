//! The event envelope — the only thing this project considers true.
//!
//! Every fact about a session is a line in that session's log, appended in
//! order, never rewritten. The envelope is the shape those lines share. Two
//! rules govern it and both are enforced by the tests in this file:
//!
//! 1. **Validation is a boundary act.** It checks the envelope, not the
//!    payload. A reader built today must be able to read a log written by a
//!    future build that added payload members, because the alternative is
//!    every upgrade invalidating every history.
//! 2. **An unknown type is data; an unknown version is an error.** Skipping a
//!    `future/thing` record loses nothing a reader understood in the first
//!    place. Guessing at `v: 2` would lose the meaning of every record at once.

use crate::error::{Error, ErrorKind, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The one format this build writes and the newest it reads.
pub const FORMAT_VERSION: u8 = 1;

/// How a client should treat one event type.
///
/// The log is still the only truth; the class says what a client may do with a
/// row without changing its own state. A class is not a storage policy: all
/// three kinds are appended to the same file.
///
/// * [`Durable`](EventClass::Durable) — a fact a reader folds to reconstruct
///   the session. Dropping it changes what the client believes happened.
/// * [`Live`](EventClass::Live) — process telemetry. A reader may ignore it
///   without changing the transcript; it exists for observers and diagnostics.
/// * [`Capability`](EventClass::Capability) — a row produced by an installed
///   capability (a hook today). A host that did not install that capability can
///   ignore it without claiming the session did less.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EventClass {
    Durable,
    Live,
    Capability,
}

impl EventClass {
    pub const ALL: &'static [EventClass] = &[
        EventClass::Durable,
        EventClass::Live,
        EventClass::Capability,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            EventClass::Durable => "durable",
            EventClass::Live => "live",
            EventClass::Capability => "capability",
        }
    }
}

/// An event type as a string constant.
///
/// A newtype rather than a bare `&str` so that the set of types a writer may
/// emit is one edit, and so a test can enumerate it. The values are the wire
/// format: renaming a constant must never rename a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EventType(pub &'static str);

impl EventType {
    pub const SESSION_START: EventType = EventType("session/start");
    /// The system prompt a resident loop actually uses, written once when the
    /// HTTP layer already created `session/start` without the body. See
    /// §4.0.17: the prompt is a fact about the session, and a size plus a
    /// fingerprint is not enough for a reader to show it.
    pub const SESSION_SYSTEM: EventType = EventType("session/system");
    pub const SESSION_END: EventType = EventType("session/end");
    /// The session was archived: whoever owns it has decided no more turns should
    /// start in it, and no child of it should start either.
    ///
    /// One record, written at most once, carrying no payload beyond an optional
    /// `reason`. Archiving is a fact about a session, not a flag on a process: a
    /// later process reads the log and reaches the same conclusion.
    pub const SESSION_ARCHIVED: EventType = EventType("session/archived");
    /// The operator renamed the session.
    ///
    /// Renaming is not an edit of an old record: it is a new fact, so it gets its
    /// own line. The folded title is the text of the **last** `session/renamed`
    /// in the log; when there is none, the title stays what it always was — the
    /// first non-empty `user/message`, folded the same way. A rename therefore
    /// never erases the message that named the session in the first place.
    ///
    /// The payload carries `title` and nothing else. The clipping rule (collapse
    /// whitespace, trim, 60 Unicode characters, one `…`) belongs to the readers
    /// so that a rename and a folded first message cannot disagree about what a
    /// title looks like.
    pub const SESSION_RENAMED: EventType = EventType("session/renamed");
    pub const TURN_START: EventType = EventType("turn/start");
    pub const TURN_END: EventType = EventType("turn/end");
    pub const USER_MESSAGE: EventType = EventType("user/message");
    pub const ASSISTANT_MESSAGE: EventType = EventType("assistant/message");
    pub const TOOL_CALL: EventType = EventType("tool/call");
    pub const TOOL_RESULT: EventType = EventType("tool/result");
    pub const APPROVAL_REQUEST: EventType = EventType("approval/request");
    pub const APPROVAL_DECISION: EventType = EventType("approval/decision");
    pub const COMPACTION_SUMMARY: EventType = EventType("compaction/summary");
    pub const ERROR: EventType = EventType("error");
    pub const STEP_START: EventType = EventType("step/start");
    pub const STEP_END: EventType = EventType("step/end");
    pub const LLM_CALL: EventType = EventType("llm/call");
    pub const GOAL_CREATED: EventType = EventType("goal/created");
    pub const GOAL_CONTINUED: EventType = EventType("goal/continued");
    pub const GOAL_ENDED: EventType = EventType("goal/ended");
    pub const CONTEXT_COMPRESSED: EventType = EventType("context/compressed");
    /// One line per rewrite a hook actually applied: a request phase
    /// (`pre-step`/`request`) or a tool result (`post-tool`). See
    /// docs/decisions/11-adr-agent-hooks.md: the loop may be extended, so the rewrite must
    /// be on the record — a log with no `hook/rewrite` proves none happened.
    pub const HOOK_REWRITE: EventType = EventType("hook/rewrite");
    /// One row per direct child a parent session created: the stable identity a
    /// name, a resumable child, and `h-agent subagent list` all hang off. Written
    /// on the parent log, by the loop, from `Result.meta["subagentCatalog"]`.
    pub const SUBAGENT_CATALOG: EventType = EventType("subagent/catalog");
    /// The child's own record of what it was started as (provider/model/label and
    /// the composer's knobs). Written once on the child log, log-only, never in
    /// model history, and deliberately free of depth and output schema.
    pub const SUBAGENT_DESCRIPTOR: EventType = EventType("subagent/descriptor");
    /// Opens a compaction transaction, before the summarizer runs. Pairs with
    /// `compaction/end`: a `start` with no `end` is a compaction that died in
    /// flight, which a reader can report instead of trusting a half-written range.
    pub const COMPACTION_START: EventType = EventType("compaction/start");
    /// Closes a compaction transaction. `payload.ok` says whether a summary
    /// actually landed, so a failed round is on the record and not silent.
    pub const COMPACTION_END: EventType = EventType("compaction/end");
    /// A summary that could not be produced (provider error, or empty output).
    /// The history stays visible: a failure to summarize must never hide events.
    pub const COMPACTION_SUMMARY_ERROR: EventType = EventType("compaction/summary-error");
    /// The exact tool-result replacements a prune pass applied, written after a
    /// request is prepared and before the model sees the shortened history.
    ///
    /// The original `tool/result` rows stay untouched; this row is the surface
    /// operation that points at their seqs and carries the replacement text.
    /// Without it a replay would send the model the untrimmed results the
    /// process actually trimmed, and the log would no longer be the whole
    /// truth of what the model saw.
    pub const COMPACTION_PRUNE: EventType = EventType("compaction/prune");
    /// One row per request the loop built, before it is sent: `reason` says why a
    /// fresh request was made (`initial`, `series`, `change`, `resume`) and the
    /// model it was built for. Log-only; it names what was asked for without
    /// copying the message bodies (those are already on earlier rows).
    pub const REQUEST_HEADER: EventType = EventType("request/header");
    /// One row per request the loop built, saying what it actually asked for:
    /// the endpoint that would answer, the model, the sampling parameters in
    /// force, how many messages and tools went out, and a fingerprint of the
    /// system prompt. Log-only and additive — it names the inputs rather than
    /// copying them, so a reader can tell two requests apart without paying for
    /// the prompt twice.
    pub const REQUEST_CONTEXT: EventType = EventType("request/context");
    /// One row per provider attempt that did **not** become the visible answer:
    /// a failed or cancelled attempt, with its reason and whether it was
    /// retryable. Never in model history; the successful attempt still lands as
    /// exactly one `assistant/message`. This is the attempt-level record whose
    /// absence made a retried turn look like a single call.
    pub const ASSISTANT_ATTEMPT: EventType = EventType("assistant/attempt");
    /// One row per change to the durable input queues (`next-turn`/`next-step`).
    /// The payload is a splice — `{target,start,removed,inserted}` — so
    /// appending, claiming the head and clearing all use one shape. The queue is
    /// a fold of these rows, which is what lets a second process see pending
    /// work and a crash lose nothing already accepted.
    pub const H_AGENT_INBOX: EventType = EventType("agent/inbox");
    /// One row per phase change of a resident loop (`idle`, `running`,
    /// `maintenance`). Log-only: it describes the agent's own liveness, not
    /// anything the model said, so it never enters model history.
    pub const H_AGENT_STATUS: EventType = EventType("agent/status");
    /// One row per file written through the editor, by the person, not the model.
    ///
    /// It is deliberately not a `tool/call`: the tool channel records what the
    /// loop asked a tool to do, and its `result` answers the model. A human
    /// saving a buffer has no model in the loop, and dressing it as a tool call
    /// would make the transcript claim the agent wrote a file it never touched.
    ///
    /// The row exists because of law 1: after a restart the file on disk is the
    /// only surviving evidence, and "the agent read `main.rs` and it said X, but
    /// the disk says Y" is a discrepancy a reader should be able to explain
    /// without guessing at which process wrote last. Payload:
    /// `{path, bytes, sha256}` — the digest is of the bytes written, so a later
    /// reader can tell whether the file still matches what was saved.
    ///
    /// The projection ignores it and model history never sees it; it is a fact
    /// about the workspace, not about the conversation.
    pub const FILE_WRITE: EventType = EventType("file/write");

    /// One row per file whose committed bytes a person put back through the
    /// editor, discarding the working-tree change.
    ///
    /// It is a separate type from `file/write` for the reason `file/write` is a
    /// separate type from `tool/call`: the two rows describe different actions
    /// even though both move bytes. `file/write` says a person wrote this buffer;
    /// `file/revert` says a person threw away an edit and asked for the version
    /// git has. A log that could not tell them apart would make "who changed
    /// this file last, and did they mean to" unanswerable — which is the whole
    /// reason either row exists.
    ///
    /// A revert only succeeds for a path that has a committed version; the route
    /// refuses untracked files and repositories that are not there, and a refused
    /// revert appends nothing. Payload: `{path, bytes, sha256}` of the bytes now on
    /// disk, so a reader can still match the file against the row after the fact.
    ///
    /// The projection ignores it and model history never sees it.
    pub const FILE_REVERT: EventType = EventType("file/revert");

    /// One row per command a person typed into the IDE terminal, written before
    /// it runs.
    ///
    /// It is not a `tool/call` for the reason `file/write` is not one: no model
    /// is in the loop. The tool channel records what the loop asked a tool to do
    /// and answers the model; a person running `cargo test` asked for nothing and
    /// the model never hears about it, so dressing it as a tool call would put a
    /// command in the transcript that the agent never issued.
    ///
    /// The row exists because of law 1 with a sharper edge than `file/write`:
    /// a shell command can touch anything the process can, and the log is the
    /// only place that says it happened. A terminal whose commands are not rows
    /// here is a hole in the only truth this project has. Payload:
    /// `{command, cwd, decision, reason?}` — `decision` is `allow` or `deny`,
    /// `reason` explains a deny. A denied command writes this row and no
    /// `terminal/end`: it never started.
    pub const TERMINAL_RUN: EventType = EventType("terminal/run");

    /// One row per command from `terminal/run` that actually finished, including
    /// ones that were cancelled or timed out.
    ///
    /// Payload: `{exitCode, durationMs, bytes, truncated, cancelled, tail?}`.
    /// `exitCode` is absent when no exit happened (killed, or a spawn failure);
    /// `tail` is the last few KiB of the combined output, so a reader can answer
    /// "and what did it say" after a restart without trusting a cache. The full
    /// output is the terminal panel's, not the log's — a row per byte would make
    /// a build turn the log into the build.
    pub const TERMINAL_END: EventType = EventType("terminal/end");

    /// One row per change of the workbench a session is running.
    ///
    /// A workbench is a capability pack: a system prompt, the tools it may use,
    /// and the dock page it opens. Which one is in force is a fact about the
    /// session, so it is a row here rather than a flag on a process — after a
    /// restart the log is the only thing that can say which tools the next turn
    /// may reach for, and a reader that guessed would guess differently from the
    /// process that wrote it.
    ///
    /// It is not a second `session/start`: the session did not start again, and
    /// a reader folding heads would otherwise see two workspaces for one log.
    /// Payload: `{workbench, from?}` — `workbench` is the slug now in force,
    /// `from` the one before it. The last row wins; a log with no row and no
    /// `session/start.workbench` reads as empty, which means "not recorded", not
    /// "general": the default belongs to the process, not to the reader.
    ///
    /// Log-only, like `file/write`: it never enters model history. What the model
    /// receives is the pack's prompt in the next request's system prompt, whose
    /// fingerprint `request/context` already carries.
    pub const WORKBENCH_SWITCH: EventType = EventType("workbench/switch");

    /// One row per change of the approval mode in force.
    ///
    /// The mode is a decision about the session, not a message: the loop's
    /// approver is rebuilt from it, and the next turn runs under the new
    /// decision. Payload: `{approve, from?}` — `approve` is the mode now in
    /// force (`never` | `web` | `always` in this build), `from` the one before
    /// it. The last row wins; `session/start.approve` is the first one.
    ///
    /// A writer may only name a mode the process exposed at startup (the same
    /// list `POST /create` accepts), so a log can never widen a session past the
    /// launch cap — the restart signature stays the widest promise ever made.
    ///
    /// Log-only, like `file/write`: it never enters model history. The runner
    /// folds it before every turn and rebuilds its resident host when the value
    /// changed, which is why the change applies from the next turn rather than
    /// mid-step.
    pub const SESSION_APPROVE: EventType = EventType("session/approve");

    /// One row per change of the sandbox mode in force.
    ///
    /// The mode is a decision about the session, not a message: the next turn's
    /// tool set is rebuilt with a matching enforcer, and the log carries which
    /// containment the session actually asked for. Payload: `{sandbox, from?}` —
    /// `sandbox` is the mode now in force (`read-only` | `workspace-write` |
    /// `full-access` in this build), `from` the one before it. The last row wins;
    /// `session/start.sandbox` is the first one when a writer recorded it.
    ///
    /// Widening past the launch default is possible only through the permission
    /// route, which requires an explicit confirmation for a full-access preset;
    /// the row itself records the decision, not the gate that produced it.
    ///
    /// Log-only, like `file/write`: it never enters model history. The runner
    /// folds it before every turn and rebuilds its resident host when the value
    /// changed, so the change applies from the next turn rather than mid-step.
    pub const SANDBOX_MODE: EventType = EventType("sandbox/mode");

    /// One row per slash command the surface accepted.
    ///
    /// A slash command is a command *of the surface*, not a message: no model
    /// reads it, and the composer applies its effect locally. That is exactly why
    /// it needs a row here — the effect is a fact the user asked for, and a
    /// restart that found no trace of it would make the transcript claim the
    /// command was never typed. Payload: `{command, name, outcome}`; `command`
    /// is the canonical text (`/plan`, `/help`), `name` the bare command name,
    /// and `outcome` is `handled` today. A refused or unknown command writes
    /// nothing: it did not become a command, so it may not borrow the row.
    ///
    /// Log-only, like `file/write` and `terminal/run`: the model never sees it
    /// and model history never contains it. The projection renders it as a
    /// command node so the operator can see what was done without trusting a
    /// process-local notice.
    pub const COMMAND_RUN: EventType = EventType("command/run");

    /// One operator verdict on an assistant message. It is not model history:
    /// the turn projection leaves it alone and the agent loop never reads it.
    /// `targetSeq` names the message; `rating` is `like` or `dislike`.
    pub const FEEDBACK: EventType = EventType("feedback/record");

    /// One line of progress a long task reported about itself.
    ///
    /// Written by the loop when a tool result carries `meta.progress`; the
    /// `progress` builtin is the producer that ships with this tree, and a
    /// plugin tool may use the same channel. It is a fact for the operator,
    /// never model history: the model receives the tool result, not a second
    /// copy of its own sentence. See `docs/contracts/events-v1.md` §4.0.19.
    pub const PROGRESS_UPDATE: EventType = EventType("progress/update");

    /// One image the loop withheld from a request because the request's image
    /// budget was exhausted. The original record keeps its bytes; this row says
    /// which part the model did not see, so a replay can reconstruct the same
    /// request without guessing. See `docs/contracts/events-v1.md` §4.0.26.
    pub const IMAGE_OFFLOAD: EventType = EventType("image/offload");

    /// A session title the model proposed, as opposed to one the operator chose.
    ///
    /// Two rows, one meaning: `session/renamed` is a human decision and always
    /// wins, `session/titled` is a guess the loop made from the first turn. They
    /// are separate types because they are separate facts — a reader that shows
    /// "renamed by you" must not show it for a title the model invented. The
    /// folded title is the last `session/renamed`, else the last
    /// `session/titled`, else the first non-empty `user/message`; a title never
    /// erases the message that named the session in the first place.
    ///
    /// Payload: `{title, model?}` plus `usage` when the provider reported it.
    /// The clipping rule belongs to the readers, exactly as it does for
    /// `session/renamed`. See `docs/contracts/events-v1.md` §4.0.28.
    pub const SESSION_TITLED: EventType = EventType("session/titled");

    /// What one finished turn amounted to, in at most a few lines.
    ///
    /// Written after the turn, from the same call that may have proposed a
    /// title. It is a summary the model offered, not a projection of the events:
    /// nothing folds it into history, and a reader that wants the authoritative
    /// account still reads `turn/start`..`turn/end`. Payload:
    /// `{turn, points: [string], model?}` plus `usage` when reported.
    /// See `docs/contracts/events-v1.md` §4.0.29.
    pub const TURN_OUTLINE: EventType = EventType("turn/outline");

    /// One child agent a `run_script` script started, and what it answered.
    ///
    /// Written by the loop from the rows the tool hands back, because the tool
    /// ran the agent but may not append events. `parent` names the `run_script`
    /// call exactly as `tool/call` does for an inner call, so a reader can
    /// rebuild the orchestration from the log alone. Payload:
    /// `{parent, index, name, ok, ms, bytes}` plus `note` when the runner said
    /// something about how it went. See `docs/contracts/events-v1.md` §4.0.31.
    pub const WORKFLOW_AGENT: EventType = EventType("workflow/agent");

    /// The orchestration one `run_script` call performed is closed.
    ///
    /// The closing fact: how many agents ran, how many failed, whether the run
    /// as a whole succeeded, and the wall clock. It is written even when the run
    /// failed, because "three agents started, two failed" is a fact a reader
    /// needs; only a call that started none writes no run row. Payload:
    /// `{parent, agents, failed, ok, ms}`. See `docs/contracts/events-v1.md`
    /// §4.0.32.
    pub const WORKFLOW_RUN: EventType = EventType("workflow/run");

    /// The system body one run actually used, when it was not the configured
    /// prompt.
    ///
    /// `session/system` records the prompt the session was created with. A
    /// caller may hand a different body to one run (`Agent::run_with_system`,
    /// which is what a host rebuilt against another workbench passes), and
    /// until this row existed that text reached the model while the log went on
    /// claiming the old body. The row is per run, not a rewrite: the session's
    /// prompt is still whatever `session/system` says, and the next run without
    /// an override uses it again. Payload: `{message, bytes, truncated}`; the
    /// envelope's `turn` says which run it applied to.
    /// See `docs/contracts/events-v1.md` §4.0.33.
    pub const SYSTEM_MESSAGE: EventType = EventType("system/message");

    /// The tool set moved, and this row says which tools came and went.
    ///
    /// `request/header` already answers *that* the set changed (`reason:
    /// "change"`); this one answers *how*, so a reader does not have to diff
    /// two header rows to learn that `present` appeared mid-turn. It is a
    /// record, not an injected message: this build's request shape has no
    /// developer role, and the model is told by the `tools` array it receives
    /// on every request. Payload: `{added: [string], removed: [string]}`.
    /// See `docs/contracts/events-v1.md` §4.0.34.
    pub const DEVELOPER_MESSAGE: EventType = EventType("developer/message");

    /// The session now runs a different model than the one it was born with.
    ///
    /// A resident host can be rebuilt against another model between turns (the
    /// web admin switch). `session/start` keeps naming the model the session
    /// started with and `request/header` names one per request; this row is the
    /// boundary itself, written once per distinct change rather than once per
    /// turn. Payload: `{model, from?}` — `from` is the model being left, absent
    /// when the session never recorded one.
    /// See `docs/contracts/events-v1.md` §4.0.35.
    pub const MODEL_SELECTION: EventType = EventType("model/selection");

    /// The session switched between planning and doing.
    ///
    /// Plan mode narrows what the model is *offered* and refuses a write it asks
    /// for anyway, but it lived in memory only: a replay could not tell a
    /// read-only turn from a turn that was allowed to write. Session-scoped like
    /// `session/approve`, because the mode outlives a turn and is read once at
    /// its boundary. Payload: `{active, from}` — `from` is the value being left,
    /// null when the log recorded none, so "never in plan mode" and "turned it
    /// off" stay distinguishable. See `docs/contracts/events-v1.md` §4.0.36.
    pub const PLAN_MODE: EventType = EventType("plan/mode");

    /// Every type this build knows. A test asserts it matches the contract
    /// document, and the reader uses it to decide what it can fold.
    pub const ALL: &'static [EventType] = &[
        EventType::SESSION_START,
        EventType::SESSION_SYSTEM,
        EventType::SESSION_END,
        EventType::SESSION_ARCHIVED,
        EventType::SESSION_RENAMED,
        EventType::TURN_START,
        EventType::TURN_END,
        EventType::USER_MESSAGE,
        EventType::ASSISTANT_MESSAGE,
        EventType::TOOL_CALL,
        EventType::TOOL_RESULT,
        EventType::APPROVAL_REQUEST,
        EventType::APPROVAL_DECISION,
        EventType::COMPACTION_SUMMARY,
        EventType::ERROR,
        EventType::STEP_START,
        EventType::STEP_END,
        EventType::LLM_CALL,
        EventType::GOAL_CREATED,
        EventType::GOAL_CONTINUED,
        EventType::GOAL_ENDED,
        EventType::CONTEXT_COMPRESSED,
        EventType::HOOK_REWRITE,
        EventType::SUBAGENT_CATALOG,
        EventType::SUBAGENT_DESCRIPTOR,
        EventType::COMPACTION_START,
        EventType::COMPACTION_END,
        EventType::COMPACTION_SUMMARY_ERROR,
        EventType::COMPACTION_PRUNE,
        EventType::REQUEST_HEADER,
        EventType::REQUEST_CONTEXT,
        EventType::ASSISTANT_ATTEMPT,
        EventType::H_AGENT_INBOX,
        EventType::H_AGENT_STATUS,
        EventType::FILE_WRITE,
        EventType::FILE_REVERT,
        EventType::TERMINAL_RUN,
        EventType::TERMINAL_END,
        EventType::WORKBENCH_SWITCH,
        EventType::SESSION_APPROVE,
        EventType::SANDBOX_MODE,
        EventType::COMMAND_RUN,
        EventType::FEEDBACK,
        EventType::PROGRESS_UPDATE,
        EventType::IMAGE_OFFLOAD,
        EventType::SESSION_TITLED,
        EventType::TURN_OUTLINE,
        EventType::WORKFLOW_AGENT,
        EventType::WORKFLOW_RUN,
        EventType::SYSTEM_MESSAGE,
        EventType::DEVELOPER_MESSAGE,
        EventType::MODEL_SELECTION,
        EventType::PLAN_MODE,
    ];

    pub fn as_str(self) -> &'static str {
        self.0
    }

    pub fn known(self) -> bool {
        EventType::ALL.iter().any(|t| t.0 == self.0)
    }

    /// The class this type belongs to. An unknown type is data, so it has no
    /// class; a reader must not guess one into existence.
    pub fn class(self) -> Option<EventClass> {
        Self::class_for(self.0)
    }

    /// The same mapping for a type name that is only borrowed from a log line.
    /// A reader uses this on `serde_json::Value::as_str` without having to
    /// pretend the name is `'static`.
    pub fn class_for(typ: &str) -> Option<EventClass> {
        let class = match typ {
            "session/start"
            | "session/system"
            | "session/end"
            | "session/archived"
            | "session/renamed"
            | "turn/start"
            | "turn/end"
            | "user/message"
            | "assistant/message"
            | "tool/call"
            | "tool/result"
            | "approval/request"
            | "approval/decision"
            | "compaction/summary"
            | "error"
            | "goal/created"
            | "goal/continued"
            | "goal/ended"
            | "context/compressed"
            | "subagent/catalog"
            | "subagent/descriptor"
            | "compaction/start"
            | "compaction/end"
            | "compaction/summary-error"
            | "compaction/prune"
            | "agent/inbox"
            | "file/write"
            | "file/revert"
            | "terminal/run"
            | "terminal/end"
            | "workbench/switch"
            | "session/approve"
            | "sandbox/mode"
            | "command/run"
            | "feedback/record"
            | "image/offload"
            | "session/titled"
            | "turn/outline"
            | "workflow/agent"
            | "workflow/run"
            | "system/message"
            | "developer/message"
            | "model/selection"
            | "plan/mode" => EventClass::Durable,
            "step/start" | "step/end" | "llm/call" | "request/header" | "request/context"
            | "assistant/attempt" | "agent/status" | "progress/update" => EventClass::Live,
            "hook/rewrite" => EventClass::Capability,
            _ => return None,
        };
        Some(class)
    }
}

impl std::fmt::Display for EventType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

/// One record.
///
/// Field order here is the order in the struct, not the order on disk: line
/// order comes from [`crate::canonical`], which sorts keys. Do not add
/// `#[serde(rename_all)]` — the wire names are the Rust names, deliberately, so
/// a grep for a payload key finds both sides.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// Format version. Present in every record so a reader meeting a foreign
    /// log can refuse it before it interprets a single field.
    pub v: u8,
    /// Dense, starts at 1, one higher than the record before it.
    pub seq: u64,
    pub id: String,
    /// Milliseconds since the Unix epoch, UTC. A wall clock, so it orders
    /// nothing — `seq` does that.
    pub ts: i64,
    pub session: String,
    /// Omitted when zero: a record that exists before any turn opened is a
    /// `session/start`, and writing `"turn": 0` would invite a reader to treat
    /// zero as a turn number.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub turn: u32,
    /// One-based, as a human counts steps.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub step: u32,
    #[serde(rename = "type")]
    pub typ: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<Value>,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

impl Event {
    /// Build a record. `seq`, `ts` and `id` are the store's to assign: a
    /// caller that invents them is a caller that can invent two of the same.
    pub fn new(session: impl Into<String>, typ: EventType, payload: Option<Value>) -> Event {
        Event {
            v: FORMAT_VERSION,
            seq: 0,
            id: String::new(),
            ts: 0,
            session: session.into(),
            turn: 0,
            step: 0,
            typ: typ.0.to_string(),
            payload,
        }
    }

    /// Is this a type this build understands?
    pub fn known(&self) -> bool {
        EventType::ALL.iter().any(|t| t.0 == self.typ)
    }

    /// The class of this row, or `None` when its type is not one this build
    /// knows. A reader uses this on a borrowed `&str`; no `'static` claim is
    /// required.
    pub fn class(&self) -> Option<EventClass> {
        EventType::class_for(&self.typ)
    }

    /// Parse one line of a log.
    ///
    /// The well-formed case is one pass: `from_str::<Event>` reads straight
    /// into the struct, where the two-pass route below builds a `Value` tree
    /// and then walks it again. On a 4 KiB record that is 1.6 µs -> 0.9 µs.
    ///
    /// Everything else keeps the old route, because the error kinds and their
    /// messages are part of the contract ("unsupported version" must not turn
    /// into "missing field"), and only it produces them.
    pub fn parse_line(line: &str) -> Result<Event> {
        if let Ok(event) = serde_json::from_str::<Event>(line) {
            if event.v == FORMAT_VERSION {
                event.validate()?;
                return Ok(event);
            }
        }
        let tree: Value = serde_json::from_str(line).map_err(|e| {
            Error::new(ErrorKind::Json, format!("invalid JSON: {e}")).with_source(e)
        })?;
        Event::from_value(tree)
    }

    /// Parse an already-decoded tree. Split out from [`Event::parse_line`]
    /// because the HTTP layer has JSON in hand and should not re-stringify it.
    pub fn from_value(tree: Value) -> Result<Event> {
        if !tree.is_object() {
            return Err(Error::new(
                ErrorKind::Invalid,
                "does not match the v1 envelope: a record is a JSON object",
            ));
        }
        // Version first. A log from the future must be refused for its version,
        // not for whichever field the reader happens to notice first.
        match tree.get("v").and_then(Value::as_u64) {
            Some(v) if v == FORMAT_VERSION as u64 => {}
            Some(v) => {
                return Err(Error::new(
                    ErrorKind::UnsupportedVersion,
                    format!(
                        "unsupported event version: got v{v}, this build reads v{FORMAT_VERSION}"
                    ),
                ))
            }
            None => {
                return Err(Error::new(
                    ErrorKind::UnsupportedVersion,
                    "unsupported event version: the record has no \"v\" member",
                ))
            }
        }
        let event: Event = serde_json::from_value(tree).map_err(|e| {
            Error::new(
                ErrorKind::Invalid,
                format!("does not match the v1 envelope: {e}"),
            )
            .with_source(e)
        })?;
        event.validate()?;
        Ok(event)
    }

    /// The envelope checks. Payload members are described by the contract and
    /// deliberately not enforced here.
    pub fn validate(&self) -> Result<()> {
        Self::validate_fields(self.seq, &self.id, &self.session, &self.typ, self.ts)
    }

    /// The same checks, on fields that are still borrowed.
    ///
    /// Split out for [`RecordRef`]: the write path assigns `seq`, `ts` and `id`
    /// on the way to disk and must validate what it is about to write, not a
    /// copy of it.
    pub fn validate_fields(seq: u64, id: &str, session: &str, typ: &str, ts: i64) -> Result<()> {
        if id.is_empty() {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!("empty id on seq {seq}"),
            ));
        }
        if session.is_empty() {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!("empty session on seq {seq}"),
            ));
        }
        if typ.is_empty() {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!("empty type on seq {seq}"),
            ));
        }
        if ts <= 0 {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!("empty ts on seq {seq}: {ts}"),
            ));
        }
        Ok(())
    }

    /// The bytes this record has on disk.
    ///
    /// Encodes through [`RecordRef`] directly instead of `serde_json::to_value`
    /// first: the tree would clone every payload string and allocate a map only
    /// to sort keys that this serializer already writes in canonical order.
    /// `the_borrowed_record_encodes_exactly_like_canonical` holds the byte
    /// identity for every event type.
    pub fn canonical(&self) -> Result<String> {
        let record = RecordRef {
            v: self.v,
            seq: self.seq,
            id: &self.id,
            ts: self.ts,
            session: &self.session,
            turn: self.turn,
            step: self.step,
            typ: &self.typ,
            payload: self.payload.as_ref(),
        };
        serde_json::to_string(&record).map_err(Error::from)
    }
}

/// One record on its way to the log, borrowing everything it can.
///
/// Why this exists: the store stamps the envelope on every append and must not
/// clone the event's strings or build a `Value` tree just to write the line.
/// It also backs [`Event::canonical`], so a caller that owns an `Event` pays
/// one encoding pass instead of `to_value` plus serialization.
///
/// The one property that must not drift is key order. `canonical` sorts by
/// building a `BTreeMap`; this serializer writes the same order by hand
/// (`id, payload, seq, session, step, ts, turn, type, v`) and the tests in this
/// file compare the two encodings byte for byte over every event type. A
/// `Value` payload still sorts itself, because serde_json's map is a `BTreeMap`.
pub struct RecordRef<'a> {
    pub v: u8,
    pub seq: u64,
    pub id: &'a str,
    pub ts: i64,
    pub session: &'a str,
    pub turn: u32,
    pub step: u32,
    pub typ: &'a str,
    pub payload: Option<&'a Value>,
}

impl RecordRef<'_> {
    /// Assigning the envelope is the store's job; checking it is this call's.
    pub fn validate(&self) -> Result<()> {
        Event::validate_fields(self.seq, self.id, self.session, self.typ, self.ts)
    }

    /// Encode into `out`, replacing whatever it held, and return the slice.
    ///
    /// A borrowed buffer rather than a `String` return: the store writes to one
    /// file and may reuse one buffer for the life of the handle.
    pub fn write_into<'b>(&self, out: &'b mut Vec<u8>) -> Result<&'b [u8]> {
        out.clear();
        serde_json::to_writer(&mut *out, self)?;
        Ok(out.as_slice())
    }
}

impl Serialize for RecordRef<'_> {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeMap;

        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", self.id)?;
        if let Some(payload) = self.payload {
            map.serialize_entry("payload", payload)?;
        }
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("session", self.session)?;
        if self.step != 0 {
            map.serialize_entry("step", &self.step)?;
        }
        map.serialize_entry("ts", &self.ts)?;
        if self.turn != 0 {
            map.serialize_entry("turn", &self.turn)?;
        }
        map.serialize_entry("type", self.typ)?;
        map.serialize_entry("v", &self.v)?;
        map.end()
    }
}

/// Parse a whole log, enforcing the two properties a single line cannot show:
/// sequence numbers are dense from 1, and ids are unique.
///
/// Blank lines are skipped rather than refused: a torn write during recovery
/// can leave one, and a reader that dies on whitespace is a reader that cannot
/// repair what it was written to repair.
pub fn parse_log(text: &str) -> Result<Vec<Event>> {
    let mut events = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (index, raw) in text.lines().enumerate() {
        if raw.trim().is_empty() {
            continue;
        }
        let event = Event::parse_line(raw)
            .map_err(|e| Error::new(e.kind(), format!("line {}: {e}", index + 1)))?;
        let want = events.len() as u64 + 1;
        if event.seq != want {
            return Err(Error::new(
                ErrorKind::NotDense,
                format!(
                    "sequence numbers are not dense: expected {want}, found {} at line {}",
                    event.seq,
                    index + 1
                ),
            ));
        }
        if !seen.insert(event.id.clone()) {
            return Err(Error::new(
                ErrorKind::DuplicateId,
                format!("duplicate event id {} at line {}", event.id, index + 1),
            ));
        }
        events.push(event);
    }
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample() -> Event {
        Event {
            v: 1,
            seq: 1,
            id: "a1f0c3d47b2e4f6198a5c7d3e1b0a9f2".into(),
            ts: 1794787200000,
            session: "s_01jya7c9q3r5t7v9w1x3y5z7".into(),
            turn: 0,
            step: 0,
            typ: "session/start".into(),
            payload: None,
        }
    }

    #[test]
    fn the_borrowed_record_encodes_exactly_like_canonical() {
        // `RecordRef` replaced "clone, then serialize through a Value tree".
        // The only thing that can silently differ is key order and which
        // members are omitted, so this compares the two encodings byte for byte
        // over every event type, an out-of-order nested payload, a number too
        // large for f64, and a non-ASCII string.
        let payload = json!({"z": 1, "a": {"d": 2, "c": 9007199254740993u64}, "u": "魔改版"});
        for typ in EventType::ALL {
            let mut event = Event::new("s_01jya7c9q3r5t7v9w1x3y5z7", *typ, Some(payload.clone()));
            event.id = "a1f0c3d47b2e4f6198a5c7d3e1b0a9f2".into();
            event.ts = 1794787200000;
            event.seq = 7;
            event.turn = 2;
            event.step = 3;

            let mut buffer = Vec::new();
            let record = RecordRef {
                v: event.v,
                seq: event.seq,
                id: &event.id,
                ts: event.ts,
                session: &event.session,
                turn: event.turn,
                step: event.step,
                typ: &event.typ,
                payload: event.payload.as_ref(),
            };
            let encoded = record.write_into(&mut buffer).unwrap().to_vec();
            assert_eq!(
                String::from_utf8(encoded).unwrap(),
                crate::json::canonical(&event).unwrap(),
                "type {} diverged from canonical",
                typ.0
            );
        }

        // The three omissions are where a hand-written order is most likely to
        // disagree: `turn`, `step` and `payload` are absent, not null.
        let bare = sample();
        let mut buffer = Vec::new();
        let record = RecordRef {
            v: bare.v,
            seq: bare.seq,
            id: &bare.id,
            ts: bare.ts,
            session: &bare.session,
            turn: bare.turn,
            step: bare.step,
            typ: &bare.typ,
            payload: bare.payload.as_ref(),
        };
        let encoded = record.write_into(&mut buffer).unwrap().to_vec();
        assert_eq!(
            String::from_utf8(encoded).unwrap(),
            crate::json::canonical(&bare).unwrap()
        );
    }

    #[test]
    fn zero_turn_and_step_are_omitted_from_the_wire() {
        let line = sample().canonical().unwrap();
        assert!(!line.contains("\"turn\""), "{line}");
        assert!(!line.contains("\"step\""), "{line}");
        assert!(!line.contains("\"payload\""), "{line}");
        assert_eq!(
            line,
            r#"{"id":"a1f0c3d47b2e4f6198a5c7d3e1b0a9f2","seq":1,"session":"s_01jya7c9q3r5t7v9w1x3y5z7","ts":1794787200000,"type":"session/start","v":1}"#
        );
    }

    #[test]
    fn an_unknown_type_is_kept_not_refused() {
        let mut e = sample();
        e.typ = "future/thing".into();
        e.payload = Some(json!({"anything": [1, 2, 3]}));
        let round = Event::parse_line(&e.canonical().unwrap()).unwrap();
        assert_eq!(round, e);
        assert!(!round.known());
    }

    #[test]
    fn unknown_payload_members_survive_a_round_trip() {
        let mut e = sample();
        e.typ = "assistant/message".into();
        e.payload = Some(json!({"text": "hi", "fromTheFuture": {"x": true}}));
        let round = Event::parse_line(&e.canonical().unwrap()).unwrap();
        assert_eq!(round.payload, e.payload);
    }

    #[test]
    fn a_future_version_is_refused_before_its_fields_are_read() {
        let err = Event::parse_line(r#"{"v":2,"seq":1,"id":"a","ts":1,"session":"s","type":"x"}"#)
            .unwrap_err();
        assert!(
            err.to_string().contains("unsupported event version"),
            "{err}"
        );
        let err =
            Event::parse_line(r#"{"seq":1,"id":"a","ts":1,"session":"s","type":"x"}"#).unwrap_err();
        assert!(
            err.to_string().contains("unsupported event version"),
            "{err}"
        );
    }

    #[test]
    fn envelope_members_are_checked_one_by_one() {
        for (mut e, want) in [
            (sample(), "empty id"),
            (sample(), "empty session"),
            (sample(), "empty type"),
            (sample(), "empty ts"),
        ] {
            match want {
                "empty id" => e.id.clear(),
                "empty session" => e.session.clear(),
                "empty type" => e.typ.clear(),
                _ => e.ts = -1,
            }
            let err = e.validate().unwrap_err().to_string();
            assert!(err.contains(want), "expected {want}, got {err}");
        }
    }

    #[test]
    fn density_and_uniqueness_are_checked_across_lines() {
        let a = sample();
        let mut b = sample();
        b.seq = 3;
        b.id = "b".into();
        let text = format!("{}\n{}\n", a.canonical().unwrap(), b.canonical().unwrap());
        let err = parse_log(&text).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::NotDense, "{err}");
        assert!(err.to_string().contains("not dense"), "{err}");

        let mut dup = sample();
        dup.seq = 2;
        let text = format!(
            "{}\n{}\n",
            sample().canonical().unwrap(),
            dup.canonical().unwrap()
        );
        let err = parse_log(&text).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::DuplicateId, "{err}");
    }

    #[test]
    fn blank_lines_are_skipped() {
        let text = format!("\n\n{}\n   \n", sample().canonical().unwrap());
        assert_eq!(parse_log(&text).unwrap().len(), 1);
    }
}
