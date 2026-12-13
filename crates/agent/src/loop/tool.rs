//! Consumer-owned hooks the agent loop needs, kept here so `agent-evolution-agent` never
//! depends on the tool crate (which lands in a later wave).
//!
//! The W3 tool crate implements [`ToolExecutor`]; until then a test fake or an
//! embedding application supplies it. [`EventLog`] is the narrow slice of a
//! session store the loop writes through — the log stays the single source of
//! truth (invariant I1) because history is always re-projected from it.

use std::sync::Arc;

use agent_evolution_core::Event;
use agent_evolution_llm::{ContentPart, ToolCall, ToolSpec};

/// The tools a step is allowed to show and run.
///
/// `ToolCatalog` is evidence, not a claim: every spec in it is a tool the
/// executor can actually run in this step. A caller may narrow it (plan mode,
/// workbench, a before-request hook); the agent loop turns the narrowed catalog
/// into one [`ToolAdmission`] and uses that same object for dispatch, so a
/// model cannot learn about a tool that the executor will then refuse.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ToolCatalog {
    specs: Vec<ToolSpec>,
    names: Vec<String>,
}

impl ToolCatalog {
    pub fn new(specs: Vec<ToolSpec>) -> Self {
        let names = specs.iter().map(|spec| spec.name.clone()).collect();
        Self { specs, names }
    }

    pub fn specs(&self) -> &[ToolSpec] {
        &self.specs
    }

    pub fn names(&self) -> &[String] {
        &self.names
    }

    pub fn is_empty(&self) -> bool {
        self.specs.is_empty()
    }

    pub fn knows(&self, name: &str) -> bool {
        self.names.iter().any(|known| known == name)
    }

    /// Keep only the tools this step may advertise. The name list is rebuilt
    /// from the survivors, because a stale name list would admit a call that
    /// is no longer in the request.
    pub fn retain<F>(&mut self, mut keep: F)
    where
        F: FnMut(&ToolSpec) -> bool,
    {
        self.specs.retain(|spec| keep(spec));
        self.names = self.specs.iter().map(|spec| spec.name.clone()).collect();
    }
}

/// One step's resolved tools: the catalog the request advertises and the
/// executor that may run it.
///
/// This is the DSH `ResolvedToolSet` shape without its plugin machinery. The
/// loop builds one per step from the final request, so a hook that adds or
/// removes a schema changes both what the model sees and what dispatch admits.
#[derive(Clone)]
pub struct ToolAdmission {
    executor: Arc<dyn ToolExecutor>,
    catalog: ToolCatalog,
}

impl ToolAdmission {
    pub fn new(executor: Arc<dyn ToolExecutor>, catalog: ToolCatalog) -> Self {
        Self { executor, catalog }
    }

    pub fn catalog(&self) -> &ToolCatalog {
        &self.catalog
    }

    pub fn executor(&self) -> &dyn ToolExecutor {
        self.executor.as_ref()
    }

    pub fn knows(&self, name: &str) -> bool {
        self.catalog.knows(name)
    }

    pub fn parallel_safe(&self, name: &str) -> bool {
        self.executor.parallel_safe(name)
    }

    /// Run one call admitted by this step. A name outside the catalog is a
    /// refusal, not a dispatch: the model was not offered it, so a runner that
    /// happens to know the name must not be reachable through a stale call.
    pub fn execute(&self, call: ToolCall) -> agent_evolution_core::Result<ToolResult> {
        if !self.knows(&call.name) {
            return Ok(unadvertised_tool(&call.name, &self.catalog));
        }
        self.executor.execute(call)
    }
}

fn unadvertised_tool(name: &str, catalog: &ToolCatalog) -> ToolResult {
    let offered = if catalog.names().is_empty() {
        "none".to_string()
    } else {
        catalog.names().join(", ")
    };
    ToolResult {
        output: format!("unknown tool \"{name}\": this step advertised only {offered}"),
        is_error: true,
        code: "unknown_tool".to_string(),
        truncated: false,
        meta: None,
        parts: Vec::new(),
    }
}

/// One tool invocation's outcome, in the loop's own vocabulary.
#[derive(Debug, Clone, Default)]
pub struct ToolResult {
    /// Text returned to the model as the tool message.
    pub output: String,
    /// Whether the tool considers this a failure (drives `tool/result.ok`).
    pub is_error: bool,
    /// Stable machine code, e.g. `denied`, `timeout`, `cancelled`.
    pub code: String,
    /// Whether the tool already clipped its output to the cap.
    pub truncated: bool,
    /// Optional structured details (recorded on `tool/result.meta`).
    pub meta: Option<serde_json::Value>,
    /// Bytes that cannot travel in a tool message. The chat-completions
    /// protocol only accepts text there, so the loop forwards these on the
    /// next user turn; nothing here is ever written to the event log.
    pub parts: Vec<ContentPart>,
}

/// Runs the tools advertised by [`ToolCatalog`]. Implemented by the tool crate
/// or an embedding application; owned here so the agent crate has no upward
/// dependency.
///
/// `describe` and `execute` are the boundary. `specs` and `run` stay as the
/// low-level primitives so existing runners do not need to change; the default
/// implementations make the two views agree.
pub trait ToolExecutor: Send + Sync {
    fn specs(&self) -> Vec<ToolSpec>;
    fn run(&self, call: ToolCall) -> agent_evolution_core::Result<ToolResult>;

    /// What this executor is willing to advertise right now.
    fn describe(&self) -> ToolCatalog {
        ToolCatalog::new(self.specs())
    }

    /// Run one call. The default keeps the historical runner contract; an
    /// executor that owns a batch pipeline may override this.
    fn execute(&self, call: ToolCall) -> agent_evolution_core::Result<ToolResult> {
        self.run(call)
    }

    /// Run the same call against a different workspace. A runner that can
    /// retarget file tools must override this; the default keeps the historical
    /// single-workspace behaviour for runners whose tools cannot move.
    ///
    /// Subagents use this: the child owns a git worktree, and a parent-owned
    /// `fs_write` must write there, not into the parent's tree.
    fn run_in(&self, call: ToolCall, _workspace: &str) -> agent_evolution_core::Result<ToolResult> {
        self.run(call)
    }

    /// Run the same call against a different workspace, after its
    /// policy/approval gate has already been passed by an outer executor. A
    /// runner that owns a second policy gate should promote `Ask` to `Allow`
    /// while keeping `Deny`: the work is already approved, but a deny still has
    /// to deny. `approved_escalation` carries the outer gate's explicit
    /// `escalate:true` consent; without it a second runner would ask for the
    /// same boundary again or reject the already-approved path.
    ///
    /// The default is the ordinary call. Only adapters that can prove an outer
    /// gate exists should call this.
    fn run_in_preapproved(
        &self,
        call: ToolCall,
        workspace: &str,
        _approved_escalation: bool,
    ) -> agent_evolution_core::Result<ToolResult> {
        self.run_in(call, workspace)
    }

    /// The verify group this runner wants run after a successful edit, when the
    /// embedding application opted into `verify.afterEdit`. `None` is the
    /// honest default for a runner that owns no verify tool. The child tool
    /// adapter asks this instead of guessing from a parent config it cannot see.
    fn auto_verify(&self) -> Option<String> {
        None
    }

    /// Whether `run` may be called concurrently with another call from the same
    /// step that also answers `true`.
    ///
    /// Defaults to `false` because that is the only honest default: a runner
    /// that has not been told otherwise cannot promise that two of its tools
    /// will not observe each other's half-finished work. The loop treats a
    /// `false` call as a barrier — it runs alone, in call order, exactly as
    /// every call did before this method existed.
    fn parallel_safe(&self, _name: &str) -> bool {
        false
    }
}

/// The historical name for [`ToolExecutor`]. Existing runners and callers can
/// keep implementing `ToolRunner`; new code should use the boundary name.
pub use ToolExecutor as ToolRunner;

/// The slice of a session store the agent appends events to and reads identity
/// from. The real `agent_evolution_session::Store` satisfies it; tests use the same type
/// so the loop is exercised against a real append-only log.
pub trait EventLog: Send + Sync {
    fn append(&self, event: &Event) -> agent_evolution_core::Result<u64>;
    fn last_seq(&self) -> u64;
    /// Force everything appended so far onto the device.
    ///
    /// The loop calls this once per turn, after `turn/end`. The store groups
    /// its flushes, so this call is what turns "the turn is over" into "the
    /// turn survives a power cut". A log with no device behind it says "done"
    /// and means it.
    fn sync(&self) -> agent_evolution_core::Result<()> {
        Ok(())
    }
    /// Read every event back, so history can be re-projected from the log
    /// every turn (invariant I1) without opening a second file handle.
    fn read_all(&self) -> agent_evolution_core::Result<Vec<Event>>;

    /// Read only what was appended after byte `offset`, and return the position
    /// just past the last complete line read.
    ///
    /// `Ok(None)` means this log cannot report byte positions, which is the
    /// honest answer for an in-memory double; the loop then folds from scratch
    /// rather than pretending it has a cursor. The default implementation is
    /// exactly that: read everything, hand it over, say "no cursor".
    fn read_after(
        &self,
        offset: u64,
        f: &mut dyn FnMut(&Event) -> agent_evolution_core::Result<()>,
    ) -> agent_evolution_core::Result<Option<u64>> {
        let _ = offset;
        for event in self.read_all()? {
            f(&event)?;
        }
        Ok(None)
    }

    /// Byte position just past the last complete line, when the log knows one.
    ///
    /// This is the cheap starting point for a resident cursor: it avoids a
    /// full replay just to learn where the tail begins. A log that cannot
    /// report byte positions says `None`, and callers fall back to a full fold.
    fn tail_offset(&self) -> agent_evolution_core::Result<Option<u64>> {
        Ok(None)
    }
}

impl EventLog for agent_evolution_session::Store {
    fn append(&self, event: &Event) -> agent_evolution_core::Result<u64> {
        agent_evolution_session::Store::append(self, event)
    }
    fn last_seq(&self) -> u64 {
        agent_evolution_session::Store::last_seq(self)
    }
    fn sync(&self) -> agent_evolution_core::Result<()> {
        agent_evolution_session::Store::sync(self)
    }
    fn read_all(&self) -> agent_evolution_core::Result<Vec<Event>> {
        let mut events = Vec::new();
        self.read_from(0, |e| {
            events.push(e.clone());
            Ok(())
        })?;
        Ok(events)
    }
    fn read_after(
        &self,
        offset: u64,
        f: &mut dyn FnMut(&Event) -> agent_evolution_core::Result<()>,
    ) -> agent_evolution_core::Result<Option<u64>> {
        agent_evolution_session::Store::read_after(self, offset, f).map(Some)
    }
    fn tail_offset(&self) -> agent_evolution_core::Result<Option<u64>> {
        agent_evolution_session::Store::tail_offset(self).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn spec(name: &str) -> ToolSpec {
        ToolSpec {
            name: name.to_string(),
            description: String::new(),
            schema: json!({"type": "object", "properties": {}}),
        }
    }

    struct Echo;

    impl ToolExecutor for Echo {
        fn specs(&self) -> Vec<ToolSpec> {
            vec![spec("read")]
        }

        fn run(&self, call: ToolCall) -> agent_evolution_core::Result<ToolResult> {
            Ok(ToolResult {
                output: format!("ran {}", call.name),
                ..ToolResult::default()
            })
        }
    }

    #[test]
    fn retain_rebuilds_the_admitted_names() {
        let mut catalog = ToolCatalog::new(vec![spec("read"), spec("write")]);
        catalog.retain(|tool| tool.name == "read");
        assert_eq!(catalog.names().len(), 1);
        assert_eq!(catalog.names()[0].as_str(), "read");
        assert!(catalog.knows("read"));
        assert!(!catalog.knows("write"));
    }

    #[test]
    fn admission_refuses_a_tool_the_step_did_not_advertise() {
        let executor: Arc<dyn ToolExecutor> = Arc::new(Echo);
        let admission = ToolAdmission::new(Arc::clone(&executor), executor.describe());
        let call = ToolCall {
            id: "call-1".into(),
            name: "write".into(),
            args: json!({}),
        };
        let result = admission.execute(call).expect("admission is local");
        assert!(result.is_error);
        assert_eq!(result.code, "unknown_tool");
        assert!(result.output.contains("read"));
    }

    #[test]
    fn admission_dispatches_an_advertised_tool() {
        let executor: Arc<dyn ToolExecutor> = Arc::new(Echo);
        let admission = ToolAdmission::new(Arc::clone(&executor), executor.describe());
        let result = admission
            .execute(ToolCall {
                id: "call-1".into(),
                name: "read".into(),
                args: json!({}),
            })
            .expect("admission is local");
        assert!(!result.is_error);
        assert_eq!(result.output, "ran read");
    }
}
