//! A script engine for statement-level tool binding.
//!
//! The point of this module is one execution shape: the model writes a script,
//! every call the script makes to `callTool` becomes a real tool call, and the
//! script's return value is the tool result. That is what makes a batch of
//! forty file reads cost one decision instead of forty.
//!
//! Two rules keep it honest:
//!
//! - The engine never sees a tool. It sees a [`Bridge`](crate::ptc::Bridge) the
//!   caller supplies, so the caller decides which tools exist and how each inner
//!   call is recorded, approved and timed.
//! - The engine fails closed. A missing `bridge` method, an over-budget script,
//!   a thrown exception and a memory exhaustion all come back as `Err` with the
//!   stage that failed; nothing returns an empty success.
//!
//! This module is deliberately free of `h-agent-tool` types: the
//! bridge is a trait, and the registry wiring is what adapts it.

pub mod agents;
pub mod background;
pub mod tool;

pub use agents::{install_agents, installed_agents, AgentRun, AgentSlot, AgentSpec, ScriptAgents};
pub use tool::{
    install, install_cancel, CancelSlot, RunScriptTool, Slot, CODE_AGENTS_REFUSED,
    CODE_NOT_ENABLED, CODE_SCRIPT_FAILED, DEFAULT_MEMORY_BYTES, DEFAULT_WALL, LOG_ROW_BYTES,
    MAX_RESULT_BYTES, SCRIPT_AGENTS_META, SCRIPT_CALLS_META, SCRIPT_RUN_META, SCRIPT_TOOL,
};

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rquickjs::{CaughtError, Context, Ctx as Ctxt, Function, Runtime, Value};

/// A probe the host supplies so a long script can be interrupted by the same
/// cancellation token that stops a model stream.
pub type CancelProbe = Arc<dyn Fn() -> bool + Send + Sync>;

/// How many `phase()` and `log()` events one script may emit in total. Progress
/// is observability, not a second transcript: a loop that logs on every item is
/// stopped at this bound instead of growing the result without limit.
pub const MAX_PROGRESS_EVENTS: usize = 128;
/// Longest phase name or log level kept.
pub const MAX_PROGRESS_NAME_CHARS: usize = 64;
/// Longest phase detail kept.
pub const MAX_PROGRESS_DETAIL_CHARS: usize = 256;
/// Longest log message kept.
pub const MAX_PROGRESS_MESSAGE_CHARS: usize = 512;

/// How a script settled. A failure is data on the outcome rather than only an
/// unstructured string, so callers can tell a deadline from a cancellation, a
/// limit, or a thrown exception.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    Completed,
    Cancelled,
    Timeout,
    Error,
    Limit,
}

impl StopReason {
    pub fn as_str(self) -> &'static str {
        match self {
            StopReason::Completed => "completed",
            StopReason::Cancelled => "cancelled",
            StopReason::Timeout => "timeout",
            StopReason::Error => "error",
            StopReason::Limit => "limit",
        }
    }
}

/// One `phase(name, detail)` call made by a script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhaseEvent {
    pub name: String,
    pub detail: Option<String>,
}

/// One `log(message, level)` call made by a script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEvent {
    pub level: String,
    pub message: String,
}

/// Progress a script chose to expose. Events are capped; `dropped` says how
/// many calls after the cap were ignored so the truncation is visible.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Progress {
    pub phases: Vec<PhaseEvent>,
    pub logs: Vec<LogEvent>,
    pub dropped: usize,
}

impl Progress {
    pub fn events(&self) -> usize {
        self.phases.len() + self.logs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.phases.is_empty() && self.logs.is_empty() && self.dropped == 0
    }
}

/// The complete outcome of one script run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptOutcome {
    pub stop_reason: StopReason,
    /// JSON/text answer when `stop_reason == Completed` and the script returned
    /// something other than `undefined`/`null`.
    pub value: Option<String>,
    /// Human-readable message for every non-completed stop.
    pub error: Option<String>,
    pub progress: Progress,
}

impl ScriptOutcome {
    pub fn is_ok(&self) -> bool {
        self.stop_reason == StopReason::Completed
    }

    /// The `Result` shape the historical API exposed.
    pub fn into_result(self) -> Result<String, String> {
        match self.stop_reason {
            StopReason::Completed => Ok(self.value.unwrap_or_default()),
            _ => Err(self
                .error
                .unwrap_or_else(|| format!("script: stopped ({})", self.stop_reason.as_str()))),
        }
    }
}

/// The only door a script has to the outside world.
///
/// Arguments and results are JSON text, not `Value`: the engine must not depend
/// on the tool crate's types, and a string is what a script sees anyway.
pub trait Bridge {
    /// Run one tool call. `Err` becomes a JavaScript exception the script can
    /// catch, which is how a script decides to continue after one failed read.
    fn call(&mut self, tool: &str, args: &str) -> Result<String, String>;

    /// What this script may still spend, for `remaining()`.
    ///
    /// The host owns the deadline: the engine enforces `Limits::wall`, but only
    /// the caller knows whether the enclosing tool call has less time than
    /// that. The default answers "nothing left and no calls", which makes a
    /// script that asks stop early instead of assuming it has room.
    fn budget(&self) -> Budget {
        Budget::default()
    }

    /// Start one child agent. `Err` becomes a JavaScript exception, exactly like
    /// a refused tool call, so a script cannot mistake "never started" for "ran
    /// and said nothing".
    ///
    /// The default refuses: a host that has not wired an agent runner has no
    /// agents, and an empty success here would be the script equivalent of a
    /// delegate that quietly did nothing.
    fn agent(&mut self, spec: &str) -> Result<String, String> {
        Err(format!(
            "agent(): this session has no agent runner wired, so the agent for {spec} never started"
        ))
    }

    /// Start several agents, as a JSON array of specs, and answer one JSON array
    /// of results in the same order.
    ///
    /// The default refuses rather than looping over [`Bridge::agent`]: a host
    /// that did not implement a batch did not decide whether overlap is safe,
    /// and a serial batch pretending to be one would just be slower with no way
    /// for the script to tell.
    fn agents(&mut self, specs: &str) -> Result<String, String> {
        Err(format!(
            "agents(): this host runs one agent at a time, so {} never started",
            clip_for_message(specs)
        ))
    }

    /// Observe a `phase(name, detail)` progress marker. The engine already
    /// records it on the outcome; a host that streams progress overrides this.
    fn phase(&mut self, _name: &str, _detail: Option<&str>) {}

    /// Observe a `log(message, level)` progress line. Same contract as
    /// [`Bridge::phase`].
    fn log(&mut self, _level: &str, _message: &str) {}

    /// Whether the host has asked the script to stop. Checked by the engine's
    /// interrupt handler as well, so a host that sets a probe here does not
    /// need a separate one in [`run_controlled`].
    fn cancelled(&self) -> bool {
        false
    }
}

/// What a script may still spend, as `remaining()` reports it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Budget {
    /// Milliseconds before the script is stopped.
    pub remaining_ms: u64,
    /// Tool calls this script has made so far.
    pub calls: usize,
}

/// What one script may consume before it is stopped.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Heap ceiling for the script runtime, in bytes.
    pub memory_bytes: usize,
    /// Wall-clock ceiling. QuickJS polls this between bytecode instructions, so
    /// a tight `while(true)` is interrupted instead of hanging the turn.
    pub wall: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            memory_bytes: 64 * 1024 * 1024,
            wall: Duration::from_secs(20),
        }
    }
}

/// Prefix the host closure puts on a failed call. A control character cannot
/// appear in a tool result by accident, so a legitimate output is never mistaken
/// for an error.
const HOST_ERROR: &str = "\u{1}host-error\u{1}";

/// How much of a spec an error message may quote, in characters. A refusal that
/// pastes a whole batch back is a refusal nobody reads.
const MESSAGE_CHARS: usize = 120;

fn clip_for_message(text: &str) -> String {
    if text.chars().count() <= MESSAGE_CHARS {
        return text.to_string();
    }
    let kept: String = text.chars().take(MESSAGE_CHARS - 1).collect();
    format!("{}…", kept.trim_end())
}

/// Installs `callTool`, `agent` and `remaining`. A host failure becomes a
/// JavaScript `Error`, so a script can catch it and decide what to do next.
const PRELUDE: &str = r#"
globalThis.callTool = (function (raw, marker) {
  return function (name, args) {
    const text = raw(name, args);
    if (text.startsWith(marker)) throw new Error(text.slice(marker.length));
    return text;
  };
})(globalThis.__callToolRaw, "\u0001host-error\u0001");
// An agent is not a tool call: it answers with a result rather than an
// envelope, because an agent that ran and did badly is a fact about the work,
// not a refused request. A host that cannot start one throws instead.
globalThis.agent = (function (raw, marker) {
  return function (spec) {
    const text = raw(JSON.stringify(spec === undefined ? {} : spec));
    if (text.startsWith(marker)) throw new Error(text.slice(marker.length));
    return JSON.parse(text);
  };
})(globalThis.__agentRaw, "\u0001host-error\u0001");
// A batch is one decision with several answers, so it is one host call: the
// host knows how many may overlap, and the script gets the results in order.
globalThis.agents = (function (raw, marker) {
  return function (specs) {
    if (!Array.isArray(specs)) throw new Error("agents(): expected an array of specs");
    const text = raw(JSON.stringify(specs));
    if (text.startsWith(marker)) throw new Error(text.slice(marker.length));
    return JSON.parse(text);
  };
})(globalThis.__agentsRaw, "\u0001host-error\u0001");
// The engine cannot answer this alone: only the caller knows how much of the
// enclosing tool call's budget is left.
globalThis.remaining = function () {
  return JSON.parse(globalThis.__budgetRaw());
};
// Progress is observability, not a return value: both return undefined so a
// script's last expression is still whatever it meant to return.
globalThis.phase = (function (raw) {
  return function (name, detail) {
    raw(String(name === undefined ? "" : name),
        detail === undefined || detail === null ? "" : String(detail));
  };
})(globalThis.__phaseRaw);
globalThis.log = (function (raw) {
  return function (message, level) {
    raw(level === undefined || level === null ? "info" : String(level),
        String(message === undefined ? "" : message));
  };
})(globalThis.__logRaw);
"#;

/// Run `script` with `callTool(name, argsJson)` bound, and return its last
/// expression as text. This wrapper keeps the historical `Result` signature;
/// callers that need the stop reason and progress use [`run_controlled`].
pub fn run(script: &str, bridge: Box<dyn Bridge>, limits: Limits) -> Result<String, String> {
    run_controlled(script, bridge, limits, None).into_result()
}

fn clip_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let kept: String = text.chars().take(limit.saturating_sub(1)).collect();
    format!("{}…", kept.trim_end())
}

fn normalize_log_level(level: &str) -> String {
    match level.trim().to_ascii_lowercase().as_str() {
        "debug" => "debug".to_string(),
        "warn" | "warning" => "warn".to_string(),
        "error" => "error".to_string(),
        _ => "info".to_string(),
    }
}

/// Run a script with optional cancellation. The outcome always settles as
/// data: completed with a value, or a named stop reason with an explanation.
/// The QuickJS runtime is torn down on every path so a failed or cancelled
/// script cannot leak heap objects into the process.
pub fn run_controlled(
    script: &str,
    bridge: Box<dyn Bridge>,
    limits: Limits,
    cancel: Option<CancelProbe>,
) -> ScriptOutcome {
    let runtime = match Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => {
            return ScriptOutcome {
                stop_reason: StopReason::Error,
                value: None,
                error: Some(format!("runtime: {error}")),
                progress: Progress::default(),
            }
        }
    };
    runtime.set_memory_limit(limits.memory_bytes);
    let deadline = Instant::now() + limits.wall;
    let interrupt = Arc::new(AtomicU8::new(0));
    // The prelude installs host functions and must finish before cancellation
    // or a deadline can interrupt it; otherwise a pre-cancelled call would be
    // misreported as a broken engine instead of a cancelled script.
    let armed = Arc::new(AtomicBool::new(false));
    let interrupt_flag = Arc::clone(&interrupt);
    let armed_flag = Arc::clone(&armed);
    let cancel_probe = cancel.clone();
    runtime.set_interrupt_handler(Some(Box::new(move || {
        if !armed_flag.load(Ordering::SeqCst) {
            return false;
        }
        if let Some(probe) = &cancel_probe {
            if probe() {
                interrupt_flag.store(2, Ordering::SeqCst);
                return true;
            }
        }
        if Instant::now() >= deadline {
            interrupt_flag.store(1, Ordering::SeqCst);
            return true;
        }
        false
    })));
    let context = match Context::full(&runtime) {
        Ok(context) => context,
        Err(error) => {
            return ScriptOutcome {
                stop_reason: StopReason::Error,
                value: None,
                error: Some(format!("context: {error}")),
                progress: Progress::default(),
            }
        }
    };
    let progress = Arc::new(Mutex::new(Progress::default()));
    let bridge: Rc<RefCell<Box<dyn Bridge>>> = Rc::new(RefCell::new(bridge));
    let ran: std::result::Result<String, (StopReason, String)> = context.with(|ctx| {
        let host = Rc::clone(&bridge);
        // The closure returns a string, never a `Ctx`. Capturing a context
        // handle inside a function installed in that same context leaves a
        // cycle QuickJS cannot collect, and it aborts on drop.
        let raw = Function::new(ctx.clone(), move |tool: String, args: String| -> String {
            match host.borrow_mut().call(&tool, &args) {
                Ok(text) => text,
                Err(message) => format!("{HOST_ERROR}{message}"),
            }
        })
        .map_err(|error| (StopReason::Error, format!("host function: {error}")))?;
        ctx.globals()
            .set("__callToolRaw", raw)
            .map_err(|error| (StopReason::Error, format!("globals: {error}")))?;
        let watch = Rc::clone(&bridge);
        let budget = Function::new(ctx.clone(), move || -> String {
            let spent = watch.borrow().budget();
            format!(
                "{{\"remainingMs\":{},\"calls\":{}}}",
                spent.remaining_ms, spent.calls
            )
        })
        .map_err(|error| (StopReason::Error, format!("host function: {error}")))?;
        ctx.globals()
            .set("__budgetRaw", budget)
            .map_err(|error| (StopReason::Error, format!("globals: {error}")))?;
        let agents = Rc::clone(&bridge);
        let spawn = Function::new(ctx.clone(), move |spec: String| -> String {
            match agents.borrow_mut().agent(&spec) {
                Ok(text) => text,
                Err(message) => format!("{HOST_ERROR}{message}"),
            }
        })
        .map_err(|error| (StopReason::Error, format!("host function: {error}")))?;
        ctx.globals()
            .set("__agentRaw", spawn)
            .map_err(|error| (StopReason::Error, format!("globals: {error}")))?;
        let batch = Rc::clone(&bridge);
        let many = Function::new(ctx.clone(), move |specs: String| -> String {
            match batch.borrow_mut().agents(&specs) {
                Ok(text) => text,
                Err(message) => format!("{HOST_ERROR}{message}"),
            }
        })
        .map_err(|error| (StopReason::Error, format!("host function: {error}")))?;
        ctx.globals()
            .set("__agentsRaw", many)
            .map_err(|error| (StopReason::Error, format!("globals: {error}")))?;
        let phase_bridge = Rc::clone(&bridge);
        let phase_log = Arc::clone(&progress);
        let phase_fn = Function::new(ctx.clone(), move |name: String, detail: String| {
            let name = clip_chars(name.trim(), MAX_PROGRESS_NAME_CHARS);
            let detail = clip_chars(detail.trim(), MAX_PROGRESS_DETAIL_CHARS);
            let detail = if detail.is_empty() {
                None
            } else {
                Some(detail)
            };
            {
                let mut guard = match phase_log.lock() {
                    Ok(guard) => guard,
                    Err(poisoned) => poisoned.into_inner(),
                };
                if guard.events() >= MAX_PROGRESS_EVENTS {
                    guard.dropped += 1;
                } else {
                    guard.phases.push(PhaseEvent {
                        name: name.clone(),
                        detail: detail.clone(),
                    });
                }
            }
            phase_bridge.borrow_mut().phase(&name, detail.as_deref());
        })
        .map_err(|error| (StopReason::Error, format!("host function: {error}")))?;
        ctx.globals()
            .set("__phaseRaw", phase_fn)
            .map_err(|error| (StopReason::Error, format!("globals: {error}")))?;
        let log_bridge = Rc::clone(&bridge);
        let log_store = Arc::clone(&progress);
        let log_fn = Function::new(ctx.clone(), move |level: String, message: String| {
            let level = normalize_log_level(&level);
            let message = clip_chars(message.trim(), MAX_PROGRESS_MESSAGE_CHARS);
            {
                let mut guard = match log_store.lock() {
                    Ok(guard) => guard,
                    Err(poisoned) => poisoned.into_inner(),
                };
                if guard.events() >= MAX_PROGRESS_EVENTS {
                    guard.dropped += 1;
                } else {
                    guard.logs.push(LogEvent {
                        level: level.clone(),
                        message: message.clone(),
                    });
                }
            }
            log_bridge.borrow_mut().log(&level, &message);
        })
        .map_err(|error| (StopReason::Error, format!("host function: {error}")))?;
        ctx.globals()
            .set("__logRaw", log_fn)
            .map_err(|error| (StopReason::Error, format!("globals: {error}")))?;
        // The throw lives in JavaScript so a script can catch one failed read
        // and keep going.
        ctx.eval::<(), _>(PRELUDE)
            .map_err(|error| (StopReason::Error, format!("prelude: {error}")))?;
        // Check once before arming so an already-cancelled call (or one whose
        // wall clock was spent before the first instruction) settles as that
        // reason without needing a bytecode interrupt.
        if let Some(probe) = &cancel {
            if probe() {
                return Err((
                    StopReason::Cancelled,
                    "script: cancelled by the host before it finished".to_string(),
                ));
            }
        }
        if Instant::now() >= deadline {
            return Err((
                StopReason::Timeout,
                format!(
                    "script: timed out after {} ms and was stopped",
                    limits.wall.as_millis()
                ),
            ));
        }
        armed.store(true, Ordering::SeqCst);
        let value = match ctx.eval::<Value, _>(script) {
            Ok(value) => value,
            Err(error) => {
                let message = describe(&ctx, error);
                return Err(classify_failure(&interrupt, &message, limits.wall));
            }
        };
        answer(&ctx, value).map_err(|message| (StopReason::Error, message))
    });
    // QuickJS asserts on drop when its heap still holds objects, and a failed
    // script leaves an exception behind. Emptying the heap here keeps a bad
    // script from aborting the process that ran it.
    drop(context);
    runtime.run_gc();
    drop(runtime);
    let progress = match progress.lock() {
        Ok(guard) => guard.clone(),
        Err(poisoned) => poisoned.into_inner().clone(),
    };
    match ran {
        Ok(value) => ScriptOutcome {
            stop_reason: StopReason::Completed,
            value: Some(value),
            error: None,
            progress,
        },
        Err((stop_reason, error)) => ScriptOutcome {
            stop_reason,
            value: None,
            error: Some(error),
            progress,
        },
    }
}

fn classify_failure(interrupt: &AtomicU8, message: &str, wall: Duration) -> (StopReason, String) {
    let lower = message.to_ascii_lowercase();
    match interrupt.load(Ordering::SeqCst) {
        2 => (
            StopReason::Cancelled,
            "script: cancelled by the host before it finished".to_string(),
        ),
        1 => (
            StopReason::Timeout,
            format!(
                "script: timed out after {} ms and was stopped",
                wall.as_millis()
            ),
        ),
        _ => {
            if lower.contains("out of memory") || lower.contains("memory limit") {
                (
                    StopReason::Limit,
                    format!("script: memory limit reached: {message}"),
                )
            } else {
                (StopReason::Error, format!("script: {message}"))
            }
        }
    }
}

/// The text one script hands back.
///
/// The last expression is the answer, and it is not always a string: a script
/// that ends with `agent({prompt: …})` or `tools.read_file({path: …})` ends with
/// an object, because that is the shape those calls answer with. Refusing to
/// convert one would make the natural ending a mistake and teach the model to
/// wrap every script in `JSON.stringify(…)` for no reason, so an object is
/// rendered as JSON — the same text the model would have written by hand.
/// `undefined` and `null` answer with nothing: a script that ends in a statement
/// has said what it had to say through the calls it made.
fn answer<'js>(ctx: &Ctxt<'js>, value: Value<'js>) -> Result<String, String> {
    if value.is_string() {
        return value
            .get::<std::string::String>()
            .map_err(|error| format!("script: {error}"));
    }
    if value.is_undefined() || value.is_null() {
        return Ok(std::string::String::new());
    }
    match ctx.json_stringify(value) {
        Ok(Some(text)) => text.to_string().map_err(|error| format!("script: {error}")),
        // A function or a symbol has no JSON form, and there is nothing useful
        // to say about one; an empty answer is honest about that.
        Ok(None) => Ok(std::string::String::new()),
        Err(error) => Err(format!("script: {error}")),
    }
}

/// The message a failed script actually threw.
///
/// `rquickjs` renders any JavaScript exception as "exception generated by
/// QuickJS", which tells the model nothing it can act on: the script is its own
/// code, so the text of the throw is the only part worth reporting. An
/// interrupt or an out-of-memory is an engine error, not a thrown one, and
/// keeps its own description.
fn describe(ctx: &Ctxt, error: rquickjs::Error) -> String {
    match CaughtError::from_error(ctx, error) {
        CaughtError::Exception(exception) => exception
            .message()
            .filter(|message| !message.trim().is_empty())
            .unwrap_or_else(|| "the script threw an error with no message".to_string()),
        CaughtError::Value(value) => value
            .as_string()
            .and_then(|text| text.to_string().ok())
            .unwrap_or_else(|| "the script threw a value with no message".to_string()),
        CaughtError::Error(error) => error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Echo {
        calls: Calls,
    }

    impl Bridge for Echo {
        fn call(&mut self, tool: &str, args: &str) -> Result<String, String> {
            self.calls
                .lock()
                .unwrap()
                .push((tool.to_owned(), args.to_owned()));
            if tool == "fail" {
                return Err("no such file".to_owned());
            }
            Ok(format!("{tool}:{args}"))
        }
    }

    type Calls = std::sync::Arc<std::sync::Mutex<Vec<(String, String)>>>;

    fn echo() -> (Echo, Calls) {
        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        (
            Echo {
                calls: std::sync::Arc::clone(&calls),
            },
            calls,
        )
    }
    fn limits() -> Limits {
        Limits {
            memory_bytes: 8 * 1024 * 1024,
            wall: Duration::from_secs(5),
        }
    }

    #[test]
    fn a_script_without_calls_still_evaluates() {
        let (bridge, calls) = echo();
        let _ = &calls;
        let out = run("'ok'", Box::new(bridge), limits()).unwrap();
        assert_eq!(out, "ok");
        assert!(calls.lock().unwrap().is_empty());
    }

    #[test]
    fn every_call_reaches_the_bridge_in_order() {
        let (bridge, calls) = echo();
        let _ = &calls;
        let out = run(
            "const a = callTool('read', '{\"path\":\"a\"}'); \
             const b = callTool('read', '{\"path\":\"b\"}'); \
             a + '|' + b",
            Box::new(bridge),
            limits(),
        )
        .unwrap();
        assert_eq!(out, "read:{\"path\":\"a\"}|read:{\"path\":\"b\"}");
        assert_eq!(calls.lock().unwrap().len(), 2);
        assert_eq!(calls.lock().unwrap()[1].1, "{\"path\":\"b\"}");
    }

    #[test]
    fn a_failed_call_is_catchable_and_does_not_kill_the_script() {
        let (bridge, calls) = echo();
        let _ = &calls;
        let out = run(
            "let note = 'fine'; try { callTool('fail', '{}') } catch (e) { note = String(e) } note",
            Box::new(bridge),
            limits(),
        )
        .unwrap();
        assert!(out.contains("no such file"), "{out}");
    }

    #[test]
    fn an_endless_loop_is_interrupted() {
        let (bridge, calls) = echo();
        let _ = &calls;
        let error = run("while (true) {}", Box::new(bridge), limits()).unwrap_err();
        assert!(error.starts_with("script:"), "{error}");
    }

    #[test]
    fn a_thrown_exception_reports_the_script_stage() {
        let (bridge, calls) = echo();
        let _ = &calls;
        let error = run("throw new Error('boom')", Box::new(bridge), limits()).unwrap_err();
        assert!(error.starts_with("script:"), "{error}");
    }

    /// The last expression is the answer, whatever shape the call it ends on
    /// returns. A script that ends on a tool's envelope is the natural ending,
    /// and refusing it would only teach the model to stringify by hand.
    #[test]
    fn an_answer_that_is_an_object_comes_back_as_json() {
        let (bridge, calls) = echo();
        let _ = &calls;
        let out = run(
            "JSON.parse('{\"ok\":true,\"text\":\"hi\"}')",
            Box::new(bridge),
            limits(),
        )
        .unwrap();
        assert_eq!(out, "{\"ok\":true,\"text\":\"hi\"}");
    }

    /// A script that ends on a statement has said what it had to say through the
    /// calls it made; an empty answer is the whole truth about that.
    #[test]
    fn a_script_that_ends_on_a_statement_answers_nothing() {
        let (bridge, calls) = echo();
        let _ = &calls;
        let out = run(
            "const x = callTool('read', '{\"path\":\"a\"}');",
            Box::new(bridge),
            limits(),
        )
        .unwrap();
        assert_eq!(out, "");
    }

    #[test]
    fn a_cancelled_script_settles_with_cancelled_and_keeps_progress() {
        use std::sync::atomic::AtomicUsize;
        let (bridge, calls) = echo();
        let _ = &calls;
        // The first check happens before the script starts (it must not be
        // cancelled yet); once it is running, later checks flip the answer.
        let checks = Arc::new(AtomicUsize::new(0));
        let probe_checks = Arc::clone(&checks);
        let outcome = run_controlled(
            "phase('load', 'reading'); log('started', 'debug'); while (true) {}",
            Box::new(bridge),
            limits(),
            Some(Arc::new(move || {
                probe_checks.fetch_add(1, Ordering::SeqCst) > 3
            })),
        );
        assert_eq!(outcome.stop_reason, StopReason::Cancelled);
        assert!(outcome.error.unwrap().starts_with("script:"));
        assert_eq!(outcome.progress.phases.len(), 1);
        assert_eq!(outcome.progress.phases[0].name, "load");
        assert_eq!(
            outcome.progress.phases[0].detail.as_deref(),
            Some("reading")
        );
        assert_eq!(outcome.progress.logs.len(), 1);
        assert_eq!(outcome.progress.logs[0].level, "debug");
    }

    #[test]
    fn phase_and_log_are_bounded_and_do_not_change_the_answer() {
        let (bridge, calls) = echo();
        let _ = &calls;
        let script = "for (let i = 0; i < 200; i++) { phase('p' + i, 'x'.repeat(600)); log('y'.repeat(900), i % 2 ? 'warn' : 'nonsense'); } \
                      phase('final'); 'done'";
        let outcome = run_controlled(script, Box::new(bridge), limits(), None);
        assert_eq!(outcome.stop_reason, StopReason::Completed);
        assert_eq!(outcome.value.as_deref(), Some("done"));
        assert_eq!(outcome.progress.events(), MAX_PROGRESS_EVENTS);
        assert!(outcome.progress.dropped > 0);
        assert!(outcome.progress.phases[0]
            .detail
            .as_ref()
            .is_some_and(|d| d.chars().count() <= MAX_PROGRESS_DETAIL_CHARS));
        assert!(outcome.progress.logs[0].message.chars().count() <= MAX_PROGRESS_MESSAGE_CHARS);
        assert_eq!(outcome.progress.logs[1].level, "warn");
        assert_eq!(outcome.progress.logs[0].level, "info");
    }

    #[test]
    fn a_timeout_is_not_reported_as_a_generic_error() {
        let (bridge, calls) = echo();
        let _ = &calls;
        let outcome = run_controlled(
            "while (true) {}",
            Box::new(bridge),
            Limits {
                memory_bytes: 16 * 1024 * 1024,
                wall: Duration::from_millis(120),
            },
            None,
        );
        assert_eq!(outcome.stop_reason, StopReason::Timeout);
        assert!(outcome.error.unwrap().contains("timed out"));
    }
}
