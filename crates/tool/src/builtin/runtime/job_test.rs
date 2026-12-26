use super::*;
use crate::contract::Call;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("agent-job-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn call(workspace: &Path, args: Value) -> Call {
    Call {
        id: "job-1".into(),
        name: "job".into(),
        args,
        workspace: workspace.to_string_lossy().into_owned(),
        approved_escalation: false,
        deadline: None,
    }
}

/// A command that reliably stays alive for 30 seconds on either platform.
/// `shell` picks the Windows PowerShell executable the caller expects on PATH.
fn sleep_command(shell: &str) -> String {
    if cfg!(windows) {
        format!("{shell} -NoProfile -Command \"Start-Sleep -Seconds 30\"")
    } else {
        "sleep 30".to_string()
    }
}

fn wait_for(tool: &JobTool, workspace: &Path, id: &str) -> String {
    // A loaded CI box can take more than two seconds to start and reap a
    // child. Five seconds is still bounded, but it does not turn scheduling
    // delay into a fake job failure.
    for _ in 0..250 {
        let result = tool.call(call(workspace, json!({"action":"status","id":id})));
        if result.is_error {
            panic!("{}", result.output);
        }
        if result.output.contains(": exited") || result.output.contains(": failed") {
            return result.output;
        }
        thread::sleep(Duration::from_millis(20));
    }
    panic!(
        "job did not finish: {}",
        tool.call(call(workspace, json!({"action":"status","id":id})))
            .output
    );
}

#[test]
fn output_paging_does_not_skip_a_cut_line() {
    let (text, used, cut) = window_head_bytes(b"a\nb\nc\n", 2);
    assert!(cut);
    assert_eq!(text, "a\nb\n");
    assert_eq!(used, 4);
    assert_eq!(&b"a\nb\nc\n"[used..], b"c\n");
    let (text, used, cut) = window_head_bytes(b"a\nb\n", 2);
    assert!(!cut);
    assert_eq!(text, "a\nb\n");
    assert_eq!(used, 4);
}

#[test]
fn output_paging_counts_raw_bytes_for_invalid_utf8() {
    let raw = b"\xff\nb\n";
    let (text, used, cut) = window_head_bytes(raw, 1);
    assert!(cut);
    assert_eq!(used, 2);
    assert_eq!(&raw[used..], b"b\n");
    // The rendering may contain a replacement character; the offset still
    // names the raw byte after the line, so the next page starts at `b`.
    assert!(text.contains('\u{fffd}'));
}

#[test]
fn a_job_runs_under_the_same_enforcer_as_shell() {
    struct Counting(Arc<AtomicUsize>);
    impl h_agent_exec::Sandbox for Counting {
        fn name(&self) -> &str {
            "counting"
        }
        fn apply(&self, _command: &mut std::process::Command) -> h_agent_core::Result<()> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    let dir = scratch("sandbox");
    let applies = Arc::new(AtomicUsize::new(0));
    let sandbox: Arc<dyn h_agent_exec::Sandbox> = Arc::new(Counting(Arc::clone(&applies)));
    let tool = JobTool::new(Limits::default(), Some(sandbox));
    let started = tool.call(call(
        &dir,
        json!({"action":"start","command":"echo sandboxed"}),
    ));
    assert!(!started.is_error, "{}", started.output);
    let id = started
        .meta
        .get("id")
        .and_then(Value::as_str)
        .expect("id")
        .to_string();
    wait_for(&tool, &dir, &id);
    assert_eq!(
        applies.load(Ordering::SeqCst),
        1,
        "the job child must be submitted to the enforcer exactly once"
    );
}

#[test]
fn starts_observes_and_reports_a_job() {
    let dir = scratch("run");
    let tool = JobTool::new(Limits::default(), None);
    let started = tool.call(call(
        &dir,
        json!({"action":"start","command":"echo agent-job-ok","description":"echo"}),
    ));
    assert!(!started.is_error, "{}", started.output);
    let id = started
        .meta
        .get("id")
        .and_then(Value::as_str)
        .expect("id")
        .to_string();
    wait_for(&tool, &dir, &id);
    let output = tool.call(call(&dir, json!({"action":"output","id":id})));
    assert!(!output.is_error, "{}", output.output);
    assert!(output.output.contains("agent-job-ok"), "{}", output.output);
    let listed = tool.call(call(&dir, json!({"action":"list"})));
    assert!(!listed.is_error);
    assert!(listed.output.contains(&id), "{}", listed.output);
    let record = run_store(&dir)
        .load(&id)
        .expect("load run record")
        .expect("process job has a unified run record");
    assert_eq!(record.kind, "process");
    assert_eq!(record.status, RunStatus::Completed);
    assert_eq!(record.result.expect("result")["jobStatus"], json!("exited"));
}

#[test]
fn a_dead_daemon_does_not_keep_a_running_manifest_alive() {
    let dir = scratch("dead-daemon");
    let jobs = jobs_dir(&dir);
    fs::create_dir_all(&jobs).expect("jobs dir");
    let id = "j-dead-owner";
    let manifest = JobManifest {
        version: manifest_version(),
        id: id.into(),
        command: "echo ghost".into(),
        description: String::new(),
        started_unix_ms: now_unix_ms(),
        finished_unix_ms: None,
        status: "running".into(),
        exit_code: None,
        error: None,
        timeout_ms: 0,
        rerun_of: None,
    };
    fs::write(
        jobs.join(format!("{id}.json")),
        serde_json::to_vec(&manifest).expect("manifest"),
    )
    .expect("write manifest");
    let daemon = DaemonManifest {
        version: manifest_version(),
        pid: u32::MAX,
        workspace: canonical_workspace(&dir).to_string_lossy().into_owned(),
        sandbox: "none".into(),
        policy: JobDaemonPolicy::default(),
        started_unix_ms: now_unix_ms(),
        heartbeat_unix_ms: now_unix_ms(),
    };
    fs::write(
        daemon_manifest_path(&dir),
        serde_json::to_vec(&daemon).expect("daemon"),
    )
    .expect("write daemon");

    let tool = JobTool::new(Limits::default(), None);
    let listed = tool.call(call(&dir, json!({"action":"list"})));
    assert!(!listed.is_error, "{}", listed.output);
    assert!(
        listed.output.contains("orphaned"),
        "a dead pid must not keep running: {}",
        listed.output
    );
    let record = run_store(&dir)
        .load(id)
        .expect("load run record")
        .expect("discovered job is mirrored into the run store");
    assert_eq!(record.status, RunStatus::Orphaned);
}

#[test]
fn daemon_status_distinguishes_missing_dead_stale_and_active() {
    let dir = scratch("daemon-status");
    assert_eq!(job_daemon_status(&dir).state, "missing");
    let jobs = jobs_dir(&dir);
    fs::create_dir_all(&jobs).expect("jobs dir");
    let pid = std::process::id();
    let write = |pid: u32, heartbeat: u64, sandbox: &str| {
        let manifest = DaemonManifest {
            version: manifest_version(),
            pid,
            workspace: canonical_workspace(&dir).to_string_lossy().into_owned(),
            sandbox: sandbox.into(),
            policy: JobDaemonPolicy {
                mode: sandbox.into(),
                ..JobDaemonPolicy::default()
            },
            started_unix_ms: heartbeat,
            heartbeat_unix_ms: heartbeat,
        };
        fs::write(
            daemon_manifest_path(&dir),
            serde_json::to_vec(&manifest).expect("manifest"),
        )
        .expect("write manifest");
    };
    write(pid, now_unix_ms().saturating_sub(60_000), "workspace-write");
    let stale = job_daemon_status(&dir);
    assert_eq!(stale.state, "stale");
    assert_eq!(stale.pid, Some(pid));
    assert_eq!(stale.sandbox.as_deref(), Some("workspace-write"));

    write(u32::MAX, now_unix_ms(), "workspace-write");
    assert_eq!(job_daemon_status(&dir).state, "dead");

    write(pid, now_unix_ms(), "read-only");
    assert_eq!(job_daemon_status(&dir).state, "active");

    fs::write(daemon_manifest_path(&dir), b"{not json").expect("broken manifest");
    let unreadable = job_daemon_status(&dir);
    assert_eq!(unreadable.state, "unreadable");
    assert!(unreadable
        .detail
        .as_deref()
        .is_some_and(|detail| detail.contains("unreadable daemon manifest")));

    write_daemon_manifest(
        &dir,
        pid,
        "windows-job-object+appcontainer",
        &JobDaemonPolicy {
            mode: "workspace-write".into(),
            ..JobDaemonPolicy::default()
        },
        now_unix_ms(),
    )
    .expect("atomic manifest write");
    let active = job_daemon_status(&dir);
    assert_eq!(active.state, "active");
    assert_eq!(
        active.sandbox.as_deref(),
        Some("windows-job-object+appcontainer")
    );
    assert_eq!(
        active.policy.as_ref().map(|policy| policy.mode.as_str()),
        Some("workspace-write")
    );
    let leftovers: Vec<_> = fs::read_dir(&jobs)
        .expect("jobs dir")
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp."))
        .collect();
    assert!(
        leftovers.is_empty(),
        "atomic manifest writes must not leave temporary files"
    );
}

#[test]
fn adoption_requires_the_same_backend_and_enforced_policy() {
    struct PolicySandbox {
        mode: &'static str,
        extra_write: Vec<String>,
    }
    impl h_agent_exec::Sandbox for PolicySandbox {
        fn name(&self) -> &str {
            "same-backend"
        }
        fn policy(&self) -> h_agent_exec::SandboxPolicy {
            h_agent_exec::SandboxPolicy {
                mode: self.mode.into(),
                workspace: String::new(),
                extra_write: self.extra_write.clone(),
                allow_net: false,
            }
        }
        fn apply(&self, _command: &mut std::process::Command) -> h_agent_core::Result<()> {
            Ok(())
        }
    }

    let dir = scratch("policy-match");
    fs::create_dir_all(jobs_dir(&dir)).expect("jobs dir");
    let now = now_unix_ms();
    let manifest = DaemonManifest {
        version: manifest_version(),
        pid: std::process::id(),
        workspace: canonical_workspace(&dir).to_string_lossy().into_owned(),
        sandbox: "same-backend".into(),
        policy: JobDaemonPolicy {
            mode: "workspace-write".into(),
            extra_write: Vec::new(),
            allow_net: false,
        },
        started_unix_ms: now,
        heartbeat_unix_ms: now,
    };
    fs::write(
        daemon_manifest_path(&dir),
        serde_json::to_vec(&manifest).expect("manifest"),
    )
    .expect("write manifest");

    let tool = |mode: &'static str, extra_write: Vec<String>| {
        JobTool::new(
            Limits::default(),
            Some(Arc::new(PolicySandbox { mode, extra_write })),
        )
    };
    assert!(
        tool("read-only", Vec::new())
            .manager
            .active_daemon(&dir)
            .is_none(),
        "a read-only tool set must not adopt a workspace-write daemon"
    );
    assert!(
        tool("workspace-write", vec!["/tmp/extra".into()])
            .manager
            .active_daemon(&dir)
            .is_none(),
        "different writable grants must not be adopted"
    );
    assert!(
        tool("workspace-write", Vec::new())
            .manager
            .active_daemon(&dir)
            .is_some(),
        "a matching backend and policy is adopted"
    );
}

#[test]
fn a_second_daemon_refuses_while_the_pid_is_alive_even_with_a_stale_heartbeat() {
    let dir = scratch("stale-refuse");
    fs::create_dir_all(jobs_dir(&dir)).expect("jobs dir");
    let heartbeat = now_unix_ms().saturating_sub(60_000);
    let manifest = DaemonManifest {
        version: manifest_version(),
        pid: std::process::id(),
        workspace: canonical_workspace(&dir).to_string_lossy().into_owned(),
        sandbox: "none".into(),
        policy: JobDaemonPolicy::default(),
        started_unix_ms: heartbeat,
        heartbeat_unix_ms: heartbeat,
    };
    fs::write(
        daemon_manifest_path(&dir),
        serde_json::to_vec(&manifest).expect("manifest"),
    )
    .expect("write manifest");
    let mut log = Vec::new();
    let err = serve_daemon(&dir, None, Arc::new(AtomicBool::new(false)), &mut log)
        .expect_err("a live pid must not be duplicated");
    assert!(err.contains("heartbeat is stale"), "{err}");
    assert!(err.contains("refusing to start a second daemon"), "{err}");
    assert_eq!(job_daemon_status(&dir).state, "stale");

    fs::write(daemon_manifest_path(&dir), b"{not json").expect("broken manifest");
    let err = serve_daemon(&dir, None, Arc::new(AtomicBool::new(false)), &mut log)
        .expect_err("an unreadable manifest must fail closed");
    assert!(err.contains("refusing to start a second daemon"), "{err}");
}

#[test]
fn stop_asks_the_daemon_and_waits_for_it_to_publish_the_stop() {
    let dir = scratch("daemon-stop");
    let stop = Arc::new(AtomicBool::new(false));
    let daemon_stop = Arc::clone(&stop);
    let daemon_dir = dir.clone();
    let daemon = thread::spawn(move || {
        let mut log = Vec::new();
        let result = serve_daemon(&daemon_dir, None, daemon_stop, &mut log);
        (result, log)
    });
    for _ in 0..50 {
        if daemon_active(&dir).is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(daemon_active(&dir).is_some(), "daemon did not start");

    let outcome = stop_daemon(&dir, Duration::from_secs(3));
    assert!(outcome.is_ok(), "{outcome:?}");
    assert!(
        !daemon_manifest_path(&dir).exists(),
        "a stopped daemon must remove its manifest"
    );
    let (result, log) = daemon.join().expect("daemon thread");
    assert!(result.is_ok(), "{result:?}");
    let text = String::from_utf8_lossy(&log);
    assert!(text.contains("stop requested"), "{text}");
    assert!(text.contains("h-agent job daemon: stopped"), "{text}");
}

#[test]
fn a_new_daemon_discards_requests_targeted_at_an_earlier_instance() {
    let dir = scratch("daemon-stale-request");
    let requests = requests_dir(&dir);
    fs::create_dir_all(&requests).expect("requests dir");
    // Same pid on purpose (an in-process host or a reused pid): the start
    // timestamp is what proves this request belongs to another instance.
    write_daemon_request(
        &dir,
        &DaemonRequest {
            version: manifest_version(),
            action: "start".into(),
            id: "jstale".into(),
            command: "echo stale".into(),
            description: "must not run".into(),
            timeout_ms: 0,
            requested_unix_ms: 1,
            target_pid: std::process::id(),
            target_started_unix_ms: 1,
            rerun_of: None,
        },
    )
    .expect("stale start request");
    write_daemon_request(
        &dir,
        &DaemonRequest {
            version: manifest_version(),
            action: "stop".into(),
            id: String::new(),
            command: String::new(),
            description: String::new(),
            timeout_ms: 0,
            requested_unix_ms: 1,
            target_pid: std::process::id(),
            target_started_unix_ms: 1,
            rerun_of: None,
        },
    )
    .expect("stale stop request");
    // Pre-binding requests without target fields must also fail closed.
    fs::write(
        requests.join("req-legacy.json"),
        r#"{"version":1,"action":"stop","id":"","command":"","description":"","timeoutMs":0,"requestedUnixMs":1}"#,
    )
    .expect("legacy stop request");

    let stop = Arc::new(AtomicBool::new(false));
    let daemon_stop = Arc::clone(&stop);
    let daemon_dir = dir.clone();
    let daemon = thread::spawn(move || {
        let mut log = Vec::new();
        let result = serve_daemon(&daemon_dir, None, daemon_stop, &mut log);
        (result, log)
    });
    for _ in 0..100 {
        if daemon_active(&dir).is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(daemon_active(&dir).is_some(), "daemon did not start");

    let mut emptied = false;
    for _ in 0..150 {
        let remaining = fs::read_dir(&requests)
            .map(|entries| entries.flatten().count())
            .unwrap_or(0);
        if remaining == 0 {
            emptied = true;
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(emptied, "stale requests were not removed");
    assert!(
        daemon_active(&dir).is_some(),
        "a stop request for an earlier daemon must not stop this one"
    );
    assert!(
        !jobs_dir(&dir).join("jstale.json").exists(),
        "a start request for an earlier daemon must not create a job"
    );

    let outcome = stop_daemon(&dir, Duration::from_secs(3));
    assert!(outcome.is_ok(), "{outcome:?}");
    let (result, log) = daemon.join().expect("daemon thread");
    assert!(result.is_ok(), "{result:?}");
    let text = String::from_utf8_lossy(&log);
    assert_eq!(
        text.matches("discarding request").count(),
        3,
        "three stale requests should be discarded: {text}"
    );
}

#[test]
fn a_daemon_owned_job_survives_the_tool_that_started_it() {
    let dir = scratch("daemon");
    let stop = Arc::new(AtomicBool::new(false));
    let daemon_stop = Arc::clone(&stop);
    let daemon_dir = dir.clone();
    let daemon = thread::spawn(move || {
        let mut log = Vec::new();
        let result = serve_daemon(&daemon_dir, None, daemon_stop, &mut log);
        (result, log)
    });
    for _ in 0..50 {
        if daemon_active(&dir).is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(daemon_active(&dir).is_some(), "daemon did not start");

    let first = JobTool::new(Limits::default(), None);
    let started = first.call(call(
        &dir,
        json!({"action":"start","command":"echo daemon-owned"}),
    ));
    assert!(!started.is_error, "{}", started.output);
    assert_eq!(
        started.meta.get("daemon").and_then(Value::as_bool),
        Some(true),
        "{}",
        started.output
    );
    let id = started
        .meta
        .get("id")
        .and_then(Value::as_str)
        .expect("id")
        .to_string();
    drop(first);

    // A fresh tool is a new "harness process" for this purpose: it has no
    // handle, but the daemon's manifest is still live, so status is not
    // downgraded to orphaned.
    let second = JobTool::new(Limits::default(), None);
    let mut saw_exit = false;
    // The daemon is a real process; under a loaded `cargo test --workspace`
    // two seconds is not always enough for it to publish the exit. Keep the
    // wait bounded, but leave room for the machine to be busy.
    for _ in 0..250 {
        let status = second.call(call(&dir, json!({"action":"status","id":id})));
        assert!(!status.is_error, "{}", status.output);
        if status.output.contains(": exited") {
            saw_exit = true;
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(saw_exit, "daemon job did not report an exit");
    assert!(
        second
            .call(call(&dir, json!({"action":"list"})))
            .output
            .contains("daemon-owned"),
        "the log is still readable through a later tool"
    );

    stop.store(true, Ordering::Relaxed);
    let (result, log) = daemon.join().expect("daemon thread");
    assert!(result.is_ok(), "{result:?}");
    assert!(
        String::from_utf8_lossy(&log).contains("h-agent job daemon: stopped"),
        "{}",
        String::from_utf8_lossy(&log)
    );
}

#[test]
fn a_live_daemon_does_not_turn_an_older_running_manifest_into_its_own_job() {
    let dir = scratch("daemon-stale-manifest");
    let jobs = jobs_dir(&dir);
    fs::create_dir_all(&jobs).expect("jobs dir");
    // A manifest left by a dead owner that still says `running`. The new
    // daemon has no handle for it, so treating it as running would make
    // `kill` ask the daemon to kill a job it does not own.
    let manifest = json!({
        "id": "stale-job",
        "command": "echo stale",
        "startedUnixMs": 1,
        "status": "running",
        "timeoutMs": 0,
    });
    fs::write(
        jobs.join("stale-job.json"),
        serde_json::to_vec(&manifest).expect("encode manifest"),
    )
    .expect("write manifest");
    fs::write(jobs.join("stale-job.log"), "old output\n").expect("write log");

    let stop = Arc::new(AtomicBool::new(false));
    let daemon_stop = Arc::clone(&stop);
    let daemon_dir = dir.clone();
    let daemon = thread::spawn(move || {
        let mut log = Vec::new();
        let result = serve_daemon(&daemon_dir, None, daemon_stop, &mut log);
        (result, log)
    });
    for _ in 0..50 {
        if daemon_active(&dir).is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(daemon_active(&dir).is_some(), "daemon did not start");

    let tool = JobTool::new(Limits::default(), None);
    let status = tool.call(call(&dir, json!({"action":"status","id":"stale-job"})));
    assert!(!status.is_error, "{}", status.output);
    assert!(
        status.output.contains(": orphaned"),
        "a running manifest with no live owner must stay orphaned even when a daemon exists: {}",
        status.output
    );
    let killed = tool.call(call(&dir, json!({"action":"kill","id":"stale-job"})));
    assert!(!killed.is_error, "{}", killed.output);
    assert!(
        killed.output.contains("already orphaned"),
        "{}",
        killed.output
    );
    thread::sleep(Duration::from_millis(300));
    assert!(
        fs::read_dir(requests_dir(&dir))
            .map(|entries| entries.flatten().count())
            .unwrap_or(0)
            == 0,
        "an orphaned job must not submit a kill request to the daemon"
    );

    // Rerunning the orphaned manifest through a live daemon creates a new
    // daemon-owned job and carries the lineage through the request file.
    let rerun = tool.call(call(&dir, json!({"action":"rerun","id":"stale-job"})));
    assert!(!rerun.is_error, "{}", rerun.output);
    assert_eq!(
        rerun.meta.get("rerunOf").and_then(Value::as_str),
        Some("stale-job"),
        "{}",
        rerun.output
    );
    let new_id = rerun
        .meta
        .get("id")
        .and_then(Value::as_str)
        .expect("rerun id")
        .to_string();
    assert_ne!(new_id, "stale-job");
    wait_for(&tool, &dir, &new_id);
    let new_manifest: Value = serde_json::from_slice(
        &fs::read(jobs.join(format!("{new_id}.json"))).expect("new manifest"),
    )
    .expect("decode new manifest");
    assert_eq!(new_manifest["rerunOf"], "stale-job");
    assert_eq!(new_manifest["status"], "exited");

    stop.store(true, Ordering::Relaxed);
    let (result, log) = daemon.join().expect("daemon thread");
    assert!(result.is_ok(), "{result:?}");
    assert!(
        String::from_utf8_lossy(&log).contains("h-agent job daemon: stopped"),
        "{}",
        String::from_utf8_lossy(&log)
    );
}

#[test]
fn an_orphaned_job_can_be_rerun_as_a_new_job_without_rewriting_the_old_one() {
    let dir = scratch("rerun");
    let jobs = jobs_dir(&dir);
    fs::create_dir_all(&jobs).expect("jobs dir");
    let old_manifest = json!({
        "id": "first",
        "command": "echo rerun-ok",
        "description": "retry",
        "startedUnixMs": 1,
        "status": "running",
        "timeoutMs": 0,
    });
    let old_bytes = serde_json::to_vec(&old_manifest).expect("encode manifest");
    fs::write(jobs.join("first.json"), &old_bytes).expect("write manifest");
    fs::write(jobs.join("first.log"), "old output\n").expect("write log");

    let tool = JobTool::new(Limits::default(), None);
    let rerun = tool.call(call(&dir, json!({"action":"rerun","id":"first"})));
    assert!(!rerun.is_error, "{}", rerun.output);
    assert_eq!(
        rerun.meta.get("rerunOf").and_then(Value::as_str),
        Some("first"),
        "{}",
        rerun.output
    );
    assert!(
        rerun.output.contains("old manifest and log are kept"),
        "{}",
        rerun.output
    );
    let new_id = rerun
        .meta
        .get("id")
        .and_then(Value::as_str)
        .expect("new id")
        .to_string();
    assert_ne!(
        new_id, "first",
        "a rerun is a new job, not an in-place resume"
    );
    wait_for(&tool, &dir, &new_id);
    let output = tool.call(call(&dir, json!({"action":"output","id":new_id})));
    assert!(output.output.contains("rerun-ok"), "{}", output.output);

    // The source manifest and log are history and must not be rewritten by
    // a rerun.
    assert_eq!(
        fs::read(jobs.join("first.json")).expect("old manifest"),
        old_bytes
    );
    assert_eq!(
        fs::read_to_string(jobs.join("first.log")).expect("old log"),
        "old output\n"
    );
    let old_status = tool.call(call(&dir, json!({"action":"status","id":"first"})));
    assert!(
        old_status.output.contains(": orphaned"),
        "{}",
        old_status.output
    );

    let new_manifest: Value = serde_json::from_slice(
        &fs::read(jobs.join(format!("{new_id}.json"))).expect("new manifest"),
    )
    .expect("decode new manifest");
    assert_eq!(new_manifest["rerunOf"], "first");
}

#[test]
fn a_running_job_cannot_be_rerun_until_it_is_stopped() {
    let dir = scratch("rerun-running");
    let tool = JobTool::new(Limits::default(), None);
    let command = sleep_command("powershell");
    let started = tool.call(call(
        &dir,
        json!({"action":"start","command":command,"timeout_ms":60000}),
    ));
    assert!(!started.is_error, "{}", started.output);
    let id = started
        .meta
        .get("id")
        .and_then(Value::as_str)
        .expect("id")
        .to_string();
    let rerun = tool.call(call(&dir, json!({"action":"rerun","id":id})));
    assert!(rerun.is_error, "{}", rerun.output);
    assert!(rerun.output.contains("still running"), "{}", rerun.output);
    let killed = tool.call(call(&dir, json!({"action":"kill","id":id})));
    assert!(!killed.is_error, "{}", killed.output);
    let mut stopped = false;
    for _ in 0..250 {
        let status = tool.call(call(&dir, json!({"action":"status","id":id})));
        if status.output.contains(": killed") {
            stopped = true;
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(stopped, "the running test job did not stop");
}

#[test]
fn a_later_process_can_ask_the_daemon_to_kill_a_job() {
    let dir = scratch("daemon-kill");
    let stop = Arc::new(AtomicBool::new(false));
    let daemon_stop = Arc::clone(&stop);
    let daemon_dir = dir.clone();
    let daemon = thread::spawn(move || {
        let mut log = Vec::new();
        let result = serve_daemon(&daemon_dir, None, daemon_stop, &mut log);
        (result, log)
    });
    for _ in 0..50 {
        if daemon_active(&dir).is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(daemon_active(&dir).is_some(), "daemon did not start");

    // Use the shell already on PATH; `ping` lives in System32 and this
    // harness may run with a PATH that intentionally omits it. The point
    // is a child that stays alive long enough to be killed.
    let command = sleep_command("pwsh");
    let first = JobTool::new(Limits::default(), None);
    let started = first.call(call(
        &dir,
        json!({"action":"start","command":command,"timeout_ms":60000}),
    ));
    assert!(!started.is_error, "{}", started.output);
    let id = started
        .meta
        .get("id")
        .and_then(Value::as_str)
        .expect("id")
        .to_string();
    drop(first);

    let second = JobTool::new(Limits::default(), None);
    let killed = second.call(call(&dir, json!({"action":"kill","id":id})));
    assert!(!killed.is_error, "{}", killed.output);
    assert_eq!(
        killed.meta.get("daemon").and_then(Value::as_bool),
        Some(true)
    );
    let mut saw_kill = false;
    // The daemon polls, then asks the runner to stop a real `ping`/`sleep`
    // child. On a loaded machine the publish can outlast three seconds, so
    // wait up to ten before calling it missing.
    for _ in 0..500 {
        let status = second.call(call(&dir, json!({"action":"status","id":id})));
        assert!(!status.is_error, "{}", status.output);
        if status.output.contains(": killed") {
            saw_kill = true;
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(saw_kill, "daemon did not record the kill");

    stop.store(true, Ordering::Relaxed);
    let (result, _) = daemon.join().expect("daemon thread");
    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn kill_is_observable_and_does_not_claim_instant_death() {
    let dir = scratch("kill");
    let tool = JobTool::new(Limits::default(), None);
    let started = tool.call(call(
        &dir,
        json!({"action":"start","command":"echo start","description":"echo"}),
    ));
    let id = started
        .meta
        .get("id")
        .and_then(Value::as_str)
        .expect("id")
        .to_string();
    // The echo may already be done; killing a finished job reports that
    // rather than inventing a running process.
    let killed = tool.call(call(&dir, json!({"action":"kill","id":id})));
    assert!(!killed.is_error, "{}", killed.output);
    assert!(killed.output.contains("kill requested") || killed.output.contains("already"));
}

#[test]
fn another_instance_cancels_a_running_job_through_the_run_record() {
    let dir = scratch("cross-cancel");
    let command = sleep_command("pwsh");
    let first = JobTool::new(Limits::default(), None);
    let started = first.call(call(
        &dir,
        json!({"action":"start","command":command,"timeout_ms":60000}),
    ));
    assert!(!started.is_error, "{}", started.output);
    let id = started
        .meta
        .get("id")
        .and_then(Value::as_str)
        .expect("id")
        .to_string();

    let second = JobTool::new(Limits::default(), None);
    let observed = second.call(call(&dir, json!({"action":"status","id":id})));
    assert!(!observed.is_error, "{}", observed.output);
    assert!(observed.output.contains(": running"), "{}", observed.output);
    let live = run_store(&dir).load(&id).expect("load").expect("record");
    assert_eq!(live.status, RunStatus::Running);
    assert_eq!(live.owner_pid, Some(std::process::id()));

    let killed = second.call(call(&dir, json!({"action":"kill","id":id})));
    assert!(!killed.is_error, "{}", killed.output);
    assert_eq!(
        killed.meta.get("status").and_then(Value::as_str),
        Some("killing")
    );

    let mut saw_kill = false;
    for _ in 0..500 {
        let status = first.call(call(&dir, json!({"action":"status","id":id})));
        assert!(!status.is_error, "{}", status.output);
        if status.output.contains(": killed") {
            saw_kill = true;
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(
        saw_kill,
        "owner process did not observe the cancellation request"
    );
    let record = run_store(&dir).load(&id).expect("load").expect("record");
    assert_eq!(record.status, RunStatus::Cancelled);
}

#[test]
fn runs_lists_process_and_workflow_records_with_filters() {
    let dir = scratch("runs");
    let tool = JobTool::new(Limits::default(), None);
    let started = tool.call(call(
        &dir,
        json!({"action":"start","command":"echo done","description":"echo"}),
    ));
    assert!(!started.is_error, "{}", started.output);
    let mut workflow = RunRecord::new("wf-test", "workflow", "audit");
    workflow.status = RunStatus::Completed;
    workflow.finished_at = Some(h_agent_core::now_millis());
    run_store(&dir).save(&workflow).expect("save workflow run");

    let all = tool.call(call(&dir, json!({"action":"runs"})));
    assert!(!all.is_error, "{}", all.output);
    assert_eq!(
        all.meta.get("count").and_then(Value::as_u64),
        Some(2),
        "{}",
        all.output
    );
    let workflows = tool.call(call(
        &dir,
        json!({"action":"runs","kind":"workflow","status":"completed"}),
    ));
    assert!(!workflows.is_error, "{}", workflows.output);
    assert_eq!(workflows.meta.get("count").and_then(Value::as_u64), Some(1));
    assert!(workflows.output.contains("wf-test"), "{}", workflows.output);
    let missing = tool.call(call(&dir, json!({"action":"runs","kind":"ghost"})));
    assert_eq!(missing.meta.get("count").and_then(Value::as_u64), Some(0));
}

#[test]
fn empty_command_is_refused_before_anything_starts() {
    let dir = scratch("args");
    let tool = JobTool::new(Limits::default(), None);
    let started = tool.call(call(&dir, json!({"action":"start","command":"   "})));
    assert!(started.is_error);
    assert_eq!(started.code, ERR_BAD_ARGS);
}

#[test]
fn a_log_past_the_cap_keeps_the_newest_bytes_and_counts_the_rest() {
    let dir = scratch("dropped");
    let jobs = dir.join(".h-agent").join("jobs");
    fs::create_dir_all(&jobs).expect("jobs dir");
    let extra = 4321usize;
    // The head and the tail are distinguishable, so "kept the newest" is a
    // claim the test can check instead of a comment.
    let mut body = vec![b'h'; MAX_LOG_BYTES];
    body.extend(vec![b't'; extra]);
    let log = jobs.join("jbig.log");
    fs::write(&log, &body).expect("log");
    fs::write(
        jobs.join("jbig.json"),
        serde_json::to_vec(&json!({
            "version": 1,
            "id": "jbig",
            "command": "yes",
            "description": "writes forever",
            "startedUnixMs": 1,
            "status": "exited",
            "timeoutMs": 0
        }))
        .expect("manifest json"),
    )
    .expect("manifest");

    let tool = JobTool::new(Limits::default(), None);
    let shown = tool.call(call(&dir, json!({"action":"output","id":"jbig"})));
    assert!(!shown.is_error, "{}", shown.output);
    assert!(
        shown
            .output
            .contains("the first 4321 byte(s) fell off the front"),
        "a window that starts late has to say why: {}",
        shown.output
    );
    // An offset below the front is clamped, and the caller is told so rather
    // than being handed a silently different window.
    assert_eq!(
        shown.meta.get("from").and_then(Value::as_u64),
        Some(extra as u64)
    );
    assert_eq!(
        shown.meta.get("dropped").and_then(Value::as_u64),
        Some(extra as u64)
    );
    assert_eq!(
        shown.meta.get("kept").and_then(Value::as_u64),
        Some(MAX_LOG_BYTES as u64)
    );
    let kept = fs::read(&log).expect("rotated log");
    assert_eq!(
        kept.len(),
        MAX_LOG_BYTES,
        "the file is the tail, not the head"
    );
    assert!(
        kept[kept.len() - extra..].iter().all(|byte| *byte == b't'),
        "the newest bytes are the ones that survive"
    );
    assert_eq!(
        shown.meta.get("logDropped").and_then(Value::as_u64),
        Some(extra as u64)
    );
    let status = tool.call(call(&dir, json!({"action":"status","id":"jbig"})));
    assert!(!status.is_error, "{}", status.output);
    assert!(
        status.output.contains("4321 byte(s) fell off the front"),
        "{}",
        status.output
    );
}

#[test]
fn rotating_a_log_under_the_cap_changes_nothing() {
    let dir = scratch("rotate");
    let path = dir.join("small.log");
    fs::write(&path, b"hello").expect("log");
    let mut file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .expect("open");
    assert_eq!(rotate_log(&mut file, 8).expect("rotate"), 5);
    assert_eq!(fs::read(&path).expect("read"), b"hello");
}

#[test]
fn a_manifest_from_an_earlier_process_is_orphaned_not_running() {
    let dir = scratch("recover");
    let jobs = dir.join(".h-agent").join("jobs");
    fs::create_dir_all(&jobs).expect("jobs dir");
    fs::write(jobs.join("jold.log"), b"old output\n").expect("log");
    fs::write(
        jobs.join("jold.json"),
        serde_json::to_vec(&json!({
            "version": 1,
            "id": "jold",
            "command": "sleep 100",
            "description": "old",
            "startedUnixMs": 1,
            "status": "running",
            "timeoutMs": 0
        }))
        .expect("manifest json"),
    )
    .expect("manifest");

    let tool = JobTool::new(Limits::default(), None);
    let listed = tool.call(call(&dir, json!({"action":"list"})));
    assert!(!listed.is_error, "{}", listed.output);
    assert!(listed.output.contains("orphaned"), "{}", listed.output);
    assert!(
        !listed.output.contains("\"status\":\"running\""),
        "{}",
        listed.output
    );

    let output = tool.call(call(&dir, json!({"action":"output","id":"jold"})));
    assert!(!output.is_error, "{}", output.output);
    assert!(output.output.contains("old output"), "{}", output.output);
    assert!(output.output.contains("orphaned"), "{}", output.output);
}

#[test]
fn a_keyed_start_replays_its_job_instead_of_starting_another() {
    let dir = scratch("receipt-replay");
    let tool =
        JobTool::new(Limits::default(), None).with_receipts(dir.join("receipts"), "test-session");
    let args = json!({
        "action":"start",
        "command":"echo one",
        "idempotencyKey":"start-once"
    });
    let first = tool.call(call(&dir, args.clone()));
    assert!(!first.is_error, "{}", first.output);
    let first_id = first
        .meta
        .get("id")
        .and_then(Value::as_str)
        .unwrap()
        .to_string();
    assert_eq!(first.meta.get("idempotentReplay"), Some(&json!(false)));

    let replay = tool.call(call(&dir, args));
    assert!(!replay.is_error, "{}", replay.output);
    assert_eq!(
        replay.meta.get("id").and_then(Value::as_str),
        Some(first_id.as_str())
    );
    assert_eq!(replay.meta.get("idempotentReplay"), Some(&json!(true)));

    let manifests = fs::read_dir(dir.join(".h-agent").join("jobs"))
        .expect("jobs dir")
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().extension().and_then(|ext| ext.to_str()) == Some("json"))
        .count();
    assert_eq!(manifests, 1, "a replay must not write a second manifest");
}

#[test]
fn a_started_job_receipt_refuses_to_start_again() {
    let dir = scratch("receipt-started");
    let receipts = Receipts::for_session(dir.join("receipts"), "test-session");
    let claim = receipts
        .begin(
            &dir.to_string_lossy(),
            "start-once",
            "job:none:0",
            "echo one",
        )
        .expect("claim");
    assert!(matches!(claim, Lookup::Fresh(_)));
    // Dropping the claim leaves `started` on disk, as a crash would.

    let tool =
        JobTool::new(Limits::default(), None).with_receipts(dir.join("receipts"), "test-session");
    let refused = tool.call(call(
        &dir,
        json!({
            "action":"start",
            "command":"echo one",
            "idempotencyKey":"start-once"
        }),
    ));
    assert!(refused.is_error, "{}", refused.output);
    assert_eq!(refused.code, receipt::CODE_AMBIGUOUS);
    assert!(
        !dir.join(".h-agent").join("jobs").exists(),
        "nothing may start under an ambiguous key"
    );
}

#[test]
fn a_key_reused_for_another_job_is_a_conflict() {
    let dir = scratch("receipt-conflict");
    let tool =
        JobTool::new(Limits::default(), None).with_receipts(dir.join("receipts"), "test-session");
    let first = tool.call(call(
        &dir,
        json!({
            "action":"start",
            "command":"echo one",
            "idempotencyKey":"same-key"
        }),
    ));
    assert!(!first.is_error, "{}", first.output);
    let second = tool.call(call(
        &dir,
        json!({
            "action":"start",
            "command":"echo two",
            "idempotencyKey":"same-key"
        }),
    ));
    assert!(second.is_error, "{}", second.output);
    assert_eq!(second.code, receipt::CODE_CONFLICT);
    let manifests = fs::read_dir(dir.join(".h-agent").join("jobs"))
        .expect("jobs dir")
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().extension().and_then(|ext| ext.to_str()) == Some("json"))
        .count();
    assert_eq!(manifests, 1, "the conflict must not start a second job");
}

#[test]
fn a_job_key_without_a_receipt_store_is_refused() {
    let dir = scratch("receipt-missing");
    let tool = JobTool::new(Limits::default(), None);
    let refused = tool.call(call(
        &dir,
        json!({
            "action":"start",
            "command":"echo one",
            "idempotencyKey":"start-once"
        }),
    ));
    assert!(refused.is_error, "{}", refused.output);
    assert_eq!(refused.code, receipt::CODE_UNAVAILABLE);
    assert!(!dir.join(".h-agent").join("jobs").exists());
}

#[test]
fn the_job_key_is_advertised_only_with_receipts() {
    let dir = scratch("receipt-spec");
    let bare = JobTool::new(Limits::default(), None);
    assert!(bare.spec().schema["properties"]["idempotencyKey"].is_null());
    assert!(!bare.spec().description.contains("Idempotency:"));

    let keyed =
        JobTool::new(Limits::default(), None).with_receipts(dir.join("receipts"), "test-session");
    assert!(keyed.spec().schema["properties"]["idempotencyKey"].is_object());
    assert!(keyed.spec().description.contains("Idempotency:"));
}

#[test]
fn a_job_key_on_another_action_is_refused() {
    let dir = scratch("receipt-action");
    let tool =
        JobTool::new(Limits::default(), None).with_receipts(dir.join("receipts"), "test-session");
    let refused = tool.call(call(
        &dir,
        json!({"action":"list","idempotencyKey":"start-once"}),
    ));
    assert!(refused.is_error, "{}", refused.output);
    assert_eq!(refused.code, ERR_BAD_ARGS);
}

fn write_test_manifest(dir: &Path, id: &str, status: &str) {
    let manifest = JobManifest {
        version: manifest_version(),
        id: id.to_string(),
        command: format!("echo {id}"),
        description: String::new(),
        started_unix_ms: 1,
        finished_unix_ms: (status != "running").then_some(2),
        status: status.to_string(),
        exit_code: None,
        error: None,
        timeout_ms: 0,
        rerun_of: None,
    };
    fs::write(
        dir.join(format!("{id}.json")),
        serde_json::to_vec_pretty(&manifest).expect("encode manifest"),
    )
    .expect("write manifest");
    fs::write(dir.join(format!("{id}.log")), format!("{id} output\n")).expect("write log");
}

#[test]
fn prune_reaps_terminal_and_orphaned_jobs_but_keeps_live_owners() {
    let workspace = scratch("prune-jobs");
    let jobs = jobs_dir(&workspace);
    let requests = requests_dir(&workspace);
    fs::create_dir_all(&requests).expect("requests dir");
    write_test_manifest(&jobs, "done", "exited");
    write_test_manifest(&jobs, "orphan", "running");
    write_test_manifest(&jobs, "live", "running");
    fs::write(jobs.join("bad.json"), b"not json").expect("bad manifest");
    fs::write(requests.join("req-1.json"), b"{}").expect("request");
    fs::write(requests.join("req-2.tmp"), b"{}").expect("request temp");
    fs::write(requests.join("keep.txt"), b"note").expect("unrelated file");

    let store = run_store(&workspace);
    let mut done = RunRecord::new("done", "process", "done");
    done.settle(RunStatus::Completed, None, None);
    store.save(&done).expect("save terminal run");
    let mut live = RunRecord::new("live", "process", "live");
    live.owner_pid = Some(std::process::id());
    live.renew_lease(h_agent_run::DEFAULT_LEASE_MS);
    store.save(&live).expect("save live run");

    let report = prune_jobs(&workspace).expect("prune");
    assert_eq!(report.pruned, vec!["done", "orphan"]);
    assert_eq!(report.skipped_live, vec!["live"]);
    assert_eq!(report.skipped_unreadable, vec!["bad"]);
    assert_eq!(report.requests_removed, 2);
    assert_eq!(report.run_records_removed, 1);
    for id in ["done", "orphan"] {
        assert!(!jobs.join(format!("{id}.json")).exists());
        assert!(!jobs.join(format!("{id}.log")).exists());
    }
    assert!(jobs.join("live.json").is_file());
    assert!(jobs.join("live.log").is_file());
    assert!(jobs.join("bad.json").is_file());
    assert!(requests.join("keep.txt").is_file());
    assert!(store.load("done").unwrap().is_none());
    assert_eq!(
        store.load("live").unwrap().unwrap().status,
        RunStatus::Running
    );
    let _ = fs::remove_dir_all(&workspace);
}

#[test]
fn prune_refuses_while_a_daemon_pid_is_alive() {
    let workspace = scratch("prune-daemon");
    fs::create_dir_all(jobs_dir(&workspace)).expect("jobs dir");
    write_daemon_manifest(
        &workspace,
        std::process::id(),
        "none",
        &JobDaemonPolicy::default(),
        now_unix_ms(),
    )
    .expect("daemon manifest");
    write_test_manifest(&jobs_dir(&workspace), "done", "exited");
    let error = prune_jobs(&workspace).expect_err("daemon must block prune");
    assert!(error.contains("still alive"), "{error}");
    assert!(jobs_dir(&workspace).join("done.json").is_file());
    let _ = fs::remove_dir_all(&workspace);
}
