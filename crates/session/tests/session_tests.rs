//! Integration tests for `h-agent-session`.
//!
//! These tests use the shared oracle under `tests/`: the five event fixtures
//! and the golden projection. Fixtures are copied to a temporary directory
//! so even a writer repair cannot touch the shared oracle.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;

use h_agent_core::event::{parse_log, Event, EventType};
use h_agent_core::json::canonical;
use h_agent_core::ErrorKind;
use serde_json::{json, Value};

use h_agent_session::decision::DecisionWatcher;
use h_agent_session::fork::{fork, ForkOptions};
use h_agent_session::projection::{Projection, TURN_ABORTED};
use h_agent_session::store::{
    read_values_after, read_values_before, visit_values, Options, Store, Tail,
};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "agent-session-{}-{}-{}",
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

fn event(seq: u64, typ: &'static str, turn: u32, step: u32, payload: Value) -> Event {
    let mut event = Event::new("s1", EventType(typ), Some(payload));
    event.seq = seq;
    event.id = format!("evt-{seq:02}");
    event.ts = 1_763_000_000_000 + seq as i64;
    event.turn = turn;
    event.step = step;
    event
}

fn synthetic_events() -> Vec<Event> {
    vec![
        event(
            1,
            "session/start",
            0,
            0,
            json!({"cwd": "/work", "model": "claude-sonnet-4", "profile": "default"}),
        ),
        event(2, "turn/start", 1, 0, json!({})),
        event(3, "user/message", 1, 0, json!({"text": "read notes.txt"})),
        event(
            4,
            "assistant/message",
            1,
            1,
            json!({"text": "Reading notes.txt.", "usage": {"prompt_tokens": 12, "completion_tokens": 5}}),
        ),
        event(
            5,
            "tool/call",
            1,
            1,
            json!({"call_id": "c1", "name": "fs/read", "args": {"path": "notes.txt"}}),
        ),
        event(
            6,
            "tool/result",
            1,
            1,
            json!({"call_id": "c1", "ok": true, "output": "alpha"}),
        ),
        event(
            7,
            "approval/request",
            1,
            0,
            json!({"id": "a1", "call_id": "c2", "kind": "exec", "title": "run shell"}),
        ),
        event(
            8,
            "approval/decision",
            1,
            0,
            json!({"id": "a1", "decision": "approved"}),
        ),
        event(
            9,
            "tool/call",
            1,
            1,
            json!({"call_id": "c2", "name": "shell", "args": {"cmd": "ls"}}),
        ),
        event(
            10,
            "tool/result",
            1,
            1,
            json!({"call_id": "c2", "ok": false, "error": "permission denied", "error_code": "E_EXIT"}),
        ),
        event(11, "turn/end", 1, 0, json!({"reason": "complete"})),
        event(12, "turn/start", 2, 0, json!({})),
        event(13, "user/message", 2, 0, json!({"text": "try again"})),
        event(
            14,
            "tool/call",
            2,
            1,
            json!({"call_id": "c3", "name": "shell", "args": {"cmd": "sleep 30"}}),
        ),
        event(
            15,
            "approval/request",
            2,
            0,
            json!({"id": "a2", "call_id": "c3", "kind": "exec", "title": "run shell", "detail": "long running"}),
        ),
        event(16, "turn/end", 2, 0, json!({"reason": "cancelled"})),
        event(17, "turn/start", 3, 0, json!({})),
        event(
            18,
            "assistant/message",
            3,
            1,
            json!({"text": "partial", "usage": {"prompt_tokens": 3, "completion_tokens": 2}}),
        ),
        event(19, "future/telemetry", 0, 0, json!({"noise": true})),
        event(20, "session/end", 0, 0, json!({"reason": "completed"})),
    ]
}

fn workspace_root() -> PathBuf {
    // CARGO_MANIFEST_DIR is `<workspace>/crates/session`.
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("workspace root")
}

fn copy_fixture(name: &str, dir: &TempDir) -> PathBuf {
    let source = workspace_root().join("tests/fixtures/events/v1").join(name);
    let target = dir.join(name);
    fs::copy(&source, &target).expect("copy fixture");
    target
}

#[test]
fn golden_projection_matches_basic_json_canonically() {
    let projection = Projection::fold(&synthetic_events()).expect("fold synthetic log");
    let produced = canonical(&projection.snapshot()).expect("canonical snapshot");

    let golden_path = workspace_root().join("tests/golden/projection/basic.json");
    let golden_text = fs::read_to_string(&golden_path).expect("read golden");
    let golden: Value = serde_json::from_str(&golden_text).expect("parse golden");
    let expected = canonical(&golden).expect("canonical golden");

    assert_eq!(
        produced, expected,
        "projection differs from {golden_path:?}"
    );
}

#[test]
fn golden_projection_reports_skipped_unknown_type() {
    let projection = Projection::fold(&synthetic_events()).unwrap();
    let snapshot = projection.snapshot();
    assert_eq!(snapshot.counters.skipped, 1);
    assert_eq!(snapshot.counters.duplicates, 0);
}

#[test]
fn fixture_logs_replay_to_expected_shapes() {
    let dir = TempDir::new("fixtures");

    let cases: &[(&str, usize, usize)] = &[
        ("happy-path.jsonl", 2, 7),
        ("approval-flow.jsonl", 1, 3),
        ("aborted-turn.jsonl", 1, 2),
        ("unknown-future-event.jsonl", 1, 2),
        ("torn-final-line.jsonl", 0, 0),
    ];

    for (name, turns, messages) in cases {
        let path = copy_fixture(name, &dir);
        let store = Store::open(
            &path,
            Options {
                sync_every: 0,
                no_fsync: true,
            },
        )
        .unwrap_or_else(|e| panic!("open {name}: {e}"));
        let mut events = Vec::new();
        store
            .read_from(0, |event| {
                events.push(event.clone());
                Ok(())
            })
            .unwrap_or_else(|e| panic!("read {name}: {e}"));
        let snapshot = Projection::fold(&events)
            .unwrap_or_else(|e| panic!("fold {name}: {e}"))
            .snapshot();
        if !name.starts_with("torn") {
            assert_eq!(snapshot.counters.turns, *turns, "{name} turns");
            assert_eq!(snapshot.counters.messages, *messages, "{name} messages");
        }
        match *name {
            "happy-path.jsonl" => {
                assert!(snapshot.ended);
                assert_eq!(snapshot.end_reason, "completed");
                assert_eq!(snapshot.counters.tool_calls, 2);
            }
            "approval-flow.jsonl" => {
                assert!(snapshot.pending_approvals.is_empty());
                assert_eq!(snapshot.tool_calls[0].status, "ok");
            }
            "aborted-turn.jsonl" => {
                assert_eq!(snapshot.turns[0].status, TURN_ABORTED);
                assert_eq!(snapshot.end_reason, "aborted");
            }
            "unknown-future-event.jsonl" => {
                assert_eq!(snapshot.counters.skipped, 2);
            }
            "torn-final-line.jsonl" => {
                assert_eq!(events.len(), 6);
                assert_eq!(store.last_seq(), 6);
            }
            _ => unreachable!(),
        }
    }
}

#[test]
fn torn_tail_is_left_for_readers_and_repaired_when_the_writer_appends() {
    let dir = TempDir::new("torn");
    let path = dir.join("torn.jsonl");
    let complete = [
        event(1, "session/start", 0, 0, json!({"model": "m"})),
        event(2, "turn/start", 1, 0, json!({})),
        event(3, "user/message", 1, 0, json!({"text": "hi"})),
    ];
    let mut text = String::new();
    for event in &complete {
        text.push_str(&event.canonical().unwrap());
        text.push('\n');
    }
    let torn_len = text.len();
    text.push_str(
        r#"{"v":1,"seq":4,"id":"evt-04","ts":1763000000004,"session":"s1","type":"tool/res"#,
    );
    let original = text.clone().into_bytes();
    fs::write(&path, &original).unwrap();

    let store = Store::open(
        &path,
        Options {
            sync_every: 0,
            no_fsync: true,
        },
    )
    .unwrap();
    assert_eq!(store.last_seq(), 3);
    assert_eq!(
        fs::read(&path).unwrap(),
        original,
        "opening for viewing must not repair or truncate anything"
    );

    let next = event(4, "turn/end", 1, 0, json!({"reason": "complete"}));
    assert_eq!(store.append(&next).unwrap(), 4);
    store.close().unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().len(),
        torn_len as u64 + 1 + next.canonical().unwrap().len() as u64
    );

    let reopened = Store::open(
        &path,
        Options {
            sync_every: 0,
            no_fsync: true,
        },
    )
    .unwrap();
    assert_eq!(reopened.last_seq(), 4);
}

#[test]
fn unsupported_version_refuses_without_touching_the_file() {
    let dir = TempDir::new("version");
    let path = dir.join("v2.jsonl");
    let text = "{\"v\":2,\"seq\":1,\"id\":\"e1\",\"ts\":1,\"session\":\"s\",\"type\":\"session/start\",\"payload\":{}}\n";
    fs::write(&path, text.as_bytes()).unwrap();

    let error = Store::open(
        &path,
        Options {
            sync_every: 0,
            no_fsync: true,
        },
    )
    .err()
    .expect("v2 must be refused");
    assert_eq!(error.kind(), ErrorKind::UnsupportedVersion);
    assert_eq!(fs::read(&path).unwrap(), text.as_bytes());
}

#[test]
fn a_paged_read_still_refuses_a_later_unknown_version() {
    let dir = TempDir::new("version-after-window");
    let path = dir.join("mixed.jsonl");
    let mut text = String::new();
    for seq in 1..=5 {
        text.push_str(
            &event(seq, "user/message", 1, 0, json!({"text": seq}))
                .canonical()
                .unwrap(),
        );
        text.push('\n');
    }
    text.push_str("{\"v\":2,\"seq\":6,\"id\":\"e6\",\"ts\":6,\"session\":\"s1\",\"type\":\"turn/start\",\"payload\":{}}\n");
    fs::write(&path, text.as_bytes()).unwrap();

    let error = read_values_after(&path, 0, 1).expect_err("the late v2 must still refuse the file");
    assert_eq!(error.kind(), ErrorKind::UnsupportedVersion);
    assert!(
        read_values_after(&path, 0, 0).is_err(),
        "a zero-length page must not bypass the version gate"
    );
}

#[test]
fn unsupported_version_in_the_middle_also_refuses() {
    let dir = TempDir::new("version-mid");
    let path = dir.join("mixed.jsonl");
    let first = event(1, "session/start", 0, 0, json!({"model": "m"}));
    let mut text = first.canonical().unwrap() + "\n";
    text.push_str("{\"v\":2,\"seq\":2,\"id\":\"e2\",\"ts\":2,\"session\":\"s1\",\"type\":\"turn/start\",\"payload\":{}}\n");
    fs::write(&path, text.as_bytes()).unwrap();

    let error = Store::open(
        &path,
        Options {
            sync_every: 0,
            no_fsync: true,
        },
    )
    .err()
    .expect("mixed versions must be refused");
    assert_eq!(error.kind(), ErrorKind::UnsupportedVersion);
    assert_eq!(fs::read(&path).unwrap(), text.as_bytes());
}

#[test]
fn append_assigns_dense_sequences_and_read_from_filters() {
    let dir = TempDir::new("dense");
    let path = dir.join("dense.jsonl");
    let store = Store::open(
        &path,
        Options {
            sync_every: 0,
            no_fsync: true,
        },
    )
    .unwrap();
    for i in 0..5 {
        let event = event(0, "user/message", 1, 0, json!({"text": format!("m{i}")}));
        assert_eq!(store.append(&event).unwrap(), i + 1);
    }
    // `Event::new` leaves identity to the store; append must mint it.
    let mut raw = Event::new("s1", EventType::USER_MESSAGE, Some(json!({"text": "raw"})));
    raw.ts = 0;
    assert!(raw.id.is_empty());
    assert_eq!(store.append(&raw).unwrap(), 6);
    let mut seen = Vec::new();
    store
        .read_from(3, |event| {
            assert!(!event.id.is_empty());
            seen.push(event.seq);
            Ok(())
        })
        .unwrap();
    assert_eq!(seen, vec![3, 4, 5, 6]);
    store.close().unwrap();
}

#[test]
fn value_readers_take_only_the_window_they_need() {
    let dir = TempDir::new("value-window");
    let path = dir.join("window.jsonl");
    let store = Store::open(
        &path,
        Options {
            sync_every: 0,
            no_fsync: true,
        },
    )
    .unwrap();
    for i in 1..=5 {
        store
            .append(&event(
                0,
                "user/message",
                1,
                0,
                json!({ "text": i.to_string() }),
            ))
            .unwrap();
    }
    store.close().unwrap();

    let after = read_values_after(&path, 2, 2).unwrap();
    let after_seqs: Vec<u64> = after
        .iter()
        .map(|value| value["seq"].as_u64().unwrap())
        .collect();
    assert_eq!(after_seqs, vec![3, 4]);

    let before = read_values_before(&path, 5, 2).unwrap();
    let before_seqs: Vec<u64> = before
        .iter()
        .map(|value| value["seq"].as_u64().unwrap())
        .collect();
    assert_eq!(before_seqs, vec![3, 4]);

    let mut visited = 0;
    visit_values(&path, |_| {
        visited += 1;
        Ok(())
    })
    .unwrap();
    assert_eq!(visited, 5, "every complete record must be visited");
}

#[test]
fn project_from_store_streams_the_same_snapshot() {
    let dir = TempDir::new("streamed-project");
    let path = dir.join("streamed.jsonl");
    let store = Store::open(
        &path,
        Options {
            sync_every: 0,
            no_fsync: true,
        },
    )
    .unwrap();
    for event in synthetic_events() {
        store.append(&event).unwrap();
    }

    let streamed = Projection::from_store(&store).expect("stream projection");
    let mut events = Vec::new();
    store
        .read_from(0, |event| {
            events.push(event.clone());
            Ok(())
        })
        .unwrap();
    let materialized = Projection::project(&events).expect("materialized projection");
    assert_eq!(
        canonical(&streamed).unwrap(),
        canonical(&materialized).unwrap(),
        "streaming and materialized folds must produce the same snapshot"
    );
    store.close().unwrap();
}

#[test]
fn read_after_returns_only_the_tail_and_never_consumes_half_a_line() {
    let dir = TempDir::new("tail");
    let path = dir.join("tail.jsonl");
    let store = Store::open(
        &path,
        Options {
            sync_every: 0,
            no_fsync: true,
        },
    )
    .unwrap();
    for i in 0..3 {
        let event = event(0, "user/message", 1, 0, json!({"text": format!("m{i}")}));
        store.append(&event).unwrap();
    }
    // The cursor starts at the beginning of the file.
    let mut first = Vec::new();
    let offset = store
        .read_after(0, |event| {
            first.push(event.seq);
            Ok(())
        })
        .unwrap();
    assert_eq!(first, vec![1, 2, 3]);
    assert!(offset > 0);

    // Nothing new: the same offset comes back and nothing is handed over.
    let mut none = Vec::new();
    let same = store
        .read_after(offset, |event| {
            none.push(event.seq);
            Ok(())
        })
        .unwrap();
    assert_eq!(same, offset);
    assert!(none.is_empty());

    // One more append: only that record is handed over, and the cursor moves.
    let event = event(0, "user/message", 1, 0, json!({"text": "m3"}));
    store.append(&event).unwrap();
    let mut second = Vec::new();
    let moved = store
        .read_after(offset, |event| {
            second.push(event.seq);
            Ok(())
        })
        .unwrap();
    assert_eq!(second, vec![4]);
    assert!(moved > offset);
    store.close().unwrap();
}

#[test]
fn read_after_leaves_a_torn_trailing_line_for_the_next_call() {
    let dir = TempDir::new("torn-tail-read");
    let path = dir.join("torn.jsonl");
    let store = Store::open(
        &path,
        Options {
            sync_every: 0,
            no_fsync: true,
        },
    )
    .unwrap();
    let event = event(0, "user/message", 1, 0, json!({"text": "whole"}));
    store.append(&event).unwrap();
    let mut seen = Vec::new();
    let offset = store
        .read_after(0, |event| {
            seen.push(event.seq);
            Ok(())
        })
        .unwrap();
    assert_eq!(seen, vec![1]);
    store.close().unwrap();

    // A partially written record, as another process mid-append would leave it.
    let mut handle = fs::OpenOptions::new().append(true).open(&path).unwrap();
    use std::io::Write;
    handle.write_all(b"{\"v\":1,\"seq\":2").unwrap();
    handle.sync_all().unwrap();
    drop(handle);

    // The half line is not consumed: the cursor stays exactly where it was, and
    // nothing is reported, so a later call can read it once it is whole.
    let store = Store::open(
        &path,
        Options {
            sync_every: 0,
            no_fsync: true,
        },
    )
    .unwrap();
    let mut after = Vec::new();
    let still = store
        .read_after(offset, |event| {
            after.push(event.seq);
            Ok(())
        })
        .unwrap();
    assert!(after.is_empty());
    assert_eq!(still, offset);
    store.close().unwrap();
}

#[test]
fn concurrent_appends_are_dense_and_unique() {
    let dir = TempDir::new("concurrent");
    let path = dir.join("concurrent.jsonl");
    let store = Arc::new(
        Store::open(
            &path,
            Options {
                sync_every: 0,
                no_fsync: true,
            },
        )
        .unwrap(),
    );
    let mut threads = Vec::new();
    for thread_index in 0..8 {
        let store = Arc::clone(&store);
        threads.push(thread::spawn(move || {
            for i in 0..50 {
                let event = event(
                    0,
                    "user/message",
                    1,
                    0,
                    json!({"text": format!("{thread_index}-{i}")}),
                );
                store.append(&event).unwrap();
            }
        }));
    }
    for thread in threads {
        thread.join().unwrap();
    }
    assert_eq!(store.last_seq(), 400);

    let mut seen = Vec::new();
    store
        .read_from(1, |event| {
            seen.push(event.seq);
            Ok(())
        })
        .unwrap();
    assert_eq!(seen.len(), 400);
    assert_eq!(seen, (1..=400).collect::<Vec<_>>());
}

/// Two handles in one process share one writer state and one OS lock.
///
/// This is the regression for the lifetime-lock change: if the generation in
/// `SharedWriter` stops being consulted, the second handle keeps its stale
/// `seq`/`known_len` and writes a duplicate sequence or a second copy of the
/// file prefix.
#[test]
fn two_handles_serialise_and_keep_the_sequence_dense() {
    let dir = TempDir::new("two-handles");
    let path = dir.join("two.jsonl");
    let options = Options {
        sync_every: 0,
        no_fsync: true,
    };
    let first = Store::open(&path, options).unwrap();
    let second = Store::open(&path, options).unwrap();

    assert_eq!(
        first
            .append(&event(0, "user/message", 1, 0, json!({"text": "a"})))
            .unwrap(),
        1
    );
    assert_eq!(
        second
            .append(&event(0, "user/message", 1, 0, json!({"text": "b"})))
            .unwrap(),
        2,
        "the second handle must rescan after the first handle's append"
    );
    assert_eq!(
        first
            .append(&event(0, "user/message", 1, 0, json!({"text": "c"})))
            .unwrap(),
        3
    );

    let mut observed = Vec::new();
    first
        .read_from(1, |event| {
            observed.push(event.seq);
            Ok(())
        })
        .unwrap();
    assert_eq!(observed, vec![1, 2, 3]);
}

#[test]
fn read_from_ignores_a_torn_tail_written_after_open() {
    let dir = TempDir::new("read-torn-tail");
    let path = dir.join("read.jsonl");
    let store = Store::open(
        &path,
        Options {
            sync_every: 0,
            no_fsync: true,
        },
    )
    .unwrap();
    store
        .append(&event(0, "user/message", 1, 0, json!({"text": "whole"})))
        .unwrap();

    // Another writer is midway through its append; a live reader opened while
    // that writer holds the sidecar lock must not die on this partial line.
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    file.write_all(br#"{"v":1,"seq":2,"id":"torn""#).unwrap();
    drop(file);

    let mut seen = Vec::new();
    store
        .read_from(1, |event| {
            seen.push(event.seq);
            Ok(())
        })
        .unwrap();
    assert_eq!(seen, vec![1], "the partial trailing record is not consumed");
}

#[test]
fn tail_offset_stops_before_a_partial_line() {
    let dir = TempDir::new("tail-offset");
    let path = dir.join("tail.jsonl");
    let store = Store::open(
        &path,
        Options {
            sync_every: 0,
            no_fsync: true,
        },
    )
    .expect("open store");

    let first = event(1, "session/start", 0, 0, json!({"model": "m"}));
    store.append(&first).expect("append first");
    assert_eq!(
        store.tail_offset().expect("tail after first"),
        fs::metadata(&path).unwrap().len(),
        "a complete final newline is the tail"
    );

    let second = event(2, "turn/start", 1, 0, json!({}));
    let text = second.canonical().expect("canonical second");
    let before_partial = fs::metadata(&path).unwrap().len();
    {
        use std::io::Write;
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("open partial");
        file.write_all(text.as_bytes()).expect("write partial");
        file.flush().expect("flush partial");
    }
    assert_eq!(
        store.tail_offset().expect("tail before partial"),
        before_partial,
        "a line without its newline is not a record"
    );

    let mut seen = Vec::new();
    let same = store
        .read_after(before_partial, |event| {
            seen.push(event.seq);
            Ok(())
        })
        .expect("read partial");
    assert!(seen.is_empty(), "half a record is not consumed");
    assert_eq!(same, before_partial, "the cursor must not advance");

    {
        use std::io::Write;
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("finish partial");
        file.write_all(b"\n").expect("write newline");
        file.flush().expect("flush newline");
    }
    seen.clear();
    let moved = store
        .read_after(same, |event| {
            seen.push(event.seq);
            Ok(())
        })
        .expect("read completed line");
    assert_eq!(seen, vec![2], "the completed record is read once");
    assert!(moved > same);
}

#[test]
fn replaying_the_same_log_twice_is_idempotent_for_the_view() {
    let events = synthetic_events();
    let mut projection = Projection::new();
    for event in &events {
        projection.apply(event).unwrap();
    }
    let first = projection.snapshot();
    for event in &events {
        projection.apply(event).unwrap();
    }
    let second = projection.snapshot();

    assert_eq!(first.turns, second.turns);
    assert_eq!(first.messages, second.messages);
    assert_eq!(first.tool_calls, second.tool_calls);
    assert_eq!(first.pending_approvals, second.pending_approvals);
    assert_eq!(second.counters.duplicates, events.len());
}

#[test]
fn malformed_payload_of_known_type_is_an_error() {
    let error = Projection::fold(&[event(1, "turn/start", 1, 0, json!("not-an-object"))])
        .err()
        .expect("known type with bad payload must fail");
    assert_eq!(error.kind(), ErrorKind::Invalid);
    assert!(error.message().contains("malformed payload"), "{error}");
}

#[test]
fn tool_result_without_call_becomes_an_orphan() {
    let projection = Projection::fold(&[
        event(1, "session/start", 0, 0, json!({"model": "m"})),
        event(
            2,
            "tool/result",
            1,
            1,
            json!({"call_id": "missing", "ok": true, "output": "x"}),
        ),
    ])
    .unwrap()
    .snapshot();
    assert_eq!(projection.tool_calls.len(), 1);
    assert!(projection.tool_calls[0].orphan);
    assert_eq!(projection.messages[0].kind, "tool");
}

#[test]
fn approval_decision_without_id_closes_by_call_id() {
    let projection = Projection::fold(&[
        event(
            1,
            "approval/request",
            1,
            0,
            json!({"id": "a1", "callId": "c1"}),
        ),
        event(
            2,
            "approval/decision",
            1,
            0,
            json!({"callId": "c1", "decision": "allow"}),
        ),
    ])
    .unwrap()
    .snapshot();
    assert!(projection.pending_approvals.is_empty());
}

#[test]
fn turn_end_without_turn_start_synthesises_a_turn() {
    let snapshot = Projection::fold(&[event(1, "turn/end", 7, 0, json!({"reason": "cancelled"}))])
        .unwrap()
        .snapshot();
    assert_eq!(snapshot.turns.len(), 1);
    assert_eq!(snapshot.turns[0].number, 7);
    assert_eq!(snapshot.turns[0].status, TURN_ABORTED);
}

#[test]
fn compaction_hides_messages_without_rewriting_counters() {
    let mut events = synthetic_events();
    events.push(event(
        21,
        "compaction/summary",
        3,
        0,
        json!({"summary": "history compacted"}),
    ));
    let snapshot = Projection::fold(&events).unwrap().snapshot();
    assert_eq!(snapshot.messages.len(), 1);
    assert_eq!(snapshot.messages[0].kind, "summary");
    assert_eq!(snapshot.counters.messages, 1);
    assert_eq!(snapshot.counters.turns, 3);
    assert_eq!(snapshot.counters.steps, 2);
}

#[test]
fn decision_watcher_retries_a_torn_tail_without_duplicating() {
    let dir = TempDir::new("decision");
    let path = dir.join("log.jsonl");
    let request = event(
        1,
        "approval/request",
        1,
        0,
        json!({"id": "a1", "callId": "c1"}),
    );
    fs::write(&path, request.canonical().unwrap() + "\n").unwrap();

    let mut watcher = DecisionWatcher::new(&path);
    assert_eq!(watcher.poll("c1").unwrap(), None);

    // The writer starts the answer but dies before the newline.
    let decision = event(
        2,
        "approval/decision",
        1,
        0,
        json!({"callId": "c1", "decision": "allow"}),
    );
    let line = decision.canonical().unwrap();
    let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
    use std::io::Write;
    file.write_all(line.as_bytes()).unwrap();
    drop(file);
    assert_eq!(watcher.poll("c1").unwrap(), None);

    // The rest of the line arrives: the watcher must see it exactly once.
    let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
    file.write_all(b"\n").unwrap();
    drop(file);
    let found = watcher.poll("c1").unwrap().expect("decision after newline");
    assert_eq!(found, "allow");
    assert!(watcher.poll("c1").unwrap().is_none());
}

/// A question travels the same road as an approval: the decision is the
/// yes/no, the note is what the person actually wrote. The watcher has to
/// carry that text out, because it is the tool's only answer.
#[test]
fn a_decision_carries_the_answer_text_a_question_was_given() {
    let dir = TempDir::new("decision-note");
    let path = dir.join("log.jsonl");
    let request = event(
        1,
        "approval/request",
        1,
        0,
        json!({"id": "a1", "callId": "c1", "tool": "ask_user", "kind": "question"}),
    );
    let decision = event(
        2,
        "approval/decision",
        1,
        0,
        json!({"callId": "c1", "decision": "allow", "note": "postgres, the read replica"}),
    );
    fs::write(
        &path,
        format!(
            "{}\n{}\n",
            request.canonical().unwrap(),
            decision.canonical().unwrap()
        ),
    )
    .unwrap();

    let mut watcher = DecisionWatcher::new(&path);
    let found = watcher
        .poll_full("c1")
        .unwrap()
        .expect("the decision is in the log");
    assert_eq!(found.decision, "allow");
    assert_eq!(
        found.note.as_deref(),
        Some("postgres, the read replica"),
        "the answer text is the whole point of the tool"
    );

    // A decision that carries no note is still a decision; the field is absent
    // rather than an empty string, because \"no answer\" and \"empty answer\" differ.
    let plain = dir.join("plain.jsonl");
    let denied = event(
        3,
        "approval/decision",
        1,
        0,
        json!({"callId": "c2", "decision": "deny"}),
    );
    fs::write(&plain, denied.canonical().unwrap() + "\n").unwrap();
    let mut watcher = DecisionWatcher::new(&plain);
    let found = watcher.poll_full("c2").unwrap().expect("the decision");
    assert_eq!(found.note, None);
}

#[test]
fn decision_watcher_skips_other_calls_and_missing_file() {
    let dir = TempDir::new("decision-other");
    let mut watcher = DecisionWatcher::new(dir.join("absent.jsonl"));
    assert_eq!(watcher.poll("c1").unwrap(), None);

    let path = dir.join("log.jsonl");
    let other = event(
        1,
        "approval/decision",
        1,
        0,
        json!({"callId": "other", "decision": "deny"}),
    );
    let mine = event(
        2,
        "approval/decision",
        1,
        0,
        json!({"callId": "c1", "decision": "allow"}),
    );
    fs::write(
        &path,
        format!(
            "{}\n{}\n",
            other.canonical().unwrap(),
            mine.canonical().unwrap()
        ),
    )
    .unwrap();
    let mut watcher = DecisionWatcher::new(&path);
    assert_eq!(watcher.poll("c1").unwrap().unwrap(), "allow");
}

#[test]
fn approval_watcher_ignores_old_decisions_for_a_reused_call_id() {
    let dir = TempDir::new("decision-approval-id");
    let path = dir.join("log.jsonl");
    let old_request = event(
        1,
        "approval/request",
        1,
        0,
        json!({"approvalId": "a_old", "callId": "call_0"}),
    );
    let old_decision = event(
        2,
        "approval/decision",
        1,
        0,
        json!({"approvalId": "a_old", "callId": "call_0", "decision": "allow"}),
    );
    fs::write(
        &path,
        format!(
            "{}\n{}\n",
            old_request.canonical().unwrap(),
            old_decision.canonical().unwrap()
        ),
    )
    .unwrap();

    let mut watcher = DecisionWatcher::new(&path);
    assert_eq!(
        watcher.poll_approval("a_new").unwrap(),
        None,
        "an old allow for the same callId must not answer the new approval"
    );

    let new_request = event(
        3,
        "approval/request",
        2,
        0,
        json!({"approvalId": "a_new", "callId": "call_0"}),
    );
    let new_decision = event(
        4,
        "approval/decision",
        2,
        0,
        json!({"approvalId": "a_new", "callId": "call_0", "decision": "deny"}),
    );
    let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
    use std::io::Write;
    file.write_all(
        format!(
            "{}\n{}\n",
            new_request.canonical().unwrap(),
            new_decision.canonical().unwrap()
        )
        .as_bytes(),
    )
    .unwrap();
    drop(file);

    let found = watcher
        .poll_approval("a_new")
        .unwrap()
        .expect("the new decision");
    assert_eq!(found.decision, "deny");
    assert_eq!(found.approval_id, "a_new");
}

#[test]
fn approval_watcher_accepts_a_decision_with_both_approval_id_spellings() {
    let dir = TempDir::new("decision-approval-id-aliases");
    let path = dir.join("log.jsonl");
    // The HTTP decision writer emits every alias so older and newer readers
    // can both find the id. Serde treats an alias as the same field and
    // rejects a payload that carries both; the watcher must not.
    let decision = event(
        1,
        "approval/decision",
        1,
        0,
        json!({
            "approvalId": "a_both",
            "id": "a_both",
            "approval_id": "a_both",
            "callId": "call_both",
            "call_id": "call_both",
            "decision": "allow",
            "decidedBy": "user"
        }),
    );
    fs::write(&path, format!("{}\n", decision.canonical().unwrap())).unwrap();

    let mut watcher = DecisionWatcher::new(&path);
    let found = watcher
        .poll_approval("a_both")
        .expect("both aliases in one payload are valid")
        .expect("the decision");
    assert_eq!(found.call_id, "call_both");
    assert_eq!(found.approval_id, "a_both");
    assert_eq!(found.decision, "allow");
}

#[test]
fn approval_watcher_falls_back_to_the_snake_case_approval_id() {
    let dir = TempDir::new("decision-approval-id-snake");
    let path = dir.join("log.jsonl");
    let decision = event(
        1,
        "approval/decision",
        1,
        0,
        json!({
            "approval_id": "a_snake",
            "call_id": "call_snake",
            "decision": "deny"
        }),
    );
    fs::write(&path, format!("{}\n", decision.canonical().unwrap())).unwrap();

    let mut watcher = DecisionWatcher::new(&path);
    let found = watcher
        .poll_approval("a_snake")
        .unwrap()
        .expect("the snake_case id still identifies the decision");
    assert_eq!(found.approval_id, "a_snake");
    assert_eq!(found.decision, "deny");
}

fn write_parent_log(path: &Path, turns: usize) {
    let store = Store::open(
        path,
        Options {
            sync_every: 0,
            no_fsync: true,
        },
    )
    .unwrap();
    let mut seq = 0u64;
    let push = |typ: &'static str, turn: u32, step: u32, payload: Value, seq: &mut u64| {
        let mut event = Event::new("parent", EventType(typ), Some(payload));
        event.id = format!("parent-{}", *seq + 1);
        event.ts = 1_763_000_000_000 + *seq as i64 + 1;
        event.turn = turn;
        event.step = step;
        *seq = store.append(&event).unwrap();
    };
    push(
        "session/start",
        0,
        0,
        json!({"workspace": "D:/work", "model": "m", "profile": "default"}),
        &mut seq,
    );
    for turn in 1..=turns {
        push("turn/start", turn as u32, 0, json!({}), &mut seq);
        push(
            "user/message",
            turn as u32,
            0,
            json!({"text": format!("turn {turn}")}),
            &mut seq,
        );
        push(
            "assistant/message",
            turn as u32,
            1,
            json!({"text": "ok"}),
            &mut seq,
        );
        push(
            "turn/end",
            turn as u32,
            0,
            json!({"reason": "complete"}),
            &mut seq,
        );
    }
    store.close().unwrap();
}

#[test]
fn fork_copies_completed_prefix_with_dense_seq_and_provenance() {
    let dir = TempDir::new("fork");
    let parent_path = dir.join("parent.jsonl");
    write_parent_log(&parent_path, 2);
    let parent_bytes = fs::read(&parent_path).unwrap();

    let target_path = dir.join("child.jsonl");
    let result = fork(&ForkOptions {
        parent_path: parent_path.clone(),
        target_path: target_path.clone(),
        target_id: "child".to_string(),
        at: 0,
    })
    .unwrap();

    assert_eq!(result.parent_id, "parent");
    assert_eq!(result.session_id, "child");
    assert_eq!(result.forked_at_seq, 9);
    assert_eq!(result.events, 9);

    let child_text = fs::read_to_string(&target_path).unwrap();
    let child: Vec<Event> = parse_log(&child_text).unwrap();
    assert_eq!(child.len(), 9);
    assert_eq!(child[0].typ, "session/start");
    assert_eq!(child[0].session, "child");
    assert_eq!(
        child[0].payload.as_ref().unwrap()["forkedFrom"],
        json!("parent")
    );
    assert_eq!(child[0].payload.as_ref().unwrap()["forkedAtSeq"], json!(9));
    assert_eq!(
        child[0].payload.as_ref().unwrap()["workspace"],
        json!("D:/work")
    );
    assert!(child[0].payload.as_ref().unwrap()["forkedAt"].is_number());
    assert!(child.iter().enumerate().all(|(i, e)| e.seq == i as u64 + 1));
    assert!(child.iter().all(|e| e.session == "child"));
    // events-v1 §4.1 allows exactly two envelope changes per copied record:
    // `session` and `seq`. Everything else — id, ts, turn, step, type, payload
    // — is the parent's bytes, so a copied record stays attributable to the
    // record it came from. The head's payload is the one exception: it gains
    // the three provenance members.
    let parent: Vec<Event> = parse_log(&fs::read_to_string(&parent_path).unwrap()).unwrap();
    assert_eq!(child.len(), parent.len());
    for (i, (copied, original)) in child.iter().zip(parent.iter()).enumerate() {
        assert_eq!(copied.id, original.id, "record {i}: id must be copied");
        assert_eq!(copied.ts, original.ts, "record {i}: ts must be copied");
        assert_eq!(copied.typ, original.typ, "record {i}: type must be copied");
        assert_eq!(copied.turn, original.turn, "record {i}: turn must match");
        assert_eq!(copied.step, original.step, "record {i}: step must match");
        if i > 0 {
            assert_eq!(
                copied.payload, original.payload,
                "record {i}: payload must be copied verbatim"
            );
        }
    }
    let mut ids: Vec<&str> = child.iter().map(|e| e.id.as_str()).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(
        ids.len(),
        child.len(),
        "an id shared with the parent is allowed (§9 is per-log); a duplicate \
         inside the child is not"
    );
    assert_eq!(fs::read(&parent_path).unwrap(), parent_bytes);
}

#[test]
fn fork_from_torn_parent_copies_only_complete_records() {
    let dir = TempDir::new("fork-torn");
    let parent_path = dir.join("parent.jsonl");
    write_parent_log(&parent_path, 1);
    let mut bytes = fs::read(&parent_path).unwrap();
    let before = bytes.len();
    bytes.extend_from_slice(br#"{"v":1,"seq":6,"id":"torn""#);
    fs::write(&parent_path, &bytes).unwrap();

    let target_path = dir.join("child.jsonl");
    let result = fork(&ForkOptions {
        parent_path: parent_path.clone(),
        target_path,
        target_id: "child".to_string(),
        at: 0,
    })
    .unwrap();
    assert_eq!(result.events, 5);
    assert_eq!(
        fs::read(&parent_path).unwrap().len(),
        before + br#"{"v":1,"seq":6,"id":"torn""#.len()
    );
}

#[test]
fn fork_refuses_a_version_it_cannot_read_after_the_cut() {
    let dir = TempDir::new("fork-later-version");
    let parent_path = dir.join("parent.jsonl");
    write_parent_log(&parent_path, 1);
    let mut text = fs::read_to_string(&parent_path).unwrap();
    text.push_str(
        r#"{"v":2,"seq":6,"id":"future","ts":1700000000000,"session":"parent","type":"turn/end","payload":{}}"#,
    );
    text.push('\n');
    fs::write(&parent_path, text).unwrap();

    let target_path = dir.join("child.jsonl");
    let error = fork(&ForkOptions {
        parent_path,
        target_path: target_path.clone(),
        target_id: "child".to_string(),
        at: 0,
    })
    .expect_err("a later format version must refuse the whole parent");
    assert_eq!(error.kind(), ErrorKind::UnsupportedVersion);
    assert!(!target_path.exists());
}

#[test]
fn fork_inside_a_turn_closes_the_tail_with_synthetic_records() {
    let dir = TempDir::new("fork-mid");
    let parent_path = dir.join("parent.jsonl");
    write_parent_log(&parent_path, 1);
    let target_path = dir.join("child.jsonl");

    let result = fork(&ForkOptions {
        parent_path: parent_path.clone(),
        target_path: target_path.clone(),
        target_id: "child".to_string(),
        at: 2, // turn/start: prefix ends before any step
    })
    .expect("mid-turn fork is allowed");
    assert!(result.events >= 3);

    let store = Store::open(&target_path, Options::default()).expect("open child");
    let mut projection = Projection::new();
    let mut saw_synthetic_end = false;
    store
        .read_from(0, |event| {
            if event.typ == EventType::TURN_END.as_str() {
                assert_eq!(
                    event.payload.as_ref().and_then(|p| p.get("synthetic")),
                    Some(&json!(true)),
                    "a fork's closing turn/end must say it is synthetic"
                );
                saw_synthetic_end = true;
            }
            projection.apply(event)
        })
        .expect("read child");
    let snapshot = projection.snapshot();
    assert_eq!(
        snapshot.turns.last().map(|turn| turn.end_seq != 0),
        Some(true),
        "the child must close the inherited turn"
    );
    assert_eq!(
        snapshot.turns.last().map(|turn| turn.end_reason.as_str()),
        Some("interrupted")
    );
    assert!(saw_synthetic_end);
    drop(store);
}

#[test]
fn fork_closes_an_unanswered_tool_call_before_the_step() {
    let dir = TempDir::new("fork-open-tool");
    let parent_path = dir.join("parent.jsonl");
    let store = Store::open(
        &parent_path,
        Options {
            sync_every: 0,
            no_fsync: true,
        },
    )
    .unwrap();
    let mut events = vec![
        event(
            1,
            "session/start",
            0,
            0,
            json!({"workspace": "D:/w", "model": "m"}),
        ),
        event(2, "turn/start", 1, 0, json!({"number": 1})),
        event(3, "step/start", 1, 1, json!({"index": 1})),
        event(
            4,
            "tool/call",
            1,
            1,
            json!({"callId": "c1", "name": "read", "args": {}}),
        ),
    ];
    for item in &mut events {
        item.session = "parent".to_string();
        store.append(item).expect("append parent");
    }
    store.close().unwrap();

    let target_path = dir.join("child.jsonl");
    let result = fork(&ForkOptions {
        parent_path,
        target_path: target_path.clone(),
        target_id: "child".to_string(),
        at: 4,
    })
    .expect("fork at the unanswered call");
    assert_eq!(result.events, 7, "four copied rows plus three repairs");

    let child = Store::open(&target_path, Options::default()).expect("open child");
    let mut projection = Projection::new();
    let mut repairs = Vec::new();
    child
        .read_from(0, |event| {
            if event.payload.as_ref().and_then(|p| p.get("synthetic")) == Some(&json!(true)) {
                repairs.push(event.typ.clone());
            }
            projection.apply(event)
        })
        .expect("read child");
    assert_eq!(repairs, vec!["tool/result", "step/end", "turn/end"]);

    let calls = &projection.snapshot().tool_calls;
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].status, "error");
    assert_eq!(calls[0].error_code, "abandoned");
    assert!(calls[0].result_seq > 0, "the call must be answered");
    drop(child);
}

#[test]
fn fork_synthesises_a_head_when_parent_has_none() {
    let dir = TempDir::new("fork-no-head");
    let parent_path = dir.join("parent.jsonl");
    let mut parent_events = vec![
        event(1, "turn/start", 1, 0, json!({})),
        event(2, "user/message", 1, 0, json!({"text": "hi"})),
        event(3, "assistant/message", 1, 1, json!({"text": "ok"})),
        event(4, "turn/end", 1, 0, json!({"reason": "complete"})),
    ];
    for event in &mut parent_events {
        event.session = "parent".to_string();
    }
    let mut text = String::new();
    for event in &parent_events {
        text.push_str(&event.canonical().unwrap());
        text.push('\n');
    }
    fs::write(&parent_path, text).unwrap();

    let target_path = dir.join("child.jsonl");
    let result = fork(&ForkOptions {
        parent_path,
        target_path: target_path.clone(),
        target_id: "child".to_string(),
        at: 0,
    })
    .unwrap();
    assert_eq!(result.events, 5);
    let child = parse_log(&fs::read_to_string(&target_path).unwrap()).unwrap();
    assert_eq!(child[0].typ, "session/start");
    assert_eq!(
        child[0].payload.as_ref().unwrap()["startedBy"],
        json!("fork")
    );
    assert_eq!(child[1].typ, "turn/start");
    assert_eq!(child[1].seq, 2);
}

#[test]
fn fork_target_must_match_target_id() {
    let dir = TempDir::new("fork-name");
    let parent_path = dir.join("parent.jsonl");
    write_parent_log(&parent_path, 1);
    let error = fork(&ForkOptions {
        parent_path,
        target_path: dir.join("wrong.jsonl"),
        target_id: "child".to_string(),
        at: 0,
    })
    .expect_err("name mismatch must be refused");
    assert_eq!(error.kind(), ErrorKind::Invalid);
}

/// A retry keeps its own turn number and records which attempt it is and which
/// earlier turn it repeats. A first attempt leaves both fields out, so logs
/// written before retries existed still project byte-identically.
#[test]
fn a_retry_names_its_attempt_and_the_turn_it_repeats() {
    let events = vec![
        event(1, "session/start", 0, 0, json!({"workspace": "/w"})),
        event(2, "turn/start", 1, 0, json!({"number": 1})),
        event(3, "user/message", 1, 0, json!({"text": "build it"})),
        event(4, "turn/end", 1, 0, json!({"reason": "error", "steps": 1})),
        event(
            5,
            "turn/start",
            2,
            0,
            json!({"number": 2, "attempt": 2, "retryOf": 1}),
        ),
    ];
    let projection = Projection::fold(&events).expect("fold");
    let snapshot = projection.snapshot();
    assert_eq!(snapshot.turns.len(), 2);
    assert_eq!(snapshot.turns[0].attempt, 0);
    assert_eq!(snapshot.turns[0].retry_of, 0);
    assert_eq!(snapshot.turns[1].attempt, 2);
    assert_eq!(snapshot.turns[1].retry_of, 1);
    let first = serde_json::to_value(&snapshot.turns[0]).expect("serialize first");
    assert!(first.get("attempt").is_none());
    assert!(first.get("retry_of").is_none());
}

/// An attachment is projected as a reference, and the bytes are never in the
/// projection: the log holds metadata and the blob store holds the body
/// (`docs/contracts/events-v1.md` §4.0.1).
#[test]
fn attachment_references_survive_projection_without_their_bodies() {
    let events = vec![
        event(
            1,
            "session/start",
            0,
            0,
            json!({"workspace": "/w", "startedBy": "http"}),
        ),
        event(2, "turn/start", 1, 0, json!({"number": 1})),
        event(
            3,
            "user/message",
            1,
            0,
            json!({
                "text": "look at this",
                "attachments": [{
                    "kind": "image",
                    "id": "0123456789abcdef0123456789abcdef",
                    "mediaType": "image/png",
                    "name": "shot.png",
                    "bytes": 8,
                }],
            }),
        ),
        event(
            4,
            "turn/end",
            1,
            0,
            json!({"reason": "end_turn", "steps": 1}),
        ),
    ];
    let projection = Projection::fold(&events).expect("fold");
    let snapshot = projection.snapshot();
    let message = snapshot
        .messages
        .iter()
        .find(|m| m.text == "look at this")
        .expect("the user message");
    assert_eq!(message.attachments.len(), 1);
    let reference = &message.attachments[0];
    assert_eq!(reference.kind, "image");
    assert_eq!(reference.id, "0123456789abcdef0123456789abcdef");
    assert_eq!(reference.media_type, "image/png");
    assert_eq!(reference.name, "shot.png");
    assert_eq!(reference.bytes, 8);

    // The claim that matters for storage: nothing in the projected snapshot is
    // a body. A base64 blob of eight bytes would show up as a long field.
    let canonical = canonical(&snapshot).expect("canonical");
    assert!(!canonical.contains("data"), "{canonical}");
}

/// A log written before attachments existed still projects, with no references.
#[test]
fn a_message_without_attachments_projects_with_an_empty_list() {
    let events = vec![
        event(
            1,
            "session/start",
            0,
            0,
            json!({"workspace": "/w", "startedBy": "http"}),
        ),
        event(2, "turn/start", 1, 0, json!({"number": 1})),
        event(3, "user/message", 1, 0, json!({"text": "hello"})),
        event(
            4,
            "turn/end",
            1,
            0,
            json!({"reason": "end_turn", "steps": 1}),
        ),
    ];
    let projection = Projection::fold(&events).expect("fold");
    let message = projection
        .snapshot()
        .messages
        .into_iter()
        .find(|m| m.text == "hello")
        .expect("the user message");
    assert!(message.attachments.is_empty());
}

// ---- workbench/switch (events-v1 §4.0.14) ----------------------------------

#[test]
fn the_last_workbench_switch_wins_and_from_is_only_data() {
    let events = vec![
        event(
            1,
            "session/start",
            0,
            0,
            json!({"model": "m", "workbench": "general"}),
        ),
        event(
            2,
            "workbench/switch",
            0,
            0,
            json!({"workbench": "coding", "from": "general"}),
        ),
        event(
            3,
            "workbench/switch",
            0,
            0,
            json!({"workbench": "writing", "from": "coding"}),
        ),
    ];
    let snapshot = Projection::project(&events).expect("fold");
    assert_eq!(snapshot.workbench, "writing");
    // Log-only: a switch is not a turn and not a message, so it never reaches
    // model history and never inflates the counters a reader reports.
    assert!(snapshot.turns.is_empty());
    assert!(snapshot.messages.is_empty());
    assert_eq!(snapshot.counters.skipped, 0);
    assert_eq!(snapshot.last_seq, 3);
}

#[test]
fn a_log_with_no_workbench_reads_as_empty_not_as_general() {
    let events = vec![event(1, "session/start", 0, 0, json!({"model": "m"}))];
    let snapshot = Projection::project(&events).expect("fold");
    assert_eq!(snapshot.workbench, "");
    // Skipped when empty, so every golden snapshot taken before this member
    // existed keeps its bytes.
    let bytes = canonical(&serde_json::to_value(&snapshot).unwrap()).unwrap();
    assert!(!bytes.contains("workbench"), "{bytes}");
}

#[test]
fn a_log_with_no_approve_reads_as_empty_not_as_a_mode() {
    let events = vec![event(1, "session/start", 0, 0, json!({"model": "m"}))];
    let snapshot = Projection::project(&events).expect("fold");
    assert_eq!(snapshot.approve, "");
    let bytes = canonical(&serde_json::to_value(&snapshot).unwrap()).unwrap();
    assert!(!bytes.contains("approve"), "{bytes}");
}

#[test]
fn session_start_folds_the_approval_mode_once() {
    let events = vec![event(
        1,
        "session/start",
        0,
        0,
        json!({"model": "m", "approve": "never"}),
    )];
    assert_eq!(Projection::project(&events).expect("fold").approve, "never");
    // An empty value is not a decision; it must not erase a recorded one.
    let events = vec![
        event(
            1,
            "session/start",
            0,
            0,
            json!({"model": "m", "approve": "never"}),
        ),
        event(
            2,
            "session/start",
            0,
            0,
            json!({"model": "m", "approve": ""}),
        ),
    ];
    assert_eq!(Projection::project(&events).expect("fold").approve, "never");
}

#[test]
fn a_switch_with_no_from_still_folds() {
    let events = vec![
        event(1, "session/start", 0, 0, json!({"model": "m"})),
        event(2, "workbench/switch", 0, 0, json!({"workbench": "coding"})),
    ];
    assert_eq!(
        Projection::project(&events).expect("fold").workbench,
        "coding"
    );
}

#[test]
fn an_empty_slug_does_not_erase_the_pack_in_force() {
    let events = vec![
        event(
            1,
            "session/start",
            0,
            0,
            json!({"model": "m", "workbench": "coding"}),
        ),
        event(2, "workbench/switch", 0, 0, json!({"workbench": ""})),
    ];
    assert_eq!(
        Projection::project(&events).expect("fold").workbench,
        "coding"
    );
}

#[test]
fn a_replayed_switch_row_is_counted_not_applied_again() {
    // A replay carries the same seq. Applying it twice would be harmless for a
    // slug that repeats itself and wrong for one that does not, so the fold
    // counts the duplicate and leaves the pack in force alone.
    let events = vec![
        event(
            1,
            "session/start",
            0,
            0,
            json!({"model": "m", "workbench": "coding"}),
        ),
        event(2, "workbench/switch", 0, 0, json!({"workbench": "writing"})),
        event(2, "workbench/switch", 0, 0, json!({"workbench": "general"})),
    ];
    let snapshot = Projection::project(&events).expect("fold");
    assert_eq!(snapshot.workbench, "writing");
    assert_eq!(snapshot.counters.duplicates, 1);
}

#[test]
fn tail_reads_only_new_records_and_leaves_a_partial_line_for_later() {
    let temp = TempDir::new("tail");
    let path = temp.join("s.jsonl");
    let store = Store::open(&path, Options::default()).expect("open store");
    store
        .append(&event(1, "session/start", 0, 0, json!({"model": "m"})))
        .expect("first append");
    drop(store);

    let mut tail = Tail::open(&path).expect("open tail");
    let (first, offset) = tail.read_after(0).expect("initial tail");
    assert_eq!(first.len(), 1, "the initial read covers the whole prefix");
    assert!(offset > 0);

    let store = Store::open(&path, Options::default()).expect("reopen store");
    store
        .append(&event(2, "session/end", 0, 0, json!({"reason": "done"})))
        .expect("second append");
    drop(store);
    let (second, offset) = tail.read_after(offset).expect("incremental tail");
    assert_eq!(second.len(), 1, "only the newly appended record is read");
    assert_eq!(second[0]["seq"], 2);

    // A record whose newline has not landed yet is not consumed: the next poll
    // must be able to read it whole.
    let partial =
        r#"{"v":1,"seq":3,"id":"evt-03","ts":1,"session":"s1","type":"turn/start","turn":1}"#;
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .expect("open append");
    use std::io::Write;
    file.write_all(partial.as_bytes()).expect("write partial");
    file.flush().expect("flush partial");
    drop(file);
    let (none, same_offset) = tail.read_after(offset).expect("partial tail");
    assert!(none.is_empty(), "a torn line is not a record");
    assert_eq!(same_offset, offset, "the offset must not advance");

    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .expect("open append");
    file.write_all(b"\n").expect("finish line");
    drop(file);
    let (third, _) = tail.read_after(same_offset).expect("completed tail");
    assert_eq!(third.len(), 1, "the completed line is read exactly once");
    assert_eq!(third[0]["seq"], 3);
}

#[test]
fn a_record_larger_than_the_tail_window_still_opens_with_the_right_seq() {
    // The tail scan reads 64 KiB and grows until it holds a whole line. A
    // single record bigger than that window is the case the growth loop and
    // the "line starts before the window" branch exist for.
    let dir = TempDir::new("tail-window");
    let path = dir.join("big.jsonl");
    let store = Store::open(
        &path,
        Options {
            sync_every: 0,
            no_fsync: true,
        },
    )
    .unwrap();
    store
        .append(&event(1, "session/start", 0, 0, json!({"model": "m"})))
        .unwrap();
    let big = "y".repeat(200_000);
    store
        .append(&event(2, "user/message", 1, 0, json!({ "text": big })))
        .unwrap();
    store.close().unwrap();
    let size = fs::metadata(&path).unwrap().len();

    let reopened = Store::open(
        &path,
        Options {
            sync_every: 0,
            no_fsync: true,
        },
    )
    .unwrap();
    assert_eq!(reopened.last_seq(), 2);
    assert_eq!(
        fs::metadata(&path).unwrap().len(),
        size,
        "a complete log must not be truncated"
    );
    let next = event(3, "turn/start", 1, 0, json!({}));
    assert_eq!(reopened.append(&next).unwrap(), 3);
}

#[test]
fn trailing_blank_lines_are_part_of_the_valid_prefix() {
    let dir = TempDir::new("tail-blank");
    let path = dir.join("blank.jsonl");
    let mut text = String::new();
    for record in [
        event(1, "session/start", 0, 0, json!({"model": "m"})),
        event(2, "turn/start", 1, 0, json!({})),
    ] {
        text.push_str(&record.canonical().unwrap());
        text.push('\n');
    }
    text.push('\n');
    text.push('\n');
    fs::write(&path, text.as_bytes()).unwrap();

    let store = Store::open(
        &path,
        Options {
            sync_every: 0,
            no_fsync: true,
        },
    )
    .unwrap();
    assert_eq!(store.last_seq(), 2);
    assert_eq!(
        fs::metadata(&path).unwrap().len(),
        text.len() as u64,
        "blank lines are not a torn tail and must survive"
    );
}

#[test]
fn a_damaged_record_in_the_middle_is_refused_not_silently_truncated() {
    // Open used to walk the file from the front and truncate everything after
    // the first unreadable line. The tail scan cannot see the middle, so it no
    // longer destroys those records: the damage surfaces on read, with the file
    // still exactly as it was. Refusing beats quietly deleting good records.
    let dir = TempDir::new("damaged-middle");
    let path = dir.join("damaged.jsonl");
    let first = event(1, "session/start", 0, 0, json!({"model": "m"}));
    let third = event(3, "turn/start", 1, 0, json!({}));
    let text = format!(
        "{}\nnot json at all\n{}\n",
        first.canonical().unwrap(),
        third.canonical().unwrap()
    );
    fs::write(&path, text.as_bytes()).unwrap();

    let store = Store::open(
        &path,
        Options {
            sync_every: 0,
            no_fsync: true,
        },
    )
    .unwrap();
    let error = store
        .read_from(0, |_| Ok(()))
        .expect_err("the damaged line must surface");
    assert_eq!(error.kind(), ErrorKind::Json);
    assert_eq!(
        fs::read(&path).unwrap(),
        text.as_bytes(),
        "a refused read must not rewrite the log"
    );
}

#[test]
fn damaged_middle_plus_damaged_tail_never_deletes_or_rewrites_the_log() {
    let dir = TempDir::new("damaged-middle-tail");
    let path = dir.join("damaged.jsonl");
    let first = event(1, "session/start", 0, 0, json!({"model": "m"}));
    let third = event(3, "turn/start", 1, 0, json!({}));
    let text = format!(
        "{}\nnot json at all\n{}\nnot json 4\n",
        first.canonical().unwrap(),
        third.canonical().unwrap()
    );
    let original = text.clone().into_bytes();
    fs::write(&path, &original).unwrap();
    let options = Options {
        sync_every: 0,
        no_fsync: true,
    };

    let store = Store::open(&path, options).unwrap();
    assert_eq!(
        store.read_from(0, |_| Ok(())).unwrap_err().kind(),
        ErrorKind::Json
    );
    assert_eq!(fs::read(&path).unwrap(), original);

    let append_error = store
        .append(&event(4, "turn/end", 1, 0, json!({"reason": "complete"})))
        .expect_err("a writer must refuse a damaged file");
    assert_eq!(append_error.kind(), ErrorKind::Json);
    assert_eq!(
        fs::read(&path).unwrap(),
        original,
        "neither viewing nor a refused append may delete the good third record"
    );

    let _ = Store::open(&path, options).unwrap();
    assert_eq!(fs::read(&path).unwrap(), original);
}

#[test]
fn a_partial_tail_after_damaged_middle_is_not_truncated_or_appended() {
    let dir = TempDir::new("damaged-middle-partial");
    let path = dir.join("damaged.jsonl");
    let first = event(1, "session/start", 0, 0, json!({"model": "m"}));
    let third = event(3, "turn/start", 1, 0, json!({}));
    let text = format!(
        "{}\nnot json at all\n{}\n{{\"v\":1,\"seq\":4,\"id\":\"torn\"",
        first.canonical().unwrap(),
        third.canonical().unwrap()
    );
    let original = text.clone().into_bytes();
    fs::write(&path, &original).unwrap();
    let options = Options {
        sync_every: 0,
        no_fsync: true,
    };

    let store = Store::open(&path, options).unwrap();
    assert_eq!(fs::read(&path).unwrap(), original);
    let error = store
        .append(&event(4, "turn/end", 1, 0, json!({"reason": "complete"})))
        .expect_err("a damaged prefix makes the tail unprovable");
    assert_eq!(error.kind(), ErrorKind::Json);
    assert_eq!(fs::read(&path).unwrap(), original);
}

#[test]
fn unknown_versions_anywhere_refuse_writes_without_touching_bytes() {
    let dir = TempDir::new("future-version-write");
    let first = event(1, "session/start", 0, 0, json!({"model": "m"}));
    let third = event(3, "turn/start", 1, 0, json!({}));
    let v2 = "{\"v\":2,\"seq\":2,\"id\":\"e2\",\"ts\":2,\"session\":\"s1\",\"type\":\"turn/start\",\"payload\":{}}\n";
    let options = Options {
        sync_every: 0,
        no_fsync: true,
    };

    let tail_only = format!("{}{v2}", first.canonical().unwrap() + "\n");
    let path = dir.join("tail-v2.jsonl");
    fs::write(&path, tail_only.as_bytes()).unwrap();
    let error = Store::open(&path, options).err().expect("v2 tail");
    assert_eq!(error.kind(), ErrorKind::UnsupportedVersion);
    assert_eq!(fs::read(&path).unwrap(), tail_only.as_bytes());

    let mixed = format!(
        "{}\n{v2}{}\n",
        first.canonical().unwrap(),
        third.canonical().unwrap()
    );
    let mixed_path = dir.join("middle-v2.jsonl");
    fs::write(&mixed_path, mixed.as_bytes()).unwrap();
    let store = Store::open(&mixed_path, options).expect("tail is v1");
    let error = store
        .append(&event(4, "turn/end", 1, 0, json!({"reason": "complete"})))
        .expect_err("a v2 record in the middle must refuse the write");
    assert_eq!(error.kind(), ErrorKind::UnsupportedVersion);
    assert_eq!(fs::read(&mixed_path).unwrap(), mixed.as_bytes());

    let half = format!(
        "{}\n{v2}{}\n{{\"v\":1,\"seq\":4,\"id\":\"torn\"",
        first.canonical().unwrap(),
        third.canonical().unwrap()
    );
    let half_path = dir.join("middle-v2-half.jsonl");
    fs::write(&half_path, half.as_bytes()).unwrap();
    let store = Store::open(&half_path, options).expect("tail is v1 before the partial line");
    let error = store
        .append(&event(4, "turn/end", 1, 0, json!({"reason": "complete"})))
        .expect_err("a v2 record before a torn tail must refuse repair and write");
    assert_eq!(error.kind(), ErrorKind::UnsupportedVersion);
    assert_eq!(
        fs::read(&half_path).unwrap(),
        half.as_bytes(),
        "the refused repair must leave the torn tail and v2 bytes intact"
    );
}

#[test]
fn a_prune_event_replaces_the_tool_result_on_replay() {
    let full = "a full result that stays on the log";
    let marker = "[pruned: 33 bytes]";
    let events = vec![
        event(
            1,
            "session/start",
            0,
            0,
            json!({"cwd": "/work", "model": "m", "profile": "default"}),
        ),
        event(2, "turn/start", 1, 0, json!({})),
        event(3, "user/message", 1, 0, json!({"text": "read notes.txt"})),
        event(
            4,
            "assistant/message",
            1,
            1,
            json!({"text": "Reading.", "usage": {"prompt_tokens": 3, "completion_tokens": 1}}),
        ),
        event(
            5,
            "tool/call",
            1,
            1,
            json!({"callId": "call_1", "tool": "fs/read", "args": {"path": "notes.txt"}}),
        ),
        event(
            6,
            "tool/result",
            1,
            1,
            json!({"callId": "call_1", "tool": "fs/read", "ok": true, "output": full}),
        ),
        event(
            7,
            "compaction/prune",
            0,
            0,
            json!({
                "items": [{
                    "seq": 6,
                    "callId": "call_1",
                    "output": marker,
                    "bytesBefore": full.len(),
                    "bytesAfter": marker.len(),
                }],
                "bytesSaved": full.len() - marker.len(),
            }),
        ),
    ];
    let snapshot = Projection::project(&events).expect("prune folds");
    let message = snapshot
        .messages
        .iter()
        .find(|message| message.seq == 6)
        .expect("tool result stays present");
    assert_eq!(message.text, marker);
    let call = snapshot
        .tool_calls
        .iter()
        .find(|call| call.call_id == "call_1")
        .expect("tool call stays present");
    assert_eq!(call.output, marker);
}

#[test]
fn a_prune_event_with_a_missing_target_fails_the_fold() {
    let events = vec![
        event(
            1,
            "session/start",
            0,
            0,
            json!({"cwd": "/work", "model": "m", "profile": "default"}),
        ),
        event(
            2,
            "compaction/prune",
            0,
            0,
            json!({
                "items": [{
                    "seq": 99,
                    "callId": "call_1",
                    "output": "[pruned]",
                    "bytesBefore": 9,
                    "bytesAfter": 8,
                }],
                "bytesSaved": 1,
            }),
        ),
    ];
    let error = Projection::project(&events).expect_err("a missing target is malformed");
    assert_eq!(error.kind(), ErrorKind::Invalid);
}
