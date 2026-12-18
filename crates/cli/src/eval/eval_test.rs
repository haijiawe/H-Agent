use super::*;

fn run_cli(args: &[&str]) -> (i32, String, String) {
    let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let code = run(&args, &mut stdout, &mut stderr);
    (
        code,
        String::from_utf8(stdout).expect("stdout is UTF-8"),
        String::from_utf8(stderr).expect("stderr is UTF-8"),
    )
}

#[test]
fn help_prints_the_eval_usage() {
    let (code, stdout, stderr) = run_cli(&["--help"]);
    assert_eq!(code, 0);
    assert!(stderr.is_empty());
    assert!(stdout.starts_with("usage: h-agent eval [flags]\n"));
    assert!(stdout.contains("scripted provider"));
}

#[test]
fn list_names_every_task_without_running_one() {
    let (code, stdout, stderr) = run_cli(&["--list"]);
    assert_eq!(code, 0);
    assert!(stderr.is_empty(), "{stderr}");
    for name in [
        "read_one_file",
        "write_one_file",
        "tool_error_is_visible",
        "answer_without_tool",
    ] {
        assert!(stdout.contains(name), "missing {name}: {stdout}");
    }
    assert_eq!(stdout.lines().count(), 4);
}

#[test]
fn list_json_is_a_task_table() {
    let (code, stdout, stderr) = run_cli(&["--list", "--json"]);
    assert_eq!(code, 0);
    assert!(stderr.is_empty(), "{stderr}");
    let value: Value = serde_json::from_str(&stdout).expect("json");
    let tasks = value["tasks"].as_array().expect("tasks");
    assert_eq!(tasks.len(), 4);
    assert_eq!(tasks[0]["name"], "read_one_file");
    assert!(tasks[0]["description"]
        .as_str()
        .unwrap_or("")
        .contains("notes.txt"));
}

#[test]
fn unknown_task_is_a_usage_error_naming_the_known_tasks() {
    let (code, stdout, stderr) = run_cli(&["--task", "nope"]);
    assert_eq!(code, 2);
    assert!(stdout.is_empty());
    assert!(stderr.contains("unknown task"), "{stderr}");
    assert!(stderr.contains("read_one_file"), "{stderr}");
}

#[test]
fn list_and_task_cannot_be_combined() {
    let (code, _stdout, stderr) = run_cli(&["--list", "--task", "read_one_file"]);
    assert_eq!(code, 2);
    assert!(stderr.contains("--list and --task"), "{stderr}");
}

#[test]
fn one_task_goes_through_the_real_loop_and_reports_json() {
    let (code, stdout, stderr) = run_cli(&["--json", "--task", "read_one_file"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let value: Value = serde_json::from_str(&stdout).expect("json");
    assert_eq!(value["passed"], 1);
    assert_eq!(value["total"], 1);
    assert_eq!(value["correctness"]["passed"], 1);
    assert_eq!(value["latency"]["total"], 0);
    let tasks = value["tasks"].as_array().expect("tasks");
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0]["task"], "read_one_file");
    assert_eq!(tasks[0]["kind"], "correctness");
    assert_eq!(tasks[0]["passed"], true);
    assert_eq!(tasks[0]["steps"], 2);
    assert_eq!(tasks[0]["toolCalls"], 1);
    assert_eq!(tasks[0]["requests"], 2);
}

#[test]
fn all_scripted_tasks_pass() {
    let (code, stdout, stderr) = run_cli(&["--json"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let value: Value = serde_json::from_str(&stdout).expect("json");
    assert_eq!(value["passed"], 4);
    assert_eq!(value["total"], 4);
    assert_eq!(value["correctness"]["passed"], 4);
    assert_eq!(value["correctness"]["total"], 4);
    assert_eq!(value["latency"]["passed"], 0);
    assert_eq!(value["latency"]["total"], 0);
    assert_eq!(value["tasks"].as_array().expect("tasks").len(), 4);
}

#[test]
fn live_flags_require_live_and_live_list_names_real_tasks() {
    let (code, _stdout, stderr) = run_cli(&["--model", "x"]);
    assert_eq!(code, 2);
    assert!(stderr.contains("require --live"), "{stderr}");
    let (code, stdout, stderr) = run_cli(&["--list", "--live"]);
    assert_eq!(code, 0, "{stderr}");
    for name in [
        "read_file",
        "write_file",
        "answer",
        "tool_call",
        "tool_select_grep",
        "tool_error_recovery",
        "tool_search_discovery",
        "latency_probe",
    ] {
        assert!(stdout.contains(name), "missing {name}: {stdout}");
    }
}

#[test]
fn a_latency_probe_does_not_enter_the_correctness_denominator() {
    let tasks = all_live_tasks();
    let correctness = tasks
        .iter()
        .filter(|task| task.kind == LiveTaskKind::Correctness)
        .count();
    let latency = tasks
        .iter()
        .filter(|task| task.kind == LiveTaskKind::Latency)
        .count();
    assert_eq!(correctness, 7);
    assert_eq!(latency, 1);

    let default_tasks = live_tasks();
    assert!(default_tasks
        .iter()
        .all(|task| task.kind == LiveTaskKind::Correctness));
    let probe = tasks
        .iter()
        .find(|task| task.kind == LiveTaskKind::Latency)
        .expect("latency probe");
    assert_eq!(probe.name, "latency_probe");
    assert_eq!(probe.min_tool_calls, 1);
}

#[test]
fn live_tool_budget_rejects_a_refusal_or_a_flood() {
    let task = live_tasks()
        .into_iter()
        .find(|task| task.name == "tool_call")
        .expect("tool_call task");
    assert!(tool_usage_failures(&task, 1, 0).is_empty());
    assert!(tool_usage_failures(&task, 0, 0)
        .iter()
        .any(|failure| failure.contains("expected at least 1")));
    assert!(tool_usage_failures(&task, 3, 0)
        .iter()
        .any(|failure| failure.contains("expected at most 2")));
    assert!(tool_usage_failures(&task, 1, 1)
        .iter()
        .any(|failure| failure.contains("tool errors 1")));
}

#[test]
fn live_error_floor_makes_recovery_observable() {
    let task = live_tasks()
        .into_iter()
        .find(|task| task.name == "tool_error_recovery")
        .expect("recovery task");
    assert!(tool_usage_failures(&task, 3, 1).is_empty());
    assert!(tool_usage_failures(&task, 3, 0)
        .iter()
        .any(|failure| failure.contains("expected at least 1")));
    assert!(tool_usage_failures(&task, 3, 2)
        .iter()
        .any(|failure| failure.contains("expected at most 1")));
}

#[test]
fn a_task_filter_is_a_hard_tool_surface_cut() {
    let base = unique_base();
    let workspace = base.join("workspace");
    let data = base.join("data");
    fs::create_dir_all(&workspace).expect("workspace");
    fs::create_dir_all(&data).expect("data");
    let runner = ToolFactory::plain().build_filtered(
        &workspace,
        &data,
        Some(&["fs_read", "fs_write"]),
        None,
    );
    let names = runner
        .specs()
        .into_iter()
        .map(|spec| spec.name)
        .collect::<Vec<_>>();
    assert_eq!(names, vec!["fs_read", "fs_write"]);
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn searching_surface_keeps_only_the_core_then_tool_search() {
    let base = unique_base();
    let workspace = base.join("workspace");
    let data = base.join("data");
    fs::create_dir_all(&workspace).expect("workspace");
    fs::create_dir_all(&data).expect("data");
    let runner = ToolFactory::plain().build_filtered(
        &workspace,
        &data,
        Some(&["fs_read", "fs_write", "fs_grep", "environment"]),
        Some(&["fs_read", "environment"]),
    );
    let names = runner
        .specs()
        .into_iter()
        .map(|spec| spec.name)
        .collect::<Vec<_>>();
    assert!(names.contains(&"fs_read".to_string()), "{names:?}");
    assert!(names.contains(&"environment".to_string()), "{names:?}");
    assert!(names.contains(&"tool_search".to_string()), "{names:?}");
    assert!(!names.contains(&"fs_grep".to_string()), "{names:?}");
    assert!(!names.contains(&"fs_write".to_string()), "{names:?}");
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn a_report_names_the_tool_it_actually_ran() {
    let report = run_task(&tasks()[0], false);
    assert_eq!(report.tool_calls, 1);
    assert_eq!(report.tool_names, vec!["fs_read".to_string()]);
}

#[test]
fn a_wrong_expectation_turns_into_a_failed_report() {
    let mut task = tasks().into_iter().next().expect("a task");
    task.name = "failing_expectation";
    task.expected_tool_calls = 99;
    let report = run_task(&task, false);
    assert!(!report.passed);
    assert_eq!(report.tool_calls, 1);
    assert!(
        report
            .failures
            .iter()
            .any(|failure| failure.contains("tool calls 1, expected 99")),
        "{:?}",
        report.failures
    );
}

#[test]
fn gaia_flags_need_a_dataset_and_do_not_mix_with_named_tasks() {
    for args in [
        vec!["--gaia-level", "1"],
        vec!["--gaia-limit", "1"],
        vec!["--gaia", "rows.json", "--list"],
        vec!["--gaia", "rows.json", "--task", "answer"],
        vec!["--gaia", "rows.json", "--live-task", "answer"],
    ] {
        let (code, _stdout, stderr) = run_cli(&args);
        assert_eq!(code, 2, "{args:?}: {stderr}");
        assert!(stderr.contains("h-agent eval:"), "{args:?}: {stderr}");
    }
}

#[test]
fn gaia_loader_reads_the_array_the_hf_wrapper_and_jsonl() {
    let base = unique_base();
    fs::create_dir_all(&base).expect("temp dir");
    let path = base.join("rows.json");

    fs::write(
        &path,
        r#"[
            {"task_id":"a","Question":"one?","Level":1,"Final answer":"1"},
            {"task_id":"b","Question":"two?","Level":2,"Final answer":"2",
             "file_name":"two.txt","file_path":"2023/validation/two.txt"}
        ]"#,
    )
    .expect("write array");
    let rows = load_gaia_rows(&path).expect("array");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].level, "1");
    assert_eq!(rows[1].file_name.as_deref(), Some("two.txt"));

    fs::write(
        &path,
        r#"{"rows":[
            {"row":{"task_id":"c","Question":"three?","Level":"Level 3","Final answer":"3"}}
        ]}"#,
    )
    .expect("write wrapper");
    let rows = load_gaia_rows(&path).expect("wrapper");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].task_id, "c");
    assert_eq!(normalize_gaia_level(&rows[0].level).as_deref(), Some("3"));

    fs::write(
        &path,
        "{\"task_id\":\"d\",\"Question\":\"four?\",\"Level\":\"1\",\"Final answer\":\"4\"}\n\
         {\"task_id\":\"e\",\"Question\":\"five?\",\"Level\":\"1\",\"Final answer\":\"5\"}\n",
    )
    .expect("write jsonl");
    let rows = load_gaia_rows(&path).expect("jsonl");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1].task_id, "e");

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn gaia_scoring_is_case_punctuation_and_number_tolerant() {
    assert!(answer_matches(" Paris. ", "paris"));
    assert!(answer_matches("**42**", "42"));
    assert!(answer_matches("42.0", "42"));
    assert!(answer_matches("the answer is Paris", "Paris"));
    assert!(!answer_matches("41", "42"));
    assert!(!answer_matches("", "42"));
}

#[test]
fn gaia_infra_errors_do_not_look_like_answers() {
    assert!(is_infra_error(
        "llm openai: transport: 由于目标计算机积极拒绝，无法连接。 (os error 10061)"
    ));
    assert!(is_infra_error(
        "llm openai: stream_broken: io: bad chunk size"
    ));
    assert!(!is_infra_error("expected \"17\", got \"17000\""));
}

#[test]
fn gaia_selection_filters_level_then_limits() {
    let row = |task_id: &str, level: &str| GaiaRow {
        task_id: task_id.to_string(),
        question: "question?".to_string(),
        level: level.to_string(),
        final_answer: "answer".to_string(),
        file_name: None,
        file_path: None,
    };
    let rows = vec![row("a", "1"), row("b", "2"), row("c", "1.0"), row("d", "3")];
    let selected = select_gaia_rows(rows, Some("1"), Some(2)).expect("selected");
    assert_eq!(
        selected
            .iter()
            .map(|row| row.task_id.as_str())
            .collect::<Vec<_>>(),
        vec!["a", "c"]
    );
    assert!(select_gaia_rows(vec![row("only", "2")], Some("1"), None).is_err());
}

#[test]
fn a_gaia_task_runs_through_the_real_loop_and_scores() {
    let row = GaiaRow {
        task_id: "loop-1".to_string(),
        question: "What is 6 times 7?".to_string(),
        level: "1".to_string(),
        final_answer: "42".to_string(),
        file_name: None,
        file_path: None,
    };
    let provider = Arc::new(ScriptedProvider::new(vec![Step::Final {
        text: "42",
        usage: usage(9, 3),
    }]));
    let dataset = PathBuf::from("unused-rows.json");
    let report = run_gaia_task(
        &row,
        0,
        &dataset,
        "test-model",
        Arc::clone(&provider) as Arc<dyn Provider>,
        &ToolFactory::plain(),
        false,
    );
    assert!(report.correct, "{:?}", report.failures);
    assert_eq!(report.prediction, "42");
    assert_eq!(report.steps, 1);
    assert_eq!(report.requests, 1);
    let requests = provider.requests.lock().expect("requests");
    assert_eq!(requests.len(), 1);
    let text = requests[0]
        .messages
        .iter()
        .map(|message| message.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("What is 6 times 7?"), "{text}");
}

#[test]
fn the_eval_tool_factory_exposes_final_answer() {
    let tools = ToolFactory::plain().build(Path::new("."), Path::new("."));
    assert!(
        tools.specs().iter().any(|spec| spec.name == "final_answer"),
        "eval needs the machine-readable answer tool"
    );
}

#[test]
fn a_gaia_task_copies_an_attachment_and_gives_the_agent_its_path() {
    let base = unique_base();
    fs::create_dir_all(&base).expect("temp dir");
    let dataset = base.join("rows.json");
    fs::write(&dataset, "[]").expect("dataset placeholder");
    fs::write(base.join("notes.txt"), "h\n").expect("attachment");
    let row = GaiaRow {
        task_id: "attachment-1".to_string(),
        question: "Read the attached file and answer with its word.".to_string(),
        level: "1".to_string(),
        final_answer: "h".to_string(),
        file_name: Some("notes.txt".to_string()),
        file_path: None,
    };
    let provider = Arc::new(ScriptedProvider::new(vec![Step::Final {
        text: "h",
        usage: usage(9, 3),
    }]));
    let report = run_gaia_task(
        &row,
        0,
        &dataset,
        "test-model",
        Arc::clone(&provider) as Arc<dyn Provider>,
        &ToolFactory::plain(),
        false,
    );
    assert!(report.correct, "{:?}", report.failures);
    let requests = provider.requests.lock().expect("requests");
    let text = requests[0]
        .messages
        .iter()
        .map(|message| message.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("The attached file is located at:"), "{text}");
    assert!(text.contains("notes.txt"), "{text}");
    let _ = fs::remove_dir_all(&base);
}
