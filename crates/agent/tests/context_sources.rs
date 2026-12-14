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

use agent_evolution_agent::sources_turn::SessionReader;
use agent_evolution_agent::{Agent, Options};
use agent_evolution_context::sources::Limits;
use agent_evolution_llm::{Delta, Request};

use common::{open_store, read_all, temp_log, Response, ScriptedProvider};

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

/// Runs one turn and returns the request the model received, plus the log.
fn run_with_log(
    context: Option<Limits>,
    workspace: &str,
    prompt: &str,
) -> (Request, Vec<agent_evolution_core::Event>) {
    run_with_reader(context, workspace, prompt, None)
}

/// The same turn, with a `session://` reader attached (or not).
fn run_with_reader(
    context: Option<Limits>,
    workspace: &str,
    prompt: &str,
    reader: Option<SessionReader>,
) -> (Request, Vec<agent_evolution_core::Event>) {
    let path = temp_log("sources-turn");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![final_text("done")]));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, workspace);
    opt.system = SYSTEM.into();
    opt.sources = context;
    opt.session_reader = reader;
    // A fixed clock, so the time line is a fact of this test rather than the day
    // the suite happens to run.
    opt.clock = Arc::new(|| 1_797_206_400_000);
    let agent = Agent::new(opt).expect("new agent");
    let (_result, error) = agent.run(prompt);
    assert!(error.is_none(), "turn failed: {error:?}");
    let requests = provider.requests();
    assert_eq!(requests.len(), 1, "one step was expected: {requests:?}");
    (requests[0].clone(), read_all(&open_store(&path)))
}

/// Runs one turn and returns the request the model received.
fn run(context: Option<Limits>, workspace: &str, prompt: &str) -> Request {
    run_with_log(context, workspace, prompt).0
}

/// The `request/context` rows of a log, oldest first.
fn context_rows(events: &[agent_evolution_core::Event]) -> Vec<serde_json::Value> {
    events
        .iter()
        .filter(|event| event.typ == "request/context")
        .filter_map(|event| event.payload.clone())
        .collect()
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

/// The block is not only sent, it is named. Without this row a replay on a
/// machine with a different clock cannot tell the block it would render from the
/// block the model saw.
#[test]
fn the_request_context_row_names_each_segment_and_its_digest() {
    let workspace = scratch("rows");
    std::fs::write(workspace.join("a.txt"), "the answer is 42\n").expect("write");
    let (_request, events) = run_with_log(
        Some(Limits {
            time: true,
            utc_offset_minutes: 480,
            references: true,
            ..Limits::default()
        }),
        &workspace.to_string_lossy(),
        "please use @a.txt",
    );
    let rows = context_rows(&events);
    assert_eq!(rows.len(), 1, "one request, one row: {rows:?}");
    let parts = rows[0]["contextParts"]
        .as_array()
        .unwrap_or_else(|| panic!("contextParts must be an array: {}", rows[0]));
    assert_eq!(parts.len(), 2, "{parts:?}");
    let ids: Vec<&str> = parts
        .iter()
        .filter_map(|part| part["id"].as_str())
        .collect();
    assert!(ids.contains(&"time"), "{ids:?}");
    assert!(ids.contains(&"file:a.txt"), "{ids:?}");
    for part in parts {
        let digest = part["digest"].as_str().unwrap_or_default();
        assert_eq!(digest.len(), 12, "{part}");
        assert!(
            digest.chars().all(|ch| ch.is_ascii_hexdigit()),
            "a digest is hex: {part}"
        );
        assert!(part["bytes"].as_u64().unwrap_or(0) > 0, "{part}");
    }
    // Nothing was refused, so the member stays out rather than being written 0.
    assert!(rows[0].get("contextRefused").is_none(), "{}", rows[0]);
    std::fs::remove_dir_all(&workspace).expect("cleanup");
}

#[test]
fn a_refused_reference_is_counted_on_the_row() {
    let workspace = scratch("rows-missing");
    let (_request, events) = run_with_log(
        Some(Limits {
            references: true,
            ..Limits::default()
        }),
        &workspace.to_string_lossy(),
        "please use @not-here.txt",
    );
    let rows = context_rows(&events);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        rows[0]["contextRefused"],
        serde_json::json!(1),
        "{}",
        rows[0]
    );
    assert!(rows[0].get("contextParts").is_none(), "{}", rows[0]);
    std::fs::remove_dir_all(&workspace).expect("cleanup");
}

/// The digest on the row is the digest of the bytes that were sent, and it is
/// the only thing that can tell two runs apart once the clock has moved: the
/// file segment re-renders to the same value, the time segment does not.
#[test]
fn the_logged_digest_matches_a_re_render_and_the_time_segment_moves() {
    use agent_evolution_context::sources::{render, Need};

    let workspace = scratch("digest");
    std::fs::write(workspace.join("a.txt"), "the answer is 42\n").expect("write");
    let limits = Limits {
        time: true,
        utc_offset_minutes: 480,
        references: true,
        ..Limits::default()
    };
    let prompt = "please use @a.txt";
    let (_request, events) = run_with_log(Some(limits), &workspace.to_string_lossy(), prompt);
    let rows = context_rows(&events);
    let parts = rows[0]["contextParts"].as_array().expect("parts");

    let now = 1_797_206_400_000i64;
    let workspace_text = workspace.to_string_lossy().to_string();
    let need = |now_ms: i64| Need {
        workspace: &workspace_text,
        prompt,
        now_ms,
    };
    let same = render(&need(now), &limits);
    let later = render(&need(now + 1000), &limits);

    let logged = |id: &str| {
        parts
            .iter()
            .find(|part| part["id"] == serde_json::json!(id))
            .map(|part| part["digest"].as_str().unwrap_or_default().to_string())
            .unwrap_or_default()
    };
    let rendered = |rendered: &agent_evolution_context::sources::Rendered, id: &str| {
        rendered
            .segments
            .iter()
            .find(|segment| segment.id == id)
            .map(|segment| segment.digest.clone())
            .unwrap_or_default()
    };

    assert_eq!(logged("file:a.txt"), rendered(&same, "file:a.txt"));
    assert!(!logged("file:a.txt").is_empty());
    assert_eq!(logged("time"), rendered(&same, "time"));
    assert_ne!(
        logged("time"),
        rendered(&later, "time"),
        "a second later is a different block, and the digest has to say so"
    );
    std::fs::remove_dir_all(&workspace).expect("cleanup");
}

/// A session reference is resolved by the reader the host attached, and the text
/// it returns is what the model reads — under a `context-session` element, next
/// to the files, in the one block.
#[test]
fn a_session_reference_is_read_by_the_attached_reader() {
    let workspace = scratch("session-read");
    // One string per call: `id|from|to|cap`. The reader is a closure, so what it
    // was asked for is the only evidence the call happened with real arguments.
    let seen: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    let reader: SessionReader = Arc::new(move |id, from, to, cap| {
        log.lock()
            .expect("seen")
            .push(format!("{id}|{from:?}|{to:?}|{cap}"));
        Ok(format!("[7 user] earlier we said: ship it ({id})"))
    });
    let (_request, events) = run_with_reader(
        Some(Limits {
            session_refs: true,
            ..Limits::default()
        }),
        &workspace.to_string_lossy(),
        "carry on from session://s_prev#6-9",
        Some(reader),
    );
    let rows = context_rows(&events);
    let parts = rows[0]["contextParts"].as_array().expect("parts");
    assert_eq!(
        parts[0]["id"],
        serde_json::json!("session://s_prev#6-9"),
        "{parts:?}"
    );
    let called = seen.lock().expect("seen").clone();
    assert_eq!(called.len(), 1, "{called:?}");
    let cap = agent_evolution_context::sources::DEFAULT_SESSION_BYTES;
    assert_eq!(
        called[0],
        format!("s_prev|Some(6)|Some(9)|{cap}"),
        "the reader is told the id, the range and the cap; it guesses none of them"
    );
    std::fs::remove_dir_all(&workspace).expect("cleanup");
}

/// No reader, no read. The block says so in the model's own words, and the
/// refusal is counted on the row: a reference that silently vanished would look
/// like the session said nothing.
#[test]
fn a_session_reference_without_a_reader_is_refused_by_name() {
    let workspace = scratch("session-none");
    let (request, events) = run_with_reader(
        Some(Limits {
            session_refs: true,
            ..Limits::default()
        }),
        &workspace.to_string_lossy(),
        "carry on from session://s_prev",
        None,
    );
    assert!(carried(&request, "session_unavailable"), "{request:?}");
    assert!(carried(&request, "session://s_prev"), "{request:?}");
    assert!(!carried(&request, "<context-session"), "{request:?}");
    let rows = context_rows(&events);
    assert_eq!(
        rows[0]["contextRefused"],
        serde_json::json!(1),
        "{}",
        rows[0]
    );
    std::fs::remove_dir_all(&workspace).expect("cleanup");
}

/// A range that does not parse is refused before the reader is asked, and a
/// reader that fails is reported with its own sentence — not with a code the
/// loop invented.
#[test]
fn a_bad_range_and_a_failing_reader_both_say_what_happened() {
    let workspace = scratch("session-bad");
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let reader: SessionReader = Arc::new(move |_id, _from, _to, _cap| {
        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Err("that session is 3 GB and was not read".to_string())
    });
    let (request, events) = run_with_reader(
        Some(Limits {
            session_refs: true,
            ..Limits::default()
        }),
        &workspace.to_string_lossy(),
        "compare session://s_prev#9-2 and session://s_big",
        Some(reader),
    );
    assert!(carried(&request, "session_range"), "{request:?}");
    assert!(
        carried(&request, "that session is 3 GB and was not read"),
        "{request:?}"
    );
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "a malformed range never reaches the reader"
    );
    let rows = context_rows(&events);
    assert_eq!(
        rows[0]["contextRefused"],
        serde_json::json!(2),
        "{}",
        rows[0]
    );
    std::fs::remove_dir_all(&workspace).expect("cleanup");
}
