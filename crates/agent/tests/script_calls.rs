//! A script's inner calls are on the log, each with its own pair.
//!
//! The tool runs them, but only the loop may write this log, so the tool hands
//! the rows back in `meta.scriptCalls` and the loop appends one `tool/call` +
//! `tool/result` pair per row. What these tests pin: the pairs exist, they carry
//! `parent`, and they are written before the script's own result — a reader that
//! follows `parent` reaches the script last, and a restart still knows the
//! script did two things rather than one.

mod common;

use std::sync::Arc;

use agent_evolution_agent::{Agent, Options, ToolResult, ToolRunner};
use agent_evolution_core::EventType;
use agent_evolution_llm::{Delta, ToolCall, ToolCallDelta, ToolSpec};
use serde_json::json;

use common::{open_store, read_all, temp_log, Response, ScriptedProvider};

const MODEL: &str = "fake-model";
const SESSION: &str = "s_script_calls";
const WORKSPACE: &str = "/work/agent-evolution";

/// Advertises `run_script` and answers with the two rows the real script tool
/// would hand back: one call that worked, one that did not.
struct ScriptRunner;

impl ToolRunner for ScriptRunner {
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
            output: "one|two".into(),
            meta: Some(json!({
                "scriptCalls": [
                    {
                        "callId": "c1.0",
                        "tool": "echo",
                        "parent": "c1",
                        "args": {"text": "one"},
                        "ok": true,
                        "code": "",
                        "output": "one",
                        "truncated": false
                    },
                    {
                        "callId": "c1.1",
                        "tool": "echo",
                        "parent": "c1",
                        "args": {"text": "two"},
                        "ok": false,
                        "code": "echo_failed",
                        "output": "two",
                        "truncated": false
                    }
                ]
            })),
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
                    args_fragment: r#"{"script":"tools.echo({text:'one'})"}"#.into(),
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

fn run_turn(name: &str) -> Vec<agent_evolution_core::Event> {
    let path = temp_log(name);
    let store = open_store(&path);
    let provider: Arc<ScriptedProvider> = Arc::new(ScriptedProvider::new(one_script_call()));
    let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.tools = Some(Arc::new(ScriptRunner));
    let agent = Agent::new(opt).expect("new agent");
    let (_result, error) = agent.run("go");
    assert!(error.is_none(), "turn failed: {error:?}");
    read_all(&open_store(&path))
}

#[test]
fn a_script_writes_one_pair_per_inner_call_that_names_its_parent() {
    let events = run_turn("script_pairs");
    let calls: Vec<&agent_evolution_core::Event> = events
        .iter()
        .filter(|event| event.typ == EventType::TOOL_CALL.0)
        .collect();
    let ids: Vec<String> = calls
        .iter()
        .map(|event| {
            event
                .payload
                .as_ref()
                .and_then(|payload| payload.get("callId"))
                .and_then(|id| id.as_str())
                .unwrap_or("?")
                .to_string()
        })
        .collect();
    assert_eq!(
        ids,
        vec!["c1".to_string(), "c1.0".to_string(), "c1.1".to_string()],
        "the script's call comes first, then the calls it made"
    );

    for child in ["c1.0", "c1.1"] {
        let call = calls
            .iter()
            .find(|event| {
                event
                    .payload
                    .as_ref()
                    .and_then(|payload| payload.get("callId"))
                    .and_then(|id| id.as_str())
                    == Some(child)
            })
            .expect("child call row");
        let payload = call.payload.as_ref().expect("payload");
        assert_eq!(payload.get("parent"), Some(&json!("c1")), "{payload}");
        assert_eq!(payload.get("tool"), Some(&json!("echo")), "{payload}");
    }

    // Every pair is complete and adjacent: the result for a child follows its
    // call, so a cold reader can pair them without an index.
    let pairs: Vec<(&str, &str)> = events
        .iter()
        .filter(|event| {
            event.typ == EventType::TOOL_CALL.0 || event.typ == EventType::TOOL_RESULT.0
        })
        .map(|event| {
            (
                if event.typ == EventType::TOOL_CALL.0 {
                    "call"
                } else {
                    "result"
                },
                event
                    .payload
                    .as_ref()
                    .and_then(|payload| payload.get("callId"))
                    .and_then(|id| id.as_str())
                    .unwrap_or("?"),
            )
        })
        .collect();
    assert_eq!(
        pairs,
        vec![
            ("call", "c1"),
            ("call", "c1.0"),
            ("result", "c1.0"),
            ("call", "c1.1"),
            ("result", "c1.1"),
            ("result", "c1"),
        ],
        "the children nest inside the script's own pair"
    );

    let failed = events
        .iter()
        .find(|event| {
            event.typ == EventType::TOOL_RESULT.0
                && event
                    .payload
                    .as_ref()
                    .and_then(|payload| payload.get("callId"))
                    .and_then(|id| id.as_str())
                    == Some("c1.1")
        })
        .expect("the failed child's result");
    let payload = failed.payload.as_ref().expect("payload");
    assert_eq!(payload.get("ok"), Some(&json!(false)), "{payload}");
    assert_eq!(
        payload.get("code"),
        Some(&json!("echo_failed")),
        "{payload}"
    );
    assert_eq!(payload.get("parent"), Some(&json!("c1")), "{payload}");
}

/// A row the loop cannot pair is a malformed payload, not a second event with a
/// made-up id: the script's own result is still written, and nothing else is.
#[test]
fn a_row_without_a_call_id_writes_no_pair() {
    struct Broken;

    impl ToolRunner for Broken {
        fn specs(&self) -> Vec<ToolSpec> {
            vec![ToolSpec {
                name: "run_script".into(),
                description: "Run one script".into(),
                schema: json!({"type": "object", "properties": {"script": {"type": "string"}}}),
            }]
        }

        fn run(&self, _call: ToolCall) -> agent_evolution_core::Result<ToolResult> {
            Ok(ToolResult {
                output: "ok".into(),
                meta: Some(json!({"scriptCalls": [{"tool": "echo", "output": "x"}]})),
                ..Default::default()
            })
        }
    }

    let path = temp_log("script_broken_row");
    let store = open_store(&path);
    let provider: Arc<ScriptedProvider> = Arc::new(ScriptedProvider::new(one_script_call()));
    let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.tools = Some(Arc::new(Broken));
    let agent = Agent::new(opt).expect("new agent");
    let (_result, error) = agent.run("go");
    assert!(error.is_none(), "turn failed: {error:?}");

    let events = read_all(&open_store(&path));
    let calls = events
        .iter()
        .filter(|event| event.typ == EventType::TOOL_CALL.0)
        .count();
    assert_eq!(calls, 1, "only the script's own call is advertised");
}
