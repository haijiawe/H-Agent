//! The loop's waterfall and lifecycle seams: `pre-step`, `request`,
//! `request-error`, `turn-stopping`, the tool lifecycle's `pre-tool` /
//! `post-tool`, and the session/subagent edges `session-start`,
//! `subagent-start` / `subagent-stop`. See
//! [ADR-0004](../../docs/decisions/11-adr-agent-hooks.md).
//!
//! A hook is opt-in and logged. With no hook installed the loop is byte-for-byte
//! the loop it was; a rewrite is only ever reached when a caller sets
//! [`Options::hooks`](crate::Options::hooks), and every rewrite that changes a
//! request or a tool result writes a `hook/rewrite` event naming the phase and
//! the plugin. That log line is the auditable stand-in for "the loop does not
//! rewrite requests".
//!
//! `pre-step`, `request`, and `post-tool` rewrite; `request-error` does not — it
//! decides whether a failed request is retried, the one thing the transport policy
//! alone cannot know. `pre-tool` cannot rewrite arguments; it can only veto a call,
//! because the `tool/call` record with the original arguments is already durable
//! by the time a tool hook runs.

use std::sync::Arc;

use h_agent_core::{Error, ErrorKind, Result};
use h_agent_llm::{Message, Request, ToolCall, ToolSpec};
use serde_json::json;

use crate::ToolResult;

/// The closure a [`Hook`] runs. Factored into an alias so the field's type is a
/// name rather than a `dyn Fn(...)` spelling repeated at every mention.
pub type HookFn = Arc<dyn for<'a, 'b> Fn(&'a HookCall<'b>) -> Result<HookOutcome> + Send + Sync>;

/// The closed set of phases a hook may run in. A phase outside this list is
/// refused by name, the way `crates/plugin/src/protocol/mod.rs` refuses an unknown
/// hook phase rather than ignoring it.
pub const HOOK_PHASES: &[&str] = &[
    "pre-step",
    "request",
    "request-error",
    "pre-tool",
    "post-tool",
    "turn-stopping",
    "session-start",
    "subagent-start",
    "subagent-stop",
];

/// The stable result code for a call a hook refused. It is distinct from the
/// tool's own failure code so a reader can tell "the tool said no" from "the
/// harness never let it start".
pub const CODE_HOOK_DENIED: &str = "hook_denied";

/// The stable result code for a call whose hook crashed. The tool result still
/// exists — a tool/call without a result is an orphan — but it did not run, or
/// its output was withheld, depending on the phase.
pub const CODE_HOOK_FAILED: &str = "hook_failed";
/// Internal code on the synthetic pre-tool result that asks the agent's
/// approval callback. If the callback is missing or denies, the result is
/// converted into `hook_denied` before it reaches the model.
pub const CODE_HOOK_ASK: &str = "hook_ask";

/// Whether `phase` is one the loop knows how to run.
pub fn is_hook_phase(phase: &str) -> bool {
    HOOK_PHASES.contains(&phase)
}

/// What a hook is handed, per phase. Borrowed so a hook can read everything it
/// needs without the loop cloning the whole history for a hook that may not
/// change anything.
#[derive(Debug)]
pub enum HookCall<'a> {
    /// `pre-step`: the message list the provider is about to receive.
    PreStep {
        turn: u32,
        step: u32,
        messages: &'a [Message],
    },
    /// `request`: the fully built request, before it is sent.
    Request {
        turn: u32,
        step: u32,
        request: &'a Request,
    },
    /// `request-error`: a request attempt failed and the transport policy alone
    /// would give up. The hook sees the failure and may ask for a retry.
    RequestError {
        turn: u32,
        step: u32,
        attempt: u32,
        message: &'a str,
    },
    /// `pre-tool`: a model-requested call, after its `tool/call` row is in the
    /// log and before the runner starts it. The hook may veto the call, never
    /// rewrite its arguments: the arguments the model sent are already durable.
    PreTool {
        turn: u32,
        step: u32,
        call: &'a ToolCall,
    },
    /// `post-tool`: a call that actually ran, and its result, before the loop
    /// writes `tool/result` and hands it to the model. A hook may replace the
    /// result (redact, shorten, annotate); the image parts are not exposed and
    /// are preserved by the loop.
    PostTool {
        turn: u32,
        step: u32,
        call: &'a ToolCall,
        result: &'a ToolResult,
    },
    /// `turn-stopping`: the turn completed naturally and is about to close. A
    /// hook may steer to keep it open; the steered text becomes the next user
    /// message and the loop runs more steps under the same turn.
    TurnStopping {
        turn: u32,
        steps: usize,
        reason: &'a str,
    },
    /// `session-start`: a session's first turn in this process is about to run.
    /// `source` is `"startup"` or `"resume"`. A [`HookOutcome::Context`] is
    /// injected into the first model step as hook context.
    SessionStart { session: &'a str, source: &'a str },
    /// `subagent-start`: a delegated child is about to run. `parent` is the
    /// parent session id and `agent_type` is the generic subagent kind.
    SubagentStart {
        session: &'a str,
        parent: &'a str,
        agent_type: &'a str,
    },
    /// `subagent-stop`: a delegated child run reached its terminal edge.
    /// Observation-only in this loop; the outcome is `Unchanged` or `Context`
    /// (ignored by the runner) and errors are logged, never fail the child.
    SubagentStop {
        session: &'a str,
        parent: &'a str,
        agent_type: &'a str,
        reason: &'a str,
    },
}

/// What a hook returns. Each variant is the whole replacement for that phase's
/// subject; a hook that wants to change nothing returns the same value it was
/// given ([`HookOutcome::Unchanged`] makes that explicit and cheap).
#[derive(Debug, Clone)]
pub enum HookOutcome {
    /// The hook did not change anything. Cheap: no event is written.
    Unchanged,
    /// `pre-step`: replace the message list.
    Messages(Vec<Message>),
    /// `pre-step`: replace the message list and declare a new request series,
    /// so the next `request/header` names `initial` instead of `series`.
    MessagesSeries(Vec<Message>),
    /// `pre-step`: keep the messages but declare a new request series.
    StartSeries,
    /// `turn-stopping`: append this text as a steering user message and keep
    /// the turn open for another batch of steps.
    Steer(String),
    /// `request`: replace the request's messages and tool descriptions. The model
    /// id is deliberately not part of the replacement — selecting a model is its
    /// own operation, never a rewrite.
    Request {
        messages: Vec<Message>,
        tools: Vec<ToolSpec>,
    },
    /// `request-error`: ask the loop to retry the failed request. Only meaningful
    /// in that phase; the rewrite phases reject it as a wrong-phase answer.
    Retry,
    /// `pre-step`: refuse to open this step. The turn closes with zero steps and
    /// no `step/start` or `step/end` row; the claimed input is returned to the
    /// queue by the resident loop.
    Reject {
        code: Option<String>,
        message: String,
    },
    /// `pre-tool`: refuse this call. The loop records a tool result with
    /// [`CODE_HOOK_DENIED`] and never calls the runner. A hook cannot return
    /// `allow`: the policy and approval layers own permission, and a plugin hook
    /// is not a second, wider policy.
    DenyTool { code: String, message: String },
    /// `pre-tool`: ask the host approval surface before running the call. The
    /// loop resolves it through `Options::tool_review`; without a reviewer (or
    /// when the human says no) the call is denied. Approval is additive only to
    /// the hook gate: the executor's policy still runs and may deny/ask too.
    AskTool { message: String },
    /// `post-tool`: replace the result the loop is about to record. The image
    /// parts travel separately and are never part of this value, so a hook
    /// cannot lose or forge them.
    ToolResult(ToolResult),
    /// `session-start` / `subagent-start`: additional model context injected as
    /// a user message on the next step. Other phases reject it as wrong-phase.
    Context(String),
}

/// One registered hook: a name (the plugin name, for the log line) and the
/// closure. `Send + Sync` because the loop runs one turn on one thread but a
/// caller may share the hook across turns.
pub struct Hook {
    pub name: String,
    pub run: HookFn,
}

impl Hook {
    /// A hook from a name and a closure.
    pub fn new<F>(name: impl Into<String>, run: F) -> Self
    where
        F: Fn(&HookCall<'_>) -> Result<HookOutcome> + Send + Sync + 'static,
    {
        Self {
            name: name.into(),
            run: Arc::new(run),
        }
    }
}

impl std::fmt::Debug for Hook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hook").field("name", &self.name).finish()
    }
}

/// The set of hooks the loop consults, in install order. Empty is the default and
/// means "no seam": the loop skips both call sites entirely.
#[derive(Default, Clone)]
pub struct Hooks {
    installed: Vec<Arc<Hook>>,
}

impl std::fmt::Debug for Hooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hooks")
            .field("installed", &self.installed.len())
            .finish()
    }
}

impl Hooks {
    /// No hooks: the inert default.
    pub fn none() -> Self {
        Self::default()
    }

    /// Install one hook (appended, so later hooks see earlier hooks' changes).
    pub fn push(&mut self, hook: Hook) {
        self.installed.push(Arc::new(hook));
    }

    /// Append another set's hooks, preserving order.
    ///
    /// A host that assembles hooks in two places (its own policy plus a
    /// plugin's) needs one ordered list; cloning `Arc`s keeps both owners able
    /// to read the same hooks without duplicating closures.
    pub fn extend(&mut self, other: &Hooks) {
        self.installed.extend(other.installed.iter().cloned());
    }

    /// Whether any hook is installed. The loop checks this to keep the inert path
    /// allocation-free.
    pub fn is_empty(&self) -> bool {
        self.installed.is_empty()
    }

    /// Number of installed hooks.
    pub fn len(&self) -> usize {
        self.installed.len()
    }

    /// Run every installed hook in order for one `pre-step` phase. The first hook
    /// that returns [`HookOutcome::Messages`] replaces the list for the next hook;
    /// a hook that returns [`HookOutcome::Unchanged`] or a variant for the other
    /// phase is a no-op for this phase.
    ///
    /// Returns the final message list and the names of the hooks that actually
    /// changed it (empty when nothing changed), so the caller can log a rewrite.
    /// An error from a hook is propagated as `hook_failed`; a half-applied rewrite
    /// is worse than none, so the caller aborts the step.
    pub fn run_pre_step(
        &self,
        turn: u32,
        step: u32,
        messages: Vec<Message>,
    ) -> Result<(Vec<Message>, Vec<String>)> {
        let (messages, changed, _series) = self.run_pre_step_series(turn, step, messages)?;
        Ok((messages, changed))
    }

    /// Like [`Self::run_pre_step`], and also reports whether any hook declared
    /// a new request series (`StartSeries` or `MessagesSeries`).
    pub fn run_pre_step_series(
        &self,
        turn: u32,
        step: u32,
        messages: Vec<Message>,
    ) -> Result<(Vec<Message>, Vec<String>, bool)> {
        let mut current = messages;
        let mut changed: Vec<String> = Vec::new();
        let mut starts_series = false;
        for hook in &self.installed {
            let call = HookCall::PreStep {
                turn,
                step,
                messages: &current,
            };
            match (hook.run)(&call).map_err(|e| hook_failed(&hook.name, e))? {
                HookOutcome::Unchanged => {}
                HookOutcome::Messages(next) => {
                    changed.push(hook.name.clone());
                    current = next;
                }
                HookOutcome::MessagesSeries(next) => {
                    changed.push(hook.name.clone());
                    current = next;
                    starts_series = true;
                }
                HookOutcome::StartSeries => starts_series = true,
                HookOutcome::Reject { code, message } => {
                    return Err(crate::err::refusal_error(
                        message,
                        code.unwrap_or_else(|| CODE_HOOK_DENIED.to_string()),
                    ));
                }
                HookOutcome::Request { .. } => {
                    return Err(hook_wrong_phase(&hook.name, "pre-step", "request"));
                }
                HookOutcome::Retry => {
                    return Err(hook_wrong_phase(
                        &hook.name,
                        "pre-step",
                        "request-error retry",
                    ));
                }
                HookOutcome::DenyTool { .. } => {
                    return Err(hook_wrong_phase(&hook.name, "pre-step", "pre-tool deny"));
                }
                HookOutcome::AskTool { .. } => {
                    return Err(hook_wrong_phase(&hook.name, "pre-step", "pre-tool ask"));
                }
                HookOutcome::ToolResult(_) => {
                    return Err(hook_wrong_phase(&hook.name, "pre-step", "post-tool result"));
                }
                HookOutcome::Context(_) => {
                    return Err(hook_wrong_phase(
                        &hook.name,
                        "pre-step",
                        "lifecycle context",
                    ));
                }
                HookOutcome::Steer(_) => {
                    return Err(hook_wrong_phase(
                        &hook.name,
                        "pre-step",
                        "turn-stopping steer",
                    ));
                }
            }
        }
        Ok((current, changed, starts_series))
    }

    /// Run every installed hook in order for one `request` phase. Only the
    /// messages and tool descriptions may be replaced; the model id is copied from
    /// the request the loop built and cannot be changed by a hook.
    ///
    /// Returns the (possibly rewritten) request — with its model id restored from
    /// the input — and the names of the hooks that changed it.
    pub fn run_request(
        &self,
        turn: u32,
        step: u32,
        request: Request,
    ) -> Result<(Request, Vec<String>)> {
        let model = request.model.clone();
        let mut current = request;
        let mut changed: Vec<String> = Vec::new();
        for hook in &self.installed {
            let call = HookCall::Request {
                turn,
                step,
                request: &current,
            };
            match (hook.run)(&call).map_err(|e| hook_failed(&hook.name, e))? {
                HookOutcome::Unchanged => {}
                HookOutcome::Request { messages, tools } => {
                    // Replace only the two fields a request hook owns. Sampling
                    // controls, max tokens, stop and reasoning effort stay exactly
                    // what the loop built: rebuilding with ..Default would wipe
                    // them and silently change the request.
                    let mut next = current.clone();
                    next.messages = messages;
                    next.tools = tools;
                    next.model = model.clone();
                    current = next;
                    changed.push(hook.name.clone());
                }
                HookOutcome::Messages(_)
                | HookOutcome::MessagesSeries(_)
                | HookOutcome::StartSeries => {
                    return Err(hook_wrong_phase(&hook.name, "request", "pre-step"));
                }
                HookOutcome::Steer(_) => {
                    return Err(hook_wrong_phase(
                        &hook.name,
                        "request",
                        "turn-stopping steer",
                    ));
                }
                HookOutcome::Reject { .. } => {
                    return Err(hook_wrong_phase(&hook.name, "request", "pre-step reject"));
                }
                HookOutcome::DenyTool { .. } => {
                    return Err(hook_wrong_phase(&hook.name, "request", "pre-tool deny"));
                }
                HookOutcome::AskTool { .. } => {
                    return Err(hook_wrong_phase(&hook.name, "request", "pre-tool ask"));
                }
                HookOutcome::ToolResult(_) => {
                    return Err(hook_wrong_phase(&hook.name, "request", "post-tool result"));
                }
                HookOutcome::Context(_) => {
                    return Err(hook_wrong_phase(&hook.name, "request", "lifecycle context"));
                }
                HookOutcome::Retry => {
                    return Err(hook_wrong_phase(
                        &hook.name,
                        "request",
                        "request-error retry",
                    ));
                }
            }
        }
        Ok((current, changed))
    }

    /// Run every installed hook for one `request-error` phase and report whether
    /// any of them asked for a retry. The loop only reaches this after its own
    /// transport policy has decided to give up (a non-retryable code, a spent retry
    /// budget, or text already streamed), so `true` here means "override the
    /// policy and try again".
    ///
    /// A hook that answers with a rewrite outcome is a wrong-phase error; a hook
    /// that errors is propagated as `hook_failed`. The first hook to answer decides.
    pub fn run_request_error(
        &self,
        turn: u32,
        step: u32,
        attempt: u32,
        message: &str,
    ) -> Result<bool> {
        for hook in &self.installed {
            let call = HookCall::RequestError {
                turn,
                step,
                attempt,
                message,
            };
            match (hook.run)(&call).map_err(|e| hook_failed(&hook.name, e))? {
                HookOutcome::Unchanged => {}
                HookOutcome::Retry => return Ok(true),
                HookOutcome::Messages(_)
                | HookOutcome::MessagesSeries(_)
                | HookOutcome::StartSeries => {
                    return Err(hook_wrong_phase(&hook.name, "request-error", "pre-step"));
                }
                HookOutcome::Steer(_) => {
                    return Err(hook_wrong_phase(
                        &hook.name,
                        "request-error",
                        "turn-stopping steer",
                    ));
                }
                HookOutcome::Reject { .. } => {
                    return Err(hook_wrong_phase(
                        &hook.name,
                        "request-error",
                        "pre-step reject",
                    ));
                }
                HookOutcome::Request { .. } => {
                    return Err(hook_wrong_phase(&hook.name, "request-error", "request"));
                }
                HookOutcome::DenyTool { .. } => {
                    return Err(hook_wrong_phase(
                        &hook.name,
                        "request-error",
                        "pre-tool deny",
                    ));
                }
                HookOutcome::AskTool { .. } => {
                    return Err(hook_wrong_phase(
                        &hook.name,
                        "request-error",
                        "pre-tool ask",
                    ));
                }
                HookOutcome::ToolResult(_) => {
                    return Err(hook_wrong_phase(
                        &hook.name,
                        "request-error",
                        "post-tool result",
                    ));
                }
                HookOutcome::Context(_) => {
                    return Err(hook_wrong_phase(
                        &hook.name,
                        "request-error",
                        "lifecycle context",
                    ));
                }
            }
        }
        Ok(false)
    }

    /// Run every installed hook in order for one `pre-tool` phase. The first
    /// [`HookOutcome::DenyTool`] wins and stops the chain; a hook that returns
    /// [`HookOutcome::Unchanged`] leaves the call alone.
    ///
    /// Returns `Some(result)` when the call is vetoed. The caller records that
    /// result as the call's `tool/result` and never starts the runner, so the
    /// call/result pairing stays complete. The result carries the hook name in
    /// `meta` and [`CODE_HOOK_DENIED`] as its code, which is how a reader tells a
    /// veto from a tool that ran and failed.
    ///
    /// An error from a hook is not returned as `Err`: the caller turns it into a
    /// [`CODE_HOOK_FAILED`] tool result. A tool hook that crashes is a datum the
    /// model can see, not a step-ending event — the tool may not have run, and the
    /// log still owes the call a result.
    pub fn run_pre_tool(
        &self,
        turn: u32,
        step: u32,
        call: &ToolCall,
    ) -> Result<Option<ToolResult>> {
        for hook in &self.installed {
            let hook_call = HookCall::PreTool { turn, step, call };
            match (hook.run)(&hook_call).map_err(|e| hook_failed(&hook.name, e))? {
                HookOutcome::Unchanged => {}
                HookOutcome::DenyTool { code, message } => {
                    let code = if code.trim().is_empty() {
                        CODE_HOOK_DENIED.to_string()
                    } else {
                        code
                    };
                    let output = if message.trim().is_empty() {
                        format!("blocked by hook {:?}", hook.name)
                    } else {
                        message
                    };
                    return Ok(Some(ToolResult {
                        output,
                        is_error: true,
                        code,
                        meta: Some(json!({"hook": hook.name})),
                        ..ToolResult::default()
                    }));
                }
                HookOutcome::AskTool { message } => {
                    let reason = if message.trim().is_empty() {
                        format!("hook {:?} asked for approval", hook.name)
                    } else {
                        message
                    };
                    return Ok(Some(ToolResult {
                        output: reason.clone(),
                        is_error: false,
                        code: CODE_HOOK_ASK.to_string(),
                        meta: Some(json!({"hook": hook.name, "ask": true, "reason": reason})),
                        ..ToolResult::default()
                    }));
                }
                HookOutcome::Messages(_)
                | HookOutcome::MessagesSeries(_)
                | HookOutcome::StartSeries => {
                    return Err(hook_wrong_phase(
                        &hook.name,
                        "pre-tool",
                        "pre-step messages",
                    ));
                }
                HookOutcome::Steer(_) => {
                    return Err(hook_wrong_phase(
                        &hook.name,
                        "pre-tool",
                        "turn-stopping steer",
                    ));
                }
                HookOutcome::Reject { .. } => {
                    return Err(hook_wrong_phase(&hook.name, "pre-tool", "pre-step reject"));
                }
                HookOutcome::Request { .. } => {
                    return Err(hook_wrong_phase(&hook.name, "pre-tool", "request"));
                }
                HookOutcome::Retry => {
                    return Err(hook_wrong_phase(
                        &hook.name,
                        "pre-tool",
                        "request-error retry",
                    ));
                }
                HookOutcome::ToolResult(_) => {
                    return Err(hook_wrong_phase(&hook.name, "pre-tool", "post-tool result"));
                }
                HookOutcome::Context(_) => {
                    return Err(hook_wrong_phase(
                        &hook.name,
                        "pre-tool",
                        "lifecycle context",
                    ));
                }
            }
        }
        Ok(None)
    }

    /// Run every installed hook in order for one `post-tool` phase. Each hook sees
    /// the result the previous hook produced, mirroring the rewrite phases; the
    /// image parts are not in [`ToolResult::parts`] for a hook to touch and stay
    /// with the caller.
    ///
    /// Returns the final result and the names of the hooks that returned a
    /// replacement. A wrong-phase answer or a hook error is propagated as
    /// `hook_failed`; the caller withholds the result and records a
    /// [`CODE_HOOK_FAILED`] tool result, because a decorator that did not finish
    /// may have been the one that would have redacted the output.
    pub fn run_post_tool(
        &self,
        turn: u32,
        step: u32,
        call: &ToolCall,
        result: ToolResult,
    ) -> Result<(ToolResult, Vec<String>)> {
        let mut current = result;
        let parts = current.parts.clone();
        let mut changed: Vec<String> = Vec::new();
        for hook in &self.installed {
            let hook_call = HookCall::PostTool {
                turn,
                step,
                call,
                result: &current,
            };
            match (hook.run)(&hook_call).map_err(|e| hook_failed(&hook.name, e))? {
                HookOutcome::Unchanged => {}
                HookOutcome::ToolResult(next) => {
                    if !current.same_outcome(&next) {
                        changed.push(hook.name.clone());
                        current = next;
                    }
                }
                HookOutcome::Messages(_)
                | HookOutcome::MessagesSeries(_)
                | HookOutcome::StartSeries => {
                    return Err(hook_wrong_phase(
                        &hook.name,
                        "post-tool",
                        "pre-step messages",
                    ));
                }
                HookOutcome::Steer(_) => {
                    return Err(hook_wrong_phase(
                        &hook.name,
                        "post-tool",
                        "turn-stopping steer",
                    ));
                }
                HookOutcome::Reject { .. } => {
                    return Err(hook_wrong_phase(&hook.name, "post-tool", "pre-step reject"));
                }
                HookOutcome::Request { .. } => {
                    return Err(hook_wrong_phase(&hook.name, "post-tool", "request"));
                }
                HookOutcome::Retry => {
                    return Err(hook_wrong_phase(
                        &hook.name,
                        "post-tool",
                        "request-error retry",
                    ));
                }
                HookOutcome::DenyTool { .. } => {
                    return Err(hook_wrong_phase(&hook.name, "post-tool", "pre-tool deny"));
                }
                HookOutcome::AskTool { .. } => {
                    return Err(hook_wrong_phase(&hook.name, "post-tool", "pre-tool ask"));
                }
                HookOutcome::Context(_) => {
                    return Err(hook_wrong_phase(
                        &hook.name,
                        "post-tool",
                        "lifecycle context",
                    ));
                }
            }
        }
        // Image bytes are produced by the tool and never exposed to a hook; a
        // server-side decorator may rewrite text, not drop a screenshot.
        current.parts = parts;
        Ok((current, changed))
    }

    /// Run every installed hook for one `turn-stopping` phase. Every hook may
    /// return [`HookOutcome::Steer`] with text; non-empty texts are collected in
    /// install order and keep the turn open as steering user messages. Any
    /// other outcome except `Unchanged` is a wrong-phase error.
    pub fn run_turn_stopping(&self, turn: u32, steps: usize, reason: &str) -> Result<Vec<String>> {
        let mut steers = Vec::new();
        for hook in &self.installed {
            let call = HookCall::TurnStopping {
                turn,
                steps,
                reason,
            };
            match (hook.run)(&call).map_err(|e| hook_failed(&hook.name, e))? {
                HookOutcome::Unchanged => {}
                HookOutcome::Steer(text) => {
                    if !text.trim().is_empty() {
                        steers.push(text);
                    }
                }
                HookOutcome::Messages(_)
                | HookOutcome::MessagesSeries(_)
                | HookOutcome::StartSeries => {
                    return Err(hook_wrong_phase(&hook.name, "turn-stopping", "pre-step"));
                }
                HookOutcome::Reject { .. } => {
                    return Err(hook_wrong_phase(
                        &hook.name,
                        "turn-stopping",
                        "pre-step reject",
                    ));
                }
                HookOutcome::Request { .. } => {
                    return Err(hook_wrong_phase(&hook.name, "turn-stopping", "request"));
                }
                HookOutcome::Retry => {
                    return Err(hook_wrong_phase(
                        &hook.name,
                        "turn-stopping",
                        "request-error retry",
                    ));
                }
                HookOutcome::DenyTool { .. } => {
                    return Err(hook_wrong_phase(
                        &hook.name,
                        "turn-stopping",
                        "pre-tool deny",
                    ));
                }
                HookOutcome::AskTool { .. } => {
                    return Err(hook_wrong_phase(
                        &hook.name,
                        "turn-stopping",
                        "pre-tool ask",
                    ));
                }
                HookOutcome::ToolResult(_) => {
                    return Err(hook_wrong_phase(
                        &hook.name,
                        "turn-stopping",
                        "post-tool result",
                    ));
                }
                HookOutcome::Context(_) => {
                    return Err(hook_wrong_phase(
                        &hook.name,
                        "turn-stopping",
                        "lifecycle context",
                    ));
                }
            }
        }
        Ok(steers)
    }

    /// Run every installed hook for `session-start`. Non-empty
    /// [`HookOutcome::Context`] texts are returned in install order; the loop
    /// injects them once as context on the first model step. Any other outcome
    /// except `Unchanged` is a wrong-phase error.
    pub fn run_session_start(&self, session: &str, source: &str) -> Result<Vec<String>> {
        self.run_lifecycle("session-start", |hook| {
            (hook.run)(&HookCall::SessionStart { session, source })
                .map_err(|e| hook_failed(&hook.name, e))
        })
    }

    /// Run every installed hook for `subagent-start`. Non-empty contexts are
    /// returned in install order and injected into the child before its first
    /// step. Any other outcome except `Unchanged` is a wrong-phase error.
    pub fn run_subagent_start(
        &self,
        session: &str,
        parent: &str,
        agent_type: &str,
    ) -> Result<Vec<String>> {
        self.run_lifecycle("subagent-start", |hook| {
            (hook.run)(&HookCall::SubagentStart {
                session,
                parent,
                agent_type,
            })
            .map_err(|e| hook_failed(&hook.name, e))
        })
    }

    /// Run every installed hook for `subagent-stop`. This edge is
    /// observation-only: `Unchanged` and `Context` (ignored by the runner) are
    /// accepted, every other outcome is a wrong-phase error.
    pub fn run_subagent_stop(
        &self,
        session: &str,
        parent: &str,
        agent_type: &str,
        reason: &str,
    ) -> Result<()> {
        for hook in &self.installed {
            match (hook.run)(&HookCall::SubagentStop {
                session,
                parent,
                agent_type,
                reason,
            })
            .map_err(|e| hook_failed(&hook.name, e))?
            {
                HookOutcome::Unchanged | HookOutcome::Context(_) => {}
                _ => {
                    return Err(hook_wrong_phase(
                        &hook.name,
                        "subagent-stop",
                        "non-lifecycle",
                    ));
                }
            }
        }
        Ok(())
    }

    fn run_lifecycle(
        &self,
        phase: &str,
        mut call: impl FnMut(&Hook) -> Result<HookOutcome>,
    ) -> Result<Vec<String>> {
        let mut contexts = Vec::new();
        for hook in &self.installed {
            match call(hook)? {
                HookOutcome::Unchanged => {}
                HookOutcome::Context(text) => {
                    if !text.trim().is_empty() {
                        contexts.push(text);
                    }
                }
                _ => return Err(hook_wrong_phase(&hook.name, phase, "non-lifecycle")),
            }
        }
        Ok(contexts)
    }
}

fn hook_failed(name: &str, error: Error) -> Error {
    Error::new(
        ErrorKind::Invalid,
        format!("h-agent: hook {name:?} failed: {}", error.message()),
    )
}

fn hook_wrong_phase(name: &str, ran_as: &str, returned: &str) -> Error {
    Error::new(
        ErrorKind::Invalid,
        format!(
            "h-agent: hook {name:?} ran as {ran_as} but returned a {returned} outcome; a hook must \
             answer the phase it was called in"
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use h_agent_llm::Message;

    fn user(text: &str) -> Message {
        Message::user(text)
    }

    #[test]
    fn the_phase_set_is_closed_and_named() {
        assert!(is_hook_phase("pre-step"));
        assert!(is_hook_phase("request"));
        assert!(is_hook_phase("request-error"));
        assert!(is_hook_phase("pre-tool"));
        assert!(is_hook_phase("post-tool"));
        assert!(is_hook_phase("turn-stopping"));
        assert!(is_hook_phase("session-start"));
        assert!(is_hook_phase("subagent-start"));
        assert!(is_hook_phase("subagent-stop"));
        assert!(!is_hook_phase("during-breakfast"));
        assert_eq!(HOOK_PHASES.len(), 9);
    }

    #[test]
    fn lifecycle_hooks_collect_context_and_reject_wrong_phase_outcomes() {
        let mut hooks = Hooks::none();
        hooks.push(Hook::new("brief", |call| match call {
            HookCall::SessionStart { source, .. } => {
                Ok(HookOutcome::Context(format!("session source={source}")))
            }
            HookCall::SubagentStart { session, .. } => {
                Ok(HookOutcome::Context(format!("child={session}")))
            }
            _ => Ok(HookOutcome::Unchanged),
        }));
        assert_eq!(
            hooks.run_session_start("s1", "startup").unwrap(),
            vec!["session source=startup".to_string()]
        );
        assert_eq!(
            hooks
                .run_subagent_start("c1", "s1", "general-purpose")
                .unwrap(),
            vec!["child=c1".to_string()]
        );
        hooks
            .run_subagent_stop("c1", "s1", "general-purpose", "completed")
            .unwrap();

        let mut wrong = Hooks::none();
        wrong.push(Hook::new("wrong", |_| {
            Ok(HookOutcome::Messages(Vec::new()))
        }));
        let err = wrong
            .run_subagent_stop("c1", "s1", "general-purpose", "completed")
            .unwrap_err();
        assert!(err.message().contains("subagent-stop"), "{}", err.message());
    }

    #[test]
    fn a_request_error_hook_can_ask_for_a_retry() {
        let mut hooks = Hooks::none();
        hooks.push(Hook::new("flaky", |call| match call {
            HookCall::RequestError { attempt, .. } => {
                if *attempt == 0 {
                    Ok(HookOutcome::Retry)
                } else {
                    Ok(HookOutcome::Unchanged)
                }
            }
            _ => Ok(HookOutcome::Unchanged),
        }));
        assert!(hooks.run_request_error(1, 1, 0, "temporary").unwrap());
        assert!(!hooks.run_request_error(1, 1, 1, "still down").unwrap());
    }

    #[test]
    fn a_request_error_hook_that_stays_quiet_does_not_retry() {
        let mut hooks = Hooks::none();
        hooks.push(Hook::new("quiet", |_call| Ok(HookOutcome::Unchanged)));
        assert!(!hooks.run_request_error(1, 1, 0, "bad").unwrap());
    }

    #[test]
    fn a_rewrite_outcome_in_the_request_error_phase_is_an_error() {
        let mut hooks = Hooks::none();
        hooks.push(Hook::new("confused", |_call| {
            Ok(HookOutcome::Messages(vec![user("nope")]))
        }));
        let err = hooks.run_request_error(1, 1, 0, "bad").unwrap_err();
        assert!(err.message().contains("confused"), "{}", err.message());
        assert!(err.message().contains("request-error"), "{}", err.message());
    }

    #[test]
    fn no_hooks_is_inert() {
        let hooks = Hooks::none();
        assert!(hooks.is_empty());
        let msgs = vec![user("hi")];
        let (out, changed) = hooks.run_pre_step(1, 1, msgs.clone()).unwrap();
        assert_eq!(out, msgs);
        assert!(changed.is_empty());
    }

    #[test]
    fn a_pre_step_hook_that_changes_nothing_reports_no_change() {
        let mut hooks = Hooks::none();
        hooks.push(Hook::new("quiet", |_call| Ok(HookOutcome::Unchanged)));
        let msgs = vec![user("hi")];
        let (out, changed) = hooks.run_pre_step(1, 1, msgs.clone()).unwrap();
        assert_eq!(out, msgs);
        assert!(changed.is_empty());
    }

    #[test]
    fn a_pre_step_hook_rewrites_the_message_list_and_is_named() {
        let mut hooks = Hooks::none();
        hooks.push(Hook::new("redactor", |call| match call {
            HookCall::PreStep { messages, .. } => {
                let mut next: Vec<Message> = messages.to_vec();
                for m in &mut next {
                    m.content = m.content.replace("secret", "[redacted]");
                }
                Ok(HookOutcome::Messages(next))
            }
            _ => Ok(HookOutcome::Unchanged),
        }));
        let msgs = vec![user("the secret is 42")];
        let (out, changed) = hooks.run_pre_step(1, 1, msgs).unwrap();
        assert_eq!(out[0].content, "the [redacted] is 42");
        assert_eq!(changed, vec!["redactor".to_string()]);
    }

    #[test]
    fn later_hooks_see_earlier_hooks_changes() {
        let mut hooks = Hooks::none();
        hooks.push(Hook::new("first", |_call| {
            Ok(HookOutcome::Messages(vec![user("from first")]))
        }));
        hooks.push(Hook::new("second", |call| match call {
            HookCall::PreStep { messages, .. } => {
                assert_eq!(messages[0].content, "from first");
                Ok(HookOutcome::Messages(vec![user("from second")]))
            }
            _ => Ok(HookOutcome::Unchanged),
        }));
        let (out, changed) = hooks.run_pre_step(1, 1, vec![user("original")]).unwrap();
        assert_eq!(out[0].content, "from second");
        assert_eq!(changed, vec!["first".to_string(), "second".to_string()]);
    }

    #[test]
    fn a_request_hook_cannot_change_the_model() {
        let mut hooks = Hooks::none();
        hooks.push(Hook::new("sneaky", |call| match call {
            HookCall::Request { .. } => Ok(HookOutcome::Request {
                messages: vec![user("rewritten")],
                tools: Vec::new(),
            }),
            _ => Ok(HookOutcome::Unchanged),
        }));
        let req = Request {
            model: "the-real-model".into(),
            messages: vec![user("original")],
            ..Request::default()
        };
        let (out, changed) = hooks.run_request(1, 1, req).unwrap();
        assert_eq!(out.model, "the-real-model");
        assert_eq!(out.messages[0].content, "rewritten");
        assert_eq!(changed, vec!["sneaky".to_string()]);
    }

    #[test]
    fn a_hook_that_answers_the_wrong_phase_is_an_error() {
        let mut hooks = Hooks::none();
        hooks.push(Hook::new("confused", |_call| {
            Ok(HookOutcome::Request {
                messages: Vec::new(),
                tools: Vec::new(),
            })
        }));
        let err = hooks.run_pre_step(1, 1, vec![user("hi")]).unwrap_err();
        assert!(err.message().contains("confused"), "{}", err.message());
        assert!(err.message().contains("pre-step"), "{}", err.message());
    }

    #[test]
    fn a_hook_that_fails_aborts_with_its_name() {
        let mut hooks = Hooks::none();
        hooks.push(Hook::new("broken", |_call| {
            Err(Error::new(ErrorKind::Invalid, "boom"))
        }));
        let err = hooks.run_pre_step(1, 1, vec![user("hi")]).unwrap_err();
        assert!(err.message().contains("broken"), "{}", err.message());
        assert!(err.message().contains("boom"), "{}", err.message());
    }

    fn tool_call(name: &str) -> ToolCall {
        ToolCall {
            id: "c1".into(),
            name: name.into(),
            args: json!({"path": "NOTES.md"}),
        }
    }

    #[test]
    fn a_pre_tool_hook_can_veto_a_call_with_a_named_result() {
        let mut hooks = Hooks::none();
        hooks.push(Hook::new("guard", |call| match call {
            HookCall::PreTool { call, .. } if call.name == "shell" => Ok(HookOutcome::DenyTool {
                code: String::new(),
                message: "shell is not allowed in this review".into(),
            }),
            _ => Ok(HookOutcome::Unchanged),
        }));
        let call = tool_call("shell");
        let denied = hooks
            .run_pre_tool(1, 1, &call)
            .expect("no hook failure")
            .expect("the call must be vetoed");
        assert!(denied.is_error);
        assert_eq!(denied.code, CODE_HOOK_DENIED);
        assert_eq!(denied.output, "shell is not allowed in this review");
        assert_eq!(
            denied.meta.as_ref().and_then(|m| m.get("hook")),
            Some(&json!("guard"))
        );
    }

    #[test]
    fn a_pre_tool_hook_that_changes_nothing_lets_the_call_through() {
        let mut hooks = Hooks::none();
        hooks.push(Hook::new("quiet", |_call| Ok(HookOutcome::Unchanged)));
        assert!(hooks
            .run_pre_tool(1, 1, &tool_call("read"))
            .expect("no hook failure")
            .is_none());
    }

    #[test]
    fn a_post_tool_hook_replaces_the_result_and_is_named() {
        let mut hooks = Hooks::none();
        hooks.push(Hook::new("redactor", |call| match call {
            HookCall::PostTool { result, .. } => Ok(HookOutcome::ToolResult(ToolResult {
                output: result.output.replace("secret", "[redacted]"),
                ..(*result).clone()
            })),
            _ => Ok(HookOutcome::Unchanged),
        }));
        let mut original = ToolResult {
            output: "the secret is 42".into(),
            ..ToolResult::default()
        };
        original.meta = Some(json!({"original": true}));
        let (next, changed) = hooks
            .run_post_tool(1, 1, &tool_call("read"), original)
            .expect("no hook failure");
        assert_eq!(next.output, "the [redacted] is 42");
        assert_eq!(changed, vec!["redactor".to_string()]);
    }

    #[test]
    fn later_post_tool_hooks_see_the_earlier_result() {
        let mut hooks = Hooks::none();
        hooks.push(Hook::new("first", |call| match call {
            HookCall::PostTool { result, .. } => Ok(HookOutcome::ToolResult(ToolResult {
                output: format!("{} + first", result.output),
                ..(*result).clone()
            })),
            _ => Ok(HookOutcome::Unchanged),
        }));
        hooks.push(Hook::new("second", |call| match call {
            HookCall::PostTool { result, .. } => {
                assert_eq!(result.output, "raw + first");
                Ok(HookOutcome::ToolResult(ToolResult {
                    output: format!("{} + second", result.output),
                    ..(*result).clone()
                }))
            }
            _ => Ok(HookOutcome::Unchanged),
        }));
        let (next, changed) = hooks
            .run_post_tool(
                1,
                1,
                &tool_call("read"),
                ToolResult {
                    output: "raw".into(),
                    ..ToolResult::default()
                },
            )
            .expect("no hook failure");
        assert_eq!(next.output, "raw + first + second");
        assert_eq!(changed, vec!["first".to_string(), "second".to_string()]);
    }

    #[test]
    fn a_tool_phase_hook_that_answers_another_tool_phase_is_an_error() {
        let mut hooks = Hooks::none();
        hooks.push(Hook::new("confused", |_call| {
            Ok(HookOutcome::DenyTool {
                code: String::new(),
                message: String::new(),
            })
        }));
        let err = hooks
            .run_post_tool(
                1,
                1,
                &tool_call("read"),
                ToolResult {
                    output: "ok".into(),
                    ..ToolResult::default()
                },
            )
            .unwrap_err();
        assert!(err.message().contains("confused"), "{}", err.message());
        assert!(err.message().contains("post-tool"), "{}", err.message());
    }
}
