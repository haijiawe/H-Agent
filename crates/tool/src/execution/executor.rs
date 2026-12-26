//! The single choke point between a model call and a tool side effect.
//! Ported from `forge-go/internal/tool/executor.go`.

use std::cell::RefCell;
use std::fs;
use std::panic::{self, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use h_agent_llm::ToolSpec;
use serde_json::json;

use crate::approval::{ApprovalRequest, Approver, Policy};
use crate::contract::{Call, Result, CODE_DENIED};
use crate::truncate::{effective_limits, truncate, Limits};
use crate::Registry;

/// A hook around every individual tool call the executor runs, including calls
/// nested inside `batch` and `run_script`. The agent's pre-tool/post-tool hooks
/// are adapted to this seam in the runtime layer so nested calls are covered by
/// the same policy, denial, and result rewrite as top-level calls.
pub trait ToolMiddleware: Send + Sync {
    /// Return `Some(result)` to stop the call before the executor touches it.
    fn before(&self, _call: &Call) -> Option<Result> {
        None
    }

    /// Transform the result after the executor bounded it. Returning the result
    /// unchanged keeps the old behaviour.
    fn after(&self, _call: &Call, result: Result) -> Result {
        result
    }
}

thread_local! {
    /// The executor currently running on this thread. `RunScriptTool` reads the
    /// innermost one instead of its wiring-time slot, so a middleware-bearing
    /// executor is used for script-inner calls without a global mutation that
    /// another concurrent session could race.
    static ACTIVE_EXECUTORS: RefCell<Vec<Executor>> = const { RefCell::new(Vec::new()) };
}

struct ActiveGuard;

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        ACTIVE_EXECUTORS.with(|stack| {
            let _ = stack.borrow_mut().pop();
        });
    }
}

/// The innermost executor running on this thread, if any.
pub(crate) fn active_executor() -> Option<Executor> {
    ACTIVE_EXECUTORS.with(|stack| stack.borrow().last().cloned())
}

pub const CODE_UNKNOWN_TOOL: &str = "unknown_tool";
pub const CODE_PANIC: &str = "panic";
pub const CODE_APPROVAL_FAILED: &str = "approval_failed";
pub const CODE_DENIED_REFUSED: &str = "denied_refused";
pub const CODE_NO_APPROVER: &str = "no_approver";

/// How much of a spilled output stays inline as a preview.
///
/// The rest is on disk and reachable with `fs_read`, which is why the file has
/// to live under the workspace: `fs_read` refuses paths outside it, and a
/// reference the model cannot follow is not a reference.
pub const SPILL_PREVIEW_BYTES: usize = 4096;

/// Tools whose path arguments are resolved by the shared containment check.
///
/// In `full-access` the shell already runs without a sandbox, so leaving the
/// file tools contained would make the same path legal through `shell` and
/// illegal through `fs_write`. The executor grants these tools the same
/// unconfined proof it grants an approved escalation; it is not a model
/// argument and it is set only after policy allowed the call.
const PATH_TOOLS: &[&str] = &[
    "fs_read",
    "fs_write",
    "fs_edit",
    "fs_apply_patch",
    "fs_glob",
    "fs_grep",
    "read_image",
];

fn is_path_tool(name: &str) -> bool {
    PATH_TOOLS.contains(&name)
}

/// Where spilled outputs go, relative to the workspace root.
pub const SPILL_DIR: &str = ".h-agent/spill";

/// The threshold the harness wires in: wide enough that ordinary results stay
/// inline, narrow enough that a runaway listing cannot eat the context window.
///
/// This is not a new capability behind a switch: the agent can already write
/// anywhere in its workspace, and a spill only moves bytes it was going to paste
/// into a file that lives in the same place. What it buys is that the transcript
/// keeps the start and the model keeps a path it can page through with `fs_read`.
///
/// It sits below `truncate::DEFAULT_MAX_BYTES` (64 KiB) on purpose. Several
/// builtins already shorten their own output to that cap before the executor
/// sees it, so a threshold above it would be dead code: the bytes that hurt
/// would have been dropped by the tool, unsaved, before spilling could run.
/// Measured on a real session, 128 KiB never fired for `fs_grep` on a 1.3 MB
/// file for exactly that reason.
pub const DEFAULT_SPILL_BYTES: usize = 32 * 1024;

#[derive(Clone, Default)]
pub struct ExecutorOptions {
    /// No policy means allow with reason `no policy configured` (test use only).
    pub policy: Option<Arc<dyn Policy>>,
    /// No approver refuses every ask; unattended consent is not consent.
    pub approver: Option<Arc<dyn Approver>>,
    pub limits: Limits,
    pub workspace: String,
    /// Outputs larger than this many bytes are written to the workspace and
    /// referenced instead of pasted. Zero means off, which is what `Default`
    /// gives: a caller that wants spilling asks for it.
    pub spill_bytes: usize,
    /// How many bytes of a spilled output stay inline, split between its head
    /// and tail. Zero means [`SPILL_PREVIEW_BYTES`].
    pub spill_preview_bytes: usize,
    /// How many nested calls one `batch` may carry. Zero means this executor
    /// does not offer the tool at all — a tool that always refuses is a lie.
    pub batch_max: usize,
    /// Per-call hook wrapper. `None` is the original executor.
    pub middleware: Option<Arc<dyn ToolMiddleware>>,
}

/// How an executor refers to its registry. Tool registries may contain tools
/// that hold an executor (subagent and team runners do), so those child-facing
/// executors take a `Weak` handle to avoid a reference cycle that would keep
/// the whole host, its event log and its session lease alive.
#[derive(Clone)]
enum RegistryHandle {
    Owned(Arc<Registry>),
    Weak(Weak<Registry>),
}

impl RegistryHandle {
    fn strong(&self) -> Option<Arc<Registry>> {
        match self {
            Self::Owned(registry) => Some(Arc::clone(registry)),
            Self::Weak(registry) => registry.upgrade(),
        }
    }
}

#[derive(Clone)]
pub struct Executor {
    registry: Option<RegistryHandle>,
    options: ExecutorOptions,
    /// Set only by [`Self::with_preapproved_asks_and_escalation`]: the outer
    /// gate already approved an explicit `escalate:true` for this exact call.
    preapproved_escalation: bool,
}

/// A policy wrapper for a second gate whose `Ask` was already answered.
/// It deliberately preserves `Deny`: preapproval is consent, not amnesty.
struct PreapprovedAsks {
    inner: Arc<dyn Policy>,
}

impl Policy for PreapprovedAsks {
    fn decide(&self, call: &Call) -> (crate::Decision, String) {
        let (decision, reason) = self.inner.decide(call);
        match decision {
            crate::Decision::Ask => (crate::Decision::Allow, reason),
            other => (other, reason),
        }
    }

    fn escalation_is_redundant(&self) -> bool {
        self.inner.escalation_is_redundant()
    }
}

/// Move a large output to a file in the workspace and leave a preview behind.
///
/// On failure the result keeps its full output and gains a `spillError` note:
/// claiming a file exists when the write failed would send the model to a path
/// that is not there.
fn spill(call: &Call, mut result: Result, threshold: usize, preview_bytes: usize) -> Result {
    let dir = PathBuf::from(&call.workspace).join(SPILL_DIR);
    let name = format!(
        "{}-{}.txt",
        safe_stem(&call.id),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    );
    let path = dir.join(&name);
    let bytes = result.output.len();
    let written = fs::create_dir_all(&dir).and_then(|_| fs::write(&path, result.output.as_bytes()));
    if let Err(err) = written {
        result
            .meta
            .insert("spillError".to_string(), json!(err.to_string()));
        return result;
    }
    let budget = preview_bytes.min(threshold).max(1).min(result.output.len());
    let head_budget = budget / 2;
    let tail_budget = budget - head_budget;
    let head_preview = head(&result.output, head_budget).to_string();
    let tail_preview = tail(&result.output, tail_budget).to_string();
    let head_bytes = head_preview.len();
    let tail_bytes = tail_preview.len();
    let omitted = bytes.saturating_sub(head_bytes + tail_bytes);
    let relative = format!("{SPILL_DIR}/{name}");
    result.output = format!(
        "{head_preview}\n\n[... {omitted} bytes omitted from the middle ...]\n\n{tail_preview}\n\n[spilled] this tool returned {bytes} bytes; the preview shows its first {head_bytes} and last {tail_bytes} bytes. The whole output is at `{relative}` in the workspace — read it with fs_read (offset and limit page through it)."
    );
    result.meta.insert("spillPath".to_string(), json!(relative));
    result.meta.insert("spillBytes".to_string(), json!(bytes));
    result
        .meta
        .insert("spillPreviewBytes".to_string(), json!(budget));
    result
}

/// A file-name stem that cannot escape the spill directory or surprise a shell.
fn safe_stem(id: &str) -> String {
    let stem: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    if stem.is_empty() {
        "call".to_string()
    } else {
        stem
    }
}

/// The longest prefix of `text` under `limit` bytes that does not split a
/// character: both fs_read and the model deal in text, and half a character is
/// not text.
fn head(text: &str, limit: usize) -> &str {
    if text.len() <= limit {
        return text;
    }
    let mut end = 0;
    for (idx, ch) in text.char_indices() {
        let next = idx + ch.len_utf8();
        if next > limit {
            break;
        }
        end = next;
    }
    &text[..end]
}

/// The longest suffix of `text` under `limit` bytes, starting on a character
/// boundary. Spilled output keeps the tail too: errors and summaries are often
/// at the end of a long listing, where a head-only preview loses them.
fn tail(text: &str, limit: usize) -> &str {
    if text.len() <= limit {
        return text;
    }
    let mut start = text.len();
    for (idx, ch) in text.char_indices().rev() {
        if text.len() - idx > limit {
            break;
        }
        start = idx;
        let _ = ch;
    }
    &text[start..]
}

impl Executor {
    fn with_registry(registry: RegistryHandle, options: ExecutorOptions) -> Self {
        Self {
            registry: Some(registry),
            options,
            preapproved_escalation: false,
        }
    }

    pub fn new(registry: Arc<Registry>, options: ExecutorOptions) -> Self {
        Self::with_registry(RegistryHandle::Owned(registry), options)
    }

    /// Build an executor that looks its registry up weakly. Use this when the
    /// executor is reachable from a tool stored *in* that registry, where a
    /// strong handle would form an `Arc` cycle and leak the registry's owner.
    pub fn new_weak(registry: Weak<Registry>, options: ExecutorOptions) -> Self {
        Self::with_registry(RegistryHandle::Weak(registry), options)
    }

    /// Clone this executor with its registry handle downgraded to a weak
    /// reference. The clone behaves the same while the registry has another
    /// strong owner (the outer executor doing the call does), but keeping the
    /// clone inside a tool stored in that registry no longer closes an `Arc`
    /// cycle back to the registry's owner.
    pub fn with_weak_registry(&self) -> Self {
        let mut cloned = self.clone();
        if let Some(RegistryHandle::Owned(registry)) = &self.registry {
            cloned.registry = Some(RegistryHandle::Weak(Arc::downgrade(registry)));
        }
        cloned
    }

    pub fn from_registry(registry: Registry, options: ExecutorOptions) -> Self {
        Self::new(Arc::new(registry), options)
    }

    /// A clone that resolves relative paths against another workspace. Policy,
    /// limits, spill settings and the registry are shared; only the root moves.
    /// Subagents use this to run parent-owned file tools inside a child worktree.
    pub fn with_workspace(&self, workspace: impl Into<String>) -> Self {
        let mut cloned = self.clone();
        cloned.options.workspace = workspace.into();
        cloned
    }

    /// Clone this executor for a call whose gate was already passed by an outer
    /// executor. `Ask` becomes `Allow` (with the original reason preserved),
    /// while `Deny` still denies; the approver is dropped because there is
    /// nothing left to ask.
    ///
    /// The child/subagent adapter uses this: the child executor has just
    /// applied the same policy and obtained consent, and the parent executor
    /// must not ask a second time for one tool call.
    pub fn with_preapproved_asks(&self) -> Self {
        self.with_preapproval(false)
    }

    /// Like [`Self::with_preapproved_asks`], but the outer gate also approved
    /// this call's explicit `escalate:true`. The proof is carried by this
    /// executor, not by the call, so a model cannot forge it.
    pub fn with_preapproved_asks_and_escalation(&self) -> Self {
        self.with_preapproval(true)
    }

    fn with_preapproval(&self, escalation_approved: bool) -> Self {
        let mut cloned = self.clone();
        if let Some(policy) = cloned.options.policy.take() {
            cloned.options.policy = Some(Arc::new(PreapprovedAsks { inner: policy }));
        }
        cloned.options.approver = None;
        cloned.preapproved_escalation = escalation_approved;
        cloned
    }

    /// Return a clone carrying a per-call middleware. The registry, policy,
    /// approver and limits are shared; each call runs `middleware.before`,
    /// the original gate, then `middleware.after`.
    pub fn with_middleware(&self, middleware: Arc<dyn ToolMiddleware>) -> Self {
        let mut cloned = self.clone();
        cloned.options.middleware = Some(middleware);
        cloned
    }

    /// Run one call through defaults, lookup, policy, approval, execution, and
    /// bounding. No events are written; the loop owns the log.
    pub fn run(&self, call: Call) -> Result {
        // `batch` is a transport, not a side effect: expanding it here is what
        // makes "every nested call goes through the same gate" structural
        // instead of a promise. It is refused when the executor was not wired
        // with a budget for it.
        if call.name == crate::batch::BATCH_TOOL {
            return self.expand_batch(&call);
        }
        let Some(middleware) = self.options.middleware.as_ref() else {
            return self.run_guarded(call);
        };
        if let Some(early) = middleware.before(&call) {
            return early;
        }
        let result = self.run_guarded(call.clone());
        middleware.after(&call, result)
    }

    fn run_guarded(&self, mut call: Call) -> Result {
        ACTIVE_EXECUTORS.with(|stack| stack.borrow_mut().push(self.clone()));
        let _guard = ActiveGuard;
        let started = Instant::now();
        let limits = effective_limits(self.options.limits);
        if call.workspace.is_empty() {
            call.workspace = self.options.workspace.clone();
        }

        let mut policy_ran = false;
        let mut policy_reason = String::new();
        // In a mode that already runs every command without a sandbox, asking
        // to escalate cannot move any boundary. Strip the request before policy
        // sees it: otherwise it becomes a question with no consequence, and a
        // tool that is correctly strict about its approval proof would refuse
        // the call after the operator said yes.
        if call.name == "shell"
            && call.requests_sandbox_relief()
            && self
                .options
                .policy
                .as_ref()
                .is_some_and(|policy| policy.escalation_is_redundant())
        {
            if let serde_json::Value::Object(args) = &mut call.args {
                args.remove("escalate");
                args.remove("extraWrite");
            }
        }
        let mut result = self.admit_and_run(&call, limits, &mut policy_ran, &mut policy_reason);

        // Spill before truncating: truncation throws the rest away, and the point
        // of spilling is that the rest stays somewhere the model can reach. An
        // error output stays inline — errors are short, and moving one to a file
        // makes the failure harder to read, not easier.
        if self.options.spill_bytes > 0
            && !result.is_error
            && result.output.len() > self.options.spill_bytes
        {
            result = spill(
                &call,
                result,
                self.options.spill_bytes,
                if self.options.spill_preview_bytes == 0 {
                    SPILL_PREVIEW_BYTES
                } else {
                    self.options.spill_preview_bytes
                },
            );
        }

        let (output, cut) = truncate(&result.output, limits);
        result.output = output;
        result.truncated = result.truncated || cut;

        if policy_ran {
            result
                .meta
                .insert("policy".to_string(), json!(policy_reason));
        }
        result.meta.insert(
            "durationMs".to_string(),
            json!(started.elapsed().as_millis() as i64),
        );
        result
    }

    /// Run one contiguous batch and return results in call order.
    ///
    /// A non-parallel call is a barrier and runs alone; consecutive
    /// `parallel_safe` calls are chunked to `max_parallel`. Grouping is
    /// repeated here even though `ToolAdmission` already grouped the calls,
    /// because this method is public: a caller that passes a mixed list still
    /// must not overlap a write with a read. The event log must not be able to
    /// tell that two results came from two threads.
    ///
    /// Every call still goes through `run`: policy, approval, bounding and
    /// spilling are not bypassed by concurrency. A tool that panics becomes one
    /// error result; it does not kill the batch.
    pub fn run_batch(&self, calls: Vec<Call>, max_parallel: usize) -> Vec<Result> {
        if calls.is_empty() {
            return Vec::new();
        }
        let width = max_parallel.max(1);
        let mut pending: Vec<Option<Call>> = calls.into_iter().map(Some).collect();
        let mut out = Vec::with_capacity(pending.len());
        let mut start = 0;
        while start < pending.len() {
            let mut end = start + 1;
            if pending[start]
                .as_ref()
                .is_some_and(|call| self.parallel_safe(&call.name))
            {
                while end < pending.len()
                    && pending[end]
                        .as_ref()
                        .is_some_and(|call| self.parallel_safe(&call.name))
                {
                    end += 1;
                }
            }
            for chunk_start in (start..end).step_by(width) {
                let chunk_end = (chunk_start + width).min(end);
                let batch: Vec<Call> = (chunk_start..chunk_end)
                    .filter_map(|index| pending[index].take())
                    .collect();
                if batch.len() == 1 {
                    if let Some(call) = batch.into_iter().next() {
                        out.push(self.run(call));
                    }
                    continue;
                }
                let mut slot: Vec<Option<Result>> = (0..batch.len()).map(|_| None).collect();
                std::thread::scope(|scope| {
                    let handles: Vec<_> = batch
                        .into_iter()
                        .map(|call| scope.spawn(move || self.run(call)))
                        .collect();
                    for (index, handle) in handles.into_iter().enumerate() {
                        slot[index] = Some(match handle.join() {
                            Ok(result) => result,
                            // A panicking tool is one failed call, not a dead batch.
                            Err(_) => {
                                Result::error(CODE_PANIC, "tool panicked while running in parallel")
                            }
                        });
                    }
                });
                out.extend(slot.into_iter().map(|result| {
                    result.unwrap_or_else(|| {
                        Result::error(CODE_PANIC, "parallel tool slot was never filled")
                    })
                }));
            }
            start = end;
        }
        out
    }

    pub fn specs(&self) -> Vec<ToolSpec> {
        let mut specs = self
            .registry
            .as_ref()
            .and_then(|registry| registry.strong())
            .map(|registry| registry.specs())
            .unwrap_or_default();
        if self.options.batch_max > 0 {
            specs.push(crate::batch::spec());
        }
        specs
    }

    /// Expand one `batch` call into the calls it carries, one at a time.
    ///
    /// Serial on purpose. The nested calls can ask for approval, and an approval
    /// prompt is a thing one person answers in order; running several at once
    /// would interleave prompts with no way to tell which answer belongs to
    /// which question. The calls a model puts in one batch are the ones it
    /// already knows it wants, so the round trip saved is the win, not the
    /// wall-clock.
    fn expand_batch(&self, call: &Call) -> Result {
        if self.options.batch_max == 0 {
            return Result::error(
                crate::batch::CODE_BATCH_NESTED,
                format!(
                    "{}: this session does not offer batch calls; call the tools one at a time",
                    crate::batch::BATCH_TOOL
                ),
            );
        }
        let nested = match crate::batch::parse(&call.args) {
            Ok(nested) => nested,
            Err(message) => return crate::batch::bad_args(message),
        };
        let started = Instant::now();
        let mut rows = Vec::with_capacity(nested.len());
        let mut progress = Vec::new();
        for (index, item) in nested.into_iter().enumerate() {
            let child = Call::new(
                crate::batch::nested_id(call, index),
                item.tool.clone(),
                item.args.clone(),
                call.workspace.clone(),
            );
            let result = self.run(child);
            // `progress` is loop control state, not user data. The nested call
            // produced it; the batch is the only result the loop will see, so
            // dropping it here would make a progress report inside a batch
            // silently disappear.
            if let Some(value) = result.meta.get("progress") {
                progress.push(value.clone());
            }
            rows.push((item, result));
        }
        let mut result = Result::ok(crate::batch::render(&rows));
        result
            .meta
            .insert("batchCalls".to_string(), json!(rows.len()));
        result.meta.insert(
            "durationMs".to_string(),
            json!(started.elapsed().as_millis() as i64),
        );
        if !progress.is_empty() {
            result.meta.insert("progress".to_string(), json!(progress));
        }
        result
    }

    pub fn workspace(&self) -> &str {
        &self.options.workspace
    }

    /// Forwarded from the registry so an adapter can answer the agent loop's
    /// `parallel_safe` without holding the registry itself.
    pub fn parallel_safe(&self, name: &str) -> bool {
        self.registry
            .as_ref()
            .and_then(|registry| registry.strong())
            .map(|registry| registry.parallel_safe(name))
            .unwrap_or(false)
    }

    fn admit_and_run(
        &self,
        call: &Call,
        _limits: Limits,
        policy_ran: &mut bool,
        policy_reason: &mut String,
    ) -> Result {
        let registry = match self
            .registry
            .as_ref()
            .and_then(|registry| registry.strong())
        {
            Some(registry) => registry,
            None => return unknown_tool(call, &Registry::default()),
        };
        let Some(tool) = registry.lookup(&call.name) else {
            return unknown_tool(call, &registry);
        };

        *policy_ran = true;
        let decision = match &self.options.policy {
            None => {
                *policy_reason = "no policy configured".to_string();
                crate::Decision::Allow
            }
            Some(policy) => {
                let (decision, reason) = policy.decide(call);
                *policy_reason = reason;
                decision
            }
        };

        // An outer gate may have approved this exact `escalate:true` already;
        // the flag lives on this executor, not on the call, so it cannot be
        // forged by a model argument.
        let mut escalation_approved = self.preapproved_escalation;
        // A full-access policy already removed the sandbox boundary. Its file
        // tools must not keep a second, quieter boundary: the same path is
        // writable through `shell`, so refusing it through `fs_write` only
        // teaches the model to route around the auditable tool. This proof is
        // derived from the policy, after it allowed the call, never from args.
        let unconfined_paths = decision == crate::Decision::Allow
            && is_path_tool(&call.name)
            && self
                .options
                .policy
                .as_ref()
                .is_some_and(|policy| policy.escalation_is_redundant());
        match decision {
            crate::Decision::Allow => {}
            crate::Decision::Deny => {
                return Result::error(
                    CODE_DENIED,
                    format!(
                        "call to {:?} denied by policy{}",
                        call.name,
                        reason_suffix(policy_reason)
                    ),
                )
            }
            crate::Decision::Ask => {
                let approver = match &self.options.approver {
                    Some(approver) => approver,
                    None => {
                        return Result::error(
                            CODE_NO_APPROVER,
                            "approval required but no approver is available",
                        )
                    }
                };
                let request = ApprovalRequest {
                    call: call.clone(),
                    reason: policy_reason.clone(),
                    approval_id: String::new(),
                };
                match approver.approve(request) {
                    Ok(true) => escalation_approved = call.requests_sandbox_relief(),
                    Ok(false) => {
                        return Result::error(
                            CODE_DENIED_REFUSED,
                            format!(
                                "call to {:?}: approval refused{}",
                                call.name,
                                reason_suffix(policy_reason)
                            ),
                        )
                    }
                    Err(err) => {
                        return Result::error(
                            CODE_APPROVAL_FAILED,
                            format!("call to {:?}: approval failed: {err}", call.name),
                        )
                    }
                }
            }
        }

        // The tool says how long it may take; the executor stamps the moment.
        // A tool that declares no budget gets no deadline — inventing one would
        // cut off work nobody told to hurry, and the deadline would then only be
        // decorative.
        let mut bounded = call.clone();
        // This flag is the proof of an approval, not another argument the model
        // can spell. It is set only here, after the approver said yes or after a
        // full-access policy allowed the call.
        if escalation_approved || unconfined_paths {
            bounded.approved_escalation = true;
        }
        if let Some(budget) = tool.timeout() {
            bounded.deadline = Some(Instant::now() + budget);
        }
        // Best-effort diagnostics only under unwinding builds (debug/tests).
        // Release sets panic = "abort", so a panicking built-in aborts the host;
        // untrusted extensions are isolated by the process boundary instead
        // (docs/decisions/37-adr-release-panic-boundary.md).
        let mut result = match panic::catch_unwind(AssertUnwindSafe(|| tool.call(bounded))) {
            Ok(result) => result,
            Err(payload) => Result::error(
                CODE_PANIC,
                format!("tool {:?} panicked: {}", call.name, panic_text(&payload)),
            ),
        };
        // The trust boundary is the tool's own answer, stamped while the tool is
        // still in hand. The loop, the log row and a cold replay then read one
        // fact, instead of three name lists that a rename can leave behind.
        if tool.untrusted() {
            result
                .meta
                .insert("untrusted".into(), serde_json::Value::Bool(true));
        }
        result
    }
}

fn unknown_tool(call: &Call, registry: &Registry) -> Result {
    let names = registry.names();
    let available = if names.is_empty() {
        "no tools are registered".to_string()
    } else {
        format!("available tools: {}", names.join(", "))
    };
    Result::error(
        CODE_UNKNOWN_TOOL,
        format!("unknown tool {:?}; {available}", call.name),
    )
}

fn reason_suffix(reason: &str) -> String {
    if reason.is_empty() {
        String::new()
    } else {
        format!(": {reason}")
    }
}

fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_string()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "<non-string panic>".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ApprovalRequest, Approver, Call, Result, Tool};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct Probe {
        approved: Arc<AtomicBool>,
        saw_escalation: Arc<AtomicBool>,
    }

    impl Tool for Probe {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: "shell".into(),
                description: "probe".into(),
                schema: json!({"type":"object"}),
            }
        }

        fn call(&self, call: Call) -> Result {
            self.approved
                .store(call.approved_escalation, Ordering::SeqCst);
            self.saw_escalation
                .store(call.requests_escalation(), Ordering::SeqCst);
            Result::ok("ran")
        }
    }

    struct NamedProbe {
        name: &'static str,
        approved: Arc<AtomicBool>,
    }

    impl Tool for NamedProbe {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: self.name.into(),
                description: "probe".into(),
                schema: json!({"type":"object"}),
            }
        }

        fn call(&self, call: Call) -> Result {
            self.approved
                .store(call.approved_escalation, Ordering::SeqCst);
            Result::ok("ran")
        }
    }

    struct Yes;
    impl Approver for Yes {
        fn approve(&self, _request: ApprovalRequest) -> std::result::Result<bool, String> {
            Ok(true)
        }
    }

    struct No;
    impl Approver for No {
        fn approve(&self, _request: ApprovalRequest) -> std::result::Result<bool, String> {
            Ok(false)
        }
    }

    /// A read-only probe whose per-call delay is keyed by call id, so a batch
    /// test can make a later call finish first.
    struct BatchProbe {
        name: &'static str,
        safe: bool,
        /// How many calls must be inside `call` before this one may finish.
        /// Zero means no rendezvous; the serial test relies on that.
        rendezvous: usize,
        active: Arc<AtomicUsize>,
        max_active: Arc<AtomicUsize>,
    }

    impl Tool for BatchProbe {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: self.name.into(),
                description: "batch probe".into(),
                schema: json!({"type":"object"}),
            }
        }

        fn call(&self, call: Call) -> Result {
            let now = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_active.fetch_max(now, Ordering::SeqCst);
            if self.rendezvous > 0 {
                // A wall-clock delay alone is flaky when the machine is busy:
                // the executor may start the third thread after the first has
                // already slept. Wait until the promised calls really overlap,
                // with a bound so a broken executor fails instead of hanging.
                let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
                while self.active.load(Ordering::SeqCst) < self.rendezvous
                    && std::time::Instant::now() < deadline
                {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            }
            let delay = match call.id.as_str() {
                "slow" => 80,
                "fast" => 10,
                _ => 1,
            };
            std::thread::sleep(std::time::Duration::from_millis(delay));
            self.active.fetch_sub(1, Ordering::SeqCst);
            Result::ok(format!("{}:{}", self.name, call.id))
        }

        fn parallel_safe(&self) -> bool {
            self.safe
        }
    }

    #[test]
    fn a_batch_never_overlaps_a_serial_probe() {
        let active = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let read = Arc::new(BatchProbe {
            name: "read",
            safe: true,
            rendezvous: 0,
            active: Arc::clone(&active),
            max_active: Arc::clone(&max_active),
        });
        let write = Arc::new(BatchProbe {
            name: "write",
            safe: false,
            rendezvous: 0,
            active: Arc::clone(&active),
            max_active: Arc::clone(&max_active),
        });
        let executor = Executor::from_registry(
            Registry::new(vec![read as Arc<dyn Tool>, write as Arc<dyn Tool>]),
            ExecutorOptions {
                workspace: "/ws".into(),
                ..ExecutorOptions::default()
            },
        );
        let calls = vec![
            Call::new("slow", "read", json!({}), "/ws"),
            Call::new("fast", "write", json!({}), "/ws"),
            Call::new("fastest", "read", json!({}), "/ws"),
        ];
        let results = executor.run_batch(calls, 3);
        assert_eq!(results.len(), 3);
        assert_eq!(results[0].output, "read:slow");
        assert_eq!(results[1].output, "write:fast");
        assert_eq!(results[2].output, "read:fastest");
        assert_eq!(
            max_active.load(Ordering::SeqCst),
            1,
            "the write is a barrier; no read may overlap it"
        );
    }

    #[test]
    fn a_batch_runs_at_once_and_records_results_in_call_order() {
        let active = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let probe = Arc::new(BatchProbe {
            name: "probe",
            safe: true,
            rendezvous: 3,
            active: Arc::clone(&active),
            max_active: Arc::clone(&max_active),
        });
        let executor = Executor::from_registry(
            Registry::new(vec![probe as Arc<dyn Tool>]),
            ExecutorOptions {
                workspace: "/ws".into(),
                ..ExecutorOptions::default()
            },
        );
        let calls = vec![
            Call::new("slow", "probe", json!({}), "/ws"),
            Call::new("fast", "probe", json!({}), "/ws"),
            Call::new("fastest", "probe", json!({}), "/ws"),
        ];
        let results = executor.run_batch(calls, 3);
        assert_eq!(results.len(), 3, "every call owns one result");
        assert_eq!(results[0].output, "probe:slow");
        assert_eq!(results[1].output, "probe:fast");
        assert_eq!(results[2].output, "probe:fastest");
        assert_eq!(
            max_active.load(Ordering::SeqCst),
            3,
            "all three probe calls should have been in flight together"
        );
    }

    #[test]
    fn an_approved_escalation_sets_the_proof_only_after_consent() {
        let tool = Arc::new(Probe {
            approved: Arc::new(AtomicBool::new(false)),
            saw_escalation: Arc::new(AtomicBool::new(false)),
        });
        let registry = Registry::new(vec![tool.clone() as Arc<dyn Tool>]);
        let policy = crate::default_rules("workspace-write");
        let executor = Executor::from_registry(
            registry,
            ExecutorOptions {
                policy: Some(Arc::new(policy)),
                approver: Some(Arc::new(Yes)),
                workspace: "/ws".into(),
                ..ExecutorOptions::default()
            },
        );
        let call = Call::new(
            "c1",
            "shell",
            json!({"command": "echo hi", "escalate": true}),
            "/ws",
        );
        let result = executor.run(call);
        assert!(result.is_ok(), "{}", result.output);
        assert!(tool.approved.load(Ordering::SeqCst));
    }

    #[test]
    fn a_refused_escalation_never_reaches_the_tool() {
        let tool = Arc::new(Probe {
            approved: Arc::new(AtomicBool::new(false)),
            saw_escalation: Arc::new(AtomicBool::new(false)),
        });
        let registry = Registry::new(vec![tool.clone() as Arc<dyn Tool>]);
        let policy = crate::default_rules("workspace-write");
        let executor = Executor::from_registry(
            registry,
            ExecutorOptions {
                policy: Some(Arc::new(policy)),
                approver: Some(Arc::new(No)),
                workspace: "/ws".into(),
                ..ExecutorOptions::default()
            },
        );
        let call = Call::new(
            "c1",
            "shell",
            json!({"command": "echo hi", "escalate": true}),
            "/ws",
        );
        let result = executor.run(call);
        assert_eq!(result.code, CODE_DENIED_REFUSED);
        assert!(!tool.approved.load(Ordering::SeqCst));
    }

    #[test]
    fn a_plain_allow_with_escalate_is_still_not_consent() {
        // A custom policy that forgets to ask must not let the tool grant
        // itself an unsandboxed run.
        let tool = Arc::new(Probe {
            approved: Arc::new(AtomicBool::new(false)),
            saw_escalation: Arc::new(AtomicBool::new(false)),
        });
        let registry = Registry::new(vec![tool.clone() as Arc<dyn Tool>]);
        let executor = Executor::from_registry(
            registry,
            ExecutorOptions {
                policy: Some(Arc::new(crate::AllowAll)),
                approver: Some(Arc::new(Yes)),
                workspace: "/ws".into(),
                ..ExecutorOptions::default()
            },
        );
        let call = Call::new(
            "c1",
            "shell",
            json!({"command": "echo hi", "escalate": true}),
            "/ws",
        );
        let result = executor.run(call);
        assert!(result.is_ok(), "{}", result.output);
        assert!(!tool.approved.load(Ordering::SeqCst));
    }

    #[test]
    fn full_access_drops_escalation_instead_of_asking() {
        // full-access is already unsandboxed, so escalate cannot change the
        // boundary. The executor must remove the request before policy sees it;
        // otherwise an approver that refuses everything turns a valid command
        // into a refusal, and the shell tool's own proof check refuses it after
        // a needless "yes".
        let tool = Arc::new(Probe {
            approved: Arc::new(AtomicBool::new(false)),
            saw_escalation: Arc::new(AtomicBool::new(false)),
        });
        let registry = Registry::new(vec![tool.clone() as Arc<dyn Tool>]);
        let executor = Executor::from_registry(
            registry,
            ExecutorOptions {
                policy: Some(Arc::new(crate::default_rules("full-access"))),
                approver: Some(Arc::new(No)),
                workspace: "/ws".into(),
                ..ExecutorOptions::default()
            },
        );
        let call = Call::new(
            "c1",
            "shell",
            json!({"command": "echo hi", "escalate": true}),
            "/ws",
        );
        let result = executor.run(call);
        assert!(result.is_ok(), "{}", result.output);
        assert!(!tool.approved.load(Ordering::SeqCst));
        assert!(
            !tool.saw_escalation.load(Ordering::SeqCst),
            "the tool must not receive a request the mode already satisfies"
        );
    }

    #[test]
    fn full_access_file_tools_get_the_unconfined_proof_without_an_approval() {
        let approved = Arc::new(AtomicBool::new(false));
        let tool = Arc::new(NamedProbe {
            name: "fs_write",
            approved: Arc::clone(&approved),
        });
        let registry = Registry::new(vec![tool as Arc<dyn Tool>]);
        let executor = Executor::from_registry(
            registry,
            ExecutorOptions {
                policy: Some(Arc::new(crate::default_rules("full-access"))),
                // A refusing approver proves no prompt was needed: policy
                // allowed the call and the proof came from the mode itself.
                approver: Some(Arc::new(No)),
                workspace: "/ws".into(),
                ..ExecutorOptions::default()
            },
        );
        let result = executor.run(Call::new(
            "c1",
            "fs_write",
            json!({"path": "../outside.txt", "content": "x"}),
            "/ws",
        ));
        assert!(result.is_ok(), "{}", result.output);
        assert!(approved.load(Ordering::SeqCst));
    }

    #[test]
    fn confined_file_tools_do_not_get_the_unconfined_proof() {
        let approved = Arc::new(AtomicBool::new(false));
        let tool = Arc::new(NamedProbe {
            name: "fs_write",
            approved: Arc::clone(&approved),
        });
        let registry = Registry::new(vec![tool as Arc<dyn Tool>]);
        let executor = Executor::from_registry(
            registry,
            ExecutorOptions {
                policy: Some(Arc::new(crate::default_rules("workspace-write"))),
                approver: Some(Arc::new(Yes)),
                workspace: "/ws".into(),
                ..ExecutorOptions::default()
            },
        );
        let result = executor.run(Call::new(
            "c1",
            "fs_write",
            json!({"path": "a.txt", "content": "x"}),
            "/ws",
        ));
        assert!(result.is_ok(), "{}", result.output);
        assert!(!approved.load(Ordering::SeqCst));
    }

    #[test]
    fn preapproved_asks_skip_the_second_approver_but_still_deny() {
        struct NamePolicy;
        impl Policy for NamePolicy {
            fn decide(&self, call: &Call) -> (crate::Decision, String) {
                match call.name.as_str() {
                    "probe-ask" => (crate::Decision::Ask, "needs consent".into()),
                    "probe-deny" => (crate::Decision::Deny, "forbidden".into()),
                    _ => (crate::Decision::Allow, String::new()),
                }
            }
        }

        struct Counting(Arc<std::sync::atomic::AtomicUsize>);
        impl Approver for Counting {
            fn approve(&self, _request: ApprovalRequest) -> std::result::Result<bool, String> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(true)
            }
        }

        let asks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let tool = Arc::new(NamedProbe {
            name: "probe-ask",
            approved: Arc::new(AtomicBool::new(false)),
        });
        let registry = Registry::new(vec![tool as Arc<dyn Tool>]);
        let executor = Executor::from_registry(
            registry,
            ExecutorOptions {
                policy: Some(Arc::new(NamePolicy)),
                approver: Some(Arc::new(Counting(Arc::clone(&asks)))),
                workspace: "/ws".into(),
                ..ExecutorOptions::default()
            },
        );

        // The first gate asks once, as it should.
        let first = executor.run(Call::new("c1", "probe-ask", json!({}), "/ws"));
        assert!(first.is_ok(), "{}", first.output);
        assert_eq!(asks.load(Ordering::SeqCst), 1);

        // The outer gate already obtained that consent; it must not ask a
        // second time for the same logical call.
        let second =
            executor
                .with_preapproved_asks()
                .run(Call::new("c2", "probe-ask", json!({}), "/ws"));
        assert!(second.is_ok(), "{}", second.output);
        assert_eq!(asks.load(Ordering::SeqCst), 1, "one consent per call");

        // Preapproval is consent, not amnesty: a deny still denies and still
        // does not reach the tool.
        let denied =
            executor
                .with_preapproved_asks()
                .run(Call::new("c3", "probe-deny", json!({}), "/ws"));
        assert!(!denied.is_ok(), "{}", denied.output);
        assert_eq!(asks.load(Ordering::SeqCst), 1);

        // An outer gate can also approve an explicit escalate:true. That proof
        // must survive the second gate; otherwise an approved outside path is
        // rejected by the tool even though the operator said yes.
        let escalation = Arc::new(AtomicBool::new(false));
        let registry = Registry::new(vec![Arc::new(NamedProbe {
            name: "probe-ask",
            approved: Arc::clone(&escalation),
        }) as Arc<dyn Tool>]);
        let escalating = Executor::from_registry(
            registry,
            ExecutorOptions {
                policy: Some(Arc::new(NamePolicy)),
                approver: None,
                workspace: "/ws".into(),
                ..ExecutorOptions::default()
            },
        );
        let allowed = escalating
            .with_preapproved_asks_and_escalation()
            .run(Call::new("c4", "probe-ask", json!({}), "/ws"));
        assert!(allowed.is_ok(), "{}", allowed.output);
        assert!(
            escalation.load(Ordering::SeqCst),
            "the outer escalation proof reaches the tool"
        );
    }

    #[test]
    fn with_workspace_retargets_the_same_registry_and_policy() {
        struct WorkspaceEcho;
        impl Tool for WorkspaceEcho {
            fn spec(&self) -> ToolSpec {
                ToolSpec {
                    name: "probe".into(),
                    description: "echo the call workspace".into(),
                    schema: json!({"type": "object"}),
                }
            }
            fn call(&self, call: Call) -> Result {
                Result::ok(call.workspace)
            }
        }

        let executor = Executor::from_registry(
            Registry::new(vec![Arc::new(WorkspaceEcho) as Arc<dyn Tool>]),
            ExecutorOptions {
                workspace: "/parent".into(),
                ..ExecutorOptions::default()
            },
        );
        let child = executor.with_workspace("/child");
        assert_eq!(executor.workspace(), "/parent");
        assert_eq!(child.workspace(), "/child");
        let result = child.run(Call::new("c1", "probe", json!({}), child.workspace()));
        assert!(result.is_ok(), "{}", result.output);
        assert_eq!(result.output, "/child");
    }

    struct Decorate;

    impl ToolMiddleware for Decorate {
        fn before(&self, call: &Call) -> Option<Result> {
            (call.id == "veto").then(|| Result::error("hook_denied", "stopped"))
        }

        fn after(&self, _call: &Call, mut result: Result) -> Result {
            result.output = format!("{} [hooked]", result.output);
            result
        }
    }

    #[test]
    fn weak_registry_handle_breaks_the_cycle_and_refuses_after_drop() {
        struct Echo;
        impl Tool for Echo {
            fn spec(&self) -> ToolSpec {
                ToolSpec {
                    name: "echo".into(),
                    description: "echo".into(),
                    schema: json!({"type": "object"}),
                }
            }
            fn call(&self, _call: Call) -> Result {
                Result::ok("ok")
            }
        }

        let registry = Arc::new(Registry::new(vec![Arc::new(Echo) as Arc<dyn Tool>]));
        let executor = Executor::new_weak(
            Arc::downgrade(&registry),
            ExecutorOptions {
                workspace: "/ws".into(),
                ..ExecutorOptions::default()
            },
        );
        assert_eq!(executor.specs().len(), 1);
        assert!(executor
            .run(Call::new("c1", "echo", json!({}), "/ws"))
            .is_ok());

        drop(registry);
        assert!(executor.specs().is_empty());
        let after = executor.run(Call::new("c2", "echo", json!({}), "/ws"));
        assert!(!after.is_ok());
    }

    #[test]
    fn middleware_wraps_every_nested_batch_call_and_can_short_circuit() {
        let probe = Arc::new(BatchProbe {
            name: "read",
            safe: true,
            rendezvous: 0,
            active: Arc::new(AtomicUsize::new(0)),
            max_active: Arc::new(AtomicUsize::new(0)),
        });
        let executor = Executor::from_registry(
            Registry::new(vec![probe as Arc<dyn Tool>]),
            ExecutorOptions {
                workspace: "/ws".into(),
                middleware: Some(Arc::new(Decorate)),
                ..ExecutorOptions::default()
            },
        );
        let calls = vec![
            Call::new("veto", "read", json!({}), "/ws"),
            Call::new("ok", "read", json!({}), "/ws"),
        ];
        let results = executor.run_batch(calls, 1);
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].code, "hook_denied");
        assert_eq!(results[0].output, "stopped");
        assert_eq!(results[1].output, "read:ok [hooked]");
    }
}
