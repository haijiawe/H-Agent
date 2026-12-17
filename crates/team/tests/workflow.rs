//! The workflow document's acceptance tests: what a saved plan promises before it
//! starts, and what a second run does with the first run's results.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use h_agent_team::{
    run_workflow, run_workflow_with_cancel, Board, FailurePolicy, RecordingRunner, Step, StepWhen,
    Workflow, MAX_NAME_LEN, WORKFLOW_VERSION,
};

fn temp_dir(label: &str) -> std::path::PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "agent-team-workflow-{}-{}-{}-{}",
        std::process::id(),
        stamp,
        NEXT.fetch_add(1, Ordering::SeqCst),
        label
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn step(id: &str, prompt: &str, needs: &[&str]) -> Step {
    Step {
        id: id.to_string(),
        prompt: prompt.to_string(),
        steps: Vec::new(),
        max_parallel: None,
        needs: needs.iter().map(|need| need.to_string()).collect(),
        worker: String::new(),
        retries: 0,
        when: StepWhen::Success,
        timeout_ms: None,
        on_failure: FailurePolicy::Fail,
    }
}

fn workflow(steps: Vec<Step>) -> Workflow {
    Workflow {
        v: WORKFLOW_VERSION,
        name: "audit".to_string(),
        description: String::new(),
        max_parallel: None,
        steps,
    }
}

fn doc(json: &str) -> Workflow {
    Workflow::parse(json.as_bytes()).expect("a valid document")
}

#[test]
fn a_document_is_read_and_its_dependencies_form_levels() {
    let parsed = doc(r#"{
            "v": 1,
            "name": "audit",
            "steps": [
                {"id": "fix", "prompt": "fix what was found", "needs": ["read-a", "read-b"]},
                {"id": "read-a", "prompt": "read a"},
                {"id": "read-b", "prompt": "read b"},
                {"id": "report", "prompt": "summarise", "needs": ["fix"]}
            ]
        }"#);
    let levels = parsed.levels().expect("levels");
    let shape: Vec<Vec<&str>> = levels
        .iter()
        .map(|level| level.iter().map(|step| step.id.as_str()).collect())
        .collect();
    // Level order is the dependency order; inside a level ids are sorted, so two
    // runs of one document dispatch identically.
    assert_eq!(
        shape,
        vec![vec!["read-a", "read-b"], vec!["fix"], vec!["report"]]
    );
}

#[test]
fn a_ring_of_steps_is_refused_before_anything_starts() {
    let bytes = br#"{
        "v": 1,
        "name": "ring",
        "steps": [
            {"id": "a", "prompt": "a", "needs": ["b"]},
            {"id": "b", "prompt": "b", "needs": ["a"]}
        ]
    }"#;
    let error = Workflow::parse(bytes).expect_err("a ring is refused");
    assert_eq!(error.kind(), h_agent_core::ErrorKind::Invalid);
    let message = error.message();
    assert!(message.contains("\"a\""), "{message}");
    assert!(message.contains("\"b\""), "{message}");
    assert!(message.contains("ring"), "{message}");
}

#[test]
fn a_dependency_that_names_no_step_is_refused() {
    let error = Workflow::parse(
        br#"{"v":1,"name":"x","steps":[{"id":"a","prompt":"a","needs":["ghost"]}]}"#,
    )
    .expect_err("a dangling dependency is refused");
    assert!(error.message().contains("ghost"), "{}", error.message());
}

#[test]
fn a_missing_generation_and_an_unknown_field_are_both_refused() {
    let missing = Workflow::parse(br#"{"name":"x","steps":[{"id":"a","prompt":"a"}]}"#)
        .expect_err("no v is refused");
    assert!(
        missing.message().contains("\"v\" is missing"),
        "{}",
        missing.message()
    );
    let future = Workflow::parse(br#"{"v":2,"name":"x","steps":[{"id":"a","prompt":"a"}]}"#)
        .expect_err("a later generation is refused");
    assert!(
        future.message().contains("version 2"),
        "{}",
        future.message()
    );
    let extra =
        Workflow::parse(br#"{"v":1,"name":"x","steps":[{"id":"a","prompt":"a","bogus":2}]}"#)
            .expect_err("an unknown step field is refused");
    assert!(extra.message().contains("bogus"), "{}", extra.message());
}

#[test]
fn two_steps_in_one_level_may_not_share_a_worker_name() {
    let mut first = step("a", "a", &[]);
    first.worker = "w".to_string();
    let mut second = step("b", "b", &[]);
    second.worker = "w".to_string();
    let error = workflow(vec![first, second])
        .check()
        .expect_err("two workers with one name in one level");
    assert!(error.message().contains("\"w\""), "{}", error.message());
    assert!(
        error.message().contains(&MAX_NAME_LEN.to_string()) || error.message().contains("level"),
        "{}",
        error.message()
    );
}

#[test]
fn a_run_dispatches_level_by_level_and_reports_each_step() {
    let dir = temp_dir("levels");
    let board = Board::open(&dir).expect("board");
    let runner = RecordingRunner::succeeding();
    let plan = workflow(vec![
        step("read", "read the tree", &[]),
        step("fix", "fix what was found", &["read"]),
    ]);

    let report = run_workflow(&plan, &board, &dir, &runner, 2).expect("run");
    assert!(report.ok(), "{report:?}");
    assert_eq!(report.levels, 2);
    assert_eq!(report.steps.len(), 2);
    assert_eq!(report.skipped.len(), 0);
    // Two levels, two workers, two calls: the dependency was honoured by ordering,
    // not by a retry.
    assert_eq!(runner.calls(), 2);
    let seen: Vec<String> = runner.seen().iter().map(|call| call.name.clone()).collect();
    assert_eq!(seen, vec!["read".to_string(), "fix".to_string()]);
    // The board now says both steps completed, which is what a resume reads.
    assert_eq!(
        board.task("read").map(|task| task.status),
        Some(h_agent_team::Status::Completed)
    );
    assert_eq!(
        board.task("fix").map(|task| task.status),
        Some(h_agent_team::Status::Completed)
    );
}

#[test]
fn a_failed_level_stops_the_run_and_names_what_it_did_not_start() {
    let dir = temp_dir("failed");
    let board = Board::open(&dir).expect("board");
    let runner = RecordingRunner::failing("the child refused the brief");
    let plan = workflow(vec![
        step("read", "read", &[]),
        step("fix", "fix", &["read"]),
        step("report", "report", &["fix"]),
    ]);

    let report = run_workflow(&plan, &board, &dir, &runner, 1).expect("run");
    assert!(!report.ok());
    assert_eq!(runner.calls(), 1, "nothing past the failure is dispatched");
    let skipped: Vec<&str> = report.skipped.iter().map(|row| row.id.as_str()).collect();
    // Skipped in level order, not sorted: "fix" is the next thing that would have
    // run, and that is the order a reader wants.
    assert_eq!(skipped, vec!["fix", "report"]);
    assert!(report
        .skipped
        .iter()
        .all(|row| row.why.contains("failed at")));
    let read = report
        .steps
        .iter()
        .find(|row| row.id == "read")
        .expect("the failing step is in the report");
    assert!(!read.ok);
    assert!(read.note.contains("refused the brief"), "{}", read.note);
}

#[test]
fn a_second_run_retries_only_what_is_not_completed() {
    let dir = temp_dir("resume");
    let board = Board::open(&dir).expect("board");
    let plan = workflow(vec![
        step("read", "read", &[]),
        step("fix", "fix", &["read"]),
    ]);

    // First run: the read succeeds, the fix fails. The board keeps the read.
    let half = h_agent_team::RecordingRunner::from_fn(|call: &h_agent_team::Call| {
        if call.name() == "fix" {
            Ok(h_agent_team::WorkerResult::failed("no"))
        } else {
            Ok(h_agent_team::WorkerResult::ok("done"))
        }
    });
    let first = run_workflow(&plan, &board, &dir, &half, 1).expect("first run");
    assert!(!first.ok());
    assert_eq!(half.calls(), 2);

    // Second run: the read is completed and is not dispatched again; only the fix
    // is, and this time it succeeds.
    let second_runner = RecordingRunner::succeeding();
    let second = run_workflow(&plan, &board, &dir, &second_runner, 1).expect("second run");
    assert!(second.ok(), "{second:?}");
    assert_eq!(second_runner.calls(), 1, "the completed step is not re-run");
    let read = second
        .steps
        .iter()
        .find(|row| row.id == "read")
        .expect("the resumed step is reported");
    assert!(read.resumed);
    assert!(read.ok);
}

#[test]
fn a_step_retries_until_it_succeeds_and_reports_attempts() {
    let dir = temp_dir("retry");
    let board = Board::open(&dir).expect("board");
    let plan = doc(r#"{
        "v": 1,
        "name": "retry",
        "steps": [
            {"id": "flaky", "prompt": "try", "retries": 2},
            {"id": "after", "prompt": "after", "needs": ["flaky"]}
        ]
    }"#);
    let calls = AtomicUsize::new(0);
    let runner = RecordingRunner::from_fn(move |call: &h_agent_team::Call| {
        if call.name() == "flaky" {
            let attempt = calls.fetch_add(1, Ordering::SeqCst);
            if attempt < 2 {
                Ok(h_agent_team::WorkerResult::failed(format!(
                    "attempt {attempt} failed"
                )))
            } else {
                let mut result = h_agent_team::WorkerResult::ok("done");
                result.text = "done on third".into();
                Ok(result)
            }
        } else {
            Ok(h_agent_team::WorkerResult::ok("after done"))
        }
    });
    let report = run_workflow(&plan, &board, &dir, &runner, 1).expect("run");
    assert!(report.ok(), "{report:?}");
    assert_eq!(runner.calls(), 4, "flaky ran three times and after once");
    let flaky = report
        .steps
        .iter()
        .find(|row| row.id == "flaky")
        .expect("flaky report");
    assert!(flaky.ok);
    assert_eq!(flaky.attempts, 3);
    assert_eq!(flaky.output, "done on third");
}

#[test]
fn retries_are_bounded_and_an_exhausted_step_reports_its_attempts() {
    let dir = temp_dir("retry-exhausted");
    let board = Board::open(&dir).expect("board");
    let plan = doc(r#"{
        "v": 1,
        "name": "retry",
        "steps": [{"id": "flaky", "prompt": "try", "retries": 1}]
    }"#);
    let runner = RecordingRunner::failing("still failing");
    let report = run_workflow(&plan, &board, &dir, &runner, 1).expect("run");
    assert!(!report.ok());
    assert_eq!(runner.calls(), 2);
    let flaky = &report.steps[0];
    assert_eq!(flaky.attempts, 2);
    assert!(
        flaky.note.contains("failed after 2 attempts"),
        "{}",
        flaky.note
    );

    let too_many =
        Workflow::parse(br#"{"v":1,"name":"x","steps":[{"id":"a","prompt":"a","retries":99}]}"#)
            .expect_err("an unbounded retry count is refused");
    assert!(
        too_many.message().contains("retries"),
        "{}",
        too_many.message()
    );
}

#[test]
fn an_always_step_runs_after_a_failed_level_while_normal_steps_are_skipped() {
    let dir = temp_dir("always");
    let board = Board::open(&dir).expect("board");
    let plan = doc(r#"{
        "v": 1,
        "name": "gate",
        "steps": [
            {"id": "build", "prompt": "build"},
            {"id": "deploy", "prompt": "deploy", "needs": ["build"]},
            {"id": "report", "prompt": "report", "needs": ["deploy"], "when": "always"}
        ]
    }"#);
    let runner = RecordingRunner::from_fn(|call: &h_agent_team::Call| {
        if call.name() == "build" {
            Ok(h_agent_team::WorkerResult::failed("compile failed"))
        } else {
            let mut result = h_agent_team::WorkerResult::ok("reported");
            result.text = "reported".into();
            Ok(result)
        }
    });
    let report = run_workflow(&plan, &board, &dir, &runner, 1).expect("run");
    assert!(!report.ok());
    assert_eq!(runner.calls(), 2, "build failed, report always ran");
    let skipped: Vec<&str> = report.skipped.iter().map(|row| row.id.as_str()).collect();
    assert_eq!(skipped, vec!["deploy"]);
    let report_row = report
        .steps
        .iter()
        .find(|row| row.id == "report")
        .expect("report step");
    assert!(report_row.ok);
    assert_eq!(report_row.output, "reported");

    let bad = Workflow::parse(
        br#"{"v":1,"name":"x","steps":[{"id":"a","prompt":"a","when":"sometimes"}]}"#,
    )
    .expect_err("an unknown gate is refused");
    assert!(bad.message().contains("sometimes"), "{}", bad.message());
}

#[test]
fn a_cancelled_workflow_dispatches_nothing_and_names_skipped_steps() {
    let dir = temp_dir("cancel");
    let board = Board::open(dir.join("board")).expect("board");
    let plan = Workflow {
        v: WORKFLOW_VERSION,
        name: "cancelled".into(),
        description: String::new(),
        max_parallel: None,
        steps: vec![
            Step {
                id: "read".into(),
                prompt: "read".into(),
                steps: Vec::new(),
                max_parallel: None,
                needs: Vec::new(),
                worker: String::new(),
                retries: 0,
                when: StepWhen::Success,
                timeout_ms: None,
                on_failure: FailurePolicy::Fail,
            },
            Step {
                id: "write".into(),
                prompt: "write".into(),
                steps: Vec::new(),
                max_parallel: None,
                needs: vec!["read".into()],
                worker: String::new(),
                retries: 0,
                when: StepWhen::Success,
                timeout_ms: None,
                on_failure: FailurePolicy::Fail,
            },
        ],
    };
    let runner = RecordingRunner::succeeding();
    let token = Arc::new(AtomicBool::new(true));
    let report = run_workflow_with_cancel(&plan, &board, &dir, &runner, 1, Some(token))
        .expect("cancelled run reports");
    assert!(!report.ok());
    assert_eq!(runner.calls(), 0);
    let skipped: Vec<&str> = report.skipped.iter().map(|row| row.id.as_str()).collect();
    assert_eq!(skipped, vec!["read", "write"]);
    assert!(report
        .skipped
        .iter()
        .all(|row| row.why.contains("cancelled")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_workflow_parallel_cap_lowers_the_dispatcher_bound() {
    let dir = temp_dir("parallel-cap");
    let board = Board::open(dir.join("board")).expect("board");
    let mut plan = Workflow {
        v: WORKFLOW_VERSION,
        name: "capped".into(),
        description: String::new(),
        max_parallel: Some(1),
        steps: vec![
            Step {
                id: "a".into(),
                prompt: "a".into(),
                steps: Vec::new(),
                max_parallel: None,
                needs: Vec::new(),
                worker: String::new(),
                retries: 0,
                when: StepWhen::Success,
                timeout_ms: None,
                on_failure: FailurePolicy::Fail,
            },
            Step {
                id: "b".into(),
                prompt: "b".into(),
                steps: Vec::new(),
                max_parallel: None,
                needs: Vec::new(),
                worker: String::new(),
                retries: 0,
                when: StepWhen::Success,
                timeout_ms: None,
                on_failure: FailurePolicy::Fail,
            },
        ],
    };
    let runner = RecordingRunner::succeeding().with_delay(std::time::Duration::from_millis(30));
    let report = run_workflow(&plan, &board, &dir, &runner, 4).expect("run");
    assert!(report.ok(), "{report:?}");
    assert_eq!(runner.calls(), 2);
    assert_eq!(runner.max_inside(), 1);

    plan.max_parallel = Some(0);
    let error = plan.check().expect_err("zero is refused");
    assert!(
        error.message().contains("maxParallel"),
        "{}",
        error.message()
    );
    plan.max_parallel = Some(h_agent_team::MAX_PARALLEL + 1);
    assert!(plan.check().is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_step_report_carries_the_worker_output_text() {
    let dir = temp_dir("output");
    let board = Board::open(dir.join("board")).expect("board");
    let plan = workflow(vec![Step {
        id: "ask".into(),
        prompt: "answer".into(),
        steps: Vec::new(),
        max_parallel: None,
        needs: Vec::new(),
        worker: String::new(),
        retries: 0,
        when: StepWhen::Success,
        timeout_ms: None,
        on_failure: FailurePolicy::Fail,
    }]);
    let runner = RecordingRunner::from_fn(|_| {
        let mut result = h_agent_team::WorkerResult::ok("done");
        result.text = "structured answer".into();
        Ok(result)
    });
    let report = run_workflow(&plan, &board, &dir, &runner, 1).expect("run");
    assert_eq!(report.steps.len(), 1);
    assert_eq!(report.steps[0].output, "structured answer");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_step_timeout_fails_a_late_answer_and_is_validated() {
    let dir = temp_dir("step-timeout");
    let board = Board::open(&dir).expect("board");
    let plan = doc(r#"{
        "v": 1,
        "name": "timeout",
        "steps": [{"id": "slow", "prompt": "wait", "timeoutMs": 25}]
    }"#);
    let runner = RecordingRunner::from_fn(|_| {
        std::thread::sleep(std::time::Duration::from_millis(120));
        Ok(h_agent_team::WorkerResult::ok("late"))
    });
    let report = run_workflow(&plan, &board, &dir, &runner, 1).expect("run");
    assert!(!report.ok());
    let slow = &report.steps[0];
    assert!(!slow.ok);
    assert!(slow.note.contains("timed out after 25 ms"), "{}", slow.note);
    assert_eq!(slow.attempts, 1);
    let task = board.task("slow").expect("task");
    assert!(task
        .last_error
        .as_deref()
        .is_some_and(|why| why.contains("timed out after 25 ms")));

    for bad in ["0", "86400001"] {
        let text = format!(
            r#"{{"v":1,"name":"bad","steps":[{{"id":"a","prompt":"a","timeoutMs":{bad}}}]}}"#
        );
        let error = Workflow::parse(text.as_bytes()).expect_err("bad timeout refused");
        assert!(error.message().contains("timeoutMs"), "{}", error.message());
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn on_failure_continue_runs_independent_steps_and_skips_dependents() {
    let dir = temp_dir("continue-policy");
    let board = Board::open(&dir).expect("board");
    let plan = doc(r#"{
        "v": 1,
        "name": "resilient",
        "steps": [
            {"id": "a", "prompt": "a", "onFailure": "continue"},
            {"id": "b", "prompt": "b"},
            {"id": "after_a", "prompt": "needs a", "needs": ["a"]},
            {"id": "after_b", "prompt": "needs b", "needs": ["b"]}
        ]
    }"#);
    let runner = RecordingRunner::from_fn(|call: &h_agent_team::Call| {
        if call.name() == "a" {
            Ok(h_agent_team::WorkerResult::failed("a broke"))
        } else {
            Ok(h_agent_team::WorkerResult::ok("done"))
        }
    });
    let report = run_workflow(&plan, &board, &dir, &runner, 2).expect("run");
    assert!(!report.ok(), "the failed step is still a failure");
    let ok_ids: Vec<&str> = report
        .steps
        .iter()
        .filter(|row| row.ok)
        .map(|row| row.id.as_str())
        .collect();
    assert!(
        ok_ids.contains(&"b") && ok_ids.contains(&"after_b"),
        "{ok_ids:?}"
    );
    let skipped: Vec<&str> = report.skipped.iter().map(|row| row.id.as_str()).collect();
    assert_eq!(skipped, vec!["after_a"]);
    assert!(
        report.skipped[0].why.contains("needs step \"a\""),
        "{}",
        report.skipped[0].why
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn nested_workflow_runs_on_its_own_board_and_respects_step_max_parallel() {
    let dir = temp_dir("nested");
    let board = Board::open(dir.join("board")).expect("board");
    let plan = doc(r#"{
        "v": 1,
        "name": "nested-flow",
        "steps": [
            {
                "id": "research",
                "maxParallel": 1,
                "steps": [
                    {"id": "gather", "prompt": "gather"},
                    {"id": "check", "prompt": "check", "needs": ["gather"]}
                ]
            },
            {"id": "summarize", "prompt": "summarize", "needs": ["research"]}
        ]
    }"#);
    let runner = RecordingRunner::succeeding().with_delay(std::time::Duration::from_millis(20));
    let report = run_workflow(&plan, &board, &dir, &runner, 4).expect("run");
    assert!(report.ok(), "{report:?}");
    assert_eq!(runner.calls(), 3);
    let names: Vec<String> = runner.seen().into_iter().map(|call| call.name).collect();
    assert_eq!(names, vec!["gather", "check", "summarize"]);
    assert_eq!(
        runner.max_inside(),
        1,
        "step maxParallel caps nested workers"
    );

    let research = report
        .steps
        .iter()
        .find(|row| row.id == "research")
        .expect("composite step report");
    assert!(research.ok, "{research:?}");
    assert!(
        research.output.contains("\"gather\""),
        "nested report is preserved: {}",
        research.output
    );
    assert!(dir
        .join("nested")
        .join("research")
        .join("board.json")
        .exists());
    let nested = Board::open(dir.join("nested").join("research")).expect("nested board");
    assert!(nested.task("gather").is_some());
    assert!(nested.task("check").is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn nested_workflow_resume_reuses_completed_inner_steps() {
    let dir = temp_dir("nested-resume");
    let board = Board::open(dir.join("board")).expect("board");
    let plan = doc(r#"{
        "v": 1,
        "name": "nested-resume",
        "steps": [
            {
                "id": "research",
                "steps": [
                    {"id": "gather", "prompt": "gather"},
                    {"id": "check", "prompt": "check", "needs": ["gather"]}
                ]
            },
            {"id": "summarize", "prompt": "summarize", "needs": ["research"]}
        ]
    }"#);
    let check_calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&check_calls);
    let runner = RecordingRunner::from_fn(move |call: &h_agent_team::Call| {
        if call.name() == "check" && counter.fetch_add(1, Ordering::SeqCst) == 0 {
            Ok(h_agent_team::WorkerResult::failed("first check failed"))
        } else {
            Ok(h_agent_team::WorkerResult::ok("done"))
        }
    });
    let first = run_workflow(&plan, &board, &dir, &runner, 2).expect("first run");
    assert!(!first.ok(), "{first:?}");
    assert_eq!(runner.calls(), 2);

    let second = run_workflow(&plan, &board, &dir, &runner, 2).expect("second run");
    assert!(second.ok(), "{second:?}");
    assert_eq!(check_calls.load(Ordering::SeqCst), 2);
    assert_eq!(runner.calls(), 4, "only check and summarize run again");
    let names: Vec<String> = runner.seen().into_iter().map(|call| call.name).collect();
    assert_eq!(names, vec!["gather", "check", "check", "summarize"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn nested_step_validation_refuses_ambiguous_shapes() {
    let both = Workflow::parse(
        br#"{
        "v": 1,
        "name": "bad",
        "steps": [
            {"id": "outer", "prompt": "oops", "steps": [{"id": "inner", "prompt": "ok"}]}
        ]
    }"#,
    )
    .expect_err("prompt plus steps is refused");
    assert!(
        both.message().contains("both prompt and nested steps"),
        "{}",
        both.message()
    );

    let cap_on_leaf = Workflow::parse(
        br#"{
        "v": 1,
        "name": "bad",
        "steps": [{"id": "leaf", "prompt": "work", "maxParallel": 2}]
    }"#,
    )
    .expect_err("leaf maxParallel is refused");
    assert!(
        cap_on_leaf.message().contains("without nested steps"),
        "{}",
        cap_on_leaf.message()
    );

    let bad_need = Workflow::parse(
        br#"{
        "v": 1,
        "name": "bad",
        "steps": [
            {"id": "outer", "steps": [{"id": "inner", "prompt": "work", "needs": ["missing"]}]}
        ]
    }"#,
    )
    .expect_err("unknown nested need is refused");
    assert!(
        bad_need.message().contains("not a step in this document"),
        "{}",
        bad_need.message()
    );
}
