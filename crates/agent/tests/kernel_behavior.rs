//! Resident-loop and per-step selection behaviour added for kernel parity.

mod common;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use h_agent_agent::CODE_ABORTED_BEFORE_DISPATCH;
use h_agent_agent::CODE_TOOL_OUTCOME_UNKNOWN;
use h_agent_agent::{
    Agent, Cancel, Cause, Dispatch, EventView, Hook, HookCall, HookOutcome, Hooks, Options, Target,
    ToolResult, ToolRunner, TURN_BLOCKED, TURN_COMPLETED, TURN_ERROR,
};
use h_agent_core::{Error, ErrorKind, Result};
use h_agent_llm::{Delta, ToolCall, ToolCallDelta, ToolSpec};
use serde_json::json;

use common::{open_store, read_all, temp_log, EchoTool, Response, ScriptedProvider};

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
    assert!(
        error.is_none(),
        "DSH: a rejected pre-step is blocked, not an error"
    );
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].steps, 0, "no step opened, so no budget spent");
    assert_eq!(results[0].reason, TURN_BLOCKED);
    let pending = agent.pending().expect("pending");
    assert!(
        pending.is_empty(),
        "the claimed prompt is consumed; only newly staged input survives"
    );

    let events = read_all(&open_store(&path));
    assert!(
        events.iter().all(|e| e.typ != "step/start"
            && e.typ != "step/end"
            && e.typ != "user/message"
            && e.typ != "error"),
        "a rejected pre-step leaves only turn/start + turn/end blocked"
    );
    assert!(
        events.iter().any(|e| e.typ == "turn/end"
            && e.payload.as_ref().and_then(|p| p.get("reason")) == Some(&json!(TURN_BLOCKED))),
        "the turn ends blocked"
    );

    // Retrying after the gate opens needs a fresh prompt: the rejected one was
    // claimed and consumed, matching DSH.
    rejecting.store(false, Ordering::SeqCst);
    agent
        .enqueue("queued prompt", Target::NextTurn)
        .expect("enqueue");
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

struct ContextTool;

impl ToolRunner for ContextTool {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "echo".into(),
            description: "echo".into(),
            schema: json!({"type": "object"}),
        }]
    }

    fn run(&self, _call: ToolCall) -> Result<ToolResult> {
        Ok(ToolResult {
            output: "ran".into(),
            meta: Some(json!({"additionalContexts": ["extra one", {"text": "extra two"}]})),
            ..Default::default()
        })
    }
}

#[test]
fn tool_additional_contexts_reach_the_next_step() {
    let path = temp_log("tool-contexts");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::Deltas(tool_step()),
        Response::Deltas(final_step("done")),
    ]));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = "system".into();
    opt.max_steps = 4;
    opt.tools = Some(Arc::new(ContextTool));
    let agent = Agent::new(opt).expect("new agent");

    let (result, error) = agent.run("go");
    assert!(error.is_none(), "turn failed: {error:?}");
    assert_eq!(result.steps, 2);
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    let second = format!("{:?}", requests[1].messages);
    assert!(second.contains("extra one"), "{second}");
    assert!(second.contains("extra two"), "{second}");
    let events = read_all(&open_store(&path));
    let rows: Vec<String> = events
        .iter()
        .filter(|e| e.typ == "agent/inbox")
        .map(|e| e.payload.as_ref().expect("payload").to_string())
        .collect();
    assert!(rows.iter().any(|row| row.contains("extra one")), "{rows:?}");
    assert!(rows.iter().any(|row| row.contains("extra two")), "{rows:?}");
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
    use h_agent_agent::PromptSections;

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

#[test]
fn a_turn_stopping_hook_can_steer_the_turn_open() {
    let path = temp_log("turn-stopping-steer");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::Deltas(final_step("first")),
        Response::Deltas(final_step("second")),
    ]));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = "system".into();
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&calls);
    let mut hooks = Hooks::none();
    hooks.push(Hook::new("steer-once", move |call| match call {
        HookCall::TurnStopping { .. } if seen.fetch_add(1, Ordering::SeqCst) == 0 => {
            Ok(HookOutcome::Steer("keep going".into()))
        }
        _ => Ok(HookOutcome::Unchanged),
    }));
    opt.hooks = hooks;
    let agent = Agent::new(opt).expect("new agent");

    let (result, error) = agent.run("go");
    assert!(error.is_none(), "turn failed: {error:?}");
    assert_eq!(result.reason, TURN_COMPLETED);
    assert_eq!(
        result.steps, 2,
        "the steered batch runs under the same turn"
    );
    assert_eq!(result.last_text, "second");
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    assert!(
        requests[1]
            .messages
            .iter()
            .any(|m| m.content == "keep going"),
        "the steered text reaches the next request"
    );

    let events = read_all(&open_store(&path));
    let steer = events
        .iter()
        .filter(|e| e.typ == "user/message")
        .filter_map(|e| e.payload.as_ref())
        .find(|p| p.get("text").and_then(|v| v.as_str()) == Some("keep going"))
        .expect("the steer is a user/message row");
    assert_eq!(steer["steering"], json!(true));
    assert_eq!(steer["source"]["kind"], json!("turn-stopping"));
    assert_eq!(steer["source"]["form"], json!("steer"));
    assert_eq!(
        events.iter().filter(|e| e.typ == "turn/end").count(),
        1,
        "steering keeps the same turn open"
    );
}

#[test]
fn a_turn_stopping_hook_failure_closes_the_turn_as_an_error() {
    let path = temp_log("turn-stopping-error");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(final_step(
        "done",
    ))]));
    let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = "system".into();
    let mut hooks = Hooks::none();
    hooks.push(Hook::new("boom", |call| match call {
        HookCall::TurnStopping { .. } => Err(Error::new(ErrorKind::Io, "stop hook failed")),
        _ => Ok(HookOutcome::Unchanged),
    }));
    opt.hooks = hooks;
    let agent = Agent::new(opt).expect("new agent");

    let (result, error) = agent.run("go");
    assert!(error.is_some(), "the hook failure is returned");
    assert_eq!(result.reason, TURN_ERROR);
    assert_eq!(result.steps, 1);
    let events = read_all(&open_store(&path));
    let failed = events
        .iter()
        .find(|e| e.typ == "error")
        .and_then(|e| e.payload.as_ref())
        .expect("the hook failure is recorded");
    assert_eq!(failed["code"], json!("hook_failed"));
}

#[test]
fn a_pre_step_hook_can_start_a_new_request_series() {
    let path = temp_log("starts-request-series");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::Deltas(tool_step()),
        Response::Deltas(final_step("done")),
    ]));
    let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = "system".into();
    opt.max_steps = 3;
    opt.tools = Some(Arc::new(EchoTool::new()));
    let seen = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&seen);
    let mut hooks = Hooks::none();
    hooks.push(Hook::new("new-series", move |call| match call {
        HookCall::PreStep { .. } if counter.fetch_add(1, Ordering::SeqCst) == 1 => {
            Ok(HookOutcome::StartSeries)
        }
        _ => Ok(HookOutcome::Unchanged),
    }));
    opt.hooks = hooks;
    let agent = Agent::new(opt).expect("new agent");

    let (_result, error) = agent.run("go");
    assert!(error.is_none(), "turn failed: {error:?}");
    let events = read_all(&open_store(&path));
    let reasons: Vec<String> = events
        .iter()
        .filter(|e| e.typ == "request/header")
        .filter_map(|e| e.payload.as_ref())
        .filter_map(|p| p["reason"].as_str().map(str::to_string))
        .collect();
    assert_eq!(reasons, vec!["initial", "initial"]);
}

#[test]
fn cancelling_a_stream_pairs_every_visible_tool_call_as_aborted() {
    let path = temp_log("cancel-aborted-calls");
    let store = open_store(&path);
    let cancel = Cancel::default();
    let partial_call = Delta {
        tool_call: Some(ToolCallDelta {
            index: 0,
            id: "call_1".into(),
            name: "echo".into(),
            args_fragment: "{\"x\":".into(),
        }),
        ..Default::default()
    };
    let provider = Arc::new(ScriptedProvider::new(vec![Response::DeltasThenCancel(
        vec![partial_call],
        cancel,
    )]));
    let tools = Arc::new(EchoTool::new());
    let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = "system".into();
    opt.max_steps = 2;
    opt.tools = Some(tools.clone());
    let agent = Agent::new(opt).expect("new agent");

    let (_result, error) = agent.run("go");
    assert!(error.is_some(), "a cancelled turn returns an error");
    assert_eq!(tools.call_count(), 0, "the tool never ran");
    let events = read_all(&open_store(&path));
    let call = events
        .iter()
        .find(|e| e.typ == "tool/call")
        .and_then(|e| e.payload.as_ref())
        .expect("a synthetic tool/call row");
    assert_eq!(call["callId"], json!("call_1"));
    assert_eq!(call["tool"], json!("echo"));
    assert_eq!(call["args"], json!({}), "a truncated fragment is not JSON");
    let result = events
        .iter()
        .find(|e| e.typ == "tool/result")
        .and_then(|e| e.payload.as_ref())
        .expect("a synthetic tool/result row");
    assert_eq!(result["ok"], json!(false));
    assert_eq!(result["code"], json!(CODE_ABORTED_BEFORE_DISPATCH));
    assert_eq!(
        result["output"],
        json!("Error: tool call aborted before dispatch")
    );
}

#[test]
fn a_request_hook_rewrite_keeps_sampling_controls_and_token_cap() {
    let path = temp_log("request-hook-controls");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(final_step(
        "ok",
    ))]));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = "system".into();
    opt.temperature = Some(0.3);
    opt.top_p = Some(0.9);
    opt.max_tokens = Some(128);
    let mut hooks = Hooks::none();
    hooks.push(Hook::new("rewrite", |call| match call {
        HookCall::Request { request, .. } => Ok(HookOutcome::Request {
            messages: request.messages.to_vec(),
            tools: request.tools.clone(),
        }),
        _ => Ok(HookOutcome::Unchanged),
    }));
    opt.hooks = hooks;
    let agent = Agent::new(opt).expect("new agent");
    let (_result, error) = agent.run("ping");
    assert!(error.is_none(), "turn failed: {error:?}");
    let sent = &provider.requests()[0];
    assert_eq!(sent.temperature, Some(0.3));
    assert_eq!(sent.top_p, Some(0.9));
    assert_eq!(sent.max_tokens, Some(128));
}

fn wait_for_turns(path: &std::path::PathBuf, n: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let done = read_all(&open_store(path))
            .iter()
            .filter(|e| e.typ == "turn/end")
            .count();
        if done >= n {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {n} turns; saw {done}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn inject_does_not_wake_but_followup_and_steer_do() {
    let path = temp_log("resident-wake");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::Deltas(final_step("injected")),
        Response::Deltas(final_step("followed")),
        Response::Deltas(final_step("steered")),
    ]));
    let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = "system".into();
    let agent = Arc::new(Agent::new(opt).expect("new agent"));

    agent.inject("later").expect("inject");
    assert_eq!(agent.pending().expect("pending").next_step.len(), 1);
    std::thread::sleep(Duration::from_millis(60));
    assert!(
        read_all(&open_store(&path))
            .iter()
            .all(|e| e.typ != "turn/end"),
        "inject is silent until the next wake"
    );

    agent.followup("follow me").expect("followup");
    wait_for_turns(&path, 1);
    agent.steer("steer now").expect("steer");
    wait_for_turns(&path, 2);

    let events = read_all(&open_store(&path));
    let prompts: Vec<String> = events
        .iter()
        .filter(|e| e.typ == "user/message")
        .filter_map(|e| e.payload.as_ref())
        .filter_map(|p| p["text"].as_str().map(str::to_string))
        .collect();
    assert_eq!(prompts.len(), 3, "each queued input ran exactly once");
    assert!(prompts.contains(&"later".to_string()));
    assert!(prompts.contains(&"follow me".to_string()));
    assert!(prompts.contains(&"steer now".to_string()));
}

#[test]
fn provider_switch_routes_requests_and_notices_the_model_change() {
    let path = temp_log("provider-switch");
    let store = open_store(&path);
    let plain = Arc::new(ScriptedProvider::new(vec![Response::Deltas(final_step(
        "from plain",
    ))]));
    let capable = Arc::new(ScriptedProvider::new(vec![Response::Deltas(final_step(
        "from capable",
    ))]));
    let mut opt = Options::new(
        plain.clone(),
        Arc::new(store),
        "model-a",
        SESSION,
        WORKSPACE,
    );
    opt.system = "system".into();
    opt.provider_name = "plain".into();
    opt.providers.insert("capable".into(), capable.clone());
    let agent = Agent::new(opt).expect("new agent");

    let (first, error) = agent.run("one");
    assert!(error.is_none(), "turn one failed: {error:?}");
    assert_eq!(first.text, "from plain");
    agent
        .select_provider("capable", "model-b", None, None)
        .expect("select provider");
    let (second, error) = agent.run("two");
    assert!(error.is_none(), "turn two failed: {error:?}");
    assert_eq!(second.text, "from capable");

    assert_eq!(plain.requests().len(), 1, "plain is not used again");
    let requested = capable.requests();
    assert_eq!(requested.len(), 1);
    assert_eq!(requested[0].model, "model-b");
    let notice = requested[0]
        .messages
        .iter()
        .find(|m| m.content.starts_with("[model changed:"))
        .expect("a model switch notice is sent to the model");
    assert_eq!(
        notice.content,
        "[model changed: assistant turns above this point were generated by plain/model-a; the session continues with capable/model-b]"
    );

    let events = read_all(&open_store(&path));
    let notice_row = events
        .iter()
        .filter(|e| e.typ == "user/message")
        .filter_map(|e| e.payload.as_ref())
        .find(|p| p["source"]["kind"] == json!("model-selection"))
        .expect("a notice row carries its source");
    assert_eq!(notice_row["source"]["form"], json!("notice"));
    assert_eq!(notice_row["steering"], json!(true));
    let selection = events
        .iter()
        .filter(|e| e.typ == "model/selection")
        .filter_map(|e| e.payload.as_ref())
        .find(|p| p.get("provider").is_some())
        .expect("a provider switch row");
    assert_eq!(selection["provider"], json!("capable"));
    assert_eq!(selection["providerFrom"], json!("plain"));
    assert_eq!(
        events.iter().filter(|e| e.typ == "agent/status").count(),
        4,
        "two ordinary turns record running and idle each"
    );
}

#[test]
fn inbox_lifecycle_emits_live_inserted_claimed_and_discarded() {
    let path = temp_log("live-inbox");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(final_step(
        "done",
    ))]));
    let seen: Arc<Mutex<Vec<(String, serde_json::Value)>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    let dispatch = Dispatch::none().on_emit(Arc::new(move |view: &EventView<'_>| {
        if view.typ.starts_with("agent/inbox/") {
            sink.lock().expect("seen").push((
                view.typ.to_string(),
                view.payload.cloned().unwrap_or(serde_json::Value::Null),
            ));
        }
    }));
    let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = "system".into();
    opt.max_steps = 2;
    opt.dispatch = dispatch;
    let agent = Agent::new(opt).expect("new agent");

    agent
        .enqueue("queued prompt", Target::NextTurn)
        .expect("enqueue");
    let (results, error) = agent.kick();
    assert!(error.is_none(), "kick failed: {error:?}");
    assert_eq!(results.len(), 1);

    agent
        .enqueue("discard me", Target::NextTurn)
        .expect("enqueue");
    assert_eq!(agent.clear_inbox().expect("clear"), 1);

    let seen = seen.lock().expect("seen");
    let inserted: Vec<_> = seen
        .iter()
        .filter(|(typ, p)| typ == "agent/inbox/inserted" && p["message"]["text"] == "queued prompt")
        .collect();
    assert_eq!(inserted.len(), 1, "{seen:?}");
    assert!(seen
        .iter()
        .any(|(typ, p)| typ == "agent/inbox/inserted" && p["message"]["text"] == "discard me"));
    let claimed: Vec<_> = seen
        .iter()
        .filter(|(typ, _)| typ == "agent/inbox/claimed")
        .collect();
    assert_eq!(claimed.len(), 1, "{seen:?}");
    assert_eq!(claimed[0].1["message"]["text"], json!("queued prompt"));
    assert_eq!(claimed[0].1["turn"], json!(1));
    let discarded: Vec<_> = seen
        .iter()
        .filter(|(typ, p)| typ == "agent/inbox/discarded" && p["message"]["text"] == "discard me")
        .collect();
    assert_eq!(discarded.len(), 1, "{seen:?}");
}

#[test]
fn maintenance_latches_wake_and_replays_after_it_returns() {
    let path = temp_log("maintenance-wake");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(final_step(
        "after maintenance",
    ))]));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = "system".into();
    let agent = Arc::new(Agent::new(opt).expect("new agent"));
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let worker = Arc::clone(&agent);
    let handle = std::thread::spawn(move || {
        worker.run_maintenance_with_cancel(move |_| {
            started_tx.send(()).expect("started");
            release_rx.recv().expect("release");
            Ok(())
        })
    });
    started_rx.recv().expect("maintenance started");
    agent
        .followup("queued during maintenance")
        .expect("followup");
    assert_eq!(agent.phase(), "maintenance");
    assert_eq!(agent.pending().expect("pending").next_turn.len(), 1);
    release_tx.send(()).expect("release maintenance");
    handle.join().expect("join").expect("maintenance result");
    agent.wait_idle();
    assert_eq!(provider.requests().len(), 1);
    assert!(agent.pending().expect("pending").is_empty());
    let events = read_all(&open_store(&path));
    assert!(events.iter().any(|e| e.typ == "user/message"
        && e.payload.as_ref().unwrap()["text"] == "queued during maintenance"));
}

#[test]
fn cancel_aborts_maintenance_signal_and_clears_latched_wake() {
    let path = temp_log("maintenance-cancel");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(Vec::new()));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = "system".into();
    let agent = Arc::new(Agent::new(opt).expect("new agent"));
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (token_tx, token_rx) = std::sync::mpsc::channel();
    let worker = Arc::clone(&agent);
    let handle = std::thread::spawn(move || {
        worker.run_maintenance_with_cancel(move |token| {
            token_tx.send(token.clone()).expect("token");
            started_tx.send(()).expect("started");
            while !token.is_cancelled() {
                std::thread::yield_now();
            }
            Ok(())
        })
    });
    started_rx.recv().expect("maintenance started");
    let token = token_rx.recv().expect("token");
    agent
        .followup("discarded during maintenance")
        .expect("followup");
    assert_eq!(agent.cancel(Cause::User, false).expect("cancel"), 1);
    handle.join().expect("join").expect("maintenance result");
    assert!(
        token.is_cancelled(),
        "the maintenance job sees its signal abort"
    );
    assert!(agent.pending().expect("pending").is_empty());
    assert_eq!(agent.phase(), "idle");
    assert!(
        provider.requests().is_empty(),
        "a cleared wake must not start a turn after maintenance"
    );
}

#[test]
fn a_disposed_agent_never_wakes_for_later_input() {
    let path = temp_log("disposed-no-wake");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(Vec::new()));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = "system".into();
    let agent = Arc::new(Agent::new(opt).expect("new agent"));
    agent
        .cancel(Cause::Disposed, true)
        .expect("dispose keeps the inbox");
    agent.followup("after dispose").expect("followup");
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(agent.pending().expect("pending").next_turn.len(), 1);
    assert!(provider.requests().is_empty());
    assert_eq!(agent.phase(), "idle");
}

#[test]
fn factory_publishes_only_after_setup_and_is_owner_scoped() {
    use h_agent_agent::{AgentData, AgentFactory, AgentRegistry, CreateMode};
    use std::sync::Arc;

    let path = temp_log("factory-owner");
    let store = open_store(&path);
    let _ = read_all(&open_store(&path));
    let registry = Arc::new(AgentRegistry::new());
    let factory = AgentFactory::new("owner-a", Arc::clone(&registry));
    let provider = Arc::new(ScriptedProvider::new(Vec::new()));
    let store = Arc::new(store);

    let handle = factory
        .create_with_cancel("factory_session", Cancel::default(), |_cancel| {
            let mut opt = Options::new(
                Arc::clone(&provider) as Arc<dyn h_agent_llm::Provider>,
                Arc::clone(&store) as Arc<dyn h_agent_agent::EventLog>,
                MODEL,
                "factory_session",
                WORKSPACE,
            );
            opt.system = "system".into();
            Agent::new(opt)
        })
        .expect("handle published");
    assert_eq!(handle.owner(), "owner-a");
    assert_eq!(handle.session_id(), "factory_session");
    assert!(factory.get("factory_session").is_some());
    assert!(registry.get("factory_session").is_some());

    // A second owner sees nothing and cannot dispose the first owner's entry.
    let other = AgentFactory::new("owner-b", Arc::clone(&registry));
    assert!(other.get("factory_session").is_none());
    let refused = match other.dispose("factory_session") {
        Err(error) => error,
        Ok(_) => panic!("owner mismatch must be refused"),
    };
    assert_eq!(refused.kind(), ErrorKind::Conflict);
    assert!(registry.get("factory_session").is_some());

    // Creating the same live id is a conflict rather than replacing it.
    let duplicate = factory
        .create("factory_session", |_| {
            panic!("setup must not run for a live id")
        })
        .expect_err("duplicate id");
    assert_eq!(duplicate.kind(), ErrorKind::Conflict);

    let removed = handle.dispose().expect("dispose").expect("removed");
    assert_eq!(Arc::as_ptr(&removed), Arc::as_ptr(handle.agent()));
    assert!(handle.is_disposed());
    assert!(registry.get("factory_session").is_none());
    assert!(handle.dispose().expect("idempotent").is_none());
    assert!(factory.get("factory_session").is_none());

    // Setup failure publishes nothing.
    let failed = factory
        .create("factory_failed", |_| {
            Err(Error::new(ErrorKind::Invalid, "setup failed"))
        })
        .expect_err("setup error");
    assert_eq!(failed.kind(), ErrorKind::Invalid);
    assert!(registry.get("factory_failed").is_none());

    // Cancellation observed during setup never publishes the built agent.
    let token = Cancel::default();
    let cancelled = factory
        .create_with_cancel("factory_cancelled", token.clone(), |cancel| {
            cancel.cancel_with(Cause::User);
            let opt = Options::new(
                Arc::clone(&provider) as Arc<dyn h_agent_llm::Provider>,
                Arc::clone(&store) as Arc<dyn h_agent_agent::EventLog>,
                MODEL,
                "factory_cancelled",
                WORKSPACE,
            );
            Agent::new(opt)
        })
        .expect_err("cancelled setup");
    assert_eq!(cancelled.kind(), ErrorKind::Refused);
    assert!(registry.get("factory_cancelled").is_none());

    // Restore reapplies the logged model selection without another event.
    let restore_path = temp_log("factory-restore");
    let restore_store = Arc::new(open_store(&restore_path));
    restore_store
        .append(&h_agent_core::Event::new(
            "restore_session",
            h_agent_core::EventType::SESSION_START,
            Some(json!({"workspace": WORKSPACE, "model": MODEL})),
        ))
        .expect("session start");
    restore_store
        .append(&h_agent_core::Event::new(
            "restore_session",
            h_agent_core::EventType::MODEL_SELECTION,
            Some(json!({"model": "model-b", "provider": "capable"})),
        ))
        .expect("selection");
    let data = AgentData::from_log(restore_store.as_ref(), "restore_session").expect("data");
    assert_eq!(data.model, "model-b");
    assert_eq!(data.provider.as_deref(), Some("capable"));
    let mut data = data;
    data.session_id = "restore_session".into();
    let restored = factory
        .create_from_data(data, CreateMode::Restore, Cancel::default(), |_cancel| {
            let opt = Options::new(
                Arc::clone(&provider) as Arc<dyn h_agent_llm::Provider>,
                Arc::clone(&restore_store) as Arc<dyn h_agent_agent::EventLog>,
                MODEL,
                "restore_session",
                WORKSPACE,
            );
            Agent::new(opt)
        })
        .expect("restore");
    let selection = restored.agent().selection();
    assert_eq!(selection.model, "model-b");
    assert_eq!(selection.provider.as_deref(), Some("capable"));
    let selection_rows = read_all(&open_store(&restore_path))
        .into_iter()
        .filter(|event| event.typ == "model/selection")
        .count();
    assert_eq!(selection_rows, 1, "restore must not append a duplicate row");

    restored.dispose().expect("dispose restored");
    handle.dispose().expect("already disposed");
}
