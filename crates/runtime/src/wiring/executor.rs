//! The tool runner and diagnostic logger the wiring hands to the agent loop.
//!
//! `ExecutorRunner` is the narrow adapter between the frozen `Executor` and the
//! agent's `ToolRunner`; `NoteLogger` collects MCP and subagent diagnostics so a
//! caller can print them without this module capturing a process's stderr.

use std::sync::{Arc, Mutex};

use agent_evolution_config::Config;
use agent_evolution_llm::ToolSpec;
use agent_evolution_tool::{is_edit_tool, Call, Executor, Registry};
use serde_json::Value;

use super::Notes;

/// A logger that collects diagnostics for the caller to print. Both
/// `agent-evolution-mcp` and `agent-evolution-subagent` define their own narrow `Logger` trait on
/// purpose (neither may depend on a CLI type), so this implements both.
#[derive(Clone, Default)]
pub struct NoteLogger {
    notes: Arc<Mutex<Vec<String>>>,
}

impl NoteLogger {
    pub fn take(&self) -> Notes {
        match self.notes.lock() {
            Ok(mut notes) => std::mem::take(&mut *notes),
            Err(poisoned) => std::mem::take(&mut *poisoned.into_inner()),
        }
    }

    fn push(&self, level: &str, message: &str) {
        if let Ok(mut notes) = self.notes.lock() {
            notes.push(format!("{level}: {message}"));
        }
    }
}

impl agent_evolution_mcp::Logger for NoteLogger {
    fn debug(&self, message: &str) {
        // Debug output is protocol chatter; it is only interesting when
        // something is wrong, and then the warning says so.
        let _ = message;
    }

    fn warn(&self, message: &str) {
        self.push("mcp", message);
    }
}

impl agent_evolution_subagent::Logger for NoteLogger {
    fn info(&self, message: &str) {
        self.push("subagent", message);
    }

    fn warn(&self, message: &str) {
        self.push("subagent", message);
    }

    fn error(&self, message: &str) {
        self.push("subagent", message);
    }
}

/// Wires the frozen `Executor` into the agent's `ToolRunner` boundary.
pub(super) struct ExecutorRunner {
    pub(super) executor: Executor,
    /// `Some(only)` when the parent opted into auto verify and its registry
    /// actually carries `verify`. A subagent tool adapter reads this through
    /// `ToolRunner::auto_verify` and runs it only when the child's filtered tool
    /// list also advertises `verify`.
    pub(super) auto_verify: Option<String>,
}

impl agent_evolution_agent::ToolRunner for ExecutorRunner {
    fn specs(&self) -> Vec<ToolSpec> {
        self.executor.specs()
    }

    fn parallel_safe(&self, name: &str) -> bool {
        self.executor.parallel_safe(name)
    }

    fn auto_verify(&self) -> Option<String> {
        self.auto_verify.clone()
    }

    fn run(
        &self,
        call: agent_evolution_llm::ToolCall,
    ) -> agent_evolution_core::Result<agent_evolution_agent::ToolResult> {
        let input = Call::from_tool_call(&call, self.executor.workspace());
        let mut out = self.executor.run(input);
        self.verify_after_edit(&call, &mut out);
        Ok(agent_result(out))
    }

    fn execute_batch(
        &self,
        calls: &[agent_evolution_llm::ToolCall],
        max_parallel: usize,
    ) -> Vec<agent_evolution_core::Result<agent_evolution_agent::ToolResult>> {
        // A batch group is read-only by construction, but this adapter owns the
        // auto-verify behaviour, so a single call or a group containing an edit
        // goes through `run` and cannot skip it.
        if calls.len() <= 1 || calls.iter().any(|call| is_edit_tool(&call.name)) {
            return calls.iter().cloned().map(|call| self.run(call)).collect();
        }
        let inputs = calls
            .iter()
            .map(|call| Call::from_tool_call(call, self.executor.workspace()))
            .collect();
        self.executor
            .run_batch(inputs, max_parallel)
            .into_iter()
            .map(|out| Ok(agent_result(out)))
            .collect()
    }

    fn run_in(
        &self,
        call: agent_evolution_llm::ToolCall,
        workspace: &str,
    ) -> agent_evolution_core::Result<agent_evolution_agent::ToolResult> {
        let input = Call::from_tool_call(&call, workspace);
        Ok(agent_result(
            self.executor
                .with_workspace(workspace.to_string())
                .run(input),
        ))
    }

    fn run_in_preapproved(
        &self,
        call: agent_evolution_llm::ToolCall,
        workspace: &str,
        approved_escalation: bool,
    ) -> agent_evolution_core::Result<agent_evolution_agent::ToolResult> {
        let input = Call::from_tool_call(&call, workspace);
        let executor = self.executor.with_workspace(workspace.to_string());
        let executor = if approved_escalation {
            executor.with_preapproved_asks_and_escalation()
        } else {
            executor.with_preapproved_asks()
        };
        Ok(agent_result(executor.run(input)))
    }
}

impl ExecutorRunner {
    /// Run `verify` after a successful edit and fold the answer into the result.
    ///
    /// This is the behaviour `chat` has always had, moved here so a façade host
    /// gets it from `Runtime::runner()` instead of from an adapter it would have
    /// to write. *When* to run — the turn opted in, the call was an edit, the
    /// edit succeeded — is decided here; *how* the answer folds into the result
    /// is `agent_evolution_tool::Result::with_auto_verify`, because the subagent
    /// and team runners apply the same contract and it must not drift.
    fn verify_after_edit(
        &self,
        call: &agent_evolution_llm::ToolCall,
        result: &mut agent_evolution_tool::Result,
    ) {
        let Some(only) = &self.auto_verify else {
            return;
        };
        if result.is_error || !is_edit_tool(&call.name) {
            return;
        }
        let verify = self.executor.run(Call::new(
            format!("{}#verify", call.id),
            "verify",
            serde_json::json!({ "only": only }),
            self.executor.workspace(),
        ));
        let previous = std::mem::take(result);
        *result = previous.with_auto_verify(verify);
    }
}

/// The auto-verify group a subagent/team runner should expose. The child only
/// runs it when its own filtered tool list advertises `verify`; this function
/// decides whether the parent has both the opt-in and the tool at all.
pub(super) fn auto_verify_group(registry: &Registry, cfg: &Config) -> Option<String> {
    if !cfg.verify.after_edit {
        return None;
    }
    registry
        .specs()
        .iter()
        .any(|spec| spec.name == "verify")
        .then(|| cfg.verify.only.clone())
}

pub(super) fn agent_result(out: agent_evolution_tool::Result) -> agent_evolution_agent::ToolResult {
    agent_evolution_agent::ToolResult {
        output: out.output,
        is_error: out.is_error,
        code: out.code,
        truncated: out.truncated,
        meta: if out.meta.is_empty() {
            None
        } else {
            Some(Value::Object(out.meta))
        },
        parts: out.parts,
    }
}
