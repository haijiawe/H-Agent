//! h-agent-agent — the one-turn agent loop and transcript summarizer.
//!
//! A port of forge-go's `internal/agent` package. The event log is the only
//! truth: every turn re-projects it through `h-agent-session` (invariant I1), and
//! this crate never keeps a second copy of conversation history. The tool hook
//! is consumer-owned so no `h-agent-tool` dependency is needed; the W3 tool crate
//! implements [`ToolExecutor`] later.

#[path = "loop/agent.rs"]
pub mod agent;
#[path = "loop/budget.rs"]
pub mod budget;
#[path = "loop/cancel.rs"]
pub mod cancel;
#[path = "loop/ptc_root.rs"]
pub mod ptc_root;
#[path = "loop/recovery.rs"]
pub mod recovery;
#[path = "loop/registry.rs"]
pub mod registry;
#[path = "loop/repeat.rs"]
pub mod repeat;
#[path = "loop/run_budget.rs"]
pub mod run_budget;
#[path = "loop/run_coordinator.rs"]
pub mod run_coordinator;
#[path = "loop/search.rs"]
pub mod search;
#[path = "loop/tool.rs"]
pub mod tool;

#[path = "context/facts.rs"]
pub mod facts;
#[path = "context/history.rs"]
pub mod history;
#[path = "context/payload.rs"]
pub mod payload;
#[path = "context/sources_turn.rs"]
pub mod sources_turn;
#[path = "context/stream.rs"]
pub mod stream;
#[path = "context/summarizer.rs"]
pub mod summarizer;
#[path = "context/untrusted.rs"]
pub mod untrusted;

#[path = "events/consumed.rs"]
pub mod consumed;
#[path = "events/dispatch.rs"]
pub mod dispatch;
#[path = "events/err.rs"]
pub mod err;
#[path = "events/hooks.rs"]
pub mod hooks;
#[path = "events/inbox.rs"]
pub mod inbox;
#[path = "events/inbox_sidecar.rs"]
pub mod inbox_sidecar;

pub use agent::{
    exit_plan_spec, pending_from_log, plan_allows, Agent, AttachmentHook, Clock, ContextBudget,
    DeltaHook, InboxCursor, ModelSelection, Options, PlanDecision, PlanReview, PromptSections,
    PruneOptions, Pruned, ReasoningHook, RunResult, SteeringHook, TextHook, ToolReview,
    CODE_BATCH_WITH_HOOKS, CODE_PLAN_READ_ONLY, CODE_PLAN_REVIEW, CODE_SCRIPT_WITH_HOOKS,
    EXIT_PLAN_TOOL, PLAN_TOOLS,
};
pub use agent::{DistillError, DistillReport, Distiller, TitleRefresh, Wanted};
pub use cancel::{Cancel, Cause};
pub use consumed::{
    fold_consumed_work, is_empty_completion, ConsumedWork, TurnConsumption, TurnWork,
};
pub use dispatch::{Dispatch, EventView, Listener, Problem};
pub use err::{
    cancelled_error, code_of, is_cancelled, provider_error, refusal_error, retry_after_of,
    retryable_of, ProviderFailure,
};
pub use facts::{merge_usage, turn_facts, TurnApproval, TurnError, TurnFacts, TurnNoApprover};
pub use history::{
    next_turn, open_turn, to_llm_messages, to_llm_messages_with_image_budget,
    to_llm_messages_with_parts, ImageBudget, OffloadedImage,
};
pub use hooks::{
    is_hook_phase, Hook, HookCall, HookOutcome, Hooks, CODE_HOOK_ASK, CODE_HOOK_DENIED,
    CODE_HOOK_FAILED, HOOK_PHASES,
};
pub use inbox::{Inbox, Msg, Target};
pub use payload::{
    clip_system, error_class, error_event, llm_call, normalize_stop, step_end, step_start,
    stop_with_calls, turn_end, turn_reason, turn_start, turn_start_attempt, usage_payload,
    user_message, CODE_CANCELLED, CODE_SKIPPED, CONCLUDE_META, FINAL_ANSWER_META, MAX_SYSTEM_BYTES,
    STOP_CANCELLED, STOP_END_TURN, STOP_ERROR, STOP_MAX_TOKENS, STOP_TOOL_USE, TURN_BLOCKED,
    TURN_CANCELLED, TURN_COMPLETED, TURN_ERROR, TURN_INTERRUPTED,
};
pub use recovery::{
    recovery_preview, AcceptanceEvidence, EvidenceState, ReceiptEvidence, RecoveryPoint,
    RecoveryPreview, RecoveryStage, RecoveryState,
};
pub use registry::{AgentData, AgentFactory, AgentHandle, AgentRegistry, CreateMode};
pub use run_budget::{
    BudgetDenial, BudgetLease, BudgetSnapshot, CostEstimate, RunBudget, RunLimits,
};
pub use run_coordinator::RunCoordinator;
pub use summarizer::{
    clip_summary, strip_thinking, ProviderSummarizer, Summary, DEFAULT_SUMMARY_BYTES,
    ERR_NO_SUMMARY_TEXT, ERR_SUMMARY_TOOL_CALL, ERR_SUMMARY_TRUNCATED,
};
pub use tool::{
    EventLog, ToolAdmission, ToolCatalog, ToolExecutor, ToolInterceptor, ToolResult, ToolRunner,
    CODE_ABORTED_BEFORE_DISPATCH, CODE_TOOL_NOT_STARTED, CODE_TOOL_OUTCOME_UNKNOWN,
};
