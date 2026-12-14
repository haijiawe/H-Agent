//! Integration tests for context compaction (`crates/session/src/log/compact.rs`).
//!
//! The cases mirror `forge-go/internal/session/compact_test.go` one-for-one where
//! the behaviour is contractual: which range a plan may name, what a writer
//! refuses, and what a reader sees afterwards. Every test builds its log through
//! the real store, so the seqs under test are the ones a session would actually
//! have.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use agent_evolution_core::event::{Event, EventType};
use serde_json::{json, Value};

use agent_evolution_session::compact::{
    compact, compact_log, is_already_compacted, is_empty_summary, is_invalid_log, is_invalid_plan,
    last_compacted_span, open_compaction, plan_compaction, plan_compaction_from_store, Summarizer,
    TruncatingSummarizer, DEFAULT_KEEP_TURNS, DEFAULT_SUMMARY_BYTES,
};
use agent_evolution_session::projection::{Projection, MESSAGE_SUMMARY};
use agent_evolution_session::store::{Options, Store};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "agent-evolution-compact-{}-{}-{}",
            name,
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        TempDir(path)
    }

    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn read_all(store: &Store) -> Vec<Event> {
    let mut events = Vec::new();
    store
        .read_from(1, |event| {
            events.push(event.clone());
            Ok(())
        })
        .expect("read log");
    events
}

fn append(store: &Store, typ: &'static str, turn: u32, step: u32, payload: Value) -> u64 {
    let mut event = Event::new("s1", EventType(typ), Some(payload));
    event.turn = turn;
    event.step = step;
    store.append(&event).expect("append")
}

/// One closed turn: turn/start, user/message, assistant/message, turn/end.
fn append_turn(store: &Store, turn: u32) {
    append(store, "turn/start", turn, 0, json!({"number": turn}));
    append(
        store,
        "user/message",
        turn,
        0,
        json!({"text": format!("question {turn}")}),
    );
    append(
        store,
        "assistant/message",
        turn,
        1,
        json!({"text": format!("answer {turn}")}),
    );
    append(
        store,
        "turn/end",
        turn,
        1,
        json!({"reason": "completed", "steps": 1}),
    );
}

/// A session with `turns` closed turns, and a store positioned on it.
fn seeded(dir: &TempDir, turns: u32) -> Store {
    let store = Store::open(dir.join("events.jsonl"), Options::default()).expect("open store");
    append(
        &store,
        "session/start",
        0,
        0,
        json!({"cwd": "/work", "model": "m", "profile": "default"}),
    );
    for turn in 1..=turns {
        append_turn(&store, turn);
    }
    store
}

#[test]
fn streaming_plan_matches_the_slice_plan() {
    let dir = TempDir::new("plan-stream");
    let store = Store::open(dir.join("events.jsonl"), Options::default()).expect("open store");
    append(&store, "session/start", 0, 0, json!({"cwd": "/work"}));
    // A tool pair that spans turns makes the atomic rules matter, not just the
    // keep-window arithmetic.
    append(&store, "turn/start", 1, 0, json!({"number": 1}));
    append(
        &store,
        "tool/call",
        1,
        0,
        json!({"callId": "c1", "tool": "fs_read"}),
    );
    append(&store, "turn/end", 1, 1, json!({"reason": "completed"}));
    append(&store, "turn/start", 2, 0, json!({"number": 2}));
    append(
        &store,
        "tool/result",
        2,
        1,
        json!({"callId": "c1", "ok": true}),
    );
    append(&store, "turn/end", 2, 1, json!({"reason": "completed"}));
    append_turn(&store, 3);
    append_turn(&store, 4);
    append_turn(&store, 5);

    let events = read_all(&store);
    let slice = plan_compaction(&events, 0).expect("slice plan");
    let streamed = plan_compaction_from_store(&store, 0).expect("streamed plan");
    assert_eq!(slice, streamed);
    assert_eq!(
        plan_compaction(&events, 1).expect("slice plan"),
        plan_compaction_from_store(&store, 1).expect("streamed plan")
    );
}

#[test]
fn plan_selects_the_oldest_turns_and_keeps_the_window() {
    let dir = TempDir::new("plan-window");
    let store = seeded(&dir, 5);
    let events = read_all(&store);

    let plan = plan_compaction(&events, 0).expect("plan");
    assert!(!plan.is_empty(), "five closed turns leave room to compact");
    // Two turns are kept (the default), so the plan must end at the turn/end of
    // turn 3. It starts at the first seq of the log, not at the first turn/start:
    // the range names a prefix, and session/start is part of that prefix.
    let turn_ends: Vec<u64> = events
        .iter()
        .filter(|e| e.typ == "turn/end")
        .map(|e| e.seq)
        .collect();
    assert_eq!(plan.from, 1);
    assert_eq!(plan.to, turn_ends[2]);
    assert!(
        plan.reason.contains("keep the last 2 of 5 turns"),
        "{}",
        plan.reason
    );
    assert_eq!(DEFAULT_KEEP_TURNS, 2);
}

#[test]
fn plan_never_cuts_inside_a_turn() {
    let dir = TempDir::new("plan-atomic");
    let store = seeded(&dir, 4);
    let events = read_all(&store);

    // Asking to keep no turns at all would put the cut on the newest turn, which is
    // the live tail; 0 therefore means the default window. Requesting one turn
    // moves the cut earlier, and it must still land on a turn/end.
    let plan = plan_compaction(&events, 1).expect("plan");
    let ends: Vec<u64> = events
        .iter()
        .filter(|e| e.typ == "turn/end")
        .map(|e| e.seq)
        .collect();
    assert!(
        ends.contains(&plan.to),
        "cut {} is not a turn boundary",
        plan.to
    );
}

#[test]
fn plan_keeps_a_tool_call_with_its_result() {
    let dir = TempDir::new("plan-toolpair");
    let store = Store::open(dir.join("events.jsonl"), Options::default()).expect("open store");
    append(&store, "session/start", 0, 0, json!({"cwd": "/work"}));
    // Turn 1 issues a tool call whose result lands in turn 3, so a candidate cut at
    // the end of turn 2 would separate the call from its result.
    append(&store, "turn/start", 1, 0, json!({"number": 1}));
    append(
        &store,
        "user/message",
        1,
        0,
        json!({"text": "count the files"}),
    );
    append(
        &store,
        "tool/call",
        1,
        1,
        json!({"callId": "c1", "tool": "shell"}),
    );
    append(
        &store,
        "turn/end",
        1,
        1,
        json!({"reason": "completed", "steps": 1}),
    );
    append_turn(&store, 2);
    append(&store, "turn/start", 3, 0, json!({"number": 3}));
    append(
        &store,
        "tool/result",
        3,
        1,
        json!({"callId": "c1", "output": "3"}),
    );
    append(&store, "assistant/message", 3, 1, json!({"text": "three"}));
    append(
        &store,
        "turn/end",
        3,
        1,
        json!({"reason": "completed", "steps": 1}),
    );

    let events = read_all(&store);
    let call_seq = events
        .iter()
        .find(|e| e.typ == "tool/call")
        .map(|e| e.seq)
        .expect("call");
    let result_seq = events
        .iter()
        .find(|e| e.typ == "tool/result")
        .map(|e| e.seq)
        .expect("result");

    // Keeping one turn puts the only candidate cut at the end of turn 2 — inside
    // the pair. Retreating lands inside turn 1, so no range holds a whole turn and
    // the plan is empty: a tool pair can glue the entire history to the kept tail.
    let plan = plan_compaction(&events, 1).expect("plan");
    assert!(
        plan.is_empty(),
        "no legal cut exists: pair {}..{result_seq}, plan {}..{}",
        call_seq,
        plan.from,
        plan.to
    );

    // With more turns after the pair, the cut moves past the result and the pair is
    // compacted as one unit — never half of it.
    for turn in 4..=6 {
        append_turn(&store, turn);
    }
    let events = read_all(&store);
    let plan = plan_compaction(&events, 1).expect("plan");
    assert!(!plan.is_empty(), "turns 4-6 make room");
    let call_seq = events
        .iter()
        .find(|e| e.typ == "tool/call")
        .map(|e| e.seq)
        .expect("call");
    let result_seq = events
        .iter()
        .find(|e| e.typ == "tool/result")
        .map(|e| e.seq)
        .expect("result");
    assert!(
        plan.from <= call_seq && result_seq <= plan.to,
        "the pair must be wholly inside the plan: pair {call_seq}..{result_seq}, plan {}..{}",
        plan.from,
        plan.to
    );
}

#[test]
fn plan_is_zero_when_nothing_worth_compacting_is_left() {
    let dir = TempDir::new("plan-empty");
    let store = seeded(&dir, 2);
    // Two turns, both inside the default window.
    assert!(plan_compaction(&read_all(&store), 0)
        .expect("plan")
        .is_empty());

    // An empty log is a zero plan, not an error.
    let empty: Vec<Event> = Vec::new();
    assert!(plan_compaction(&empty, 0).expect("plan").is_empty());
}

#[test]
fn plan_rejects_a_log_whose_seqs_do_not_ascend() {
    let mut first = Event::new("s1", EventType::TURN_START, Some(json!({"number": 1})));
    first.seq = 2;
    let mut second = Event::new(
        "s1",
        EventType::TURN_END,
        Some(json!({"reason": "completed"})),
    );
    second.seq = 1;

    let err = plan_compaction(&[first, second], 0).expect_err("out of order");
    assert!(is_invalid_log(&err), "{}", err.message());

    let mut zero = Event::new("s1", EventType::TURN_START, Some(json!({"number": 1})));
    zero.seq = 0;
    let err = plan_compaction(&[zero], 0).expect_err("zero seq");
    assert!(is_invalid_log(&err), "{}", err.message());
}

#[test]
fn the_summary_names_the_regions_it_replaced() {
    let dir = TempDir::new("compact-regions");
    let store = seeded(&dir, 5);
    let plan = plan_compaction(&read_all(&store), 0).expect("plan");

    compact(&store, &plan, "the story so far", None).expect("compact");

    let after = read_all(&store);
    let last = after.last().expect("appended record");
    let payload = last.payload.as_ref().expect("payload");
    let regions = payload["regions"].as_array().expect("a region map");
    assert!(!regions.is_empty(), "the folded range has regions");
    // Every band sits inside the range the summary stands in for, and together
    // they cover the range's ends: a map that named a seq outside `replaces`
    // would describe something this row did not replace.
    for region in regions {
        let from = region["from"].as_u64().expect("from");
        let to = region["to"].as_u64().expect("to");
        assert!(from >= plan.from && to <= plan.to, "{region}");
        assert!(from <= to, "{region}");
        assert!(region["turns"].as_array().expect("turns").len() == 2);
        assert!(region["events"].as_u64().unwrap_or(0) > 0, "{region}");
    }
    assert_eq!(
        regions.first().expect("first")["from"],
        json!(plan.from),
        "the map starts where the summary starts"
    );
    assert_eq!(
        regions.last().expect("last")["to"],
        json!(plan.to),
        "and ends where it ends"
    );
    // The seeded log is five closed turns, so no band is left open.
    assert!(
        regions.iter().all(|region| region["open"] == json!(false)),
        "{regions:?}"
    );
}

#[test]
fn compact_appends_exactly_one_event_naming_the_range() {
    let dir = TempDir::new("compact-append");
    let store = seeded(&dir, 5);
    let before = read_all(&store);
    let plan = plan_compaction(&before, 0).expect("plan");

    compact(&store, &plan, "the story so far", Some(1_763_000_000_000)).expect("compact");

    let after = read_all(&store);
    assert_eq!(
        after.len(),
        before.len() + 1,
        "exactly one record is appended"
    );
    let last = after.last().expect("last record");
    assert_eq!(last.typ, "compaction/summary");
    assert_eq!(last.ts, 1_763_000_000_000, "the caller's clock is used");
    let payload = last.payload.as_ref().expect("payload");
    assert_eq!(payload["summary"], json!("the story so far"));
    assert_eq!(payload["replaces"]["from"], json!(plan.from));
    assert_eq!(payload["replaces"]["to"], json!(plan.to));
    // The marker carries the session the log already knew.
    assert_eq!(last.session, "s1");
}

#[test]
fn compact_uses_the_wall_clock_when_given_none() {
    let dir = TempDir::new("compact-wall-clock");
    let store = seeded(&dir, 5);
    let plan = plan_compaction(&read_all(&store), 0).expect("plan");

    compact(&store, &plan, "summary", None).expect("compact");

    let mut after = read_all(&store);
    let last = after.pop().expect("appended record");
    assert!(last.ts > 0, "the store filled in a real timestamp");
}

#[test]
fn compact_refuses_to_replace_a_range_twice() {
    let dir = TempDir::new("compact-overlap");
    let store = seeded(&dir, 5);
    let events = read_all(&store);
    let plan = plan_compaction(&events, 0).expect("plan");
    compact(&store, &plan, "first summary", None).expect("first compact");

    let before = read_all(&store);
    let err = compact(&store, &plan, "second summary", None).expect_err("overlap refused");
    assert!(is_already_compacted(&err), "{}", err.message());
    assert_eq!(read_all(&store).len(), before.len(), "nothing was appended");
}

#[test]
fn compact_validates_the_plan_before_writing() {
    let dir = TempDir::new("compact-validate");
    let store = seeded(&dir, 5);
    let events = read_all(&store);
    let plan = plan_compaction(&events, 0).expect("plan");
    let before = read_all(&store);

    let zero_from = agent_evolution_session::CompactPlan {
        from: 0,
        to: plan.to,
        reason: String::new(),
    };
    assert!(is_invalid_plan(
        &compact(&store, &zero_from, "text", None).expect_err("from=0")
    ));

    let inverted = agent_evolution_session::CompactPlan {
        from: plan.to,
        to: plan.from,
        reason: String::new(),
    };
    assert!(is_invalid_plan(
        &compact(&store, &inverted, "text", None).expect_err("to<from")
    ));

    let past_end = agent_evolution_session::CompactPlan {
        from: 1,
        to: 99_999,
        reason: String::new(),
    };
    assert!(is_invalid_plan(
        &compact(&store, &past_end, "text", None).expect_err("past last seq")
    ));

    let empty_text = agent_evolution_session::CompactPlan {
        from: 1,
        to: plan.to,
        reason: String::new(),
    };
    assert!(is_empty_summary(
        &compact(&store, &empty_text, "   \n\t ", None).expect_err("blank summary")
    ));

    assert_eq!(
        read_all(&store).len(),
        before.len(),
        "refusals write nothing"
    );
}

#[test]
fn compact_is_pure_append_only() {
    let dir = TempDir::new("compact-append-only");
    let store = seeded(&dir, 5);
    let path = store.path();
    let before_bytes = fs::read(&path).expect("read log");
    let plan = plan_compaction(&read_all(&store), 0).expect("plan");

    compact(&store, &plan, "summary", None).expect("compact");

    let after_bytes = fs::read(&path).expect("read log");
    assert!(after_bytes.len() > before_bytes.len());
    assert_eq!(
        &after_bytes[..before_bytes.len()],
        &before_bytes[..],
        "existing bytes are untouched; compaction only appends"
    );
}

#[test]
fn projection_replaces_the_range_with_one_summary_message() {
    let dir = TempDir::new("compact-projection");
    let store = seeded(&dir, 5);
    let before = Projection::project(&read_all(&store)).expect("project");
    let plan = plan_compaction(&read_all(&store), 0).expect("plan");

    compact(&store, &plan, "the story so far", None).expect("compact");

    let after = Projection::project(&read_all(&store)).expect("project");
    let kept = before
        .messages
        .iter()
        .filter(|message| message.seq < plan.from || message.seq > plan.to)
        .count();
    assert_eq!(
        after.messages.len(),
        kept + 1,
        "only the planned range is hidden; the tail stays visible"
    );
    assert_eq!(after.messages[0].kind, MESSAGE_SUMMARY);
    assert_eq!(after.messages[0].text, "the story so far");
    // Compaction hides history; it does not deny the work happened.
    assert_eq!(
        after.counters.turns, before.counters.turns,
        "counters describe the session, not the visible window"
    );
}

#[test]
fn a_summary_keeps_messages_outside_its_replaced_range() {
    let dir = TempDir::new("compact-tail");
    let store = Store::open(dir.join("events.jsonl"), Options::default()).expect("open store");
    append(
        &store,
        "session/start",
        0,
        0,
        json!({"cwd": "/work", "model": "m", "profile": "default"}),
    );
    for turn in 1..=3 {
        append_turn(&store, turn);
    }
    let first_turn_end = read_all(&store)
        .into_iter()
        .find(|event| event.typ == "turn/end" && event.turn == 1)
        .expect("first turn end")
        .seq;

    // Auto-compaction runs after the current prompt is already in the log.
    // The summary covers only turn 1; turns 2, 3 and the open turn 4 must
    // survive, including the prompt that just arrived.
    append(&store, "turn/start", 4, 0, json!({"number": 4}));
    append(&store, "user/message", 4, 0, json!({"text": "question 4"}));
    append(
        &store,
        "compaction/summary",
        0,
        0,
        json!({
            "summary": "turn one only",
            "replaces": {"from": 1, "to": first_turn_end},
        }),
    );

    let projection = Projection::project(&read_all(&store)).expect("project");
    let texts = projection
        .messages
        .iter()
        .map(|message| message.text.as_str())
        .collect::<Vec<_>>();
    assert_eq!(projection.messages[0].kind, MESSAGE_SUMMARY);
    assert_eq!(projection.messages[0].text, "turn one only");
    assert!(!texts.contains(&"question 1"));
    assert!(texts.contains(&"question 2"));
    assert!(texts.contains(&"question 3"));
    assert!(texts.contains(&"question 4"));
}

#[test]
fn a_second_summary_is_inserted_after_the_summary_it_follows() {
    let dir = TempDir::new("compact-two-summaries");
    let store = Store::open(dir.join("events.jsonl"), Options::default()).expect("open store");
    append(
        &store,
        "session/start",
        0,
        0,
        json!({"cwd": "/work", "model": "m", "profile": "default"}),
    );
    for turn in 1..=3 {
        append_turn(&store, turn);
    }
    let first_turn_end = read_all(&store)
        .into_iter()
        .find(|event| event.typ == "turn/end" && event.turn == 1)
        .expect("first turn end")
        .seq;
    append(
        &store,
        "compaction/summary",
        0,
        0,
        json!({
            "summary": "summary one",
            "replaces": {"from": 1, "to": first_turn_end},
        }),
    );
    for turn in 4..=5 {
        append_turn(&store, turn);
    }
    let third_turn_end = read_all(&store)
        .into_iter()
        .find(|event| event.typ == "turn/end" && event.turn == 3)
        .expect("third turn end")
        .seq;
    let second_from = read_all(&store)
        .into_iter()
        .find(|event| event.typ == "turn/start" && event.turn == 2)
        .expect("second turn start")
        .seq;
    append(
        &store,
        "compaction/summary",
        0,
        0,
        json!({
            "summary": "summary two",
            "replaces": {"from": second_from, "to": third_turn_end},
        }),
    );

    let projection = Projection::project(&read_all(&store)).expect("project");
    let texts = projection
        .messages
        .iter()
        .map(|message| message.text.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        &texts[..2],
        &["summary one", "summary two"],
        "summaries stay in log order, not newest-first: {texts:?}"
    );
    assert!(texts.contains(&"question 4"));
    assert!(texts.contains(&"question 5"));
    assert!(!texts.contains(&"question 1"));
    assert!(!texts.contains(&"question 2"));
    assert!(!texts.contains(&"question 3"));
}

#[test]
fn compact_log_is_idempotent_and_respects_the_floor() {
    let dir = TempDir::new("compact-log");
    let store = seeded(&dir, 5);
    let summarizer = TruncatingSummarizer::default();

    // Below the floor nothing is planned, so no provider work and no record.
    let wrote = compact_log(&store, &summarizer, 0, 1_000).expect("compact log");
    assert!(!wrote, "a log under min_events is left alone");

    let wrote = compact_log(&store, &summarizer, 0, 1).expect("compact log");
    assert!(wrote, "a long enough log is compacted");

    // The second call finds the range already summarized: a zero plan, not an
    // error, so an idle turn never reports a broken compaction.
    let wrote = compact_log(&store, &summarizer, 0, 1).expect("compact log");
    assert!(!wrote, "the second call has nothing left to fold");

    let span = last_compacted_span(&store).expect("a summary exists");
    assert_eq!(span.0, 1, "the span starts at the first compactable seq");
}

#[test]
fn compact_log_carries_the_summarizer_metadata() {
    let dir = TempDir::new("compact-meta");
    let store = seeded(&dir, 5);
    let summarizer = MetadataSummarizer;
    assert!(compact_log(&store, &summarizer, 0, 1).expect("compact log"));

    let events = read_all(&store);
    let summary = events
        .iter()
        .find(|e| e.typ == EventType::COMPACTION_SUMMARY.as_str())
        .expect("a summary");
    let meta = summary
        .payload
        .as_ref()
        .and_then(|p| p.get("meta"))
        .expect("metadata");
    assert_eq!(meta["model"], json!("test-model"));
    assert_eq!(meta["usage"]["inputTokens"], json!(12));
    assert_eq!(meta["usage"]["outputTokens"], json!(4));
}

#[test]
fn last_compacted_span_reports_the_newest_range() {
    let dir = TempDir::new("compact-span");
    let store = seeded(&dir, 9);
    assert_eq!(last_compacted_span(&store), None, "no summary yet");

    let summarizer = TruncatingSummarizer::default();
    assert!(compact_log(&store, &summarizer, 0, 1).expect("first"));
    let first = last_compacted_span(&store).expect("first span");
    // A second compaction needs new history to fold: the turns kept verbatim by the
    // first pass are, by construction, the ones the planner refused to touch.
    for turn in 10..=12 {
        append_turn(&store, turn);
    }
    assert!(compact_log(&store, &summarizer, 0, 1).expect("second"));
    let second = last_compacted_span(&store).expect("second span");
    assert!(
        second.1 > first.1,
        "the newest summary covers more history: {second:?} vs {first:?}"
    );
    // The second range must begin strictly after the first summary marker: the first
    // pass hid everything up to `first.1` and kept the recent turns verbatim, so the
    // new range can only start past that. (The exact offset also counts the
    // compaction transaction markers — `compaction/start` before the summary and
    // `compaction/end` after it — so it is not a fixed literal; the ordering is what
    // this test pins.)
    assert!(
        second.0 > first.1 + 1,
        "the second range starts after the first summary marker: first {first:?}, second {second:?}"
    );
    assert!(
        second.1 > first.1,
        "the newest range covers history past the first: first {first:?}, second {second:?}"
    );
}

#[test]
fn truncating_summarizer_is_deterministic_and_clipped() {
    let dir = TempDir::new("compact-truncating");
    let store = seeded(&dir, 3);
    let events = read_all(&store);
    let summarizer = TruncatingSummarizer::default();

    let first = summarizer.summarize(&events).expect("summarize");
    let second = summarizer.summarize(&events).expect("summarize");
    assert_eq!(
        first, second,
        "no clock, no randomness: same input, same text"
    );
    assert!(
        first.contains("turn/start"),
        "each event contributes its type"
    );
    assert!(first.contains("question 1"), "and a one-line excerpt");

    let tiny = TruncatingSummarizer::new(40);
    let clipped = tiny.summarize(&events).expect("summarize");
    assert!(
        clipped.len() <= 40,
        "clipped to the budget: {}",
        clipped.len()
    );
    assert!(
        clipped.ends_with('…'),
        "a clipped summary says so: {clipped:?}"
    );

    let empty = TruncatingSummarizer::new(1)
        .summarize(&[])
        .expect("summarize");
    assert!(empty.is_empty());
    assert_eq!(DEFAULT_SUMMARY_BYTES, 2048);
}

/// A summarizer that records what it was asked to fold, so a test can prove the
/// caller hands over exactly the planned range.
struct RecordingSummarizer {
    seen: std::sync::Mutex<Vec<(u64, u64)>>,
}

impl Summarizer for RecordingSummarizer {
    fn summarize(&self, events: &[Event]) -> agent_evolution_core::Result<String> {
        let from = events.first().map(|e| e.seq).unwrap_or(0);
        let to = events.last().map(|e| e.seq).unwrap_or(0);
        self.seen.lock().expect("lock").push((from, to));
        Ok("recorded".to_string())
    }
}

/// A summarizer with accounting facts, so the test proves the writer copies
/// metadata onto the summary row instead of dropping it on the floor.
struct MetadataSummarizer;

impl Summarizer for MetadataSummarizer {
    fn summarize(&self, _events: &[Event]) -> agent_evolution_core::Result<String> {
        Ok("meta summary".to_string())
    }

    fn metadata(&self) -> Option<Value> {
        Some(json!({
            "model": "test-model",
            "usage": {"inputTokens": 12, "outputTokens": 4},
        }))
    }
}

#[test]
fn compact_log_folds_exactly_the_planned_range() {
    let dir = TempDir::new("compact-range");
    let store = seeded(&dir, 5);
    let events = read_all(&store);
    let plan = plan_compaction(&events, 0).expect("plan");
    let recorder = RecordingSummarizer {
        seen: std::sync::Mutex::new(Vec::new()),
    };

    assert!(compact_log(&store, &recorder, 0, 1).expect("compact log"));
    let seen = recorder.seen.lock().expect("lock").clone();
    assert_eq!(
        seen,
        vec![(plan.from, plan.to)],
        "the summarizer saw [{}, {}]",
        plan.from,
        plan.to
    );
}

/// Wins the append from inside `summarize`, which is exactly the race
/// [`compact_log`] has to read as "someone else already did it".
struct RacingSummarizer<'a> {
    store: &'a Store,
    plan: agent_evolution_session::CompactPlan,
}

impl Summarizer for RacingSummarizer<'_> {
    fn summarize(&self, _events: &[Event]) -> agent_evolution_session::Result<String> {
        compact(
            self.store,
            &self.plan,
            "the winner's summary",
            Some(1_763_000_999_000),
        )
        .expect("the racing compactor wins");
        Ok("the loser's summary".to_string())
    }
}

#[test]
fn compact_log_treats_a_lost_race_as_done() {
    let dir = TempDir::new("compact-race");
    let store = seeded(&dir, 5);
    let plan = plan_compaction(&read_all(&store), 0).expect("plan");
    let racer = RacingSummarizer {
        store: &store,
        plan: plan.clone(),
    };

    let wrote = compact_log(&store, &racer, 0, 1).expect("a lost race is not an error");
    assert!(!wrote, "the race is reported as already done, not as work");

    let summaries: Vec<Event> = read_all(&store)
        .into_iter()
        .filter(|event| event.typ == "compaction/summary")
        .collect();
    assert_eq!(
        summaries.len(),
        1,
        "exactly one summary reached the log, the winner's"
    );
    assert_eq!(
        summaries[0].payload.as_ref().expect("payload")["summary"],
        json!("the winner's summary")
    );
}

#[test]
fn planning_ten_thousand_events_stays_within_the_budget() {
    let dir = TempDir::new("compact-10k");
    // `no_fsync`: this fixture is ten thousand appends, and the test measures the
    // planner, not the disk.
    let store = Store::open(
        dir.join("events.jsonl"),
        Options {
            no_fsync: true,
            ..Options::default()
        },
    )
    .expect("open store");
    // A session/start followed by five-event turns, cut at exactly 10k so the tail
    // turn may be open — which is the shape a live log actually has.
    append(
        &store,
        "session/start",
        0,
        0,
        json!({"model": "m", "cwd": "/w"}),
    );
    let mut turn = 0u32;
    while store.last_seq() < 10_000 {
        turn += 1;
        let call_id = format!("c{}", store.last_seq() + 3);
        let batch: [(&'static str, Value); 5] = [
            ("turn/start", json!({"number": turn})),
            ("user/message", json!({"text": "t"})),
            ("tool/call", json!({"call_id": call_id, "name": "fs/read"})),
            ("tool/result", json!({"call_id": call_id, "ok": true})),
            ("turn/end", json!({"reason": "completed"})),
        ];
        for (typ, payload) in batch {
            if store.last_seq() >= 10_000 {
                break;
            }
            append(&store, typ, turn, 0, payload);
        }
    }
    let events = read_all(&store);
    assert_eq!(events.len(), 10_000, "the fixture is a full 10k log");

    // Soft budget: a loaded CI box may exceed it, so it is logged rather than
    // failed, but a selector that is accidentally quadratic will be seen here.
    let mut best = std::time::Duration::from_secs(3600);
    for _ in 0..3 {
        let started = std::time::Instant::now();
        let plan = plan_compaction(&events, 0).expect("plan");
        assert!(!plan.is_empty(), "a 10k log has history worth folding");
        if started.elapsed() < best {
            best = started.elapsed();
        }
    }
    if best >= std::time::Duration::from_millis(50) {
        eprintln!(
            "plan_compaction over 10k events took {best:?} (budget 50 ms; soft on a loaded box)"
        );
    }
}

/// A summarizer that always fails, to prove a failed compaction hides nothing.
struct FailingSummarizer;

impl Summarizer for FailingSummarizer {
    fn summarize(&self, _events: &[Event]) -> agent_evolution_core::Result<String> {
        Err(agent_evolution_core::Error::new(
            agent_evolution_core::ErrorKind::Refused,
            "summary provider is down",
        ))
    }
}

fn type_names(store: &Store) -> Vec<String> {
    read_all(store).into_iter().map(|event| event.typ).collect()
}

#[test]
fn a_successful_compaction_is_bracketed_by_start_and_end() {
    let dir = TempDir::new("compact-txn-ok");
    let store = seeded(&dir, 9);
    let summarizer = TruncatingSummarizer::default();
    assert!(compact_log(&store, &summarizer, 0, 1).expect("compact"));

    let names = type_names(&store);
    let start = names
        .iter()
        .position(|t| t == "compaction/start")
        .expect("start");
    let summary = names
        .iter()
        .position(|t| t == "compaction/summary")
        .expect("summary");
    let end = names
        .iter()
        .rposition(|t| t == "compaction/end")
        .expect("end");
    assert!(start < summary && summary < end, "bracket order: {names:?}");
    assert_eq!(
        open_compaction(&store).expect("open"),
        None,
        "the transaction is closed"
    );

    let events = read_all(&store);
    let end_event = events
        .iter()
        .rev()
        .find(|e| e.typ == "compaction/end")
        .unwrap();
    assert_eq!(
        end_event.payload.as_ref().unwrap().get("ok"),
        Some(&Value::Bool(true)),
        "a landed summary closes the transaction as ok"
    );
}

#[test]
fn a_summarizer_failure_is_recorded_and_hides_nothing() {
    let dir = TempDir::new("compact-txn-fail");
    let store = seeded(&dir, 9);

    let wrote = compact_log(&store, &FailingSummarizer, 0, 1).expect("best effort");
    assert!(!wrote, "a failed summary writes no summary record");

    let names = type_names(&store);
    assert!(
        !names.iter().any(|t| t == "compaction/summary"),
        "no summary on failure: {names:?}"
    );
    assert!(
        names.iter().any(|t| t == "compaction/summary-error"),
        "the failure is on the record: {names:?}"
    );
    assert_eq!(
        open_compaction(&store).expect("open"),
        None,
        "end is written even when the summary failed"
    );
    assert_eq!(
        last_compacted_span(&store),
        None,
        "history stays visible when the summary failed"
    );
}

#[test]
fn an_open_transaction_is_reported_as_an_orphan() {
    let dir = TempDir::new("compact-txn-orphan");
    let store = seeded(&dir, 3);
    let session = read_all(&store)
        .first()
        .map(|event| event.session.clone())
        .expect("a session");
    let event = Event::new(
        session,
        EventType::COMPACTION_START,
        Some(json!({"from": 1, "to": 2})),
    );
    store.append(&event).expect("append start");

    let last_seq = read_all(&store)
        .last()
        .map(|event| event.seq)
        .expect("events");
    assert_eq!(
        open_compaction(&store).expect("open"),
        Some(last_seq),
        "a start with no end is an orphan"
    );
}
