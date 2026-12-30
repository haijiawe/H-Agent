use super::*;
use std::sync::Mutex;

struct Recorder {
    seen: Mutex<Value>,
}

impl Tool for Recorder {
    fn spec(&self) -> ToolSpec {
        h_agent_llm::ToolSpec {
            name: "subagent".into(),
            description: "fake".into(),
            schema: json!({"type":"object"}),
        }
    }

    fn call(&self, call: Call) -> ToolResult {
        *self.seen.lock().expect("seen") = call.args;
        ToolResult::ok("ok")
    }
}

fn roster() -> h_agent_experts::Set {
    let root =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../experts/tests/fixtures/good");
    h_agent_experts::scan(&root).expect("fixture roster")
}

fn call(args: Value) -> Call {
    Call {
        id: "c1".into(),
        name: "subagent".into(),
        args,
        workspace: ".".into(),
        approved_escalation: false,
        deadline: None,
    }
}

#[test]
fn a_persona_that_names_an_expert_supplies_the_brief_and_its_tool_filter() {
    let recorder = Arc::new(Recorder {
        seen: Mutex::new(Value::Null),
    });
    let tool = ExpertAwareSubagent::new(recorder.clone(), roster());
    let out = tool.call(call(json!({
        "prompt": "review this",
        "persona": "rust-concurrency-review",
        "tools": ["fs_read", "shell"]
    })));
    assert!(!out.is_error);
    assert_eq!(
        out.meta.get("expert"),
        Some(&json!("rust-concurrency-review"))
    );
    let seen = recorder.seen.lock().expect("seen").clone();
    assert_eq!(seen["tools"], json!(["fs_read"]));
    assert!(
        seen["system"]
            .as_str()
            .is_some_and(|text| text.contains("You review Rust concurrency changes.")),
        "{seen}"
    );
}

#[test]
fn an_omitted_tool_list_gets_the_experts_list_and_an_unknown_persona_is_untouched() {
    let recorder = Arc::new(Recorder {
        seen: Mutex::new(Value::Null),
    });
    let tool = ExpertAwareSubagent::new(recorder.clone(), roster());
    tool.call(call(json!({
        "prompt": "review this",
        "persona": "rust-concurrency-review"
    })));
    let seen = recorder.seen.lock().expect("seen").clone();
    assert_eq!(seen["tools"], json!(["fs_read", "fs_grep"]));

    tool.call(call(json!({"prompt": "x", "persona": "not-in-the-roster"})));
    let seen = recorder.seen.lock().expect("seen").clone();
    assert!(seen.get("tools").is_none(), "{seen}");
    assert!(seen.get("system").is_none(), "{seen}");
}

#[test]
fn a_team_member_that_names_an_expert_gets_the_brief_and_its_tool_filter() {
    let recorder = Arc::new(Recorder {
        seen: Mutex::new(Value::Null),
    });
    let tool = ExpertAwareTeam::new(recorder.clone(), roster());
    let out = tool.call(call(json!({
        "members": [
            {
                "name": "reviewer",
                "prompt": "review this",
                "expert": "rust-concurrency-review",
                "tools": ["fs_read", "shell"]
            },
            {
                "name": "plain",
                "prompt": "do something else"
            }
        ]
    })));
    assert!(!out.is_error);
    assert_eq!(
        out.meta.get("experts"),
        Some(&json!(["rust-concurrency-review"]))
    );
    let seen = recorder.seen.lock().expect("seen").clone();
    let members = seen["members"].as_array().expect("members");
    assert_eq!(members[0]["tools"], json!(["fs_read"]));
    assert_eq!(members[0]["persona"], json!("rust-concurrency-review"));
    assert!(
        members[0]["prompt"]
            .as_str()
            .is_some_and(|text| text.contains("You review Rust concurrency changes.")),
        "{}",
        members[0]
    );
    assert!(members[1].get("tools").is_none(), "{}", members[1]);
    assert!(members[1].get("persona").is_none(), "{}", members[1]);
}

fn scratch(name: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!(
        "agent-{name}-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).expect("scratch dir");
    base
}

fn workflow_call(args: Value) -> Call {
    Call {
        id: "wf-1".into(),
        name: WORKFLOW_TOOL_NAME.into(),
        args,
        workspace: ".".into(),
        approved_escalation: false,
        deadline: None,
    }
}

#[test]
fn a_workflow_document_runs_every_step_and_reports_it() {
    let base = scratch("workflow-ok");
    std::fs::create_dir_all(base.join("flows")).expect("dir");
    let doc = json!({
        "v": 1,
        "name": "review",
        "steps": [
            {"id": "read", "prompt": "read the diff"},
            {"id": "test", "prompt": "run the tests", "needs": ["read"]}
        ]
    });
    std::fs::write(base.join("flows/review.json"), doc.to_string()).expect("write");

    let tool = WorkflowTool::new(
        Arc::new(h_agent_team::RecordingRunner::succeeding()),
        base.join("boards"),
        base.clone(),
        2,
        Limits::default(),
    );
    let out = tool.call(workflow_call(json!({"path": "flows/review.json"})));
    assert!(!out.is_error, "{}", out.output);
    assert_eq!(out.meta.get("steps"), Some(&json!(2)));
    assert_eq!(out.meta.get("levels"), Some(&json!(2)));
    assert!(out.output.contains("read (ok)"), "{}", out.output);
    assert!(out.output.contains("test (ok)"), "{}", out.output);
    let job_id = out
        .meta
        .get("jobId")
        .and_then(Value::as_str)
        .expect("foreground run returns a jobId");
    assert_eq!(out.meta.get("status"), Some(&json!("completed")));
    let record = h_agent_team::RunStore::new(base.join("boards"))
        .load(job_id)
        .expect("load")
        .expect("foreground workflow writes a run record");
    assert_eq!(record.status, h_agent_team::RunStatus::Completed);
    let listed = tool.call(workflow_call(json!({"list": true})));
    assert_eq!(listed.meta.get("count"), Some(&json!(1)));
    assert_eq!(listed.meta["jobs"][0]["jobId"], json!(job_id));
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn a_background_workflow_job_is_pollable_and_survives_later_calls() {
    let base = scratch("workflow-background");
    std::fs::create_dir_all(base.join("flows")).expect("dir");
    let doc = json!({
        "v": 1,
        "name": "review",
        "steps": [
            {"id": "read", "prompt": "read the diff"},
            {"id": "test", "prompt": "run the tests", "needs": ["read"]}
        ]
    });
    std::fs::write(base.join("flows/review.json"), doc.to_string()).expect("write");
    let tool = WorkflowTool::new(
        Arc::new(h_agent_team::RecordingRunner::succeeding()),
        base.join("boards"),
        base.clone(),
        2,
        Limits::default(),
    );

    let started = tool.call(workflow_call(
        json!({"path": "flows/review.json", "background": true}),
    ));
    assert!(!started.is_error, "{}", started.output);
    let job_id = started
        .meta
        .get("jobId")
        .and_then(Value::as_str)
        .expect("jobId")
        .to_string();
    assert_eq!(started.meta.get("status"), Some(&json!("running")));
    assert!(started.output.contains("started in background"));
    assert!(base
        .join("boards")
        .join(&job_id)
        .join(h_agent_team::RUN_FILE)
        .exists());

    let mut finished = None;
    for _ in 0..200 {
        let polled = tool.call(workflow_call(json!({"job": job_id})));
        assert!(!polled.is_error, "{}", polled.output);
        let status = polled
            .meta
            .get("status")
            .and_then(Value::as_str)
            .expect("status")
            .to_string();
        if status != "running" {
            finished = Some(polled);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let finished = finished.expect("background workflow finishes");
    assert_eq!(finished.meta.get("status"), Some(&json!("completed")));
    assert!(finished.output.contains("read (ok)"), "{}", finished.output);
    assert!(finished.output.contains("test (ok)"), "{}", finished.output);

    let listed = tool.call(workflow_call(json!({"list": true})));
    assert!(!listed.is_error, "{}", listed.output);
    assert_eq!(listed.meta.get("count"), Some(&json!(1)));
    assert_eq!(listed.meta["jobs"][0]["jobId"], json!(job_id));
    assert_eq!(listed.meta["jobs"][0]["status"], json!("completed"));
    assert!(listed.output.contains("[completed]"), "{}", listed.output);

    let missing = tool.call(workflow_call(json!({"job": "wf-missing"})));
    assert!(missing.is_error);
    assert_eq!(missing.code, CODE_NOT_FOUND);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn a_rendered_workflow_shows_step_output() {
    let report = h_agent_team::WorkflowReport {
        name: "review".into(),
        levels: 1,
        steps: vec![h_agent_team::StepReport {
            id: "read".into(),
            worker: "w-read".into(),
            ok: true,
            note: "done".into(),
            output: "first line\nsecond line".into(),
            resumed: false,
            attempts: 1,
        }],
        skipped: Vec::new(),
        tasks: h_agent_team::TaskCounts::default(),
        problems: Vec::new(),
    };
    let rendered = render_workflow(&report);
    assert!(
        rendered.contains("  output:\n    first line\n    second line\n"),
        "{rendered}"
    );
}

#[test]
fn a_settled_workflow_job_resumes_on_its_board() {
    let base = scratch("workflow-resume");
    std::fs::create_dir_all(base.join("flows")).expect("dir");
    let doc = json!({
        "v": 1,
        "name": "resume",
        "steps": [
            {"id": "read", "prompt": "read the diff"},
            {"id": "test", "prompt": "fail this step", "needs": ["read"]}
        ]
    });
    std::fs::write(base.join("flows/resume.json"), doc.to_string()).expect("write");
    let boards = base.join("boards");
    let first_runner = h_agent_team::RecordingRunner::from_fn(|worker| {
        if worker.spec.prompt.contains("fail this step") {
            Ok(h_agent_team::WorkerResult::failed("not yet"))
        } else {
            Ok(h_agent_team::WorkerResult::ok("read output"))
        }
    });
    let tool = WorkflowTool::new(
        Arc::new(first_runner),
        boards.clone(),
        base.clone(),
        2,
        Limits::default(),
    );
    let started = tool.call(workflow_call(json!({
        "path": "flows/resume.json",
        "background": true
    })));
    assert!(!started.is_error, "{}", started.output);
    let job_id = started
        .meta
        .get("jobId")
        .and_then(Value::as_str)
        .expect("jobId")
        .to_string();
    let mut incomplete = None;
    for _ in 0..200 {
        let polled = tool.call(workflow_call(json!({"job": job_id})));
        if polled.meta.get("status").and_then(Value::as_str) != Some("running") {
            incomplete = Some(polled);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let incomplete = incomplete.expect("first run settles");
    assert_eq!(incomplete.meta.get("status"), Some(&json!("incomplete")));
    assert_eq!(incomplete.meta.get("failed"), Some(&json!(1)));
    assert_eq!(incomplete.meta.get("steps"), Some(&json!(2)));

    let succeeding = Arc::new(h_agent_team::RecordingRunner::succeeding());
    let runner: Arc<dyn h_agent_team::WorkerRunner> = succeeding.clone();
    let resumer = WorkflowTool::new(runner, boards.clone(), base.clone(), 2, Limits::default());
    let resumed = resumer.call(workflow_call(json!({
        "path": "flows/resume.json",
        "resume": job_id
    })));
    assert!(!resumed.is_error, "{}", resumed.output);
    assert_eq!(resumed.meta.get("status"), Some(&json!("completed")));
    assert_eq!(resumed.meta.get("resumed"), Some(&json!(true)));
    assert!(
        resumed.output.contains("read (reused)"),
        "{}",
        resumed.output
    );
    assert!(resumed.output.contains("test (ok)"), "{}", resumed.output);
    assert_eq!(
        succeeding.calls(),
        1,
        "the completed step must not run again"
    );
    let record = h_agent_team::RunStore::new(&boards)
        .load(&job_id)
        .expect("load")
        .expect("record");
    assert_eq!(record.status, h_agent_team::RunStatus::Completed);

    let running = resumer.call(workflow_call(
        json!({"path": "flows/resume.json", "resume": job_id, "background": true}),
    ));
    assert!(running.is_error);
    assert_eq!(running.code, ERR_BAD_ARGS);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn a_durable_cancel_request_is_observed_by_the_heartbeat() {
    let base = scratch("workflow-cancel-request");
    std::fs::create_dir_all(base.join("flows")).expect("dir");
    let doc = json!({
        "v": 1,
        "name": "waits2",
        "steps": [{"id": "slow", "prompt": "wait until cancelled"}]
    });
    std::fs::write(base.join("flows/waits2.json"), doc.to_string()).expect("write");
    let boards = base.join("boards");
    let tool = WorkflowTool::new(
        Arc::new(WaitsForCancel),
        boards.clone(),
        base.clone(),
        1,
        Limits::default(),
    );
    let started = tool.call(workflow_call(
        json!({"path": "flows/waits2.json", "background": true}),
    ));
    assert!(!started.is_error, "{}", started.output);
    let job_id = started
        .meta
        .get("jobId")
        .and_then(Value::as_str)
        .expect("jobId")
        .to_string();
    let store = h_agent_team::RunStore::new(&boards);
    let requested = store
        .request_cancel(&job_id)
        .expect("request cancel")
        .expect("record");
    assert!(requested.cancel_requested);

    let mut settled = None;
    for _ in 0..1000 {
        let polled = tool.call(workflow_call(json!({"job": job_id})));
        let status = polled
            .meta
            .get("status")
            .and_then(Value::as_str)
            .expect("status")
            .to_string();
        if status != "running" {
            settled = Some(polled);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let settled = settled.expect("heartbeat observes cancel and settles the run");
    assert_eq!(settled.meta.get("status"), Some(&json!("cancelled")));
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn a_running_record_left_by_another_owner_is_marked_orphaned() {
    let base = scratch("workflow-orphan");
    let boards = base.join("boards");
    let store = h_agent_team::RunStore::new(&boards);
    let mut record = h_agent_team::RunRecord::new("wf-orphan", "workflow", "review");
    record.owner_pid = Some(999_999);
    store.save(&record).expect("save running record");
    let tool = WorkflowTool::new(
        Arc::new(h_agent_team::RecordingRunner::succeeding()),
        boards.clone(),
        base.clone(),
        2,
        Limits::default(),
    );

    let polled = tool.call(workflow_call(json!({"job": "wf-orphan"})));
    assert!(polled.is_error, "{}", polled.output);
    assert_eq!(polled.meta.get("status"), Some(&json!("orphaned")));
    assert!(
        polled.output.contains("no longer tracking"),
        "{}",
        polled.output
    );
    let saved = store.load("wf-orphan").expect("load").expect("record");
    assert_eq!(saved.status, h_agent_team::RunStatus::Orphaned);
    assert!(saved.finished_at.is_some());
    let _ = std::fs::remove_dir_all(&base);
}

struct WaitsForCancel;

impl h_agent_team::WorkerRunner for WaitsForCancel {
    fn run(
        &self,
        call: &h_agent_team::Call<'_>,
    ) -> h_agent_core::Result<h_agent_team::WorkerResult> {
        while !call.cancel.load(Ordering::SeqCst) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        Ok(h_agent_team::WorkerResult::failed("cancelled"))
    }
}

#[test]
fn a_second_tool_instance_can_see_and_cancel_a_running_workflow() {
    let base = scratch("workflow-cancel");
    std::fs::create_dir_all(base.join("flows")).expect("dir");
    let doc = json!({
        "v": 1,
        "name": "waits",
        "steps": [{"id": "slow", "prompt": "wait until cancelled"}]
    });
    std::fs::write(base.join("flows/waits.json"), doc.to_string()).expect("write");
    let start_tool = WorkflowTool::new(
        Arc::new(WaitsForCancel),
        base.join("boards"),
        base.clone(),
        1,
        Limits::default(),
    );
    let started = start_tool.call(workflow_call(
        json!({"path": "flows/waits.json", "background": true}),
    ));
    assert!(!started.is_error, "{}", started.output);
    let job_id = started
        .meta
        .get("jobId")
        .and_then(Value::as_str)
        .expect("jobId")
        .to_string();

    let other = WorkflowTool::new(
        Arc::new(WaitsForCancel),
        base.join("boards"),
        base.clone(),
        1,
        Limits::default(),
    );
    let polled = other.call(workflow_call(json!({"job": job_id})));
    assert!(!polled.is_error, "{}", polled.output);
    assert_eq!(polled.meta.get("status"), Some(&json!("running")));

    let cancelled = other.call(workflow_call(json!({"cancel": job_id})));
    assert!(!cancelled.is_error, "{}", cancelled.output);
    assert_eq!(cancelled.meta.get("status"), Some(&json!("cancelling")));

    let mut settled = None;
    for _ in 0..200 {
        let polled = other.call(workflow_call(json!({"job": job_id})));
        let status = polled
            .meta
            .get("status")
            .and_then(Value::as_str)
            .expect("status")
            .to_string();
        if status != "running" {
            settled = Some(polled);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let settled = settled.expect("cancelled workflow settles");
    assert_eq!(settled.meta.get("status"), Some(&json!("cancelled")));
    assert!(settled.is_error, "{}", settled.output);
    let again = other.call(workflow_call(json!({"cancel": job_id})));
    assert!(again.is_error);
    assert_eq!(again.code, "job_not_running");
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn a_workflow_path_outside_the_workspace_is_refused_by_shape() {
    let base = scratch("workflow-escape");
    let tool = WorkflowTool::new(
        Arc::new(h_agent_team::RecordingRunner::succeeding()),
        base.join("boards"),
        base.clone(),
        2,
        Limits::default(),
    );
    let up = tool.call(workflow_call(json!({"path": "../secret.json"})));
    assert!(up.is_error);
    assert_eq!(up.code, ERR_BAD_ARGS);
    assert!(up.output.contains("\"..\""), "{}", up.output);

    let absolute_path = if cfg!(windows) {
        "C:\\\\flows\\\\x.json"
    } else {
        "/etc/flows/x.json"
    };
    let absolute = tool.call(workflow_call(json!({"path": absolute_path})));
    assert!(absolute.is_error);
    assert_eq!(absolute.code, ERR_BAD_ARGS);
    assert!(absolute.output.contains("relative"), "{}", absolute.output);

    let missing = tool.call(workflow_call(json!({"path": "flows/none.json"})));
    assert_eq!(missing.code, CODE_NOT_FOUND);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn a_pull_worker_claims_and_runs_further_ready_board_tasks() {
    use h_agent_llm::{Delta, Provider, Request, Stream};
    use std::collections::VecDeque;

    struct ScriptedProvider {
        replies: Mutex<VecDeque<String>>,
        requests: Mutex<Vec<Request>>,
    }
    struct ReplyStream {
        delta: Option<Delta>,
    }
    impl Stream for ReplyStream {
        fn recv(&mut self) -> h_agent_core::Result<Option<Delta>> {
            Ok(self.delta.take())
        }
        fn close(&mut self) {}
    }
    impl Provider for ScriptedProvider {
        fn stream(&self, req: &Request) -> h_agent_core::Result<Box<dyn Stream>> {
            self.requests.lock().expect("requests").push(req.clone());
            let text = self
                .replies
                .lock()
                .expect("replies")
                .pop_front()
                .ok_or_else(|| {
                    h_agent_core::Error::new(h_agent_core::ErrorKind::Invalid, "no reply")
                })?;
            Ok(Box::new(ReplyStream {
                delta: Some(Delta {
                    text,
                    stop_reason: Some("stop".into()),
                    ..Default::default()
                }),
            }))
        }
    }

    let base = scratch("pull-worker");
    let provider = Arc::new(ScriptedProvider {
        replies: Mutex::new(VecDeque::from([
            "first answer".to_string(),
            "second answer".to_string(),
        ])),
        requests: Mutex::new(Vec::new()),
    });
    let mut opt = h_agent_subagent::Options::new(
        provider.clone(),
        &base,
        base.to_string_lossy().into_owned(),
        "test-model",
    );
    opt.now = Arc::new(|| 1_777_863_721_000);
    opt.clock = Arc::new(|| 1_777_863_721_000);
    let subagent = Arc::new(h_agent_subagent::Runner::new(opt).expect("subagent runner"));
    let workers = SubagentWorkers::new(subagent, base.to_string_lossy().into_owned());

    let team_root = base.join("team");
    let board = h_agent_team::Board::open(&team_root).expect("board");
    board
        .add_task(h_agent_team::NewTask::new("task one").id("t1"))
        .expect("add t1");
    board
        .add_task(h_agent_team::NewTask::new("task two").id("t2"))
        .expect("add t2");
    let plan = h_agent_team::Plan::new(&team_root).worker(
        h_agent_team::WorkerSpec::new("alpha", "do the work")
            .task("t1")
            .pull(true),
    );
    let report = h_agent_team::run::run(&plan, &board, &workers);
    assert!(report.ok(), "report: {report:?}");
    assert_eq!(
        report.tasks,
        h_agent_team::TaskCounts {
            claimed: 2,
            completed: 2,
            failed: 0
        }
    );
    for id in ["t1", "t2"] {
        assert_eq!(
            board.task(id).expect("task").status,
            h_agent_team::Status::Completed,
            "{id} should be completed"
        );
    }
    let requests = provider.requests.lock().expect("requests");
    assert_eq!(requests.len(), 2, "one child per claimed task");
    let prompts: Vec<String> = requests
        .iter()
        .map(|req| {
            req.messages
                .iter()
                .map(|message| message.content.clone())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .collect();
    assert!(prompts[0].contains("task one"), "{}", prompts[0]);
    assert!(prompts[1].contains("task two"), "{}", prompts[1]);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn a_failed_pulled_task_does_not_reopen_the_already_completed_assigned_task() {
    use h_agent_llm::{Delta, Provider, Request, Stream};

    struct FirstThenError {
        calls: Mutex<usize>,
    }
    struct Reply(Option<Delta>);
    impl Stream for Reply {
        fn recv(&mut self) -> h_agent_core::Result<Option<Delta>> {
            Ok(self.0.take())
        }
        fn close(&mut self) {}
    }
    impl Provider for FirstThenError {
        fn stream(&self, _req: &Request) -> h_agent_core::Result<Box<dyn Stream>> {
            let mut calls = self.calls.lock().expect("calls");
            *calls += 1;
            if *calls == 1 {
                Ok(Box::new(Reply(Some(Delta {
                    text: "first answer".into(),
                    stop_reason: Some("stop".into()),
                    ..Default::default()
                }))))
            } else {
                Err(h_agent_core::Error::new(
                    h_agent_core::ErrorKind::Invalid,
                    "second task exploded",
                ))
            }
        }
    }

    let base = scratch("pull-failure");
    let provider = Arc::new(FirstThenError {
        calls: Mutex::new(0),
    });
    let mut opt = h_agent_subagent::Options::new(
        provider.clone(),
        &base,
        base.to_string_lossy().into_owned(),
        "test-model",
    );
    opt.now = Arc::new(|| 1_777_863_721_000);
    opt.clock = Arc::new(|| 1_777_863_721_000);
    let subagent = Arc::new(h_agent_subagent::Runner::new(opt).expect("subagent runner"));
    let workers = SubagentWorkers::new(subagent, base.to_string_lossy().into_owned());

    let team_root = base.join("team");
    let board = h_agent_team::Board::open(&team_root).expect("board");
    board
        .add_task(h_agent_team::NewTask::new("task one").id("t1"))
        .expect("add t1");
    board
        .add_task(h_agent_team::NewTask::new("task two").id("t2"))
        .expect("add t2");
    let plan = h_agent_team::Plan::new(&team_root).worker(
        h_agent_team::WorkerSpec::new("alpha", "do the work")
            .task("t1")
            .pull(true),
    );
    let report = h_agent_team::run::run(&plan, &board, &workers);
    assert!(
        !report.ok(),
        "a failed pulled task must still fail the report: {report:?}"
    );
    assert_eq!(
        report.tasks,
        h_agent_team::TaskCounts {
            claimed: 2,
            completed: 1,
            failed: 1
        }
    );
    assert_eq!(
        board.task("t1").expect("t1").status,
        h_agent_team::Status::Completed,
        "the already succeeded assigned task must stay completed"
    );
    assert_eq!(
        board.task("t2").expect("t2").status,
        h_agent_team::Status::Pending,
        "the failed pulled task goes back to pending"
    );
    let worker = report.worker("alpha").expect("alpha");
    assert!(worker.ok, "the assigned task itself succeeded: {worker:?}");
    assert_eq!(worker.text, "first answer");
    assert!(worker.note.contains("task t2 failed"), "{}", worker.note);
    assert_eq!(*provider.calls.lock().expect("calls"), 2);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn the_team_schema_advertises_expert_only_when_a_roster_is_wired() {
    let plain = team_schema(false);
    assert!(
        plain["properties"]["members"]["items"]["properties"]
            .get("expert")
            .is_none(),
        "the plain team tool must not offer a field it ignores: {plain}"
    );

    let aware = team_schema(true);
    assert_eq!(
        aware["properties"]["members"]["items"]["properties"]["expert"]["type"],
        json!("string")
    );
    assert_eq!(aware["required"], json!(["members"]));
    for schema in [&plain, &aware] {
        assert_eq!(schema["properties"]["pull"]["type"], json!("boolean"));
        assert_eq!(schema["properties"]["leaseMs"]["type"], json!("integer"));
        assert_eq!(schema["properties"]["leaseMs"]["minimum"], json!(1));
        assert_eq!(
            schema["properties"]["members"]["items"]["properties"]["pull"]["type"],
            json!("boolean")
        );
    }
}

#[test]
fn the_team_tool_passes_pull_defaults_and_member_overrides_to_workers() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    let runner: Arc<dyn h_agent_team::WorkerRunner> = Arc::new(
        h_agent_team::RecordingRunner::from_fn(move |call: &h_agent_team::Call<'_>| {
            sink.lock()
                .expect("seen")
                .push((call.name().to_string(), call.spec.pull));
            Ok(h_agent_team::WorkerResult::ok("done"))
        }),
    );
    let base = scratch("team-tool-pull");
    let tool = TeamTool::new(runner, base.join("teams"), 2, Limits::default());
    let mut request = call(json!({
        "pull": true,
        "members": [
            {"name": "alpha", "prompt": "do alpha", "task": "alpha"},
            {"name": "beta", "prompt": "do beta", "task": "beta", "pull": false}
        ]
    }));
    request.name = TEAM_TOOL_NAME.to_string();
    let out = tool.call(request);
    assert!(!out.is_error, "{}", out.output);
    let mut seen = seen.lock().expect("seen").clone();
    seen.sort();
    assert_eq!(
        seen,
        vec![("alpha".to_string(), true), ("beta".to_string(), false)]
    );
    let _ = std::fs::remove_dir_all(&base);
}
