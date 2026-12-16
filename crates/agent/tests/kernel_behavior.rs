//! Resident-loop and per-step selection behaviour added for kernel parity.

mod common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use haijiawe_agent::CODE_TOOL_OUTCOME_UNKNOWN;
use haijiawe_agent::{
    Agent, Cause, Hook, HookCall, HookOutcome, Hooks, Options, Target, ToolResult, ToolRunner,
};
use haijiawe_core::{Error, ErrorKind, Result};
use haijiawe_llm::{Delta, ToolCall, ToolCallDelta, ToolSpec};
use serde_json::json;

use common::{open_store, read_all, temp_log, Response, ScriptedProvider};

const MODEL: &str = "model-a";
const SESSION: &str = "s_kernel";
const WORKSPACE: &str = "/work/kernel";

fn final_step(text: &str) -> Vec<Delta> {
    vec![
        Delta {
            text: text.into(),
            ..Default::default()
        },
        Delta {
            stop_reason: Some("end_turn".into()),
            ..Default::default()
        },
    ]
}

fn tool_step() -> Vec<Delta> {
    vec![
        Delta {
            tool_call: Some(ToolCallDelta {
                index: 0,
                id: "call_1".into(),
                name: "echo".into(),
                args_fragment: "{}".into(),
            }),
            ..Default::default()
        },
        Delta {
            stop_reason: Some("tool_calls".into()),
            ..Default::default()
        },
    ]
}

#[test]
fn pre_step_reject_opens_no_step_and_returns_the_input_to_the_front() {
    let path = temp_log("pre-step-reject");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(final_step(
        "after retry",
    ))]));
    let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = "system".into();
    opt.max_steps = 1;
    let rejecting = Arc::new(AtomicBool::new(true));
    let gate = Arc::clone(&rejecting);
    let mut hooks = Hooks::none();
    hooks.push(Hook::new("gate", move |call| match call {
        HookCall::PreStep { .. } if gate.load(Ordering::SeqCst) => Ok(HookOutcome::Reject {
            code: Some("policy_refused".into()),
            message: "not yet".into(),
        }),
        _ => Ok(HookOutcome::Unchanged),
    }));
    opt.hooks = hooks;
    let agent = Agent::new(opt).expect("new agent");

    agent
        .enqueue("queued prompt", Target::NextTurn)
        .expect("enqueue");
    let (results, error) = agent.kick();
    let error = error.expect("a rejected pre-step is an error");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].steps, 0, "no step opened, so no budget spent");
    assert_eq!(
        haijiawe_agent::code_of(&error),
        "policy_refused",
        "the kick error carries the hook code"
    );
    let pending = agent.pending().expect("pending");
    assert_eq!(pending.next_turn.len(), 1, "the claimed input went back");
    assert_eq!(pending.next_turn[0].text, "queued prompt");

    let events = read_all(&open_store(&path));
    assert!(
        events
            .iter()
            .all(|e| e.typ != "step/start" && e.typ != "step/end"),
        "a rejected pre-step must not open or close a step"
    );
    let codes: Vec<&str> = events
        .iter()
        .filter(|e| e.typ == "error")
        .filter_map(|e| e.payload.as_ref())
        .filter_map(|p| p.get("code").and_then(|v| v.as_str()))
        .collect();
    assert_eq!(
        codes,
        vec!["policy_refused"],
        "the hook code is recorded once"
    );

    // Retrying the same message with the gate open consumes the scripted
    // response and leaves the queue empty.
    rejecting.store(false, Ordering::SeqCst);
    let (results, error) = agent.kick();
    assert!(error.is_none(), "second kick failed: {error:?}");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].text, "after retry");
    assert_eq!(results[0].steps, 1);
    assert!(agent.pending().expect("pending").is_empty());
}

#[test]
fn cancel_clears_the_inbox_unless_keep_inbox_is_set() {
    let make = |name: &str| {
        let path = temp_log(name);
        let store = open_store(&path);
        let provider = Arc::new(ScriptedProvider::new(Vec::new()));
        let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
        opt.system = "system".into();
        Agent::new(opt).expect("new agent")
    };

    let kept = make("cancel-keep");
    kept.enqueue("one", Target::NextTurn).expect("enqueue");
    kept.enqueue("two", Target::NextStep).expect("enqueue");
    assert_eq!(kept.cancel(Cause::User, true).expect("cancel keep"), 0);
    let pending = kept.pending().expect("pending");
    assert_eq!(pending.next_turn.len(), 1);
    assert_eq!(pending.next_step.len(), 1);

    let cleared = make("cancel-clear");
    cleared.enqueue("one", Target::NextTurn).expect("enqueue");
    cleared.enqueue("two", Target::NextStep).expect("enqueue");
    assert_eq!(cleared.cancel(Cause::User, false).expect("cancel"), 2);
    assert!(cleared.pending().expect("pending").is_empty());
}

struct SelectOnCall {
    agent: Mutex<Option<Weak<Agent>>>,
    calls: Mutex<usize>,
}

impl ToolRunner for SelectOnCall {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "echo".into(),
            description: "echo".into(),
            schema: json!({"type": "object"}),
        }]
    }

    fn run(&self, _call: ToolCall) -> Result<ToolResult> {
        *self.calls.lock().expect("calls") += 1;
        if let Some(agent) = self
            .agent
            .lock()
            .expect("agent")
            .as_ref()
            .and_then(Weak::upgrade)
        {
            agent
                .select_model("model-b", Some("high".into()), Some(2048))
                .expect("select model");
        }
        Ok(ToolResult {
            output: "ran".into(),
            ..Default::default()
        })
    }
}

#[test]
fn selecting_a_model_during_a_tool_takes_effect_on_the_next_step() {
    let path = temp_log("mid-turn-model");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::Deltas(tool_step()),
        Response::Deltas(final_step("done")),
    ]));
    let runner = Arc::new(SelectOnCall {
        agent: Mutex::new(None),
        calls: Mutex::new(0),
    });
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = "system".into();
    opt.max_steps = 4;
    opt.tools = Some(runner.clone());
    let agent = Arc::new(Agent::new(opt).expect("new agent"));
    *runner.agent.lock().expect("agent") = Some(Arc::downgrade(&agent));

    let (result, error) = agent.run("go");
    assert!(error.is_none(), "turn failed: {error:?}");
    assert_eq!(result.steps, 2);
    assert_eq!(*runner.calls.lock().expect("calls"), 1);
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].model, "model-a");
    assert_eq!(
        requests[1].model, "model-b",
        "the next step uses the new model"
    );
    assert_eq!(requests[1].max_tokens, Some(2048));
    assert_eq!(requests[1].reasoning_effort.as_deref(), Some("high"));
    assert_eq!(agent.selection().model, "model-b");
}

struct FailingRunner;

impl ToolRunner for FailingRunner {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "echo".into(),
            description: "echo".into(),
            schema: json!({"type": "object"}),
        }]
    }

    fn run(&self, _call: ToolCall) -> Result<ToolResult> {
        Err(Error::new(ErrorKind::Io, "runner crashed"))
    }
}

#[test]
fn a_runner_error_still_leaves_a_paired_tool_result() {
    let path = temp_log("tool-unknown");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(tool_step())]));
    let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = "system".into();
    opt.max_steps = 2;
    opt.tools = Some(Arc::new(FailingRunner));
    let agent = Agent::new(opt).expect("new agent");
    let (_result, error) = agent.run("go");
    assert!(error.is_some(), "the runner error must still fail the turn");
    let events = read_all(&open_store(&path));
    let calls = events.iter().filter(|e| e.typ == "tool/call").count();
    let results = events.iter().filter(|e| e.typ == "tool/result").count();
    assert_eq!(calls, 1, "the dispatched call is recorded");
    assert_eq!(results, 1, "a tool/call without a tool/result is an orphan");
    let payload = events
        .iter()
        .find(|e| e.typ == "tool/result")
        .and_then(|e| e.payload.as_ref())
        .expect("tool/result payload");
    assert_eq!(
        payload.get("code").and_then(|v| v.as_str()),
        Some(CODE_TOOL_OUTCOME_UNKNOWN)
    );
    assert_eq!(payload.get("ok").and_then(|v| v.as_bool()), Some(false));
}

#[test]
fn prompt_sections_keep_registration_order_and_update_in_place() {
    use haijiawe_agent::PromptSections;

    let sections = PromptSections::new();
    sections.set("zeta", "first");
    sections.set("alpha", "second");
    assert_eq!(sections.ids(), vec!["zeta", "alpha"]);
    assert_eq!(sections.render(), "first\n\nsecond");
    sections.set("zeta", "updated");
    assert_eq!(
        sections.ids(),
        vec!["zeta", "alpha"],
        "update keeps position"
    );
    assert_eq!(sections.render(), "updated\n\nsecond");
    assert!(sections.remove("alpha"));
    assert_eq!(sections.render(), "updated");
}

#[test]
fn wait_idle_returns_once_no_turn_is_running() {
    let path = temp_log("wait-idle");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(final_step(
        "ok",
    ))]));
    let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = "system".into();
    let agent = Arc::new(Agent::new(opt).expect("new agent"));
    assert!(agent.when_idle());
    agent.wait_idle();

    let running = Arc::clone(&agent);
    let handle = std::thread::spawn(move || {
        let _ = running.run("work");
    });
    agent.wait_idle();
    assert!(agent.when_idle());
    handle.join().expect("join");
}
