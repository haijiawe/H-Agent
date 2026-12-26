//! The kernel, as one crate.
//!
//! A fork should not have to learn which of twenty-seven crates holds `Agent`,
//! which holds the `Store`, and which one only exists to wire the other two.
//! This crate is that answer: depend on it, `use h_agent_kernel::*`,
//! and the surface below is the whole kernel.
//!
//! What is here is a promise: these names keep their meaning across minor
//! versions. What is not here is not a promise — a nested module, a helper that
//! only the CLI needs, anything a recipe in `docs/guides/30-extension-recipes.md`
//! tells you to edit rather than import. Adding a name to this list is the
//! cheapest way to promise stability and the easiest way to promise too much,
//! so the list stays deliberately short: the pieces a host needs to open a log,
//! build a provider, run a turn, and read what happened.
//!
//! This crate has no logic of its own. If you need to change a behaviour, the
//! crate that owns it is one `pub use` away, and the layer map in
//! `architecture.yaml` says which way dependencies are allowed to point.

pub use h_agent_agent::{
    fold_consumed_work, is_empty_completion, Agent, AgentData, AgentFactory, AgentHandle,
    AgentRegistry, AttachmentHook, Cancel, Cause, Clock, ConsumedWork, ContextBudget, DeltaHook,
    EventLog, Inbox, ModelSelection, Msg, Options as AgentOptions, PlanDecision, PlanReview,
    PromptSections, PruneOptions, Pruned, ReasoningHook, RunResult, SteeringHook, Target, TextHook,
    ToolAdmission, ToolCatalog, ToolExecutor, ToolInterceptor, ToolResult, ToolRunner,
    TurnConsumption, TurnWork, CODE_ABORTED_BEFORE_DISPATCH, CODE_HOOK_DENIED, CODE_HOOK_FAILED,
    CODE_PLAN_REVIEW, CODE_TOOL_NOT_STARTED, CODE_TOOL_OUTCOME_UNKNOWN, EXIT_PLAN_TOOL,
};
// The two seams a host uses to take part in a turn it does not own.
//
// `Dispatch`/`EventView`/`Listener` observe: every appended event is offered to
// them by value, they cannot write the log and cannot veto anything. `Hook`/
// `HookCall`/`HookOutcome`/`Hooks` rewrite: `pre-step`, `request`,
// `request-error`, `pre-tool` (veto), `post-tool` (replace the result), and
// `turn-stopping` (steer before a natural close). Without
// these names on the façade a fork can start a turn and read its result, but
// cannot show a spinner, redact a result, or refuse a call — which is most of
// what a second-party UI does all day.
pub use h_agent_agent::{
    Dispatch, EventView, Hook, HookCall, HookOutcome, Hooks, Listener, Problem,
};
pub use h_agent_config::Config;
pub use h_agent_core::{Error, ErrorKind, Event, EventType, Result};
// `Message` and `Role` are here because a `pre-step` hook receives a
// `&[Message]` and returns a replacement `Vec<Message>`: a seam whose subject
// cannot be named from the façade is a seam a fork cannot use.
pub use h_agent_llm::{
    CacheMode, CachePolicy, CacheScope, Delta, Message, Provider, Request, Role, Stream, ToolCall,
    ToolCallDelta, ToolSpec, UNKNOWN,
};
// The assembly door, not just the pieces. `build` is where a sandbox mode
// becomes a tool set and a policy, and `WiredTools` is what comes out: a
// registry, the policy that gates it, and the executor the loop runs through.
// A fork that could name `Tool` but not `build` would have to copy the wiring,
// which is the one thing this crate exists to prevent.
pub use h_agent_runtime::{
    build, builtin_workbenches, judge_optional, reconcile_files, Acceptance, AgentDefaults,
    AgentScope, BuildOptions, BuildOptionsBuilder, CapabilityDescriptor, CapabilitySource,
    CompletionReport, Enforcement, Evidence, Host, McpAuth, Outcome, RunnerChoice, Runtime,
    RuntimeOptions, Sandbox, SandboxPolicy, ScopeRegistry, ScopedTool, TaskLimits, TaskSpec,
    WiredTools, Workbench, WorkbenchSet,
};
pub use h_agent_session::{
    migrate_file, migrate_value, open_migrated, Migration, MigrationReport,
    Options as StoreOptions, SessionLease, SessionMeta, SqliteLog, Store, MIGRATIONS,
};
// `Class` is here because `BuildOptions::builder(..).tool(tool, class)` takes one:
// a host adding its own tool cannot call that setter without naming the class,
// and a class picked from a private table is how a tool ends up unrunnable.
//
// `CallResult` is `h_agent_tool::Result` — what `Tool::call` returns —
// renamed at this boundary so it does not collide with the `Result` a fallible
// function returns. Without it a host can import `Tool` and still not write an
// `impl Tool for MyTool`, which is the shortest path to a silent fork.
pub use h_agent_tool::{
    ApprovalRequest, Approver, AskRequest, Asker, Call, Class, Decision, DefaultLimits, Executor,
    Limits, Policy, Registry, RemoteSandbox, RemoteShell, Result as CallResult, Rule, Rules, Tool,
    ToolMiddleware,
};
