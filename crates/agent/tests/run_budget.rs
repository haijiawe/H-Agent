//! G08: a shared run budget bounds a turn across steps and nested calls.

mod common;

use std::sync::{Arc, Mutex};

use h_agent_agent::{
    code_of, Agent, Cancel, Cause, CostEstimate, Options, RunBudget, RunLimits, ToolResult,
    ToolRunner, TURN_CANCELLED, TURN_ERROR,
};
use h_agent_core::Result as CoreResult;
use h_agent_llm::{Delta, ToolCall, ToolCallDelta, ToolSpec};

use common::{open_store, temp_log, EchoTool, Response, ScriptedProvider};

const MODEL: &str = "fake-model";
const SESSION: &str = "s_budget";
const WORKSPACE: &str = "/work/h";

fn tool_call_step() -> Vec<Delta> {
    vec![
        Delta {
            tool_call: Some(ToolCallDelta {
                index: 0,
                id: "call_1".into(),
                name: "echo".into(),
                args_fragment: "{\"x\":1}".into(),
            }),
            ..Default::default()
        },
        Delta {
            stop_reason: Some("tool_calls".into()),
            ..Default::default()
        },
    ]
}

fn final_step(text: &str) -> Vec<Delta> {
    vec![
        Delta {
            text: text.into(),
            ..Default::default()
        },
        Delta {
            stop_reason: Some("stop".into()),
            ..Default::default()
        },
    ]
}

/// A tool that cancels the turn from inside its own call, proving the next
/// provider step is never started.
struct CancelTool {
    cancel: Cancel,
    calls: Mutex<usize>,
}

impl ToolRunner for CancelTool {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "echo".into(),
            description: "cancel the turn after echoing".into(),
            schema: serde_json::json!({"type": "object"}),
        }]
    }
    fn run(&self, _call: ToolCall) -> CoreResult<ToolResult> {
        *self.calls.lock().expect("calls lock") += 1;
        self.cancel.cancel_with(Cause::User);
        Ok(ToolResult {
            output: "echoed".into(),
            ..Default::default()
        })
    }
}

#[test]
fn a_shared_budget_stops_the_turn_before_the_next_model_step() {
    let path = temp_log("run-budget-calls");
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::Deltas(tool_call_step()),
        Response::Deltas(final_step("done")),
    ]));
    let tools = Arc::new(EchoTool::new());
    let budget = RunBudget::new(RunLimits {
        max_calls: Some(1),
        ..Default::default()
    });
    let mut opt = Options::new(
        provider.clone(),
        Arc::new(open_store(&path)),
        MODEL,
        SESSION,
        WORKSPACE,
    );
    opt.tools = Some(tools.clone());
    opt.run_budget = Some(budget.clone());
    opt.run_budget_step_cost = CostEstimate::Known(10);
    let agent = Agent::new(opt).expect("new agent");

    let (result, error) = agent.run("ping");
    assert_eq!(result.reason, TURN_ERROR);
    let error = error.expect("budget refusal");
    assert_eq!(code_of(&error), "budget_calls", "{error}");
    assert_eq!(
        provider.requests().len(),
        1,
        "second provider call must not open"
    );
    assert_eq!(tools.call_count(), 1);
    let snap = budget.snapshot();
    assert_eq!(snap.calls_used, 1);
    assert_eq!(snap.calls_remaining, Some(0));
}

#[test]
fn an_unknown_step_price_is_refused_under_a_cost_cap_before_calling_the_provider() {
    let path = temp_log("run-budget-unknown");
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(final_step(
        "never",
    ))]));
    let budget = RunBudget::new(RunLimits {
        max_cost_micros: Some(100),
        ..Default::default()
    });
    let mut opt = Options::new(
        provider.clone(),
        Arc::new(open_store(&path)),
        MODEL,
        SESSION,
        WORKSPACE,
    );
    opt.run_budget = Some(budget.clone());
    // opt.run_budget_step_cost stays Unknown: the price is not treated as zero.
    let agent = Agent::new(opt).expect("new agent");

    let (result, error) = agent.run("ping");
    assert_eq!(result.reason, TURN_ERROR);
    let error = error.expect("unknown cost refusal");
    assert_eq!(code_of(&error), "budget_unknown_cost", "{error}");
    assert!(
        provider.requests().is_empty(),
        "provider must not be called"
    );
    assert_eq!(budget.snapshot().cost_spent_micros, 0);
    assert_eq!(budget.snapshot().calls_used, 0);
}

#[test]
fn a_deadline_stops_the_turn_as_a_timeout_cancellation_without_another_step() {
    let path = temp_log("run-budget-deadline");
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(final_step(
        "never",
    ))]));
    let budget = RunBudget::new(RunLimits {
        deadline: Some(std::time::Instant::now() - std::time::Duration::from_millis(1)),
        ..Default::default()
    });
    let mut opt = Options::new(
        provider.clone(),
        Arc::new(open_store(&path)),
        MODEL,
        SESSION,
        WORKSPACE,
    );
    opt.run_budget = Some(budget);
    let agent = Agent::new(opt).expect("new agent");

    let (result, error) = agent.run("ping");
    assert_eq!(result.reason, TURN_CANCELLED);
    assert!(error.is_some());
    assert!(provider.requests().is_empty());
    assert_eq!(agent.canceller().cause(), Some(Cause::Timeout));
}

#[test]
fn a_cancel_raised_during_a_tool_stops_before_the_next_model_step_even_with_budget() {
    let path = temp_log("run-budget-cancel");
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::Deltas(tool_call_step()),
        Response::Deltas(final_step("done")),
    ]));
    let cancel = Cancel::default();
    let tools = Arc::new(CancelTool {
        cancel: cancel.clone(),
        calls: Mutex::new(0),
    });
    let budget = RunBudget::new(RunLimits {
        max_calls: Some(10),
        max_cost_micros: Some(1_000),
        ..Default::default()
    });
    let mut opt = Options::new(
        provider.clone(),
        Arc::new(open_store(&path)),
        MODEL,
        SESSION,
        WORKSPACE,
    );
    opt.tools = Some(tools.clone());
    opt.cancel = cancel;
    opt.run_budget = Some(budget.clone());
    opt.run_budget_step_cost = CostEstimate::Known(10);
    let agent = Agent::new(opt).expect("new agent");

    let (result, error) = agent.run("ping");
    assert_eq!(result.reason, TURN_CANCELLED);
    assert!(error.is_some());
    assert_eq!(
        provider.requests().len(),
        1,
        "cancelled turn must not open step 2"
    );
    assert_eq!(*tools.calls.lock().expect("calls lock"), 1);
    // Only the first step was acquired; the cancelled second step took nothing.
    assert_eq!(budget.snapshot().calls_used, 1);
}
