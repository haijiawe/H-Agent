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
//! This module is deliberately free of `agent-evolution-tool` types: the
//! bridge is a trait, and the registry wiring is what adapts it.

pub mod tool;

pub use tool::{
    install, RunScriptTool, Slot, CODE_NOT_ENABLED, CODE_SCRIPT_FAILED, DEFAULT_MEMORY_BYTES,
    DEFAULT_WALL, LOG_ROW_BYTES, MAX_RESULT_BYTES, SCRIPT_CALLS_META, SCRIPT_TOOL,
};

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use rquickjs::{CaughtError, Context, Ctx as Ctxt, Function, Runtime};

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

/// Installs `callTool` and `remaining`. A host failure becomes a JavaScript
/// `Error`, so a script can catch it and decide what to do next.
const PRELUDE: &str = r#"
globalThis.callTool = (function (raw, marker) {
  return function (name, args) {
    const text = raw(name, args);
    if (text.startsWith(marker)) throw new Error(text.slice(marker.length));
    return text;
  };
})(globalThis.__callToolRaw, "\u0001host-error\u0001");
// The engine cannot answer this alone: only the caller knows how much of the
// enclosing tool call's budget is left.
globalThis.remaining = function () {
  return JSON.parse(globalThis.__budgetRaw());
};
"#;

/// Run `script` with `callTool(name, argsJson)` bound, and return its last
/// expression as text.
pub fn run(script: &str, bridge: Box<dyn Bridge>, limits: Limits) -> Result<String, String> {
    let runtime = Runtime::new().map_err(|error| format!("runtime: {error}"))?;
    runtime.set_memory_limit(limits.memory_bytes);
    let deadline = Instant::now() + limits.wall;
    runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() >= deadline)));
    let context = Context::full(&runtime).map_err(|error| format!("context: {error}"))?;

    let bridge: Rc<RefCell<Box<dyn Bridge>>> = Rc::new(RefCell::new(bridge));
    let ran = context.with(|ctx| {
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
        .map_err(|error| format!("host function: {error}"))?;
        ctx.globals()
            .set("__callToolRaw", raw)
            .map_err(|error| format!("globals: {error}"))?;
        let watch = Rc::clone(&bridge);
        let budget = Function::new(ctx.clone(), move || -> String {
            let spent = watch.borrow().budget();
            format!(
                "{{\"remainingMs\":{},\"calls\":{}}}",
                spent.remaining_ms, spent.calls
            )
        })
        .map_err(|error| format!("host function: {error}"))?;
        ctx.globals()
            .set("__budgetRaw", budget)
            .map_err(|error| format!("globals: {error}"))?;
        // The throw lives in JavaScript so a script can catch one failed read
        // and keep going.
        ctx.eval::<(), _>(PRELUDE)
            .map_err(|error| format!("prelude: {error}"))?;
        ctx.eval::<String, _>(script)
            .map_err(|error| format!("script: {}", describe(&ctx, error)))
    });
    // QuickJS asserts on drop when its heap still holds objects, and a failed
    // script leaves an exception behind. Emptying the heap here keeps a bad
    // script from aborting the process that ran it.
    drop(context);
    runtime.run_gc();
    drop(runtime);
    ran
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
}
