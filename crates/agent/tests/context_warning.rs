//! Before the loop compacts, it says so.
//!
//! The brief asked for a warning the model can act on instead of meeting the
//! summary at a turn boundary with no say in what it took. These cases pin the
//! two halves of that: a request close to the stated budget carries the notice,
//! a request far from it does not, and nothing about the notice reaches the log.

mod common;

use std::path::PathBuf;
use std::sync::Arc;

use agent_evolution_agent::{Agent, ContextBudget, Options};
use agent_evolution_llm::{Delta, Request};

use common::{open_store, read_all, temp_log, Response, ScriptedProvider};

const MODEL: &str = "fake-model";
const SESSION: &str = "s_test";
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

/// A prompt long enough that its request sits at a chosen fraction of a chosen
/// byte budget, so the notice's trigger is arithmetic rather than luck.
const PROMPT_BYTES: usize = 4_000;

fn prompt() -> String {
    let mut text = String::new();
    while text.len() < PROMPT_BYTES {
        text.push_str("some work to remember ");
    }
    text
}

/// Runs one turn with `compact_after_bytes` set and returns the request the model
/// actually received, plus the log written.
fn run(
    path: &PathBuf,
    threshold: usize,
    prompt: &str,
) -> (Request, Vec<agent_evolution_core::Event>) {
    let store = open_store(path);
    let provider = Arc::new(ScriptedProvider::new(vec![final_text("done")]));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    opt.compact_after_bytes = threshold;
    let agent = Agent::new(opt).expect("new agent");
    let (_result, error) = agent.run(prompt);
    assert!(error.is_none(), "turn failed: {:?}", error);
    let requests = provider.requests();
    assert_eq!(requests.len(), 1, "one step was expected: {requests:?}");
    (requests[0].clone(), read_all(&open_store(path)))
}

fn has_warning(request: &Request) -> bool {
    request
        .messages
        .iter()
        .any(|m| m.content.contains("Context pressure"))
}

/// 80% of a stated budget is close enough to mean something: the model is told
/// the older records are about to be replaced and what to do first.
#[test]
fn a_request_near_the_compaction_budget_carries_a_context_notice() {
    let path = temp_log("context-warn");
    // ~4 KB of history against a 4.5 KB budget is ~89% — above the warning line
    // and below the compaction line, which is exactly the gap this notice fills.
    let (request, events) = run(&path, 4_500, &prompt());

    assert!(
        has_warning(&request),
        "no context notice in the request: {:?}",
        request.messages.last().map(|m| m.content.clone())
    );
    // It says what to do before the summary arrives, not merely that a limit exists.
    let note = request
        .messages
        .iter()
        .find(|m| m.content.contains("Context pressure"))
        .expect("the notice")
        .content
        .clone();
    assert!(note.contains("summary"), "the notice was {note:?}");
    assert!(note.contains("checkpoint"), "the notice was {note:?}");
    assert!(
        note.contains('%'),
        "the notice must report how full: {note:?}"
    );

    // The notice is a property of this request, not a fact about the session.
    assert!(
        !events.iter().any(|e| e
            .payload
            .as_ref()
            .is_some_and(|p| p.to_string().contains("Context pressure"))),
        "the notice must not be written to the log"
    );
    // Nothing was compacted: the warning is the whole change.
    assert!(
        !events.iter().any(|e| e.typ.starts_with("compaction/")),
        "the warning must not itself compact"
    );
}

/// A request that is nowhere near the budget stays quiet: a notice on every turn
/// is noise the model learns to skip.
#[test]
fn a_request_far_from_the_budget_carries_no_notice() {
    let path = temp_log("context-quiet");
    let (request, _events) = run(&path, 64_000, &prompt());
    assert!(
        !has_warning(&request),
        "unexpected notice at a sixth of the budget"
    );
}

/// No stated budget means no line to warn against. Inventing one would be
/// reporting a limit nobody set.
#[test]
fn an_unstated_budget_produces_no_notice_even_for_a_large_ask() {
    let path = temp_log("context-unset");
    let (request, _events) = run(&path, 0, &prompt());
    assert!(!has_warning(&request), "a budget of zero is not a budget");
}

/// The token budget is the one the loop compacts against when the operator
/// stated a window, so it is the one the warning must be measured against.
#[test]
fn the_token_budget_is_what_the_notice_is_measured_against() {
    let path = temp_log("context-tokens");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![final_text("done")]));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    // The byte fallback is off, so only the token path can produce a notice.
    opt.compact_after_bytes = 0;
    opt.context = ContextBudget {
        window_tokens: 100_000,
        // ~4 KB of ASCII is ~1.35k estimated tokens; 1.55k is ~87% full — past the
        // warning line, with room below it so no compaction fires.
        compact_at_tokens: 1_550,
        reserve_output_tokens: 0,
        image_tokens: 2_048,
        max_images: 0,
        max_image_bytes: 0,
    };
    let agent = Agent::new(opt).expect("new agent");
    let (_result, error) = agent.run(&prompt());
    assert!(error.is_none(), "turn failed: {:?}", error);
    let requests = provider.requests();
    assert!(
        has_warning(&requests[0]),
        "the token budget did not drive the notice: {:?}",
        requests[0].messages.last().map(|m| m.content.clone())
    );
}
