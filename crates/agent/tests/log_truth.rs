//! What the log says a run ran under.
//!
//! Four things steer a turn without being written down by the rows that describe
//! its requests: a per-run system body, the tool set moving, a host rebuilt
//! against another model, and plan mode narrowing what may be offered. Each is
//! recorded here, once per distinct fact, so a reader can answer "what did this
//! run actually see" from the log alone instead of inferring it from a
//! fingerprint or a diff of two rows.

mod common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use agent_evolution_agent::{Agent, Options, ToolResult, ToolRunner};
use agent_evolution_core::{Event, EventType};
use agent_evolution_llm::{Delta, ToolCall, ToolCallDelta, ToolSpec};
use serde_json::json;

use common::{open_store, read_all, temp_log, Response, ScriptedProvider};

const MODEL: &str = "fake-model";
const OTHER_MODEL: &str = "other-model";
const SESSION: &str = "s_truth";
const WORKSPACE: &str = "/work/agent-evolution";

fn text(value: &str) -> Response {
    Response::Deltas(vec![
        Delta {
            text: value.to_string(),
            ..Default::default()
        },
        Delta {
            stop_reason: Some("stop".into()),
            ..Default::default()
        },
    ])
}

fn call(id: &str, name: &str) -> Response {
    Response::Deltas(vec![
        Delta {
            tool_call: Some(ToolCallDelta {
                index: 0,
                id: id.to_string(),
                name: name.to_string(),
                args_fragment: "{}".to_string(),
            }),
            ..Default::default()
        },
        Delta {
            stop_reason: Some("tool_calls".into()),
            ..Default::default()
        },
    ])
}

fn spec(name: &str) -> ToolSpec {
    ToolSpec {
        name: name.to_string(),
        description: format!("{name} tool"),
        schema: json!({"type": "object"}),
    }
}

/// Offers `beta` only until something has run. The flag is set by `run`, not by
/// `specs`, so the second step sees a smaller set however many times the loop
/// asks for the catalogue before the call happens.
struct Shrinking {
    ran: AtomicBool,
}

impl ToolRunner for Shrinking {
    fn specs(&self) -> Vec<ToolSpec> {
        let mut specs = vec![spec("alpha")];
        if !self.ran.load(Ordering::SeqCst) {
            specs.push(spec("beta"));
        }
        specs
    }

    fn run(&self, call: ToolCall) -> agent_evolution_core::Result<ToolResult> {
        self.ran.store(true, Ordering::SeqCst);
        Ok(ToolResult {
            output: format!("ran {}", call.name),
            ..Default::default()
        })
    }
}

fn of_type(events: &[Event], typ: EventType) -> Vec<&Event> {
    events.iter().filter(|e| e.typ == typ.0).collect()
}

/// A body passed to one run is recorded as that run's body, once: repeating the
/// same text over two turns is one fact, and a different text is a second one.
/// The configured prompt is never rewritten by either.
#[test]
fn a_run_with_its_own_prompt_records_that_prompt_when_it_appears() {
    let path = temp_log("system-message");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![
        text("one"),
        text("two"),
        text("three"),
        text("four"),
    ]));
    let opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    let agent = Agent::new(opt).expect("agent");

    let runs = [
        ("first", Some("you are brief")),
        ("second", Some("you are brief")),
        ("third", None),
        ("fourth", Some("you are an editor")),
    ];
    for (prompt, system) in runs {
        let (_, error) = agent.run_with_system(prompt, system);
        assert!(
            error.is_none(),
            "turn failed: {:?}",
            error.map(|e| e.message().to_string())
        );
    }

    let events = read_all(&open_store(&path));
    let rows = of_type(&events, EventType::SYSTEM_MESSAGE);
    assert_eq!(
        rows.len(),
        2,
        "two distinct bodies over four runs, and the repeat is not repeated"
    );
    assert_eq!(
        rows[0].payload.as_ref().expect("payload")["message"],
        "you are brief"
    );
    assert_eq!(rows[0].turn, 1, "the row names the run it applied to");
    assert_eq!(
        rows[1].payload.as_ref().expect("payload")["message"],
        "you are an editor"
    );
    assert_eq!(rows[1].turn, 4);

    // The session's own prompt is not rewritten by a run's exception.
    assert_eq!(
        of_type(&events, EventType::SESSION_SYSTEM).len(),
        0,
        "an empty configured prompt writes no session/system row"
    );
}

/// A tool that disappears mid-turn is named, next to the header that already
/// said the set moved.
#[test]
fn a_tool_set_change_says_which_tools_moved() {
    let path = temp_log("developer-message");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![
        call("c0", "alpha"),
        text("done"),
    ]));
    let runner = Arc::new(Shrinking {
        ran: AtomicBool::new(false),
    });
    let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.tools = Some(runner as Arc<dyn ToolRunner>);
    let agent = Agent::new(opt).expect("agent");
    let (result, error) = agent.run("use alpha");
    assert!(
        error.is_none(),
        "turn failed: {:?}",
        error.map(|e| e.message().to_string())
    );
    assert_eq!(result.steps, 2);

    let events = read_all(&open_store(&path));
    let headers: Vec<String> = of_type(&events, EventType::REQUEST_HEADER)
        .iter()
        .map(|e| {
            e.payload.as_ref().expect("payload")["reason"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        })
        .collect();
    assert_eq!(headers, vec!["initial", "change"]);

    let rows = of_type(&events, EventType::DEVELOPER_MESSAGE);
    assert_eq!(rows.len(), 1, "one row for the one change");
    let payload = rows[0].payload.as_ref().expect("payload");
    assert_eq!(payload["removed"], json!(["beta"]));
    assert_eq!(payload["added"], json!([]));
    assert_eq!(rows[0].turn, 1);
    assert_eq!(rows[0].step, 2);
}

/// Plan mode is a session fact, not a turn fact, and it moves rarely: on, then
/// off, with nothing in between and nothing while it stays put.
#[test]
fn plan_mode_is_recorded_when_it_moves_and_only_then() {
    let path = temp_log("plan-mode");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![
        text("one"),
        text("two"),
        text("three"),
        text("four"),
    ]));
    let opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    let agent = Agent::new(opt).expect("agent");

    let (_, error) = agent.run("planning off");
    assert!(error.is_none(), "turn 1 failed");
    agent.set_plan_mode(true);
    let (_, error) = agent.run("read only");
    assert!(error.is_none(), "turn 2 failed");
    let (_, error) = agent.run("still read only");
    assert!(error.is_none(), "turn 3 failed");
    agent.set_plan_mode(false);
    let (_, error) = agent.run("write again");
    assert!(error.is_none(), "turn 4 failed");

    let events = read_all(&open_store(&path));
    let rows = of_type(&events, EventType::PLAN_MODE);
    assert_eq!(
        rows.len(),
        2,
        "two moves over four turns; the steady turn writes nothing"
    );
    let on = rows[0].payload.as_ref().expect("payload");
    assert_eq!(on["active"], json!(true));
    assert_eq!(
        on["from"],
        json!(null),
        "never recorded before this, which is not the same as false"
    );
    assert_eq!(rows[0].turn, 0, "a session boundary, not a turn");
    let off = rows[1].payload.as_ref().expect("payload");
    assert_eq!(off["active"], json!(false));
    assert_eq!(off["from"], json!(true));
    assert!(rows[0].seq < rows[1].seq, "the two rows keep their order");
}

/// A resident host rebuilt against another model is a boundary, not a turn
/// property: one row, with the model it left, and no second row while the
/// model stays put.
#[test]
fn a_model_switch_is_recorded_once_with_the_model_it_left() {
    let path = temp_log("model-selection");
    let provider = Arc::new(ScriptedProvider::new(vec![text("one")]));
    let opt = Options::new(
        provider,
        Arc::new(open_store(&path)),
        MODEL,
        SESSION,
        WORKSPACE,
    );
    let agent = Agent::new(opt).expect("agent");
    let (_, error) = agent.run("start");
    assert!(error.is_none());
    drop(agent);

    let provider = Arc::new(ScriptedProvider::new(vec![text("two"), text("three")]));
    let opt = Options::new(
        provider,
        Arc::new(open_store(&path)),
        OTHER_MODEL,
        SESSION,
        WORKSPACE,
    );
    let agent = Agent::new(opt).expect("agent");
    for prompt in ["switch", "stay"] {
        let (_, error) = agent.run(prompt);
        assert!(
            error.is_none(),
            "turn failed: {:?}",
            error.map(|e| e.message().to_string())
        );
    }

    let events = read_all(&open_store(&path));
    let rows = of_type(&events, EventType::MODEL_SELECTION);
    assert_eq!(
        rows.len(),
        1,
        "the second turn on the same model adds nothing"
    );
    let payload = rows[0].payload.as_ref().expect("payload");
    assert_eq!(payload["model"], OTHER_MODEL);
    assert_eq!(payload["from"], MODEL);
    assert_eq!(rows[0].turn, 0, "a session boundary, not a turn");

    // The session row still names the model the session was born with: the two
    // facts stay distinguishable.
    let start = of_type(&events, EventType::SESSION_START);
    assert_eq!(start.len(), 1);
    assert_eq!(start[0].payload.as_ref().expect("payload")["model"], MODEL);
}
