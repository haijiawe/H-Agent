use super::*;

/// `session list` answers from the SQLite index when it is current, rebuilds it
/// when the logs moved on, and lands on the same rows as the log-only path.
#[test]
fn session_list_reads_the_index_and_refreshes_it_when_a_log_appears() {
    let home = TempDir::new("list-index");
    let data_dir = home.path.join("data");
    fs::create_dir_all(data_dir.join("sessions")).expect("sessions dir");
    let data_dir_json = data_dir.to_string_lossy().replace('\\', "\\\\");
    home.write(
        "config.json",
        &format!("{{\"model\":\"list-index-test\",\"dataDir\":\"{data_dir_json}\"}}"),
    );
    let log = |id: &str, text: &str| {
        format!(
            "{{\"v\":1,\"seq\":1,\"id\":\"{id}-e1\",\"ts\":1700000000000,\"session\":\"{id}\",\
             \"type\":\"session/start\",\"payload\":{{}}}}\n\
             {{\"v\":1,\"seq\":2,\"id\":\"{id}-e2\",\"ts\":1700000000001,\"session\":\"{id}\",\
             \"type\":\"user/message\",\"payload\":{{\"text\":\"{text}\"}}}}\n"
        )
    };
    fs::write(
        data_dir.join("sessions").join("s1.jsonl"),
        log("s1", "first"),
    )
    .expect("log s1");

    let exe = env!("CARGO_BIN_EXE_h-agent");
    let list = |extra: &[&str]| -> Vec<String> {
        let output = Command::new(exe)
            .args(["session", "list", "--json"])
            .args(extra)
            .env("H_AGENT_HOME", &home.path)
            .output()
            .expect("run session list");
        assert_eq!(
            output.status.code(),
            Some(0),
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let rows: Vec<serde_json::Value> =
            serde_json::from_slice(&output.stdout).expect("list json");
        rows.into_iter()
            .map(|row| row["id"].as_str().unwrap_or_default().to_string())
            .collect()
    };

    assert_eq!(list(&[]), vec!["s1".to_string()]);
    assert!(
        data_dir.join("index.db").exists(),
        "the first list builds the index it is about to read"
    );

    fs::write(
        data_dir.join("sessions").join("s2.jsonl"),
        log("s2", "second"),
    )
    .expect("log s2");
    assert_eq!(
        list(&[]),
        vec!["s2".to_string(), "s1".to_string()],
        "a new log makes the index stale, and the read refreshes it"
    );
    assert_eq!(
        list(&["--no-index"]),
        vec!["s2".to_string(), "s1".to_string()],
        "the log path and the index path must agree"
    );
}

/// A cold build and a warm refresh must fail the same way when one log cannot
/// be indexed: the readable session is still listed, the bad log is diagnosed,
/// and the exit code is non-zero in all three paths.
#[test]
fn session_list_reports_unreadable_logs_consistently_cold_warm_and_without_index() {
    let home = TempDir::new("list-cold-damage");
    let data_dir = home.path.join("data");
    let sessions = data_dir.join("sessions");
    fs::create_dir_all(&sessions).expect("sessions dir");
    let data_dir_json = data_dir.to_string_lossy().replace('\\', "\\\\");
    home.write(
        "config.json",
        &format!("{{\"model\":\"list-damage-test\",\"dataDir\":\"{data_dir_json}\"}}"),
    );
    fs::write(
        sessions.join("s1.jsonl"),
        "{\"v\":1,\"seq\":1,\"id\":\"s1-e1\",\"ts\":1700000000000,\"session\":\"s1\",\
         \"type\":\"session/start\",\"payload\":{}}\n",
    )
    .expect("good log");
    fs::write(
        sessions.join("s2.jsonl"),
        "{\"v\":99,\"seq\":1,\"id\":\"s2-e1\",\"ts\":1700000000000,\"session\":\"s2\",\
         \"type\":\"session/start\",\"payload\":{}}\n",
    )
    .expect("future log");

    let exe = env!("CARGO_BIN_EXE_h-agent");
    let run = |extra: &[&str]| {
        Command::new(exe)
            .args(["session", "list", "--json"])
            .args(extra)
            .env("H_AGENT_HOME", &home.path)
            .output()
            .expect("run session list")
    };
    let ids = |output: &std::process::Output| -> Vec<String> {
        let rows: Vec<serde_json::Value> =
            serde_json::from_slice(&output.stdout).expect("list json");
        rows.into_iter()
            .map(|row| row["id"].as_str().unwrap_or_default().to_string())
            .collect()
    };

    let cold = run(&[]);
    assert!(
        data_dir.join("index.db").exists(),
        "the first list still builds the index before reporting the gap"
    );
    assert_eq!(
        cold.status.code(),
        Some(1),
        "cold stderr: {}",
        String::from_utf8_lossy(&cold.stderr)
    );
    assert_eq!(ids(&cold), vec!["s1".to_string()]);
    let cold_err = String::from_utf8_lossy(&cold.stderr);
    assert!(cold_err.contains("skipping session log"), "{cold_err}");

    let warm = run(&[]);
    assert_eq!(
        warm.status.code(),
        Some(1),
        "warm stderr: {}",
        String::from_utf8_lossy(&warm.stderr)
    );
    assert_eq!(ids(&warm), ids(&cold));

    let direct = run(&["--no-index"]);
    assert_eq!(
        direct.status.code(),
        Some(1),
        "no-index stderr: {}",
        String::from_utf8_lossy(&direct.stderr)
    );
    assert_eq!(ids(&direct), ids(&cold));
}

#[test]
fn daemon_start_status_and_stop_manage_a_real_host() {
    let home = TempDir::new("daemon-home");
    let workspace = TempDir::new("daemon-workspace");
    let data_dir = home.path.join("data");
    fs::create_dir_all(&data_dir).expect("data dir");
    let config = serde_json::json!({
        "model": "daemon-test-model",
        "dataDir": data_dir.to_string_lossy(),
        "sandbox": "workspace-write",
    });
    home.write("config.json", &config.to_string());

    let port = {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("free port");
        listener.local_addr().expect("free address").port()
    };
    let addr = format!("127.0.0.1:{port}");
    let exe = env!("CARGO_BIN_EXE_h-agent");
    let output = Command::new(exe)
        .args([
            "daemon",
            "start",
            "--addr",
            &addr,
            "--workspace",
            workspace.path.to_str().expect("workspace"),
            "--json",
        ])
        .env("H_AGENT_HOME", &home.path)
        .env("H_AGENT_API_KEY", "daemon-test-key")
        .env("H_AGENT_BASE_URL", "http://127.0.0.1:1/v1")
        .output()
        .expect("run daemon start");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let started: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("daemon start json");
    assert_eq!(started["running"], true);
    assert_eq!(started["managed"], true);
    assert_eq!(started["addr"], addr);

    let output = Command::new(exe)
        .args(["daemon", "status", "--json"])
        .env("H_AGENT_HOME", &home.path)
        .output()
        .expect("run daemon status");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let status: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("daemon status json");
    assert_eq!(status["running"], true);
    assert_eq!(status["pid"], started["pid"]);

    let output = Command::new(exe)
        .args(["daemon", "stop", "--json"])
        .env("H_AGENT_HOME", &home.path)
        .output()
        .expect("run daemon stop");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stopped: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("daemon stop json");
    assert_eq!(stopped["stopped"], true);

    let mut gone = false;
    for _ in 0..20 {
        if TcpStream::connect(("127.0.0.1", port)).is_err() {
            gone = true;
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert!(gone, "host still answers on {addr} after stop");
}

#[test]
fn source_promote_builds_and_restarts_the_managed_daemon() {
    let home = TempDir::new("source-loop-home");
    let workspace = TempDir::new("source-loop-workspace");
    let source = TempDir::new("source-loop-repo");
    let data_dir = home.path.join("data");
    fs::create_dir_all(&data_dir).expect("data dir");
    fs::create_dir_all(source.path.join("src")).expect("source src");
    fs::write(source.path.join("Cargo.toml"), "[package]\nname=\"demo\"\n").expect("Cargo.toml");
    fs::write(
        source.path.join("src/lib.rs"),
        "pub fn version() -> u32 { 1 }\n",
    )
    .expect("lib.rs");
    let config = serde_json::json!({
        "model": "daemon-test-model",
        "dataDir": data_dir.to_string_lossy(),
        "sandbox": "workspace-write",
    });
    home.write("config.json", &config.to_string());

    let port = {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("free port");
        listener.local_addr().expect("free address").port()
    };
    let addr = format!("127.0.0.1:{port}");
    let exe = env!("CARGO_BIN_EXE_h-agent");
    let run = |args: &[&str]| -> std::process::Output {
        Command::new(exe)
            .args(args)
            .env("H_AGENT_HOME", &home.path)
            .env("H_AGENT_API_KEY", "daemon-test-key")
            .env("H_AGENT_BASE_URL", "http://127.0.0.1:1/v1")
            .output()
            .expect("run h-agent")
    };
    let started = run(&[
        "daemon",
        "start",
        "--addr",
        &addr,
        "--workspace",
        workspace.path.to_str().expect("workspace"),
        "--approve",
        "never",
        "--json",
    ]);
    assert_eq!(
        started.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&started.stdout),
        String::from_utf8_lossy(&started.stderr)
    );
    let started: serde_json::Value = serde_json::from_slice(&started.stdout).expect("daemon start");
    let old_pid = started["pid"].as_u64().expect("old pid");

    let source_s = source.path.to_str().expect("source");
    let data_s = data_dir.to_str().expect("data");
    let staged = run(&[
        "source",
        "stage",
        "--source",
        source_s,
        "--data-dir",
        data_s,
        "--json",
    ]);
    assert_eq!(
        staged.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&staged.stdout),
        String::from_utf8_lossy(&staged.stderr)
    );
    fs::write(
        data_dir.join("source/next/src/lib.rs"),
        "pub fn version() -> u32 { 2 }\n",
    )
    .expect("edit next");

    let mut verify_args = vec![
        "source",
        "verify",
        "--source",
        source_s,
        "--data-dir",
        data_s,
        "--json",
        "--",
    ];
    #[cfg(windows)]
    verify_args.extend(["cmd", "/C", "exit 0"]);
    #[cfg(not(windows))]
    verify_args.extend(["true"]);
    let verified = run(&verify_args);
    assert_eq!(
        verified.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&verified.stdout),
        String::from_utf8_lossy(&verified.stderr)
    );

    let promoted = run(&[
        "source",
        "promote",
        "--source",
        source_s,
        "--data-dir",
        data_s,
        "--build-cmd",
        "echo built",
        "--binary",
        exe,
        "--json",
    ]);
    assert_eq!(
        promoted.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&promoted.stdout),
        String::from_utf8_lossy(&promoted.stderr)
    );
    let promoted: serde_json::Value =
        serde_json::from_slice(&promoted.stdout).expect("promote json");
    assert_eq!(promoted["promoted"], true);
    assert_eq!(promoted["build"]["status"], "built");
    assert_eq!(promoted["restart"]["status"], "restarted");
    assert_eq!(promoted["restart"]["addr"], addr);
    let new_pid = promoted["restart"]["pid"].as_u64().expect("new pid");
    assert_ne!(new_pid, old_pid, "the daemon must restart with a fresh pid");

    let status = run(&["daemon", "status", "--json"]);
    assert_eq!(status.status.code(), Some(0));
    let status: serde_json::Value = serde_json::from_slice(&status.stdout).expect("status json");
    assert_eq!(status["running"], true);
    assert_eq!(status["pid"], new_pid);
    assert_eq!(
        fs::read_to_string(source.path.join("src/lib.rs")).expect("lib"),
        "pub fn version() -> u32 { 2 }\n"
    );
    let daemon_state: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(data_dir.join("daemon.json")).expect("daemon.json"),
    )
    .expect("state json");
    let args: Vec<&str> = daemon_state["args"]
        .as_array()
        .expect("recorded args")
        .iter()
        .filter_map(|value| value.as_str())
        .collect();
    assert!(args.windows(2).any(|pair| pair == ["--approve", "never"]));
    assert!(args
        .windows(2)
        .any(|pair| pair == ["--addr", addr.as_str()]));

    // A second promote whose new binary cannot start must bring the previous
    // daemon back instead of leaving the machine without a host.
    let dummy = workspace.path.join("not-a-binary.exe");
    fs::write(&dummy, "not a program").expect("dummy binary");
    let staged = run(&[
        "source",
        "stage",
        "--source",
        source_s,
        "--data-dir",
        data_s,
        "--json",
    ]);
    assert_eq!(staged.status.code(), Some(0));
    fs::write(
        data_dir.join("source/next/src/lib.rs"),
        "pub fn version() -> u32 { 3 }\n",
    )
    .expect("edit next again");
    let verified = run(&verify_args);
    assert_eq!(verified.status.code(), Some(0));
    let failed = run(&[
        "source",
        "promote",
        "--source",
        source_s,
        "--data-dir",
        data_s,
        "--no-build",
        "--binary",
        dummy.to_str().expect("dummy"),
        "--json",
    ]);
    assert_eq!(failed.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&failed.stderr);
    assert!(
        stderr.contains("previous daemon restored"),
        "stderr: {stderr}"
    );
    let status = run(&["daemon", "status", "--json"]);
    assert_eq!(
        status.status.code(),
        Some(0),
        "daemon must be running again"
    );
    let status: serde_json::Value = serde_json::from_slice(&status.stdout).expect("status json");
    assert_eq!(status["running"], true);
    assert_ne!(status["pid"].as_u64(), Some(new_pid));

    let stopped = run(&["daemon", "stop", "--json"]);
    assert_eq!(stopped.status.code(), Some(0));
}

#[test]
fn job_daemon_detach_confirms_a_live_daemon_and_stop_ends_it() {
    let home = TempDir::new("job-detach-home");
    let workspace = TempDir::new("job-detach-workspace");
    home.write(
        "config.json",
        r#"{"model":"job-test-model","sandbox":"workspace-write"}"#,
    );
    let exe = env!("CARGO_BIN_EXE_h-agent");
    let workspace_arg = workspace.path.to_str().expect("workspace utf8");
    let output = Command::new(exe)
        .args([
            "job",
            "daemon",
            "--workspace",
            workspace_arg,
            "--sandbox",
            "workspace-write",
            "--detach",
            "--json",
        ])
        .env("H_AGENT_HOME", &home.path)
        .output()
        .expect("run job daemon --detach");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let started: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("job daemon detach json");
    let pid = started["pid"].as_u64().expect("daemon pid");
    assert_ne!(pid, 0);
    assert_eq!(started["sandbox"], "workspace-write");
    assert!(workspace.path.join(".h-agent/jobs/daemon.json").is_file());

    let output = Command::new(exe)
        .args(["job", "stop", "--workspace", workspace_arg, "--json"])
        .env("H_AGENT_HOME", &home.path)
        .output()
        .expect("run job stop");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stopped: serde_json::Value = serde_json::from_slice(&output.stdout).expect("job stop json");
    assert_eq!(stopped["stopped"], true);
    assert!(
        !h_agent_exec::process_alive(pid as u32),
        "detached job daemon {pid} should be gone after stop"
    );
}

#[test]
fn job_ensure_starts_reuses_conflicts_and_restarts_after_stop() {
    let home = TempDir::new("job-ensure-home");
    let workspace = TempDir::new("job-ensure-workspace");
    home.write(
        "config.json",
        r#"{"model":"job-test-model","sandbox":"workspace-write"}"#,
    );
    let exe = env!("CARGO_BIN_EXE_h-agent");
    let workspace_arg = workspace.path.to_str().expect("workspace utf8");
    let ensure = |sandbox: &str| {
        Command::new(exe)
            .args([
                "job",
                "ensure",
                "--workspace",
                workspace_arg,
                "--sandbox",
                sandbox,
                "--json",
            ])
            .env("H_AGENT_HOME", &home.path)
            .output()
            .expect("run job ensure")
    };
    let stop = || {
        Command::new(exe)
            .args(["job", "stop", "--workspace", workspace_arg, "--json"])
            .env("H_AGENT_HOME", &home.path)
            .output()
            .expect("run job stop")
    };

    let output = ensure("workspace-write");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let started: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("job ensure json");
    let pid = started["pid"].as_u64().expect("daemon pid");
    assert_ne!(pid, 0);
    assert_eq!(started["sandbox"], "workspace-write");
    assert_eq!(started["reused"], false);
    assert!(workspace.path.join(".h-agent/jobs/daemon.json").is_file());

    let output = ensure("workspace-write");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let reused: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("job ensure reuse json");
    assert_eq!(reused["pid"].as_u64(), Some(pid));
    assert_eq!(reused["reused"], true);

    let output = ensure("read-only");
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("already running"), "{stderr}");
    assert!(stderr.contains("workspace-write"), "{stderr}");
    assert!(stderr.contains("read-only"), "{stderr}");
    assert!(
        h_agent_exec::process_alive(pid as u32),
        "a sandbox conflict must not replace the live daemon"
    );

    let output = stop();
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !h_agent_exec::process_alive(pid as u32),
        "detached job daemon {pid} should be gone after stop"
    );

    // Once the old manifest/pid is gone, ensure is the restart entry point.
    let output = ensure("workspace-write");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let restarted: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("job ensure restart json");
    let pid2 = restarted["pid"].as_u64().expect("restarted daemon pid");
    assert_ne!(pid2, pid);
    assert_eq!(restarted["reused"], false);
    assert!(h_agent_exec::process_alive(pid2 as u32));

    let output = stop();
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!h_agent_exec::process_alive(pid2 as u32));
}

#[test]
fn job_rerun_starts_a_new_daemon_job_and_kill_stops_a_running_one() {
    let home = TempDir::new("job-rerun-home");
    let workspace = TempDir::new("job-rerun-workspace");
    home.write(
        "config.json",
        r#"{"model":"job-test-model","sandbox":"workspace-write"}"#,
    );
    let exe = env!("CARGO_BIN_EXE_h-agent");
    let workspace_arg = workspace.path.to_str().expect("workspace utf8");
    let jobs = workspace.path.join(".h-agent").join("jobs");
    fs::create_dir_all(&jobs).expect("jobs dir");
    struct DaemonGuard {
        exe: &'static str,
        home: PathBuf,
        workspace: PathBuf,
    }
    impl Drop for DaemonGuard {
        fn drop(&mut self) {
            // Keep a failed assertion from leaking a detached daemon that still
            // holds the test harness's output pipe open.
            let Some(workspace) = self.workspace.to_str() else {
                return;
            };
            let _ = Command::new(self.exe)
                .args(["job", "stop", "--workspace", workspace])
                .env("H_AGENT_HOME", &self.home)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
    }
    let _daemon_guard = DaemonGuard {
        exe,
        home: home.path.clone(),
        workspace: workspace.path.clone(),
    };

    let old_manifest = serde_json::json!({
        "id": "first",
        "command": "echo cli-rerun-ok",
        "description": "retry",
        "startedUnixMs": 1,
        "status": "running",
        "timeoutMs": 0,
    });
    let old_bytes = serde_json::to_vec(&old_manifest).expect("encode old manifest");
    fs::write(jobs.join("first.json"), &old_bytes).expect("write old manifest");
    fs::write(jobs.join("first.log"), "old output\n").expect("write old log");

    let output = Command::new(exe)
        .args([
            "job",
            "rerun",
            "first",
            "--workspace",
            workspace_arg,
            "--sandbox",
            "workspace-write",
            "--json",
        ])
        .env("H_AGENT_HOME", &home.path)
        .output()
        .expect("run job rerun");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let rerun: serde_json::Value = serde_json::from_slice(&output.stdout).expect("job rerun json");
    assert_eq!(rerun["rerunOf"], "first");
    assert_eq!(rerun["daemon"], true);
    let new_id = rerun["id"].as_str().expect("new job id").to_string();
    assert_ne!(new_id, "first");

    // Wait for the daemon to publish the rerun's exit and prove the command ran.
    // On a cold Windows runner the first sandboxed command pays one-time
    // AppContainer profile and ACL setup, which can take longer than a minute.
    let mut final_manifest: Option<serde_json::Value> = None;
    for _ in 0..2400 {
        if let Ok(bytes) = fs::read(jobs.join(format!("{new_id}.json"))) {
            if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                if value["status"] == "exited" {
                    final_manifest = Some(value);
                    break;
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let final_manifest = final_manifest.expect("rerun job did not exit");
    assert_eq!(final_manifest["rerunOf"], "first");
    let log = fs::read_to_string(jobs.join(format!("{new_id}.log"))).expect("new log");
    assert!(log.contains("cli-rerun-ok"), "{log}");
    assert_eq!(
        fs::read(jobs.join("first.json")).expect("old manifest"),
        old_bytes,
        "rerun must not rewrite the source manifest"
    );
    assert_eq!(
        fs::read_to_string(jobs.join("first.log")).expect("old log"),
        "old output\n"
    );

    // Start a long job by writing the same start request the tool writes
    // (including the daemon instance binding), then check that rerun refuses
    // it while running and kill asks the daemon.
    let long_id = "long-rerun-test";
    let daemon: serde_json::Value =
        serde_json::from_slice(&fs::read(jobs.join("daemon.json")).expect("read daemon manifest"))
            .expect("daemon manifest json");
    // A sandboxed daemon on Windows cannot reach pwsh from its private PATH or
    // ping's IP driver; Windows PowerShell under System32 keeps running inside
    // the sandbox, so the test can exercise a real kill instead of a fast exit.
    let sleep_command = if cfg!(windows) {
        "powershell -NoProfile -Command \"Start-Sleep -Seconds 30\""
    } else {
        "sleep 30"
    };
    let request = serde_json::json!({
        "version": 1,
        "action": "start",
        "id": long_id,
        "command": sleep_command,
        "description": "long",
        "timeoutMs": 60000,
        "requestedUnixMs": 1,
        "targetPid": daemon["pid"],
        "targetStartedUnixMs": daemon["startedUnixMs"],
    });
    let requests = jobs.join("requests");
    fs::create_dir_all(&requests).expect("requests dir");
    let request_tmp = requests.join("req-test.tmp");
    fs::write(
        &request_tmp,
        serde_json::to_vec(&request).expect("encode request"),
    )
    .expect("write request tmp");
    fs::rename(&request_tmp, requests.join("req-test.json")).expect("publish request");

    let mut running = false;
    for _ in 0..200 {
        if let Ok(bytes) = fs::read(jobs.join(format!("{long_id}.json"))) {
            if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                if value["status"] == "running" {
                    running = true;
                    break;
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(running, "daemon did not start the long test job");

    let output = Command::new(exe)
        .args([
            "job",
            "rerun",
            long_id,
            "--workspace",
            workspace_arg,
            "--sandbox",
            "workspace-write",
        ])
        .env("H_AGENT_HOME", &home.path)
        .output()
        .expect("run job rerun on a running job");
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("still running"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let output = Command::new(exe)
        .args([
            "job",
            "kill",
            long_id,
            "--workspace",
            workspace_arg,
            "--sandbox",
            "workspace-write",
            "--json",
        ])
        .env("H_AGENT_HOME", &home.path)
        .output()
        .expect("run job kill");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let killed: serde_json::Value = serde_json::from_slice(&output.stdout).expect("job kill json");
    assert_eq!(killed["id"], long_id);
    let mut terminal = false;
    for _ in 0..300 {
        if let Ok(bytes) = fs::read(jobs.join(format!("{long_id}.json"))) {
            if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                if value["status"] == "killed" {
                    terminal = true;
                    break;
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(terminal, "daemon did not publish the killed state");

    let output = Command::new(exe)
        .args(["job", "stop", "--workspace", workspace_arg, "--json"])
        .env("H_AGENT_HOME", &home.path)
        .output()
        .expect("run job stop");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn job_prune_removes_orphaned_and_terminal_records_and_rejects_flags() {
    let workspace = TempDir::new("job-prune-workspace");
    let jobs = workspace.path.join(".h-agent").join("jobs");
    fs::create_dir_all(&jobs).expect("jobs dir");
    for (id, status) in [("orphan", "running"), ("done", "exited")] {
        let manifest = serde_json::json!({
            "id": id,
            "command": format!("echo {id}"),
            "startedUnixMs": 1,
            "status": status,
            "timeoutMs": 0,
        });
        fs::write(
            jobs.join(format!("{id}.json")),
            serde_json::to_vec(&manifest).expect("encode manifest"),
        )
        .expect("write manifest");
        fs::write(jobs.join(format!("{id}.log")), format!("{id} output\n")).expect("write log");
    }
    let workspace_arg = workspace.path.to_str().expect("workspace utf8");
    let exe = env!("CARGO_BIN_EXE_h-agent");
    let output = Command::new(exe)
        .args(["job", "prune", "--workspace", workspace_arg, "--json"])
        .output()
        .expect("run job prune");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).expect("job prune json");
    assert_eq!(report["count"], 2);
    assert_eq!(report["pruned"], serde_json::json!(["done", "orphan"]));
    for id in ["orphan", "done"] {
        assert!(!jobs.join(format!("{id}.json")).exists());
        assert!(!jobs.join(format!("{id}.log")).exists());
    }

    let output = Command::new(exe)
        .args(["job", "prune", "--workspace", workspace_arg, "--detach"])
        .output()
        .expect("run job prune --detach");
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("`prune` takes only --workspace and --json"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn help_prints_the_usage_text_without_a_config() {
    let dir = TempDir::new("help");
    let _home = AgentHome::set(&dir);
    for args in [vec![], vec!["help"], vec!["-h"], vec!["--help"]] {
        let (code, stdout, stderr) = run_cli(&args);
        assert_eq!(code, 0);
        assert_eq!(stdout, EXPECTED_USAGE);
        assert!(stderr.is_empty());
    }
}

#[test]
fn unknown_command_is_exit_two_with_usage_on_stderr() {
    let (code, stdout, stderr) = run_cli(&["nope"]);
    assert_eq!(code, 2);
    assert!(stdout.is_empty());
    assert!(stderr.starts_with("h-agent: unknown command \"nope\"\n\n"));
    assert!(stderr.ends_with(EXPECTED_USAGE));
}

#[test]
fn bare_config_is_usage_not_a_chat_prompt() {
    let (code, stdout, stderr) = run_cli(&["config"]);
    assert_eq!(code, 2);
    assert!(stdout.is_empty());
    assert!(
        stderr.starts_with("usage: h-agent config <command> [flags]"),
        "{stderr}"
    );
}

#[test]
fn doctor_json_has_the_stable_key_set_and_nineteen_checks_in_order() {
    let dir = TempDir::new("doctor-json");
    dir.write(
        "config.json",
        r#"{"model": "", "sandbox": "workspace-write", "dataDir": ""}"#,
    );
    let _home = AgentHome::set(&dir);
    let (code, stdout, stderr) = run_cli(&["doctor", "--json"]);
    assert_eq!(code, 0, "unexpected failure: {stdout}\n{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON");
    let object = value.as_object().expect("report object");
    for key in [
        "version",
        "os",
        "arch",
        "rustVersion",
        "configPath",
        "workspace",
        "durationMs",
        "checks",
    ] {
        assert!(object.contains_key(key), "missing report key {key}");
    }
    assert_eq!(object.len(), 8, "no extra top-level members");
    assert!(object.get("goVersion").is_none());
    let checks = object["checks"].as_array().expect("checks array");
    let names: Vec<&str> = checks
        .iter()
        .map(|check| check["name"].as_str().expect("name"))
        .collect();
    assert_eq!(
        names,
        vec![
            "config",
            "data dir",
            "workspace",
            "git",
            "sandbox",
            "disk",
            "model",
            "mcp",
            "lsp",
            "proxy",
            "pty",
            "office",
            "general.office",
            "general.browser",
            "general.search",
            "general.asr",
            "general.image",
            "general.ocr",
            "general.data"
        ]
    );
    for check in checks {
        assert!(!check["name"].as_str().unwrap_or("").is_empty());
        assert!(!check["status"].as_str().unwrap_or("").is_empty());
        assert!(!check["detail"].as_str().unwrap_or("").is_empty());
        let status = check["status"].as_str().unwrap();
        assert!(
            ["ok", "warn", "fail", "skip"].contains(&status),
            "unexpected status {status}"
        );
    }
}

#[test]
fn doctor_model_check_uses_the_configured_base_url() {
    let fake = FakeLlm::start();
    let dir = TempDir::new("doctor-config-base");
    dir.write(
        "config.json",
        &format!(
            r#"{{"model":"fake","baseUrl":"{}","sandbox":"workspace-write"}}"#,
            fake.base_url()
        ),
    );
    let _home = AgentHome::set(&dir);
    let (code, stdout, stderr) = run_cli(&["doctor", "--json"]);
    assert_eq!(code, 0, "unexpected failure: {stdout}\n{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON");
    let model = value["checks"]
        .as_array()
        .expect("checks")
        .iter()
        .find(|check| check["name"] == "model")
        .expect("model check");
    assert_eq!(model["status"], "ok", "model check: {model}");
    let detail = model["detail"].as_str().expect("detail");
    assert!(
        detail.contains(fake.host()),
        "doctor must probe the configured endpoint, got: {detail}"
    );
    assert!(
        !detail.contains("api.openai.com"),
        "configured baseUrl must win over the default, got: {detail}"
    );
}

#[test]
fn doctor_text_table_names_the_same_checks_in_the_same_order() {
    let dir = TempDir::new("doctor-text");
    dir.write(
        "config.json",
        r#"{"model": "", "sandbox": "workspace-write", "dataDir": ""}"#,
    );
    let _home = AgentHome::set(&dir);
    let (code, stdout, stderr) = run_cli(&["doctor"]);
    assert_eq!(code, 0, "unexpected failure: {stdout}\n{stderr}");
    // The table is the human form of the same report, so a check that only
    // exists in `--json` would be invisible to the operator who runs
    // `h-agent doctor`. A row starts with the status label; the name column is
    // padded, so the name is the first run between two spaces.
    let mut names: Vec<&str> = Vec::new();
    for line in stdout.lines() {
        let Some(status) = line.split_whitespace().next() else {
            continue;
        };
        if !["OK", "WARN", "FAIL", "SKIP"].contains(&status) {
            continue;
        }
        let rest = line[status.len()..].trim_start();
        if let Some(name) = rest.split("  ").next() {
            names.push(name.trim());
        }
    }
    assert_eq!(
        names,
        vec![
            "config",
            "data dir",
            "workspace",
            "git",
            "sandbox",
            "disk",
            "model",
            "mcp",
            "lsp",
            "proxy",
            "pty",
            "office",
            "general.office",
            "general.browser",
            "general.search",
            "general.asr",
            "general.image",
            "general.ocr",
            "general.data",
        ],
        "table: {stdout}"
    );
    // The office row must be honest about a machine without the libraries: it
    // reports SKIP or WARN, never FAIL (the harness is fine, the program is not).
    let office = stdout
        .lines()
        .find(|line| {
            let Some(status) = line.split_whitespace().next() else {
                return false;
            };
            ["OK", "WARN", "FAIL", "SKIP"].contains(&status)
                && line[status.len()..].trim_start().starts_with("office")
        })
        .expect("an office row");
    assert!(
        !office.starts_with("FAIL"),
        "an absent program is not a broken harness: {office}"
    );
}

#[test]
fn doctor_invalid_sandbox_config_is_exit_one_and_shows_fail() {
    let dir = TempDir::new("doctor-bad-sandbox");
    dir.write("config.json", r#"{"sandbox": "yolo"}"#);
    let _home = AgentHome::set(&dir);
    let (code, stdout, _stderr) = run_cli(&["doctor"]);
    assert_eq!(code, 1);
    assert!(
        stdout.contains("FAIL"),
        "report must show a failed check: {stdout}"
    );
    assert!(stdout.contains("invalid sandbox mode"));
}

#[test]
fn doctor_skips_unconfigured_model_mcp_and_lsp_but_reports_pty_on_supported_platforms() {
    let dir = TempDir::new("doctor-skips");
    dir.write("config.json", r#"{"model": "", "sandbox": "full-access"}"#);
    let _home = AgentHome::set(&dir);
    let (code, stdout, _stderr) = run_cli(&["doctor", "--json"]);
    assert_eq!(code, 0);
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON");
    let checks = value["checks"].as_array().expect("checks");
    let status = |name: &str| {
        checks
            .iter()
            .find(|check| check["name"] == name)
            .map(|check| check["status"].as_str().unwrap().to_string())
            .expect("check exists")
    };
    assert_eq!(status("model"), "skip");
    assert_eq!(status("mcp"), "skip");
    assert_eq!(status("lsp"), "skip");
    // PTY is a platform check, not a configuration one: on Windows and Unix it
    // is wired even when full-access is the only mode that registers the tool.
    if cfg!(any(windows, unix)) {
        assert_eq!(status("pty"), "ok");
    } else {
        assert_eq!(status("pty"), "warn");
    }
}

#[test]
fn doctor_unknown_flag_is_exit_two_with_the_flag_package_message() {
    let (code, stdout, stderr) = run_cli(&["doctor", "--nope"]);
    assert_eq!(code, 2);
    assert!(stdout.is_empty());
    assert_eq!(
        stderr,
        "flag provided but not defined: -nope\nUsage of doctor:\n  -json\n    \tmachine-readable output\n  -prune-profiles\n    \tdelete the Windows sandbox profiles this tool created\n  -fix\n    \tmove an unreadable config aside and use defaults\n"
    );
}

#[test]
fn doctor_fix_moves_an_unparseable_config_aside_and_reports_defaults() {
    let dir = TempDir::new("doctor-fix");
    dir.write("config.json", "{not json");
    let _home = AgentHome::set(&dir);
    let (code, stdout, stderr) = run_cli(&["doctor", "--fix", "--json"]);
    assert_eq!(code, 0, "unexpected failure: {stdout}\n{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON");
    let fixes = value["fixes"].as_array().expect("fixes array");
    assert_eq!(fixes.len(), 1, "one repair expected: {stdout}");
    assert!(fixes[0]
        .as_str()
        .unwrap_or("")
        .contains("config.json.invalid-"));
    assert!(
        !dir.path.join("config.json").exists(),
        "original moved away"
    );
    let backups: Vec<_> = fs::read_dir(&dir.path)
        .expect("read temp dir")
        .filter_map(|entry| entry.ok())
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("config.json.invalid-")
        })
        .collect();
    assert_eq!(backups.len(), 1, "one timestamped backup expected");
    assert!(stderr.contains("fixed config:"), "stderr: {stderr}");
}

#[test]
fn doctor_ignores_positional_arguments() {
    let dir = TempDir::new("doctor-positional");
    dir.write("config.json", r#"{"sandbox": "full-access"}"#);
    let _home = AgentHome::set(&dir);
    let (code, stdout, _stderr) = run_cli(&["doctor", "ignored", "--json"]);
    assert_eq!(code, 0, "{stdout}");
    assert!(serde_json::from_str::<serde_json::Value>(&stdout).is_ok());
}

#[test]
fn flags_after_a_positional_are_reordered() {
    let args: Vec<String> = ["chat", "hi", "--model", "x"]
        .iter()
        .map(|arg| arg.to_string())
        .collect();
    assert_eq!(
        reorder_flags(&args, &["model"]),
        vec!["--model", "x", "chat", "hi"]
    );
}

#[test]
fn value_flags_keep_their_value_even_when_it_looks_like_a_flag() {
    let args: Vec<String> = ["chat", "hi", "--system", "be nice", "--model", "x"]
        .iter()
        .map(|arg| arg.to_string())
        .collect();
    assert_eq!(
        reorder_flags(&args, &["system", "model"]),
        vec!["--system", "be nice", "--model", "x", "chat", "hi"]
    );
}

#[test]
fn double_dash_terminator_keeps_the_rest_positional() {
    let args: Vec<String> = ["chat", "hi", "--", "--model", "x"]
        .iter()
        .map(|arg| arg.to_string())
        .collect();
    assert_eq!(
        reorder_flags(&args, &["model"]),
        vec!["--", "chat", "hi", "--model", "x"]
    );
}
