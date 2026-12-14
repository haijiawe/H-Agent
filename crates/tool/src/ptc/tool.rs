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

use agent_evolution_llm::ToolSpec;
use serde_json::{json, Map, Value};

use crate::contract::{Call, Result, Tool, ERR_BAD_ARGS};
use crate::executor::Executor;
use crate::ptc::{self, Bridge, Budget};

/// The name the model calls.
pub const SCRIPT_TOOL: &str = "run_script";

/// The script engine was never wired into this session.
pub const CODE_NOT_ENABLED: &str = "script_not_enabled";
/// The script itself failed: a syntax error, a thrown exception, a runaway loop.
pub const CODE_SCRIPT_FAILED: &str = "script_failed";

/// The member of a tool result's `meta` that carries the inner calls. The loop
/// reads it and writes one `tool/call` + `tool/result` pair per row; the name is
/// spelled here because the tool crate cannot depend on the agent crate.
pub const SCRIPT_CALLS_META: &str = "scriptCalls";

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
pub type Slot = Arc<Mutex<Option<Arc<Executor>>>>;

/// Give the script tool the executor its inner calls run on.
///
/// Every build installs its own executor: the executor carries this turn's
/// workspace, so keeping the first one would run a later turn's scripts in an
/// earlier turn's directory.
pub fn install(slot: &Slot, executor: Arc<Executor>) {
    match slot.lock() {
        Ok(mut guard) => *guard = Some(executor),
        Err(poisoned) => *poisoned.into_inner() = Some(executor),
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
    limits: ptc::Limits,
}

impl RunScriptTool {
    pub fn new(memory_bytes: usize, wall: Duration) -> Self {
        Self {
            slot: Arc::new(Mutex::new(None)),
            limits: ptc::Limits { memory_bytes, wall },
        }
    }

    /// The slot the wiring fills after the executor exists.
    pub fn slot(&self) -> Slot {
        Arc::clone(&self.slot)
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    script: String,
    #[serde(default, rename = "throwOnError")]
    throw_on_error: bool,
}

impl Tool for RunScriptTool {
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
                "remaining() reports {remainingMs, calls}. The value of the last expression is ",
                "the tool result; past 64 KiB it is cut. A script may not call run_script."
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
                    }
                },
                "required": ["script"],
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
                        "{SCRIPT_TOOL}: invalid arguments: {err}; expected {{\"script\": \"<javascript>\", \"throwOnError\": false}}"
                    ),
                )
            }
        };
        if args.script.trim().is_empty() {
            return Result::error(
                ERR_BAD_ARGS,
                format!(
                    "{SCRIPT_TOOL}: script is empty; put the statements you meant to run in it, or call the tools one at a time"
                ),
            );
        }
        let Some(executor) = installed(&self.slot) else {
            return Result::error(
                CODE_NOT_ENABLED,
                format!(
                    "{SCRIPT_TOOL} is not enabled in this session: no executor was wired into it, so nothing ran. Call the tools one at a time, or turn on `ptc.enabled` in the config."
                ),
            );
        };

        // The parent call's budget is the ceiling; the engine's own wall clock
        // is the other one. Whichever ends first stops the script, and
        // `remaining()` answers with what is left of that.
        let wall = match call.remaining() {
            Some(left) => self.limits.wall.min(left),
            None => self.limits.wall,
        };
        let started = Instant::now();
        let deadline = started + wall;
        let specs = executor.specs();
        let rows: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        // Bytes the script pulled out of tools, counted as they arrive. A cost
        // reader that wants "what did this script read" would otherwise have to
        // sum rows it truncated, and a row is capped at `LOG_ROW_BYTES`.
        let read_bytes = Arc::new(AtomicUsize::new(0));
        let script = format!("{}\n{}", tools_prelude(&specs), args.script);
        let bridge = Script {
            executor: Arc::clone(&executor),
            specs,
            parent: call.id.clone(),
            workspace: call.workspace.clone(),
            rows: Arc::clone(&rows),
            read_bytes: Arc::clone(&read_bytes),
            calls: 0,
            throw_on_error: args.throw_on_error,
            deadline,
        };
        let outcome = ptc::run(
            &script,
            Box::new(bridge),
            ptc::Limits {
                memory_bytes: self.limits.memory_bytes,
                wall,
            },
        );
        let recorded = match rows.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        let mut result = match outcome {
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
            Err(message) => Result::error(CODE_SCRIPT_FAILED, format!("{SCRIPT_TOOL}: {message}")),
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
        result
    }

    /// The script engine polls this deadline between bytecode instructions, so
    /// one script cannot outlive the turn's patience. `Some` also gives every
    /// inner call a deadline to inherit.
    fn timeout(&self) -> Option<Duration> {
        Some(self.limits.wall)
    }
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
    for spec in specs {
        if spec.name == SCRIPT_TOOL {
            continue;
        }
        let quoted = json!(spec.name).to_string();
        out.push_str(&format!(
            "  t[{quoted}] = function (args) {{ return JSON.parse(callTool({quoted}, JSON.stringify(args === undefined ? {{}} : args))); }};\n"
        ));
    }
    out.push_str("  return t;\n})();\n");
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
    fn a_script_calls_a_real_tool_and_returns_its_result() {
        let dir = scratch("read");
        let file = dir.join("a.txt");
        fs::write(&file, "hello from a script\n").expect("write fixture");
        let workspace = dir.to_string_lossy().into_owned();
        let (executor, _slot) = executor_with(vec![Arc::new(FsRead) as Arc<dyn Tool>], &workspace);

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
}
