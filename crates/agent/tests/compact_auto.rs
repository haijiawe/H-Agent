//! Automatic compaction: when the next request would be too big, the loop
//! summarizes the older half of the log before sending it.
//!
//! Every case here seeds real turns through the agent and then inspects the log
//! and the requests the provider actually received — the point is that the model
//! stops seeing records that the log still holds, not that some flag was set.

mod common;

use std::path::PathBuf;
use std::sync::Arc;

use agent_evolution_agent::{Agent, ContextBudget, Options};
use agent_evolution_core::{Event, EventType};
use agent_evolution_llm::{Delta, Request};

use common::{open_store, read_all, temp_log, Response, ScriptedProvider};

const MODEL: &str = "fake-model";
const SESSION: &str = "s_test";
const WORKSPACE: &str = "/work/agent-evolution";

fn text(t: &str) -> Response {
    Response::Deltas(vec![
        Delta {
            text: t.into(),
            ..Default::default()
        },
        Delta {
            stop_reason: Some("stop".into()),
            ..Default::default()
        },
    ])
}

/// Runs one turn and returns the provider so its requests can be inspected.
fn run_turn(
    path: &PathBuf,
    threshold: usize,
    responses: Vec<Response>,
    prompt: &str,
) -> Arc<ScriptedProvider> {
    let store = open_store(path);
    let provider = Arc::new(ScriptedProvider::new(responses));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.compact_after_bytes = threshold;
    let agent = Agent::new(opt).expect("new agent");
    let (_result, error) = agent.run(prompt);
    assert!(error.is_none(), "turn failed: {:?}", error);
    provider
}

/// Runs one turn with only the token threshold active; the byte fallback is
/// switched off so a passing case proves the estimator fired.
fn run_turn_tokens(
    path: &PathBuf,
    compact_at_tokens: usize,
    responses: Vec<Response>,
    prompt: &str,
) -> Arc<ScriptedProvider> {
    let store = open_store(path);
    let provider = Arc::new(ScriptedProvider::new(responses));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.compact_after_bytes = 0;
    opt.context = ContextBudget {
        window_tokens: 100_000,
        compact_at_tokens,
        reserve_output_tokens: 0,
        image_tokens: 2048,
        max_images: 0,
        max_image_bytes: 0,
    };
    let agent = Agent::new(opt).expect("new agent");
    let (_result, error) = agent.run(prompt);
    assert!(error.is_none(), "turn failed: {:?}", error);
    provider
}

/// Three closed turns, each carrying a distinctive block of text, and a fourth
/// prompt ready to run. Big enough that a small threshold has something to
/// compact, small enough to keep the test fast.
fn seeded_log(tag: &str) -> (PathBuf, String) {
    let path = temp_log(tag);
    let mut filler = String::new();
    for turn in 1..=3 {
        filler.clear();
        while filler.len() < 4000 {
            filler.push_str(&format!("OLD-MARKER-{turn} "));
        }
        run_turn(
            &path,
            usize::MAX,
            vec![text(&format!("answer {turn}"))],
            &filler,
        );
    }
    let mut old = String::new();
    while old.len() < 4000 {
        old.push_str("OLD-MARKER-1 ");
    }
    (path, old)
}

fn compaction_events(events: &[Event]) -> Vec<&Event> {
    events
        .iter()
        .filter(|e| e.typ.starts_with("compaction/"))
        .collect()
}

/// The step request is the one that carries the user prompt; the summarizer
/// request carries the frozen summary instruction instead.
fn step_request(requests: &[Request]) -> &Request {
    requests
        .iter()
        .find(|r| r.messages.iter().any(|m| m.content == "go"))
        .or_else(|| requests.last())
        .expect("a request")
}

#[test]
fn a_long_history_is_compacted_before_the_request_goes_out() {
    let (path, _old) = seeded_log("compact-auto");
    let provider = run_turn(
        &path,
        10_000,
        vec![text("SUMMARY-TEXT"), text("done")],
        "go",
    );

    let events = read_all(&open_store(&path));
    let kinds: Vec<&str> = compaction_events(&events)
        .iter()
        .map(|e| e.typ.as_str())
        .collect();
    assert_eq!(
        kinds,
        vec!["compaction/start", "compaction/summary", "compaction/end"],
        "compaction transaction was {kinds:?}"
    );
    let summary = events
        .iter()
        .find(|e| e.typ == EventType::COMPACTION_SUMMARY.as_str())
        .expect("summary event");
    let payload = summary.payload.as_ref().expect("payload");
    assert_eq!(
        payload.get("summary").and_then(|v| v.as_str()),
        Some("SUMMARY-TEXT")
    );
    assert_eq!(
        payload.pointer("/replaces/from").and_then(|v| v.as_u64()),
        Some(1)
    );
    assert_eq!(
        payload.pointer("/meta/model").and_then(|v| v.as_str()),
        Some(MODEL),
        "the auto-compaction row names the model that wrote the summary"
    );

    // Two requests: the summary, then the turn itself.
    let requests = provider.requests();
    assert_eq!(requests.len(), 2, "requests were {requests:?}");
    let step = step_request(&requests);
    let all: String = step.messages.iter().map(|m| m.content.clone()).collect();
    assert!(
        !all.contains("OLD-MARKER-1"),
        "compacted text still in the request"
    );
    assert!(
        all.contains("SUMMARY-TEXT"),
        "summary did not reach the request"
    );
    assert!(
        all.contains("go"),
        "the prompt that triggered compaction must stay in the request"
    );
}

#[test]
fn a_short_history_is_left_alone() {
    let path = temp_log("compact-short");
    let provider = run_turn(&path, 10_000, vec![text("done")], "hello");
    let events = read_all(&open_store(&path));
    assert!(compaction_events(&events).is_empty(), "nothing to compact");
    assert_eq!(provider.requests().len(), 1);
}

#[test]
fn zero_turns_automatic_compaction_off() {
    let (path, old) = seeded_log("compact-off");
    let provider = run_turn(&path, 0, vec![text("done")], "go");
    let events = read_all(&open_store(&path));
    assert!(
        compaction_events(&events).is_empty(),
        "threshold 0 must not compact"
    );
    let requests = provider.requests();
    let all: String = step_request(&requests)
        .messages
        .iter()
        .map(|m| m.content.clone())
        .collect();
    assert!(all.contains("OLD-MARKER-1"));
    assert!(!old.is_empty());
}

#[test]
fn a_token_budget_compacts_without_a_byte_threshold() {
    let (path, _old) = seeded_log("compact-tokens");
    // The seeded history is ~4k ASCII bytes, well under any normal byte cap;
    // 1000 estimated tokens is enough to force the token path, and the byte
    // threshold is zero so only the estimator can have caused this.
    let provider = run_turn_tokens(
        &path,
        1_000,
        vec![text("SUMMARY-TOKENS"), text("done")],
        "go",
    );
    let events = read_all(&open_store(&path));
    assert_eq!(
        compaction_events(&events)
            .iter()
            .map(|event| event.typ.as_str())
            .collect::<Vec<_>>(),
        vec!["compaction/start", "compaction/summary", "compaction/end"],
        "token budget did not produce a compaction transaction"
    );
    let all: String = step_request(&provider.requests())
        .messages
        .iter()
        .map(|message| message.content.clone())
        .collect();
    assert!(all.contains("SUMMARY-TOKENS"), "{all}");
}

#[test]
fn a_failing_summarizer_leaves_the_history_visible() {
    let (path, _old) = seeded_log("compact-fail");
    // An empty summary is a failure, not a replacement: the round is recorded as
    // a failed transaction and the turn still runs on the original history.
    let provider = run_turn(&path, 10_000, vec![text(""), text("done")], "go");

    let events = read_all(&open_store(&path));
    let kinds: Vec<&str> = compaction_events(&events)
        .iter()
        .map(|e| e.typ.as_str())
        .collect();
    assert_eq!(
        kinds,
        vec![
            "compaction/start",
            "compaction/summary-error",
            "compaction/end"
        ],
        "failed compaction was {kinds:?}"
    );
    let end = events
        .iter()
        .find(|e| e.typ == EventType::COMPACTION_END.as_str())
        .expect("end event");
    assert_eq!(
        end.payload
            .as_ref()
            .and_then(|p| p.get("ok"))
            .and_then(|v| v.as_bool()),
        Some(false)
    );
    let requests = provider.requests();
    let all: String = step_request(&requests)
        .messages
        .iter()
        .map(|m| m.content.clone())
        .collect();
    assert!(
        all.contains("OLD-MARKER-1"),
        "a failed summary must not hide records"
    );
}
