//! Plan mode: the turn may only look.
//!
//! Two things have to hold at once, or the mode is theatre: the model is not
//! offered a tool that would write, and a call it makes anyway is refused
//! without being dispatched. The refusal still lands in the log as a
//! `tool/result`, because a call without a result is an orphan.

mod common;

use std::sync::{Arc, Mutex};

use h_agent_agent::{
    Agent, Options, PlanDecision, ToolResult, ToolRunner, CODE_PLAN_READ_ONLY, CODE_PLAN_REVIEW,
    EXIT_PLAN_TOOL,
};
use h_agent_core::EventType;
use h_agent_llm::{Delta, ToolCall, ToolCallDelta, ToolSpec};
use serde_json::json;

use common::{open_store, read_all, temp_log, Response, ScriptedProvider};

const MODEL: &str = "fake-model";
const SESSION: &str = "s_plan";
const WORKSPACE: &str = "/work/h";

/// Offers one observing tool and one writing tool, and records what ran.
struct TwoTools {
    ran: Mutex<Vec<String>>,
}

impl ToolRunner for TwoTools {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![
            ToolSpec {
                name: "fs_read".into(),
                description: "read a file".into(),
                schema: json!({"type": "object"}),
            },
            ToolSpec {
                name: "fs_write".into(),
                description: "write a file".into(),
                schema: json!({"type": "object"}),
            },
        ]
    }

    fn run(&self, call: ToolCall) -> h_agent_core::Result<ToolResult> {
        self.ran.lock().expect("ran lock").push(call.name.clone());
        Ok(ToolResult {
            output: format!("ran {}", call.name),
            ..Default::default()
        })
    }
}

fn call_step(id: &str, name: &str) -> Response {
    call_step_with_args(id, name, r#"{"path":"a.rs"}"#)
}

fn call_step_with_args(id: &str, name: &str, args: &str) -> Response {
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
            text: "plan written".into(),
            ..Default::default()
        },
        Delta {
            stop_reason: Some("stop".into()),
            ..Default::default()
        },
    ])
}

fn run(name: &str, plan: bool) -> (Vec<h_agent_core::Event>, Vec<h_agent_llm::Request>, usize) {
    let path = temp_log(name);
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![
        call_step("c0", "fs_write"),
        final_text(),
    ]));
    let runner = Arc::new(TwoTools {
        ran: Mutex::new(Vec::new()),
    });
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.tools = Some(runner.clone() as Arc<dyn ToolRunner>);
    let agent = Agent::new(opt).expect("agent");
    if plan {
        agent.set_plan_mode(true);
    }
    let (result, error) = agent.run("make a plan");
    assert!(
        error.is_none(),
        "turn failed: {:?}",
        error.map(|e| e.message().to_string())
    );
    assert_eq!(
        result.steps, 2,
        "the refusal is fed back and the turn ends on the next step"
    );
    let events = read_all(&open_store(&path));
    let requests = provider.requests();
    let ran = runner.ran.lock().expect("ran lock").len();
    (events, requests, ran)
}

fn tool_results(events: &[h_agent_core::Event]) -> Vec<(String, Option<String>)> {
    events
        .iter()
        .filter(|e| e.typ == EventType::TOOL_RESULT.0)
        .map(|e| {
            let payload = e.payload.as_ref().expect("payload");
            let code = payload
                .get("code")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let output = payload
                .get("output")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            (output, code)
        })
        .collect()
}

#[test]
fn plan_mode_does_not_offer_or_run_a_write() {
    let (events, requests, ran) = run("plan-refuse", true);
    assert_eq!(ran, 0, "the write was never dispatched");
    let offered: Vec<&str> = requests[0].tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(
        offered,
        vec!["fs_read", EXIT_PLAN_TOOL],
        "only observing tools plus the exit request are offered"
    );
    let results = tool_results(&events);
    assert_eq!(results.len(), 1, "the refused call is still paired");
    assert_eq!(results[0].1.as_deref(), Some(CODE_PLAN_READ_ONLY));
    assert!(results[0].0.contains("plan mode: fs_write was not run"));
}

#[test]
fn the_same_turn_without_plan_mode_writes() {
    let (events, requests, ran) = run("plan-off", false);
    assert_eq!(ran, 1, "the write ran");
    let offered: Vec<&str> = requests[0].tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(offered, vec!["fs_read", "fs_write"]);
    let results = tool_results(&events);
    assert_eq!(results[0].1, None, "no refusal code");
}

/// The brief is shaped per request, not written down: nothing in the log should
/// read like a policy record.
#[test]
fn the_plan_brief_is_never_recorded() {
    let (events, requests, _) = run("plan-brief", true);
    let last = requests[0].messages.last().expect("messages");
    assert!(last.content.contains("Plan mode is on"));
    for event in &events {
        let text = event
            .payload
            .as_ref()
            .map(|p| p.to_string())
            .unwrap_or_default();
        assert!(
            !text.contains("Plan mode is on"),
            "the brief leaked into {:?}",
            event.typ
        );
    }
}

/// An approved `exit_plan_mode` unlocks writes in the same turn and records the
/// switch in the log.
#[test]
fn approved_exit_plan_mode_unlocks_writes_in_the_same_turn() {
    let path = temp_log("plan-exit-approved");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![
        call_step_with_args("c0", EXIT_PLAN_TOOL, r#"{"plan":"change a.rs then test"}"#),
        call_step("c1", "fs_write"),
        final_text(),
    ]));
    let runner = Arc::new(TwoTools {
        ran: Mutex::new(Vec::new()),
    });
    let seen = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let seen_hook = Arc::clone(&seen);
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.tools = Some(runner.clone() as Arc<dyn ToolRunner>);
    opt.plan_review = Some(Arc::new(move |call_id: &str, plan: &str| {
        seen_hook
            .lock()
            .expect("seen lock")
            .push((call_id.to_string(), plan.to_string()));
        Ok(PlanDecision::Approve)
    }));
    let agent = Agent::new(opt).expect("agent");
    agent.set_plan_mode(true);
    let (result, error) = agent.run("make a plan");
    assert!(
        error.is_none(),
        "turn failed: {:?}",
        error.map(|e| e.message().to_string())
    );
    assert_eq!(result.steps, 3);
    assert!(!agent.plan_mode(), "approval turns plan mode off");
    let seen = seen.lock().expect("seen lock").clone();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].0, "c0");
    assert_eq!(seen[0].1, "change a.rs then test");
    assert_eq!(
        runner.ran.lock().expect("ran lock").as_slice(),
        ["fs_write"]
    );
    let requests = provider.requests();
    assert!(requests[1].tools.iter().any(|t| t.name == "fs_write"));
    assert!(!requests[1].tools.iter().any(|t| t.name == EXIT_PLAN_TOOL));
    let events = read_all(&open_store(&path));
    let modes: Vec<bool> = events
        .iter()
        .filter(|e| e.typ == EventType::PLAN_MODE.0)
        .filter_map(|e| e.payload.as_ref()?.get("active")?.as_bool())
        .collect();
    assert_eq!(modes, vec![true, false]);
}

/// A declined exit keeps the read-only wall and tells the model why.
#[test]
fn declined_exit_plan_mode_keeps_planning() {
    let path = temp_log("plan-exit-declined");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![
        call_step_with_args("c0", EXIT_PLAN_TOOL, r#"{"plan":"vague"}"#),
        call_step("c1", "fs_write"),
        final_text(),
    ]));
    let runner = Arc::new(TwoTools {
        ran: Mutex::new(Vec::new()),
    });
    let calls = Arc::new(Mutex::new(0usize));
    let calls_hook = Arc::clone(&calls);
    let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.tools = Some(runner.clone() as Arc<dyn ToolRunner>);
    opt.plan_review = Some(Arc::new(move |_id: &str, _plan: &str| {
        *calls_hook.lock().expect("calls lock") += 1;
        Ok(PlanDecision::KeepPlanning("name the files".to_string()))
    }));
    let agent = Agent::new(opt).expect("agent");
    agent.set_plan_mode(true);
    let (_result, error) = agent.run("make a plan");
    assert!(
        error.is_none(),
        "turn failed: {:?}",
        error.map(|e| e.message().to_string())
    );
    assert!(*calls.lock().expect("calls lock") == 1);
    assert!(agent.plan_mode(), "declined exit keeps plan mode on");
    assert!(runner.ran.lock().expect("ran lock").is_empty());
    let events = read_all(&open_store(&path));
    let results = tool_results(&events);
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].1.as_deref(), Some(CODE_PLAN_REVIEW));
    assert!(results[0].0.contains("name the files"));
    assert_eq!(results[1].1.as_deref(), Some(CODE_PLAN_READ_ONLY));
}

/// Without a reviewer the exit fails closed instead of granting write access.
#[test]
fn missing_plan_reviewer_fails_closed() {
    let path = temp_log("plan-exit-no-reviewer");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![
        call_step_with_args("c0", EXIT_PLAN_TOOL, r#"{"plan":"do it"}"#),
        final_text(),
    ]));
    let runner = Arc::new(TwoTools {
        ran: Mutex::new(Vec::new()),
    });
    let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.tools = Some(runner.clone() as Arc<dyn ToolRunner>);
    let agent = Agent::new(opt).expect("agent");
    agent.set_plan_mode(true);
    let (_result, error) = agent.run("make a plan");
    assert!(
        error.is_none(),
        "turn failed: {:?}",
        error.map(|e| e.message().to_string())
    );
    assert!(agent.plan_mode());
    let events = read_all(&open_store(&path));
    let results = tool_results(&events);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].1.as_deref(), Some(CODE_PLAN_REVIEW));
    assert!(results[0].0.contains("no plan reviewer"));
}
