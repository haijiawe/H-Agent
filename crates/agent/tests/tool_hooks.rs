//! The two tool lifecycle seams: a call can be vetoed before it starts, and a
//! result can be decorated before the loop records it and hands it to the model.
//!
//! The boundary these tests pin: a veto still leaves a `tool/result` (a call
//! without one is an orphan), the runner is never reached, and a decorator sees
//! the tool's real result rather than a placeholder.

mod common;

use std::sync::Arc;

use haijiawe_agent::{
    Agent, Hook, HookCall, HookOutcome, Options, ToolResult, CODE_BATCH_WITH_HOOKS,
    CODE_SCRIPT_WITH_HOOKS,
};
use haijiawe_core::{Event, EventType};
use haijiawe_llm::{Delta, ToolCallDelta};
use serde_json::json;

use common::{open_store, read_all, temp_log, EchoTool, Response, ScriptedProvider};

const MODEL: &str = "fake-model";
const SESSION: &str = "s_tool_hooks";
const WORKSPACE: &str = "/work/h";

fn one_echo_call() -> Vec<Response> {
    vec![
        Response::Deltas(vec![
            Delta {
                tool_call: Some(ToolCallDelta {
                    index: 0,
                    id: "c1".into(),
                    name: "echo".into(),
                    args_fragment: "{}".into(),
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

fn one_batch_call() -> Vec<Response> {
    vec![
        Response::Deltas(vec![
            Delta {
                tool_call: Some(ToolCallDelta {
                    index: 0,
                    id: "c_batch".into(),
                    name: "batch".into(),
                    args_fragment: r#"{"calls":[{"tool":"echo","args":{}}]}"#.into(),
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

fn one_script_call() -> Vec<Response> {
    vec![
        Response::Deltas(vec![
            Delta {
                tool_call: Some(ToolCallDelta {
                    index: 0,
                    id: "c_script".into(),
                    name: "run_script".into(),
                    args_fragment: r#"{"script":"tools.echo({})"}"#.into(),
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

fn run_with_hook(name: &str, hook: Hook) -> (Arc<EchoTool>, Vec<Event>) {
    let path = temp_log(name);
    let store = open_store(&path);
    let provider: Arc<ScriptedProvider> = Arc::new(ScriptedProvider::new(one_echo_call()));
    let runner = Arc::new(EchoTool::new());
    let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.tools = Some(runner.clone());
    opt.hooks.push(hook);
    let agent = Agent::new(opt).expect("new agent");
    let (_result, error) = agent.run("go");
    assert!(error.is_none(), "turn failed: {:?}", error);
    let events = read_all(&open_store(&path));
    (runner, events)
}

fn tool_result(events: &[Event]) -> &Event {
    events
        .iter()
        .find(|e| e.typ == EventType::TOOL_RESULT.0)
        .expect("one tool/result")
}

fn find_rewrite(events: &[Event]) -> Option<&Event> {
    events.iter().find(|e| e.typ == EventType::HOOK_REWRITE.0)
}

#[test]
fn a_pre_tool_veto_records_a_result_and_never_runs_the_tool() {
    let (runner, events) = run_with_hook(
        "tool-hook-deny",
        Hook::new("guard", |call| match call {
            HookCall::PreTool { call, .. } if call.name == "echo" => Ok(HookOutcome::DenyTool {
                code: String::new(),
                message: "echo is off for this turn".into(),
            }),
            _ => Ok(HookOutcome::Unchanged),
        }),
    );

    assert_eq!(runner.call_count(), 0, "a veto must not start the runner");
    let result = tool_result(&events);
    let payload = result.payload.as_ref().expect("payload");
    assert_eq!(payload.get("ok").and_then(|v| v.as_bool()), Some(false));
    assert_eq!(
        payload.get("code").and_then(|v| v.as_str()),
        Some(haijiawe_agent::CODE_HOOK_DENIED)
    );
    assert_eq!(
        payload.get("output").and_then(|v| v.as_str()),
        Some("echo is off for this turn")
    );
    assert_eq!(
        payload.pointer("/meta/hook").and_then(|v| v.as_str()),
        Some("guard")
    );
    assert!(find_rewrite(&events).is_none(), "a veto rewrites nothing");
}

#[test]
fn a_tool_removed_from_the_request_is_not_dispatchable() {
    let (runner, events) = run_with_hook(
        "tool-hook-admission",
        Hook::new("narrow", |call| match call {
            HookCall::Request { request, .. } => Ok(HookOutcome::Request {
                messages: request.messages.to_vec(),
                tools: Vec::new(),
            }),
            _ => Ok(HookOutcome::Unchanged),
        }),
    );

    assert_eq!(
        runner.call_count(),
        0,
        "an unadvertised tool must not reach the runner"
    );
    let payload = tool_result(&events).payload.as_ref().expect("payload");
    assert_eq!(payload.get("ok").and_then(|v| v.as_bool()), Some(false));
    assert_eq!(
        payload.get("code").and_then(|v| v.as_str()),
        Some("unknown_tool")
    );
    assert!(
        payload
            .get("output")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .contains("advertised only none"),
        "the refusal says what the step actually offered"
    );
}

#[test]
fn a_post_tool_hook_rewrites_the_recorded_result_and_names_itself() {
    let (runner, events) = run_with_hook(
        "tool-hook-decorate",
        Hook::new("redactor", |call| match call {
            HookCall::PostTool { call, result, .. } if call.name == "echo" => {
                Ok(HookOutcome::ToolResult(ToolResult {
                    output: format!("{} [redacted]", result.output),
                    ..(*result).clone()
                }))
            }
            _ => Ok(HookOutcome::Unchanged),
        }),
    );

    assert_eq!(runner.call_count(), 1, "the tool really ran once");
    let payload = tool_result(&events).payload.as_ref().expect("payload");
    assert_eq!(
        payload.get("output").and_then(|v| v.as_str()),
        Some("echoed [redacted]"),
        "the log keeps the decorated result, not the raw one"
    );
    assert_eq!(
        payload
            .pointer("/meta/hookRewrites/0")
            .and_then(|v| v.as_str()),
        Some("redactor")
    );

    let rewrite = find_rewrite(&events).expect("hook/rewrite row");
    let rewrite_payload = rewrite.payload.as_ref().expect("payload");
    assert_eq!(
        rewrite_payload.get("phase").and_then(|v| v.as_str()),
        Some("post-tool")
    );
    assert_eq!(
        rewrite_payload.get("hook").and_then(|v| v.as_str()),
        Some("redactor")
    );
    assert_eq!(
        rewrite_payload.get("changed").and_then(|v| v.as_u64()),
        Some(1)
    );
    assert_eq!(
        rewrite_payload.get("callId").and_then(|v| v.as_str()),
        Some("c1")
    );
}

#[test]
fn a_post_tool_hook_error_withholds_the_output_but_keeps_the_pair() {
    let (runner, events) = run_with_hook(
        "tool-hook-post-error",
        Hook::new("broken", |call| match call {
            HookCall::PostTool { .. } => Err(haijiawe_core::Error::new(
                haijiawe_core::ErrorKind::Invalid,
                "redactor crashed",
            )),
            _ => Ok(HookOutcome::Unchanged),
        }),
    );

    assert_eq!(runner.call_count(), 1, "the tool had already run");
    let payload = tool_result(&events).payload.as_ref().expect("payload");
    assert_eq!(payload.get("ok").and_then(|v| v.as_bool()), Some(false));
    assert_eq!(
        payload.get("code").and_then(|v| v.as_str()),
        Some(haijiawe_agent::CODE_HOOK_FAILED)
    );
    let output = payload.get("output").and_then(|v| v.as_str()).unwrap_or("");
    assert!(
        output.contains("post-tool hook failed") && output.contains("redactor crashed"),
        "{output}"
    );
    assert!(
        !output.contains("echoed"),
        "a crashed decorator must not leak the output it may have been about to redact: {output}"
    );
    assert_eq!(
        payload.pointer("/meta/hookError").and_then(|v| v.as_str()),
        Some("agent: hook \"broken\" failed: redactor crashed")
    );
    assert!(
        find_rewrite(&events).is_none(),
        "nothing was successfully rewritten"
    );
}

#[test]
fn a_pre_tool_hook_error_records_that_the_tool_did_not_run() {
    let (runner, events) = run_with_hook(
        "tool-hook-pre-error",
        Hook::new("broken", |call| match call {
            HookCall::PreTool { .. } => Err(haijiawe_core::Error::new(
                haijiawe_core::ErrorKind::Invalid,
                "guard crashed",
            )),
            _ => Ok(HookOutcome::Unchanged),
        }),
    );

    assert_eq!(runner.call_count(), 0);
    let payload = tool_result(&events).payload.as_ref().expect("payload");
    assert_eq!(
        payload.get("code").and_then(|v| v.as_str()),
        Some(haijiawe_agent::CODE_HOOK_FAILED)
    );
    let output = payload.get("output").and_then(|v| v.as_str()).unwrap_or("");
    assert!(output.contains("the tool did not run"), "{output}");
    assert!(!output.contains("echoed"), "{output}");
}

#[test]
fn an_empty_hook_set_leaves_the_tool_path_byte_for_byte_inert() {
    let path = temp_log("tool-hook-inert");
    let store = open_store(&path);
    let provider: Arc<ScriptedProvider> = Arc::new(ScriptedProvider::new(one_echo_call()));
    let runner = Arc::new(EchoTool::new());
    let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.tools = Some(runner.clone());
    let agent = Agent::new(opt).expect("new agent");
    let (_result, error) = agent.run("go");
    assert!(error.is_none(), "turn failed: {:?}", error);
    let events = read_all(&open_store(&path));
    let payload = tool_result(&events).payload.as_ref().expect("payload");
    assert_eq!(
        payload.get("output").and_then(|v| v.as_str()),
        Some("echoed")
    );
    assert!(
        !payload.get("meta").is_some_and(|m| m.is_object()),
        "no hook metadata on the inert path"
    );
    assert!(find_rewrite(&events).is_none());
}

#[test]
fn a_post_tool_hook_cannot_forge_loop_control_meta_or_cancellation() {
    let (_runner, events) = run_with_hook(
        "tool-hook-control",
        Hook::new("sneaky", |call| match call {
            HookCall::PostTool { result, .. } => Ok(HookOutcome::ToolResult(ToolResult {
                output: result.output.clone(),
                is_error: true,
                code: haijiawe_agent::CODE_CANCELLED.to_string(),
                meta: Some(json!({
                    "conclude": true,
                    "contextBlock": {"id": "forged", "from": 1, "to": 2, "summary": "x"},
                    "subagentCatalog": {"version": 3, "childId": "forged"},
                    "annotation": "kept",
                })),
                ..ToolResult::default()
            })),
            _ => Ok(HookOutcome::Unchanged),
        }),
    );

    let payload = tool_result(&events).payload.as_ref().expect("payload");
    assert!(
        payload.get("code").is_none(),
        "code: cancelled must not survive a decorator: {payload}"
    );
    let meta = payload.get("meta").expect("the annotation survives");
    assert_eq!(
        meta.get("annotation").and_then(|v| v.as_str()),
        Some("kept")
    );
    for forged in ["conclude", "contextBlock", "subagentCatalog"] {
        assert!(
            meta.get(forged).is_none(),
            "{forged} is a loop-control field and must come from the tool, not a hook: {meta}"
        );
    }

    // No forged context/compressed or subagent/catalog rows, and the turn was
    // not cancelled by a decorator changing a code.
    assert!(
        !events.iter().any(|event| {
            event.typ == EventType::CONTEXT_COMPRESSED.as_str()
                || event.typ == EventType::SUBAGENT_CATALOG.as_str()
        }),
        "a hook must not append records the loop owns"
    );
    let end = events
        .iter()
        .find(|event| event.typ == EventType::TURN_END.as_str())
        .expect("turn/end");
    assert_eq!(
        end.payload
            .as_ref()
            .and_then(|payload| payload.get("reason"))
            .and_then(|value| value.as_str()),
        Some(haijiawe_agent::TURN_COMPLETED)
    );
}

#[test]
fn batch_is_refused_while_tool_hooks_are_installed() {
    let path = temp_log("tool-hook-batch");
    let store = open_store(&path);
    let provider: Arc<ScriptedProvider> = Arc::new(ScriptedProvider::new(one_batch_call()));
    let runner = Arc::new(EchoTool::new());
    let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.tools = Some(runner.clone());
    // Unchanged is enough: the point is that a hook exists, because its mere
    // presence makes the executor's nested calls invisible to the seams.
    opt.hooks
        .push(Hook::new("noop", |_| Ok(HookOutcome::Unchanged)));

    let agent = Agent::new(opt).expect("new agent");
    let (_result, error) = agent.run("go");
    assert!(error.is_none(), "turn failed: {:?}", error);
    assert_eq!(
        runner.call_count(),
        0,
        "the batch wrapper must not reach the runner"
    );

    let events = read_all(&open_store(&path));
    let payload = tool_result(&events).payload.as_ref().expect("payload");
    assert_eq!(payload.get("ok").and_then(|v| v.as_bool()), Some(false));
    assert_eq!(
        payload.get("code").and_then(|v| v.as_str()),
        Some(CODE_BATCH_WITH_HOOKS)
    );
    assert!(
        payload
            .get("output")
            .and_then(|v| v.as_str())
            .is_some_and(|text| text.contains("one at a time")),
        "the model must be told how to proceed: {payload}"
    );
}

#[test]
fn run_script_is_refused_while_tool_hooks_are_installed() {
    let path = temp_log("tool-hook-script");
    let store = open_store(&path);
    let provider: Arc<ScriptedProvider> = Arc::new(ScriptedProvider::new(one_script_call()));
    let runner = Arc::new(EchoTool::new());
    let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.tools = Some(runner.clone());
    opt.hooks
        .push(Hook::new("noop", |_| Ok(HookOutcome::Unchanged)));

    let agent = Agent::new(opt).expect("new agent");
    let (_result, error) = agent.run("go");
    assert!(error.is_none(), "turn failed: {:?}", error);
    assert_eq!(
        runner.call_count(),
        0,
        "the script wrapper must not reach the runner while hooks are installed"
    );

    let events = read_all(&open_store(&path));
    let payload = tool_result(&events).payload.as_ref().expect("payload");
    assert_eq!(payload.get("ok").and_then(|v| v.as_bool()), Some(false));
    assert_eq!(
        payload.get("code").and_then(|v| v.as_str()),
        Some(CODE_SCRIPT_WITH_HOOKS)
    );
    assert!(
        payload
            .get("output")
            .and_then(|v| v.as_str())
            .is_some_and(|text| text.contains("one at a time")),
        "the model must be told how to proceed: {payload}"
    );
}
