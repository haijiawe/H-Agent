//! Cold resume: a continuable child stays resumable after it settles, driven
//! entirely by its durable log, so a *different* `Runner` (a stand-in for a new
//! process) can append another turn. One-shot children refuse; a hostile id is
//! rejected before any path is built.

mod common;

use std::sync::Arc;

use common::*;
use h_agent_agent::Cancel;
use h_agent_subagent::{CallContext, Delivery, Mode, Options, Runner};
use h_agent_tool::Call;

const FIXED_NOW_MS: i64 = 1_777_863_721_000;

fn runner_with(dir: &TempDir, provider: Arc<ScriptedProvider>) -> Arc<Runner> {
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

fn ctx(dir: &TempDir) -> CallContext {
    CallContext {
        cancel: Cancel::default(),
        parent_session_id: String::new(),
        workspace: dir.path().join("workspace").to_string_lossy().into_owned(),
        ..CallContext::default()
    }
}

fn child_events(dir: &TempDir, id: &str) -> Vec<h_agent_core::Event> {
    read_events_at(&dir.sessions().join(format!("{id}.jsonl")))
}

fn wait_until(mut ready: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !ready() {
        assert!(
            std::time::Instant::now() < deadline,
            "condition never became true"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn a_continuable_child_can_be_resumed_by_a_fresh_runner() {
    let dir = TempDir::new("resume-ok");
    let provider = Arc::new(ScriptedProvider::new(vec![
        text_response("first answer"),
        text_response("second answer"),
    ]));

    let first_runner = runner_with(&dir, provider.clone());
    let first_run = first_runner
        .run_child(
            &ctx(&dir),
            "do the first task",
            "",
            "",
            None,
            Mode::Continuable,
            Some("worker"),
        )
        .expect("first run");
    assert_eq!(first_run.text, "first answer");
    assert_eq!(first_run.mode, Mode::Continuable);

    // A continuable child is never terminal: no session/end, and it carries a
    // continuable descriptor.
    let events = child_events(&dir, &first_run.id);
    assert!(
        last(&events, "session/end").is_none(),
        "a continuable child must stay open"
    );
    let descriptor = first(&events, "subagent/descriptor").expect("descriptor");
    let payload = payload(descriptor);
    assert_eq!(payload["mode"], serde_json::json!("continuable"));

    // A brand-new Runner stands in for a new process; it resumes the same log.
    let second_runner = runner_with(&dir, provider);
    let second = second_runner
        .resume(&first_run.id, "do the second task", "", "")
        .expect("resume");
    assert_eq!(second.text, "second answer");
    assert_eq!(second.turns, 2, "the second turn appended to the same log");

    let after = child_events(&dir, &first_run.id);
    assert_eq!(count(&after, "turn/end"), 2, "two turns in one log");
    assert!(
        last(&after, "session/end").is_none(),
        "still open after a resume"
    );
}

#[test]
fn a_one_shot_child_refuses_to_resume() {
    let dir = TempDir::new("resume-oneshot");
    let provider = Arc::new(ScriptedProvider::new(vec![text_response("done")]));
    let runner = runner_with(&dir, provider.clone());
    let out = runner
        .run_child(&ctx(&dir), "task", "", "", None, Mode::OneShot, None)
        .expect("one-shot run");
    // A one-shot child wrote its terminal record.
    let events = child_events(&dir, &out.id);
    assert!(last(&events, "session/end").is_some());

    let err = runner_with(&dir, provider)
        .resume(&out.id, "more work", "", "")
        .expect_err("one-shot cannot resume");
    assert!(
        err.message().contains("one-shot") || err.message().contains("session/end"),
        "unexpected error: {}",
        err.message()
    );
}

#[test]
fn resume_rejects_an_id_that_is_not_a_child_id() {
    let dir = TempDir::new("resume-bad");
    let provider = Arc::new(ScriptedProvider::new(vec![]));
    let err = runner_with(&dir, provider)
        .resume("../../etc/passwd", "x", "", "")
        .expect_err("hostile id is refused before any path is built");
    assert!(
        err.message().contains("not a child id"),
        "unexpected error: {}",
        err.message()
    );
}

#[test]
fn the_subagent_tool_resumes_a_continuable_child_by_id() {
    let dir = TempDir::new("resume-tool");
    let provider = Arc::new(ScriptedProvider::new(vec![
        text_response("first answer"),
        text_response("second answer"),
    ]));
    let runner = runner_with(&dir, provider);
    let tool = runner.tool();

    let first = tool.call(Call::new(
        "c1",
        "subagent",
        serde_json::json!({"prompt": "start the job", "continuable": true}),
        "",
    ));
    assert!(first.is_ok(), "{first:?}");
    // A continuable child's result carries its own words plus the bracketed
    // guidance naming the session id to resume: the parent model reads the
    // output text, not the tool result meta.
    assert!(first.output.starts_with("first answer"), "{}", first.output);
    let id = first.meta["sessionId"]
        .as_str()
        .expect("session id")
        .to_string();
    assert!(
        first.output.ends_with(&format!(
            "[continuable; continue this session with subagent resume={id}]"
        )),
        "{}",
        first.output
    );

    let second = tool.call(Call::new(
        "c2",
        "subagent",
        serde_json::json!({"prompt": "now the second half", "resume": id}),
        "",
    ));
    assert!(second.is_ok(), "{second:?}");
    assert!(
        second.output.starts_with("second answer"),
        "{}",
        second.output
    );
    assert!(
        second.output.contains(&format!("subagent resume={id}")),
        "{}",
        second.output
    );
    assert_eq!(second.meta["turns"], serde_json::json!(2));
}

#[test]
fn resuming_an_unknown_child_is_a_reported_failure_not_a_panic() {
    let dir = TempDir::new("resume-missing");
    let provider = Arc::new(ScriptedProvider::new(vec![]));
    let runner = runner_with(&dir, provider);
    let res = runner.tool().call(Call::new(
        "c1",
        "subagent",
        serde_json::json!({"prompt": "x", "resume": "20260101-000000-deadbeef"}),
        "",
    ));
    assert!(res.is_error, "expected a failure, got ok: {res:?}");
    // The code names the cause, not just "something went wrong": a `resume`
    // that names a child nobody ever created is `not_resumable`, which is what
    // a caller can act on. `subagent_failed` is reserved for a child that was
    // admitted and then failed while running.
    assert_eq!(
        res.code,
        h_agent_subagent::error_code::Code::NotResumable.as_str()
    );
    assert!(
        res.output.contains("no such child session"),
        "unexpected message: {}",
        res.output
    );
}

#[test]
fn interrupting_an_unknown_child_reports_false() {
    // No live child registered under that id, so there is nothing to stop; the
    // control surface must say so rather than claim a stop it did not perform.
    let dir = TempDir::new("interrupt-unknown");
    let provider = Arc::new(ScriptedProvider::new(vec![]));
    let runner = runner_with(&dir, provider);
    assert!(!runner.interrupt("no-such-child"), "no live child => false");
}

#[test]
fn a_child_remembers_its_depth_across_a_cold_resume() {
    // The depth of a child is a property of where it was created, written into
    // its own `session/start` as `delegationDepth`. A cold resume in a fresh
    // process (a new Runner whose own depth is 0) must read that header, not
    // start counting from zero — otherwise grandchildren could exceed maxDepth.
    let dir = TempDir::new("depth-cold");
    let provider = Arc::new(ScriptedProvider::new(vec![
        text_response("first answer"),
        text_response("second answer"),
    ]));
    let runner = runner_with(&dir, provider);
    let first = runner
        .run_child(&ctx(&dir), "go", "", "", None, Mode::Continuable, None)
        .expect("first run");
    // The root runner is at depth 0, so its child is at depth 1.
    assert_eq!(first.depth, 1);

    // The header records it.
    let events = child_events(&dir, &first.id);
    let head = events
        .iter()
        .find(|e| e.typ == h_agent_core::EventType::SESSION_START.as_str())
        .and_then(|e| e.payload.clone())
        .expect("session/start payload");
    assert_eq!(head["delegationDepth"], serde_json::json!(1));

    // A resume from the same (depth 0) runner keeps depth at 1, read from the log.
    let second = runner
        .deliver(&first.id, "again", Delivery::Queue)
        .expect("resume");
    assert_eq!(
        second.depth, 1,
        "depth must come from the header, not reset"
    );
}

#[test]
fn deliver_appends_a_turn_like_resume() {
    // A delivery to a continuable child is a turn append (the synchronous
    // model); it must behave exactly like a resume and report the new turn count.
    let dir = TempDir::new("deliver");
    let provider = Arc::new(ScriptedProvider::new(vec![
        text_response("first answer"),
        text_response("second answer"),
    ]));
    let runner = runner_with(&dir, provider);
    let first = runner
        .run_child(&ctx(&dir), "go", "", "", None, Mode::Continuable, None)
        .expect("first run");
    assert_eq!(first.turns, 1);
    let second = runner
        .deliver(&first.id, "again", Delivery::Queue)
        .expect("deliver");
    assert_eq!(second.turns, 2);
    assert_eq!(second.text, "second answer");
}

/// The asynchronous shape: `spawn` returns immediately and the settlement
/// arrives later as a `next-turn` message on the parent log. Nothing is handed
/// back through memory, so a parent that was restarted in between still finds
/// the notice -- which is the whole point of putting it in the queue.
#[test]
fn a_spawned_child_leaves_its_settlement_in_the_parent_queue() {
    let dir = TempDir::new("spawn-settle");
    std::fs::create_dir_all(dir.sessions()).expect("sessions dir");
    let parent_log = dir.sessions().join("parent.jsonl");
    {
        // Give the parent log a header, the way a real session has one.
        let mut opt = Options::new(
            std::sync::Arc::new(ScriptedProvider::new(Vec::new())),
            dir.path(),
            dir.path().join("workspace").to_string_lossy().into_owned(),
            "test-model".to_string(),
        );
        opt.parent_session_id = "parent".into();
        opt.parent_log = Some(parent_log.clone());
        let runner = std::sync::Arc::new(Runner::new(opt).expect("runner"));
        let ctx = CallContext {
            workspace: dir.path().join("workspace").to_string_lossy().into_owned(),
            parent_session_id: "parent".into(),
            ..CallContext::default()
        };

        let provider = std::sync::Arc::new(ScriptedProvider::new(vec![Response::Deltas(vec![
            h_agent_llm::Delta {
                text: "the child is done".into(),
                stop_reason: Some("stop".into()),
                ..Default::default()
            },
        ])]));
        let mut child_opt = Options::new(
            provider,
            dir.path(),
            dir.path().join("workspace").to_string_lossy().into_owned(),
            "test-model".to_string(),
        );
        child_opt.parent_session_id = "parent".into();
        child_opt.parent_log = Some(parent_log.clone());
        let child_runner = std::sync::Arc::new(Runner::new(child_opt).expect("runner"));

        child_runner
            .spawn(ctx, "do the thing", Some("agent-1".into()))
            .expect("spawn");
        drop(runner);

        // Wait for the background thread to leave its notice. Bounded, because
        // a test that hangs forever is worse than one that fails.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let store =
                h_agent_session::Store::open(&parent_log, h_agent_session::Options::default())
                    .expect("parent store");
            let mut events = Vec::new();
            store
                .read_from(0, |ev| {
                    events.push(ev.clone());
                    Ok(())
                })
                .expect("read parent log");
            let inbox = h_agent_agent::inbox::fold(&events);
            if let Some(msg) = inbox.next_turn.first() {
                assert!(
                    msg.text.contains("the child is done"),
                    "the notice quotes what the child said: {}",
                    msg.text
                );
                assert!(
                    msg.text.contains("agent-1"),
                    "and it names the child: {}",
                    msg.text
                );
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "no settlement arrived within the deadline"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

/// A runner that cannot deliver must say so instead of spawning a thread whose
/// only outcome is a lost result.
#[test]
fn spawn_without_a_parent_log_is_refused() {
    let dir = TempDir::new("spawn-nolog");
    std::fs::create_dir_all(dir.sessions()).expect("sessions dir");
    let mut opt = Options::new(
        std::sync::Arc::new(ScriptedProvider::new(Vec::new())),
        dir.path(),
        dir.path().join("workspace").to_string_lossy().into_owned(),
        "test-model".to_string(),
    );
    opt.parent_session_id = "parent".into();
    let runner = std::sync::Arc::new(Runner::new(opt).expect("runner"));
    let err = runner
        .spawn(CallContext::default(), "anything", None)
        .expect_err("a runner with no parent log cannot deliver");
    assert!(
        err.message().contains("parent log"),
        "the refusal has to name the reason: {}",
        err.message()
    );
}

/// The tool-level shape of a background delegation: the call returns at once
/// with no answer, and the answer shows up later on the parent log as an
/// inbox message. A schema is refused because a background child has nowhere
/// to put a structured result.
#[test]
fn a_background_delegation_answers_later_through_the_queue() {
    let dir = TempDir::new("spawn-tool");
    std::fs::create_dir_all(dir.sessions()).expect("sessions dir");
    let parent_log = dir.sessions().join("parent.jsonl");
    {
        let store = h_agent_session::Store::open(&parent_log, h_agent_session::Options::default())
            .expect("parent store");
        store
            .append(&h_agent_core::Event::new(
                "parent",
                h_agent_core::EventType::SESSION_START,
                Some(serde_json::json!({"workspace": "w", "model": "test-model", "startedBy": "cli"})),
            ))
            .expect("append");
    }

    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(vec![
        h_agent_llm::Delta {
            text: "background answer".into(),
            stop_reason: Some("stop".into()),
            ..Default::default()
        },
    ])]));
    let mut opt = Options::new(
        provider,
        dir.path(),
        dir.path().join("workspace").to_string_lossy().into_owned(),
        "test-model".to_string(),
    );
    opt.parent_session_id = "parent".into();
    opt.parent_log = Some(parent_log.clone());
    let runner = Arc::new(Runner::new(opt).expect("runner"));
    let tool = runner.tool();

    let call = Call::new(
        "c1",
        "subagent",
        serde_json::json!({"prompt": "do it in the background", "background": true}),
        dir.path().join("workspace").to_string_lossy().into_owned(),
    );
    let out = tool.call(call);
    assert!(
        !out.is_error,
        "starting a background child is not a failure: {}",
        out.output
    );
    assert!(
        out.output.contains("background"),
        "the caller is told it is running in the background: {}",
        out.output
    );
    assert!(
        out.meta.get("background").is_some(),
        "the result is marked so a reader can tell it did not wait"
    );
    let started_id = out.meta["sessionId"]
        .as_str()
        .expect("background start returns the created session id immediately")
        .to_string();
    assert!(
        dir.sessions().join(format!("{started_id}.jsonl")).exists(),
        "the child log exists before the tool result is returned"
    );
    assert!(
        out.meta.get("subagentCatalog").is_some(),
        "the catalog row is handed to the parent loop on the start result"
    );

    // A schema has no path back: the answer arrives as prose, not as a tool
    // result, so promising structured output would be a lie.
    let bad = tool.call(Call::new(
        "c2",
        "subagent",
        serde_json::json!({"prompt": "x", "background": true, "schema": {"type": "object"}}),
        dir.path().join("workspace").to_string_lossy().into_owned(),
    ));
    assert!(bad.is_error);
    assert!(bad
        .output
        .contains("background child cannot report a schema"));

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let store = h_agent_session::Store::open(&parent_log, h_agent_session::Options::default())
            .expect("parent store");
        let mut events = Vec::new();
        store
            .read_from(0, |ev| {
                events.push(ev.clone());
                Ok(())
            })
            .expect("read");
        let inbox = h_agent_agent::inbox::fold(&events);
        if let Some(msg) = inbox.next_turn.first() {
            assert!(
                msg.text.contains("background answer"),
                "the notice quotes the child: {}",
                msg.text
            );
            assert!(
                msg.text.contains(&started_id),
                "the notice names the same session the start returned: {}",
                msg.text
            );
            return;
        }
        assert!(std::time::Instant::now() < deadline, "no notice arrived");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Background delegation must carry the same per-call inputs as the foreground
/// shape: model/system overrides are honoured and a default background child is
/// one-shot (it writes `session/end` when it settles).
#[test]
fn a_background_delegation_honours_model_system_and_the_requested_mode() {
    let dir = TempDir::new("spawn-overrides");
    std::fs::create_dir_all(dir.sessions()).expect("sessions dir");
    let parent_log = dir.sessions().join("parent.jsonl");
    {
        let store = h_agent_session::Store::open(&parent_log, h_agent_session::Options::default())
            .expect("parent store");
        store
            .append(&h_agent_core::Event::new(
                "parent",
                h_agent_core::EventType::SESSION_START,
                Some(serde_json::json!({"workspace": "w", "model": "test-model", "startedBy": "cli"})),
            ))
            .expect("append");
    }

    let provider = Arc::new(ScriptedProvider::new(vec![text_response("bg done")]));
    let mut opt = Options::new(
        provider.clone(),
        dir.path(),
        dir.path().join("workspace").to_string_lossy().into_owned(),
        "test-model".to_string(),
    );
    opt.parent_session_id = "parent".into();
    opt.parent_log = Some(parent_log.clone());
    let runner = Arc::new(Runner::new(opt).expect("runner"));
    let out = runner.tool().call(Call::new(
        "c1",
        "subagent",
        serde_json::json!({
            "prompt": "do it in the background",
            "background": true,
            "model": "bg-model",
            "system": "background rule",
        }),
        dir.path().join("workspace").to_string_lossy().into_owned(),
    ));
    assert!(!out.is_error, "{}", out.output);
    assert_eq!(
        out.meta["sessionId"].as_str().map(|id| !id.is_empty()),
        Some(true),
        "the start result names the child before it finishes"
    );

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let child_id = loop {
        let path = std::fs::read_dir(dir.sessions())
            .expect("sessions")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .find(|path| {
                path.file_name().and_then(|name| name.to_str()) != Some("parent.jsonl")
                    && path.extension().and_then(|ext| ext.to_str()) == Some("jsonl")
            });
        if let Some(path) = path {
            let events = read_events_at(&path);
            if last(&events, "session/end").is_some() {
                break (path, events);
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "background child did not settle"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    let (_path, events) = child_id;
    let head = first(&events, "session/start").expect("session start");
    let head = payload(head);
    assert_eq!(head["model"], serde_json::json!("bg-model"));
    assert_eq!(head["system"], serde_json::json!("background rule"));
    assert_eq!(
        payload(last(&events, "subagent/descriptor").expect("descriptor"))["mode"],
        serde_json::json!("one-shot"),
        "continuable was not requested, so a background child is one-shot"
    );
    assert_eq!(provider.requests()[0].model, "bg-model");
}

/// Continuing a session asynchronously uses the same child log: the tool
/// returns at once with the known session id, and this turn's answer arrives
/// later as a parent inbox notice that carries the id for further turns.
#[test]
fn a_background_resume_continues_the_same_child_and_delivers_its_notice_later() {
    let dir = TempDir::new("resume-background");
    std::fs::create_dir_all(dir.sessions()).expect("sessions dir");
    let parent_log = dir.sessions().join("parent.jsonl");
    {
        let store = h_agent_session::Store::open(&parent_log, h_agent_session::Options::default())
            .expect("parent store");
        store
            .append(&h_agent_core::Event::new(
                "parent",
                h_agent_core::EventType::SESSION_START,
                Some(serde_json::json!({"workspace": "w", "model": "test-model", "startedBy": "cli"})),
            ))
            .expect("append");
    }

    let provider = Arc::new(ScriptedProvider::new(vec![
        text_response("first answer"),
        text_response("second answer"),
    ]));
    let mut opt = Options::new(
        provider,
        dir.path(),
        dir.path().join("workspace").to_string_lossy().into_owned(),
        "test-model".to_string(),
    );
    opt.parent_session_id = "parent".into();
    opt.parent_log = Some(parent_log.clone());
    let runner = Arc::new(Runner::new(opt).expect("runner"));
    let tool = runner.tool();

    let first = tool.call(Call::new(
        "c1",
        "subagent",
        serde_json::json!({"prompt": "start the job", "continuable": true}),
        dir.path().join("workspace").to_string_lossy().into_owned(),
    ));
    assert!(!first.is_error, "{}", first.output);
    let id = first.meta["sessionId"]
        .as_str()
        .expect("session id")
        .to_string();

    let again = tool.call(Call::new(
        "c2",
        "subagent",
        serde_json::json!({
            "prompt": "continue the job",
            "resume": id,
            "background": true,
        }),
        dir.path().join("workspace").to_string_lossy().into_owned(),
    ));
    assert!(!again.is_error, "{}", again.output);
    assert_eq!(again.meta.get("background"), Some(&serde_json::json!(true)));
    assert_eq!(again.meta.get("sessionId"), Some(&serde_json::json!(id)));

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let store = h_agent_session::Store::open(&parent_log, h_agent_session::Options::default())
            .expect("parent store");
        let mut events = Vec::new();
        store
            .read_from(0, |ev| {
                events.push(ev.clone());
                Ok(())
            })
            .expect("read");
        let inbox = h_agent_agent::inbox::fold(&events);
        if let Some(msg) = inbox.next_turn.first() {
            assert!(msg.text.contains("second answer"), "{}", msg.text);
            assert!(
                msg.text.contains(&id),
                "the notice names the session: {}",
                msg.text
            );
            assert!(msg.text.contains("continuable"), "{}", msg.text);
            break;
        }
        assert!(std::time::Instant::now() < deadline, "no notice arrived");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let events = child_events(&dir, &id);
    assert_eq!(
        count(&events, "turn/end"),
        2,
        "same child log got a second turn"
    );
    assert!(last(&events, "session/end").is_none(), "still continuable");
}

/// A child interrupted mid-turn is not a finished task. A continuable child
/// keeps its log, the cancelled tool result says to resume it, and resuming
/// appends the next turn to the same session instead of starting over.
#[test]
fn an_interrupted_continuable_child_is_resumed_in_place() {
    let dir = TempDir::new("resume-interrupted");
    let gate = Gate::default();
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::BlockThen(gate.clone(), vec![text("never delivered"), stop("stop")]),
        text_response("finished after resume"),
    ]));
    let runner = runner_with(&dir, provider.clone());
    let workspace = dir.path().join("workspace").to_string_lossy().into_owned();

    let worker = {
        let runner = Arc::clone(&runner);
        let workspace = workspace.clone();
        std::thread::spawn(move || {
            runner.tool().call(Call::new(
                "call-interrupt",
                "subagent",
                serde_json::json!({"prompt": "start the task", "continuable": true}),
                workspace,
            ))
        })
    };
    wait_until(|| provider.reached() >= 1);
    assert!(
        runner.options().canceller.cancel_call("call-interrupt"),
        "the running delegation must have registered its cancel token"
    );
    gate.open();
    let cancelled = worker.join().expect("worker thread");

    assert!(cancelled.is_error);
    assert_eq!(cancelled.code, h_agent_tool::CODE_CANCELLED);
    let id = cancelled.meta["sessionId"]
        .as_str()
        .expect("cancelled result still names its session")
        .to_string();
    assert_eq!(cancelled.meta["mode"], serde_json::json!("continuable"));
    assert_eq!(cancelled.meta["resumable"], serde_json::json!(true));
    assert_eq!(cancelled.meta["stopReason"], serde_json::json!("aborted"));
    assert!(
        cancelled.output.contains(&format!("resume={id}")),
        "the result tells the parent to continue the same session: {}",
        cancelled.output
    );

    let events = child_events(&dir, &id);
    assert_eq!(
        payload(last(&events, "turn/end").expect("turn end"))["reason"],
        serde_json::json!("cancelled")
    );
    assert!(
        last(&events, "session/end").is_none(),
        "an interrupted continuable child keeps its log open"
    );

    let resumed = runner.tool().call(Call::new(
        "call-resume",
        "subagent",
        serde_json::json!({"prompt": "continue from the cancelled turn", "resume": id}),
        workspace,
    ));
    assert!(!resumed.is_error, "{}", resumed.output);
    assert!(
        resumed.output.starts_with("finished after resume"),
        "{}",
        resumed.output
    );
    assert!(
        resumed.output.contains(&format!("subagent resume={id}")),
        "{}",
        resumed.output
    );
    assert_eq!(resumed.meta["sessionId"], serde_json::json!(id));
    assert_eq!(resumed.meta["turns"], serde_json::json!(2));
    let after = child_events(&dir, &id);
    assert_eq!(
        count(&after, "turn/end"),
        2,
        "same child log got the next turn"
    );
    assert!(last(&after, "session/end").is_none(), "still continuable");
}

/// A one-shot child cancelled mid-turn cannot be resumed; the result must say
/// so and point the parent at starting a new child rather than a dead end.
#[test]
fn an_interrupted_one_shot_child_says_it_ended_and_cannot_resume() {
    let dir = TempDir::new("resume-oneshot-interrupted");
    let gate = Gate::default();
    let provider = Arc::new(ScriptedProvider::new(vec![Response::BlockThen(
        gate.clone(),
        vec![text("never delivered"), stop("stop")],
    )]));
    let runner = runner_with(&dir, provider.clone());
    let workspace = dir.path().join("workspace").to_string_lossy().into_owned();
    let worker = {
        let runner = Arc::clone(&runner);
        let workspace = workspace.clone();
        std::thread::spawn(move || {
            runner.tool().call(Call::new(
                "call-one-shot",
                "subagent",
                serde_json::json!({"prompt": "start the task"}),
                workspace,
            ))
        })
    };
    wait_until(|| provider.reached() >= 1);
    assert!(runner.options().canceller.cancel_call("call-one-shot"));
    gate.open();
    let cancelled = worker.join().expect("worker thread");

    assert!(cancelled.is_error);
    assert_eq!(cancelled.meta["mode"], serde_json::json!("one-shot"));
    assert_eq!(cancelled.meta["resumable"], serde_json::json!(false));
    assert!(
        cancelled.output.contains("cannot be resumed")
            && cancelled.output.contains("start a new child"),
        "{}",
        cancelled.output
    );
    let id = cancelled.meta["sessionId"].as_str().expect("session id");
    assert!(last(&child_events(&dir, id), "session/end").is_some());
}

/// A background resume for a runner without a parent log cannot deliver its
/// answer, so it is refused up front instead of losing the result in a thread.
#[test]
fn background_resume_without_a_parent_log_is_refused() {
    let dir = TempDir::new("resume-no-parent-log");
    let provider = Arc::new(ScriptedProvider::new(vec![]));
    let runner = runner_with(&dir, provider);
    let err = runner
        .spawn_resume("20260101-000000-deadbeef", "again", "", "")
        .expect_err("no parent log means nowhere to deliver");
    assert!(err.message().contains("parent log"), "{}", err.message());
}

/// A backend that records what it was asked. The seam worth checking is what the
/// runner *sends* to an out-of-process child, not whether a process answered.
struct Recorder {
    seen: std::sync::Mutex<Vec<h_agent_subagent::BackendRequest>>,
}

impl h_agent_subagent::Backend for Recorder {
    fn name(&self) -> &str {
        "recorder"
    }

    fn call(
        &self,
        request: &h_agent_subagent::BackendRequest,
    ) -> h_agent_core::Result<h_agent_subagent::BackendOutcome> {
        self.seen.lock().expect("recorder").push(request.clone());
        Ok(h_agent_subagent::BackendOutcome::success(
            "sess-7",
            "the child ran",
            1,
            1,
        ))
    }
}

#[test]
fn a_resume_reaches_the_backend_with_the_child_id_and_the_workspace() {
    let dir = TempDir::new("resume-backend");
    let workspace = dir.path().join("workspace").to_string_lossy().into_owned();
    let recorder = Arc::new(Recorder {
        seen: std::sync::Mutex::new(Vec::new()),
    });
    let mut opt = Options::new(
        Arc::new(ScriptedProvider::new(vec![])),
        dir.path(),
        workspace.clone(),
        "test-model",
    );
    opt.now = Arc::new(|| FIXED_NOW_MS);
    opt.clock = Arc::new(|| FIXED_NOW_MS);
    let backend: Arc<dyn h_agent_subagent::Backend> = recorder.clone();
    opt.providers.register(backend).expect("register recorder");
    opt.backend_name = Some("recorder".to_string());
    let runner = Arc::new(Runner::new(opt).expect("runner"));

    let run = runner
        .resume("sess-7", "again", "", "")
        .expect("the backend answers");
    assert_eq!(run.id, "sess-7");

    let seen = recorder.seen.lock().expect("recorder");
    assert_eq!(seen.len(), 1, "one resume is one backend call");
    assert_eq!(seen[0].op, "resume");
    assert_eq!(seen[0].child.as_deref(), Some("sess-7"));
    assert_eq!(
        seen[0].workspace.as_deref(),
        Some(workspace.as_str()),
        "a backend that must name the child's directory cannot guess it"
    );
    assert_eq!(
        seen[0].data_dir.as_deref(),
        Some(dir.path().to_string_lossy().as_ref()),
        "a worker process must put the child log where the parent expects it"
    );
}

/// A backend that honours a parent-preallocated id, like `ProcessBackend`.
struct PreallocatingBackend {
    seen: std::sync::Mutex<Vec<h_agent_subagent::BackendRequest>>,
}

impl h_agent_subagent::Backend for PreallocatingBackend {
    fn name(&self) -> &str {
        "prealloc"
    }

    fn preallocates_child_id(&self) -> bool {
        true
    }

    fn call(
        &self,
        request: &h_agent_subagent::BackendRequest,
    ) -> h_agent_core::Result<h_agent_subagent::BackendOutcome> {
        self.seen.lock().expect("seen").push(request.clone());
        let id = request.child_id.clone().expect("preallocated child id");
        Ok(h_agent_subagent::BackendOutcome::success(
            id,
            "backend answer",
            1,
            2,
        ))
    }
}

#[test]
fn a_background_backend_start_returns_its_preallocated_session_immediately() {
    let dir = TempDir::new("resume-backend-prealloc");
    std::fs::create_dir_all(dir.sessions()).expect("sessions dir");
    let parent_log = dir.sessions().join("parent.jsonl");
    {
        let store = h_agent_session::Store::open(&parent_log, h_agent_session::Options::default())
            .expect("parent store");
        store
            .append(&h_agent_core::Event::new(
                "parent",
                h_agent_core::EventType::SESSION_START,
                Some(serde_json::json!({"workspace": "w", "model": "test-model", "startedBy": "cli"})),
            ))
            .expect("append");
    }
    let workspace = dir.path().join("workspace").to_string_lossy().into_owned();
    let backend = Arc::new(PreallocatingBackend {
        seen: std::sync::Mutex::new(Vec::new()),
    });
    let mut opt = Options::new(
        Arc::new(ScriptedProvider::new(vec![])),
        dir.path(),
        workspace.clone(),
        "test-model",
    );
    opt.now = Arc::new(|| FIXED_NOW_MS);
    opt.clock = Arc::new(|| FIXED_NOW_MS);
    opt.parent_session_id = "parent".into();
    opt.parent_log = Some(parent_log.clone());
    let registered: Arc<dyn h_agent_subagent::Backend> = backend.clone();
    opt.providers
        .register(registered)
        .expect("register prealloc backend");
    opt.backend_name = Some("prealloc".into());
    let runner = Arc::new(Runner::new(opt).expect("runner"));

    let out = runner.tool().call(Call::new(
        "c1",
        "subagent",
        serde_json::json!({
            "prompt": "run out of process",
            "background": true,
            "continuable": true,
            "model": "worker-model",
        }),
        workspace.clone(),
    ));
    assert!(!out.is_error, "{}", out.output);
    assert_eq!(out.meta["background"], serde_json::json!(true));
    assert_eq!(out.meta["mode"], serde_json::json!("continuable"));
    assert_eq!(out.meta["resumable"], serde_json::json!(true));
    assert_eq!(out.meta["model"], serde_json::json!("worker-model"));
    let id = out.meta["sessionId"]
        .as_str()
        .expect("preallocated session id returned immediately")
        .to_string();
    let catalog = out.meta["subagentCatalog"].clone();
    assert_eq!(catalog["childId"], serde_json::json!(id));
    assert_eq!(catalog["mode"], serde_json::json!("continuable"));
    assert_eq!(out.meta["name"], catalog["name"]);

    wait_until(|| {
        let seen = backend.seen.lock().expect("seen");
        seen.len() == 1
    });
    {
        let seen = backend.seen.lock().expect("seen");
        assert_eq!(seen[0].op, "run");
        assert_eq!(seen[0].child_id.as_deref(), Some(id.as_str()));
        assert_eq!(
            seen[0].data_dir.as_deref(),
            Some(dir.path().to_string_lossy().as_ref())
        );
        assert_eq!(seen[0].parent.as_deref(), Some("parent"));
        assert_eq!(seen[0].mode.as_deref(), Some("continuable"));
        assert_eq!(seen[0].model.as_deref(), Some("worker-model"));
    }

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let store = h_agent_session::Store::open(&parent_log, h_agent_session::Options::default())
            .expect("parent store");
        let mut events = Vec::new();
        store
            .read_from(0, |ev| {
                events.push(ev.clone());
                Ok(())
            })
            .expect("read");
        let inbox = h_agent_agent::inbox::fold(&events);
        if let Some(msg) = inbox.next_turn.first() {
            assert!(msg.text.contains("backend answer"), "{}", msg.text);
            assert!(msg.text.contains(&id), "{}", msg.text);
            assert!(msg.text.contains("continuable"), "{}", msg.text);
            return;
        }
        assert!(std::time::Instant::now() < deadline, "no notice arrived");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}
