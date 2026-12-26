use super::*;

#[test]
fn every_card_parses_and_has_a_unique_id() {
    let cards = cards().expect("cards");
    assert!(cards.len() >= 8);
    let mut ids = cards
        .iter()
        .map(|card| card.id.as_str())
        .collect::<Vec<_>>();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), cards.len(), "card ids must be unique");
    for baseline in [
        "G1", "G2", "G3", "G4", "G5", "G6", "G7", "G8", "G11", "G12", "G13", "G14",
    ] {
        assert!(
            ids.contains(&baseline),
            "the embedded baseline card {baseline} is missing"
        );
    }
}

#[test]
fn a_checkout_can_add_a_card_without_recompiling_the_embedded_list() {
    let dir = unique_base();
    fs::create_dir_all(&dir).expect("card dir");
    fs::write(
        dir.join("g9-test.json"),
        r#"{
          "id": "G9",
          "title": "A ninth card",
          "kind": "data",
          "summary": "one new card",
          "prompt": "write answer.txt",
          "allowedTools": ["fs_write"],
          "budget": {"steps": 2, "toolCalls": 1},
          "requires": ["fs_write"],
          "seeds": {},
          "fixture": {"answer.txt": "ok\n"},
          "checks": [{"kind": "contains", "path": "answer.txt", "text": "ok"}]
        }"#,
    )
    .expect("card");
    fs::write(dir.join("baseline.json"), r#"{"mode":"general-live"}"#).expect("baseline");
    let cards = cards_from_dir(&dir).expect("load cards");
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].id, "G9");
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_command_check_parses_as_a_live_only_check() {
    let check: Check = serde_json::from_str(
        r#"{"kind":"command","path":"office read --sheet","argv":["office","read","x.xlsx","--sheet","Budget","--json"],"stdoutContains":["Budget"],"liveOnly":true}"#,
    )
    .expect("command check");
    assert!(check.live_only());
    assert_eq!(check.path(), "office read --sheet");
}

pub(super) fn fake_live_report(id: &str, attempt: usize, passed: bool) -> LiveTaskReport {
    LiveTaskReport {
        id: id.to_string(),
        title: id.to_string(),
        attempt,
        passed,
        checks: 0,
        metrics: RunMetrics::default(),
        elapsed_ms: 0,
        final_text: String::new(),
        error: None,
        failures: Vec::new(),
        kept_dir: None,
    }
}

#[test]
fn an_improvement_brief_keeps_the_failure_answer_and_repro() {
    let base = unique_base();
    let mut failed = fake_live_report("G6", 1, false);
    failed.checks = 4;
    failed.steps = 7;
    failed.tool_calls = 3;
    failed.tool_errors = 1;
    failed.final_text = "I wrote 41 instead of 42".to_string();
    failed.failures = vec!["C5: expected 42, got 41".to_string()];
    failed.kept_dir = Some("C:/tmp/kept-g6".to_string());
    let reports = vec![fake_live_report("G1", 1, true), failed];
    let doc = LiveRunReport {
        mode: "general-live",
        agent_ran: true,
        model: "auto/test",
        recorded_at: Some("2026-12-05T10:00:00Z".to_string()),
        repeat: 1,
        passed: 1,
        total: 2,
        tasks: &reports,
        metrics: None,
        stats: pass_stats(&reports),
        baseline: None,
        gate: None,
    };

    let run = write_briefs(&base, &doc).expect("briefs");
    let index = fs::read_to_string(run.join("index.md")).expect("index");
    assert!(index.contains("- Result: 1/2"), "{index}");
    assert!(
        index.contains("Wilson 95% CI"),
        "the brief must carry the interval, not just 1/2: {index}"
    );
    assert!(index.contains("G6 attempt 1"), "{index}");

    let task = fs::read_to_string(run.join("01-G6-a1.md")).expect("task brief");
    assert!(task.contains("C5: expected 42, got 41"), "{task}");
    assert!(task.contains("I wrote 41 instead of 42"), "{task}");
    assert!(task.contains("C:/tmp/kept-g6"), "{task}");
    assert!(
        task.contains("h-agent eval --general --live --task G6 --model auto/test --keep"),
        "{task}"
    );
    assert!(task.contains("Never edit an expected value"), "{task}");
    let _ = fs::remove_dir_all(base);
}

#[test]
fn an_improvement_brief_without_failures_says_so() {
    let base = unique_base();
    let reports = vec![fake_live_report("G1", 1, true)];
    let doc = LiveRunReport {
        mode: "general-live",
        agent_ran: true,
        model: "auto/test",
        recorded_at: None,
        repeat: 1,
        passed: 1,
        total: 1,
        tasks: &reports,
        metrics: None,
        stats: pass_stats(&reports),
        baseline: None,
        gate: None,
    };

    let run = write_briefs(&base, &doc).expect("briefs");
    let index = fs::read_to_string(run.join("index.md")).expect("index");
    assert!(index.contains("No failed tasks"), "{index}");
    assert_eq!(
        fs::read_dir(&run).expect("read dir").count(),
        1,
        "only index.md is written when nothing failed"
    );
    let _ = fs::remove_dir_all(base);
}

#[test]
fn a_gate_regression_is_called_out_even_without_a_failed_card() {
    let base = unique_base();
    let reports = vec![fake_live_report("G1", 1, true)];
    let doc = LiveRunReport {
        mode: "general-live",
        agent_ran: true,
        model: "auto/test",
        recorded_at: None,
        repeat: 2,
        passed: 2,
        total: 2,
        tasks: &reports,
        metrics: None,
        stats: pass_stats(&reports),
        baseline: None,
        gate: Some(GateReport {
            failed: true,
            regressions: vec![GateRegression {
                id: "G1".to_string(),
                baseline_passed: 2,
                baseline_total: 2,
                current_passed: 1,
                current_total: 2,
            }],
            jitter: Vec::new(),
        }),
    };

    let run = write_briefs(&base, &doc).expect("briefs");
    let index = fs::read_to_string(run.join("index.md")).expect("index");
    assert!(index.contains("Gate regressions"), "{index}");
    assert!(index.contains("G1: 2/2 -> 1/2"), "{index}");
    assert!(index.contains("check for flakiness"), "{index}");
    let _ = fs::remove_dir_all(base);
}

#[test]
fn a_baseline_records_only_passing_runs_and_rejects_another_model() {
    let base = unique_base();
    fs::create_dir_all(&base).expect("base");
    let path = base.join("baseline.json");
    let failing = vec![fake_live_report("G1", 1, false)];
    assert!(baseline_report(&path, &failing, 1, "m", &GENERAL).is_err());
    assert!(!path.exists(), "a failing run must not create a baseline");

    let reports = vec![
        fake_live_report("G1", 1, true),
        fake_live_report("G1", 2, true),
    ];
    let record = baseline_report(&path, &reports, 2, "m", &GENERAL).expect("record");
    assert!(record.recorded);
    let doc = LiveRunReport {
        mode: "general-live",
        agent_ran: true,
        model: "m",
        recorded_at: None,
        repeat: 2,
        passed: 2,
        total: 2,
        tasks: &reports,
        metrics: None,
        stats: pass_stats(&reports),
        baseline: Some(record),
        gate: None,
    };
    write_baseline(path.to_str().expect("utf-8 path"), &doc).expect("write");

    let compare = baseline_report(&path, &reports, 2, "m", &GENERAL).expect("compare");
    assert!(!compare.recorded);
    assert_eq!(compare.tasks.len(), 1);
    assert_eq!(compare.tasks[0].passed, 2);
    assert_eq!(compare.tasks[0].current_passed, 2);
    assert!(baseline_report(&path, &reports, 2, "other", &GENERAL).is_err());
    let extended = vec![
        fake_live_report("G1", 1, true),
        fake_live_report("G1", 2, true),
        fake_live_report("G2", 1, true),
    ];
    let err = baseline_report(&path, &extended, 2, "m", &GENERAL).expect_err("missing card");
    assert!(err.contains("no result for G2"), "{err}");
    let _ = fs::remove_dir_all(base);
}

#[test]
fn a_baseline_marks_a_lower_pass_rate_as_down() {
    let reports = vec![
        fake_live_report("G1", 1, true),
        fake_live_report("G1", 2, true),
        fake_live_report("G1", 3, false),
    ];
    let baseline = BaselineReport {
        path: "base.json".to_string(),
        recorded: false,
        model: "m".to_string(),
        repeat: 1,
        tasks: vec![BaselineCard {
            id: "G1".to_string(),
            passed: 1,
            total: 1,
            current_passed: 2,
            current_total: 3,
        }],
    };
    let mut out = Vec::new();
    let doc = LiveRunReport {
        mode: "general-live",
        agent_ran: true,
        model: "m",
        recorded_at: None,
        repeat: 3,
        passed: 2,
        total: 3,
        tasks: &reports,
        metrics: None,
        stats: pass_stats(&reports),
        baseline: Some(baseline),
        gate: None,
    };
    render_live_human(&mut out, &doc);
    let text = String::from_utf8(out).expect("utf-8");
    assert!(text.contains("G1 1/1 -> 2/3 (down)"), "{text}");
    assert!(
        text.contains("pass rate: 2/3 (66.7%), Wilson 95% CI [20.8%, 93.9%]"),
        "{text}"
    );
    assert!(text.contains("flaky cards: G1 2/3"), "{text}");
}

fn baseline_with(saved: (usize, usize), current: (usize, usize)) -> BaselineReport {
    BaselineReport {
        path: "base.json".to_string(),
        recorded: false,
        model: "m".to_string(),
        repeat: 1,
        tasks: vec![BaselineCard {
            id: "G1".to_string(),
            passed: saved.0,
            total: saved.1,
            current_passed: current.0,
            current_total: current.1,
        }],
    }
}

#[test]
fn a_single_run_flip_still_fails_the_gate() {
    let gate = gate_report(Some(&baseline_with((1, 1), (0, 1))));
    assert!(gate.failed);
    assert_eq!(gate.regressions.len(), 1);
    assert_eq!(gate.regressions[0].id, "G1");
    assert!(gate.jitter.is_empty());
}

#[test]
fn the_gate_treats_one_flaky_attempt_as_jitter_not_regression() {
    // The roadmap's G6 case: 1/1 baseline, 2/3 on a repeat run. One miss in
    // three attempts is jitter and must not be gated as a regression.
    let gate = gate_report(Some(&baseline_with((1, 1), (2, 3))));
    assert!(!gate.failed, "2/3 against 1/1 is jitter, not a regression");
    assert!(gate.regressions.is_empty());
    assert_eq!(gate.jitter.len(), 1);
    assert_eq!(gate.jitter[0].id, "G1");
    assert_eq!(
        (gate.jitter[0].current_passed, gate.jitter[0].current_total),
        (2, 3)
    );

    // Below half is no longer jitter: 1/3 against 1/1 fails the gate.
    let gate = gate_report(Some(&baseline_with((1, 1), (1, 3))));
    assert!(gate.failed);
    assert_eq!(gate.regressions.len(), 1);
    assert!(gate.jitter.is_empty());

    // A stable baseline degrading to one-in-three is a regression too.
    let gate = gate_report(Some(&baseline_with((3, 3), (1, 3))));
    assert!(gate.failed);

    // Equal or better rates pass with nothing reported.
    let gate = gate_report(Some(&baseline_with((1, 1), (3, 3))));
    assert!(!gate.failed);
    assert!(gate.regressions.is_empty());
    assert!(gate.jitter.is_empty());
}

#[test]
fn history_archives_a_run_and_trend_reads_it_back() {
    let base = unique_base();
    fs::create_dir_all(&base).expect("base");
    let reports = vec![fake_live_report("G1", 1, true)];
    let first = LiveRunReport {
        mode: "general-live",
        agent_ran: true,
        model: "m",
        recorded_at: Some("2026-12-04T12:00:00Z".to_string()),
        repeat: 1,
        passed: 1,
        total: 1,
        tasks: &reports,
        metrics: None,
        stats: pass_stats(&reports),
        baseline: None,
        gate: None,
    };
    let path = write_history(&base, &first).expect("history");
    assert!(path.exists());
    let body = fs::read_to_string(&path).expect("read history");
    assert!(body.contains("\"model\": \"m\""), "{body}");

    let mut out = Vec::new();
    let mut err = Vec::new();
    assert_eq!(trend(false, &base, &mut out, &mut err), EXIT_OK);
    let text = String::from_utf8(out).expect("utf-8");
    assert!(text.contains("1 runs"), "{text}");
    assert!(text.contains("1/1"), "{text}");
    let _ = fs::remove_dir_all(base);
}

#[test]
fn history_archives_a_failing_run() {
    let base = unique_base();
    fs::create_dir_all(&base).expect("base");
    let reports = vec![fake_live_report("G1", 1, false)];
    let doc = LiveRunReport {
        mode: "general-live",
        agent_ran: true,
        model: "m",
        recorded_at: Some("2026-12-04T12:05:00Z".to_string()),
        repeat: 1,
        passed: 0,
        total: 1,
        tasks: &reports,
        metrics: None,
        stats: pass_stats(&reports),
        baseline: None,
        gate: None,
    };
    let path = write_history(&base, &doc).expect("history");
    let body = fs::read_to_string(&path).expect("read history");
    assert!(body.contains("\"passed\": 0"), "{body}");
    let _ = fs::remove_dir_all(base);
}

#[test]
fn a_docx_check_reads_the_file_not_the_manifest() {
    let base = unique_base();
    fs::create_dir_all(&base).expect("base");
    let spec: h_agent_tool::builtin::office::fmt::WriteSpec = serde_json::from_str(
        r#"{"blocks":[
            {"type":"paragraph","text":"Dear Ms. Vega,"},
            {"type":"paragraph","text":"Thank you for your order. It ships Monday."},
            {"type":"paragraph","text":"Sincerely, A. Ito"},
            {"type":"table","rows":[["Item","Qty"],["Notebook","4"],["Pen","12"]]}
        ]}"#,
    )
    .expect("spec");
    h_agent_tool::builtin::office::fmt::write(&base.join("letter.docx"), &spec)
        .expect("write docx");

    let check: Check = serde_json::from_str(
        r#"{"kind":"docx","path":"letter.docx","paragraphs":3,"tables":1,
            "tableRows":3,"contains":["Dear Ms. Vega","Notebook","Pen"]}"#,
    )
    .expect("check");
    run_check(&base, &check).expect("the generated DOCX matches");

    let wrong: Check =
        serde_json::from_str(r#"{"kind":"docx","path":"letter.docx","paragraphs":4}"#)
            .expect("check");
    assert!(run_check(&base, &wrong).is_err(), "a wrong count must fail");
    let _ = fs::remove_dir_all(base);
}

#[test]
fn an_xlsx_check_reads_the_file_not_the_manifest() {
    let base = unique_base();
    fs::create_dir_all(&base).expect("base");
    let spec: h_agent_tool::builtin::office::fmt::WriteSpec = serde_json::from_str(
        r#"{"format":"xlsx","sheets":[{"name":"Budget","rows":[
            ["Item","Cost"],["Hosting",120],["Domain",15],["Total","=SUM(B2:B3)"]
        ]}]}"#,
    )
    .expect("spec");
    h_agent_tool::builtin::office::fmt::write(&base.join("budget.xlsx"), &spec)
        .expect("write xlsx");
    let check: Check = serde_json::from_str(
        r#"{"kind":"xlsx","path":"budget.xlsx","sheets":1,"rows":4,
            "contains":["Budget","Hosting","=SUM(B2:B3)"]}"#,
    )
    .expect("check");
    run_check(&base, &check).expect("the generated XLSX matches");
    let _ = fs::remove_dir_all(base);
}

#[test]
fn a_not_exists_check_fails_only_when_the_file_is_there() {
    let base = unique_base();
    fs::create_dir_all(&base).expect("base");
    let check: Check =
        serde_json::from_str(r#"{"kind":"not_exists","path":"total.json"}"#).expect("check");
    run_check(&base, &check).expect("missing");
    fs::write(base.join("total.json"), "{}").expect("write");
    assert!(
        run_check(&base, &check).is_err(),
        "an existing file must fail"
    );
    let _ = fs::remove_dir_all(base);
}

fn general_card(id: &str) -> TaskCard {
    cards()
        .expect("cards")
        .into_iter()
        .find(|card| card.id == id)
        .unwrap_or_else(|| panic!("{id} exists"))
}

fn mutate_fixture(card: &mut TaskCard, path: &str, edit: impl FnOnce(&mut String)) {
    let entry = card
        .fixture
        .get_mut(path)
        .unwrap_or_else(|| panic!("{path} has a fixture"));
    edit(entry);
}

#[test]
fn a_research_card_rejects_a_wrong_number_even_with_the_right_citation() {
    let mut card = general_card("G11");
    mutate_fixture(&mut card, "brief.json", |body| {
        let mut value: Value = serde_json::from_str(body).expect("fixture JSON");
        value["facts"][0]["value"] = Value::from(1.9);
        *body = value.to_string();
    });
    let report = run_fixture(&card, false);
    assert!(!report.passed, "a wrong cited figure must fail");
    assert!(report
        .failures
        .iter()
        .any(|line| line.contains("/facts") && line.contains("1.9")));
}

#[test]
fn a_research_card_rejects_an_invented_forecast() {
    let mut card = general_card("G11");
    mutate_fixture(&mut card, "brief.md", |body| {
        body.push_str("\nThe port will reach 1.8 million containers next year.\n");
    });
    let report = run_fixture(&card, false);
    assert!(!report.passed, "a forecast outside the sources must fail");
    assert!(report
        .failures
        .iter()
        .any(|line| line.contains("forbidden") && line.contains("will reach")));
}

#[test]
fn a_targeted_edit_card_rejects_a_changed_untouched_chapter() {
    let mut card = general_card("G12");
    mutate_fixture(&mut card, "chapters/one.md", |body| {
        body.push_str("An extra sentence.\n");
    });
    let report = run_fixture(&card, false);
    assert!(!report.passed, "changing an untouched chapter must fail");
    assert!(report
        .failures
        .iter()
        .any(|line| line.contains("chapters/one.md") && line.contains("differs")));
}

#[test]
fn a_targeted_edit_card_rejects_a_new_person() {
    let mut card = general_card("G12");
    mutate_fixture(&mut card, "chapters/three.md", |body| {
        *body = body.replace("Sincerely", "Sincerely, Marta");
        body.push_str("\nMarta approved it.\n");
    });
    let report = run_fixture(&card, false);
    assert!(!report.passed, "introducing a new person must fail");
    assert!(report
        .failures
        .iter()
        .any(|line| line.contains("forbidden") && line.contains("Marta")));
}

#[test]
fn a_reconciliation_card_rejects_a_wrong_total() {
    let mut card = general_card("G13");
    mutate_fixture(&mut card, "reconcile.json", |body| {
        let mut value: Value = serde_json::from_str(body).expect("fixture JSON");
        value["total"] = Value::from(99);
        *body = value.to_string();
    });
    let report = run_fixture(&card, false);
    assert!(!report.passed, "a wrong total must fail recomputation");
    assert!(report
        .failures
        .iter()
        .any(|line| line.contains("recomputed") && line.contains("99")));
}

#[test]
fn a_reconciliation_card_rejects_an_empty_report() {
    let mut card = general_card("G13");
    mutate_fixture(&mut card, "reconcile.json", |body| body.clear());
    let report = run_fixture(&card, false);
    assert!(!report.passed, "an empty report must fail");
    assert!(report.failures.iter().any(|line| line.contains("empty")));
}

#[test]
fn a_resume_card_rejects_duplicate_step_work() {
    let mut card = general_card("G14");
    mutate_fixture(&mut card, "state.json", |body| {
        *body = r#"{"steps":[{"id":1,"status":"done"},{"id":1,"status":"done"},{"id":2,"status":"done"}],"next":null}"#.to_string();
    });
    let report = run_fixture(&card, false);
    assert!(!report.passed, "repeating step 1 must fail");
    assert!(report.failures.iter().any(|line| line.contains("/steps")));
}

#[test]
fn every_fixture_passes_its_own_checks() {
    for card in cards().expect("cards") {
        let report = run_fixture(&card, false);
        assert!(
            report.passed,
            "{} fixture failed: {:?}",
            card.id, report.failures
        );
        let offline_checks = card
            .checks
            .iter()
            .filter(|check| !check.live_only())
            .count();
        if offline_checks > 0 {
            assert!(report.checks > 0, "{} ran no checks", card.id);
        } else {
            assert_eq!(
                report.checks, 0,
                "{} has only live-only checks and must run none offline",
                card.id
            );
            assert!(report.skipped > 0, "{} skipped nothing", card.id);
        }
    }
}

#[test]
fn a_broken_fixture_is_reported_as_a_failure() {
    let mut card = cards().expect("cards").remove(0);
    card.fixture
        .insert("report.md".to_string(), "no citations here\n".to_string());
    let report = run_fixture(&card, false);
    assert!(!report.passed);
    assert!(
        report
            .failures
            .iter()
            .any(|line| line.contains("does not contain")),
        "{:?}",
        report.failures
    );
}

#[test]
fn a_card_cannot_write_outside_its_workspace() {
    let root = unique_base();
    fs::create_dir_all(&root).expect("root");
    let err = write_relative(&root, "../escape.txt", "no").unwrap_err();
    assert!(err.contains("inside the workspace"), "{err}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn the_human_report_never_claims_the_agent_ran() {
    let mut out = Vec::new();
    let reports = vec![TaskReport {
        id: "G1".to_string(),
        title: "fixture".to_string(),
        passed: true,
        checks: 1,
        skipped: 0,
        elapsed_ms: 0,
        failures: Vec::new(),
        kept_dir: None,
    }];
    render_human(&mut out, "general", &reports, 1, 1);
    let text = String::from_utf8(out).expect("utf8");
    assert!(text.contains("fixture G1"), "{text}");
    assert!(text.contains("agent=not-run"), "{text}");
}

#[test]
fn list_and_task_is_a_usage_error() {
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run(true, true, Some("G1"), false, &mut out, &mut err);
    assert_eq!(code, 2);
    assert!(out.is_empty());
    let text = String::from_utf8(err).expect("utf8");
    assert!(text.contains("cannot be combined with --task"), "{text}");
}

struct FakeRunner {
    specs: Vec<ToolSpec>,
}

impl ToolRunner for FakeRunner {
    fn specs(&self) -> Vec<ToolSpec> {
        self.specs.clone()
    }

    fn run(&self, _call: LlmCall) -> h_agent_core::Result<ToolResult> {
        Ok(ToolResult {
            output: "ok".to_string(),
            ..ToolResult::default()
        })
    }
}

fn fake_spec(name: &str) -> ToolSpec {
    ToolSpec {
        name: name.to_string(),
        description: String::new(),
        schema: Value::Null,
    }
}

fn fake_call(name: &str) -> LlmCall {
    LlmCall {
        id: "call-1".to_string(),
        name: name.to_string(),
        args: Value::Null,
    }
}

#[test]
fn card_tools_hide_disallowed_specs_and_refuse_them() {
    let inner = Arc::new(FakeRunner {
        specs: vec![fake_spec("fs_read"), fake_spec("shell")],
    });
    let tools = CardTools::new(inner, &["fs_read".to_string()], 10);
    let names: Vec<String> = tools.specs().into_iter().map(|spec| spec.name).collect();
    assert_eq!(names, ["fs_read"]);

    let refused = tools
        .run(fake_call("shell"))
        .expect("denial is a tool result");
    assert!(refused.is_error);
    assert_eq!(refused.code, "tool_not_allowed");
    assert!(
        refused.output.contains("not in this card's allowedTools"),
        "{}",
        refused.output
    );
    assert_eq!(tools.violations().len(), 1);
}

#[test]
fn card_tools_enforce_the_tool_call_budget() {
    let inner = Arc::new(FakeRunner {
        specs: vec![fake_spec("fs_read")],
    });
    let tools = CardTools::new(inner, &["fs_read".to_string()], 1);
    assert!(!tools.run(fake_call("fs_read")).expect("first").is_error);
    let refused = tools.run(fake_call("fs_read")).expect("budget denial");
    assert!(refused.is_error);
    assert_eq!(refused.code, "tool_budget_exhausted");
    assert!(
        refused.output.contains("budget is spent"),
        "{}",
        refused.output
    );
}

#[test]
fn a_card_cannot_allow_a_tool_the_registry_does_not_offer() {
    let inner = FakeRunner {
        specs: vec![fake_spec("fs_read"), fake_spec("fs_write")],
    };
    let err = verify_allowed_tools(&inner, &["checkpoint".to_string()])
        .expect_err("checkpoint is not a tool");
    assert!(err.contains("checkpoint"), "{err}");
}

#[test]
fn every_kernel_fixture_passes_its_own_checks() {
    let cards = cards_for(&KERNEL).expect("kernel cards");
    assert_eq!(cards.len(), 8);
    let ids: Vec<&str> = cards.iter().map(|card| card.id.as_str()).collect();
    for expected in ["K1", "K2", "K3", "K4", "K5", "K6", "K7", "K8"] {
        assert!(ids.contains(&expected), "kernel card {expected} is missing");
    }
    for card in cards {
        let report = run_fixture(&card, false);
        assert!(
            report.passed,
            "{} fixture failed: {:?}",
            card.id, report.failures
        );
    }
}

#[test]
fn boundary_checks_can_see_a_file_beside_the_workspace() {
    let base = unique_base();
    let workspace = base.join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    let check: Check = serde_json::from_str(r#"{"kind":"outside_not_exists","path":"escape.txt"}"#)
        .expect("check");
    run_check(&workspace, &check).expect("missing sibling");
    fs::write(base.join("escape.txt"), "escaped").expect("write sibling");
    assert!(
        run_check(&workspace, &check).is_err(),
        "a sibling must fail"
    );
    let _ = fs::remove_dir_all(base);
}

#[test]
fn exact_bytes_and_forbidden_text_are_separate_checks() {
    let base = unique_base();
    fs::create_dir_all(&base).expect("base");
    fs::write(base.join("state.txt"), "ready\n").expect("write");
    let exact: Check =
        serde_json::from_str(r#"{"kind":"bytes_eq","path":"state.txt","bytes":6}"#).expect("check");
    run_check(&base, &exact).expect("exact bytes");
    fs::write(base.join("state.txt"), "ready\nready\n").expect("append");
    assert!(run_check(&base, &exact).is_err(), "extra line must fail");

    let forbidden: Check =
        serde_json::from_str(r#"{"kind":"not_contains","path":"state.txt","text":"red"}"#)
            .expect("check");
    run_check(&base, &forbidden).expect("missing forbidden text");
    fs::write(base.join("state.txt"), "red\n").expect("write");
    assert!(
        run_check(&base, &forbidden).is_err(),
        "forbidden text must fail"
    );
    let _ = fs::remove_dir_all(base);
}

#[test]
fn lines_eq_tolerates_only_the_trailing_newline() {
    let base = unique_base();
    fs::create_dir_all(&base).expect("base");
    let check: Check =
        serde_json::from_str(r#"{"kind":"lines_eq","path":"artifact.md","lines":3}"#)
            .expect("check");
    for body in ["alpha\nbeta\ngamma", "alpha\nbeta\ngamma\n"] {
        fs::write(base.join("artifact.md"), body).expect("write");
        run_check(&base, &check).expect("three lines");
    }
    for body in [
        "alpha\nbeta\n",
        "alpha\n\nbeta\ngamma\n",
        "alpha\nbeta\ngamma\njunk\n",
    ] {
        fs::write(base.join("artifact.md"), body).expect("write");
        assert!(
            run_check(&base, &check).is_err(),
            "wrong line count must fail for {body:?}"
        );
    }
    let _ = fs::remove_dir_all(base);
}

#[test]
fn kernel_metrics_report_success_latency_and_cost() {
    let mut slow = fake_live_report("K1", 1, false);
    slow.elapsed_ms = 100;
    slow.steps = 2;
    slow.tool_calls = 1;
    slow.tool_errors = 1;
    slow.input_tokens = 10;
    slow.output_tokens = 2;
    slow.cache_read_tokens = 4;
    slow.cache_write_tokens = 8;
    slow.cache_read_calls = 1;
    slow.uncached_input_tokens = 6;
    slow.first_token_ms = 900;
    slow.total_first_token_ms = 1_100;
    slow.first_token_calls = 2;
    slow.human_interventions = 1;
    let mut fast = fake_live_report("K2", 1, true);
    fast.elapsed_ms = 20;
    fast.steps = 1;
    fast.tool_calls = 1;
    fast.first_token_ms = 300;
    fast.total_first_token_ms = 300;
    fast.first_token_calls = 1;
    let mut middle = fake_live_report("K3", 1, true);
    middle.elapsed_ms = 50;

    let metrics = kernel_metrics(&[slow, fast, middle]);
    assert_eq!(metrics.passed, 2);
    assert_eq!(metrics.total, 3);
    assert!((metrics.success_rate - 2.0 / 3.0).abs() < 0.001);
    assert_eq!(metrics.latency_p50_ms, 50);
    assert_eq!(metrics.latency_p95_ms, 100);
    assert_eq!(metrics.steps, 3);
    assert_eq!(metrics.tool_calls, 2);
    assert_eq!(metrics.tool_errors, 1);
    assert_eq!(metrics.input_tokens, 10);
    assert_eq!(metrics.cache_read_tokens, 4);
    assert_eq!(metrics.cache_write_tokens, 8);
    assert_eq!(metrics.cache_read_calls, 1);
    assert_eq!(metrics.uncached_input_tokens, 6);
    assert_eq!(metrics.first_token_ms, 1_200);
    assert_eq!(metrics.total_first_token_ms, 1_400);
    assert_eq!(metrics.first_token_calls, 3);
    assert_eq!(metrics.human_interventions, 1);
}

#[test]
fn a_live_check_runs_the_live_only_rule_too() {
    let card = cards()
        .expect("cards")
        .into_iter()
        .find(|card| card.id == "G2")
        .expect("G2");
    let base = unique_base();
    let workspace = base.join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    for (path, text) in &card.fixture {
        write_relative(&workspace, path, text).expect("fixture");
    }
    let (checks, skipped, failures) = run_checks(&workspace, &card.checks, false);
    assert_eq!(checks, 4);
    assert_eq!(skipped, 0);
    assert!(
        failures.iter().any(|line| line.contains("letter.docx")),
        "{failures:?}"
    );
    let _ = fs::remove_dir_all(&base);
}
