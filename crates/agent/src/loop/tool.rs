//! Consumer-owned hooks the agent loop needs, kept here so `h-agent-agent` never
//! depends on the tool crate. The boundary is this trait, not an import.
//!
//! The runtime supplies [`ToolExecutor`] in production; tests use fakes. [`EventLog`] is
//! the narrow slice of a session store the loop writes through — the log stays the single
//! source of truth (invariant I1) because history is always re-projected from it.

use std::sync::Arc;

use h_agent_core::{Error, ErrorKind, Event, Result};
use h_agent_llm::{ContentPart, ToolCall, ToolSpec};

/// A tool call whose execution errored without a trustworthy outcome. A
/// result pair is still written so later history stays well-formed, and the
/// model is told to verify side effects before retrying.
pub const CODE_TOOL_OUTCOME_UNKNOWN: &str = "tool_outcome_unknown";

/// A tool call the loop never dispatched (for example after an earlier call
/// in the same step failed before the batch could finish). The pair is written
/// so the model can retry it safely.
pub const CODE_TOOL_NOT_STARTED: &str = "tool_not_started";

/// A streamed tool call that was cancelled before the loop dispatched it. A
/// synthetic call/result pair closes the history without pretending it ran.
pub const CODE_ABORTED_BEFORE_DISPATCH: &str = "aborted_before_dispatch";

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

    /// The exact definition advertised for `name`, if this step advertised it.
    /// A caller that needs to detect a replaced schema compares the whole
    /// definition, not just the name: a tool can keep its name and change
    /// arguments, and that is still a different promise to the model.
    pub fn spec(&self, name: &str) -> Option<&ToolSpec> {
        self.specs.iter().find(|spec| spec.name == name)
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
    hooks_in_executor: bool,
}

impl ToolAdmission {
    pub fn new(executor: Arc<dyn ToolExecutor>, catalog: ToolCatalog) -> Self {
        Self {
            executor,
            catalog,
            hooks_in_executor: false,
        }
    }

    pub fn catalog(&self) -> &ToolCatalog {
        &self.catalog
    }

    pub fn executor(&self) -> &dyn ToolExecutor {
        self.executor.as_ref()
    }

    /// Whether pre-tool/post-tool hooks run inside the executor (covering nested
    /// `batch` and `run_script` calls) rather than in the loop around the top
    /// level call only. Runners that cannot wrap nested calls return `false`.
    pub fn hooks_in_executor(&self) -> bool {
        self.hooks_in_executor
    }

    /// Ask the runner to wrap every individual call with `interceptor`. A runner
    /// that cannot wrap nested calls returns `false` and the loop keeps its
    /// top-level fallback (and refuses aggregation tools while hooks exist).
    pub fn with_interceptor(mut self, interceptor: Arc<dyn ToolInterceptor>) -> Self {
        if let Some(executor) = self.executor.with_tool_interceptor(interceptor) {
            self.executor = executor;
            self.hooks_in_executor = true;
        }
        self
    }

    pub fn knows(&self, name: &str) -> bool {
        self.catalog.knows(name)
    }

    /// Has the executor replaced this tool's definition since the step froze
    /// it? A vanished tool counts as changed: the model was promised a tool
    /// that can no longer be run under the same contract.
    fn spec_changed(&self, name: &str) -> bool {
        match self.catalog.spec(name) {
            Some(frozen) => match self.executor.spec(name) {
                Some(current) => current != *frozen,
                None => true,
            },
            None => false,
        }
    }

    fn admits(&self, name: &str) -> bool {
        self.knows(name) && !self.spec_changed(name)
    }

    pub fn parallel_safe(&self, name: &str) -> bool {
        self.admits(name) && self.executor.parallel_safe(name)
    }

    /// Run one call admitted by this step. A name outside the catalog is a
    /// refusal, not a dispatch: the model was not offered it, so a runner that
    /// happens to know the name must not be reachable through a stale call.
    pub fn execute(&self, call: ToolCall) -> Result<ToolResult> {
        if !self.knows(&call.name) {
            return Ok(unadvertised_tool(&call.name, &self.catalog));
        }
        if self.spec_changed(&call.name) {
            return Ok(changed_tool(&call.name, &self.catalog));
        }
        self.executor.execute(call)
    }

    /// Where the parallel run starting at `start` ends.
    ///
    /// A non-safe call is a barrier by itself; consecutive safe calls form one
    /// group. This lives here because it is a property of the tools, not of the
    /// transcript loop. The caller still decides which calls reach the group
    /// (plan mode, repeat guard, hooks); this only answers the scheduling
    /// question for calls that are already allowed to run.
    pub fn batch_end(&self, calls: &[ToolCall], start: usize) -> usize {
        if start >= calls.len() {
            return start;
        }
        if !self.parallel_safe(&calls[start].name) {
            return start + 1;
        }
        let mut end = start + 1;
        while end < calls.len() && self.parallel_safe(&calls[end].name) {
            end += 1;
        }
        end
    }

    /// Run one contiguous group and return results in call order.
    ///
    /// The group is already filtered by plan mode, the repeat guard and hooks;
    /// this method only enforces the catalog and then hands the run to the
    /// executor's batch primitive. An unadvertised call is refused in place,
    /// and the advertised calls on either side still go through the batch
    /// path, so one stray name never serializes the whole group.
    pub fn execute_batch(
        &self,
        calls: &[ToolCall],
        max_parallel: usize,
    ) -> Vec<Result<ToolResult>> {
        let mut results = Vec::with_capacity(calls.len());
        let mut start = 0;
        while start < calls.len() {
            if !self.knows(&calls[start].name) {
                results.push(self.execute(calls[start].clone()));
                start += 1;
                continue;
            }
            let mut end = start + 1;
            while end < calls.len() && self.admits(&calls[end].name) {
                end += 1;
            }
            let group = &calls[start..end];
            if group.iter().any(|call| self.spec_changed(&call.name)) {
                // A definition changed between the grouping check and the
                // dispatch. Running the batch would execute a call under a
                // contract the model never saw; take the per-call path so
                // each changed name is refused instead.
                results.extend(group.iter().cloned().map(|call| self.execute(call)));
            } else {
                results.extend(self.executor.execute_batch(group, max_parallel));
            }
            start = end;
        }
        results
    }
}

fn unknown_tool_output(
    name: &str,
    catalog: &ToolCatalog,
    detail: &str,
    closing: &str,
) -> ToolResult {
    let offered = if catalog.names().is_empty() {
        "none".to_string()
    } else {
        catalog.names().join(", ")
    };
    ToolResult {
        output: format!("unknown tool \"{name}\": {detail} {offered}{closing}"),
        is_error: true,
        code: "unknown_tool".to_string(),
        truncated: false,
        meta: None,
        parts: Vec::new(),
    }
}

fn unadvertised_tool(name: &str, catalog: &ToolCatalog) -> ToolResult {
    unknown_tool_output(name, catalog, "this step advertised only", "")
}

fn changed_tool(name: &str, catalog: &ToolCatalog) -> ToolResult {
    unknown_tool_output(
        name,
        catalog,
        "its definition changed after this step started (the step advertised",
        ")",
    )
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

impl ToolResult {
    /// Compare the fields that travel on `tool/result` (and on hook rewrites),
    /// ignoring binary `parts`, which never enter the event log.
    pub fn same_outcome(&self, other: &Self) -> bool {
        self.output == other.output
            && self.is_error == other.is_error
            && self.code == other.code
            && self.truncated == other.truncated
            && self.meta == other.meta
    }
}

/// Per-call hooks adapted by the runtime to the tool crate's middleware seam.
/// Implemented in the agent crate so the loop owns hook semantics and logging;
/// the runtime only converts between the two result vocabularies.
pub trait ToolInterceptor: Send + Sync {
    /// Return `Some(result)` to finish the call without running it.
    fn before(&self, _call: &ToolCall) -> Option<ToolResult> {
        None
    }

    /// Transform the result after the tool ran. Returning the input unchanged
    /// is the common case.
    fn after(&self, _call: &ToolCall, result: ToolResult) -> ToolResult {
        result
    }
}

/// Runs the tools advertised by [`ToolCatalog`]. Implemented by the tool crate
/// or an embedding application; owned here so the agent crate has no upward
/// dependency.
///
/// `describe`, `execute` and `execute_batch` are the boundary. `specs` and `run`
/// stay as the low-level primitives so existing runners do not need to change;
/// the default implementations make the views agree.
pub trait ToolExecutor: Send + Sync {
    fn specs(&self) -> Vec<ToolSpec>;
    fn run(&self, call: ToolCall) -> h_agent_core::Result<ToolResult>;

    /// Wrap every individual call (including calls nested in `batch` or
    /// `run_script`) with `interceptor`. `None` means this runner cannot cover
    /// nested calls and the loop must keep its top-level hook path.
    fn supports_tool_interceptor(&self) -> bool {
        false
    }

    fn with_tool_interceptor(
        &self,
        _interceptor: Arc<dyn ToolInterceptor>,
    ) -> Option<Arc<dyn ToolExecutor>> {
        None
    }

    /// What this executor is willing to advertise right now.
    fn describe(&self) -> ToolCatalog {
        ToolCatalog::new(self.specs())
    }

    /// The current definition for one name. The default folds
    /// [`ToolExecutor::describe`]; a runner with a cheap per-name lookup should
    /// override it. The admission compares this with the definition it froze
    /// when the step started.
    fn spec(&self, name: &str) -> Option<ToolSpec> {
        self.describe().spec(name).cloned()
    }

    /// Run one call. The default keeps the historical runner contract; an
    /// executor that owns a batch pipeline may override this.
    fn execute(&self, call: ToolCall) -> h_agent_core::Result<ToolResult> {
        self.run(call)
    }

    /// Run one contiguous group of calls and return results in call order.
    ///
    /// The default is the historical scheduler: it runs the group in
    /// `max_parallel`-sized chunks and joins in call order. A runner that owns
    /// a batch pipeline (the runtime's `ExecutorRunner` does) overrides it so
    /// the thread scope lives next to the tool gate, not in this crate.
    ///
    /// Grouping is the caller's job: [`ToolAdmission::batch_end`] decides where
    /// a parallel run ends, because that question needs the step's catalog.
    fn execute_batch(
        &self,
        calls: &[ToolCall],
        max_parallel: usize,
    ) -> Vec<h_agent_core::Result<ToolResult>> {
        if calls.is_empty() {
            return Vec::new();
        }
        if calls.len() == 1 {
            return vec![self.execute(calls[0].clone())];
        }
        let width = max_parallel.max(1);
        let mut out = Vec::with_capacity(calls.len());
        for chunk in calls.chunks(width) {
            let mut slot: Vec<Option<h_agent_core::Result<ToolResult>>> =
                (0..chunk.len()).map(|_| None).collect();
            std::thread::scope(|scope| {
                let handles: Vec<_> = chunk
                    .iter()
                    .map(|call| {
                        let call = call.clone();
                        scope.spawn(move || self.execute(call))
                    })
                    .collect();
                for (index, handle) in handles.into_iter().enumerate() {
                    slot[index] = Some(match handle.join() {
                        Ok(result) => result,
                        // Unwinding out of the batch would lose the other calls'
                        // results and leave the step half-recorded; one broken
                        // tool is one broken call, not a dead session. This is
                        // unwind-only (debug/tests): release uses panic = "abort"
                        // and aborts the host instead; see ADR-37.
                        Err(_) => Err(Error::new(
                            ErrorKind::Refused,
                            "tool panicked while running in parallel",
                        )),
                    });
                }
            });
            out.extend(slot.into_iter().map(|result| {
                result.unwrap_or_else(|| {
                    Err(Error::new(
                        ErrorKind::Refused,
                        "parallel tool slot was never filled",
                    ))
                })
            }));
        }
        out
    }

    /// Run the same call against a different workspace. A runner that can
    /// retarget file tools must override this; the default keeps the historical
    /// single-workspace behaviour for runners whose tools cannot move.
    ///
    /// Subagents use this: the child owns a git worktree, and a parent-owned
    /// `fs_write` must write there, not into the parent's tree.
    fn run_in(&self, call: ToolCall, _workspace: &str) -> h_agent_core::Result<ToolResult> {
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
    ) -> h_agent_core::Result<ToolResult> {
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
/// from. The real `h_agent_session::Store` satisfies it; tests use the same type
/// so the loop is exercised against a real append-only log.
pub trait EventLog: Send + Sync {
    fn append(&self, event: &Event) -> h_agent_core::Result<u64>;
    fn last_seq(&self) -> u64;
    /// Force everything appended so far onto the device.
    ///
    /// The loop calls this once per turn, after `turn/end`. The store groups
    /// its flushes, so this call is what turns "the turn is over" into "the
    /// turn survives a power cut". A log with no device behind it says "done"
    /// and means it.
    fn sync(&self) -> h_agent_core::Result<()> {
        Ok(())
    }
    /// Read every event back, so history can be re-projected from the log
    /// every turn (invariant I1) without opening a second file handle.
    fn read_all(&self) -> h_agent_core::Result<Vec<Event>>;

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
        f: &mut dyn FnMut(&Event) -> h_agent_core::Result<()>,
    ) -> h_agent_core::Result<Option<u64>> {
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
    fn tail_offset(&self) -> h_agent_core::Result<Option<u64>> {
        Ok(None)
    }
}

impl EventLog for h_agent_session::SqliteLog {
    fn append(&self, event: &Event) -> h_agent_core::Result<u64> {
        h_agent_session::SqliteLog::append(self, event)
    }
    fn last_seq(&self) -> u64 {
        h_agent_session::SqliteLog::last_seq(self)
    }
    fn sync(&self) -> h_agent_core::Result<()> {
        h_agent_session::SqliteLog::sync(self)
    }
    fn read_all(&self) -> h_agent_core::Result<Vec<Event>> {
        h_agent_session::SqliteLog::read_all(self)
    }
    fn read_after(
        &self,
        offset: u64,
        f: &mut dyn FnMut(&Event) -> h_agent_core::Result<()>,
    ) -> h_agent_core::Result<Option<u64>> {
        h_agent_session::SqliteLog::read_after(self, offset, f)
    }
    fn tail_offset(&self) -> h_agent_core::Result<Option<u64>> {
        h_agent_session::SqliteLog::tail_offset(self)
    }
}

impl EventLog for h_agent_session::Store {
    fn append(&self, event: &Event) -> h_agent_core::Result<u64> {
        h_agent_session::Store::append(self, event)
    }
    fn last_seq(&self) -> u64 {
        h_agent_session::Store::last_seq(self)
    }
    fn sync(&self) -> h_agent_core::Result<()> {
        h_agent_session::Store::sync(self)
    }
    fn read_all(&self) -> h_agent_core::Result<Vec<Event>> {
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
        f: &mut dyn FnMut(&Event) -> h_agent_core::Result<()>,
    ) -> h_agent_core::Result<Option<u64>> {
        h_agent_session::Store::read_after(self, offset, f).map(Some)
    }
    fn tail_offset(&self) -> h_agent_core::Result<Option<u64>> {
        h_agent_session::Store::tail_offset(self).map(Some)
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

        fn run(&self, call: ToolCall) -> h_agent_core::Result<ToolResult> {
            Ok(ToolResult {
                output: format!("ran {}", call.name),
                ..ToolResult::default()
            })
        }
    }

    struct ParallelEcho;

    impl ToolExecutor for ParallelEcho {
        fn specs(&self) -> Vec<ToolSpec> {
            vec![spec("read"), spec("write")]
        }

        fn run(&self, call: ToolCall) -> h_agent_core::Result<ToolResult> {
            if let Some(delay) = call.args.get("delayMs").and_then(|v| v.as_u64()) {
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
            Ok(ToolResult {
                output: format!("ran {}", call.id),
                ..ToolResult::default()
            })
        }

        fn parallel_safe(&self, name: &str) -> bool {
            name == "read"
        }
    }

    struct BatchRecorder {
        batches: Arc<std::sync::Mutex<Vec<Vec<String>>>>,
    }

    impl ToolExecutor for BatchRecorder {
        fn specs(&self) -> Vec<ToolSpec> {
            vec![spec("read")]
        }

        fn run(&self, call: ToolCall) -> h_agent_core::Result<ToolResult> {
            Ok(ToolResult {
                output: format!("ran {}", call.id),
                ..ToolResult::default()
            })
        }

        fn parallel_safe(&self, name: &str) -> bool {
            name == "read"
        }

        fn execute_batch(
            &self,
            calls: &[ToolCall],
            _max_parallel: usize,
        ) -> Vec<h_agent_core::Result<ToolResult>> {
            self.batches
                .lock()
                .expect("batches")
                .push(calls.iter().map(|call| call.id.clone()).collect());
            calls
                .iter()
                .cloned()
                .map(|call| self.execute(call))
                .collect()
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

    struct Changing {
        changed: std::sync::atomic::AtomicBool,
    }

    impl ToolExecutor for Changing {
        fn specs(&self) -> Vec<ToolSpec> {
            let description = if self.changed.load(std::sync::atomic::Ordering::SeqCst) {
                "new"
            } else {
                "old"
            };
            vec![ToolSpec {
                name: "read".into(),
                description: description.into(),
                schema: json!({"type": "object"}),
            }]
        }

        fn run(&self, call: ToolCall) -> h_agent_core::Result<ToolResult> {
            Ok(ToolResult {
                output: format!("ran {}", call.name),
                ..ToolResult::default()
            })
        }
    }

    #[test]
    fn admission_refuses_a_tool_whose_definition_changed_after_the_step_froze_it() {
        let changing = Arc::new(Changing {
            changed: std::sync::atomic::AtomicBool::new(false),
        });
        let executor: Arc<dyn ToolExecutor> = changing.clone();
        let admission = ToolAdmission::new(Arc::clone(&executor), executor.describe());
        changing
            .changed
            .store(true, std::sync::atomic::Ordering::SeqCst);

        let result = admission
            .execute(ToolCall {
                id: "call-1".into(),
                name: "read".into(),
                args: json!({}),
            })
            .expect("admission is local");
        assert!(result.is_error);
        assert_eq!(result.code, "unknown_tool");
        assert!(
            result.output.contains("changed after this step"),
            "{}",
            result.output
        );
    }

    #[test]
    fn batch_end_stops_at_a_non_parallel_tool() {
        let executor: Arc<dyn ToolExecutor> = Arc::new(ParallelEcho);
        let admission = ToolAdmission::new(Arc::clone(&executor), executor.describe());
        let calls = vec![
            ToolCall {
                id: "a".into(),
                name: "read".into(),
                args: json!({}),
            },
            ToolCall {
                id: "b".into(),
                name: "read".into(),
                args: json!({}),
            },
            ToolCall {
                id: "c".into(),
                name: "write".into(),
                args: json!({}),
            },
            ToolCall {
                id: "d".into(),
                name: "read".into(),
                args: json!({}),
            },
        ];
        assert_eq!(admission.batch_end(&calls, 0), 2);
        assert_eq!(admission.batch_end(&calls, 2), 3);
        assert_eq!(admission.batch_end(&calls, 3), 4);
    }

    #[test]
    fn batch_results_keep_call_order_even_when_a_later_call_finishes_first() {
        let executor: Arc<dyn ToolExecutor> = Arc::new(ParallelEcho);
        let admission = ToolAdmission::new(Arc::clone(&executor), executor.describe());
        let calls = vec![
            ToolCall {
                id: "slow".into(),
                name: "read".into(),
                args: json!({"delayMs": 60}),
            },
            ToolCall {
                id: "fast".into(),
                name: "read".into(),
                args: json!({"delayMs": 5}),
            },
        ];
        let results = admission.execute_batch(&calls, 2);
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].as_ref().expect("slow").output, "ran slow");
        assert_eq!(results[1].as_ref().expect("fast").output, "ran fast");
    }

    #[test]
    fn an_unadvertised_call_is_refused_without_serializing_its_neighbours() {
        let batches = Arc::new(std::sync::Mutex::new(Vec::new()));
        let executor: Arc<dyn ToolExecutor> = Arc::new(BatchRecorder {
            batches: Arc::clone(&batches),
        });
        let admission = ToolAdmission::new(Arc::clone(&executor), executor.describe());
        let calls = vec![
            ToolCall {
                id: "before".into(),
                name: "read".into(),
                args: json!({}),
            },
            ToolCall {
                id: "stray".into(),
                name: "write".into(),
                args: json!({}),
            },
            ToolCall {
                id: "after".into(),
                name: "read".into(),
                args: json!({}),
            },
        ];
        let results = admission.execute_batch(&calls, 2);
        assert_eq!(results.len(), 3);
        assert_eq!(results[0].as_ref().expect("before").output, "ran before");
        let refused = results[1].as_ref().expect("stray");
        assert!(refused.is_error);
        assert_eq!(refused.code, "unknown_tool");
        assert_eq!(results[2].as_ref().expect("after").output, "ran after");
        assert_eq!(
            batches.lock().expect("batches").as_slice(),
            &[vec!["before".to_string()], vec!["after".to_string()]]
        );
    }
}
