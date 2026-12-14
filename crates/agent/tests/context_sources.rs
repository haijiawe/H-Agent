//! What the prompt carries besides the conversation: the clock, and the files
//! the user named with `@path`.
//!
//! Two things have to hold for this to be a feature rather than a decoration:
//! the block reaches the request the model actually receives, and a reference
//! that could not be honoured says so instead of vanishing. Both are asserted
//! here, and the inert case is asserted too — an operator who never opted in
//! must get the request this crate sent before the seam existed.

mod common;

use std::path::PathBuf;
use std::sync::Arc;

use agent_evolution_agent::{Agent, Options};
use agent_evolution_context::sources::Limits;
use agent_evolution_llm::{Delta, Request};

use common::{open_store, temp_log, Response, ScriptedProvider};

const MODEL: &str = "fake-model";
const SESSION: &str = "s_sources";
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

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "agent-evolution-sources-turn-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");
    dir
}

/// Runs one turn and returns the request the model received.
fn run(context: Option<Limits>, workspace: &str, prompt: &str) -> Request {
    let path = temp_log("sources-turn");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![final_text("done")]));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, workspace);
    opt.system = SYSTEM.into();
    opt.sources = context;
    // A fixed clock, so the time line is a fact of this test rather than the day
    // the suite happens to run.
    opt.clock = Arc::new(|| 1_797_206_400_000);
    let agent = Agent::new(opt).expect("new agent");
    let (_result, error) = agent.run(prompt);
    assert!(error.is_none(), "turn failed: {error:?}");
    let requests = provider.requests();
    assert_eq!(requests.len(), 1, "one step was expected: {requests:?}");
    requests[0].clone()
}

fn carried(request: &Request, needle: &str) -> bool {
    request
        .messages
        .iter()
        .any(|message| message.content.contains(needle))
}

#[test]
fn a_reference_in_the_users_message_reaches_the_request_as_data() {
    let workspace = scratch("read");
    std::fs::write(workspace.join("a.txt"), "the answer is 42\n").expect("write");
    let request = run(
        Some(Limits {
            time: true,
            utc_offset_minutes: 480,
            references: true,
            ..Limits::default()
        }),
        &workspace.to_string_lossy(),
        "please use @a.txt",
    );
    assert!(carried(&request, "the answer is 42"), "{request:?}");
    assert!(carried(&request, "<context-file"), "{request:?}");
    // The time line was asked for, and it says which offset it was rendered at.
    assert!(
        carried(&request, "2026-12-14T08:00:00+08:00"),
        "{request:?}"
    );
    std::fs::remove_dir_all(&workspace).expect("cleanup");
}

#[test]
fn a_reference_that_cannot_be_read_is_reported_in_the_request() {
    let workspace = scratch("missing");
    let request = run(
        Some(Limits {
            references: true,
            ..Limits::default()
        }),
        &workspace.to_string_lossy(),
        "please use @not-here.txt",
    );
    assert!(carried(&request, "not_found"), "{request:?}");
    assert!(carried(&request, "@not-here.txt"), "{request:?}");
    std::fs::remove_dir_all(&workspace).expect("cleanup");
}

#[test]
fn a_turn_without_the_switch_carries_nothing_extra() {
    let workspace = scratch("inert");
    std::fs::write(workspace.join("a.txt"), "the answer is 42\n").expect("write");
    let request = run(None, &workspace.to_string_lossy(), "please use @a.txt");
    assert!(!carried(&request, "the answer is 42"), "{request:?}");
    assert!(!carried(&request, "<context-file"), "{request:?}");
    // The user's own message is still there: nothing was dropped, either.
    assert!(carried(&request, "please use @a.txt"), "{request:?}");
    std::fs::remove_dir_all(&workspace).expect("cleanup");
}
