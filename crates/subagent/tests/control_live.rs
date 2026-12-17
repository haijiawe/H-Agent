//! Live control over children: `send_message` reaches a running child through
//! its durable inbox (steer before the next model step, queue before the run
//! settles), wakes an idle continuable child, refuses a finished one, and
//! `interrupt_agent` trips the live cancel token of a running child.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use h_agent_agent::Cancel;
use h_agent_core::{Event, EventType};
use h_agent_subagent::{
    CallContext, Delivery, Mode, Options, Runner, SendReceipt, INTERRUPT_NAME, SEND_NAME,
};
use h_agent_tool::Call;
use serde_json::json;

const FIXED_NOW_MS: i64 = 1_777_863_721_000;

fn parent_log_path(dir: &TempDir) -> std::path::PathBuf {
    let path = dir.sessions().join("parent.jsonl");
    if !path.exists() {
        let store = h_agent_session::Store::open(&path, h_agent_session::Options::default())
            .expect("parent store");
        store
            .append(&Event::new(
                "parent",
                EventType::SESSION_START,
                Some(json!({
                    "workspace": dir.path().join("workspace").to_string_lossy(),
                    "model": "test-model",
                    "startedBy": "cli"
                })),
            ))
            .expect("parent session/start");
    }
    path
}

fn runner_with_parent(
    dir: &TempDir,
    provider: Arc<ScriptedProvider>,
    tools: Option<Arc<dyn h_agent_agent::ToolRunner>>,
) -> Arc<Runner> {
    std::fs::create_dir_all(dir.sessions()).expect("sessions dir");
    let parent_log = parent_log_path(dir);
    let mut opt = Options::new(
        provider,
        dir.path(),
        dir.path().join("workspace").to_string_lossy().into_owned(),
        "test-model",
    );
    opt.now = Arc::new(|| FIXED_NOW_MS);
    opt.clock = Arc::new(|| FIXED_NOW_MS);
    opt.parent_session_id = "parent".into();
    opt.parent_log = Some(parent_log);
    opt.tools = tools;
    Arc::new(Runner::new(opt).expect("runner"))
}

fn ctx(dir: &TempDir) -> CallContext {
    CallContext {
        cancel: Cancel::default(),
        parent_session_id: "parent".into(),
        workspace: dir.path().join("workspace").to_string_lossy().into_owned(),
        ..CallContext::default()
    }
}

fn wait_for<F: FnMut() -> bool>(mut done: F, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn only_child(dir: &TempDir) -> String {
    let mut ids: Vec<String> = child_ids(dir.path())
        .into_iter()
        .filter(|id| id != "parent")
        .collect();
    assert_eq!(ids.len(), 1, "expected exactly one child, got {ids:?}");
    ids.remove(0)
}

fn control_tool(runner: &Arc<Runner>, name: &str) -> Arc<dyn h_agent_tool::Tool> {
    runner
        .control_tools()
        .into_iter()
        .find(|tool| tool.spec().name == name)
        .unwrap_or_else(|| panic!("{name} is not registered"))
}

fn call_control(
    runner: &Arc<Runner>,
    name: &str,
    args: serde_json::Value,
    workspace: &str,
) -> h_agent_tool::Result {
    control_tool(runner, name).call(Call::new("ctl-1", name, args, workspace))
}

fn parent_inbox(dir: &TempDir) -> h_agent_agent::inbox::Inbox {
    let events = read_events_at(&parent_log_path(dir));
    h_agent_agent::inbox::fold(&events)
}

#[test]
fn send_message_steers_a_running_child_before_its_next_model_call() {
    let dir = TempDir::new("live-steer");
    let gate = Gate::default();
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::BlockThen(
            gate.clone(),
            vec![
                tool_delta(0, "tc-1", "echo", r#"{"x":1}"#),
                stop("tool_calls"),
            ],
        ),
        text_response("steered answer"),
    ]));
    let tools: Arc<dyn h_agent_agent::ToolRunner> =
        Arc::new(RecordingTools::new(vec![tool_spec("echo")]));
    let runner = runner_with_parent(&dir, provider.clone(), Some(tools));
    let workspace = dir.path().join("workspace").to_string_lossy().into_owned();

    runner
        .spawn(ctx(&dir), "long task", Some("worker".into()))
        .expect("spawn");
    wait_for(
        || provider.reached() >= 1 && child_ids(dir.path()).iter().any(|id| id != "parent"),
        "the child to start its first model call",
    );
    let id = only_child(&dir);

    let out = call_control(
        &runner,
        SEND_NAME,
        json!({"agent": id, "message": "please switch course"}),
        &workspace,
    );
    assert!(!out.is_error, "send_message failed: {}", out.output);
    assert_eq!(out.meta["state"], json!("queued"));
    assert_eq!(out.meta["mode"], json!("steer"));
    assert_eq!(out.meta["sessionId"], json!(id));

    // The row is durable before the child sees it.
    let events = read_events_at(&dir.sessions().join(format!("{id}.jsonl")));
    assert_eq!(count(&events, "agent/inbox"), 1, "durable inbox row");
    let inbox = h_agent_agent::inbox::fold(&events);
    assert_eq!(inbox.next_step.len(), 1);
    assert_eq!(inbox.next_step[0].text, "please switch course");

    gate.open();
    wait_for(
        || !parent_inbox(&dir).next_turn.is_empty(),
        "the child settlement",
    );
    let notice = parent_inbox(&dir).next_turn[0].text.clone();
    assert!(notice.contains("steered answer"), "notice: {notice}");

    let requests = provider.requests();
    assert_eq!(requests.len(), 2, "a steer leads to a second model call");
    assert!(
        requests[1]
            .messages
            .iter()
            .any(|message| message.content.contains("please switch course")),
        "the running child's next request must contain the steer: {:?}",
        requests[1].messages
    );
    let after = read_events_at(&dir.sessions().join(format!("{id}.jsonl")));
    assert!(
        h_agent_agent::inbox::fold(&after).is_empty(),
        "the claimed steer must not stay queued"
    );
}

#[test]
fn send_message_queue_extends_a_running_child_before_it_settles() {
    let dir = TempDir::new("live-queue");
    let gate = Gate::default();
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::BlockThen(gate.clone(), vec![text("first answer"), stop("stop")]),
        text_response("queued answer"),
    ]));
    let runner = runner_with_parent(&dir, provider.clone(), None);
    let workspace = dir.path().join("workspace").to_string_lossy().into_owned();

    runner
        .spawn(ctx(&dir), "long task", Some("worker".into()))
        .expect("spawn");
    wait_for(
        || provider.reached() >= 1 && only_child_safe(&dir),
        "first call",
    );
    let id = only_child(&dir);

    let out = call_control(
        &runner,
        SEND_NAME,
        json!({"agent": id, "message": "queued follow up", "mode": "queue"}),
        &workspace,
    );
    assert!(!out.is_error, "send_message failed: {}", out.output);
    assert_eq!(out.meta["mode"], json!("queue"));
    assert_eq!(out.meta["state"], json!("queued"));

    gate.open();
    wait_for(
        || !parent_inbox(&dir).next_turn.is_empty(),
        "the child settlement",
    );
    let notice = parent_inbox(&dir).next_turn[0].text.clone();
    assert!(
        notice.contains("queued answer"),
        "the queued turn ran before the child settled: {notice}"
    );
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[1]
        .messages
        .iter()
        .any(|message| message.content.contains("queued follow up")));

    let events = read_events_at(&dir.sessions().join(format!("{id}.jsonl")));
    assert_eq!(count(&events, "turn/start"), 2, "queue starts a fresh turn");
    assert_eq!(count(&events, "turn/end"), 2);
    assert!(last(&events, "session/end").is_none(), "still continuable");
}

fn only_child_safe(dir: &TempDir) -> bool {
    child_ids(dir.path()).iter().any(|id| id != "parent")
}

#[test]
fn send_message_wakes_an_idle_continuable_child_and_reports_the_settlement() {
    let dir = TempDir::new("live-wake");
    let provider = Arc::new(ScriptedProvider::new(vec![
        text_response("first answer"),
        text_response("second answer"),
    ]));
    let runner = runner_with_parent(&dir, provider.clone(), None);
    let workspace = dir.path().join("workspace").to_string_lossy().into_owned();
    let child = runner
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
    let events = read_events_at(&dir.sessions().join(format!("{}.jsonl", child.id)));
    assert!(last(&events, "session/end").is_none());
    assert_eq!(
        payload(last(&events, "turn/end").unwrap())["reason"],
        json!("completed")
    );

    let out = call_control(
        &runner,
        SEND_NAME,
        json!({"agent": child.id, "message": "follow up now"}),
        &workspace,
    );
    assert!(!out.is_error, "send_message failed: {}", out.output);
    assert_eq!(out.meta["state"], json!("woke"));
    assert_eq!(out.meta["sessionId"], json!(child.id));

    wait_for(
        || {
            count(
                &read_events_at(&dir.sessions().join(format!("{}.jsonl", child.id))),
                "turn/end",
            ) >= 2
                && !parent_inbox(&dir).next_turn.is_empty()
        },
        "the woken child to settle",
    );
    let after = read_events_at(&dir.sessions().join(format!("{}.jsonl", child.id)));
    assert_eq!(count(&after, "turn/start"), 2);
    assert!(last(&after, "session/end").is_none());
    let notice = parent_inbox(&dir).next_turn[0].text.clone();
    assert!(notice.contains("second answer"), "notice: {notice}");
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[1]
        .messages
        .iter()
        .any(|message| message.content.contains("follow up now")));
}

#[test]
fn send_message_refuses_a_finished_child() {
    let dir = TempDir::new("live-finished");
    let provider = Arc::new(ScriptedProvider::new(vec![text_response("done")]));
    let runner = runner_with_parent(&dir, provider, None);
    let workspace = dir.path().join("workspace").to_string_lossy().into_owned();
    let child = runner
        .run_child(&ctx(&dir), "one shot", "", "", None, Mode::OneShot, None)
        .expect("one-shot run");
    let out = call_control(
        &runner,
        SEND_NAME,
        json!({"agent": child.id, "message": "too late"}),
        &workspace,
    );
    assert!(out.is_error, "a finished child cannot receive input");
    assert_eq!(out.code, h_agent_subagent::Code::InputClosed.as_str());
    assert!(out.output.contains("ended"), "{}", out.output);
}

#[test]
fn interrupt_agent_stops_a_running_child_without_the_next_model_call() {
    let dir = TempDir::new("live-interrupt");
    let gate = Gate::default();
    let provider = Arc::new(ScriptedProvider::new(vec![Response::BlockThen(
        gate.clone(),
        vec![text("never delivered"), stop("stop")],
    )]));
    let runner = runner_with_parent(&dir, provider.clone(), None);
    let workspace = dir.path().join("workspace").to_string_lossy().into_owned();

    runner
        .spawn(ctx(&dir), "long task", Some("worker".into()))
        .expect("spawn");
    wait_for(
        || provider.reached() >= 1 && only_child_safe(&dir),
        "the child to enter its model call",
    );
    let id = only_child(&dir);

    let out = call_control(&runner, INTERRUPT_NAME, json!({"agent": id}), &workspace);
    assert!(!out.is_error, "interrupt_agent failed: {}", out.output);
    assert_eq!(out.meta["interrupted"], json!(true));
    assert_eq!(out.meta["method"], json!("in_process"));
    assert_eq!(out.meta["sessionId"], json!(id));

    gate.open();
    wait_for(
        || !parent_inbox(&dir).next_turn.is_empty(),
        "the cancelled child settlement",
    );
    let events = read_events_at(&dir.sessions().join(format!("{id}.jsonl")));
    assert_eq!(
        payload(last(&events, "turn/end").unwrap())["reason"],
        json!("cancelled")
    );
    assert_eq!(provider.requests().len(), 1, "no follow-up model call runs");
}

#[test]
fn interrupt_agent_on_an_idle_child_reports_that_nothing_was_interrupted() {
    let dir = TempDir::new("interrupt-idle");
    let provider = Arc::new(ScriptedProvider::new(vec![text_response("done")]));
    let runner = runner_with_parent(&dir, provider, None);
    let workspace = dir.path().join("workspace").to_string_lossy().into_owned();
    let child = runner
        .run_child(
            &ctx(&dir),
            "task",
            "",
            "",
            None,
            Mode::Continuable,
            Some("worker"),
        )
        .expect("run");
    let out = call_control(
        &runner,
        INTERRUPT_NAME,
        json!({"agent": child.id}),
        &workspace,
    );
    assert!(!out.is_error, "{}", out.output);
    assert_eq!(out.meta["interrupted"], json!(false));
    assert_eq!(out.meta["status"], json!("idle"));
    assert!(
        out.output.contains("nothing was interrupted"),
        "{}",
        out.output
    );
}

#[test]
fn send_message_reaches_a_child_owned_by_another_process_through_the_sidecar() {
    let dir = TempDir::new("live-cross-process");
    let exe = std::env::current_exe().expect("test binary");
    let mut helper = std::process::Command::new(exe)
        .arg("--exact")
        .arg("helper_runs_held_child_for_cross_process_live_inbox")
        .arg("--ignored")
        .arg("--nocapture")
        .env("H_AGENT_CROSS_PROCESS_DIR", dir.path())
        .spawn()
        .expect("spawn helper process");

    wait_for(
        || dir.path().join("started").is_file() && child_ids(dir.path()).len() == 1,
        "the helper process to hold a child in its first model call",
    );
    let id = child_ids(dir.path()).remove(0);
    let workspace = dir.path().join("workspace").to_string_lossy().into_owned();
    let mut options = Options::new(
        Arc::new(ScriptedProvider::new(vec![])),
        dir.path(),
        workspace,
        "test-model",
    );
    options.parent_session_id = "parent".into();
    let controller = Arc::new(Runner::new(options).expect("controller runner"));

    let receipt = controller
        .send_message(&id, "cross process steer", Delivery::Steer)
        .expect("send to the other process's running child");
    assert!(!receipt.started, "a running child is not woken anew");
    let sidecar = dir.sessions().join(format!("{id}.inbox"));
    assert!(
        std::fs::read_to_string(&sidecar)
            .expect("sidecar")
            .contains("cross process steer"),
        "the cross-process delivery must go through the sidecar"
    );

    std::fs::write(dir.path().join("go"), b"1").expect("release helper");
    let status = helper.wait().expect("wait helper");
    assert!(status.success(), "helper process failed: {status}");

    let events = read_events_at(&dir.sessions().join(format!("{id}.jsonl")));
    assert_eq!(
        count(&events, "turn/start"),
        2,
        "the steer opens a new turn"
    );
    assert_eq!(count(&events, "turn/end"), 2);
    assert!(
        events.iter().any(|event| {
            event.typ.as_str() == "user/message"
                && payload(event)["text"].as_str() == Some("cross process steer")
        }),
        "the running child must log the cross-process message as user input"
    );
    assert!(
        last(&events, "session/end").is_some(),
        "one-shot child settles after draining the message"
    );
    assert!(
        std::fs::read_to_string(&sidecar)
            .unwrap_or_default()
            .trim()
            .is_empty(),
        "the sidecar is empty once the agent copied the message into its log"
    );
}

#[test]
#[ignore]
fn helper_runs_held_child_for_cross_process_live_inbox() {
    let Ok(root) = std::env::var("H_AGENT_CROSS_PROCESS_DIR") else {
        return;
    };
    let root = std::path::PathBuf::from(root);
    std::fs::create_dir_all(root.join("sessions")).expect("sessions dir");
    std::fs::create_dir_all(root.join("workspace")).expect("workspace dir");
    let gate = Gate::default();
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::BlockThen(gate.clone(), vec![text("first answer"), stop("stop")]),
        text_response("steered answer"),
    ]));
    let workspace = root.join("workspace").to_string_lossy().into_owned();
    let mut options = Options::new(
        provider.clone(),
        root.clone(),
        workspace.clone(),
        "test-model",
    );
    options.parent_session_id = "parent".into();
    options.now = Arc::new(|| FIXED_NOW_MS);
    options.clock = Arc::new(|| FIXED_NOW_MS);
    let runner = Arc::new(Runner::new(options).expect("helper runner"));
    let context = CallContext {
        cancel: Cancel::default(),
        parent_session_id: "parent".into(),
        workspace,
        ..CallContext::default()
    };
    let worker = Arc::clone(&runner);
    let join = std::thread::spawn(move || {
        worker.run_child(
            &context,
            "hold this child",
            "",
            "",
            None,
            Mode::OneShot,
            None,
        )
    });
    wait_for(
        || provider.reached() >= 1,
        "helper child to enter its first model call",
    );
    std::fs::write(root.join("started"), b"1").expect("started marker");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !root.join("go").is_file() {
        assert!(Instant::now() < deadline, "timed out waiting for go marker");
        std::thread::sleep(Duration::from_millis(10));
    }
    gate.open();
    join.join()
        .expect("helper thread")
        .expect("helper child run");
}

#[allow(dead_code)]
fn _receipt_type_is_public(receipt: SendReceipt) -> SendReceipt {
    receipt
}
