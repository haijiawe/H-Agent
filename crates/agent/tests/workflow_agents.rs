//! The agents a script started are on the log, one row each, plus one closing row.
//!
//! A tool cannot write the log, so it hands the rows back in `meta.scriptAgents`
//! and `meta.scriptRun`; the loop appends one `workflow/agent` per agent and one
//! `workflow/run` for the script that started them. What these tests pin: there is
//! one row per agent rather than one per script, each names its parent, the run
//! row counts them, and a script that started none writes neither — "no row"
//! means no orchestration instead of "zero agents".

mod common;

use std::sync::Arc;

use agent_evolution_agent::{Agent, Options, ToolResult, ToolRunner};
use agent_evolution_core::EventType;
use agent_evolution_llm::{Delta, ToolCall, ToolCallDelta, ToolSpec};
use serde_json::json;

use common::{open_store, read_all, temp_log, Response, ScriptedProvider};

const MODEL: &str = "fake-model";
const SESSION: &str = "s_workflow_agents";
const WORKSPACE: &str = "/work/agent-evolution";

/// Advertises `run_script` and answers with the rows the real script tool hands
/// back after it started two agents: one that worked, one that failed.
struct TwoAgents;

impl ToolRunner for TwoAgents {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "run_script".into(),
            description: "Run one script".into(),
            schema: json!({
                "type": "object",
                "properties": {"script": {"type": "string"}},
                "required": ["script"]
            }),
        }]
    }

    fn run(&self, _call: ToolCall) -> agent_evolution_core::Result<ToolResult> {
        Ok(ToolResult {
            output: "left|right".into(),
            meta: Some(json!({
                "scriptAgents": [
                    {"index": 0, "name": "left", "ok": true, "bytes": 5, "ms": 12},
                    {"index": 1, "name": "right", "ok": false, "bytes": 0, "ms": 30,
                     "note": "the provider hung up"}
                ],
                "scriptRun": {"agents": 2, "failed": 1, "ok": false, "ms": 30}
            })),
            ..Default::default()
        })
    }
}

/// A script that started nothing: no agent rows and no run row.
struct NoAgents;

impl ToolRunner for NoAgents {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "run_script".into(),
            description: "Run one script".into(),
            schema: json!({
                "type": "object",
                "properties": {"script": {"type": "string"}},
                "required": ["script"]
            }),
        }]
    }

    fn run(&self, _call: ToolCall) -> agent_evolution_core::Result<ToolResult> {
        Ok(ToolResult {
            output: "one".into(),
            meta: Some(json!({"scriptCalls": []})),
            ..Default::default()
        })
    }
}

fn one_script_call() -> Vec<Response> {
    vec![
        Response::Deltas(vec![
            Delta {
                tool_call: Some(ToolCallDelta {
                    index: 0,
                    id: "c1".into(),
                    name: "run_script".into(),
                    args_fragment: r#"{"script":"agent({prompt:'go'})"}"#.into(),
                }),
                ..Default::default()
            },
            Delta {
                stop_reason: Some("tool_calls".into()),
                ..Default::default()
            },
        ]),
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

fn run_turn(name: &str, tools: Arc<dyn ToolRunner>) -> Vec<agent_evolution_core::Event> {
    let path = temp_log(name);
    let store = open_store(&path);
    let provider: Arc<ScriptedProvider> = Arc::new(ScriptedProvider::new(one_script_call()));
    let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.tools = Some(tools);
    let agent = Agent::new(opt).expect("new agent");
    let (_result, error) = agent.run("go");
    assert!(error.is_none(), "turn failed: {error:?}");
    read_all(&open_store(&path))
}

fn payload(event: &agent_evolution_core::Event) -> serde_json::Value {
    event.payload.clone().unwrap_or_default()
}

#[test]
fn every_agent_a_script_started_gets_its_own_row_naming_the_script() {
    let events = run_turn("workflow_agents", Arc::new(TwoAgents));
    let rows: Vec<&agent_evolution_core::Event> = events
        .iter()
        .filter(|event| event.typ == EventType::WORKFLOW_AGENT.0)
        .collect();
    assert_eq!(rows.len(), 2, "one row per agent, not one per script");

    let first = payload(rows[0]);
    assert_eq!(first.get("parent"), Some(&json!("c1")), "{first}");
    assert_eq!(first.get("index"), Some(&json!(0)), "{first}");
    assert_eq!(first.get("name"), Some(&json!("left")), "{first}");
    assert_eq!(first.get("ok"), Some(&json!(true)), "{first}");
    assert_eq!(first.get("bytes"), Some(&json!(5)), "{first}");
    assert_eq!(first.get("ms"), Some(&json!(12)), "{first}");

    let second = payload(rows[1]);
    assert_eq!(second.get("parent"), Some(&json!("c1")), "{second}");
    assert_eq!(second.get("index"), Some(&json!(1)), "{second}");
    assert_eq!(second.get("name"), Some(&json!("right")), "{second}");
    assert_eq!(second.get("ok"), Some(&json!(false)), "{second}");
    assert_eq!(
        second.get("note"),
        Some(&json!("the provider hung up")),
        "{second}"
    );

    // The rows are written before the script's own result: the agents ran first,
    // and a reader that follows `parent` reaches the call that started them last.
    let order: Vec<&str> = events
        .iter()
        .filter(|event| {
            event.typ == EventType::WORKFLOW_AGENT.0
                || event.typ == EventType::WORKFLOW_RUN.0
                || event.typ == EventType::TOOL_RESULT.0
        })
        .map(|event| {
            if event.typ == EventType::WORKFLOW_AGENT.0 {
                "agent"
            } else if event.typ == EventType::WORKFLOW_RUN.0 {
                "run"
            } else {
                "result"
            }
        })
        .collect();
    assert_eq!(order, vec!["agent", "agent", "run", "result"], "{order:?}");
}

#[test]
fn the_run_row_counts_the_agents_and_says_whether_they_all_worked() {
    let events = run_turn("workflow_run_row", Arc::new(TwoAgents));
    let runs: Vec<&agent_evolution_core::Event> = events
        .iter()
        .filter(|event| event.typ == EventType::WORKFLOW_RUN.0)
        .collect();
    assert_eq!(runs.len(), 1, "one script, one closing row");
    let row = payload(runs[0]);
    assert_eq!(row.get("parent"), Some(&json!("c1")), "{row}");
    assert_eq!(row.get("agents"), Some(&json!(2)), "{row}");
    assert_eq!(row.get("failed"), Some(&json!(1)), "{row}");
    assert_eq!(row.get("ok"), Some(&json!(false)), "{row}");
    assert_eq!(row.get("ms"), Some(&json!(30)), "{row}");
}

#[test]
fn a_script_that_started_no_agent_writes_no_orchestration_row() {
    let events = run_turn("workflow_no_agents", Arc::new(NoAgents));
    let typed = events.iter().filter(|event| {
        event.typ == EventType::WORKFLOW_AGENT.0 || event.typ == EventType::WORKFLOW_RUN.0
    });
    assert_eq!(
        typed.count(),
        0,
        "no agent row and no run row: absence means no orchestration"
    );
}
