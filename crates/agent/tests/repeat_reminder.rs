//! The repetition reminder: derived from the log, never recorded in it.
//!
//! Three identical calls in one turn, each its own step so the loop keeps
//! asking. The third tool result the model sees carries an advisory; the log
//! still records exactly what the tool produced.

mod common;

use std::sync::Arc;

use haijiawe_agent::{Agent, Options, ToolResult, ToolRunner};
use haijiawe_core::EventType;
use haijiawe_llm::{Delta, Role, ToolCall, ToolCallDelta, ToolSpec};
use serde_json::json;

use common::{open_store, read_all, temp_log, Response, ScriptedProvider};

const MODEL: &str = "fake-model";
const SESSION: &str = "s_test";
const WORKSPACE: &str = "/work/h";
const ARGS: &str = r#"{"path":"a.rs"}"#;

/// Answers every call with its id and nothing else.
struct Echo {
    name: String,
}

impl ToolRunner for Echo {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: self.name.clone(),
            description: "read something".into(),
            schema: json!({"type": "object"}),
        }]
    }

    fn run(&self, call: ToolCall) -> haijiawe_core::Result<ToolResult> {
        Ok(ToolResult {
            output: format!("{}:{}", call.name, call.id),
            ..Default::default()
        })
    }
}

/// One step asking for a single call, then a final text step.
fn one_call_step(id: &str, name: &str, args: &str) -> Response {
    Response::Deltas(vec![
        Delta {
            tool_call: Some(ToolCallDelta {
                index: 0,
                id: id.to_string(),
                name: name.to_string(),
                args_fragment: args.to_string(),
            }),
            ..Default::default()
        },
        Delta {
            stop_reason: Some("tool_calls".into()),
            ..Default::default()
        },
    ])
}

fn final_text() -> Response {
    Response::Deltas(vec![
        Delta {
            text: "done".into(),
            ..Default::default()
        },
        Delta {
            stop_reason: Some("stop".into()),
            ..Default::default()
        },
    ])
}

fn run_three(name: &str, args: &str) -> (Vec<haijiawe_core::Event>, Vec<haijiawe_llm::Request>) {
    let path = temp_log(name);
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![
        one_call_step("c0", "read", args),
        one_call_step("c1", "read", args),
        one_call_step("c2", "read", args),
        final_text(),
    ]));
    let runner = Arc::new(Echo {
        name: "read".into(),
    });
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.tools = Some(runner);
    let agent = Agent::new(opt).expect("new agent");
    let (_result, error) = agent.run("go");
    assert!(error.is_none(), "turn failed: {:?}", error);
    let events = read_all(&open_store(&path));
    (events, provider.requests())
}

fn tool_messages(req: &haijiawe_llm::Request) -> Vec<String> {
    req.messages
        .iter()
        .filter(|m| m.role == Role::Tool)
        .map(|m| m.content.clone())
        .collect()
}

/// The third identical call in a turn earns a reminder, and only the third.
#[test]
fn the_third_identical_call_carries_a_reminder_for_the_model() {
    let (_events, requests) = run_three("repeat-reminder", ARGS);
    let last = requests.last().expect("at least one request");
    let tool_msgs = tool_messages(last);
    assert_eq!(tool_msgs.len(), 3);
    assert!(!tool_msgs[0].contains("[reminder]"));
    assert!(!tool_msgs[1].contains("[reminder]"));
    assert!(
        tool_msgs[2].contains("[reminder] this is identical call #3"),
        "third tool message was {:?}",
        tool_msgs[2]
    );
}

/// The log records what the tool produced; the reminder is not written there.
#[test]
fn the_log_still_records_the_tool_output_alone() {
    let (events, _requests) = run_three("repeat-log", ARGS);
    let outputs: Vec<String> = events
        .iter()
        .filter(|e| e.typ == EventType::TOOL_RESULT.0)
        .map(|e| {
            e.payload
                .as_ref()
                .and_then(|p| p.get("output"))
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string()
        })
        .collect();
    assert_eq!(outputs, vec!["read:c0", "read:c1", "read:c2"]);
}

/// Different arguments are different calls, so nothing fires.
#[test]
fn different_arguments_never_earn_a_reminder() {
    let path = temp_log("repeat-different");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![
        one_call_step("c0", "read", r#"{"path":"a.rs"}"#),
        one_call_step("c1", "read", r#"{"path":"b.rs"}"#),
        one_call_step("c2", "read", r#"{"path":"c.rs"}"#),
        final_text(),
    ]));
    let runner = Arc::new(Echo {
        name: "read".into(),
    });
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.tools = Some(runner);
    let agent = Agent::new(opt).expect("new agent");
    let (_result, error) = agent.run("go");
    assert!(error.is_none(), "turn failed: {:?}", error);
    let last = provider
        .requests()
        .into_iter()
        .last()
        .expect("at least one request");
    for msg in tool_messages(&last) {
        assert!(
            !msg.contains("[reminder]"),
            "unexpected reminder in {msg:?}"
        );
    }
}

/// A restart rebuilds the same reminders: they are derived from the log, not
/// carried in memory. This is invariant I1 checked from the outside.
#[test]
fn a_rebuilt_history_still_carries_the_reminder() {
    let path = temp_log("repeat-restart");
    let first = Arc::new(ScriptedProvider::new(vec![
        one_call_step("c0", "read", ARGS),
        one_call_step("c1", "read", ARGS),
        one_call_step("c2", "read", ARGS),
        final_text(),
    ]));
    let runner = Arc::new(Echo {
        name: "read".into(),
    });
    let mut opt = Options::new(
        first.clone(),
        Arc::new(open_store(&path)),
        MODEL,
        SESSION,
        WORKSPACE,
    );
    opt.tools = Some(runner.clone());
    let agent = Agent::new(opt).expect("first agent");
    let (_result, error) = agent.run("go");
    assert!(error.is_none(), "first turn failed: {:?}", error);

    // A brand-new agent on the same file: nothing survives except the log.
    let second = Arc::new(ScriptedProvider::new(vec![final_text()]));
    let mut opt = Options::new(
        second.clone(),
        Arc::new(open_store(&path)),
        MODEL,
        SESSION,
        WORKSPACE,
    );
    opt.tools = Some(runner);
    let agent = Agent::new(opt).expect("second agent");
    let (_result, error) = agent.run("again");
    assert!(error.is_none(), "second turn failed: {:?}", error);

    let last = second
        .requests()
        .into_iter()
        .last()
        .expect("at least one request");
    let tool_msgs = tool_messages(&last);
    assert_eq!(tool_msgs.len(), 3);
    assert!(
        tool_msgs[2].contains("[reminder] this is identical call #3"),
        "rebuilt history lost the reminder: {:?}",
        tool_msgs[2]
    );
}
