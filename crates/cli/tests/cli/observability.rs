use super::*;

#[test]
fn memory_compact_previews_then_forgets_an_older_duplicate() {
    let dir = TempDir::new("memory-compact");
    let _home = AgentHome::set(&dir);
    let memory = dir.path.join("memory");
    fs::create_dir_all(&memory).expect("memory dir");
    let file = memory.join("memory.jsonl");
    fs::write(
        &file,
        concat!(
            r#"{"v":1,"seq":1,"id":"old","ts":1,"scope":"global","workspace":"","text":"报告固定四段"}"#,
            "\n",
            r#"{"v":1,"seq":2,"id":"new","ts":2,"scope":"global","workspace":"","text":"报告固定四段"}"#,
            "\n"
        ),
    )
    .expect("seed memory");
    let before = fs::read(&file).expect("before");

    let (code, stdout, stderr) = run_cli(&["memory", "compact", "--dry-run"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("would forget 1 of 2 (1 kept)"), "{stdout}");
    assert!(stdout.contains("dry run: no rows written"), "{stdout}");
    assert_eq!(fs::read(&file).expect("after dry run"), before);
    assert!(
        !dir.path.join("locks").exists(),
        "a dry run must not create the lock directory"
    );

    let (code, stdout, stderr) = run_cli(&["memory", "compact"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("forgot 1 of 2 (1 kept)"), "{stdout}");
    let rows = fs::read_to_string(&file).expect("after compact");
    assert_eq!(rows.lines().count(), 3, "{rows}");

    let (code, stdout, stderr) = run_cli(&["memory", "list"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("1 live memory"), "{stdout}");
    assert!(stdout.contains("#2 global"), "{stdout}");
}

#[test]
fn usage_is_byte_equal_to_the_frozen_contract() {
    assert_eq!(USAGE, EXPECTED_USAGE);
}

#[test]
fn ssh_usage_errors_precede_a_missing_model() {
    let dir = TempDir::new("ssh-flags-no-model");
    let _home = AgentHome::set(&dir);

    let (code, _stdout, stderr) = run_cli(&["chat", "--ssh", "deploy@host", "hi"]);
    assert_eq!(code, 2, "{stderr}");
    assert!(
        stderr.contains("--ssh and --ssh-workspace must be given together"),
        "{stderr}"
    );
}

#[test]
fn ssh_flags_that_cannot_be_honored_are_usage_errors() {
    let dir = TempDir::new("ssh-flags");
    let _home = AgentHome::set(&dir);
    dir.write("config.json", r#"{"model":"ssh-test"}"#);

    let (code, _stdout, stderr) = run_cli(&["chat", "--ssh", "deploy@host", "hi"]);
    assert_eq!(code, 2, "{stderr}");
    assert!(
        stderr.contains("--ssh and --ssh-workspace must be given together"),
        "{stderr}"
    );

    let (code, _stdout, stderr) = run_cli(&["chat", "--ssh-port", "2222", "hi"]);
    assert_eq!(code, 2, "{stderr}");
    assert!(stderr.contains("--ssh-port requires --ssh"), "{stderr}");

    let (code, _stdout, stderr) = run_cli(&["chat", "--ssh-port", "0", "hi"]);
    assert_eq!(code, 2, "{stderr}");
    assert!(stderr.contains("--ssh-port"), "{stderr}");

    let (code, _stdout, stderr) = run_cli(&[
        "chat",
        "--ssh",
        "deploy@host",
        "--ssh-workspace",
        "/srv/repo",
        "hi",
    ]);
    assert_eq!(code, 2, "{stderr}");
    assert!(stderr.contains("full-access"), "{stderr}");
}

#[test]
fn trace_reads_one_log_and_refuses_a_missing_one() {
    let dir = TempDir::new("trace");
    fs::create_dir_all(dir.path.join("sessions")).expect("sessions dir");
    let log = dir.path.join("sessions").join("s1.jsonl");
    fs::write(
        &log,
        [
            r#"{"v":1,"seq":1,"id":"e1","ts":1,"session":"s1","type":"session/start","payload":{"workspace":".","model":"m"}}"#,
            r#"{"v":1,"seq":2,"id":"e2","ts":2,"session":"s1","type":"tool/call","payload":{"callId":"c1","tool":"shell","args":{}}}"#,
            r#"{"v":1,"seq":3,"id":"e3","ts":3,"session":"s1","type":"tool/result","payload":{"callId":"c1","tool":"shell","ok":false,"code":"exit_1"}}"#,
        ]
        .join("\n")
            + "\n",
    )
    .expect("write log");

    let (code, stdout, stderr) = run_cli(&[
        "trace",
        "s1",
        "--json",
        "--data-dir",
        dir.path.to_str().expect("utf8 temp path"),
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("json report");
    assert_eq!(value["session"], "s1");
    assert_eq!(value["summary"]["toolCalls"], 1);
    assert_eq!(value["summary"]["toolErrors"], 1);
    assert_eq!(value["events"].as_array().expect("events").len(), 3);

    let (code, stdout, stderr) = run_cli(&[
        "trace",
        "nope",
        "--data-dir",
        dir.path.to_str().expect("utf8 temp path"),
    ]);
    assert_eq!(code, 1);
    assert!(stdout.is_empty());
    assert!(stderr.contains("no such session log"), "{stderr}");
}

#[test]
fn cost_aggregates_sessions_and_says_when_nothing_is_priced() {
    let dir = TempDir::new("cost");
    fs::create_dir_all(dir.path.join("sessions")).expect("sessions dir");
    for session in ["s1", "s2"] {
        let log = dir.path.join("sessions").join(format!("{session}.jsonl"));
        fs::write(
            &log,
            [
                format!(r#"{{"v":1,"seq":1,"id":"e1","ts":1000,"session":"{session}","turn":1,"type":"turn/start"}}"#),
                format!(r#"{{"v":1,"seq":2,"id":"e2","ts":1000,"session":"{session}","turn":1,"type":"request/header","payload":{{"model":"m1"}}}}"#),
                format!(r#"{{"v":1,"seq":3,"id":"e3","ts":1000,"session":"{session}","turn":1,"type":"request/context","payload":{{"provider":"p1"}}}}"#),
                format!(r#"{{"v":1,"seq":4,"id":"e4","ts":1000,"session":"{session}","turn":1,"type":"assistant/message","payload":{{"usage":{{"inputTokens":100,"outputTokens":50,"cacheReadTokens":10,"cacheWriteTokens":20,"uncachedInputTokens":90}}}}}}"#),
                format!(r#"{{"v":1,"seq":5,"id":"e5","ts":1000,"session":"{session}","turn":1,"type":"turn/end","payload":{{"reason":"completed"}}}}"#),
            ]
            .join("\n")
                + "\n",
        )
        .expect("write log");
    }

    let (code, stdout, stderr) = run_cli(&[
        "cost",
        "--json",
        "--data-dir",
        dir.path.to_str().expect("utf8 temp path"),
    ]);
    assert_eq!(code, 0, "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("json report");
    assert_eq!(value["sessionsRead"], 2);
    assert_eq!(value["totals"]["turns"], 2);
    assert_eq!(value["totals"]["inputTokens"], 200);
    assert_eq!(value["totals"]["outputTokens"], 100);
    assert_eq!(value["priced"], false);
    assert!(value["totals"].get("costUsd").is_none(), "{value}");

    let (code, stdout, stderr) = run_cli(&[
        "cost",
        "--group-by",
        "model",
        "--data-dir",
        dir.path.to_str().expect("utf8 temp path"),
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("m1"), "{stdout}");
    assert!(stdout.contains("no price configured"), "{stdout}");
}

#[test]
fn trace_counts_prefix_breaks_and_the_cache_hit_ratio() {
    let dir = TempDir::new("trace-prefix");
    fs::create_dir_all(dir.path.join("sessions")).expect("sessions dir");
    let log = dir.path.join("sessions").join("s2.jsonl");
    fs::write(
        &log,
        [
            r#"{"v":1,"seq":1,"id":"e1","ts":1,"session":"s2","type":"session/start","payload":{"workspace":".","model":"m"}}"#,
            r#"{"v":1,"seq":2,"id":"e2","ts":2,"session":"s2","turn":1,"step":1,"type":"request/context","payload":{"provider":"api.openai.com","model":"m","messages":1,"tools":2,"systemBytes":10,"systemFingerprint":"aaa"}}"#,
            r#"{"v":1,"seq":3,"id":"e3","ts":3,"session":"s2","turn":1,"step":1,"type":"llm/call","payload":{"model":"m","messages":2,"tools":["read","shell"]}}"#,
            r#"{"v":1,"seq":4,"id":"e4","ts":4,"session":"s2","turn":1,"step":1,"type":"assistant/message","payload":{"text":"hi","stopReason":"stop","usage":{"inputTokens":1000,"outputTokens":5,"cacheReadTokens":900,"uncachedInputTokens":100}}}"#,
            r#"{"v":1,"seq":5,"id":"e5","ts":5,"session":"s2","turn":1,"step":2,"type":"request/context","payload":{"provider":"api.openai.com","model":"m","messages":3,"tools":2,"systemBytes":10,"systemFingerprint":"aaa"}}"#,
            r#"{"v":1,"seq":6,"id":"e6","ts":6,"session":"s2","turn":1,"step":2,"type":"llm/call","payload":{"model":"m","messages":4,"tools":["read","shell"]}}"#,
            r#"{"v":1,"seq":7,"id":"e7","ts":7,"session":"s2","turn":1,"step":3,"type":"request/context","payload":{"provider":"api.openai.com","model":"m","messages":5,"tools":3,"systemBytes":10,"systemFingerprint":"aaa"}}"#,
            r#"{"v":1,"seq":8,"id":"e8","ts":8,"session":"s2","turn":1,"step":3,"type":"llm/call","payload":{"model":"m","messages":6,"tools":["read","shell","present"]}}"#,
            r#"{"v":1,"seq":9,"id":"e9","ts":9,"session":"s2","turn":1,"step":4,"type":"request/context","payload":{"provider":"api.openai.com","model":"m","messages":7,"tools":3,"systemBytes":10,"systemFingerprint":"aaa"}}"#,
            r#"{"v":1,"seq":10,"id":"e10","ts":10,"session":"s2","turn":1,"step":4,"type":"llm/call","payload":{"model":"m","messages":3,"tools":["read","shell","present"]}}"#,
        ]
        .join("\n")
            + "\n",
    )
    .expect("write log");
    let dir_arg = dir.path.to_str().expect("utf8 temp path");

    let (code, stdout, stderr) = run_cli(&["trace", "s2", "--summary", "--data-dir", dir_arg]);
    assert_eq!(code, 0, "{stderr}");
    assert!(
        stdout.contains(
            "cache policy automatic/shared (api.openai.com); history rewrite not allowed"
        ),
        "{stdout}"
    );
    assert!(
        stdout.contains(
            "prefix 1 breaks (first turn 1 step 3: tools +present)  compaction 1  requests 4"
        ),
        "{stdout}"
    );
    assert!(stdout.contains("hit=0.90"), "{stdout}");

    let (code, stdout, stderr) = run_cli(&["trace", "s2", "--json", "--data-dir", dir_arg]);
    assert_eq!(code, 0, "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("json report");
    assert_eq!(value["summary"]["provider"], "api.openai.com");
    let tokens = &value["summary"]["tokens"];
    assert_eq!(tokens["cacheRead"], 900);
    assert_eq!(tokens["uncachedInput"], 100);
    let hit = tokens["hit"].as_f64().expect("hit is a number");
    assert!((hit - 0.9).abs() < 1e-9, "hit {hit}");
    let prefix = &value["summary"]["prefix"];
    assert_eq!(prefix["requests"], 4);
    assert_eq!(prefix["breaks"], 1);
    assert_eq!(prefix["compaction"], 1);
    assert_eq!(prefix["first"]["reason"], "tools +present");
    assert_eq!(prefix["first"]["turn"], 1);
    assert_eq!(prefix["first"]["step"], 3);
}

#[test]
fn trace_says_unknown_instead_of_zero_when_nothing_was_measured() {
    let dir = TempDir::new("trace-unknown");
    fs::create_dir_all(dir.path.join("sessions")).expect("sessions dir");
    let log = dir.path.join("sessions").join("s3.jsonl");
    fs::write(
        &log,
        [
            r#"{"v":1,"seq":1,"id":"e1","ts":1,"session":"s3","type":"session/start","payload":{"workspace":".","model":"m"}}"#,
            r#"{"v":1,"seq":2,"id":"e2","ts":2,"session":"s3","turn":1,"step":1,"type":"request/context","payload":{"provider":"api.example.test","model":"m","messages":1,"tools":0,"systemBytes":10,"systemFingerprint":"aaa"}}"#,
            r#"{"v":1,"seq":3,"id":"e3","ts":3,"session":"s3","turn":1,"step":1,"type":"assistant/message","payload":{"text":"hi","stopReason":"stop","usage":{"inputTokens":10,"outputTokens":2}}}"#,
        ]
        .join("\n")
            + "\n",
    )
    .expect("write log");

    let (code, stdout, stderr) = run_cli(&[
        "trace",
        "s3",
        "--summary",
        "--data-dir",
        dir.path.to_str().expect("utf8 temp path"),
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("hit=unknown"), "{stdout}");
    assert!(
        stdout.contains(
            "cache policy unknown/unknown (api.example.test); history rewrite not allowed"
        ),
        "{stdout}"
    );
    assert!(
        stdout.contains("prefix unknown (no llm/call records; drift not measured)"),
        "{stdout}"
    );
}

#[test]
fn trace_sees_an_edited_tool_description_and_stays_silent_when_it_cannot() {
    let dir = TempDir::new("trace-tools-edited");
    fs::create_dir_all(dir.path.join("sessions")).expect("sessions dir");
    let log = dir.path.join("sessions").join("s4.jsonl");
    fs::write(
        &log,
        [
            r#"{"v":1,"seq":1,"id":"e1","ts":1,"session":"s4","type":"session/start","payload":{"workspace":".","model":"m"}}"#,
            r#"{"v":1,"seq":2,"id":"e2","ts":2,"session":"s4","turn":1,"step":1,"type":"request/context","payload":{"provider":"api.openai.com","model":"m","messages":1,"tools":1,"systemBytes":10,"systemFingerprint":"aaa","toolsFingerprint":"t1"}}"#,
            r#"{"v":1,"seq":3,"id":"e3","ts":3,"session":"s4","turn":1,"step":1,"type":"llm/call","payload":{"model":"m","messages":2,"tools":["read"]}}"#,
            r#"{"v":1,"seq":4,"id":"e4","ts":4,"session":"s4","turn":1,"step":2,"type":"request/context","payload":{"provider":"api.openai.com","model":"m","messages":3,"tools":1,"systemBytes":10,"systemFingerprint":"aaa","toolsFingerprint":"t1"}}"#,
            r#"{"v":1,"seq":5,"id":"e5","ts":5,"session":"s4","turn":1,"step":2,"type":"llm/call","payload":{"model":"m","messages":4,"tools":["read"]}}"#,
            r#"{"v":1,"seq":6,"id":"e6","ts":6,"session":"s4","turn":1,"step":3,"type":"request/context","payload":{"provider":"api.openai.com","model":"m","messages":5,"tools":1,"systemBytes":10,"systemFingerprint":"aaa","toolsFingerprint":"t2"}}"#,
            r#"{"v":1,"seq":7,"id":"e7","ts":7,"session":"s4","turn":1,"step":3,"type":"llm/call","payload":{"model":"m","messages":6,"tools":["read"]}}"#,
            // A log written before `toolsFingerprint` existed: absence is "not
            // recorded", never "unchanged", so this row must not add a break.
            r#"{"v":1,"seq":8,"id":"e8","ts":8,"session":"s4","turn":1,"step":4,"type":"request/context","payload":{"provider":"api.openai.com","model":"m","messages":7,"tools":1,"systemBytes":10,"systemFingerprint":"aaa"}}"#,
            r#"{"v":1,"seq":9,"id":"e9","ts":9,"session":"s4","turn":1,"step":4,"type":"llm/call","payload":{"model":"m","messages":8,"tools":["read"]}}"#,
        ]
        .join("\n")
            + "\n",
    )
    .expect("write log");

    let (code, stdout, stderr) = run_cli(&[
        "trace",
        "s4",
        "--json",
        "--data-dir",
        dir.path.to_str().expect("utf8 temp path"),
    ]);
    assert_eq!(code, 0, "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("json report");
    let prefix = &value["summary"]["prefix"];
    assert_eq!(prefix["requests"], 4);
    assert_eq!(prefix["breaks"], 1, "{stdout}");
    assert_eq!(prefix["first"]["reason"], "tools edited");
    assert_eq!(prefix["first"]["step"], 3);
}

#[test]
fn eval_json_runs_the_scripted_tasks_through_the_real_loop() {
    let (code, stdout, stderr) = run_cli(&["eval", "--json"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("json report");
    assert_eq!(value["passed"], 4);
    assert_eq!(value["total"], 4);
    let tasks = value["tasks"].as_array().expect("task reports");
    assert_eq!(tasks.len(), 4);
    assert_eq!(tasks[0]["task"], "read_one_file");
    assert_eq!(tasks[0]["toolCalls"], 1);
}

#[test]
fn eval_general_live_routes_to_the_live_runner() {
    let home = TempDir::new("general-live-home");
    home.write(
        "config.json",
        r#"{"model": "", "sandbox": "workspace-write", "dataDir": ""}"#,
    );
    let _home = AgentHome::set(&home);
    let (code, stdout, stderr) = run_cli(&["eval", "--general", "--live", "--task", "G1"]);
    assert_eq!(code, 2, "{stdout}\n{stderr}");
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains("no model configured"), "{stderr}");
    assert!(!stderr.contains("not implemented"), "{stderr}");

    let (code, stdout, stderr) = run_cli(&["eval", "--general", "--live", "--list"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("G1"), "{stdout}");
}

#[test]
fn eval_repeat_and_baseline_are_gated_on_general_live() {
    let (code, stdout, stderr) = run_cli(&["eval", "--repeat", "2"]);
    assert_eq!(code, 2, "{stdout}\n{stderr}");
    assert!(
        stderr.contains("--repeat requires --general or --kernel and --live"),
        "{stderr}"
    );

    let (code, stdout, stderr) = run_cli(&["eval", "--general", "--live", "--repeat", "0"]);
    assert_eq!(code, 2, "{stdout}\n{stderr}");
    assert!(
        stderr.contains("--repeat needs an integer from 1 to 10"),
        "{stderr}"
    );

    let (code, stdout, stderr) = run_cli(&["eval", "--baseline", "base.json"]);
    assert_eq!(code, 2, "{stdout}\n{stderr}");
    assert!(
        stderr.contains("--baseline requires --general or --kernel and --live"),
        "{stderr}"
    );

    let (code, stdout, stderr) = run_cli(&[
        "eval",
        "--general",
        "--live",
        "--list",
        "--baseline",
        "base.json",
    ]);
    assert_eq!(code, 2, "{stdout}\n{stderr}");
    assert!(
        stderr.contains("--baseline cannot be combined with --list"),
        "{stderr}"
    );

    let (code, stdout, stderr) = run_cli(&["eval", "--gate"]);
    assert_eq!(code, 2, "{stdout}\n{stderr}");
    assert!(
        stderr.contains("--gate requires --general or --kernel and --live"),
        "{stderr}"
    );

    let (code, stdout, stderr) = run_cli(&["eval", "--general", "--live", "--gate"]);
    assert_eq!(code, 2, "{stdout}\n{stderr}");
    assert!(
        stderr.contains("--gate requires --baseline <file>"),
        "{stderr}"
    );

    let missing = TempDir::new("eval-missing-baseline");
    let (code, stdout, stderr) = run_cli(&[
        "eval",
        "--general",
        "--live",
        "--gate",
        "--baseline",
        missing
            .path
            .join("missing.json")
            .to_str()
            .expect("utf8 path"),
    ]);
    assert_eq!(code, 2, "{stdout}\n{stderr}");
    assert!(stderr.contains("existing baseline"), "{stderr}");

    let (code, stdout, stderr) = run_cli(&["eval", "--general", "--history", "history"]);
    assert_eq!(code, 2, "{stdout}\n{stderr}");
    assert!(
        stderr.contains("--history requires --general or --kernel and --live"),
        "{stderr}"
    );

    let (code, stdout, stderr) = run_cli(&["eval", "--brief", "briefs"]);
    assert_eq!(code, 2, "{stdout}\n{stderr}");
    assert!(
        stderr.contains("--brief requires --general or --kernel and --live"),
        "{stderr}"
    );

    let (code, stdout, stderr) = run_cli(&["eval", "--general", "--brief", "briefs"]);
    assert_eq!(code, 2, "{stdout}\n{stderr}");
    assert!(
        stderr.contains("--brief requires --general or --kernel and --live"),
        "{stderr}"
    );

    let (code, stdout, stderr) = run_cli(&["eval", "--trend"]);
    assert_eq!(code, 2, "{stdout}\n{stderr}");
    assert!(
        stderr.contains("--trend requires --general or --kernel and --history"),
        "{stderr}"
    );
}

#[test]
fn eval_kernel_runs_offline_and_lists_cards() {
    let (code, stdout, stderr) = run_cli(&["eval", "--kernel", "--list"]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    assert!(stdout.contains("K1"), "{stdout}");
    assert!(stdout.contains("K8"), "{stdout}");

    let (code, stdout, stderr) = run_cli(&["eval", "--kernel", "--json"]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("json report");
    assert_eq!(value["mode"], "kernel-offline");
    assert_eq!(value["agentRan"], false);
    assert_eq!(value["total"], 8);
    assert_eq!(value["passed"], 8);
    assert_eq!(value["tasks"][0]["id"], "K1");

    let (code, stdout, stderr) = run_cli(&["eval", "--general", "--kernel"]);
    assert_eq!(code, 2, "{stdout}\n{stderr}");
    assert!(
        stderr.contains("--general and --kernel cannot be combined"),
        "{stderr}"
    );
}

#[test]
fn eval_trend_reads_an_empty_history_without_a_model() {
    let history = TempDir::new("eval-history");
    let (code, stdout, stderr) = run_cli(&[
        "eval",
        "--general",
        "--trend",
        "--history",
        history.path.to_str().expect("utf8 path"),
    ]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    assert!(stdout.contains("0 runs"), "{stdout}");
    assert!(!stderr.contains("no model configured"), "{stderr}");
}
