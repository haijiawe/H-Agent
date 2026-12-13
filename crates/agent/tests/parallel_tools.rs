//! Concurrency of tool calls inside one step.
//!
//! The loop may overlap calls the runner declares parallel-safe, and must still
//! write their results in call order: the log's sequence is the contract, so a
//! reader must not be able to tell that two records came from two threads.

mod common;

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_evolution_agent::{Agent, Options};
use agent_evolution_core::EventType;
use agent_evolution_llm::{Delta, ToolCall, ToolCallDelta, ToolSpec};
use serde_json::json;

use common::{open_store, read_all, temp_log, Response, ScriptedProvider};

const MODEL: &str = "fake-model";
const SESSION: &str = "s_test";
const WORKSPACE: &str = "/work/agent-evolution";

/// A runner whose read-only tool records how many calls overlap.
struct ConcurrentRunner {
    /// Milliseconds each read sleeps, keyed by the call's `id`.
    delays: Mutex<HashMap<String, u64>>,
    active: AtomicUsize,
    max_active: AtomicUsize,
    /// (name, output) in the order `run` actually finished, not the order it
    /// started — that is what makes a completion-order bug visible.
    finished: Mutex<Vec<String>>,
}

impl ConcurrentRunner {
    fn new(delays: &[(&str, u64)]) -> Self {
        Self {
            delays: Mutex::new(
                delays
                    .iter()
                    .map(|(id, ms)| ((*id).to_string(), *ms))
                    .collect(),
            ),
            active: AtomicUsize::new(0),
            max_active: AtomicUsize::new(0),
            finished: Mutex::new(Vec::new()),
        }
    }

    fn max_active(&self) -> usize {
        self.max_active.load(Ordering::SeqCst)
    }

    fn finished(&self) -> Vec<String> {
        self.finished.lock().expect("finished lock").clone()
    }
}

impl agent_evolution_agent::ToolRunner for ConcurrentRunner {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![
            ToolSpec {
                name: "read".into(),
                description: "read something".into(),
                schema: json!({"type": "object"}),
            },
            ToolSpec {
                name: "write".into(),
                description: "write something".into(),
                schema: json!({"type": "object"}),
            },
        ]
    }

    fn parallel_safe(&self, name: &str) -> bool {
        name == "read"
    }

    fn run(
        &self,
        call: ToolCall,
    ) -> agent_evolution_core::Result<agent_evolution_agent::ToolResult> {
        let now = self.active.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_active.fetch_max(now, Ordering::SeqCst);
        let ms = self
            .delays
            .lock()
            .expect("delays lock")
            .get(&call.id)
            .copied()
            .unwrap_or(0);
        if ms > 0 {
            std::thread::sleep(Duration::from_millis(ms));
        }
        let output = format!("{}:{}", call.name, call.id);
        self.active.fetch_sub(1, Ordering::SeqCst);
        self.finished
            .lock()
            .expect("finished lock")
            .push(output.clone());
        Ok(agent_evolution_agent::ToolResult {
            output,
            ..Default::default()
        })
    }
}

/// One step asking for `calls` (name, id) in that order, then a final text step.
fn scripted(calls: &[(&str, &str)]) -> Vec<Response> {
    let mut deltas: Vec<Delta> = calls
        .iter()
        .enumerate()
        .map(|(index, (name, id))| Delta {
            tool_call: Some(ToolCallDelta {
                index,
                id: (*id).to_string(),
                name: (*name).to_string(),
                args_fragment: "{}".into(),
            }),
            ..Default::default()
        })
        .collect();
    deltas.push(Delta {
        stop_reason: Some("tool_calls".into()),
        ..Default::default()
    });
    vec![
        Response::Deltas(deltas),
        Response::Deltas(vec![
            Delta {
                text: "done".into(),
                ..Default::default()
            },
            Delta {
                stop_reason: Some("stop".into()),
                ..Default::default()
            },
        ]),
    ]
}

fn run_with(
    name: &str,
    calls: &[(&str, &str)],
    delays: &[(&str, u64)],
    max_parallel: Option<usize>,
) -> (Arc<ConcurrentRunner>, Vec<agent_evolution_core::Event>) {
    let path = temp_log(name);
    let store = open_store(&path);
    let provider: Arc<ScriptedProvider> = Arc::new(ScriptedProvider::new(scripted(calls)));
    let runner = Arc::new(ConcurrentRunner::new(delays));
    let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.tools = Some(runner.clone());
    if let Some(width) = max_parallel {
        opt.max_parallel = width;
    }
    let agent = Agent::new(opt).expect("new agent");
    let (_result, error) = agent.run("go");
    assert!(error.is_none(), "turn failed: {:?}", error);
    let events = read_all(&open_store(&path));
    (runner, events)
}

fn tool_result_call_ids(events: &[agent_evolution_core::Event]) -> Vec<String> {
    events
        .iter()
        .filter(|e| e.typ == EventType::TOOL_RESULT.0)
        .map(|e| {
            e.payload
                .as_ref()
                .and_then(|p| p.get("callId"))
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string()
        })
        .collect()
}
/// Three independent reads in one step overlap: the point of the change.
#[test]
fn independent_reads_run_at_the_same_time() {
    let (runner, events) = run_with(
        "parallel-overlap",
        &[("read", "c0"), ("read", "c1"), ("read", "c2")],
        &[("c0", 150), ("c1", 150), ("c2", 150)],
        None,
    );
    assert_eq!(
        runner.max_active(),
        3,
        "all three reads should have overlapped"
    );
    assert_eq!(tool_result_call_ids(&events), vec!["c0", "c1", "c2"]);
}

/// Results are written in call order even when the calls finish in another
/// order — here the first call is the slowest.
#[test]
fn results_are_recorded_in_call_order_not_completion_order() {
    let (runner, events) = run_with(
        "parallel-order",
        &[("read", "slow"), ("read", "fast"), ("read", "fastest")],
        &[("slow", 200), ("fast", 40), ("fastest", 1)],
        None,
    );
    assert_eq!(
        runner.finished(),
        vec!["read:fastest", "read:fast", "read:slow"],
        "the runner should have finished out of order; otherwise this proves nothing"
    );
    assert_eq!(
        tool_result_call_ids(&events),
        vec!["slow", "fast", "fastest"],
        "log order must follow the call list"
    );
}

/// A tool that is not declared safe is a barrier: nothing overlaps it.
#[test]
fn an_unsafe_call_is_never_overlapped() {
    let (runner, _events) = run_with(
        "parallel-barrier",
        &[
            ("read", "r0"),
            ("write", "w0"),
            ("read", "r1"),
            ("read", "r2"),
        ],
        &[("r0", 60), ("w0", 60), ("r1", 60), ("r2", 60)],
        None,
    );
    // r1/r2 may overlap each other, but never the write, and r0 is separated
    // from them by the write. So the peak is two, not four.
    assert_eq!(runner.max_active(), 2);
}

/// `max_parallel` bounds how many calls are in flight, and the batches do not
/// fan out beyond it.
#[test]
fn max_parallel_bounds_the_batch() {
    let (runner, _events) = run_with(
        "parallel-width",
        &[("read", "a"), ("read", "b"), ("read", "c"), ("read", "d")],
        &[("a", 80), ("b", 80), ("c", 80), ("d", 80)],
        Some(2),
    );
    assert_eq!(runner.max_active(), 2);
}

/// One is the old behaviour exactly: no overlap at all.
#[test]
fn a_width_of_one_is_the_old_serial_loop() {
    let (runner, events) = run_with(
        "parallel-serial",
        &[("read", "a"), ("read", "b"), ("read", "c")],
        &[("a", 20), ("b", 20), ("c", 20)],
        Some(1),
    );
    assert_eq!(runner.max_active(), 1);
    assert_eq!(tool_result_call_ids(&events), vec!["a", "b", "c"]);
}

/// A repeat-refused call inside a parallel run must still get its own result.
///
/// The refusal is decided before the group runs, but the calls after it are
/// still in the group. If the loop simply skips the refused slot and advances
/// past the whole group, that call ends the turn with no `tool/result` at all,
/// which is an orphan in the log and a hard error for the turn.
#[test]
fn a_refused_read_inside_a_parallel_group_still_gets_a_result() {
    let ids = [
        "c0", "c1", "c2", "c3", "c4", "c5", "c6", "c7", "c8", "c9", "c10", "c11",
    ];
    let calls: Vec<(&str, &str)> = ids.iter().map(|id| ("read", *id)).collect();
    let (_runner, events) = run_with("parallel-refused", &calls, &[], None);
    let ids = tool_result_call_ids(&events);
    assert_eq!(ids.len(), 12, "every call needs a result row");
    let last = events
        .iter()
        .rev()
        .find(|event| event.typ == EventType::TOOL_RESULT.0)
        .expect("last result");
    let payload = last.payload.as_ref().expect("payload");
    assert_eq!(payload["code"], "repeat_refused");
}
