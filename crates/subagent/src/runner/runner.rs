//! The delegation runner: a bounded pool of concurrent children, one tool,
//! fresh child logs.
//!
//! `Runner::run` is public for embedders that want to drive a child directly;
//! the `subagent` tool is the normal entry point. A direct call still goes
//! through the depth check only via `tool()` — `run` itself is the primitive.

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Condvar, Mutex};

use h_agent_agent::search::SearchingRunner;
use h_agent_agent::{Cancel, EventLog, ToolResult, ToolRunner};
use h_agent_core::{Error, ErrorKind, EventType, Result};
use h_agent_llm::{ToolCall, ToolSpec};
use h_agent_tool::{
    Call as ToolCallInput, Executor, ExecutorOptions, Limits, Policy, Registry, Tool,
    CODE_CANCELLED, CODE_IO_ERROR,
};
use serde_json::Value;

use crate::backend::Backend;
use crate::child::{open_child_log, read_child_facts, reopen_child_log, write_end, ChildRun};
use crate::control::{INTERRUPT_NAME, LIST_NAME, SEND_NAME, WAIT_NAME};
use crate::descriptor::{Inherit, Mode, ToolFilter};
use crate::lock::ChildLock;
use crate::options::{Options, DEFAULT_MAX_ACTIVE, DEFAULT_MAX_DEPTH};
use crate::structured::{GuardedTool, StructuredOutputTool, STRUCTURED_OUTPUT_TOOL};
use crate::tool::{DelegateTool, DepthExceeded, TOOL_NAME};

/// The generic subagent kind reported to lifecycle hooks. This tree has one
/// delegation role; per-persona filters narrow tools without changing it.
const SUBAGENT_TYPE: &str = "general-purpose";

/// How a message reaches a child. [`Runner::send_message`] maps `Steer` to the
/// durable `next-step` queue (seen before the next model step) and `Queue` to
/// `next-turn` (a fresh turn after the current one). The older synchronous
/// [`Runner::deliver`] still appends a turn directly for callers that drive a
/// child outside the inbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    Queue,
    Steer,
}

/// What `Runner::send_message` accepted. The durable message is already in the
/// child's log when this returns; `started` says a detached wake thread was
/// launched because the child was idle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendReceipt {
    pub child_id: String,
    pub message_id: String,
    pub delivery: Delivery,
    pub started: bool,
}

/// What a direct `Runner::run` call needs from its caller. The tool builds one
/// of these internally; there is no context parameter on `h_agent_tool::Tool`.
#[derive(Clone, Default)]
pub struct CallContext {
    /// Polled by the child agent at every stream boundary.
    pub cancel: Cancel,
    /// Overrides `Options::parent_session_id` when non-empty.
    pub parent_session_id: String,
    /// Overrides `Options::workspace` when non-empty.
    pub workspace: String,
    /// A per-call tool restriction. When set it replaces `Options::tool_filter`
    /// for this child only; when absent the runner-level filter applies.
    pub tool_filter: Option<ToolFilter>,
    /// The persona recorded on the child descriptor for this call.
    pub persona: Option<String>,
    /// Run this child in a fresh git worktree. The parent tree must be clean;
    /// setup fails closed rather than silently sharing a writable tree.
    pub isolate: bool,
    /// Fresh context (default) or a one-time snapshot of the parent's completed
    /// turns copied into the child log before the child starts.
    pub inherit: Inherit,
    /// In-memory steering text polled before every model step after the first.
    /// Team workers use this to surface mailbox messages that arrive while the
    /// worker is running. Durable inbox rows remain the normal subagent path;
    /// this seam is for callers whose live channel lives outside the session log.
    pub steering: Option<h_agent_agent::SteeringHook>,
}

/// A counting semaphore with a cancellable wait: up to `capacity` children run
/// at once, the rest queue. Both release and cancellation notify the shared
/// pair, so a queued call wakes up without polling or sleeping — it re-checks its
/// `Cancel` after each wake.
pub(crate) struct Semaphore {
    capacity: usize,
    free: Mutex<usize>,
    wake: Arc<(Mutex<()>, Condvar)>,
}

impl Semaphore {
    fn new(wake: Arc<(Mutex<()>, Condvar)>, capacity: usize) -> Self {
        let capacity = capacity.max(1);
        Self {
            capacity,
            free: Mutex::new(capacity),
            wake,
        }
    }

    /// Take one slot if a slot is free. Non-blocking; the caller waits on the
    /// condition variable and tries again.
    fn try_acquire(&self) -> bool {
        let Ok(mut free) = self.free.lock() else {
            return false;
        };
        if *free > 0 {
            *free -= 1;
            true
        } else {
            false
        }
    }

    pub(crate) fn release(&self) {
        if let Ok(guard) = self.wake.0.lock() {
            if let Ok(mut free) = self.free.lock() {
                *free = (*free + 1).min(self.capacity);
            }
            self.wake.1.notify_all();
            drop(guard);
        }
    }
}

/// Delegation runner. Wrap in an `Arc` to obtain its tool.
pub struct Runner {
    options: Options,
    max_depth: usize,
    sem: Semaphore,
    /// Serialises operations on one child's log (resume vs resume). Two callers
    /// appending to one child at once would interleave turns.
    lock: ChildLock,
}

/// Everything a fresh local child needs after validation and setup. Kept
/// separate from execution so a background start can open the child log and
/// return its id before the model call begins.
struct PreparedLocal {
    out: ChildRun,
    store: Arc<h_agent_session::Store>,
    agent: h_agent_agent::Agent,
    cancel: Cancel,
    worktree: Option<crate::worktree::Worktree>,
    mode: Mode,
}

/// Identity a parent reserves for a backend child before the worker starts.
/// Cloned into the caller snapshot and into the worker thread so both sides
/// agree on the session id, catalog row and worktree attached to the run.
#[derive(Clone)]
struct BackendChildIdentity {
    id: String,
    path: std::path::PathBuf,
    model: String,
    name: Option<String>,
    catalog: Option<Value>,
    mode: Mode,
    depth: usize,
    workspace: String,
    worktree: Option<String>,
    worktree_branch: Option<String>,
}

impl BackendChildIdentity {
    fn snapshot(&self) -> ChildRun {
        ChildRun {
            id: self.id.clone(),
            path: self.path.clone(),
            model: self.model.clone(),
            name: self.name.clone(),
            catalog: self.catalog.clone(),
            mode: self.mode,
            depth: self.depth,
            workspace: self.workspace.clone(),
            worktree: self.worktree.clone(),
            worktree_branch: self.worktree_branch.clone(),
            ..ChildRun::default()
        }
    }
}

/// Validated inputs for a fresh child, before deciding local vs backend.
struct NewChildPlan {
    model: String,
    system: String,
    workspace: String,
    tool_filter: Option<ToolFilter>,
    persona: Option<String>,
    parent: String,
    depth: usize,
    schema: Option<Value>,
    worktree: Option<crate::worktree::Worktree>,
    fork_history: Option<crate::fork::ParentHistory>,
    mode: Mode,
    label: Option<String>,
    cancel: Cancel,
    steering: Option<h_agent_agent::SteeringHook>,
    backend: Option<Arc<dyn Backend>>,
}

/// A snapshot of a child that has been created but has not run a turn yet.
/// Background starts return this to the parent immediately; the turn's result
/// arrives later through the settlement notice.
fn started_child(out: &ChildRun) -> ChildRun {
    ChildRun {
        id: out.id.clone(),
        path: out.path.clone(),
        model: out.model.clone(),
        name: out.name.clone(),
        catalog: out.catalog.clone(),
        mode: out.mode,
        depth: out.depth,
        descriptor: out.descriptor.clone(),
        workspace: out.workspace.clone(),
        worktree: out.worktree.clone(),
        worktree_branch: out.worktree_branch.clone(),
        ..ChildRun::default()
    }
}

/// The four tools that act on a session's own children. They are re-bound per
/// child rather than inherited through the parent's tool runner.
fn is_control_tool(name: &str) -> bool {
    matches!(name, LIST_NAME | WAIT_NAME | SEND_NAME | INTERRUPT_NAME)
}

/// Fold lifecycle-hook context into a prompt before it crosses an external
/// backend boundary, where there is no in-process Agent to inject into.
fn with_hook_context(prompt: &str, contexts: &[String]) -> String {
    if contexts.is_empty() {
        return prompt.to_string();
    }
    let prefix = contexts
        .iter()
        .map(|context| format!("[hook context]\n{context}"))
        .collect::<Vec<_>>()
        .join("\n\n");
    if prompt.trim().is_empty() {
        prefix
    } else {
        format!("{prefix}\n\n{prompt}")
    }
}

impl Runner {
    /// Validate the options and freeze the effective max depth.
    pub fn new(options: Options) -> Result<Self> {
        options.validate()?;
        let wake = options.canceller.wake_pair();
        let max_depth = if options.max_depth == 0 {
            DEFAULT_MAX_DEPTH
        } else {
            options.max_depth
        };
        let capacity = if options.max_active == 0 {
            DEFAULT_MAX_ACTIVE
        } else {
            options.max_active
        };
        Ok(Self {
            options,
            max_depth,
            sem: Semaphore::new(wake, capacity),
            lock: ChildLock::new(),
        })
    }

    /// The tool advertised to the model. At the depth limit this is a tool
    /// that always returns `depth_exceeded` — it is never unregistered.
    pub fn tool(self: &Arc<Self>) -> Arc<dyn Tool> {
        if self.options.depth >= self.max_depth {
            Arc::new(DepthExceeded {
                depth: self.options.depth,
                max_depth: self.max_depth,
            })
        } else {
            Arc::new(DelegateTool {
                runner: Arc::clone(self),
            })
        }
    }

    /// Effective depth limit (zero in `Options` became `DEFAULT_MAX_DEPTH`).
    pub fn max_depth(&self) -> usize {
        self.max_depth
    }

    /// The list/wait/message/interrupt tools over this runner's children.
    /// When the parent session is unknown the tree tools still register but
    /// refuse each call — a listing that cannot say whose children it lists
    /// would be guessing.
    pub fn control_tools(self: &Arc<Self>) -> Vec<Arc<dyn Tool>> {
        crate::control::control_tools(self)
    }

    /// The options this runner was built with.
    pub fn options(&self) -> &Options {
        &self.options
    }

    /// The named-provider registry this runner consults. Register a backend here
    /// (through a clone of the handle) and set `Options::backend_name` to route
    /// children to it.
    pub fn providers(&self) -> &crate::providers::Providers {
        &self.options.providers
    }

    /// Which backend a child runs on, if any: the directly-set `backend` wins,
    /// else the name is resolved through the provider registry. A name that is
    /// not registered is an error — a typo must not silently run in-process.
    fn resolve_backend(&self) -> Result<Option<Arc<dyn Backend>>> {
        if let Some(backend) = &self.options.backend {
            return Ok(Some(Arc::clone(backend)));
        }
        match &self.options.backend_name {
            None => Ok(None),
            Some(name) => match self.options.providers.get(name) {
                Some(backend) => Ok(Some(backend)),
                None => Err(Error::new(
                    ErrorKind::NotFound,
                    format!("subagent: no provider named {name:?} is registered"),
                )),
            },
        }
    }

    /// Stop a running or queued child by its id. Returns whether a live child was
    /// found and cancelled. Works in-process: the child registers its cancel
    /// token under its own id for the duration of its run.
    pub fn interrupt(&self, child_id: &str) -> bool {
        self.options.canceller.cancel_call(child_id)
    }

    /// Honour a cross-process interrupt marker (`<data_dir>/sessions/<id>.cancel`)
    /// while this child runs: when the file appears, trip the same cancel token
    /// `interrupt` would. Returns a stop flag and the watcher handle; the caller
    /// sets the flag and joins after the run so the watcher never outlives it.
    fn watch_cancel(
        &self,
        child_id: &str,
    ) -> (
        Arc<std::sync::atomic::AtomicBool>,
        std::thread::JoinHandle<()>,
    ) {
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop = Arc::clone(&done);
        let data_dir = self.options.data_dir.clone();
        let id = child_id.to_string();
        let canceller = self.options.canceller.clone();
        let handle = std::thread::spawn(move || {
            use std::sync::atomic::Ordering;
            while !stop.load(Ordering::SeqCst) {
                if crate::cancel_file::is_requested(&data_dir, &id) {
                    canceller.cancel_call(&id);
                    let _ = crate::cancel_file::clear(&data_dir, &id);
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        });
        (done, handle)
    }

    /// Register the cancel handle and start the marker watcher as one step so
    /// every child entry point pairs them the same way.
    fn begin_child_watch(
        &self,
        child_id: &str,
        cancel: &Cancel,
    ) -> (Arc<AtomicBool>, std::thread::JoinHandle<()>) {
        self.options
            .canceller
            .register(child_id.to_string(), cancel.clone());
        self.watch_cancel(child_id)
    }

    fn end_child_watch(
        &self,
        child_id: &str,
        watch_done: Arc<AtomicBool>,
        watcher: std::thread::JoinHandle<()>,
    ) {
        self.options.canceller.unregister(child_id);
        watch_done.store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = watcher.join();
    }

    /// Run one turn of a local agent with cancellation registration, the
    /// cross-process marker watcher, start/queue draining and cleanup around it.
    fn run_watched_turn<F>(
        &self,
        child_id: &str,
        store: &h_agent_session::Store,
        agent: &h_agent_agent::Agent,
        cancel: &Cancel,
        run: F,
    ) -> (h_agent_agent::RunResult, Option<Error>, u64)
    where
        F: FnOnce() -> (h_agent_agent::RunResult, Option<Error>),
    {
        let (watch_done, watcher) = self.begin_child_watch(child_id, cancel);
        let floor = store.last_seq();
        self.fire_subagent_start(child_id, agent);
        let (run_result, loop_error) = run();
        let (run_result, loop_error) =
            self.drain_queued(agent, run_result, loop_error, cancel.is_cancelled());
        self.end_child_watch(child_id, watch_done, watcher);
        (run_result, loop_error, floor)
    }

    /// Fold a finished local turn into the child snapshot the callers return.
    fn apply_local_turn_result(
        out: &mut ChildRun,
        store: &h_agent_session::Store,
        cancel: &Cancel,
        run_result: &h_agent_agent::RunResult,
        loop_error: Option<Error>,
        floor: u64,
    ) {
        out.steps = run_result.steps;
        out.error = loop_error;
        out.cancelled = cancel.is_cancelled()
            || run_result.reason == h_agent_agent::TURN_CANCELLED
            || out
                .error
                .as_ref()
                .map(h_agent_agent::is_cancelled)
                .unwrap_or(false);
        out.apply_facts(read_child_facts(store));
        out.structured = read_structured(store, floor);
    }

    /// Send more work to a continuable child, tagged with a [`Delivery`]. Both
    /// deliveries append a turn here (see [`Delivery`]); this is the named
    /// control entry point a UI or a tool uses so the intent is on the record.
    pub fn deliver(&self, child_id: &str, prompt: &str, _delivery: Delivery) -> Result<ChildRun> {
        self.resume(child_id, prompt, "", "")
    }

    /// Put a message in a child's durable inbox and, when the child is idle,
    /// wake it on a detached thread.
    ///
    /// A running child receives `Steer` as `next-step` (before its next model
    /// call) and `Queue` as `next-turn` (a fresh turn after the current one; the
    /// runner drains it before settling). An idle continuable child is woken via
    /// [`Runner::wake`], and its settlement is written to the parent inbox.
    /// A finished child is refused: there is no loop left to read the message.
    ///
    /// The enqueue is a normal `agent/inbox` row on the child log, so the fact
    /// survives a restart and readers fold it without a second ledger. A child
    /// owned by another process holds that log's lifetime write lock; while it
    /// is running, the message lands in the child's sidecar inbox instead and
    /// the running agent copies it into the log at its next claim boundary.
    pub fn send_message(
        self: &Arc<Self>,
        child_id: &str,
        text: &str,
        delivery: Delivery,
    ) -> Result<SendReceipt> {
        if !crate::child::is_child_id(child_id) {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!("subagent: not a child id: {child_id:?}"),
            ));
        }
        if text.trim().is_empty() {
            return Err(Error::new(
                ErrorKind::Invalid,
                "subagent: message must not be empty",
            ));
        }
        let path = crate::child::child_log_path(&self.options.data_dir, child_id);
        if !path.is_file() {
            return Err(Error::new(
                ErrorKind::NotFound,
                format!("subagent: no such child session: {}", path.display()),
            ));
        }
        let store = h_agent_session::Store::open(
            &path,
            h_agent_session::Options {
                no_fsync: true,
                ..h_agent_session::Options::default()
            },
        )?;
        // Stream the fold instead of cloning the whole child log into a Vec:
        // live delivery runs against long-running children and only needs the
        // inbox queues plus the last lifecycle boundary.
        let (_, status) = read_child_inbox(&store)?;
        if status == "finished" {
            return Err(Error::new(
                ErrorKind::Refused,
                format!("subagent: child {child_id} already ended and cannot receive messages"),
            ));
        }
        let mut msg = h_agent_agent::inbox::Msg::new(text)?;
        if !self.options.parent_session_id.trim().is_empty() {
            msg = msg.with_source(format!("agent:{}", self.options.parent_session_id));
        }
        let target = match delivery {
            Delivery::Steer => h_agent_agent::inbox::Target::NextStep,
            Delivery::Queue => h_agent_agent::inbox::Target::NextTurn,
        };
        let sidecar = h_agent_agent::inbox_sidecar::Sidecar::new(crate::child::child_inbox_path(
            &self.options.data_dir,
            child_id,
        ));
        // Read-decide-append must be one transaction: another thread in this
        // process (the running child) may claim or enqueue between our fold and
        // append, and the splice index is relative to that snapshot. The
        // exclusive lock serialises both same-process handles and other
        // processes; if another process owns the child, fall back to its
        // sidecar while it is running, or wait for the lock when it is idle.
        let guard = match store.try_lock_exclusive() {
            Ok(guard) => guard,
            Err(error) if error.kind() == ErrorKind::Conflict => {
                let side_guard = sidecar.lock()?;
                let (_, current) = read_child_inbox(&store)?;
                if current == "finished" {
                    return Err(Error::new(
                        ErrorKind::Refused,
                        format!(
                            "subagent: child {child_id} already ended and cannot receive messages"
                        ),
                    ));
                }
                if current == "running" || current == "empty" {
                    let record = h_agent_agent::inbox_sidecar::Record::from_msg(&msg, target);
                    sidecar.append_locked(&record)?;
                    drop(side_guard);
                    return Ok(SendReceipt {
                        child_id: child_id.to_string(),
                        message_id: msg.id.clone(),
                        delivery,
                        started: false,
                    });
                }
                drop(side_guard);
                store.lock_exclusive()?
            }
            Err(error) => return Err(error),
        };
        let (pending, status) = read_child_inbox(&store)?;
        if status == "finished" {
            return Err(Error::new(
                ErrorKind::Refused,
                format!("subagent: child {child_id} already ended and cannot receive messages"),
            ));
        }
        if status != "running" && status != "idle" {
            return Err(Error::new(
                ErrorKind::Refused,
                format!("subagent: child {child_id} is not ready to receive messages ({status})"),
            ));
        }
        let event = h_agent_agent::inbox::enqueue(child_id, target, &pending, &msg);
        store.append(&event)?;
        let message_id = msg.id.clone();
        let started = status == "idle";
        drop(guard);
        if started {
            let runner = Arc::clone(self);
            let id = child_id.to_string();
            std::thread::spawn(move || match runner.wake(&id) {
                Ok(Some(out)) => {
                    let _ = runner.leave_settlement(&Ok(out));
                }
                Ok(None) => {}
                Err(error) => {
                    let _ = runner.leave_settlement(&Err(error));
                }
            });
        }
        Ok(SendReceipt {
            child_id: child_id.to_string(),
            message_id,
            delivery,
            started,
        })
    }

    /// Wake a continuable child to drain its durable inbox. Returns `None` when
    /// another waker already consumed the messages, so two racing wake threads
    /// never produce two settlement notices.
    pub fn wake(&self, child_id: &str) -> Result<Option<ChildRun>> {
        self.lock.run(child_id, || self.wake_locked(child_id))
    }

    fn wake_locked(&self, child_id: &str) -> Result<Option<ChildRun>> {
        if self.options.canceller.is_cancelled() {
            return Err(h_agent_agent::cancelled_error());
        }
        if self.resolve_backend()?.is_some() {
            return Err(Error::new(
                ErrorKind::Refused,
                "subagent: an external backend child has no local inbox to wake",
            ));
        }
        let (mut out, store, agent, cancel, _model, _schema) =
            self.open_continuable_agent(child_id, "", "")?;
        let (watch_done, watcher) = self.begin_child_watch(&out.id, &cancel);
        let floor = store.last_seq();
        self.fire_subagent_start(&out.id, &agent);
        let (results, loop_error) = agent.kick();
        self.end_child_watch(&out.id, watch_done, watcher);
        self.fire_subagent_stop(
            &out.id,
            if loop_error.is_some() {
                "aborted"
            } else {
                "completed"
            },
        );
        if results.is_empty() {
            if let Some(error) = loop_error {
                return Err(error);
            }
            return Ok(None);
        }
        let last = results.last().cloned().unwrap_or_default();
        out.steps = results.iter().map(|run| run.steps).sum();
        out.error = loop_error;
        out.cancelled = cancel.is_cancelled()
            || last.reason == h_agent_agent::TURN_CANCELLED
            || out
                .error
                .as_ref()
                .map(h_agent_agent::is_cancelled)
                .unwrap_or(false);
        let facts = read_child_facts(&store);
        out.apply_facts(facts);
        out.structured = read_structured(&store, floor);
        Ok(Some(out))
    }

    pub(crate) fn semaphore(&self) -> &Semaphore {
        &self.sem
    }

    /// Start a child on a background thread and leave its settlement in the
    /// parent's durable queue instead of returning it to the caller.
    ///
    /// This is the asynchronous shape DSH calls a "settled notice": the caller
    /// delegates and moves on, and the result arrives later as a `next-turn`
    /// message. Two things make that honest here. The child runs in its own
    /// session log, so nothing about it depends on this process staying alive.
    /// And the notice is an `agent/inbox` row on the parent log, so a parent
    /// that was restarted between delegation and settlement still finds it.
    ///
    /// A runner with no `parent_log` cannot deliver anything, so this refuses up
    /// front rather than spawning a thread whose only outcome is a lost result.
    pub fn spawn(
        self: &Arc<Self>,
        ctx: CallContext,
        prompt: impl Into<String>,
        label: Option<String>,
    ) -> Result<()> {
        self.spawn_with(ctx, prompt, "", "", Mode::Continuable, label)
    }

    /// Start a background child with the full per-call inputs the synchronous
    /// path already accepts: system override, model override and creation mode.
    ///
    /// Kept separate from [`Runner::spawn`] so existing embedders keep the
    /// historical continuable default while the tool can honour `continuable`
    /// and per-call overrides for background work too. Dropping those inputs
    /// here would make a background child silently different from the same
    /// foreground delegation.
    pub fn spawn_with(
        self: &Arc<Self>,
        ctx: CallContext,
        prompt: impl Into<String>,
        system: impl Into<String>,
        model: impl Into<String>,
        mode: Mode,
        label: Option<String>,
    ) -> Result<()> {
        self.spawn_prepared(ctx, prompt, system, model, None, mode, label)
            .map(|_| ())
    }

    /// Start a background child and return its created session snapshot
    /// immediately. For a local child the log, id, reserved name and catalog
    /// row exist before this returns, so the parent can list, steer, interrupt
    /// or resume it without racing the worker thread. Setup failures are
    /// returned synchronously; only the turn itself happens in the background.
    ///
    /// A backend that advertises `preallocates_child_id` (the shipped process
    /// backend) gets the same preallocated id/name/catalog snapshot and must
    /// echo that id back. A third-party backend that cannot do that still
    /// starts in the thread and returns an empty snapshot; its settlement still
    /// arrives in the parent queue.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_prepared(
        self: &Arc<Self>,
        ctx: CallContext,
        prompt: impl Into<String>,
        system: impl Into<String>,
        model: impl Into<String>,
        structured_schema: Option<Value>,
        mode: Mode,
        label: Option<String>,
    ) -> Result<ChildRun> {
        if self.options.parent_log.is_none() {
            return Err(Error::new(
                ErrorKind::Invalid,
                "subagent: spawn needs a parent log to deliver its notice to",
            ));
        }
        let prompt = prompt.into();
        let system = system.into();
        let model = model.into();
        let plan = self.plan_new_child(
            &ctx,
            &system,
            &model,
            structured_schema,
            mode,
            label.as_deref(),
        )?;

        if let Some(backend) = plan.backend.clone() {
            // A backend that preallocates child ids lets the parent reserve the
            // id, name and catalog row before returning — the same handshake
            // the local path gives. Backends that cannot do that keep the old
            // behaviour: start in the thread and return an empty snapshot.
            if backend.preallocates_child_id() {
                let identity = match self.prepare_backend_child(&plan) {
                    Ok(identity) => identity,
                    Err(error) => {
                        if let Some(tree) = &plan.worktree {
                            let _ = tree.discard();
                        }
                        return Err(error);
                    }
                };
                let started = identity.snapshot();
                let cancel = ctx.cancel.clone();
                let runner = Arc::clone(self);
                std::thread::spawn(move || {
                    let id = identity.id.clone();
                    if !runner.acquire(&cancel) {
                        if let Some(tree) = &plan.worktree {
                            let _ = tree.discard();
                        }
                        let _ = runner.leave_settlement(&Err(h_agent_core::Error::new(
                            ErrorKind::Refused,
                            format!("subagent: child {id} was cancelled before it started"),
                        )));
                        return;
                    }
                    let out = match runner.run_backend_child(&prompt, plan, backend, Some(identity))
                    {
                        Ok(out) => Ok(out),
                        Err(error) if !error.message().contains(&id) => {
                            Err(h_agent_core::Error::new(
                                error.kind(),
                                format!("child {id}: {}", error.message()),
                            ))
                        }
                        Err(error) => Err(error),
                    };
                    runner.semaphore().release();
                    let _ = runner.leave_settlement(&out);
                });
                return Ok(started);
            }
            // No synchronous id exists for this external backend; refuse fork
            // already happened in plan_new_child. Run the existing blocking
            // backend call in the background and settle it when it returns.
            let cancel = ctx.cancel.clone();
            let runner = Arc::clone(self);
            std::thread::spawn(move || {
                if !runner.acquire(&cancel) {
                    if let Some(tree) = &plan.worktree {
                        let _ = tree.discard();
                    }
                    let _ = runner.leave_settlement(&Err(h_agent_core::Error::new(
                        ErrorKind::Refused,
                        "subagent: the child was cancelled before it started",
                    )));
                    return;
                }
                let out = runner.run_backend_child(&prompt, plan, backend, None);
                runner.semaphore().release();
                let _ = runner.leave_settlement(&out);
            });
            return Ok(ChildRun {
                mode,
                ..ChildRun::default()
            });
        }

        let prepared = self.prepare_local_child(plan)?;
        let started = started_child(&prepared.out);
        let runner = Arc::clone(self);
        std::thread::spawn(move || {
            // The slot is taken inside the thread, not by the caller: a caller
            // that acquired it and returned immediately would let every
            // background child run at once, which is exactly what the pool is
            // for. Queueing here means a background delegation waits its turn
            // like a foreground one.
            if !runner.acquire(&prepared.cancel) {
                let out = runner.discard_prepared(prepared);
                let _ = runner.leave_settlement(&Ok(out));
                return;
            }
            let out = runner.execute_prepared(prepared, &prompt);
            runner.semaphore().release();
            let _ = runner.leave_settlement(&out);
        });
        Ok(started)
    }

    /// Resume a continuable child on a background thread, delivering this
    /// turn's settlement to the parent inbox like [`Runner::spawn`]. The
    /// caller already knows the child id (it is resuming it), so no catalog
    /// row is written and the id can be returned immediately.
    pub fn spawn_resume(
        self: &Arc<Self>,
        child_id: impl Into<String>,
        prompt: impl Into<String>,
        system: impl Into<String>,
        model: impl Into<String>,
    ) -> Result<()> {
        if self.options.parent_log.is_none() {
            return Err(Error::new(
                ErrorKind::Invalid,
                "subagent: background resume needs a parent log to deliver its notice to",
            ));
        }
        let runner = Arc::clone(self);
        let child_id = child_id.into();
        let prompt = prompt.into();
        let system = system.into();
        let model = model.into();
        std::thread::spawn(move || {
            let cancel = Cancel::default();
            if !runner.acquire(&cancel) {
                let _ = runner.leave_settlement(&Err(h_agent_core::Error::new(
                    ErrorKind::Refused,
                    "subagent: the resumed child was cancelled before it started",
                )));
                return;
            }
            let out = runner.resume(&child_id, &prompt, &system, &model);
            runner.semaphore().release();
            let _ = runner.leave_settlement(&out);
        });
        Ok(())
    }

    /// Record how a child ended as a `next-turn` message for the parent. The
    /// notice is the same text the synchronous path would have returned, so a
    /// reader cannot tell which delivery shape a child used from its words
    /// alone -- only from the row.
    fn leave_settlement(&self, out: &Result<ChildRun>) -> Result<()> {
        let Some(path) = self.options.parent_log.as_ref() else {
            return Ok(());
        };
        let notice = match out {
            Ok(run) => {
                let name = run.name.clone().unwrap_or_else(|| run.id.clone());
                let mut notice = crate::continuation::settlement_notice(
                    &name,
                    run.stop_reason(),
                    run.mode,
                    &run.text,
                    run.structured.as_ref(),
                );
                // A background child can carry a schema (a receipt) just like a
                // foreground one; when it settles cleanly without submitting it,
                // say so instead of letting its prose pass for the receipt.
                if run.structured_required
                    && run.structured.is_none()
                    && run.stop_reason() == "completed"
                {
                    notice.push_str(
                        "\nbad output: the child finished without submitting the structured result that was required — its closing text is not a receipt",
                    );
                }
                // A background result arrives a turn later, when the original
                // tool result is out of reach. Carry the session id with the
                // notice so the parent can steer or resume the same child
                // instead of starting a fresh one from memory.
                notice.push_str(&format!("\nsession: {}", run.id));
                let guidance =
                    crate::continuation::settlement_guidance(run.stop_reason(), run.mode, &run.id);
                if !guidance.is_empty() {
                    notice.push('\n');
                    notice.push_str(&guidance);
                }
                notice
            }
            // A child that never started has no closing text to quote, but the
            // parent still has to learn that its delegation went nowhere.
            Err(e) => format!(
                "a delegated child failed before it settled: {}",
                e.message()
            ),
        };
        let store = h_agent_session::Store::open(path, h_agent_session::Options::default())?;
        let mut pending = h_agent_agent::inbox::Inbox::default();
        store.read_from(0, |ev| {
            h_agent_agent::inbox::apply(&mut pending, ev);
            Ok(())
        })?;
        let msg = h_agent_agent::inbox::Msg::new(notice)?.with_source("subagent");
        let event = h_agent_agent::inbox::enqueue(
            &self.options.parent_session_id,
            h_agent_agent::inbox::Target::NextTurn,
            &pending,
            &msg,
        );
        store.append(&event)?;
        Ok(())
    }

    /// Acquire one of the concurrent slots. Returns `false` if cancelled while
    /// queued — the caller must turn that into a `cancelled` tool result.
    pub(crate) fn acquire(&self, cancel: &Cancel) -> bool {
        let wake = &self.sem.wake;
        let mut guard = match wake.0.lock() {
            Ok(g) => g,
            Err(_) => return false,
        };
        loop {
            if cancel.is_cancelled() || self.options.canceller.is_cancelled() {
                return false;
            }
            if self.sem.try_acquire() {
                return true;
            }
            guard = match wake.1.wait(guard) {
                Ok(g) => g,
                Err(_) => return false,
            };
        }
    }

    /// Run one child session and return its log-derived outcome.
    ///
    /// Setup failures (bad options, log creation, head write, agent
    /// construction) are `Err`. A failure after the child started is reported
    /// in `ChildRun::error` so the terminal `session/end` is still written.
    pub fn run(
        &self,
        ctx: &CallContext,
        prompt: &str,
        system_override: &str,
        model_override: &str,
    ) -> Result<ChildRun> {
        self.run_with_schema(ctx, prompt, system_override, model_override, None)
    }

    /// Like [`Runner::run`] but lets the caller supply a result schema for this
    /// one child, overriding `Options::structured_schema`. When a schema is in
    /// effect the child must finish by calling `structured_output`; a run that
    /// never does is reported as `bad_output` by the tool, not as a success.
    pub fn run_with_schema(
        &self,
        ctx: &CallContext,
        prompt: &str,
        system_override: &str,
        model_override: &str,
        structured_schema: Option<Value>,
    ) -> Result<ChildRun> {
        self.run_child(
            ctx,
            prompt,
            system_override,
            model_override,
            structured_schema,
            Mode::OneShot,
            None,
        )
    }

    /// Run one child session with an explicit creation mode. A `OneShot` child
    /// writes a terminal `session/end` when it finishes; a `Continuable` child
    /// stays open (its last `turn/end` is its resting state) so
    /// [`Runner::resume`] may append another turn later.
    // Eight parameters is the honest shape here: the four the run has always
    // taken, plus the schema, the mode and the label. Bundling them into a
    // struct would only move the count, not the coupling.
    #[allow(clippy::too_many_arguments)]
    pub fn run_child(
        &self,
        ctx: &CallContext,
        prompt: &str,
        system_override: &str,
        model_override: &str,
        structured_schema: Option<Value>,
        mode: Mode,
        label: Option<&str>,
    ) -> Result<ChildRun> {
        let plan = self.plan_new_child(
            ctx,
            system_override,
            model_override,
            structured_schema,
            mode,
            label,
        )?;
        if let Some(backend) = plan.backend.clone() {
            return self.run_backend_child(prompt, plan, backend, None);
        }
        let prepared = self.prepare_local_child(plan)?;
        self.execute_prepared(prepared, prompt)
    }

    /// Validate inputs and do the side-effecting admission checks (cancel,
    /// archive, fork snapshot, worktree) shared by foreground and background
    /// starts.
    #[allow(clippy::too_many_arguments)]
    fn plan_new_child(
        &self,
        ctx: &CallContext,
        system_override: &str,
        model_override: &str,
        structured_schema: Option<Value>,
        mode: Mode,
        label: Option<&str>,
    ) -> Result<NewChildPlan> {
        if ctx.cancel.is_cancelled() || self.options.canceller.is_cancelled() {
            return Err(h_agent_agent::cancelled_error());
        }
        let model = if model_override.trim().is_empty() {
            self.options.model.clone()
        } else {
            model_override.trim().to_string()
        };
        let system = if system_override.trim().is_empty() {
            self.options.system.clone()
        } else {
            system_override.trim().to_string()
        };
        let mut workspace = if ctx.workspace.is_empty() {
            self.options.workspace.clone()
        } else {
            ctx.workspace.clone()
        };
        let tool_filter = ctx
            .tool_filter
            .clone()
            .or_else(|| self.options.tool_filter.clone());
        let persona = ctx.persona.clone().or_else(|| self.options.persona.clone());
        let parent = if ctx.parent_session_id.is_empty() {
            self.options.parent_session_id.clone()
        } else {
            ctx.parent_session_id.clone()
        };
        let depth = self.options.depth + 1;
        let schema = structured_schema.or_else(|| self.options.structured_schema.clone());
        let backend = self.resolve_backend()?;
        // A backend that does not advertise fork support is refused before any
        // request is sent: silently dropping the parent snapshot would give the
        // caller a child that does not know what the parent already did.
        if let Some(backend) = &backend {
            if ctx.inherit == Inherit::Fork && !backend.forks_parent_history() {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!(
                        "subagent: inherit:fork is not supported by backend {:?} (it does not advertise fork support); use the local child or a backend that can receive the parent snapshot",
                        backend.name()
                    ),
                ));
            }
        }
        // Door one: a session that was archived starts no new children. Check
        // the effective parent (which a CallContext may override), and do it
        // before any side effect — a refused call must not leave a worktree or
        // copied snapshot behind.
        if !parent.trim().is_empty() {
            crate::archive::admit(&self.options.data_dir, &parent)?;
        }
        let fork_history = if ctx.inherit == Inherit::Fork {
            if parent.trim().is_empty() {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    "subagent: inherit:fork needs a parent session id to copy completed turns from",
                ));
            }
            Some(crate::fork::read_completed(&self.options, &parent)?)
        } else {
            None
        };
        let worktree = if ctx.isolate {
            let name = format!("{}-{}", std::process::id(), (self.options.now)());
            let tree = crate::worktree::create(&self.options.data_dir, &workspace, &name)?;
            workspace = tree.path.to_string_lossy().into_owned();
            Some(tree)
        } else {
            None
        };
        Ok(NewChildPlan {
            model,
            system,
            workspace,
            tool_filter,
            persona,
            parent,
            depth,
            schema,
            worktree,
            fork_history,
            mode,
            label: label.map(ToOwned::to_owned),
            cancel: ctx.cancel.clone(),
            steering: ctx.steering.clone(),
            backend,
        })
    }

    /// Reserve a sibling name and build the parent catalog payload for a child
    /// that already has an id. Reads the parent log; never writes it.
    fn attach_catalog_identity(&self, out: &mut ChildRun) {
        let Some(parent_log) = &self.options.parent_log else {
            return;
        };
        let committed: std::collections::BTreeSet<String> =
            crate::list::children_in_log(parent_log)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|entry| entry.name)
                .collect();
        if let Ok(name) = crate::names::reserve(&committed, None) {
            out.name = Some(name.clone());
            let entry = crate::catalog::CatalogEntry::new(out.id.clone(), out.mode).with_name(name);
            out.catalog = Some(entry.to_payload());
        }
    }

    /// Mint the id, reserve the catalog identity and describe the snapshot a
    /// background backend start returns before the worker process is spawned.
    fn prepare_backend_child(&self, plan: &NewChildPlan) -> Result<BackendChildIdentity> {
        let mut last = None;
        for _ in 0..4 {
            let id = crate::child::new_child_id((self.options.now)())?;
            let path = crate::child::child_log_path(&self.options.data_dir, &id);
            if path.exists() {
                last = Some(Error::new(
                    ErrorKind::Conflict,
                    format!("subagent: child log id collision: {id}"),
                ));
                continue;
            }
            let worktree = plan
                .worktree
                .as_ref()
                .map(|tree| tree.path.to_string_lossy().into_owned());
            let worktree_branch = plan.worktree.as_ref().map(|tree| tree.branch.clone());
            let mut identity = BackendChildIdentity {
                id,
                path,
                model: plan.model.clone(),
                name: None,
                catalog: None,
                mode: plan.mode,
                depth: plan.depth,
                workspace: plan.workspace.clone(),
                worktree,
                worktree_branch,
            };
            let mut probe = identity.snapshot();
            self.attach_catalog_identity(&mut probe);
            identity.name = probe.name;
            identity.catalog = probe.catalog;
            return Ok(identity);
        }
        Err(last.unwrap_or_else(|| {
            Error::new(
                ErrorKind::Conflict,
                "subagent: could not mint a fresh child id",
            )
        }))
    }

    /// Run a fresh child through a configured external backend. No local child
    /// log is opened: the worker owns that transcript. The parent catalog row
    /// is still reserved here because it belongs to the parent log.
    ///
    /// When `preallocated` is present the caller already handed that identity
    /// to the parent (background start), so the worker must echo the same
    /// session id and the settled run keeps the reserved name/catalog row.
    fn run_backend_child(
        &self,
        prompt: &str,
        plan: NewChildPlan,
        backend: Arc<dyn Backend>,
        preallocated: Option<BackendChildIdentity>,
    ) -> Result<ChildRun> {
        let NewChildPlan {
            model,
            system,
            workspace,
            worktree,
            schema,
            mode,
            parent,
            label,
            fork_history,
            cancel,
            ..
        } = plan;
        let start_id = preallocated
            .as_ref()
            .map(|identity| identity.id.clone())
            .unwrap_or_default();
        let contexts = self.subagent_start_context(&start_id);
        let prompt = with_hook_context(prompt, &contexts);
        let mut request = crate::backend::BackendRequest::run(&prompt, mode, workspace.clone())
            .with_system(system.clone())
            .with_model(model.clone())
            .with_data_dir(self.options.data_dir.to_string_lossy().into_owned());
        if fork_history.is_some() {
            // The worker reads the parent log from `dataDir` itself and copies
            // the completed turns before its own first turn; the request only
            // says whether to fork.
            request = request.with_inherit("fork");
        }
        if !parent.trim().is_empty() {
            request = request.with_parent(parent);
        }
        if let Some(label) = &label {
            if !label.trim().is_empty() {
                request = request.with_label(label.clone());
            }
        }
        if let Some(identity) = &preallocated {
            request = request.with_child_id(identity.id.clone());
        }
        if let Some(s) = &schema {
            request = request.with_schema(s.clone());
        }
        let called = backend.call_with_cancel(&request, &cancel);
        let stopped_cancelled = called
            .as_ref()
            .map(|outcome| outcome.stop_reason == Some(crate::backend::StopReason::Cancelled))
            .unwrap_or(false);
        let called = match called {
            Ok(outcome) => outcome.into_result(),
            Err(error) => Err(error),
        };
        let stop_id = called
            .as_ref()
            .map(|out| out.id.clone())
            .unwrap_or_else(|_| start_id.clone());
        self.fire_subagent_stop(
            &stop_id,
            if called.is_ok() {
                "completed"
            } else if stopped_cancelled || cancel.is_cancelled() {
                "cancelled"
            } else {
                "aborted"
            },
        );
        let mut out = match called {
            Ok(mut out) => {
                if let Some(identity) = &preallocated {
                    if out.id != identity.id {
                        if let Some(tree) = &worktree {
                            let _ = tree.discard();
                        }
                        return Err(Error::new(
                            ErrorKind::Refused,
                            format!(
                                "subagent backend returned session {:?} for preallocated child {:?}",
                                out.id, identity.id
                            ),
                        ));
                    }
                    out.id = identity.id.clone();
                    out.path = identity.path.clone();
                    out.name = identity.name.clone();
                    out.catalog = identity.catalog.clone();
                    out.depth = identity.depth;
                    out.workspace = identity.workspace.clone();
                }
                out
            }
            Err(error) => {
                if let Some(tree) = &worktree {
                    let _ = tree.discard();
                }
                return Err(error);
            }
        };
        out.mode = mode;
        out.structured_required = schema.is_some();
        if out.model.is_empty() {
            out.model = model;
        }
        if let Some(tree) = &worktree {
            out.worktree = Some(tree.path.to_string_lossy().into_owned());
            out.worktree_branch = Some(tree.branch.clone());
            out.worktree_diff = tree.diff(64 * 1024).ok();
        }
        if preallocated.is_none() {
            self.attach_catalog_identity(&mut out);
        }
        Ok(out)
    }

    /// Open the local child log and build its agent without running a turn.
    /// Everything that can fail synchronously (log creation, fork copy, name
    /// reservation, tool construction) happens here, so a background start can
    /// fail in the tool call instead of in a detached thread.
    fn prepare_local_child(&self, plan: NewChildPlan) -> Result<PreparedLocal> {
        let NewChildPlan {
            model,
            system,
            workspace,
            tool_filter,
            persona,
            parent,
            depth,
            schema,
            worktree,
            fork_history,
            mode,
            label,
            cancel,
            steering,
            ..
        } = plan;
        // Only an in-process child can act on a catalog: it is the one whose
        // tools this runner builds and whose `tool_search` adapter can load a
        // hidden schema. An external backend owns its own tool surface, so a
        // catalog in its system prompt would name tools it may not have.
        let system = self.system_with_catalog(system, tool_filter.as_ref());

        let fork_point = fork_history
            .as_ref()
            .map(|history| (parent.as_str(), history.at_seq, history.events.len()));
        let opened = open_child_log(
            &self.options,
            &workspace,
            &model,
            &system,
            &parent,
            depth,
            mode,
            label.as_deref(),
            tool_filter.as_ref(),
            schema.as_ref(),
            persona.as_deref(),
            fork_point,
        );
        let (mut out, store) = match opened {
            Ok(opened) => opened,
            Err(error) => {
                if let Some(tree) = &worktree {
                    let _ = tree.discard();
                }
                return Err(error);
            }
        };
        out.structured_required = schema.is_some();
        out.worktree = worktree
            .as_ref()
            .map(|tree| tree.path.to_string_lossy().into_owned());
        out.worktree_branch = worktree.as_ref().map(|tree| tree.branch.clone());

        // The fork snapshot goes in after the child's own head and descriptor
        // and before the agent starts, in one atomic batch. It is copied, not
        // linked: later parent turns never reach this child log.
        if let Some(history) = fork_history {
            if let Err(error) = crate::fork::append_to_child(&store, &out.id, history) {
                if let Some(tree) = &worktree {
                    let _ = tree.discard();
                }
                return Err(error);
            }
        }

        // Reserve a sibling name against the parent catalog and prepare the row
        // the parent loop will append. This is a read of the parent log plus a
        // `Result.meta` hand-off — never a write: the loop is the parent log's
        // only writer (AGENTS.md rule 1). A parent that has no log (a team
        // worker) gets no name and no catalog row, which is correct: its
        // transcript belongs to the board, not to a session.
        self.attach_catalog_identity(&mut out);

        let tools = match self.child_tools(
            &out.id,
            &workspace,
            schema.as_ref(),
            depth,
            tool_filter.as_ref(),
        ) {
            Ok(tools) => tools,
            Err(error) => {
                if let Some(tree) = &worktree {
                    let _ = tree.discard();
                }
                return Err(error);
            }
        };

        let store = Arc::new(store);
        let log: Arc<dyn EventLog> = store.clone();
        let mut agent_opt = h_agent_agent::Options::new(
            Arc::clone(&self.options.provider),
            log,
            model,
            out.id.clone(),
            workspace,
        );
        agent_opt.system = system;
        agent_opt.tools = tools;
        agent_opt.max_steps = self.options.effective_max_steps();
        agent_opt.clock = Arc::clone(&self.options.clock);
        agent_opt.cancel = cancel.clone();
        agent_opt.external_inbox = Some(crate::child::child_inbox_path(
            &self.options.data_dir,
            &out.id,
        ));
        agent_opt.hooks = self.options.hooks.clone();
        if let Some(steering) = steering {
            agent_opt.steering = Some(steering);
        }
        let agent = match h_agent_agent::Agent::new(agent_opt) {
            Ok(agent) => agent,
            Err(error) => {
                if let Some(tree) = &worktree {
                    let _ = tree.discard();
                }
                return Err(error);
            }
        };
        Ok(PreparedLocal {
            out,
            store,
            agent,
            cancel,
            worktree,
            mode,
        })
    }

    /// Fire `subagent-start` on the inherited hook set and return any context
    /// the hooks asked to inject. Errors stay fail-open on this edge.
    fn subagent_start_context(&self, child_id: &str) -> Vec<String> {
        if self.options.hooks.is_empty() {
            return Vec::new();
        }
        self.options
            .hooks
            .run_subagent_start(child_id, &self.options.parent_session_id, SUBAGENT_TYPE)
            .unwrap_or_default()
    }

    fn fire_subagent_start(&self, child_id: &str, agent: &h_agent_agent::Agent) {
        for context in self.subagent_start_context(child_id) {
            agent.inject_context(context);
        }
    }

    /// Fire `subagent-stop` once at a child run's terminal edge.
    fn fire_subagent_stop(&self, child_id: &str, reason: &str) {
        if self.options.hooks.is_empty() {
            return;
        }
        let _ = self.options.hooks.run_subagent_stop(
            child_id,
            &self.options.parent_session_id,
            SUBAGENT_TYPE,
            reason,
        );
    }

    /// Execute an already-prepared local child. All log/name/tool setup has
    /// happened; this is the part that talks to the model and settles.
    fn execute_prepared(&self, prepared: PreparedLocal, prompt: &str) -> Result<ChildRun> {
        let PreparedLocal {
            mut out,
            store,
            agent,
            cancel,
            worktree,
            mode,
        } = prepared;
        let (run_result, loop_error, floor) =
            self.run_watched_turn(&out.id, &store, &agent, &cancel, || agent.run(prompt));
        Self::apply_local_turn_result(&mut out, &store, &cancel, &run_result, loop_error, floor);

        out.mode = mode;
        let reason = if out.error.is_some() {
            "aborted"
        } else {
            "completed"
        };
        self.fire_subagent_stop(&out.id, reason);
        // A continuable child is not terminal: leaving it without `session/end`
        // is what makes `resume` possible later (and mirrors how an HTTP session
        // rests between turns). A one-shot child is done the moment it ends.
        if mode == Mode::OneShot {
            write_end(&store, &out.id, reason, out.turns)?;
        }
        if let Some(tree) = &worktree {
            out.worktree_diff = tree.diff(64 * 1024).ok();
        }
        Ok(out)
    }

    /// A background child was cancelled while queued, before its first turn.
    /// Keep the already-created log truthful: a one-shot child closes with
    /// `session/end{aborted}`; a continuable one stays open so the parent can
    /// resume it. Worktree is discarded because no work ran.
    fn discard_prepared(&self, prepared: PreparedLocal) -> ChildRun {
        let PreparedLocal {
            mut out,
            store,
            cancel: _,
            worktree,
            mode,
            ..
        } = prepared;
        if let Some(tree) = &worktree {
            let _ = tree.discard();
        }
        out.worktree = None;
        out.worktree_branch = None;
        out.worktree_diff = None;
        out.mode = mode;
        out.cancelled = true;
        out.error = Some(h_agent_agent::cancelled_error());
        if mode == Mode::OneShot {
            let _ = write_end(&store, &out.id, "aborted", 0);
        }
        out
    }

    /// Append another turn to a continuable child's existing log — a cold resume
    /// that works from a different process because it is driven entirely by the
    /// durable log, not by any in-memory activation. A one-shot child, a child
    /// that already ended, or a missing log all fail before a single event is
    /// written.
    pub fn resume(
        &self,
        child_id: &str,
        prompt: &str,
        system_override: &str,
        model_override: &str,
    ) -> Result<ChildRun> {
        // One child, one turn-appender at a time: a concurrent resume of the same
        // child would interleave `turn/start`/`turn/end` in its log.
        self.lock.run(child_id, || {
            self.resume_locked(child_id, prompt, system_override, model_override)
        })
    }

    fn resume_locked(
        &self,
        child_id: &str,
        prompt: &str,
        system_override: &str,
        model_override: &str,
    ) -> Result<ChildRun> {
        if self.options.canceller.is_cancelled() {
            return Err(h_agent_agent::cancelled_error());
        }
        // A backend resumes in the place the child actually ran. The local log
        // is only the truth for local children; a worker child's transcript is
        // the worker's.
        if let Some(backend) = self.resolve_backend()? {
            let contexts = self.subagent_start_context(child_id);
            let prompt = with_hook_context(prompt, &contexts);
            let mut request = crate::backend::BackendRequest::resume(child_id, prompt)
                .with_workspace(self.options.workspace.clone())
                .with_data_dir(self.options.data_dir.to_string_lossy().into_owned());
            if !model_override.trim().is_empty() {
                request = request.with_model(model_override.trim().to_string());
            }
            let call_cancel = Cancel::default();
            self.options
                .canceller
                .register(child_id.to_string(), call_cancel.clone());
            let called = backend.call_with_cancel(&request, &call_cancel);
            self.options.canceller.unregister(child_id);
            let stopped_cancelled = called
                .as_ref()
                .map(|outcome| outcome.stop_reason == Some(crate::backend::StopReason::Cancelled))
                .unwrap_or(false);
            let called = called.map(|outcome| outcome.into_result());
            self.fire_subagent_stop(
                child_id,
                match &called {
                    Ok(_) => "completed",
                    Err(_) if stopped_cancelled || call_cancel.is_cancelled() => "cancelled",
                    Err(_) => "aborted",
                },
            );
            return called?;
        }
        // Door two: resume. The log is reopened first only because that is where
        // the id's shape is validated: an id that is not a child id must be
        // reported as such, not as an archive problem. Reopening writes nothing,
        // so no work has been admitted when the archive check runs.
        let (mut out, store, agent, cancel, model, schema) =
            self.open_continuable_agent(child_id, system_override, model_override)?;
        out.structured_required = schema.is_some();
        let (run_result, loop_error, floor) =
            self.run_watched_turn(&out.id, &store, &agent, &cancel, || agent.run(prompt));
        out.model = model;
        Self::apply_local_turn_result(&mut out, &store, &cancel, &run_result, loop_error, floor);
        self.fire_subagent_stop(
            &out.id,
            if out.error.is_some() {
                "aborted"
            } else {
                "completed"
            },
        );
        Ok(out)
    }

    /// Reopen a continuable child and build its agent for another turn or a
    /// wake drain. Both resume and wake share this so their model, tools,
    /// workspace and depth cannot drift apart.
    ///
    /// Returns the result schema the reopened agent was built with (the one
    /// recorded on the child's descriptor, else the runner's own): the caller
    /// needs it to decide whether a missing `structured_output` submission is
    /// an error for this turn.
    #[allow(clippy::type_complexity)]
    fn open_continuable_agent(
        &self,
        child_id: &str,
        system_override: &str,
        model_override: &str,
    ) -> Result<(
        ChildRun,
        Arc<h_agent_session::Store>,
        h_agent_agent::Agent,
        Cancel,
        String,
        Option<Value>,
    )> {
        let (out, store) = reopen_child_log(&self.options, child_id)?;
        crate::archive::admit(&self.options.data_dir, child_id)?;

        let model = if model_override.trim().is_empty() {
            if out.model.trim().is_empty() {
                self.options.model.clone()
            } else {
                out.model.clone()
            }
        } else {
            model_override.trim().to_string()
        };
        let system = if system_override.trim().is_empty() {
            self.options.system.clone()
        } else {
            system_override.trim().to_string()
        };
        let workspace = if out.workspace.is_empty() {
            self.options.workspace.clone()
        } else {
            out.workspace.clone()
        };
        let tool_filter = out
            .descriptor
            .as_ref()
            .and_then(|descriptor| descriptor.tool_filter.clone())
            .or_else(|| self.options.tool_filter.clone());

        let system = self.system_with_catalog(system, tool_filter.as_ref());

        // The result contract is the child's, fixed when it was created. Read
        // it back from the descriptor first; the runner's own schema is only a
        // fallback for logs written before the descriptor carried one. Without
        // this a resumed child would silently lose `structured_output` after
        // its first turn.
        let result_schema = out
            .descriptor
            .as_ref()
            .and_then(|descriptor| descriptor.result_schema.clone())
            .or_else(|| self.options.structured_schema.clone());
        let tools = self.child_tools(
            &out.id,
            &workspace,
            result_schema.as_ref(),
            out.depth,
            tool_filter.as_ref(),
        )?;
        let store = Arc::new(store);
        let log: Arc<dyn EventLog> = store.clone();
        let mut agent_opt = h_agent_agent::Options::new(
            Arc::clone(&self.options.provider),
            log,
            model.clone(),
            out.id.clone(),
            workspace,
        );
        agent_opt.system = system;
        agent_opt.tools = tools;
        agent_opt.max_steps = self.options.effective_max_steps();
        agent_opt.clock = Arc::clone(&self.options.clock);
        let cancel = Cancel::default();
        agent_opt.cancel = cancel.clone();
        agent_opt.external_inbox = Some(crate::child::child_inbox_path(
            &self.options.data_dir,
            &out.id,
        ));
        agent_opt.hooks = self.options.hooks.clone();

        let agent = h_agent_agent::Agent::new(agent_opt)?;
        Ok((out, store, agent, cancel, model, result_schema))
    }

    /// After a child's turn ends, drain durable `next-step`/`next-turn` rows
    /// that arrived while it was running. Without this a `Queue` message would
    /// sit in the log until someone resumed the child; with it, a queued
    /// message extends the same live run before a one-shot child writes
    /// `session/end`. `agent.kick()` is the same claim loop the resident host
    /// uses, so claim/steer/empty-turn semantics have one implementation.
    fn drain_queued(
        &self,
        agent: &h_agent_agent::Agent,
        mut run_result: h_agent_agent::RunResult,
        mut loop_error: Option<Error>,
        cancelled: bool,
    ) -> (h_agent_agent::RunResult, Option<Error>) {
        if cancelled {
            return (run_result, loop_error);
        }
        let (more, more_error) = agent.kick();
        if let Some(error) = more_error {
            if loop_error.is_none() {
                loop_error = Some(error);
            }
        }
        if let Some(last) = more.last() {
            let steps = run_result.steps + more.iter().map(|run| run.steps).sum::<usize>();
            let mut merged = last.clone();
            merged.steps = steps;
            run_result = merged;
        }
        (run_result, loop_error)
    }

    /// The parent tools a child may actually call, after the per-child filter
    /// and without the nested delegation tool this runner adds itself.
    ///
    /// The catalog and the registry both start from this exact list. If they
    /// drifted, the prompt would name one set and the child would receive
    /// another — the failure mode a catalog is meant to remove.
    fn child_specs(&self, tool_filter: Option<&ToolFilter>) -> Vec<ToolSpec> {
        let Some(parent) = &self.options.tools else {
            return Vec::new();
        };
        parent
            .specs()
            .into_iter()
            .filter(|spec| spec.name != TOOL_NAME)
            .filter(|spec| {
                tool_filter
                    .map(|filter| filter.allows(&spec.name))
                    .unwrap_or(true)
            })
            .collect()
    }

    /// Append the host-rendered long-tail catalog to a child's system prompt.
    ///
    /// This happens after the per-call system override is resolved, so an
    /// expert brief gets the catalog too. It also happens before the child log
    /// is opened, which makes the log's `session/start` the prompt the model
    /// actually received.
    fn system_with_catalog(&self, system: String, tool_filter: Option<&ToolFilter>) -> String {
        if !self.options.search {
            return system;
        }
        let Some(render) = &self.options.catalog else {
            return system;
        };
        let catalog = render(&self.child_specs(tool_filter));
        if catalog.trim().is_empty() {
            return system;
        }
        if system.trim().is_empty() {
            catalog
        } else {
            format!("{system}\n\n---\n\n{catalog}")
        }
    }

    /// Build the child's tool runner: parent tools by name (through the parent
    /// `ToolRunner`) plus a nested `subagent` tool for the child, plus — when a
    /// result schema is in effect — the `structured_output` terminal tool.
    /// Policy and limits are inherited; the approver is inherited only when
    /// the host supplied a standing grant (normally it is `None`).
    ///
    /// `child_depth` is the depth of the child these tools serve. The nested
    /// `subagent` tool is built at exactly that depth, so a grandchild it spawns
    /// lands at `child_depth + 1` and is refused once that reaches `max_depth`.
    /// A cold resume passes the depth read from the child's own header, so depth
    /// does not reset to zero in a fresh process.
    ///
    /// When `structured_schema` is `Some`, every other tool is wrapped in a
    /// [`GuardedTool`] sharing one “terminated” flag, so any call after
    /// `structured_output` fails closed. A registry is built even when there are
    /// no parent tools, because the terminal tool must still be advertised.
    fn child_tools(
        &self,
        self_id: &str,
        workspace: &str,
        structured_schema: Option<&Value>,
        child_depth: usize,
        tool_filter: Option<&ToolFilter>,
    ) -> Result<Option<Arc<dyn ToolRunner>>> {
        let parent = self.options.tools.as_ref().map(Arc::clone);
        if parent.is_none() && structured_schema.is_none() {
            return Ok(None);
        }

        let terminated = structured_schema.map(|_| Arc::new(AtomicBool::new(false)));
        let mut tools: Vec<Arc<dyn Tool>> = Vec::new();

        if let Some(parent) = &parent {
            let specs = self.child_specs(tool_filter);
            // A control tool inherited from the parent is bound to the parent's
            // session: it lists/steers the parent's children. A child must not
            // call that object — it would act on its siblings under the wrong
            // authority. Strip the parent-bound copies here; if this child may
            // itself delegate, the nested runner below contributes fresh control
            // tools bound to this child's own id.
            let advertised_control: Vec<String> = specs
                .iter()
                .filter(|spec| is_control_tool(&spec.name))
                .map(|spec| spec.name.clone())
                .collect();
            let inherited: Vec<ToolSpec> = specs
                .into_iter()
                .filter(|spec| !is_control_tool(&spec.name))
                .collect();
            // The child may not inherit a tool the parent filtered out. Auto
            // verify is a child convenience, not a way around the descriptor:
            // if `verify` was not allowed, the child does not run it either.
            let verify_allowed = inherited.iter().any(|spec| spec.name == "verify");
            for spec in inherited {
                let inner: Arc<dyn Tool> = Arc::new(AdaptedTool {
                    spec,
                    runner: Arc::clone(parent),
                    workspace: workspace.to_string(),
                    verify_allowed,
                });
                tools.push(guard(inner, terminated.as_ref()));
            }

            let delegate_allowed = tool_filter.map(|f| f.allows(TOOL_NAME)).unwrap_or(true);
            if delegate_allowed {
                let nested_opt = Options {
                    provider: Arc::clone(&self.options.provider),
                    data_dir: self.options.data_dir.clone(),
                    workspace: self.options.workspace.clone(),
                    model: self.options.model.clone(),
                    system: self.options.system.clone(),
                    tools: Some(Arc::clone(parent)),
                    search: self.options.search,
                    core: self.options.core.clone(),
                    catalog: self.options.catalog.clone(),
                    max_steps: self.options.max_steps,
                    depth: child_depth,
                    max_depth: self.max_depth,
                    max_active: self.options.max_active,
                    parent_session_id: self_id.to_string(),
                    parent_log: Some(crate::child::child_log_path(
                        &self.options.data_dir,
                        self_id,
                    )),
                    clock: Arc::clone(&self.options.clock),
                    now: Arc::clone(&self.options.now),
                    logger: Arc::clone(&self.options.logger),
                    policy: self.options.policy.clone(),
                    approver: self.options.approver.clone(),
                    limits: self.options.limits,
                    persona: self.options.persona.clone(),
                    tool_filter: tool_filter.cloned(),
                    canceller: self.options.canceller.clone(),
                    structured_schema: None,
                    // A nested child runs inside whichever process this runner is in,
                    // so it never re-delegates to an external backend.
                    backend: None,
                    providers: crate::providers::Providers::new(),
                    backend_name: None,
                    child_id: String::new(),
                    hooks: self.options.hooks.clone(),
                };
                let can_nest = child_depth < self.max_depth;
                let nested = Arc::new(Runner::new(nested_opt)?);
                tools.push(guard(nested.tool(), terminated.as_ref()));
                if can_nest {
                    for control in nested.control_tools() {
                        let name = control.spec().name;
                        let host_advertised = advertised_control.iter().any(|n| n == &name);
                        let allowed = tool_filter
                            .map(|filter| filter.allows(&name))
                            .unwrap_or(true);
                        if host_advertised && allowed {
                            tools.push(guard(control, terminated.as_ref()));
                        }
                    }
                }
            }
        }

        if let (Some(schema), Some(flag)) = (structured_schema, terminated.as_ref()) {
            tools.push(Arc::new(StructuredOutputTool {
                schema: schema.clone(),
                terminated: Arc::clone(flag),
            }));
        }

        let registry = Arc::new(Registry::new(tools));
        let base: Arc<dyn ToolRunner> = Arc::new(ChildToolRunner {
            registry,
            policy: self.options.policy.clone(),
            approver: self.options.approver.clone(),
            limits: self.options.limits,
            workspace: workspace.to_string(),
        });
        // A search shell without a catalog would hide the long tail and leave
        // the child no way to discover its names. Treat that configuration as
        // the old "advertise everything" behaviour instead of a trap.
        if !self.options.search || self.options.catalog.is_none() {
            return Ok(Some(base));
        }

        // The child gets the same shell the main coding agent uses: a small
        // core set plus `tool_search`, instead of every inherited schema. The
        // nested delegation tool and the structured terminal stay advertised
        // because hiding either would break a capability the child was given.
        let mut core = self.options.core.clone();
        if !core.iter().any(|name| name == TOOL_NAME) {
            core.push(TOOL_NAME.to_string());
        }
        if structured_schema.is_some() && !core.iter().any(|name| name == STRUCTURED_OUTPUT_TOOL) {
            core.push(STRUCTURED_OUTPUT_TOOL.to_string());
        }
        Ok(Some(Arc::new(SearchingRunner::new(base, core))))
    }
}

#[cfg(test)]
mod filter_tests {
    use super::*;
    use h_agent_agent::ToolResult;
    use h_agent_llm::Request;
    use serde_json::json;

    struct NoProvider;

    impl h_agent_llm::Provider for NoProvider {
        fn stream(&self, _request: &Request) -> h_agent_core::Result<Box<dyn h_agent_llm::Stream>> {
            Err(Error::new(ErrorKind::Refused, "no model in this test"))
        }
    }

    struct ParentTools;

    impl h_agent_agent::ToolRunner for ParentTools {
        fn specs(&self) -> Vec<ToolSpec> {
            ["fs_read", "fs_write", TOOL_NAME]
                .into_iter()
                .map(|name| ToolSpec {
                    name: name.to_string(),
                    description: String::new(),
                    schema: json!({"type":"object"}),
                })
                .collect()
        }

        fn run(&self, call: ToolCall) -> h_agent_core::Result<ToolResult> {
            Ok(ToolResult {
                output: call.name,
                is_error: false,
                code: String::new(),
                truncated: false,
                meta: None,
                parts: Vec::new(),
            })
        }
    }

    fn runner(tools: Arc<dyn h_agent_agent::ToolRunner>) -> Arc<Runner> {
        let dir = std::env::temp_dir().join(format!(
            "agent-subagent-filter-{}-{}",
            std::process::id(),
            h_agent_core::now_millis()
        ));
        let mut options = Options::new(
            Arc::new(NoProvider),
            &dir,
            dir.to_string_lossy().into_owned(),
            "model",
        );
        options.tools = Some(tools);
        Arc::new(Runner::new(options).expect("runner"))
    }

    #[test]
    fn a_child_tool_filter_removes_tools_the_persona_did_not_allow() {
        let parent: Arc<dyn h_agent_agent::ToolRunner> = Arc::new(ParentTools);
        let runner = runner(parent);
        let filter = ToolFilter {
            allow: Some(vec!["fs_read".into()]),
            deny: None,
        };
        let child = runner
            .child_tools("child", "ws", None, 1, Some(&filter))
            .expect("tools")
            .expect("a registry");
        let names: Vec<String> = child.specs().into_iter().map(|spec| spec.name).collect();
        assert_eq!(names, vec!["fs_read"]);
        assert!(
            !names.iter().any(|name| name == TOOL_NAME),
            "a denied subagent tool must not be advertised"
        );
    }

    #[test]
    fn no_filter_keeps_the_old_inherit_everything_behaviour() {
        let parent: Arc<dyn h_agent_agent::ToolRunner> = Arc::new(ParentTools);
        let runner = runner(parent);
        let child = runner
            .child_tools("child", "ws", None, 1, None)
            .expect("tools")
            .expect("a registry");
        let names: Vec<String> = child.specs().into_iter().map(|spec| spec.name).collect();
        assert!(names.contains(&"fs_read".to_string()));
        assert!(names.contains(&"fs_write".to_string()));
        assert!(names.contains(&TOOL_NAME.to_string()));
    }

    struct ControlParentTools;

    impl h_agent_agent::ToolRunner for ControlParentTools {
        fn specs(&self) -> Vec<ToolSpec> {
            ["fs_read", LIST_NAME, SEND_NAME]
                .into_iter()
                .map(|name| ToolSpec {
                    name: name.to_string(),
                    description: String::new(),
                    schema: json!({"type":"object"}),
                })
                .collect()
        }

        fn run(&self, call: ToolCall) -> h_agent_core::Result<ToolResult> {
            Ok(ToolResult {
                output: format!("parent-bound:{}", call.name),
                ..ToolResult::default()
            })
        }
    }

    #[test]
    fn a_child_does_not_inherit_control_tools_bound_to_its_parent() {
        let parent: Arc<dyn h_agent_agent::ToolRunner> = Arc::new(ControlParentTools);
        let runner = runner(parent);
        // DEFAULT_MAX_DEPTH is 1: a child at depth 1 cannot have children, so it
        // must not see control tools at all — especially not the parent's copies.
        let child = runner
            .child_tools("child", "ws", None, 1, None)
            .expect("tools")
            .expect("a registry");
        let names: Vec<String> = child.specs().into_iter().map(|spec| spec.name).collect();
        assert!(!names.iter().any(|name| is_control_tool(name)), "{names:?}");
        assert!(names.contains(&"fs_read".to_string()), "{names:?}");
    }

    #[test]
    fn a_child_that_can_nest_gets_control_tools_bound_to_its_own_session() {
        let dir = std::env::temp_dir().join(format!(
            "agent-subagent-control-rebind-{}-{}",
            std::process::id(),
            h_agent_core::now_millis()
        ));
        let parent: Arc<dyn h_agent_agent::ToolRunner> = Arc::new(ControlParentTools);
        let mut options = Options::new(
            Arc::new(NoProvider),
            &dir,
            dir.to_string_lossy().into_owned(),
            "model",
        );
        options.tools = Some(parent);
        options.parent_session_id = "parent".into();
        options.max_depth = 2;
        let runner = Arc::new(Runner::new(options).expect("runner"));
        let child = runner
            .child_tools("child", "ws", None, 1, None)
            .expect("tools")
            .expect("a registry");
        let names: Vec<String> = child.specs().into_iter().map(|spec| spec.name).collect();
        assert!(names.contains(&LIST_NAME.to_string()), "{names:?}");
        assert!(names.contains(&SEND_NAME.to_string()), "{names:?}");
        let listed = child
            .run(ToolCall {
                id: "c1".to_string(),
                name: LIST_NAME.to_string(),
                args: json!({}),
            })
            .expect("call");
        assert!(!listed.is_error, "{}", listed.output);
        assert!(
            listed.output.contains("session child"),
            "the listing must name the child's own session, not the parent's: {}",
            listed.output
        );
        assert!(
            !listed.output.contains("parent-bound"),
            "the parent-bound control tool must not have been inherited: {}",
            listed.output
        );
    }

    #[test]
    fn search_mode_keeps_core_and_loads_the_hidden_long_tail() {
        let parent: Arc<dyn h_agent_agent::ToolRunner> = Arc::new(ParentTools);
        let dir = std::env::temp_dir().join(format!(
            "agent-subagent-search-{}-{}",
            std::process::id(),
            h_agent_core::now_millis()
        ));
        let mut options = Options::new(
            Arc::new(NoProvider),
            &dir,
            dir.to_string_lossy().into_owned(),
            "model",
        );
        options.tools = Some(parent);
        options.search = true;
        options.core = vec!["fs_read".into()];
        options.catalog = Some(Arc::new(|_specs: &[ToolSpec]| "CATALOG".to_string()));
        let runner = Arc::new(Runner::new(options).expect("runner"));

        let child = runner
            .child_tools("child", "ws", None, 1, None)
            .expect("tools")
            .expect("a registry");
        let names: Vec<String> = child.specs().into_iter().map(|spec| spec.name).collect();
        assert!(names.contains(&"fs_read".to_string()), "{names:?}");
        assert!(names.contains(&TOOL_NAME.to_string()), "{names:?}");
        assert!(names.contains(&"tool_search".to_string()), "{names:?}");
        assert!(!names.contains(&"fs_write".to_string()), "{names:?}");

        let searched = child
            .run(ToolCall {
                id: "s1".to_string(),
                name: "tool_search".to_string(),
                args: json!({"query": "fs_write"}),
            })
            .expect("search");
        assert!(!searched.is_error, "{}", searched.output);
        let names: Vec<String> = child.specs().into_iter().map(|spec| spec.name).collect();
        assert!(names.contains(&"fs_write".to_string()), "{names:?}");

        let system = runner.system_with_catalog("base".to_string(), None);
        assert!(system.contains("CATALOG"), "{system}");
        assert!(system.starts_with("base"), "{system}");
    }

    #[test]
    fn a_child_file_tool_runs_in_the_child_worktree_not_the_parent() {
        use std::sync::Mutex;

        struct WorkspaceParent {
            seen: Arc<Mutex<String>>,
        }
        impl h_agent_agent::ToolRunner for WorkspaceParent {
            fn specs(&self) -> Vec<ToolSpec> {
                vec![ToolSpec {
                    name: "fs_write".to_string(),
                    description: String::new(),
                    schema: json!({"type":"object"}),
                }]
            }
            fn run(&self, _call: ToolCall) -> h_agent_core::Result<ToolResult> {
                panic!("the child must retarget the workspace, not reuse the parent root")
            }
            fn run_in(&self, _call: ToolCall, workspace: &str) -> h_agent_core::Result<ToolResult> {
                *self.seen.lock().expect("seen") = workspace.to_string();
                Ok(ToolResult {
                    output: "written".to_string(),
                    ..ToolResult::default()
                })
            }
        }

        let seen = Arc::new(Mutex::new(String::new()));
        let parent: Arc<dyn h_agent_agent::ToolRunner> = Arc::new(WorkspaceParent {
            seen: Arc::clone(&seen),
        });
        let runner = runner(parent);
        let filter = ToolFilter {
            allow: Some(vec!["fs_write".into()]),
            deny: None,
        };
        let child = runner
            .child_tools("child", "/tmp/child-worktree", None, 1, Some(&filter))
            .expect("tools")
            .expect("a registry");
        let result = child
            .run(ToolCall {
                id: "c1".to_string(),
                name: "fs_write".to_string(),
                args: json!({"path": "a.txt", "content": "x"}),
            })
            .expect("call");
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(&*seen.lock().expect("seen"), "/tmp/child-worktree");
    }

    #[test]
    fn a_child_edit_auto_verifies_only_when_verify_was_advertised() {
        use std::sync::Mutex;

        struct VerifyingParent {
            calls: Arc<Mutex<Vec<(String, String)>>>,
        }
        impl h_agent_agent::ToolRunner for VerifyingParent {
            fn specs(&self) -> Vec<ToolSpec> {
                ["fs_write", "verify"]
                    .into_iter()
                    .map(|name| ToolSpec {
                        name: name.to_string(),
                        description: String::new(),
                        schema: json!({"type":"object"}),
                    })
                    .collect()
            }
            fn run(&self, _call: ToolCall) -> h_agent_core::Result<ToolResult> {
                panic!("a child must go through run_in")
            }
            fn run_in(&self, call: ToolCall, workspace: &str) -> h_agent_core::Result<ToolResult> {
                self.calls
                    .lock()
                    .expect("calls")
                    .push((call.name.clone(), workspace.to_string()));
                let mut result = ToolResult {
                    output: call.name.clone(),
                    ..ToolResult::default()
                };
                if call.name == "verify" {
                    assert_eq!(call.args, json!({"only":"test"}));
                    result.output = "auto-verify-ran".into();
                    result.meta = Some(json!({"present": true}));
                }
                Ok(result)
            }
            fn auto_verify(&self) -> Option<String> {
                Some("test".into())
            }
        }

        let calls = Arc::new(Mutex::new(Vec::new()));
        let parent: Arc<dyn h_agent_agent::ToolRunner> = Arc::new(VerifyingParent {
            calls: Arc::clone(&calls),
        });
        let runner = runner(parent);
        let filter = ToolFilter {
            allow: Some(vec!["fs_write".into(), "verify".into()]),
            deny: None,
        };
        let child = runner
            .child_tools("child", "/tmp/child-worktree", None, 1, Some(&filter))
            .expect("tools")
            .expect("a registry");
        let result = child
            .run(ToolCall {
                id: "c1".to_string(),
                name: "fs_write".to_string(),
                args: json!({"path":"a.txt","content":"x"}),
            })
            .expect("call");
        assert!(!result.is_error, "{}", result.output);
        assert!(result.output.contains("[auto verify]"), "{}", result.output);
        assert!(
            result.output.contains("auto-verify-ran"),
            "{}",
            result.output
        );
        assert_eq!(
            result
                .meta
                .as_ref()
                .and_then(|meta| meta.get("autoVerify"))
                .and_then(|meta| meta.get("ran")),
            Some(&json!(true))
        );
        let seen = calls.lock().expect("calls");
        assert_eq!(seen.len(), 2, "edit then verify: {seen:?}");
        assert_eq!(seen[1].0, "verify");
        assert_eq!(seen[1].1, "/tmp/child-worktree");
        drop(seen);

        let only_edit = ToolFilter {
            allow: Some(vec!["fs_write".into()]),
            deny: None,
        };
        let filtered = runner
            .child_tools("child", "/tmp/child-worktree", None, 1, Some(&only_edit))
            .expect("tools")
            .expect("a registry");
        let result = filtered
            .run(ToolCall {
                id: "c2".to_string(),
                name: "fs_write".to_string(),
                args: json!({"path":"a.txt","content":"x"}),
            })
            .expect("call");
        assert!(!result.is_error);
        assert!(
            !result.output.contains("[auto verify]"),
            "{}",
            result.output
        );
        assert_eq!(
            result.meta.as_ref().and_then(|meta| meta.get("autoVerify")),
            None
        );
    }
}

/// Wrap a tool in the terminated guard when a schema is in effect.
fn guard(inner: Arc<dyn Tool>, terminated: Option<&Arc<AtomicBool>>) -> Arc<dyn Tool> {
    match terminated {
        Some(flag) => Arc::new(GuardedTool {
            inner,
            terminated: Arc::clone(flag),
        }),
        None => inner,
    }
}

/// Fold the child's durable inbox and its last lifecycle boundary in one
/// streaming pass. Never takes a write lock, so a controller in another
/// process can read the status before deciding where to deliver a message.
fn read_child_inbox(
    store: &h_agent_session::Store,
) -> Result<(h_agent_agent::inbox::Inbox, &'static str)> {
    let mut pending = h_agent_agent::inbox::Inbox::default();
    let mut status = "empty";
    let mut saw_event = false;
    store.read_from(0, |event| {
        if !saw_event {
            saw_event = true;
            status = "running";
        }
        match event.typ.as_str() {
            "turn/start" => status = "running",
            "turn/end" => status = "idle",
            "session/end" => status = "finished",
            _ => {}
        }
        h_agent_agent::inbox::apply(&mut pending, event);
        Ok(())
    })?;
    Ok((pending, status))
}

/// Recover the child's structured result from its own log. A `tool/result`
/// records `tool`/`callId`/`ok` but not the arguments, so we anchor on the
/// successful `structured_output` result, then read `args` from the `tool/call`
/// with that same `callId`. Only the last successful submission can exist
/// because the guard rejects every later call.
///
/// `after_seq` is the log length before this run started: only a submission
/// recorded after it counts. A continuable child keeps its whole history across
/// turns, so without this boundary a resumed turn that never called
/// `structured_output` would report the previous turn's receipt as its answer.
fn read_structured(store: &h_agent_session::Store, after_seq: u64) -> Option<Value> {
    let mut accepted: std::collections::HashSet<String> = std::collections::HashSet::new();
    if store
        .read_from(after_seq, |event: &h_agent_core::Event| {
            if event.seq <= after_seq || event.typ.as_str() != EventType::TOOL_RESULT.as_str() {
                return Ok(());
            }
            if let Some(payload) = &event.payload {
                let is_submission =
                    payload.get("tool").and_then(Value::as_str) == Some(STRUCTURED_OUTPUT_TOOL);
                let ok = payload.get("ok").and_then(Value::as_bool) == Some(true);
                if is_submission && ok {
                    if let Some(call_id) = payload.get("callId").and_then(Value::as_str) {
                        accepted.insert(call_id.to_string());
                    }
                }
            }
            Ok(())
        })
        .is_err()
    {
        return None;
    }
    if accepted.is_empty() {
        return None;
    }

    let mut structured = None;
    if store
        .read_from(after_seq, |event: &h_agent_core::Event| {
            if event.seq <= after_seq || event.typ.as_str() != EventType::TOOL_CALL.as_str() {
                return Ok(());
            }
            if let Some(payload) = &event.payload {
                if payload.get("tool").and_then(Value::as_str) != Some(STRUCTURED_OUTPUT_TOOL) {
                    return Ok(());
                }
                if let Some(call_id) = payload.get("callId").and_then(Value::as_str) {
                    if accepted.contains(call_id) {
                        structured = payload.get("args").cloned();
                    }
                }
            }
            Ok(())
        })
        .is_err()
    {
        return None;
    }
    structured
}

/// Adapt a parent `ToolRunner` tool into a `h_agent_tool::Tool` so it can sit in
/// the child registry. The parent's own policy stays with the parent; the
/// child executor applies its own policy around this call, using the same
/// optional standing approver the host gave the runner.
struct AdaptedTool {
    spec: ToolSpec,
    runner: Arc<dyn ToolRunner>,
    workspace: String,
    /// Whether this child's filtered tool list advertises `verify`. The parent
    /// runner's auto-verify group is only used when this is true.
    verify_allowed: bool,
}

impl Tool for AdaptedTool {
    fn spec(&self) -> ToolSpec {
        self.spec.clone()
    }

    fn call(&self, call: ToolCallInput) -> h_agent_tool::Result {
        let call_id = call.id.clone();
        let tool_name = call.name.clone();
        let tc = ToolCall {
            id: call.id,
            name: call.name,
            args: call.args,
        };
        let mut result =
            match self
                .runner
                .run_in_preapproved(tc, &self.workspace, call.approved_escalation)
            {
                Ok(r) => h_agent_tool::Result {
                    output: r.output,
                    truncated: r.truncated,
                    is_error: r.is_error,
                    code: r.code,
                    meta: r
                        .meta
                        .as_ref()
                        .and_then(serde_json::Value::as_object)
                        .cloned()
                        .unwrap_or_default(),
                    parts: r.parts,
                },
                Err(e) => {
                    let code = if h_agent_agent::is_cancelled(&e) {
                        CODE_CANCELLED
                    } else {
                        CODE_IO_ERROR
                    };
                    h_agent_tool::Result::error(code, e.message())
                }
            };
        if !result.is_error && self.verify_allowed && h_agent_tool::is_edit_tool(&tool_name) {
            if let Some(only) = self.runner.auto_verify() {
                let verify = ToolCall {
                    id: format!("{call_id}#verify"),
                    name: "verify".into(),
                    args: serde_json::json!({"only": only}),
                };
                match self
                    .runner
                    .run_in_preapproved(verify, &self.workspace, false)
                {
                    Ok(v) => {
                        let verify = h_agent_tool::Result {
                            output: v.output,
                            truncated: v.truncated,
                            is_error: v.is_error,
                            code: v.code,
                            meta: v
                                .meta
                                .as_ref()
                                .and_then(serde_json::Value::as_object)
                                .cloned()
                                .unwrap_or_default(),
                            parts: v.parts,
                        };
                        result = result.with_auto_verify(verify);
                    }
                    Err(e) => {
                        result.meta.insert(
                            "autoVerify".into(),
                            serde_json::json!({"ran": false, "reason": e.message()}),
                        );
                    }
                }
            }
        }
        result
    }
}

/// A `h_agent_tool::Executor` wrapped as the agent's `ToolRunner`. Executor owns
/// policy, limits and the optional host-supplied approver; it also records the
/// tool decision and duration in the event payload via `tool/result` meta.
struct ChildToolRunner {
    registry: Arc<Registry>,
    policy: Option<Arc<dyn Policy>>,
    /// `None` unless the host gave a standing grant. The child cannot prompt.
    approver: Option<Arc<dyn h_agent_tool::Approver>>,
    limits: Limits,
    workspace: String,
}

impl ChildToolRunner {
    fn executor(&self) -> Executor {
        Executor::new(
            Arc::clone(&self.registry),
            ExecutorOptions {
                policy: self.policy.clone(),
                approver: self.approver.clone(),
                limits: self.limits,
                workspace: self.workspace.clone(),
                spill_bytes: h_agent_tool::executor::DEFAULT_SPILL_BYTES,
                spill_preview_bytes: 0,
                batch_max: h_agent_tool::DEFAULT_BATCH_MAX,
                middleware: None,
            },
        )
    }

    fn adapt(result: h_agent_tool::Result) -> ToolResult {
        ToolResult {
            output: result.output,
            is_error: result.is_error,
            code: result.code,
            truncated: result.truncated,
            meta: if result.meta.is_empty() {
                None
            } else {
                Some(serde_json::Value::Object(result.meta))
            },
            parts: result.parts,
        }
    }
}

impl ToolRunner for ChildToolRunner {
    fn specs(&self) -> Vec<ToolSpec> {
        self.registry.specs()
    }

    fn parallel_safe(&self, name: &str) -> bool {
        self.registry.parallel_safe(name)
    }

    fn run(&self, call: ToolCall) -> Result<ToolResult> {
        let fc = ToolCallInput::from_tool_call(&call, &self.workspace);
        Ok(Self::adapt(self.executor().run(fc)))
    }

    fn execute_batch(&self, calls: &[ToolCall], max_parallel: usize) -> Vec<Result<ToolResult>> {
        let inputs: Vec<ToolCallInput> = calls
            .iter()
            .map(|call| ToolCallInput::from_tool_call(call, &self.workspace))
            .collect();
        self.executor()
            .run_batch(inputs, max_parallel)
            .into_iter()
            .map(|result| Ok(Self::adapt(result)))
            .collect()
    }
}

/// A ready-made runner for a child that has no parent runner to inherit from
/// (a server-spawned `h-agent subagent start` process).
///
/// No policy and no approver: the registry holds only what the caller's
/// allow-list permits, so the allow-list is the policy. The executor still
/// runs every call in `workspace` and applies the same limits as an inherited
/// runner.
pub(crate) fn standalone_runner(
    registry: Arc<Registry>,
    limits: Limits,
    workspace: String,
) -> Arc<dyn ToolRunner> {
    Arc::new(ChildToolRunner {
        registry,
        policy: None,
        approver: None,
        limits,
        workspace,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wake() -> Arc<(Mutex<()>, Condvar)> {
        Arc::new((Mutex::new(()), Condvar::new()))
    }

    #[test]
    fn the_pool_admits_exactly_its_capacity_then_makes_the_rest_wait() {
        let sem = Semaphore::new(wake(), 2);
        assert!(sem.try_acquire(), "first slot");
        assert!(sem.try_acquire(), "second slot");
        assert!(!sem.try_acquire(), "third waits while two run");
        sem.release();
        assert!(sem.try_acquire(), "a released slot is reusable");
        assert!(!sem.try_acquire(), "and only one slot came back");
    }

    #[test]
    fn a_zero_capacity_pool_still_admits_one() {
        // A misconfiguration must not deadlock every delegation.
        let sem = Semaphore::new(wake(), 0);
        assert!(sem.try_acquire());
        assert!(!sem.try_acquire());
    }

    #[test]
    fn release_never_exceeds_capacity() {
        let sem = Semaphore::new(wake(), 1);
        sem.release();
        sem.release();
        assert!(sem.try_acquire());
        assert!(
            !sem.try_acquire(),
            "released more times than taken is clamped"
        );
    }
}
