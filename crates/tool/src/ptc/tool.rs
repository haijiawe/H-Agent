//! The `run_script` tool: one model call runs a program whose statements are
//! tool calls.
//!
//! What this tool owns is only the adapter. The engine is [`super`], and every
//! call a script makes goes back through the same [`Executor`] that ran the
//! script, so policy, approval, bounding and spilling are not re-implemented
//! here — a script has no permission of its own, exactly as `batch` has none.
//!
//! Three things are decided here and nowhere else:
//!
//! - **The seam.** A tool cannot reach the executor that runs it: the registry
//!   would have to hold its own executor. The wiring builds both, so it fills a
//!   one-shot slot afterwards. An unfilled slot is a refusal that says so,
//!   never a quiet success.
//! - **The script's edge.** Arguments are checked against the tool's schema
//!   before the call is made, and the error names the argument and the type it
//!   should have been. A script typo is a thrown exception; a tool that ran and
//!   failed is an `{ok:false}` envelope unless `throwOnError` says otherwise.
//! - **What the log sees.** Each inner call comes back as one row in
//!   `meta.scriptCalls`. The tool cannot append events (the loop is the only
//!   writer), so it hands the rows over and the loop writes the pairs.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use h_agent_llm::ToolSpec;
use serde_json::{json, Map, Value};

use crate::contract::{Call, Result, Tool, CODE_CANCELLED, CODE_TIMEOUT, ERR_BAD_ARGS};
use crate::executor::Executor;
use crate::ptc::agents::{installed_agents, AgentRun, AgentSlot, AgentSpec, ScriptAgents};
use crate::ptc::{self, background, Bridge, Budget};

/// The name the model calls.
pub const SCRIPT_TOOL: &str = "run_script";

/// The script engine was never wired into this session.
pub const CODE_NOT_ENABLED: &str = "script_not_enabled";
/// The script itself failed: a syntax error, a thrown exception, a runaway loop.
pub const CODE_SCRIPT_FAILED: &str = "script_failed";
/// The script asked for an agent and this session has no runner for one.
pub const CODE_AGENTS_REFUSED: &str = "script_agents_refused";

/// The member of a tool result's `meta` that carries the inner calls. The loop
/// reads it and writes one `tool/call` + `tool/result` pair per row; the name is
/// spelled here because the tool crate cannot depend on the agent crate.
pub const SCRIPT_CALLS_META: &str = "scriptCalls";

/// The member of a tool result's `meta` that carries one row per agent a script
/// started. The loop writes one `workflow/agent` per row, then one
/// `workflow/run` closing the orchestration.
pub const SCRIPT_AGENTS_META: &str = "scriptAgents";

/// The member that closes the orchestration: how many agents ran, whether all
/// of them succeeded, and how long the whole thing took.
pub const SCRIPT_RUN_META: &str = "scriptRun";

/// The most agents one `agents([...])` call may fan out to. A script that asks
/// for more is refused by name: the pool behind the runner is the real ceiling,
/// and a number here keeps a typo (`agents(Array(500).fill(...))`) from filling
/// the queue before anything runs.
pub const MAX_PARALLEL_AGENTS: usize = 4;

/// The most agents one script may start in total across all `agent()` and
/// `agents([...])` calls. The batch bound keeps one fan-out small; this bound
/// keeps a loop from turning one script call into an unbounded run.
pub const MAX_AGENTS_PER_SCRIPT: usize = 64;

/// The longest prompt one agent may be given, in bytes. A prompt this large is
/// usually a file pasted instead of named, and the child would spend its window
/// reading what the parent already had.
pub const MAX_AGENT_PROMPT_BYTES: usize = 8 * 1024;

/// The most of an agent's answer copied into its log row. The full text goes
/// back to the script; the row is the audit trail.
pub const H_AGENT_ROW_BYTES: usize = 2048;

/// The most a script may return. Above this the model would be paying context
/// for bytes it cannot act on; the note says how to ask for less.
pub const MAX_RESULT_BYTES: usize = 64 * 1024;

/// How much of one inner call's output is copied into its log row. The row is
/// the audit trail, not a second copy of the transcript: forty reads of a large
/// file would otherwise write megabytes the model already has.
pub const LOG_ROW_BYTES: usize = 1024;

/// Default heap ceiling for one script, and the wall clock its parent call
/// declares. Both are also the `ptc` config defaults.
pub const DEFAULT_MEMORY_BYTES: usize = 64 * 1024 * 1024;
pub const DEFAULT_WALL: Duration = Duration::from_secs(20);

/// The one-shot slot the wiring fills once it has an executor.
///
/// The registry owns `RunScriptTool`, the tool owns this slot, and the executor
/// normally owns its registry. [`install`] therefore stores a clone whose
/// registry handle is weak: the tool keeps the executor alive, but that
/// executor does not keep the registry — and through it the tool — alive
/// forever. Calls still hold a strong `Arc` for as long as they need it,
/// including background jobs.
pub type Slot = Arc<Mutex<Option<Arc<Executor>>>>;

/// Where the host publishes the cancellation probe for the script currently
/// running. The tool is long-lived across turns while the cancellation token is
/// per turn, so the probe lives behind a slot rather than being fixed at build
/// time. An unset slot means "nothing asks this script to stop early".
pub type CancelSlot = Arc<Mutex<Option<ptc::CancelProbe>>>;

/// Publish (or clear) the cancellation probe in a slot. Hosts call this once
/// with a closure over their per-session cancellation token; the proof is
/// read at call time, so a token reset between turns needs no reinstall.
pub fn install_cancel(slot: &CancelSlot, probe: Option<ptc::CancelProbe>) {
    match slot.lock() {
        Ok(mut guard) => *guard = probe,
        Err(poisoned) => *poisoned.into_inner() = probe,
    }
}

fn installed_cancel(slot: &CancelSlot) -> Option<ptc::CancelProbe> {
    match slot.lock() {
        Ok(guard) => guard.clone(),
        Err(poisoned) => poisoned.into_inner().clone(),
    }
}

/// Give the script tool the executor its inner calls run on.
///
/// Every build installs its own executor: the executor carries this turn's
/// workspace, so keeping the first one would run a later turn's scripts in an
/// earlier turn's directory.
pub fn install(slot: &Slot, executor: Arc<Executor>) {
    // Break the registry -> tool -> slot -> executor -> registry cycle at the
    // last edge. Callers may hand us any executor; storing a strong owner with
    // a weak registry handle keeps `run_script` usable for as long as the tool
    // lives without retaining the registry after its real owners drop it.
    let installed = Arc::new(executor.with_weak_registry());
    match slot.lock() {
        Ok(mut guard) => *guard = Some(installed),
        Err(poisoned) => *poisoned.into_inner() = Some(installed),
    }
}

/// Read the slot without panicking on a poisoned lock: a tool that panicked
/// while holding it must not turn every later script into a second panic.
fn installed(slot: &Slot) -> Option<Arc<Executor>> {
    match slot.lock() {
        Ok(guard) => guard.clone(),
        Err(poisoned) => poisoned.into_inner().clone(),
    }
}

pub struct RunScriptTool {
    slot: Slot,
    agents: AgentSlot,
    cancel: CancelSlot,
    limits: ptc::Limits,
}

impl RunScriptTool {
    pub fn new(memory_bytes: usize, wall: Duration) -> Self {
        Self {
            slot: Arc::new(Mutex::new(None)),
            agents: Arc::new(Mutex::new(None)),
            cancel: Arc::new(Mutex::new(None)),
            limits: ptc::Limits { memory_bytes, wall },
        }
    }

    /// Publish (or clear) the cancellation probe the engine polls between
    /// bytecode instructions. A host that has no token can simply leave it
    /// unset; a script then ends on its own deadline or normal completion.
    pub fn set_cancel(&self, probe: Option<ptc::CancelProbe>) {
        install_cancel(&self.cancel, probe);
    }

    /// The slot form, for wiring that fills it once at build time.
    pub fn cancel_slot(&self) -> CancelSlot {
        Arc::clone(&self.cancel)
    }

    /// The slot the wiring fills after the executor exists.
    pub fn slot(&self) -> Slot {
        Arc::clone(&self.slot)
    }

    /// The slot the wiring fills with an agent runner, and leaves empty when the
    /// operator did not turn agents on. Empty is a refusal the script can catch,
    /// never an empty success.
    pub fn agents_slot(&self) -> AgentSlot {
        Arc::clone(&self.agents)
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    #[serde(default)]
    script: String,
    #[serde(default, rename = "throwOnError")]
    throw_on_error: bool,
    /// Start the whole script as a durable background job and return its id.
    #[serde(default, rename = "runInBackground")]
    run_in_background: bool,
    /// Poll a background script job started by an earlier call.
    #[serde(default)]
    job: String,
    /// Ask a running background script job to stop.
    #[serde(default)]
    cancel: String,
    /// List background script jobs recorded under this workspace.
    #[serde(default)]
    list: bool,
}

impl Tool for RunScriptTool {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: SCRIPT_TOOL.to_string(),
            description: concat!(
                "Run one JavaScript program whose statements are tool calls. Use it when the ",
                "next calls depend on each other and a round trip per call is the only cost: ",
                "everything the script calls still goes through the real tool gate (policy, ",
                "approval, bounding, event log), and each inner call is recorded with a ",
                "parent field naming this call. Call a tool as tools.fs_read({path: \"a.txt\"}) ",
                "and read the envelope {ok, output, code}; a call that ran and failed is an ",
                "envelope with ok:false unless throwOnError is true, which throws instead. ",
                "remaining() reports {remainingMs, calls}. help(name) returns that tool's full ",
                "description and argument schema on demand; help() lists the available names. ",
                "When the session has an agent ",
                "runner, agent({prompt, name}) starts one child agent and answers ",
                "{ok, name, text, note}, and agents([...]) runs up to 4 at once and answers ",
                "one result per spec (at most 64 agents per script); a script may not start a background agent; use runInBackground for the whole script. The value of the last expression is the tool ",
                "result; past 64 KiB it is cut. A script may not call run_script. ",
                "Use phase(name, detail) and log(message, level) to expose progress; ",
                "they are recorded with the call (at most 128 events, text clipped). ",
                "With runInBackground:true the call starts a durable ptc job under .h-agent/runs and ",
                "returns its jobId immediately; poll with {job}, stop with {cancel}, list with {list}. ",
                "A background run has its own cancellation token and does not stop with the foreground turn. ",
                "The run settles with a stop reason: completed, cancelled, timeout, ",
                "error, or limit."
            )
            .to_string(),
            schema: json!({
                "type": "object",
                "properties": {
                    "script": {
                        "type": "string",
                        "description": "JavaScript source. It runs once; the value of its last expression is the result."
                    },
                    "throwOnError": {
                        "type": "boolean",
                        "description": "Throw at the first failed tool call instead of returning an ok:false envelope. Default false."
                    },
                    "runInBackground": {
                        "type": "boolean",
                        "description": "Start the script as a durable background job and return its jobId immediately. Default false."
                    },
                    "job": {
                        "type": "string",
                        "description": "Return the status and result of a background script job started by an earlier runInBackground call."
                    },
                    "cancel": {
                        "type": "string",
                        "description": "Ask a running background script job to stop; poll job until it settles."
                    },
                    "list": {
                        "type": "boolean",
                        "description": "List background script jobs recorded under this workspace."
                    }
                },
                "additionalProperties": false
            }),
        }
    }

    fn call(&self, call: Call) -> Result {
        let args: Args = match serde_json::from_value(if call.args.is_null() {
            json!({})
        } else {
            call.args.clone()
        }) {
            Ok(args) => args,
            Err(err) => {
                return Result::error(
                    ERR_BAD_ARGS,
                    format!(
                        "{SCRIPT_TOOL}: invalid arguments: {err}; expected {{\"script\": \"<javascript>\", \"throwOnError\": false}} or a job control request {{\"job\"|\"cancel\"|\"list\"}}"
                    ),
                )
            }
        };
        if !args.job.trim().is_empty() {
            return background::poll(&call.workspace, &args.job);
        }
        if !args.cancel.trim().is_empty() {
            return background::cancel(&call.workspace, &args.cancel);
        }
        if args.list {
            return background::list(&call.workspace);
        }
        if args.script.trim().is_empty() {
            return Result::error(
                ERR_BAD_ARGS,
                format!(
                    "{SCRIPT_TOOL}: script is empty; put the statements you meant to run in it, or call the tools one at a time"
                ),
            );
        }
        let Some(installed) = installed(&self.slot) else {
            return Result::error(
                CODE_NOT_ENABLED,
                format!(
                    "{SCRIPT_TOOL} is not enabled in this session: no executor was wired into it, so nothing ran. Call the tools one at a time, or turn on `ptc.enabled` in the config."
                ),
            );
        };
        let executor = crate::executor::active_executor()
            .map(Arc::new)
            .unwrap_or(installed);
        if args.run_in_background {
            let name = script_label(&args.script);
            let script = args.script;
            let throw_on_error = args.throw_on_error;
            let memory_bytes = self.limits.memory_bytes;
            let wall = self.limits.wall;
            let call_id = call.id.clone();
            let workspace = call.workspace.clone();
            let agents = installed_agents(&self.agents);
            return background::start(&call.workspace, &call.id, name, move |probe| {
                execute_script(
                    executor,
                    agents,
                    memory_bytes,
                    wall,
                    &call_id,
                    &workspace,
                    &script,
                    throw_on_error,
                    probe,
                )
            });
        }
        // The parent call's budget is the ceiling; the engine's own wall clock
        // is the other one. Whichever ends first stops the script, and
        // `remaining()` answers with what is left of that.
        let wall = match call.remaining() {
            Some(left) => self.limits.wall.min(left),
            None => self.limits.wall,
        };
        execute_script(
            executor,
            installed_agents(&self.agents),
            self.limits.memory_bytes,
            wall,
            &call.id,
            &call.workspace,
            &args.script,
            args.throw_on_error,
            installed_cancel(&self.cancel),
        )
    }

    /// The script engine polls this deadline between bytecode instructions, so
    /// one script cannot outlive the turn's patience. `Some` also gives every
    /// inner call a deadline to inherit.
    fn timeout(&self) -> Option<Duration> {
        Some(self.limits.wall)
    }
}

/// A short human label for a background job's name: the first non-empty line
/// of the script, clipped on a character boundary.
fn script_label(source: &str) -> String {
    let line = source
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("script");
    let clipped: String = line.chars().take(80).collect();
    if clipped.is_empty() {
        "script".to_string()
    } else {
        clipped
    }
}

/// Execute one script to settlement. Shared by the foreground call and a
/// background worker so both produce the same rows, stop reasons, and result.
#[allow(clippy::too_many_arguments)]
fn execute_script(
    executor: Arc<Executor>,
    agents: Option<Arc<dyn ScriptAgents>>,
    memory_bytes: usize,
    wall: Duration,
    call_id: &str,
    workspace: &str,
    source: &str,
    throw_on_error: bool,
    cancel: Option<ptc::CancelProbe>,
) -> Result {
    let started = Instant::now();
    let deadline = started + wall;
    let specs = executor.specs();
    let rows: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    // Bytes the script pulled out of tools, counted as they arrive. A cost
    // reader that wants "what did this script read" would otherwise have to
    // sum rows it truncated, and a row is capped at `LOG_ROW_BYTES`.
    let read_bytes = Arc::new(AtomicUsize::new(0));
    let agent_rows: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let script = format!("{}\n{}", tools_prelude(&specs), source);
    let bridge = Script {
        executor: Arc::clone(&executor),
        specs,
        parent: call_id.to_string(),
        workspace: workspace.to_string(),
        rows: Arc::clone(&rows),
        read_bytes: Arc::clone(&read_bytes),
        calls: 0,
        throw_on_error,
        deadline,
        agents,
        agent_rows: Arc::clone(&agent_rows),
        agents_started: 0,
        agents_failed: 0,
        cancel: cancel.clone(),
    };
    let outcome = ptc::run_controlled(
        &script,
        Box::new(bridge),
        ptc::Limits { memory_bytes, wall },
        cancel,
    );
    let recorded = match rows.lock() {
        Ok(guard) => guard.clone(),
        Err(poisoned) => poisoned.into_inner().clone(),
    };
    let recorded_agents = match agent_rows.lock() {
        Ok(guard) => guard.clone(),
        Err(poisoned) => poisoned.into_inner().clone(),
    };
    let stop_reason = outcome.stop_reason;
    let progress = outcome.progress.clone();
    let mut result = match outcome.into_result() {
        Ok(text) => {
            let (kept, cut) = head_at(&text, MAX_RESULT_BYTES);
            if cut {
                Result {
                    output: format!(
                        "{kept}\n\n[truncated] the script returned {} bytes and only the first {MAX_RESULT_BYTES} are above. Return less: slice the value in the script, or ask a narrower question.",
                        text.len()
                    ),
                    truncated: true,
                    ..Result::default()
                }
            } else {
                Result::ok(kept.to_string())
            }
        }
        Err(message) => {
            let code = match stop_reason {
                ptc::StopReason::Cancelled => CODE_CANCELLED,
                ptc::StopReason::Timeout => CODE_TIMEOUT,
                _ => CODE_SCRIPT_FAILED,
            };
            Result::error(code, format!("{SCRIPT_TOOL}: {message}"))
        }
    };
    // A script that died half way still made the calls it made; the rows
    // are attached either way so the log never loses a side effect.
    result.meta.insert(
        SCRIPT_CALLS_META.to_string(),
        Value::Array(recorded.clone()),
    );
    result
        .meta
        .insert("scriptCallCount".to_string(), json!(recorded.len()));
    result.meta.insert(
        "scriptBytes".to_string(),
        json!(read_bytes.load(Ordering::Acquire)),
    );
    result.meta.insert(
        "scriptWallMs".to_string(),
        json!(started.elapsed().as_millis() as i64),
    );
    // The run row is always attached, even when no agent started: the stop
    // reason and the progress a script reported are facts about this call.
    let failed_agents = recorded_agents
        .iter()
        .filter(|row| row.get("ok").and_then(Value::as_bool) != Some(true))
        .count();
    let phases: Vec<Value> = progress
        .phases
        .iter()
        .map(|phase| match &phase.detail {
            Some(detail) => json!({"name": phase.name, "detail": detail}),
            None => json!({"name": phase.name}),
        })
        .collect();
    let logs: Vec<Value> = progress
        .logs
        .iter()
        .map(|line| json!({"level": line.level, "message": line.message}))
        .collect();
    let mut run_row = json!({
        "parent": call_id,
        "agents": recorded_agents.len(),
        "failed": failed_agents,
        "ok": stop_reason == ptc::StopReason::Completed && failed_agents == 0,
        "ms": started.elapsed().as_millis() as i64,
        "stopReason": stop_reason.as_str(),
    });
    if !phases.is_empty() {
        run_row["phases"] = Value::Array(phases);
    }
    if !logs.is_empty() {
        run_row["logs"] = Value::Array(logs);
    }
    if progress.dropped > 0 {
        run_row["droppedProgress"] = json!(progress.dropped);
    }
    result.meta.insert(SCRIPT_RUN_META.to_string(), run_row);
    // The agents a script started are facts about this call, and the loop is
    // still the only writer: the rows go back with the result and the loop
    // turns each into a `workflow/agent`, then closes the run.
    if !recorded_agents.is_empty() {
        result.meta.insert(
            SCRIPT_AGENTS_META.to_string(),
            Value::Array(recorded_agents),
        );
    }
    result
}

/// One script's view of the tool set.
struct Script {
    executor: Arc<Executor>,
    specs: Vec<ToolSpec>,
    parent: String,
    workspace: String,
    rows: Arc<Mutex<Vec<Value>>>,
    read_bytes: Arc<AtomicUsize>,
    calls: usize,
    throw_on_error: bool,
    deadline: Instant,
    /// The runner `agent()` uses, or `None` when the operator did not enable
    /// agents. `None` is a refusal with a reason, never an empty answer.
    agents: Option<Arc<dyn ScriptAgents>>,
    agent_rows: Arc<Mutex<Vec<Value>>>,
    /// How many agents this script has started, which is also the index the next
    /// row gets.
    agents_started: usize,
    agents_failed: usize,
    /// Probe the host published when this script started, if any.
    cancel: Option<ptc::CancelProbe>,
}

/// One agent as a script wrote it.
///
/// `deny_unknown_fields` is the whole point: a script that spells an option
/// `bg` or `model` gets a refusal naming the argument instead of an agent that
/// quietly ignored what it asked for.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentArgs {
    #[serde(default)]
    name: String,
    prompt: String,
    #[serde(default)]
    tools: Option<Vec<String>>,
    #[serde(default)]
    persona: String,
    #[serde(default)]
    isolate: bool,
    /// Accepted only so it can be refused by name: a script's lifetime is its
    /// call, and an agent that outlived it would have no row to land in.
    #[serde(default)]
    background: bool,
}

impl AgentArgs {
    /// Decode one spec, or explain what a spec looks like.
    ///
    /// The message names the members rather than echoing the JSON parser: a
    /// script author has the schema in the tool description and needs to know
    /// which word was wrong.
    fn decode(spec: &str) -> std::result::Result<Self, String> {
        let value: Value = if spec.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str(spec).map_err(|err| {
                format!(
                    "agent(): the spec is not valid JSON ({err}); expected {{\"prompt\": \"<what to do>\", \"name\": \"<short label>\"}}"
                )
            })?
        };
        serde_json::from_value(value).map_err(|err| {
            format!(
                "agent(): {err}; expected {{\"prompt\": \"<what to do>\", \"name\": \"<short label>\"}} with only name, prompt, tools, persona, isolate"
            )
        })
    }

    /// The spec as the runner sees it, after the checks the host owns.
    fn checked(self, position: usize) -> std::result::Result<AgentSpec, String> {
        if self.background {
            return Err(
                "agent(): background is not available inside a script. A script's lifetime is this \
                 tool call, so an agent started here would outlive the call that has to record it. \
                 Use agents([...]) to run several at once and wait, or call the subagent tool with \
                 background: true for a child that reports back in a later turn."
                    .to_string(),
            );
        }
        let prompt = self.prompt.trim();
        if prompt.is_empty() {
            return Err(format!(
                "agent(): prompt is empty; agent #{} needs the task it should do",
                position + 1
            ));
        }
        if prompt.len() > MAX_AGENT_PROMPT_BYTES {
            return Err(format!(
                "agent(): prompt is {} bytes and the limit is {MAX_AGENT_PROMPT_BYTES}; name the file it should read instead of pasting it",
                prompt.len()
            ));
        }
        let name = if self.name.trim().is_empty() {
            format!("agent-{}", position + 1)
        } else {
            self.name.trim().to_string()
        };
        Ok(AgentSpec {
            name,
            prompt: prompt.to_string(),
            tools: self.tools,
            persona: self.persona,
            isolate: self.isolate,
        })
    }
}

impl Bridge for Script {
    fn call(&mut self, tool: &str, args: &str) -> std::result::Result<String, String> {
        if tool == SCRIPT_TOOL {
            return Err(format!(
                "{SCRIPT_TOOL}: a script may not call {SCRIPT_TOOL}; nesting is refused. Put these statements in this script, or make a second call."
            ));
        }
        let call_id = format!("{}.{}", self.parent, self.calls);
        let value = if args.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str::<Value>(args).map_err(|err| {
                format!(
                    "{call_id}: {tool}: arguments are not valid JSON ({err}); pass an object such as {{\"path\": \"a.txt\"}}"
                )
            })?
        };
        let Some(spec) = self.specs.iter().find(|spec| spec.name == tool) else {
            return Err(format!(
                "{call_id}: no such tool {tool:?}; this session has {}",
                available(&self.specs)
            ));
        };
        let expected = spec.clone();
        check_args(&expected, &value).map_err(|err| format!("{call_id}: {err}"))?;

        let mut child = Call::new(call_id.clone(), tool, value.clone(), self.workspace.clone());
        // The child inherits the parent's deadline: a script cannot buy itself
        // more wall clock by spending it on tools.
        child.deadline = Some(self.deadline);
        let result = self.executor.run(child);
        self.calls += 1;

        let (output, cut) = head_at(&result.output, LOG_ROW_BYTES);
        // The row carries the full size even when its text is cut, so the sum of
        // `bytes` over the rows is the script's `scriptBytes`.
        self.read_bytes
            .fetch_add(result.output.len(), Ordering::AcqRel);
        let row = json!({
            "callId": call_id,
            "tool": tool,
            "parent": self.parent,
            "args": value,
            "ok": !result.is_error,
            "code": result.code,
            "bytes": result.output.len(),
            "output": output,
            "truncated": result.truncated || cut,
        });
        match self.rows.lock() {
            Ok(mut rows) => rows.push(row),
            Err(poisoned) => poisoned.into_inner().push(row),
        }

        if result.is_error && self.throw_on_error {
            return Err(format!("{}: {}", tool, result.output));
        }
        Ok(json!({
            "ok": !result.is_error,
            "output": result.output,
            "code": result.code,
            "truncated": result.truncated,
        })
        .to_string())
    }

    fn budget(&self) -> Budget {
        Budget {
            remaining_ms: self
                .deadline
                .saturating_duration_since(Instant::now())
                .as_millis() as u64,
            calls: self.calls,
        }
    }

    fn cancelled(&self) -> bool {
        self.cancel.as_ref().is_some_and(|probe| probe())
    }

    /// One agent, waited for.
    fn agent(&mut self, spec: &str) -> std::result::Result<String, String> {
        if self.agents_started >= MAX_AGENTS_PER_SCRIPT {
            return Err(format!(
                "agent(): this script already started {} agents; the limit is {MAX_AGENTS_PER_SCRIPT} per script",
                self.agents_started
            ));
        }
        let runner = self.runner()?;
        let spec = AgentArgs::decode(spec)?.checked(self.agents_started)?;
        let index = self.agents_started;
        self.agents_started += 1;
        // A runner that cannot start an agent at all is a refusal the script can
        // catch; nothing ran, so no row is written.
        let (run, ms) = run_agent(runner.as_ref(), &spec)?;
        let (envelope, row) = self.record(index, &spec, run, ms);
        self.push_row(row);
        Ok(envelope.to_string())
    }

    /// Several agents at once, all waited for.
    ///
    /// The default in [`Bridge`] runs them one after another; this one runs them
    /// in parallel because a fan-out that is secretly serial spends the wall
    /// clock of every agent in turn. The bound is stated rather than guessed: a
    /// script that asks for more than [`MAX_PARALLEL_AGENTS`] is refused before
    /// anything starts, so a typo cannot fill the runner's queue behind the
    /// caller's back.
    fn agents(&mut self, spec: &str) -> std::result::Result<String, String> {
        let runner = self.runner()?;
        let value: Value = serde_json::from_str(spec).map_err(|err| {
            format!("agents(): the argument is not a JSON array ({err}); expected [{{\"prompt\": \"...\"}}]")
        })?;
        let Value::Array(items) = value else {
            return Err(
                "agents(): expected an array of specs, for example [{prompt: 'review a'}, {prompt: 'review b'}]"
                    .to_string(),
            );
        };
        if items.is_empty() {
            return Err(
                "agents(): the array is empty; pass at least one spec, or call nothing at all"
                    .to_string(),
            );
        }
        if items.len() > MAX_PARALLEL_AGENTS {
            return Err(format!(
                "agents(): {} specs at once, and the limit is {MAX_PARALLEL_AGENTS}; call agents() again with the next batch",
                items.len()
            ));
        }
        if self.agents_started + items.len() > MAX_AGENTS_PER_SCRIPT {
            return Err(format!(
                "agents(): this script would start {} agents in total; the limit is {MAX_AGENTS_PER_SCRIPT} per script",
                self.agents_started + items.len()
            ));
        }
        // Every spec is checked before any of them starts: a batch that is
        // wrong at position 3 must not spend three agents finding that out.
        let mut specs = Vec::with_capacity(items.len());
        for (offset, item) in items.into_iter().enumerate() {
            let position = self.agents_started + offset;
            let decoded: AgentArgs = serde_json::from_value(item).map_err(|err| {
                format!(
                    "agents(): spec #{}: {err}; expected {{\"prompt\": \"...\"}} with only name, prompt, tools, persona, isolate",
                    position + 1
                )
            })?;
            specs.push(decoded.checked(position)?);
        }

        let first = self.agents_started;
        self.agents_started += specs.len();
        let runs: Vec<std::result::Result<(AgentRun, i64), String>> = std::thread::scope(|scope| {
            let handles: Vec<_> = specs
                .iter()
                .map(|spec| {
                    let runner = Arc::clone(&runner);
                    scope.spawn(move || run_agent(runner.as_ref(), spec))
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| {
                    handle
                        .join()
                        .unwrap_or_else(|_| Err("agents(): an agent thread panicked".to_string()))
                })
                .collect()
        });

        let mut out = Vec::with_capacity(specs.len());
        let mut failure: Option<String> = None;
        for (offset, (spec, run)) in specs.iter().zip(runs).enumerate() {
            match run {
                Ok((run, ms)) => {
                    let (envelope, row) = self.record(first + offset, spec, run, ms);
                    self.push_row(row);
                    out.push(envelope);
                }
                // One agent that could not start does not discard the ones that
                // did: their rows are already facts. The batch reports the first
                // refusal as an exception, and the script decides what next.
                Err(why) => {
                    if failure.is_none() {
                        failure = Some(format!("agents(): spec #{}: {why}", first + offset + 1));
                    }
                }
            }
        }
        match failure {
            Some(why) => Err(why),
            None => Ok(Value::Array(out).to_string()),
        }
    }
}

impl Script {
    fn runner(&self) -> std::result::Result<Arc<dyn ScriptAgents>, String> {
        self.agents.clone().ok_or_else(|| {
            "agent(): this session has no agent runner wired, so nothing was started. Agents inside a \
             script are opt-in (`ptc.agents`); until the operator turns them on, do the work with \
             tools, or call the subagent tool directly."
                .to_string()
        })
    }

    /// The envelope the script sees and the row the log gets, from one run.
    fn record(&mut self, index: usize, spec: &AgentSpec, run: AgentRun, ms: i64) -> (Value, Value) {
        if !run.ok {
            self.agents_failed += 1;
        }
        let (note, cut) = head_at(&run.note, H_AGENT_ROW_BYTES);
        let row = json!({
            "index": index,
            "name": spec.name,
            "ok": run.ok,
            "bytes": run.text.len(),
            "ms": ms,
            "note": note,
            "truncated": cut,
        });
        let envelope = json!({
            "ok": run.ok,
            "name": spec.name,
            "text": run.text,
            "note": run.note,
        });
        (envelope, row)
    }

    fn push_row(&self, row: Value) {
        match self.agent_rows.lock() {
            Ok(mut rows) => rows.push(row),
            Err(poisoned) => poisoned.into_inner().push(row),
        }
    }
}

/// Run one agent and time it.
///
/// The timing is measured here rather than asked of the runner: a runner that
/// forgot to report it would make every row look instant, and the number a
/// reader compares is "how long did this agent take".
fn run_agent(
    runner: &dyn ScriptAgents,
    spec: &AgentSpec,
) -> std::result::Result<(AgentRun, i64), String> {
    let started = Instant::now();
    let run = runner.run(spec)?;
    Ok((run, started.elapsed().as_millis() as i64))
}

/// The `tools.<name>(args)` functions, generated from the schemas this session
/// actually advertises.
///
/// A generated function is a name and a parse, not a signature: the host
/// validates the arguments, because a JavaScript function built from a JSON
/// schema would be a second, weaker copy of the check that already exists.
/// `run_script` is left out on purpose — the host refuses a recursion anyway,
/// and a function that always throws is a trap.
fn tools_prelude(specs: &[ToolSpec]) -> String {
    let mut out =
        String::from("globalThis.tools = (function () {\n  const t = Object.create(null);\n");
    let mut docs = Map::new();
    for spec in specs {
        if spec.name == SCRIPT_TOOL {
            continue;
        }
        let quoted = json!(spec.name).to_string();
        out.push_str(&format!(
            "  t[{quoted}] = function (args) {{ return JSON.parse(callTool({quoted}, JSON.stringify(args === undefined ? {{}} : args))); }};\n"
        ));
        docs.insert(
            spec.name.clone(),
            json!({
                "description": spec.description,
                "schema": spec.schema,
            }),
        );
    }
    out.push_str("  return t;\n})();\n");
    // Full schemas stay in the script runtime rather than in the prompt: a
    // script that is unsure of one tool's arguments asks for that one doc
    // with `help(name)`, and every other tool costs nothing.
    let docs = Value::Object(docs).to_string();
    out.push_str(&format!(
        "globalThis.help = (function () {{\n  const docs = {docs};\n  return function (name) {{\n    if (name === undefined || name === null) return {{ ok: true, tools: Object.keys(docs) }};\n    const doc = Object.prototype.hasOwnProperty.call(docs, name) ? docs[name] : null;\n    if (!doc) return {{ ok: false, error: 'unknown tool: ' + String(name), available: Object.keys(docs) }};\n    return {{ ok: true, name: name, description: doc.description, schema: doc.schema }};\n  }};\n}})();\n"
    ));
    out
}

fn available(specs: &[ToolSpec]) -> String {
    let names: Vec<&str> = specs
        .iter()
        .map(|spec| spec.name.as_str())
        .filter(|name| *name != SCRIPT_TOOL)
        .collect();
    names.join(", ")
}

/// Check one call's arguments against the tool's own schema.
///
/// Shape only: a missing required member, a member of the wrong type, or one
/// the schema says it does not accept. The tool still decodes its arguments
/// itself — this is the cheap refusal that happens before a bad call costs a
/// policy decision, and its message has to be specific enough to fix the script.
fn check_args(spec: &ToolSpec, args: &Value) -> std::result::Result<(), String> {
    let Value::Object(given) = args else {
        return Err(format!(
            "{}: arguments must be an object, e.g. {}",
            spec.name,
            example(&spec.schema)
        ));
    };
    let Some(schema) = spec.schema.as_object() else {
        return Ok(());
    };
    let properties = schema.get("properties").and_then(Value::as_object);
    if let Some(Value::Array(required)) = schema.get("required") {
        for name in required.iter().filter_map(Value::as_str) {
            if !given.contains_key(name) {
                let kind = properties
                    .and_then(|props| props.get(name))
                    .and_then(|prop| prop.get("type"))
                    .and_then(Value::as_str)
                    .unwrap_or("a value");
                return Err(format!(
                    "{}: missing required argument {name:?} ({kind}); expected {}",
                    spec.name,
                    example(&spec.schema)
                ));
            }
        }
    }
    let Some(properties) = properties else {
        return Ok(());
    };
    for (key, value) in given {
        let Some(prop) = properties.get(key) else {
            if schema.get("additionalProperties") == Some(&Value::Bool(false)) {
                return Err(format!(
                    "{}: unexpected argument {key:?}; this tool accepts {}",
                    spec.name,
                    accepted(schema)
                ));
            }
            continue;
        };
        if let Some(kind) = prop.get("type").and_then(Value::as_str) {
            if !has_type(kind, value) {
                return Err(format!(
                    "{}: argument {key:?} must be {kind}, got {}",
                    spec.name,
                    json_kind(value)
                ));
            }
        }
        // An enum is part of the shape: a value outside it is refused here,
        // where the message can list what was allowed, rather than one layer
        // down where the tool only knows it does not understand the value.
        if let Some(allowed) = prop.get("enum").and_then(Value::as_array) {
            if !allowed.iter().any(|option| option == value) {
                let options: Vec<String> = allowed.iter().map(quote).collect();
                return Err(format!(
                    "{}: argument {key:?} must be one of {}, got {}",
                    spec.name,
                    options.join(", "),
                    quote(value)
                ));
            }
        }
    }
    Ok(())
}

/// What a tool accepts, in the form of its own schema: required members plain,
/// optional ones marked, and a default spelled out instead of implied.
fn accepted(schema: &Map<String, Value>) -> String {
    let properties = match schema.get("properties").and_then(Value::as_object) {
        Some(properties) => properties,
        None => return "no arguments".to_string(),
    };
    let required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|names| names.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut parts = Vec::new();
    for (name, prop) in properties {
        let mut part = name.clone();
        if !required.contains(&name.as_str()) {
            match prop.get("default") {
                Some(default) => part.push_str(&format!(" = {}", quote(default))),
                None => part.push('?'),
            }
        }
        parts.push(part);
    }
    if parts.is_empty() {
        return "no arguments".to_string();
    }
    parts.join(", ")
}

/// A value as JSON source, which is also how a script would write it.
fn quote(value: &Value) -> String {
    value.to_string()
}

fn has_type(kind: &str, value: &Value) -> bool {
    match kind {
        "string" => value.is_string(),
        "number" => value.is_number(),
        "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
        "boolean" => value.is_boolean(),
        "object" => value.is_object(),
        "array" => value.is_array(),
        "null" => value.is_null(),
        // A type this build does not know is not evidence of a bad argument.
        _ => true,
    }
}

fn json_kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// The smallest call that could satisfy the schema's required members, so the
/// error shows a shape instead of naming types the model already knows.
fn example(schema: &Value) -> String {
    let object = schema.as_object();
    let required = object
        .and_then(|schema| schema.get("required"))
        .and_then(Value::as_array);
    let properties = object
        .and_then(|schema| schema.get("properties"))
        .and_then(Value::as_object);
    let mut sample = Map::new();
    for name in required.into_iter().flatten().filter_map(Value::as_str) {
        let kind = properties
            .and_then(|props| props.get(name))
            .and_then(|prop| prop.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("string");
        let placeholder = match kind {
            "number" | "integer" => json!(0),
            "boolean" => json!(false),
            "array" => json!([]),
            "object" => json!({}),
            _ => json!(format!("<{name}>")),
        };
        sample.insert(name.to_string(), placeholder);
    }
    Value::Object(sample).to_string()
}

/// The longest prefix of `text` under `limit` bytes that does not split a
/// character, and whether anything was dropped.
fn head_at(text: &str, limit: usize) -> (&str, bool) {
    if text.len() <= limit {
        return (text, false);
    }
    let mut end = 0;
    for (index, ch) in text.char_indices() {
        let next = index + ch.len_utf8();
        if next > limit {
            break;
        }
        end = next;
    }
    (&text[..end], true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::ExecutorOptions;
    use crate::{FsRead, Registry};
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicUsize as TestCounter;

    /// A runner that answers with the prompt it was given, so a test can tell
    /// which agent produced which text without a real model.
    struct EchoAgents {
        seen: Mutex<Vec<AgentSpec>>,
        running: TestCounter,
        peak: TestCounter,
        delay: Duration,
    }

    impl EchoAgents {
        fn new(delay: Duration) -> Self {
            Self {
                seen: Mutex::new(Vec::new()),
                running: TestCounter::new(0),
                peak: TestCounter::new(0),
                delay,
            }
        }

        fn seen(&self) -> Vec<AgentSpec> {
            match self.seen.lock() {
                Ok(guard) => guard.clone(),
                Err(poisoned) => poisoned.into_inner().clone(),
            }
        }
    }

    impl ScriptAgents for EchoAgents {
        fn run(&self, spec: &AgentSpec) -> std::result::Result<AgentRun, String> {
            match self.seen.lock() {
                Ok(mut seen) => seen.push(spec.clone()),
                Err(poisoned) => poisoned.into_inner().push(spec.clone()),
            }
            // Peak overlap is measured, not inferred from elapsed time: this is
            // what makes "agents() really overlapped" an assertion.
            let now = self.running.fetch_add(1, Ordering::AcqRel) + 1;
            self.peak.fetch_max(now, Ordering::AcqRel);
            std::thread::sleep(self.delay);
            self.running.fetch_sub(1, Ordering::AcqRel);
            Ok(AgentRun {
                ok: !spec.prompt.contains("fail"),
                note: format!("{} ran", spec.name),
                text: format!("{}:{}", spec.name, spec.prompt),
            })
        }
    }

    /// A tool that answers with its own name and the `text` argument, so the
    /// assertions can tell which call produced which output.
    struct Probe {
        name: &'static str,
        fails: bool,
    }

    impl Tool for Probe {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: self.name.to_string(),
                description: "probe tool for the script tests".into(),
                schema: json!({
                    "type": "object",
                    "properties": {"text": {"type": "string"}},
                    "required": ["text"],
                    "additionalProperties": false
                }),
            }
        }

        fn call(&self, call: Call) -> Result {
            let text = call
                .args
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if self.fails {
                return Result::error("probe_failed", format!("{} refuses {text}", self.name));
            }
            Result::ok(format!("{}:{text}", self.name))
        }
    }

    fn executor_with(tools: Vec<Arc<dyn Tool>>, workspace: &str) -> (Arc<Executor>, Slot) {
        let mut all = tools;
        let script = RunScriptTool::new(8 * 1024 * 1024, Duration::from_secs(10));
        let slot = script.slot();
        all.push(Arc::new(script));
        let executor = Arc::new(Executor::from_registry(
            Registry::new(all),
            ExecutorOptions {
                workspace: workspace.to_string(),
                ..ExecutorOptions::default()
            },
        ));
        install(&slot, Arc::clone(&executor));
        (executor, slot)
    }

    fn probe(name: &'static str) -> Arc<dyn Tool> {
        Arc::new(Probe { name, fails: false })
    }

    fn run_script(executor: &Executor, id: &str, args: Value) -> Result {
        run_script_in(executor, id, "/ws", args)
    }

    /// The child calls run where the script ran, not where the executor was
    /// built: a subagent's workspace is on the call, not on the executor.
    fn run_script_in(executor: &Executor, id: &str, workspace: &str, args: Value) -> Result {
        executor.run(Call::new(id, SCRIPT_TOOL, args, workspace))
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ptc-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    #[test]
    fn installing_the_script_tool_does_not_keep_the_registry_alive() {
        let script = RunScriptTool::new(8 * 1024 * 1024, Duration::from_secs(10));
        let slot = script.slot();
        let registry = Arc::new(Registry::new(vec![Arc::new(script) as Arc<dyn Tool>]));
        let weak_registry = Arc::downgrade(&registry);
        let executor = Arc::new(Executor::new(
            Arc::clone(&registry),
            ExecutorOptions {
                workspace: "/ws".to_string(),
                ..ExecutorOptions::default()
            },
        ));
        install(&slot, Arc::clone(&executor));
        assert!(installed(&slot).is_some());

        // The slot still exists here, as the tool's own handle would, but the
        // executor it stores must not keep the registry alive on its own.
        drop(executor);
        drop(registry);
        assert!(
            weak_registry.upgrade().is_none(),
            "registry -> tool -> slot -> executor must not close an Arc cycle back to the registry"
        );
    }

    #[test]
    fn a_script_calls_a_real_tool_and_returns_its_result() {
        let dir = scratch("read");
        let file = dir.join("a.txt");
        fs::write(&file, "hello from a script\n").expect("write fixture");
        let workspace = dir.to_string_lossy().into_owned();
        let (executor, _slot) =
            executor_with(vec![Arc::new(FsRead::new()) as Arc<dyn Tool>], &workspace);

        let result = run_script_in(
            &executor,
            "c1",
            &workspace,
            json!({"script": "const r = tools.fs_read({path: 'a.txt'}); if (!r.ok) throw new Error(r.output); r.output.trim()"}),
        );
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(result.output, "hello from a script");
        let rows = result
            .meta
            .get(SCRIPT_CALLS_META)
            .and_then(Value::as_array)
            .expect("the inner call is recorded");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].get("tool"), Some(&json!("fs_read")));
        assert_eq!(rows[0].get("ok"), Some(&json!(true)));
    }

    #[test]
    fn help_returns_one_tool_schema_on_demand() {
        let (executor, _slot) = executor_with(vec![probe("alpha")], "/ws");
        let result = run_script(
            &executor,
            "c-help",
            json!({"script": "const d = help('alpha'); const all = help(); const miss = help('nope'); d.ok + ':' + d.name + ':' + d.schema.properties.text.type + ':' + d.schema.required[0] + ':' + all.tools.includes('alpha') + ':' + all.tools.includes('run_script') + ':' + miss.ok"}),
        );
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(result.output, "true:alpha:string:text:true:false:false");
    }

    #[test]
    fn two_inner_calls_become_two_rows_that_name_their_parent() {
        let (executor, _slot) = executor_with(vec![probe("alpha"), probe("beta")], "/ws");
        let result = run_script(
            &executor,
            "c7",
            json!({"script": "tools.alpha({text: 'one'}).output + '|' + tools.beta({text: 'two'}).output"}),
        );
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(result.output, "alpha:one|beta:two");

        let rows = result
            .meta
            .get(SCRIPT_CALLS_META)
            .and_then(Value::as_array)
            .expect("two rows");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].get("callId"), Some(&json!("c7.0")));
        assert_eq!(rows[1].get("callId"), Some(&json!("c7.1")));
        for row in rows {
            assert_eq!(
                row.get("parent"),
                Some(&json!("c7")),
                "every row names the script call it belongs to: {row}"
            );
            assert_eq!(row.get("ok"), Some(&json!(true)));
        }
        assert_eq!(rows[1].get("tool"), Some(&json!("beta")));
    }

    #[test]
    fn the_script_meta_carries_totals_a_cost_reader_does_not_have_to_sum() {
        let (executor, _slot) = executor_with(vec![probe("alpha"), probe("beta")], "/ws");
        let result = run_script(
            &executor,
            "c9",
            json!({"script": "tools.alpha({text: 'one'}); tools.beta({text: 'two'}); 'done'"}),
        );
        assert!(!result.is_error, "{}", result.output);
        let rows = result
            .meta
            .get(SCRIPT_CALLS_META)
            .and_then(Value::as_array)
            .expect("two rows");
        let summed: u64 = rows
            .iter()
            .map(|row| row.get("bytes").and_then(Value::as_u64).unwrap_or(0))
            .sum();
        assert_eq!(
            result.meta.get("scriptBytes").and_then(Value::as_u64),
            Some(summed),
            "the total is the sum of the rows: {rows:?}"
        );
        assert_eq!(summed, ("alpha:one".len() + "beta:two".len()) as u64);
        assert_eq!(
            result.meta.get("scriptCallCount").and_then(Value::as_u64),
            Some(2)
        );
        assert!(
            result
                .meta
                .get("scriptWallMs")
                .and_then(Value::as_i64)
                .is_some_and(|ms| ms >= 0),
            "a script that ran has a wall time, even if it is zero milliseconds"
        );
    }

    #[test]
    fn a_script_may_not_call_run_script() {
        let (executor, _slot) = executor_with(vec![probe("alpha")], "/ws");
        let result = run_script(
            &executor,
            "c1",
            json!({"script": "callTool('run_script', '{}')"}),
        );
        assert!(result.is_error, "{}", result.output);
        assert!(
            result.output.contains("may not call run_script"),
            "the refusal has to say what was refused: {}",
            result.output
        );
        // The generated surface does not offer it either.
        let missing = run_script(
            &executor,
            "c2",
            json!({"script": "tools.run_script({script: '1'})"}),
        );
        assert!(missing.is_error, "{}", missing.output);
    }

    #[test]
    fn an_unwired_slot_refuses_instead_of_pretending() {
        let script = RunScriptTool::new(8 * 1024 * 1024, Duration::from_secs(5));
        let tools: Vec<Arc<dyn Tool>> = vec![Arc::new(script)];
        let executor = Executor::from_registry(
            Registry::new(tools),
            ExecutorOptions {
                workspace: "/ws".into(),
                ..ExecutorOptions::default()
            },
        );
        let result = run_script(&executor, "c1", json!({"script": "'never runs'"}));
        assert!(result.is_error);
        assert_eq!(result.code, CODE_NOT_ENABLED);
        assert!(result.output.contains("nothing ran"), "{}", result.output);
    }

    #[test]
    fn a_failed_call_is_an_envelope_until_throw_on_error() {
        let (executor, _slot) = executor_with(
            vec![Arc::new(Probe {
                name: "alpha",
                fails: true,
            })],
            "/ws",
        );
        let envelope = run_script(
            &executor,
            "c1",
            json!({"script": "const r = tools.alpha({text: 'x'}); r.ok + ':' + r.code"}),
        );
        assert!(!envelope.is_error, "{}", envelope.output);
        assert_eq!(envelope.output, "false:probe_failed");

        let thrown = run_script(
            &executor,
            "c2",
            json!({"script": "tools.alpha({text: 'x'})", "throwOnError": true}),
        );
        assert!(thrown.is_error, "{}", thrown.output);
        assert!(thrown.output.contains("refuses x"), "{}", thrown.output);
        // The call that failed is still in the log, even though the script died.
        let rows = thrown
            .meta
            .get(SCRIPT_CALLS_META)
            .and_then(Value::as_array)
            .expect("the failed call is recorded");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].get("ok"), Some(&json!(false)));
    }

    #[test]
    fn bad_arguments_name_the_argument_and_the_expected_shape() {
        let (executor, _slot) = executor_with(vec![probe("alpha")], "/ws");
        let result = run_script(
            &executor,
            "c1",
            json!({"script": "tools.alpha({txt: 'x'})"}),
        );
        assert!(result.is_error, "{}", result.output);
        assert!(result.output.contains("\"text\""), "{}", result.output);
        assert!(
            result.output.contains("missing required"),
            "{}",
            result.output
        );
        assert!(
            result.output.contains("{\"text\":\"<text>\"}"),
            "the error shows a call that would work: {}",
            result.output
        );
    }

    #[test]
    fn an_enum_is_part_of_the_shape_and_a_default_is_spelled_out() {
        // A tool with a closed set of values and a default: the two things a
        // schema knows that an error message used to leave out.
        struct Modey;
        impl Tool for Modey {
            fn spec(&self) -> ToolSpec {
                ToolSpec {
                    name: "modey".to_string(),
                    description: "probe with an enum and a default".into(),
                    schema: json!({
                        "type": "object",
                        "properties": {
                            "mode": {"type": "string", "enum": ["allow", "ask", "never"]},
                            "limit": {"type": "integer", "default": 2000}
                        },
                        "additionalProperties": false
                    }),
                }
            }

            fn call(&self, _call: Call) -> Result {
                Result::ok("modey".to_string())
            }
        }
        let (executor, _slot) = executor_with(vec![Arc::new(Modey)], "/ws");
        let bad = run_script(
            &executor,
            "c1",
            json!({"script": "tools.modey({mode: 'always'})"}),
        );
        assert!(bad.is_error, "{}", bad.output);
        assert!(
            bad.output
                .contains("\"mode\" must be one of \"allow\", \"ask\", \"never\""),
            "the refusal lists what was allowed: {}",
            bad.output
        );
        assert!(bad.output.contains("\"always\""), "{}", bad.output);

        let good = run_script(
            &executor,
            "c2",
            json!({"script": "JSON.stringify(tools.modey({mode: 'ask'}))"}),
        );
        assert!(!good.is_error, "{}", good.output);

        let extra = run_script(&executor, "c3", json!({"script": "tools.modey({nope: 1})"}));
        assert!(extra.is_error, "{}", extra.output);
        assert!(
            extra.output.contains("limit = 2000"),
            "the listing says which argument has a default: {}",
            extra.output
        );
        assert!(
            extra.output.contains("mode?"),
            "and which one is merely optional: {}",
            extra.output
        );
    }

    #[test]
    fn a_script_can_read_what_is_left_of_its_budget() {
        let (executor, _slot) = executor_with(vec![probe("alpha")], "/ws");
        let result = run_script(
            &executor,
            "c1",
            json!({"script": "const before = remaining(); tools.alpha({text: 'x'}); const after = remaining(); before.calls + ':' + after.calls + ':' + (after.remainingMs > 0)"}),
        );
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(result.output, "0:1:true");
    }

    /// The same executor, plus an agent runner behind its slot.
    fn executor_with_agents(
        tools: Vec<Arc<dyn Tool>>,
        workspace: &str,
        agents: Arc<dyn ScriptAgents>,
    ) -> Arc<Executor> {
        let mut all = tools;
        let script = RunScriptTool::new(8 * 1024 * 1024, Duration::from_secs(20));
        let slot = script.slot();
        let agent_slot = script.agents_slot();
        all.push(Arc::new(script));
        let executor = Arc::new(Executor::from_registry(
            Registry::new(all),
            ExecutorOptions {
                workspace: workspace.to_string(),
                ..ExecutorOptions::default()
            },
        ));
        install(&slot, Arc::clone(&executor));
        crate::ptc::install_agents(&agent_slot, agents);
        executor
    }

    fn agent_rows(result: &Result) -> Vec<Value> {
        result
            .meta
            .get(SCRIPT_AGENTS_META)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    }

    #[test]
    fn a_script_starts_an_agent_and_reads_its_answer() {
        let echo = Arc::new(EchoAgents::new(Duration::ZERO));
        let executor = executor_with_agents(vec![], "/ws", echo.clone());
        let result = run_script(
            &executor,
            "c1",
            json!({"script": "const r = agent({name: 'scout', prompt: 'read a'}); r.ok + '|' + r.text"}),
        );
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(result.output, "true|scout:read a");

        // The runner saw exactly what the script asked for.
        let seen = echo.seen();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].name, "scout");
        assert_eq!(seen[0].prompt, "read a");

        // And the call says so in its meta, which is what the loop writes down.
        let rows = agent_rows(&result);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].get("index"), Some(&json!(0)));
        assert_eq!(rows[0].get("name"), Some(&json!("scout")));
        assert_eq!(rows[0].get("ok"), Some(&json!(true)));
        let run = result
            .meta
            .get(SCRIPT_RUN_META)
            .and_then(Value::as_object)
            .expect("the run is closed");
        assert_eq!(run.get("agents"), Some(&json!(1)));
        assert_eq!(run.get("ok"), Some(&json!(true)));
        assert_eq!(run.get("parent"), Some(&json!("c1")));
    }

    #[test]
    fn an_unwired_runner_refuses_and_names_the_knob() {
        // No agents slot filled: the same tool, nothing behind it.
        let (executor, _slot) = executor_with(vec![probe("alpha")], "/ws");
        let result = run_script(
            &executor,
            "c1",
            json!({"script": "agent({prompt: 'never runs'})"}),
        );
        assert!(result.is_error, "{}", result.output);
        assert!(
            result.output.contains("no agent runner wired"),
            "the refusal has to say nothing ran: {}",
            result.output
        );
        assert!(
            result.output.contains("ptc.agents"),
            "and name the switch that would fix it: {}",
            result.output
        );
        // Nothing ran, so nothing is recorded as having run.
        assert!(agent_rows(&result).is_empty());
    }

    #[test]
    fn agents_overlap_and_every_row_keeps_its_index() {
        let echo = Arc::new(EchoAgents::new(Duration::from_millis(60)));
        let executor = executor_with_agents(vec![], "/ws", echo.clone());
        let result = run_script(
            &executor,
            "c9",
            json!({"script": "agents([{name: 'a', prompt: 'one'}, {name: 'b', prompt: 'two'}, {name: 'c', prompt: 'fail'}]).map(r => r.name + ':' + r.ok).join(',')"}),
        );
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(result.output, "a:true,b:true,c:false");
        assert!(
            echo.peak.load(Ordering::Acquire) >= 2,
            "three agents were asked for and only {} ran at once",
            echo.peak.load(Ordering::Acquire)
        );

        let rows = agent_rows(&result);
        let indices: Vec<u64> = rows
            .iter()
            .filter_map(|row| row.get("index").and_then(Value::as_u64))
            .collect();
        assert_eq!(indices, vec![0, 1, 2], "results keep the order asked for");
        let run = result.meta.get(SCRIPT_RUN_META).expect("the run closes");
        assert_eq!(run.get("agents"), Some(&json!(3)));
        assert_eq!(
            run.get("failed"),
            Some(&json!(1)),
            "a failed agent is counted, not hidden"
        );
        assert_eq!(run.get("ok"), Some(&json!(false)));
    }

    #[test]
    fn a_batch_over_the_limit_is_refused_before_anything_starts() {
        let echo = Arc::new(EchoAgents::new(Duration::ZERO));
        let executor = executor_with_agents(vec![], "/ws", echo.clone());
        let too_many = (0..=MAX_PARALLEL_AGENTS)
            .map(|n| format!("{{prompt: 'p{n}'}}"))
            .collect::<Vec<_>>()
            .join(", ");
        let result = run_script(
            &executor,
            "c1",
            json!({"script": format!("agents([{too_many}])")}),
        );
        assert!(result.is_error, "{}", result.output);
        assert!(
            result
                .output
                .contains(&format!("the limit is {MAX_PARALLEL_AGENTS}")),
            "{}",
            result.output
        );
        assert!(echo.seen().is_empty(), "nothing started, so nothing ran");
    }

    #[test]
    fn a_script_over_the_total_agent_budget_is_refused() {
        let echo = Arc::new(EchoAgents::new(Duration::ZERO));
        let executor = executor_with_agents(vec![], "/ws", echo);
        let result = run_script(
            &executor,
            "c1",
            json!({"script": format!(
                "for (let i = 0; i < {}; i++) {{ agent({{prompt: 'x'}}); }}",
                MAX_AGENTS_PER_SCRIPT + 1
            )}),
        );
        assert!(result.is_error, "{}", result.output);
        assert!(
            result
                .output
                .contains(&format!("the limit is {MAX_AGENTS_PER_SCRIPT} per script")),
            "{}",
            result.output
        );
    }

    #[test]
    fn a_background_agent_is_refused_with_the_alternative() {
        let echo = Arc::new(EchoAgents::new(Duration::ZERO));
        let executor = executor_with_agents(vec![], "/ws", echo);
        let result = run_script(
            &executor,
            "c1",
            json!({"script": "agent({prompt: 'x', background: true})"}),
        );
        assert!(result.is_error, "{}", result.output);
        assert!(
            result
                .output
                .contains("background is not available inside a script"),
            "{}",
            result.output
        );
        assert!(
            result.output.contains("agents([...])"),
            "the refusal names what to do instead: {}",
            result.output
        );
    }

    #[test]
    fn a_completed_script_reports_its_stop_reason_and_progress_in_meta() {
        let (executor, _slot) = executor_with(vec![], "/ws");
        let result = run_script(
            &executor,
            "c-progress",
            json!({"script": "phase('collect', 'one file'); log('working', 'warn'); 'ok'"}),
        );
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(result.output, "ok");
        let run = result
            .meta
            .get(SCRIPT_RUN_META)
            .expect("scriptRun is always present");
        assert_eq!(run.get("stopReason"), Some(&json!("completed")));
        assert_eq!(run.get("ok"), Some(&json!(true)));
        assert_eq!(run.pointer("/phases/0/name"), Some(&json!("collect")));
        assert_eq!(run.pointer("/phases/0/detail"), Some(&json!("one file")));
        assert_eq!(run.pointer("/logs/0/level"), Some(&json!("warn")));
        assert_eq!(run.pointer("/logs/0/message"), Some(&json!("working")));
    }

    #[test]
    fn a_failed_script_reports_an_error_stop_reason() {
        let (executor, _slot) = executor_with(vec![], "/ws");
        let result = run_script(
            &executor,
            "c-fail",
            json!({"script": "throw new Error('boom')"}),
        );
        assert!(result.is_error, "{}", result.output);
        assert_eq!(result.code, CODE_SCRIPT_FAILED);
        let run = result.meta.get(SCRIPT_RUN_META).expect("scriptRun");
        assert_eq!(run.get("stopReason"), Some(&json!("error")));
        assert_eq!(run.get("ok"), Some(&json!(false)));
    }

    #[test]
    fn an_unknown_agent_option_is_refused_by_name() {
        let echo = Arc::new(EchoAgents::new(Duration::ZERO));
        let executor = executor_with_agents(vec![], "/ws", echo.clone());
        let result = run_script(
            &executor,
            "c1",
            json!({"script": "agent({prompt: 'x', model: 'sonnet'})"}),
        );
        assert!(result.is_error, "{}", result.output);
        assert!(result.output.contains("model"), "{}", result.output);
        assert!(
            result.output.contains("expected {"),
            "the refusal shows the shape: {}",
            result.output
        );
        assert!(echo.seen().is_empty());
    }

    #[test]
    fn an_agent_prompt_that_is_a_pasted_file_is_refused() {
        let echo = Arc::new(EchoAgents::new(Duration::ZERO));
        let executor = executor_with_agents(vec![], "/ws", echo);
        let long = "x".repeat(MAX_AGENT_PROMPT_BYTES + 1);
        let result = run_script(
            &executor,
            "c1",
            json!({"script": format!("agent({{prompt: '{long}'}})")}),
        );
        assert!(result.is_error, "{}", result.output);
        assert!(
            result.output.contains("name the file it should read"),
            "{}",
            result.output
        );
    }

    #[test]
    fn a_background_script_runs_as_a_job_and_can_be_polled() {
        let dir = scratch("bg");
        let workspace = dir.to_string_lossy().into_owned();
        let (executor, _slot) = executor_with(vec![probe("alpha")], &workspace);
        let started = run_script_in(
            &executor,
            "call-bg",
            &workspace,
            json!({"script": "tools.alpha({text: 'hi'})", "runInBackground": true}),
        );
        assert!(!started.is_error, "{}", started.output);
        let id = started
            .meta
            .get("jobId")
            .and_then(Value::as_str)
            .expect("jobId")
            .to_string();
        assert!(
            started.output.contains("started in background"),
            "{}",
            started.output
        );
        let mut settled = None;
        for _ in 0..200 {
            let polled = run_script_in(&executor, "poll-1", &workspace, json!({"job": id.clone()}));
            if polled.meta.get("status") == Some(&json!("completed")) {
                settled = Some(polled);
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let settled = settled.expect("background script settled");
        assert!(settled.output.contains("alpha:hi"), "{}", settled.output);
        assert_eq!(settled.meta.get("stopReason"), Some(&json!("completed")));
        let listed = run_script_in(&executor, "list-1", &workspace, json!({"list": true}));
        assert!(!listed.is_error, "{}", listed.output);
        assert!(listed.output.contains(&id), "{}", listed.output);
        let missing = run_script_in(&executor, "job-1", &workspace, json!({"job": "nope"}));
        assert!(missing.is_error);
        assert_eq!(missing.code, background::CODE_JOB_NOT_FOUND);
    }
}
