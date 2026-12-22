use super::*;

#[test]
fn subagent_list_reads_catalog_rows_from_a_session_log() {
    let dir = TempDir::new("subagent-list");
    let sessions = dir.path.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    let log = sessions.join("s1.jsonl");
    let lines = [
        r#"{"v":1,"seq":1,"id":"e1","ts":1700000000000,"session":"s1","type":"session/start","payload":{"workspace":".","model":"m","startedBy":"cli"}}"#,
        r#"{"v":1,"seq":2,"id":"e2","ts":1700000000001,"session":"s1","type":"subagent/catalog","payload":{"version":3,"childId":"child-1","mode":"one-shot","name":"agent-1"}}"#,
    ];
    std::fs::write(&log, lines.join("\n") + "\n").unwrap();

    let (code, stdout, stderr) = run_cli(&[
        "subagent",
        "list",
        "--session",
        "s1",
        "--data-dir",
        dir.path.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "stderr: {stderr}");
    assert!(stdout.contains("agent-1"), "{stdout}");
    assert!(stdout.contains("child-1"), "{stdout}");
}

#[test]
fn subagent_list_of_a_missing_session_is_a_failure_not_an_empty_table() {
    let dir = TempDir::new("subagent-missing");
    let (code, stdout, stderr) = run_cli(&[
        "subagent",
        "list",
        "--session",
        "nope",
        "--data-dir",
        dir.path.to_str().unwrap(),
    ]);
    assert_eq!(code, 1);
    assert!(stdout.is_empty(), "no table on failure: {stdout}");
    assert!(stderr.contains("no such session log"), "{stderr}");
}
/// A transient trim and a refused one are different facts, and each gets its own
/// line; a session that never trimmed gets neither.
#[test]
fn trace_reports_the_request_trim_and_the_refused_one() {
    let dir = TempDir::new("trace-prune");
    fs::create_dir_all(dir.path.join("sessions")).expect("sessions dir");
    let log = dir.path.join("sessions").join("s3.jsonl");
    fs::write(
        &log,
        [
            r#"{"v":1,"seq":1,"id":"e1","ts":1,"session":"s3","type":"session/start","payload":{"workspace":".","model":"m"}}"#,
            r#"{"v":1,"seq":2,"id":"e2","ts":2,"session":"s3","turn":1,"step":1,"type":"request/context","payload":{"provider":"api.openai.com","model":"m","messages":4,"tools":2,"systemBytes":10,"systemFingerprint":"aaa","pruned":2,"prunedBytes":340}}"#,
            r#"{"v":1,"seq":3,"id":"e3","ts":3,"session":"s3","turn":1,"step":2,"type":"request/context","payload":{"provider":"api.openai.com","model":"m","messages":5,"tools":2,"systemBytes":10,"systemFingerprint":"aaa","pruneBlocked":true}}"#,
        ]
        .join("\n")
            + "\n",
    )
    .expect("write log");
    let dir_arg = dir.path.to_str().expect("utf8 temp path");

    let (code, stdout, stderr) = run_cli(&["trace", "s3", "--summary", "--data-dir", dir_arg]);
    assert_eq!(code, 0, "{stderr}");
    assert!(
        stdout.contains("prune 1 requests trimmed 2 results -340 bytes"),
        "{stdout}"
    );
    assert!(
        stdout.contains("prune blocked on 1 requests (policy forbids history rewrite)"),
        "{stdout}"
    );

    let (code, stdout, stderr) = run_cli(&["trace", "s3", "--json", "--data-dir", dir_arg]);
    assert_eq!(code, 0, "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("json report");
    let prune = &value["summary"]["prune"];
    assert_eq!(prune["requests"], 1);
    assert_eq!(prune["results"], 2);
    assert_eq!(prune["bytesSaved"], 340);
    assert_eq!(prune["blockedRequests"], 1);
}
#[test]
fn cache_probe_refuses_to_spend_tokens_without_yes() {
    // More than argument validation: it loads config through `H_AGENT_HOME`, so
    // hold the env lock instead of observing another test's fixture home.
    let dir = TempDir::new("cache-probe");
    let _home = AgentHome::set(&dir);
    let (code, stdout, stderr) = run_cli(&["cache", "probe", "--model", "probe-model"]);
    assert_eq!(code, 2, "{stderr}");
    assert!(stdout.contains("would probe probe-model"), "{stdout}");
    assert!(stdout.contains("this spends tokens"), "{stdout}");
}

#[test]
fn cache_probe_rejects_a_window_that_does_not_increase() {
    let (code, _stdout, stderr) = run_cli(&["cache", "probe", "--model", "m", "--wait", "30m,25m"]);
    assert_eq!(code, 2, "{stderr}");
    assert!(stderr.contains("must increase"), "{stderr}");
}

#[test]
fn a_second_chat_turn_reports_its_provider_cache_hits_in_the_trace() {
    let dir = TempDir::new("chat-cache");
    let fake = FakeLlm::start();
    let home = dir.path.to_str().expect("utf8 temp path").to_string();
    let _env = EnvVars::set(&[
        ("H_AGENT_HOME", Some(home.as_str())),
        ("H_AGENT_BASE_URL", Some(fake.base_url())),
        ("H_AGENT_API_KEY", Some("test-key")),
    ]);
    // This test counts the agent's requests and cache fields; the post-turn
    // memory extractor is a second provider call and is exercised separately.
    dir.write("config.json", r#"{"memory":{"autoExtract":false}}"#);

    let (code, _, stderr) = run_cli(&["chat", "--model", "fake", "--session", "c1", "hello"]);
    assert_eq!(code, 0, "first turn: {stderr}");
    let (code, _, stderr) = run_cli(&["chat", "--model", "fake", "--resume", "c1", "again"]);
    assert_eq!(code, 0, "second turn: {stderr}");
    assert_eq!(fake.count(), 2, "one provider request per turn");

    let (code, stdout, stderr) = run_cli(&["trace", "c1", "--data-dir", home.as_str()]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("cacheRead=90"), "{stdout}");
    assert!(stdout.contains("uncachedInput=110"), "{stdout}");
    assert!(stdout.contains("hit=0.45"), "{stdout}");
    assert!(stdout.contains("prefix 0 breaks"), "{stdout}");
    assert!(
        stdout.contains(&format!(
            "cache policy unknown/unknown ({}); history rewrite not allowed",
            fake.host()
        )),
        "{stdout}"
    );
}

#[test]
fn retry_last_opens_a_new_attempt_instead_of_rewriting_the_error_turn() {
    let dir = TempDir::new("chat-retry-last");
    let fake = FakeLlm::start();
    let home = dir.path.to_str().expect("utf8 temp path").to_string();
    let _env = EnvVars::set(&[
        ("H_AGENT_HOME", Some(home.as_str())),
        ("H_AGENT_BASE_URL", Some(fake.base_url())),
        ("H_AGENT_API_KEY", Some("test-key")),
    ]);
    // The retry itself is one provider call; memory extraction is tested on its
    // own and would otherwise make the count two.
    dir.write("config.json", r#"{"memory":{"autoExtract":false}}"#);
    let sessions = dir.path.join("sessions");
    fs::create_dir_all(&sessions).expect("sessions");
    let path = sessions.join("r1.jsonl");
    let store = SessionStore::open(&path, StoreOptions::default()).expect("store");
    let workspace = std::env::current_dir()
        .expect("cwd")
        .to_string_lossy()
        .to_string();
    store
        .append(&Event::new(
            "r1",
            EventType::SESSION_START,
            Some(serde_json::json!({"workspace": workspace, "model": "fake"})),
        ))
        .expect("session/start");
    let mut start = Event::new(
        "r1",
        EventType::TURN_START,
        Some(serde_json::json!({"number": 1})),
    );
    start.turn = 1;
    store.append(&start).expect("turn/start");
    let mut user = Event::new(
        "r1",
        EventType::USER_MESSAGE,
        Some(serde_json::json!({"text": "retry me"})),
    );
    user.turn = 1;
    store.append(&user).expect("user/message");
    let mut end = Event::new(
        "r1",
        EventType::TURN_END,
        Some(serde_json::json!({"reason": "error", "steps": 1})),
    );
    end.turn = 1;
    store.append(&end).expect("turn/end");

    let (code, _stdout, stderr) =
        run_cli(&["chat", "--model", "fake", "--resume", "r1", "--retry-last"]);
    assert_eq!(code, 0, "retry turn: {stderr}");
    assert_eq!(fake.count(), 1, "one provider request for the retry");

    let log = fs::read_to_string(&path).expect("read log");
    let events: Vec<serde_json::Value> = log
        .lines()
        .map(|line| serde_json::from_str(line).expect("event json"))
        .collect();
    let retry = events
        .iter()
        .find(|event| {
            event["type"] == "turn/start" && event["payload"]["number"].as_u64() == Some(2)
        })
        .expect("second turn/start");
    assert_eq!(retry["payload"]["attempt"], serde_json::json!(2));
    assert_eq!(retry["payload"]["retryOf"], serde_json::json!(1));
    let user_text = events
        .iter()
        .filter(|event| event["type"] == "user/message")
        .filter_map(|event| event["payload"]["text"].as_str())
        .next_back()
        .expect("user message");
    assert_eq!(user_text, "retry me");
}

#[test]
fn no_tools_reports_zero_tools_and_an_empty_json_list() {
    let dir = TempDir::new("chat-no-tools");
    let fake = FakeLlm::start();
    let home = dir.path.to_str().expect("utf8 temp path").to_string();
    let _env = EnvVars::set(&[
        ("H_AGENT_HOME", Some(home.as_str())),
        ("H_AGENT_BASE_URL", Some(fake.base_url())),
        ("H_AGENT_API_KEY", Some("test-key")),
    ]);
    // "No tools" is about the agent request; the extractor is a separate,
    // tool-free call with its own test.
    dir.write("config.json", r#"{"memory":{"autoExtract":false}}"#);

    let (code, stdout, stderr) = run_cli(&[
        "chat",
        "--model",
        "fake",
        "--session",
        "nt",
        "--no-tools",
        "--json",
        "hello",
    ]);
    assert_eq!(code, 0, "no-tools turn: {stderr}");
    assert!(
        stderr.contains("tools=0"),
        "diagnostic must not count wiring: {stderr}"
    );
    let report: serde_json::Value =
        serde_json::from_str(stdout.trim()).expect("one JSON report on stdout");
    assert_eq!(report["tools"], serde_json::json!([]));
    // The JSON report is what the CLI printed; this row is what the provider
    // actually received. Before the host fix, `tools=0` in the report coexisted
    // with 31 tool schemas on the wire because `Host::from_runtime` refilled
    // the empty runner.
    let log = dir.path.join("sessions").join("nt.jsonl");
    let text = fs::read_to_string(&log).expect("read no-tools session log");
    let context: Vec<serde_json::Value> = text
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|event| event["type"] == "request/context")
        .collect();
    assert_eq!(context.len(), 1, "one request row: {text}");
    assert_eq!(context[0]["payload"]["tools"], serde_json::json!(0));
    assert!(
        context[0]["payload"]["systemBytes"]
            .as_u64()
            .unwrap_or(u64::MAX)
            < 10_000,
        "tool-less prompt should not carry the repository rules: {text}"
    );
    assert_eq!(fake.count(), 1);
}

#[test]
fn a_trim_on_a_line_that_allows_it_reaches_the_wire_and_the_trace() {
    let dir = TempDir::new("chat-prune");
    let fake = FakeLlm::start();
    fake.script_tool_call("fs_read", r#"{"path":"tests/cli/main.rs"}"#);
    let host = fake.host().to_string();
    dir.write(
        "config.json",
        &format!(
            "{{\"model\":\"fake\",\"cache\":{{\"providers\":[{{\"host\":\"{host}\",\"mode\":\"automatic\",\"scope\":\"shared\",\"allowsHistoryRewrite\":true}}],\"prune\":{{\"enabled\":true,\"keepRecent\":0,\"maxOutputBytes\":128}}}}}}"
        ),
    );
    let home = dir.path.to_str().expect("utf8 temp path").to_string();
    let _env = EnvVars::set(&[
        ("H_AGENT_HOME", Some(home.as_str())),
        ("H_AGENT_BASE_URL", Some(fake.base_url())),
        ("H_AGENT_API_KEY", Some("test-key")),
    ]);

    let (code, _, stderr) = run_cli(&["chat", "--model", "fake", "--session", "p1", "read it"]);
    assert_eq!(code, 0, "first turn: {stderr}");
    let (code, _, stderr) = run_cli(&["chat", "--model", "fake", "--resume", "p1", "thanks"]);
    assert_eq!(code, 0, "second turn: {stderr}");

    let (code, stdout, stderr) = run_cli(&["trace", "p1", "--data-dir", home.as_str()]);
    assert_eq!(code, 0, "{stderr}");
    assert!(
        stdout.contains(&format!(
            "cache policy automatic/shared ({host}); history rewrite allowed"
        )),
        "{stdout}"
    );
    assert!(
        stdout.contains("prune 1 requests trimmed 1 results"),
        "{stdout}"
    );
    assert!(!stdout.contains("prune blocked"), "{stdout}");
}

#[test]
fn a_declared_cache_policy_reaches_the_trace() {
    let dir = TempDir::new("chat-cache-declared");
    let fake = FakeLlm::start();
    let host = fake.host().to_string();
    dir.write(
        "config.json",
        &format!(
            "{{\"model\":\"fake\",\"cache\":{{\"providers\":[{{\"host\":\"{host}\",\"mode\":\"automatic\",\"scope\":\"shared\"}}]}}}}"
        ),
    );
    let home = dir.path.to_str().expect("utf8 temp path").to_string();
    let _env = EnvVars::set(&[
        ("H_AGENT_HOME", Some(home.as_str())),
        ("H_AGENT_BASE_URL", Some(fake.base_url())),
        ("H_AGENT_API_KEY", Some("test-key")),
    ]);

    let (code, _, stderr) = run_cli(&["chat", "--model", "fake", "--session", "c2", "hello"]);
    assert_eq!(code, 0, "{stderr}");

    let (code, stdout, stderr) = run_cli(&["trace", "c2", "--data-dir", home.as_str()]);
    assert_eq!(code, 0, "{stderr}");
    assert!(
        stdout.contains(&format!(
            "cache policy automatic/shared ({host}); history rewrite not allowed"
        )),
        "{stdout}"
    );
}

#[test]
fn web_turns_apply_the_declared_cache_policy() {
    let _web = web_lock().lock().unwrap_or_else(|p| p.into_inner());
    let home = TempDir::new("web-cache-home");
    let ws = TempDir::new("web-cache-ws");
    let fake = FakeLlm::start();
    let host = fake.host().to_string();
    home.write(
        "config.json",
        &format!(
            "{{\"model\":\"fake\",\"cache\":{{\"providers\":[{{\"host\":\"{host}\",\"mode\":\"automatic\",\"scope\":\"shared\"}}]}}}}"
        ),
    );

    let workspace = ws.path.to_str().expect("utf8 workspace").to_string();
    let stderr_path = home.path.join("web-stderr.log");
    let child = spawn_web(&home.path, &workspace, fake.base_url(), &stderr_path, &[]);
    let port = wait_for_web_port(&stderr_path);
    let _child = WebChild(child);

    // Ready once the token file exists and a request is answered.
    let token_path = home.path.join("token");
    let mut token = String::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        if token.is_empty() {
            token = fs::read_to_string(&token_path)
                .unwrap_or_default()
                .trim()
                .to_string();
        }
        if !token.is_empty() {
            let (status, _) = web_request(port, "GET", "/api/capabilities", &token, "", "");
            if status == 200 {
                break;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "h-agent web did not become ready on 127.0.0.1:{port}"
        );
        thread::sleep(Duration::from_millis(50));
    }

    let (status, body) = web_request(
        port,
        "POST",
        "/api/sessions",
        &token,
        "",
        &format!("{{\"workspace\":{workspace:?},\"model\":\"fake\"}}"),
    );
    assert_eq!(status, 201, "{body}");
    let created: serde_json::Value = serde_json::from_str(&body).expect("create-session json");
    let session = created["session"]["id"]
        .as_str()
        .expect("session id")
        .to_string();

    let (status, body) = web_request(
        port,
        "POST",
        &format!("/api/sessions/{session}/messages"),
        &token,
        "Idempotency-Key: web-cache-1\r\n",
        "{\"text\":\"hello\"}",
    );
    assert_eq!(status, 202, "{body}");

    let log = home.path.join("sessions").join(format!("{session}.jsonl"));
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let text = fs::read_to_string(&log).unwrap_or_default();
        if text.contains("\"type\":\"assistant/message\"") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no assistant message in {log:?}"
        );
        thread::sleep(Duration::from_millis(50));
    }
    let text = fs::read_to_string(&log).expect("read session log");
    // The config declared this host; the row the web turn wrote must say so.
    // A surface that forgot to resolve `[cache]` would write `unknown` here.
    assert!(
        text.contains("\"cacheMode\":\"automatic\"") && text.contains("\"cacheScope\":\"shared\""),
        "{text}"
    );
}

#[test]
fn web_crash_mid_tool_closes_the_turn_and_tells_the_next_model_it_was_interrupted() {
    let _web = web_lock().lock().unwrap_or_else(|p| p.into_inner());
    let home = TempDir::new("web-crash-home");
    let ws = TempDir::new("web-crash-ws");
    home.write(
        "config.json",
        "{\"model\":\"fake\",\"memory\":{\"autoExtract\":false}}",
    );
    let fake = FakeLlm::start();
    let hold = if cfg!(windows) {
        "ping -n 10 127.0.0.1 > NUL"
    } else {
        "sleep 10"
    };
    fake.script_tool_call(
        "shell",
        &serde_json::json!({"command": hold, "description": "recovery hold"}).to_string(),
    );

    let workspace = ws.path.to_str().expect("utf8 workspace").to_string();
    let stderr1 = home.path.join("web-crash-1.log");
    let stderr2 = home.path.join("web-crash-2.log");
    let child = spawn_web_with_args(
        &home.path,
        &workspace,
        fake.base_url(),
        &stderr1,
        &[],
        &["--sandbox", "full-access", "--approve", "always"],
    );
    let port = wait_for_web_port(&stderr1);
    let mut first = WebChild(child);

    let token_path = home.path.join("token");
    let mut token = String::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        if token.is_empty() {
            token = fs::read_to_string(&token_path)
                .unwrap_or_default()
                .trim()
                .to_string();
        }
        if !token.is_empty() {
            let (status, _) = web_request(port, "GET", "/api/capabilities", &token, "", "");
            if status == 200 {
                break;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "web did not become ready; stderr: {}",
            fs::read_to_string(&stderr1).unwrap_or_default()
        );
        thread::sleep(Duration::from_millis(50));
    }

    let (status, body) = web_request(
        port,
        "POST",
        "/api/sessions",
        &token,
        "",
        &format!("{{\"workspace\":{workspace:?},\"model\":\"fake\"}}"),
    );
    assert_eq!(status, 201, "{body}");
    let created: serde_json::Value = serde_json::from_str(&body).expect("create-session json");
    let session = created["session"]["id"]
        .as_str()
        .expect("session id")
        .to_string();
    let log = home.path.join("sessions").join(format!("{session}.jsonl"));

    let (status, body) = web_request(
        port,
        "POST",
        &format!("/api/sessions/{session}/messages"),
        &token,
        "Idempotency-Key: crash-before-tool\r\n",
        "{\"text\":\"hold the shell open\"}",
    );
    assert_eq!(status, 202, "{body}");

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let text = fs::read_to_string(&log).unwrap_or_default();
        if text.contains("\"type\":\"tool/call\"") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "tool call never landed in {log:?}: {text}"
        );
        thread::sleep(Duration::from_millis(50));
    }

    let _ = first.0.kill();
    let _ = first.0.wait();
    drop(first);
    thread::sleep(Duration::from_millis(300));

    let child = spawn_web_with_args(
        &home.path,
        &workspace,
        fake.base_url(),
        &stderr2,
        &[],
        &["--sandbox", "full-access", "--approve", "always"],
    );
    let port = wait_for_web_port(&stderr2);
    let _second = WebChild(child);

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let text = fs::read_to_string(&log).unwrap_or_default();
        let closed = text.lines().any(|line| {
            line.contains("\"type\":\"turn/end\"")
                && line.contains("\"turn\":1")
                && line.contains("\"reason\":\"interrupted\"")
        });
        if closed {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "recovery did not close the crashed turn; stderr: {}",
            fs::read_to_string(&stderr2).unwrap_or_default()
        );
        thread::sleep(Duration::from_millis(50));
    }

    let (status, body) = web_request(
        port,
        "POST",
        &format!("/api/sessions/{session}/messages"),
        &token,
        "Idempotency-Key: crash-after-tool\r\n",
        "{\"text\":\"tell me what happened\"}",
    );
    assert_eq!(status, 202, "{body}");

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let text = fs::read_to_string(&log).unwrap_or_default();
        if text.lines().any(|line| {
            line.contains("\"type\":\"assistant/message\"")
                && line.contains("\"turn\":2")
                && line.contains("\"text\":")
        }) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the second turn never finished: {text}"
        );
        thread::sleep(Duration::from_millis(50));
    }

    let text = fs::read_to_string(&log).expect("read crashed session log");
    assert_eq!(
        text.matches("\"type\":\"tool/call\"").count(),
        1,
        "the killed call must not be replayed: {text}"
    );
    let ends: Vec<serde_json::Value> = text
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|event| event["type"] == "turn/end" && event["turn"] == 1)
        .collect();
    assert_eq!(ends.len(), 1, "one interrupted turn/end: {text}");
    assert_eq!(ends[0]["payload"]["reason"], "interrupted", "{text}");
    assert_eq!(
        ends[0]["payload"]["synthetic"],
        serde_json::json!(true),
        "a crash repair must be marked synthetic: {text}"
    );
    let repairs: Vec<String> = text
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|event| {
            event["turn"] == 1 && event["payload"]["synthetic"] == serde_json::json!(true)
        })
        .filter_map(|event| event["type"].as_str().map(str::to_string))
        .collect();
    assert_eq!(
        repairs.first().map(String::as_str),
        Some("tool/result"),
        "the abandoned call is answered first: {text}"
    );
    assert_eq!(
        repairs.last().map(String::as_str),
        Some("turn/end"),
        "the turn is ended last: {text}"
    );
    let abandoned = text
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|event| {
            event["type"] == "tool/result"
                && event["payload"]["code"] == "abandoned"
                && event["turn"] == 1
        })
        .expect("an abandoned result");
    assert_eq!(abandoned["payload"]["ok"], serde_json::json!(false));
    // The next request has to say the outcome is unknown, not "it failed": a
    // model told only that the call broke will re-run a write to "finish" it.
    let request = fake.last_request();
    assert!(
        request.contains("outcome is unknown"),
        "the next model request must carry the synthetic interrupted result: {request}"
    );
    assert!(
        request.contains("Do not retry blindly"),
        "the repair must tell the model how to decide about a retry: {request}"
    );
}

#[test]
fn web_memory_writes_after_turn_do_not_rewrite_the_next_turn_prefix() {
    let _web = web_lock().lock().unwrap_or_else(|p| p.into_inner());
    let home = TempDir::new("web-memory-prefix-home");
    let ws = TempDir::new("web-memory-prefix-ws");
    let fake = FakeLlm::start();
    home.write(
        "config.json",
        &format!(
            "{{\"model\":\"fake\",\"memory\":{{\"autoExtract\":false}},\"baseUrl\":{:?},\"apiKey\":\"test-key\"}}",
            fake.base_url()
        ),
    );

    let workspace = ws.path.to_str().expect("utf8 workspace").to_string();
    let stderr_path = home.path.join("web-stderr.log");
    let child = spawn_web(&home.path, &workspace, fake.base_url(), &stderr_path, &[]);
    let port = wait_for_web_port(&stderr_path);
    let _child = WebChild(child);

    let token_path = home.path.join("token");
    let mut token = String::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        if token.is_empty() {
            token = fs::read_to_string(&token_path)
                .unwrap_or_default()
                .trim()
                .to_string();
        }
        if !token.is_empty() {
            let (status, _) = web_request(port, "GET", "/api/capabilities", &token, "", "");
            if status == 200 {
                break;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "h-agent web did not become ready on 127.0.0.1:{port}"
        );
        thread::sleep(Duration::from_millis(50));
    }

    let (status, body) = web_request(
        port,
        "POST",
        "/api/sessions",
        &token,
        "",
        &format!("{{\"workspace\":{workspace:?},\"model\":\"fake\"}}"),
    );
    assert_eq!(status, 201, "{body}");
    let created: serde_json::Value = serde_json::from_str(&body).expect("create-session json");
    let session = created["session"]["id"]
        .as_str()
        .expect("session id")
        .to_string();
    let log = home.path.join("sessions").join(format!("{session}.jsonl"));

    let send_turn = |key: &str, text: &str| {
        let (status, body) = web_request(
            port,
            "POST",
            &format!("/api/sessions/{session}/messages"),
            &token,
            &format!("Idempotency-Key: {key}\r\n"),
            &format!("{{\"text\":{text:?}}}"),
        );
        assert_eq!(status, 202, "{body}");
    };
    send_turn("web-prefix-1", "hello");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let text = fs::read_to_string(&log).unwrap_or_default();
        if text.matches("\"type\":\"assistant/message\"").count() >= 1 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "first turn did not settle"
        );
        thread::sleep(Duration::from_millis(50));
    }

    // This is the same write the post-turn extractor makes. It must not touch
    // the prompt of the still-resident host.
    h_agent_server::memory_route::remember(
        &home.path,
        "global",
        "",
        "web prefix freeze regression fact",
        1,
    )
    .expect("write memory");

    send_turn("web-prefix-2", "again");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let text = fs::read_to_string(&log).unwrap_or_default();
        if text.matches("\"type\":\"assistant/message\"").count() >= 2 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "second turn did not settle"
        );
        thread::sleep(Duration::from_millis(50));
    }

    let text = fs::read_to_string(&log).expect("read session log");
    let fingerprints: Vec<String> = text
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|event| event["type"] == "request/context")
        .filter_map(|event| {
            event["payload"]["systemFingerprint"]
                .as_str()
                .map(str::to_string)
        })
        .collect();
    assert_eq!(fingerprints.len(), 2, "one context row per turn: {text}");
    assert_eq!(
        fingerprints[0], fingerprints[1],
        "a memory write must not rewrite the resident host's cached prefix"
    );
}

#[test]
fn web_subagent_prompt_starts_a_real_child_turn() {
    let _web = web_lock().lock().unwrap_or_else(|p| p.into_inner());
    let home = TempDir::new("prompt-e2e-home");
    let ws = TempDir::new("prompt-e2e-ws");
    let fake = FakeLlm::start();
    home.write(
        "config.json",
        &format!(
            "{{\"model\":\"fake\",\"sandbox\":\"full-access\",\"baseUrl\":{:?},\"apiKey\":\"test-key\"}}",
            fake.base_url()
        ),
    );

    let parent = "parent-20261203";
    let child = "20261203-abc123";
    let parent_log = write_session(&home, parent, &ws.path);
    let mut parent_text = fs::read_to_string(&parent_log).expect("parent log");
    parent_text.push_str(
        &serde_json::json!({
            "v": 1,
            "seq": 8,
            "id": "e8",
            "ts": 8,
            "session": parent,
            "type": "subagent/catalog",
            "payload": {
                "version": 3,
                "childId": child,
                "mode": "continuable",
                "name": "kid"
            }
        })
        .to_string(),
    );
    parent_text.push('\n');
    fs::write(&parent_log, parent_text).expect("parent catalog");
    let child_log = write_child_session(&home, child, &ws.path);

    let workspace = ws.path.to_str().expect("utf8 workspace").to_string();
    let stderr_path = home.path.join("web-stderr.log");
    let child_process = spawn_web(&home.path, &workspace, fake.base_url(), &stderr_path, &[]);
    let port = wait_for_web_port(&stderr_path);
    let _child = WebChild(child_process);

    let token_path = home.path.join("token");
    let mut token = String::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        if token.is_empty() {
            token = fs::read_to_string(&token_path)
                .unwrap_or_default()
                .trim()
                .to_string();
        }
        if !token.is_empty() {
            let (status, _) = web_request(port, "GET", "/api/capabilities", &token, "", "");
            if status == 200 {
                break;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "h-agent web did not become ready on 127.0.0.1:{port}"
        );
        thread::sleep(Duration::from_millis(50));
    }

    let (status, body) = web_request(
        port,
        "POST",
        &format!("/api/sessions/{parent}/subagents/{child}/prompt"),
        &token,
        "",
        "{\"text\":\"second turn\"}",
    );
    assert_eq!(status, 202, "{body}");
    let reply: serde_json::Value = serde_json::from_str(&body).expect("prompt reply");
    assert_eq!(reply["child"], child);
    assert_eq!(reply["accepted"], true);

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let text = fs::read_to_string(&child_log).unwrap_or_default();
        if text.contains("\"text\":\"second turn\"")
            && text.matches("\"type\":\"turn/start\"").count() >= 2
            && text.contains("\"text\":\"ok\"")
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the prompt process did not append a second turn to {child_log:?}"
        );
        thread::sleep(Duration::from_millis(50));
    }
    let text = fs::read_to_string(&child_log).expect("read child log");
    assert!(text.contains("\"text\":\"second turn\""));
    assert!(text.contains("\"type\":\"assistant/message\""));
    assert!(
        text.contains("\"text\":\"ok\""),
        "{text} (fixture requests: {})",
        fake.count()
    );
    assert_eq!(fake.count(), 1, "one provider request for the resumed turn");
}

#[test]
fn web_provider_probe_makes_one_real_request_and_never_echoes_the_key() {
    let _web = web_lock().lock().unwrap_or_else(|p| p.into_inner());
    let home = TempDir::new("probe-home");
    let ws = TempDir::new("probe-ws");
    let fake = FakeLlm::start();
    home.write(
        "config.json",
        &format!(
            "{{\"provider\":\"openai\",\"model\":\"fake\",\"sandbox\":\"full-access\",\"baseUrl\":{:?},\"apiKey\":\"test-key\"}}",
            fake.base_url()
        ),
    );

    let workspace = ws.path.to_str().expect("utf8 workspace").to_string();
    let web_stderr = home.path.join("web-stderr.log");
    let child = spawn_web(
        &home.path,
        &workspace,
        fake.base_url(),
        &web_stderr,
        &[("H_AGENT_PROBE_DEBUG", "1")],
    );
    let port = wait_for_web_port(&web_stderr);
    let _child = WebChild(child);

    let token_path = home.path.join("token");
    let mut token = String::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        if token.is_empty() {
            token = fs::read_to_string(&token_path)
                .unwrap_or_default()
                .trim()
                .to_string();
        }
        if !token.is_empty() {
            let (status, _) = web_request(port, "GET", "/api/capabilities", &token, "", "");
            if status == 200 {
                break;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "h-agent web did not become ready on 127.0.0.1:{port}"
        );
        thread::sleep(Duration::from_millis(50));
    }

    let (status, providers) = web_request(port, "GET", "/api/providers", &token, "", "");
    assert_eq!(status, 200, "{providers}");
    let report: serde_json::Value = serde_json::from_str(&providers).expect("providers json");
    assert_eq!(
        report["endpoint"],
        fake.host(),
        "the running web process must point at the fixture: {providers}"
    );

    let (status, body) = web_request(
        port,
        "POST",
        "/api/providers/probe",
        &token,
        "",
        "{\"model\":\"fake\"}",
    );
    assert_eq!(status, 200, "{body}");
    let value: serde_json::Value = serde_json::from_str(&body).expect("probe json");
    let web_debug = fs::read_to_string(&web_stderr).unwrap_or_default();
    let probe_debug = web_debug
        .lines()
        .find(|line| line.contains("provider probe failed"))
        .unwrap_or("(no probe debug line)");
    assert_eq!(
        value["ok"],
        true,
        "{body} (fixture requests: {}; {probe_debug})",
        fake.count()
    );
    assert_eq!(value["provider"], "openai");
    assert_eq!(value["model"], "fake");
    assert_eq!(value["status"], 200);
    assert!(value["latencyMs"].as_u64().is_some(), "{body}");
    assert!(!body.contains("test-key"), "{body}");
    assert_eq!(fake.count(), 1, "one minimal request for the probe");
}

#[test]
fn session_list_show_and_export_read_a_log_without_rewriting_it() {
    let dir = TempDir::new("session-read");
    let _home = AgentHome::set(&dir);
    let workspace = dir.path.join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    let log = write_session(&dir, "s-read", &workspace);
    let before = fs::read(&log).expect("log bytes");

    let (code, out, err) = run_cli(&["session", "list", "--json"]);
    assert_eq!(code, 0, "stderr={err}");
    let rows: serde_json::Value = serde_json::from_str(&out).expect("list json");
    let rows = rows.as_array().expect("array");
    assert_eq!(rows.len(), 1, "{out}");
    assert_eq!(rows[0]["id"], "s-read");
    assert_eq!(rows[0]["title"], "Add a greeting");
    assert_eq!(rows[0]["status"], "ended");

    let (code, out, err) = run_cli(&["session", "show", "s-read", "--json"]);
    assert_eq!(code, 0, "stderr={err}");
    let shown: serde_json::Value = serde_json::from_str(&out).expect("show json");
    assert_eq!(shown["id"], "s-read");
    assert_eq!(shown["title"], "Add a greeting");
    assert_eq!(shown["snapshot"]["session_id"], "s-read");
    assert_eq!(shown["snapshot"]["messages"][0]["text"], "Add a greeting");

    let (code, out, err) = run_cli(&["session", "export", "s-read"]);
    assert_eq!(code, 0, "stderr={err}");
    assert_eq!(out, String::from_utf8(before.clone()).expect("utf8 log"));
    assert!(err.is_empty(), "{err}");
    assert_eq!(fs::read(&log).expect("log bytes after read"), before);

    let target = dir.path.join("exported.jsonl");
    let (code, out, err) = run_cli(&[
        "session",
        "export",
        "s-read",
        "--out",
        &target.to_string_lossy(),
    ]);
    assert_eq!(code, 0, "stderr={err}");
    assert!(out.is_empty(), "{out}");
    assert!(err.contains("exported s-read"), "{err}");
    assert_eq!(fs::read(&target).expect("exported bytes"), before);
}

#[test]
fn config_set_writes_a_typed_key_and_refuses_an_unknown_one() {
    let dir = TempDir::new("config-cmd");
    let _home = AgentHome::set(&dir);
    fs::write(
        dir.path.join("config.json"),
        r#"{"model":"old","debug":false}"#,
    )
    .expect("config fixture");

    let (code, out, err) = run_cli(&["config", "set", "model", "new-model"]);
    assert_eq!(code, 0, "stderr={err}");
    assert!(out.contains("model = \"new-model\""), "{out}");

    let (code, out, err) = run_cli(&["config", "get", "model"]);
    assert_eq!(code, 0, "stderr={err}");
    assert_eq!(out, "new-model\n");

    let (code, out, err) = run_cli(&["config", "get", "model", "--json"]);
    assert_eq!(code, 0, "stderr={err}");
    assert_eq!(out, "\"new-model\"\n");

    let file: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(dir.path.join("config.json")).expect("config"))
            .expect("config json");
    assert_eq!(file["model"], "new-model");
    assert_eq!(file["debug"], false);

    let (code, _out, err) = run_cli(&["config", "set", "modle", "typo"]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("not a key the runtime reads"), "{err}");
    let after: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(dir.path.join("config.json")).expect("config"))
            .expect("config json");
    assert!(after.get("modle").is_none(), "{after}");
}

#[test]
fn config_set_accepts_json_values_and_arrays() {
    let dir = TempDir::new("config-json");
    let _home = AgentHome::set(&dir);
    fs::write(dir.path.join("config.json"), "{}").expect("config fixture");

    let (code, out, err) = run_cli(&["config", "set", "debug", "true"]);
    assert_eq!(code, 0, "stderr={err}");
    assert!(out.contains("debug = true"), "{out}");

    let (code, _out, err) = run_cli(&[
        "config",
        "set",
        "customProviders",
        r#"[{"id":"local","label":"Local","api":"openai","baseUrl":"http://127.0.0.1:1/v1","models":[{"id":"m","name":"M"}]}]"#,
    ]);
    assert_eq!(code, 0, "stderr={err}");

    let (code, out, err) = run_cli(&["config", "get", "customProviders.0.id"]);
    assert_eq!(code, 0, "stderr={err}");
    assert_eq!(out, "local\n");
}
