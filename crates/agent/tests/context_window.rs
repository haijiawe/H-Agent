//! A stated context window is a ceiling the loop can enforce before the
//! provider does. These cases pin the two sides of that: an oversized request
//! never reaches the wire and leaves an actionable error, while a request with
//! room for its output reserve still goes out and records its estimate.

mod common;

use std::path::PathBuf;
use std::sync::Arc;

use agent_evolution_agent::{Agent, ContextBudget, Options};
use agent_evolution_llm::{Delta, Request};

use common::{open_store, read_all, temp_log, Response, ScriptedProvider};

const MODEL: &str = "fake-model";
const SESSION: &str = "s_window";
const WORKSPACE: &str = "/work/agent-evolution";
const SYSTEM: &str = "you are a test assistant";

fn final_text(text: &str) -> Response {
    Response::Deltas(vec![
        Delta {
            text: text.into(),
            ..Default::default()
        },
        Delta {
            stop_reason: Some("stop".into()),
            ..Default::default()
        },
    ])
}

fn prompt(bytes: usize) -> String {
    let mut text = String::new();
    while text.len() < bytes {
        text.push_str("some work to remember ");
    }
    text
}

fn marker_prompt(turn: usize) -> String {
    let mut text = String::new();
    while text.len() < 4_000 {
        text.push_str(&format!("OLD-MARKER-{turn} "));
    }
    text
}

/// Seeds closed turns with the same shape the auto-compaction tests use, so the
/// overflow retry has something the planner is allowed to fold.
fn seed_turns(path: &PathBuf, turns: usize) {
    for turn in 1..=turns {
        let store = open_store(path);
        let provider = Arc::new(ScriptedProvider::new(vec![final_text("seed")]));
        let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
        opt.system = SYSTEM.into();
        opt.compact_after_bytes = 0;
        opt.context = ContextBudget {
            window_tokens: 100_000,
            compact_at_tokens: 0,
            reserve_output_tokens: 0,
            image_tokens: 2_048,
            max_images: 0,
            max_image_bytes: 0,
        };
        let agent = Agent::new(opt).expect("new agent");
        let (_result, error) = agent.run(&marker_prompt(turn));
        assert!(error.is_none(), "seed turn {turn} failed: {error:?}");
    }
}

fn run(
    path: &PathBuf,
    window: usize,
    compact_at: usize,
    max_tokens: Option<i64>,
    text: &str,
) -> (
    Request,
    Option<agent_evolution_core::Error>,
    Vec<agent_evolution_core::Event>,
) {
    let store = open_store(path);
    let provider = Arc::new(ScriptedProvider::new(vec![final_text("done")]));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    opt.compact_after_bytes = 0;
    opt.max_tokens = max_tokens;
    opt.context = ContextBudget {
        window_tokens: window,
        compact_at_tokens: compact_at,
        reserve_output_tokens: 0,
        image_tokens: 2_048,
        max_images: 0,
        max_image_bytes: 0,
    };
    let agent = Agent::new(opt).expect("new agent");
    let (_result, error) = agent.run(text);
    let requests = provider.requests();
    let request = requests.first().cloned().unwrap_or_default();
    (request, error, read_all(&open_store(path)))
}

fn error_code(events: &[agent_evolution_core::Event]) -> Option<&str> {
    events
        .iter()
        .find(|event| event.typ == "error")
        .and_then(|event| event.payload.as_ref())
        .and_then(|payload| payload.get("code"))
        .and_then(|code| code.as_str())
}

/// If the conservative estimate cannot fit the stated window, the request is
/// stopped at the loop, not sent to the provider to fail with a 400.
#[test]
fn an_oversized_request_is_not_sent() {
    let path = temp_log("context-over-window");
    let (_request, error, events) = run(&path, 1_000, 0, None, &prompt(4_000));

    let error = error.expect("the turn must fail with a context error");
    assert!(error.message().contains("not sent"), "{}", error.message());
    assert_eq!(error_code(&events), Some("context_overflow"));
    assert!(
        events.iter().any(|event| event.typ == "step/end"),
        "the step must close even though no request went out"
    );
}

/// The output budget is part of the window too. A request that fits only if
/// the model were allowed to write nothing is not a request that fits.
#[test]
fn the_output_reserve_counts_against_the_window() {
    let path = temp_log("context-reserve");
    let (_request, error, events) = run(&path, 10_000, 0, Some(2_000), &prompt(30_000));
    let error = error.expect("the output reserve must trip the ceiling");
    assert!(
        error.message().contains("output tokens"),
        "{}",
        error.message()
    );
    assert_eq!(error_code(&events), Some("context_overflow"));
}

/// A request with room goes out, and the context row carries the numbers a
/// reader needs to see how close it came: the estimate and the compaction line.
#[test]
fn a_fitting_request_records_its_budget() {
    let path = temp_log("context-fits");
    let (request, error, events) = run(&path, 100_000, 50_000, Some(1_000), &prompt(4_000));
    assert!(error.is_none(), "turn failed: {:?}", error);
    assert!(
        !request.messages.is_empty(),
        "the request must reach the provider"
    );

    let context = events
        .iter()
        .find(|event| event.typ == "request/context")
        .and_then(|event| event.payload.as_ref())
        .expect("a request/context row");
    assert_eq!(context["contextWindow"], 100_000);
    assert_eq!(context["compactAtTokens"], 50_000);
    assert!(
        context["estimatedTokens"].as_u64().unwrap_or(0) > 0,
        "estimate missing: {context}"
    );
}

/// An overflow after the turn started gets one compaction retry, not a hard
/// failure. The seeded turns leave exactly one old turn the planner may fold;
/// the retried request must lose that marker and gain the summary, while the
/// step remains one step in the log.
#[test]
fn an_overflow_is_retried_after_one_compaction() {
    let path = temp_log("context-overflow-retry");
    seed_turns(&path, 3);

    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![
        final_text("SUMMARY-OVERFLOW"),
        final_text("done"),
    ]));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    opt.compact_after_bytes = 0;
    opt.context = ContextBudget {
        window_tokens: 3_500,
        compact_at_tokens: 0,
        reserve_output_tokens: 0,
        image_tokens: 2_048,
        max_images: 0,
        max_image_bytes: 0,
    };
    let agent = Agent::new(opt).expect("new agent");
    let (result, error) = agent.run("go");
    assert!(error.is_none(), "overflow retry failed: {error:?}");
    assert_eq!(result.last_text, "done");

    let events = read_all(&open_store(&path));
    let starts = events
        .iter()
        .filter(|event| event.typ == "step/start" && event.turn == 4)
        .count();
    assert_eq!(starts, 1, "the retry must not open a second step");
    assert_eq!(
        events
            .iter()
            .filter(|event| event.typ.starts_with("compaction/"))
            .map(|event| event.typ.as_str())
            .collect::<Vec<_>>(),
        vec!["compaction/start", "compaction/summary", "compaction/end"],
        "one successful compaction transaction was expected"
    );

    let requests = provider.requests();
    assert_eq!(requests.len(), 2, "summary then retried step");
    let step = requests
        .iter()
        .find(|request| {
            request
                .messages
                .iter()
                .any(|message| message.content == "go")
        })
        .expect("the retried step request");
    let all: String = step
        .messages
        .iter()
        .map(|message| message.content.clone())
        .collect();
    assert!(!all.contains("OLD-MARKER-1"), "{all}");
    assert!(all.contains("SUMMARY-OVERFLOW"), "{all}");
}
