//! Forked children: an opt-in copy of the parent's completed turns.
//!
//! Every assertion reads the child log back (the log is the truth) and checks
//! the request the scripted provider actually received.

mod common;

use std::sync::Arc;

use common::*;
use h_agent_core::{Event, EventType};
use h_agent_subagent::{CallContext, Inherit, Options, Runner};
use serde_json::json;

const FIXED_NOW_MS: i64 = 1_777_863_721_000;

fn runner(dir: &TempDir, provider: Arc<ScriptedProvider>) -> Arc<Runner> {
    let mut opt = Options::new(
        provider,
        dir.path(),
        dir.path().join("workspace").to_string_lossy().into_owned(),
        "test-model",
    );
    opt.now = Arc::new(|| FIXED_NOW_MS);
    opt.clock = Arc::new(|| FIXED_NOW_MS);
    Arc::new(Runner::new(opt).expect("runner"))
}

fn ctx(inherit: Inherit) -> CallContext {
    CallContext {
        cancel: Default::default(),
        parent_session_id: "parent".into(),
        workspace: String::new(),
        inherit,
        ..CallContext::default()
    }
}

fn parent_log(dir: &TempDir) -> h_agent_core::Event {
    let path = dir.sessions().join("parent.jsonl");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("sessions dir");
    }
    let store = open_store(&path);
    let events = vec![
        Event::new(
            "parent",
            EventType::SESSION_START,
            Some(json!({"workspace": dir.path().join("workspace"), "model": "test-model"})),
        ),
        Event::new("parent", EventType::TURN_START, Some(json!({"number": 1}))),
        Event::new(
            "parent",
            EventType::USER_MESSAGE,
            Some(json!({"text": "parent question"})),
        ),
        Event::new(
            "parent",
            EventType::ASSISTANT_MESSAGE,
            Some(json!({"text": "parent answer", "usage": {"inputTokens": 42, "outputTokens": 7}})),
        ),
        Event::new(
            "parent",
            EventType::TOOL_CALL,
            Some(json!({"callId": "c1", "name": "echo", "args": {"x": 1}})),
        ),
        Event::new(
            "parent",
            EventType::TOOL_RESULT,
            Some(json!({"callId": "c1", "ok": true, "output": "echo ok"})),
        ),
        Event::new(
            "parent",
            EventType::ASSISTANT_MESSAGE,
            Some(json!({"text": "parent final"})),
        ),
        Event::new(
            "parent",
            EventType::TOOL_CALL,
            Some(
                json!({"callId": "s1", "name": "structured_output", "args": {"answer": "from parent"}}),
            ),
        ),
        Event::new(
            "parent",
            EventType::TOOL_RESULT,
            Some(json!({"callId": "s1", "ok": true, "output": "submitted"})),
        ),
        Event::new(
            "parent",
            EventType::TURN_END,
            Some(json!({"reason": "completed"})),
        ),
        // Current, unfinished parent turn: must not cross into the child.
        Event::new("parent", EventType::TURN_START, Some(json!({"number": 2}))),
        Event::new(
            "parent",
            EventType::USER_MESSAGE,
            Some(json!({"text": "unfinished parent message"})),
        ),
    ];
    for event in &events {
        store.append(event).expect("append parent event");
    }
    // Return the turn/end event with the seq the store assigned.
    read_events(&store)
        .into_iter()
        .find(|event| event.typ.as_str() == EventType::TURN_END.as_str())
        .expect("stored turn/end")
}

#[test]
fn fresh_is_still_the_default_and_does_not_copy_parent_history() {
    let dir = TempDir::new("fork-fresh-default");
    parent_log(&dir);
    let provider = Arc::new(ScriptedProvider::new(vec![text_response("fresh answer")]));
    let runner = runner(&dir, provider.clone());

    let out = runner
        .run(&ctx(Inherit::Fresh), "child task", "", "")
        .expect("child runs");
    let events = read_events_at(&dir.sessions().join(format!("{}.jsonl", out.id)));
    assert_dense(&events, &out.id);
    let descriptor = payload(first(&events, "subagent/descriptor").expect("descriptor"));
    assert!(descriptor.get("forkedFrom").is_none());
    assert_eq!(count(&events, "user/message"), 1);
    let requests = provider.requests();
    assert_eq!(requests.len(), 1);
    assert!(
        !requests[0]
            .messages
            .iter()
            .any(|message| message.content.contains("parent question")),
        "fresh child must not see parent history: {:?}",
        requests[0].messages
    );
}

#[test]
fn fork_copies_only_completed_parent_turns_and_records_provenance() {
    let dir = TempDir::new("fork-copy");
    let turn_end = parent_log(&dir);
    let provider = Arc::new(ScriptedProvider::new(vec![text_response("forked answer")]));
    let runner = runner(&dir, provider.clone());

    let child = runner
        .run(&ctx(Inherit::Fork), "child task", "", "")
        .expect("forked child runs");
    let events = read_events_at(&dir.sessions().join(format!("{}.jsonl", child.id)));
    assert_dense(&events, &child.id);

    // Descriptor comes before copied history and carries the fork point.
    assert_eq!(events[1].typ, "subagent/descriptor");
    let descriptor = payload(&events[1]);
    assert_eq!(descriptor["forkedFrom"], json!("parent"));
    assert_eq!(descriptor["forkedAtSeq"], json!(turn_end.seq));
    assert_eq!(descriptor["forkedEvents"], json!(7));

    let texts: Vec<String> = events
        .iter()
        .filter(|event| {
            event.typ.as_str() == "user/message" || event.typ.as_str() == "assistant/message"
        })
        .filter_map(|event| {
            payload(event)
                .get("text")
                .and_then(|value| value.as_str())
                .map(str::to_string)
        })
        .collect();
    assert_eq!(
        texts,
        vec![
            "parent question".to_string(),
            "parent answer".to_string(),
            "parent final".to_string(),
            "child task".to_string(),
            "forked answer".to_string(),
        ]
    );
    assert!(
        !texts.iter().any(|text| text.contains("unfinished parent")),
        "an in-progress parent turn must not be copied: {texts:?}"
    );

    // Parent usage must not be charged to the child, and the parent's
    // structured_output submission must not be mistaken for the child's own.
    assert_eq!(child.usage.input_tokens, 0);
    assert_eq!(child.usage.output_tokens, 0);
    assert_eq!(
        child.turns, 1,
        "copied parent turns are context, not child turns"
    );
    assert_eq!(child.text, "forked answer");
    let timing = h_agent_subagent::of_child(dir.path(), &child.id).expect("child timing");
    assert_eq!(timing.turns, 1, "timing counts only the child's own turns");
    assert!(child.structured.is_none());
    assert_eq!(
        count(&events, "tool/call"),
        1,
        "only the ordinary parent tool call survives"
    );
    assert_eq!(count(&events, "tool/result"), 1);
    assert_eq!(
        payload(first(&events, "tool/call").expect("tool call"))["name"],
        json!("echo")
    );

    // The model request starts with the copied parent transcript, then the
    // child's own prompt.
    let requests = provider.requests();
    assert_eq!(requests.len(), 1);
    let contents: Vec<&str> = requests[0]
        .messages
        .iter()
        .map(|message| message.content.as_str())
        .collect();
    assert!(contents.contains(&"parent question"), "{contents:?}");
    assert!(contents.contains(&"parent answer"), "{contents:?}");
    assert!(contents.contains(&"child task"), "{contents:?}");
    assert!(!contents.iter().any(|c| c.contains("unfinished parent")));
}

#[test]
fn fork_with_no_completed_parent_turn_starts_empty_and_still_records_the_source() {
    let dir = TempDir::new("fork-empty");
    let path = dir.sessions().join("parent.jsonl");
    std::fs::create_dir_all(dir.sessions()).expect("sessions dir");
    let store = open_store(&path);
    store
        .append(&Event::new(
            "parent",
            EventType::TURN_START,
            Some(json!({"number": 1})),
        ))
        .expect("append open turn");
    let provider = Arc::new(ScriptedProvider::new(vec![text_response("child answer")]));
    let runner = runner(&dir, provider.clone());

    let out = runner
        .run(&ctx(Inherit::Fork), "child task", "", "")
        .expect("child runs");
    let events = read_events_at(&dir.sessions().join(format!("{}.jsonl", out.id)));
    let descriptor = payload(first(&events, "subagent/descriptor").expect("descriptor"));
    assert_eq!(descriptor["forkedFrom"], json!("parent"));
    assert_eq!(descriptor["forkedAtSeq"], json!(0));
    assert_eq!(count(&events, "user/message"), 1);
    assert_eq!(
        payload(first(&events, "user/message").unwrap())["text"],
        json!("child task")
    );
}

#[test]
fn fork_with_a_missing_parent_log_fails_closed() {
    let dir = TempDir::new("fork-missing");
    let provider = Arc::new(ScriptedProvider::new(vec![text_response("never")]));
    let runner = runner(&dir, provider.clone());
    let err = runner
        .run(&ctx(Inherit::Fork), "child task", "", "")
        .expect_err("missing parent must refuse");
    assert!(
        err.message().contains("parent session log does not exist"),
        "{}",
        err.message()
    );
    assert!(provider.requests().is_empty(), "no model request may run");
    assert!(
        child_ids(dir.path()).is_empty(),
        "no child log may be created"
    );
}

#[test]
fn fork_is_a_one_time_snapshot_not_a_live_link() {
    let dir = TempDir::new("fork-snapshot");
    let turn_end = parent_log(&dir);
    let provider = Arc::new(ScriptedProvider::new(vec![text_response("first")]));
    let runner = runner(&dir, provider.clone());
    let child = runner
        .run(&ctx(Inherit::Fork), "child task", "", "")
        .expect("child runs");
    let before = read_events_at(&dir.sessions().join(format!("{}.jsonl", child.id)));

    // Append a new completed turn to the parent after the fork.
    let parent_store = open_store(&dir.sessions().join("parent.jsonl"));
    parent_store
        .append(&Event::new(
            "parent",
            EventType::ASSISTANT_MESSAGE,
            Some(json!({"text": "later parent answer"})),
        ))
        .expect("append");
    parent_store
        .append(&Event::new(
            "parent",
            EventType::TURN_END,
            Some(json!({"reason": "completed"})),
        ))
        .expect("append");

    let after = read_events_at(&dir.sessions().join(format!("{}.jsonl", child.id)));
    assert_eq!(
        before.len(),
        after.len(),
        "child log must not follow the parent"
    );
    assert!(
        !after
            .iter()
            .any(|event| payload(event).to_string().contains("later parent answer")),
        "later parent turns must not enter an existing fork"
    );
    assert_eq!(
        payload(first(&after, "subagent/descriptor").unwrap())["forkedAtSeq"],
        json!(turn_end.seq)
    );
}

#[test]
fn fork_carries_a_parent_compaction_summary_and_translates_its_range() {
    let dir = TempDir::new("fork-compaction");
    let workspace = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let path = dir.sessions().join("parent.jsonl");
    std::fs::create_dir_all(dir.sessions()).expect("sessions dir");
    let store = open_store(&path);
    store
        .append(&Event::new(
            "parent",
            EventType::SESSION_START,
            Some(json!({"workspace": workspace, "model": "test-model"})),
        ))
        .expect("session");
    store
        .append(&Event::new(
            "parent",
            EventType::TURN_START,
            Some(json!({"number": 1})),
        ))
        .expect("turn start");
    let old_user = store
        .append(&Event::new(
            "parent",
            EventType::USER_MESSAGE,
            Some(json!({"text": "old compacted question"})),
        ))
        .expect("old user");
    let old_answer = store
        .append(&Event::new(
            "parent",
            EventType::ASSISTANT_MESSAGE,
            Some(json!({"text": "old compacted answer"})),
        ))
        .expect("old answer");
    store
        .append(&Event::new(
            "parent",
            EventType::COMPACTION_SUMMARY,
            Some(json!({
                "summary": "compacted parent context",
                "replaces": {"from": old_user, "to": old_answer}
            })),
        ))
        .expect("summary");
    store
        .append(&Event::new(
            "parent",
            EventType::USER_MESSAGE,
            Some(json!({"text": "recent parent question"})),
        ))
        .expect("recent user");
    store
        .append(&Event::new(
            "parent",
            EventType::ASSISTANT_MESSAGE,
            Some(json!({"text": "recent parent answer"})),
        ))
        .expect("recent answer");
    store
        .append(&Event::new(
            "parent",
            EventType::TURN_END,
            Some(json!({"reason": "completed"})),
        ))
        .expect("turn end");

    let provider = Arc::new(ScriptedProvider::new(vec![text_response("forked answer")]));
    let runner = runner(&dir, provider.clone());
    let child = runner
        .run(&ctx(Inherit::Fork), "child task", "", "")
        .expect("forked child runs");
    let events = read_events_at(&dir.sessions().join(format!("{}.jsonl", child.id)));
    assert_dense(&events, &child.id);
    let descriptor = payload(&events[1]);
    assert_eq!(descriptor["forkedFrom"], json!("parent"));
    assert_eq!(descriptor["forkedEvents"], json!(7));

    let summary = first(&events, "compaction/summary").expect("summary copied");
    let replaces = &payload(summary)["replaces"];
    let from = replaces["from"].as_u64().expect("mapped from");
    let to = replaces["to"].as_u64().expect("mapped to");
    assert!(from < to, "mapped range keeps order: {replaces}");
    assert_ne!(from, old_user, "range is translated to child seqs");
    assert!(
        events
            .iter()
            .filter(|event| event.typ.as_str() == "user/message"
                || event.typ.as_str() == "assistant/message")
            .map(|event| event.seq)
            .collect::<Vec<_>>()
            .iter()
            .filter(|seq| **seq >= from && **seq <= to)
            .count()
            >= 2,
        "mapped range covers the copied old messages"
    );

    let requests = provider.requests();
    assert_eq!(requests.len(), 1);
    let contents: Vec<&str> = requests[0]
        .messages
        .iter()
        .map(|message| message.content.as_str())
        .collect();
    assert!(
        contents
            .iter()
            .any(|text| text.contains("compacted parent context")),
        "summary must reach the child model: {contents:?}"
    );
    assert!(
        contents
            .iter()
            .any(|text| text.contains("recent parent question")),
        "{contents:?}"
    );
    assert!(
        contents
            .iter()
            .any(|text| text.contains("recent parent answer")),
        "{contents:?}"
    );
    assert!(
        !contents
            .iter()
            .any(|text| text.contains("old compacted question")),
        "summarised parent messages stay hidden: {contents:?}"
    );
    assert!(
        !contents
            .iter()
            .any(|text| text.contains("old compacted answer")),
        "summarised parent messages stay hidden: {contents:?}"
    );
}

#[test]
fn tool_schema_advertises_inherit_and_decode_keeps_it() {
    let schema = h_agent_subagent::tool_schema();
    assert_eq!(
        schema["properties"]["inherit"]["enum"],
        json!(["fresh", "fork"])
    );
    let parsed: h_agent_subagent::DelegateArgs =
        serde_json::from_value(json!({"prompt": "x", "inherit": "fork"})).expect("args");
    assert_eq!(parsed.inherit.as_deref(), Some("fork"));
}

/// A backend that says whether it can start a child from the parent snapshot.
struct ForkRecorder {
    fork: bool,
    seen: std::sync::Mutex<Vec<h_agent_subagent::BackendRequest>>,
}

impl h_agent_subagent::Backend for ForkRecorder {
    fn name(&self) -> &str {
        "fork-recorder"
    }

    fn forks_parent_history(&self) -> bool {
        self.fork
    }

    fn call(
        &self,
        request: &h_agent_subagent::BackendRequest,
    ) -> h_agent_core::Result<h_agent_subagent::BackendOutcome> {
        self.seen.lock().expect("seen").push(request.clone());
        Ok(h_agent_subagent::BackendOutcome::success(
            "sess-9",
            "forked out of process",
            1,
            1,
        ))
    }
}

fn backend_runner(
    dir: &TempDir,
    recorder: Arc<ForkRecorder>,
) -> Arc<Runner> {
    let mut opt = Options::new(
        Arc::new(ScriptedProvider::new(vec![])),
        dir.path(),
        dir.path().join("workspace").to_string_lossy().into_owned(),
        "test-model",
    );
    opt.now = Arc::new(|| FIXED_NOW_MS);
    opt.clock = Arc::new(|| FIXED_NOW_MS);
    let registered: Arc<dyn h_agent_subagent::Backend> = recorder.clone();
    opt.providers
        .register(registered)
        .expect("register fork recorder");
    opt.backend_name = Some("fork-recorder".into());
    Arc::new(Runner::new(opt).expect("runner"))
}

/// The out-of-process backend that advertises fork support is asked to fork;
/// one that does not is refused before any request is sent (fail closed).
#[test]
fn a_fork_capable_backend_is_asked_to_fork_and_a_plain_one_is_refused() {
    let dir = TempDir::new("fork-backend");
    parent_log(&dir);

    let plain = Arc::new(ForkRecorder {
        fork: false,
        seen: std::sync::Mutex::new(Vec::new()),
    });
    let runner = backend_runner(&dir, plain.clone());
    let error = runner
        .run(&ctx(Inherit::Fork), "child task", "", "")
        .expect_err("a backend that cannot fork must fail closed");
    assert!(
        error.message().contains("does not advertise fork support"),
        "{}",
        error.message()
    );
    assert!(
        plain.seen.lock().expect("seen").is_empty(),
        "no request may be sent to a backend that cannot fork"
    );

    let forking = Arc::new(ForkRecorder {
        fork: true,
        seen: std::sync::Mutex::new(Vec::new()),
    });
    let runner = backend_runner(&dir, forking.clone());
    let child = runner
        .run(&ctx(Inherit::Fork), "child task", "", "")
        .expect("a fork-capable backend runs the child");
    assert_eq!(child.id, "sess-9");
    {
        let seen = forking.seen.lock().expect("seen");
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].op, "run");
        assert_eq!(
            seen[0].inherit.as_deref(),
            Some("fork"),
            "the worker is told to copy the parent's completed turns"
        );
        assert_eq!(seen[0].parent.as_deref(), Some("parent"));
        assert_eq!(
            seen[0].data_dir.as_deref(),
            Some(dir.path().to_string_lossy().as_ref()),
            "the worker reads the parent log from the same data directory"
        );
    }

    // A fresh child to the same backend carries no inherit field.
    runner
        .run(&ctx(Inherit::Fresh), "another task", "", "")
        .expect("fresh child runs");
    let seen = forking.seen.lock().expect("seen");
    assert_eq!(seen.len(), 2);
    assert!(
        seen[1].inherit.is_none(),
        "fresh must not ask the worker to fork: {:?}",
        seen[1].inherit
    );
}
