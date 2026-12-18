use super::*;
use h_agent_tool::Call as ToolCall;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_store() -> (Arc<Store>, PathBuf) {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "agent-chat-test-{nanos}-{}.jsonl",
        std::process::id()
    ));
    let store = Arc::new(Store::open(&path, h_agent_session::Options::default()).unwrap());
    (store, path)
}

/// The habit brief counts a turn over two minutes as long, so the turn has
/// to say that out loud while it is still running. The landing notice is
/// one-shot and pending heartbeats between the checkpoint and it must not
/// swallow the tick that would have carried it.
#[test]
fn turn_budget_says_when_it_reaches_the_long_turn_threshold() {
    let mut budget = TurnBudget::new();
    assert!(budget.poll(15_000).is_some());
    let (notice, _) = budget.poll(60_000).expect("60s is the checkpoint");
    assert!(matches!(notice, BudgetNotice::Checkpoint));
    assert!(!budget.landed());

    let (notice, line) = budget.poll(119_999).expect("the tick before 120s");
    assert!(matches!(notice, BudgetNotice::Heartbeat), "{line}");

    let (notice, line) = budget.poll(120_000).expect("120s is the landing notice");
    assert!(matches!(notice, BudgetNotice::Landing));
    assert!(line.contains("LANDING"), "{line}");
    assert!(line.contains("elapsed=120s"), "{line}");
    assert!(line.contains(">= 120s"), "{line}");
    assert!(budget.landed());

    // One-shot: a later tick is an ordinary heartbeat again.
    let (notice, line) = budget.poll(135_000).expect("heartbeats continue");
    assert!(matches!(notice, BudgetNotice::Heartbeat), "{line}");
}

#[test]
fn turn_budget_names_the_step_tool_and_the_sixty_second_checkpoint() {
    let payload = json!({"tool": "fs_edit"});
    let view = h_agent_agent::EventView::new(&EventType::TOOL_CALL, 3, 2, Some(&payload));
    let mut budget = TurnBudget::new();
    budget.observe(&view);

    assert!(
        budget.poll(14_999).is_none(),
        "no notice before the first tick"
    );
    let (notice, line) = budget.poll(15_000).expect("15s is the first heartbeat");
    assert!(matches!(notice, BudgetNotice::Heartbeat));
    assert!(line.contains("elapsed=15s"), "{line}");
    assert!(line.contains("turn=3 step=2 tool=fs_edit"), "{line}");

    let (notice, line) = budget.poll(60_000).expect("60s is the checkpoint");
    assert!(matches!(notice, BudgetNotice::Checkpoint));
    assert!(line.contains("CHECKPOINT"), "{line}");
    assert!(line.contains("land the work"), "{line}");
    assert!(budget.checkpointed());

    // A result clears the tool; the next heartbeat must not pretend the
    // edit is still running.
    let result = json!({"tool": "fs_edit"});
    let view = h_agent_agent::EventView::new(&EventType::TOOL_RESULT, 3, 2, Some(&result));
    budget.observe(&view);
    let (_, line) = budget
        .poll(75_000)
        .expect("heartbeats continue after the checkpoint");
    assert!(line.contains("tool=-"), "{line}");
}

#[test]
fn approval_answers_are_explicit_and_session_consent_is_narrow() {
    assert_eq!(parse_approval_answer("y"), ApprovalAnswer::Once);
    assert_eq!(parse_approval_answer("YES"), ApprovalAnswer::Once);
    assert_eq!(parse_approval_answer("a"), ApprovalAnswer::Session);
    assert_eq!(parse_approval_answer("n"), ApprovalAnswer::Deny);
    assert_eq!(parse_approval_answer(""), ApprovalAnswer::Deny);

    let request = ApprovalRequest {
        call: ToolCall::new("c1", "fs_edit", json!({"path": "src/main.rs"}), "C:/ws"),
        reason: "path is outside the workspace".to_string(),
        approval_id: String::new(),
    };
    let approver = PromptApprover::new();
    let key = PromptApprover::key(&request);
    assert!(!approver.remembered(&key));
    approver.remember(&key);
    assert!(approver.remembered(&key));
    assert!(!approver.remembered("fs_edit\u{0}src/other.rs"));
    assert!(denial_substitute(&request, "src/main.rs").contains("workspace-relative path"));
}

/// An approver that always fails with a specific message — no real provider.
struct FailingApprover(String);
impl Approver for FailingApprover {
    fn approve(&self, _req: ApprovalRequest) -> std::result::Result<bool, String> {
        Err(self.0.clone())
    }
}

/// The flag vocabulary is checked in two places: CHAT_VALUE_FLAGS decides
/// whether the next argument is a value, and the outer match decides whether
/// the name is known at all. Adding a value flag to only the first list made
/// --help advertise --workbench while every use of it answered "unknown flag
/// -workbench", so both spellings are pinned here.
#[test]
fn workbench_flag_parses_in_both_spellings() {
    let mut err = Vec::new();
    let spaced: Vec<String> = ["--workbench", "coding", "hi"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let opts = parse_chat_flags(&spaced, &mut err).expect("the spaced form parses");
    assert_eq!(opts.workbench, "coding");
    assert_eq!(opts.positionals, vec!["hi".to_string()]);

    let inline: Vec<String> = ["--workbench=writing", "hi"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let opts = parse_chat_flags(&inline, &mut err).expect("the inline form parses");
    assert_eq!(opts.workbench, "writing");
    assert!(
        err.is_empty(),
        "no diagnostics: {}",
        String::from_utf8_lossy(&err)
    );
}

#[test]
fn cache_flags_parse_without_consuming_the_prompt() {
    let mut err = Vec::new();
    let args: Vec<String> = ["--continue", "hi"].iter().map(|s| s.to_string()).collect();
    let opts = parse_chat_flags(&args, &mut err).expect("--continue parses");
    assert!(opts.continue_latest);
    assert!(!opts.cache_friendly);
    assert_eq!(opts.positionals, vec!["hi".to_string()]);

    let args: Vec<String> = ["--cache-friendly", "hi"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let opts = parse_chat_flags(&args, &mut err).expect("--cache-friendly parses");
    assert!(opts.cache_friendly);
    assert!(!opts.continue_latest);
    assert_eq!(opts.positionals, vec!["hi".to_string()]);
}

#[test]
fn max_steps_parses_as_a_value_flag_and_keeps_zero_explicit() {
    let mut err = Vec::new();
    let args: Vec<String> = ["--max-steps", "0", "hi"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let opts = parse_chat_flags(&args, &mut err).expect("--max-steps parses");
    assert_eq!(opts.max_steps, "0");
    assert_eq!(opts.positionals, vec!["hi".to_string()]);
    assert_eq!(parse_max_steps("0").expect("zero is allowed"), Some(0));
    assert_eq!(
        parse_max_steps("96").expect("a positive cap parses"),
        Some(96)
    );
    assert_eq!(parse_max_steps("").expect("absent keeps the default"), None);
}

#[test]
fn retry_last_reads_the_question_and_numbers_the_next_attempt() {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let base =
        std::env::temp_dir().join(format!("agent-retry-test-{nanos}-{}", std::process::id()));
    let sessions = base.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    let cfg = Config {
        data_dir: base.to_string_lossy().to_string(),
        ..Config::default()
    };
    let path = session_log_path(&cfg, "s1");
    let store = Store::open(&path, h_agent_session::Options::default()).unwrap();
    for event in [
        step_event(
            "s1",
            0,
            0,
            EventType::SESSION_START,
            json!({"workspace": "/w"}),
        ),
        step_event("s1", 1, 0, EventType::TURN_START, json!({"number": 1})),
        step_event(
            "s1",
            1,
            0,
            EventType::USER_MESSAGE,
            json!({"text": "build it"}),
        ),
        step_event(
            "s1",
            1,
            0,
            EventType::TURN_END,
            json!({"reason": "error", "steps": 1}),
        ),
    ] {
        store.append(&event).unwrap();
    }

    let mut err = Vec::new();
    let (text, attempt, retry_of) =
        retry_last_turn(&cfg, "s1", &mut err).expect("error turn is retryable");
    assert_eq!(text, "build it");
    assert_eq!(attempt, 2);
    assert_eq!(retry_of, 1);
    let notice = String::from_utf8_lossy(&err);
    assert!(notice.contains("retrying turn 1 as attempt 2"), "{notice}");
}

#[test]
fn retry_last_accepts_an_interrupted_turn() {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let base = std::env::temp_dir().join(format!(
        "agent-retry-interrupted-{nanos}-{}",
        std::process::id()
    ));
    let sessions = base.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    let cfg = Config {
        data_dir: base.to_string_lossy().to_string(),
        ..Config::default()
    };
    let path = session_log_path(&cfg, "s1");
    let store = Store::open(&path, h_agent_session::Options::default()).unwrap();
    for event in [
        step_event(
            "s1",
            0,
            0,
            EventType::SESSION_START,
            json!({"workspace": "/w"}),
        ),
        step_event("s1", 1, 0, EventType::TURN_START, json!({"number": 1})),
        step_event(
            "s1",
            1,
            0,
            EventType::USER_MESSAGE,
            json!({"text": "finish after the crash"}),
        ),
        step_event(
            "s1",
            1,
            0,
            EventType::TURN_END,
            json!({"reason": "interrupted", "steps": 2}),
        ),
    ] {
        store.append(&event).unwrap();
    }

    let mut err = Vec::new();
    let (text, attempt, retry_of) =
        retry_last_turn(&cfg, "s1", &mut err).expect("interrupted turn is retryable");
    assert_eq!(text, "finish after the crash");
    assert_eq!(attempt, 2);
    assert_eq!(retry_of, 1);
}

#[test]
fn continue_picks_the_newest_session_from_this_workspace() {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let base = std::env::temp_dir().join(format!(
        "agent-continue-test-{nanos}-{}",
        std::process::id()
    ));
    let sessions = base.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    let write = |id: &str, workspace: &str| {
        let body = json!({
            "type": "session/start",
            "payload": { "workspace": workspace }
        });
        std::fs::write(sessions.join(format!("{id}.jsonl")), format!("{body}\n")).unwrap();
    };
    let here = std::env::current_dir()
        .unwrap()
        .to_string_lossy()
        .to_string();
    let elsewhere = base.join("elsewhere").to_string_lossy().to_string();
    write("old-here", &here);
    std::thread::sleep(std::time::Duration::from_millis(20));
    write("other-tree", &elsewhere);
    std::thread::sleep(std::time::Duration::from_millis(20));
    write("new-here", &here);

    assert_eq!(
        latest_session_for_workspace(&base.to_string_lossy(), &here).as_deref(),
        Some("new-here")
    );
    assert_eq!(
        latest_session_for_workspace(&base.to_string_lossy(), &elsewhere).as_deref(),
        Some("other-tree")
    );
    assert!(latest_session_for_workspace(
        &base.to_string_lossy(),
        &base.join("missing").to_string_lossy()
    )
    .is_none());
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn the_last_request_context_wins_when_reading_backwards() {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "agent-cache-context-{nanos}-{}.jsonl",
        std::process::id()
    ));
    let first = json!({
        "type": "request/context",
        "payload": { "systemFingerprint": "old-system", "toolsFingerprint": "old-tools" }
    });
    let second = json!({
        "type": "request/context",
        "payload": { "systemFingerprint": "new-system", "toolsFingerprint": "new-tools" }
    });
    std::fs::write(&path, format!("{first}\n{second}\n")).unwrap();
    assert_eq!(
        last_request_context(&path),
        Some(("new-system".to_string(), "new-tools".to_string()))
    );
    let _ = std::fs::remove_file(path);
}

#[test]
fn ssh_flags_parse_and_resolve_only_in_full_access() {
    let mut err = Vec::new();
    let args: Vec<String> = ["--ssh", "deploy@host", "--ssh-workspace", "/srv/repo", "hi"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let opts = parse_chat_flags(&args, &mut err).expect("the pair parses");
    assert_eq!(opts.ssh, "deploy@host");
    assert_eq!(opts.ssh_workspace, "/srv/repo");
    let flags = crate::remote::Flags {
        target: &opts.ssh,
        workspace: &opts.ssh_workspace,
        port: opts.ssh_port,
        identity: &opts.ssh_identity,
    };
    let resolved =
        crate::remote::resolve(flags, SandboxMode::FullAccess).expect("full access accepts remote");
    assert_eq!(resolved.expect("remote").workspace(), "/srv/repo");
    let flags = crate::remote::Flags {
        target: &opts.ssh,
        workspace: &opts.ssh_workspace,
        port: opts.ssh_port,
        identity: &opts.ssh_identity,
    };
    assert!(
        crate::remote::resolve(flags, SandboxMode::WorkspaceWrite).is_err(),
        "workspace-write would overstate containment"
    );
}

#[test]
fn a_shared_tree_remains_the_default_when_ssh_fs_is_absent() {
    let mut err = Vec::new();
    let args: Vec<String> = ["--ssh", "deploy@host", "--ssh-workspace", "/srv/repo", "hi"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let opts = parse_chat_flags(&args, &mut err).expect("the pair parses");
    assert!(!opts.ssh_fs);
}

#[test]
fn ssh_fs_is_a_boolean_flag_next_to_the_remote_pair() {
    let mut err = Vec::new();
    let args: Vec<String> = [
        "--ssh",
        "deploy@host",
        "--ssh-workspace",
        "/srv/repo",
        "--ssh-fs",
        "hi",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let opts = parse_chat_flags(&args, &mut err).expect("the extended pair parses");
    assert!(opts.ssh_fs);
    assert_eq!(opts.positionals, vec!["hi".to_string()]);
}

#[test]
fn ssh_sandbox_is_a_boolean_flag_next_to_the_remote_pair() {
    let mut err = Vec::new();
    let args: Vec<String> = [
        "--ssh",
        "deploy@host",
        "--ssh-workspace",
        "/srv/repo",
        "--ssh-sandbox",
        "hi",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let opts = parse_chat_flags(&args, &mut err).expect("the extended pair parses");
    assert!(opts.ssh_sandbox);
    assert_eq!(opts.positionals, vec!["hi".to_string()]);
}

#[test]
fn ssh_port_and_identity_parse_and_need_the_target() {
    let mut err = Vec::new();
    let args: Vec<String> = [
        "--ssh",
        "deploy@host",
        "--ssh-workspace",
        "/srv/repo",
        "--ssh-port",
        "2222",
        "--ssh-identity",
        "/home/me/.ssh/id_ed25519",
        "hi",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let opts = parse_chat_flags(&args, &mut err).expect("the extended pair parses");
    assert_eq!(opts.ssh_port, Some(2222));
    assert_eq!(opts.ssh_identity, "/home/me/.ssh/id_ed25519");

    let mut err = Vec::new();
    let args: Vec<String> = ["--ssh-port", "2222", "hi"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let opts = parse_chat_flags(&args, &mut err).expect("parsing accepts a lone value");
    let flags = crate::remote::Flags {
        target: &opts.ssh,
        workspace: &opts.ssh_workspace,
        port: opts.ssh_port,
        identity: &opts.ssh_identity,
    };
    assert!(crate::remote::resolve(flags, SandboxMode::FullAccess).is_err());

    let mut err = Vec::new();
    let args: Vec<String> = ["--ssh-port", "0", "hi"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let code = parse_chat_flags(&args, &mut err).expect_err("zero is out of range");
    assert_eq!(code, EXIT_USAGE);
    assert!(String::from_utf8_lossy(&err).contains("--ssh-port"));
}

#[test]
fn a_workbench_typo_is_still_an_unknown_flag() {
    let mut err = Vec::new();
    let args: Vec<String> = ["--workbenches", "coding"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let code = parse_chat_flags(&args, &mut err).expect_err("a typo is not a flag");
    assert_eq!(code, EXIT_USAGE);
    assert!(String::from_utf8_lossy(&err).contains("unknown flag -workbenches"));
}

#[test]
fn turn_facts_reads_usage_approvals_and_no_approver_in_one_pass() {
    let (store, path) = temp_store();
    store
        .append(&step_event(
            "s-test",
            1,
            1,
            EventType::ASSISTANT_MESSAGE,
            json!({"text": "answer", "usage": {"inputTokens": 3, "outputTokens": 4}}),
        ))
        .unwrap();
    store
        .append(&step_event(
            "s-test",
            1,
            1,
            EventType::TOOL_CALL,
            json!({"callId": "c1", "tool": "fs_read", "args": {"path": "notes.md"}}),
        ))
        .unwrap();
    store
        .append(&step_event(
            "s-test",
            1,
            1,
            EventType::APPROVAL_REQUEST,
            json!({"approvalId": "a1", "callId": "c1", "tool": "fs_read", "target": "notes.md"}),
        ))
        .unwrap();
    store
        .append(&step_event(
            "s-test",
            1,
            1,
            EventType::APPROVAL_DECISION,
            json!({"approvalId": "a1", "decision": "allow"}),
        ))
        .unwrap();
    store
        .append(&step_event(
            "s-test",
            1,
            1,
            EventType::TOOL_RESULT,
            json!({"callId": "c1", "ok": false, "code": h_agent_tool::executor::CODE_NO_APPROVER}),
        ))
        .unwrap();
    store
        .append(&step_event(
            "s-test",
            1,
            1,
            EventType::ERROR,
            json!({
                "message": "h-agent: turn exceeded 3 steps",
                "code": "max_steps",
                "retryable": false,
                "category": "terminal",
                "nextAction": "split the task"
            }),
        ))
        .unwrap();
    // Another turn must not leak into this turn's facts.
    store
        .append(&step_event(
            "s-test",
            2,
            1,
            EventType::ASSISTANT_MESSAGE,
            json!({"text": "other", "usage": {"inputTokens": 100, "outputTokens": 200}}),
        ))
        .unwrap();

    let facts =
        h_agent_agent::turn_facts(store.as_ref(), 1, h_agent_tool::executor::CODE_NO_APPROVER);
    assert_eq!(facts.usage.input_tokens, 3);
    assert_eq!(facts.usage.output_tokens, 4);
    assert_eq!(facts.approvals.len(), 1);
    assert_eq!(facts.approvals[0].call_id, "c1");
    assert_eq!(facts.approvals[0].tool, "fs_read");
    assert_eq!(facts.approvals[0].decision, "allow");
    assert_eq!(facts.approvals[0].target, "notes.md");
    assert!(facts.ask_denied);
    let denied = facts
        .no_approver
        .expect("the refused call keeps its target");
    assert_eq!(denied.tool, "fs_read");
    assert_eq!(denied.target, "notes.md");
    assert_eq!(facts.errors.len(), 1, "the turn's error is classified");
    assert_eq!(facts.errors[0].category, "terminal");
    assert_eq!(facts.errors[0].code, "max_steps");

    store.close().unwrap();
    let _ = std::fs::remove_file(path);
}

#[test]
fn call_locator_finds_a_call_appended_after_it_was_built_and_reuses_the_cache() {
    let (store, _path) = temp_store();
    let log: Arc<dyn EventLog> = store.clone();
    let locator = CallLocator::new(Arc::clone(&log));

    store
        .append(&step_event(
            "s-test",
            4,
            2,
            EventType::TOOL_CALL,
            json!({"callId": "c-late", "name": "fs_read"}),
        ))
        .unwrap();
    assert_eq!(locator.locate("c-late"), (4, 2));

    store
        .append(&step_event(
            "s-test",
            5,
            1,
            EventType::TOOL_CALL,
            json!({"callId": "c-next", "name": "fs_write"}),
        ))
        .unwrap();
    assert_eq!(
        locator.locate("c-late"),
        (4, 2),
        "the earlier call is still answered after another row lands"
    );
    assert_eq!(locator.locate("c-next"), (5, 1));
}

#[test]
fn call_locator_prefers_the_newest_row_for_a_reused_call_id() {
    let (store, _path) = temp_store();
    let log: Arc<dyn EventLog> = store.clone();
    let locator = CallLocator::new(log);

    store
        .append(&step_event(
            "s-test",
            1,
            1,
            EventType::TOOL_CALL,
            json!({"callId": "dup", "name": "fs_read"}),
        ))
        .unwrap();
    assert_eq!(locator.locate("dup"), (1, 1));

    store
        .append(&step_event(
            "s-test",
            2,
            1,
            EventType::TOOL_CALL,
            json!({"callId": "dup", "name": "fs_write"}),
        ))
        .unwrap();
    assert_eq!(
        locator.locate("dup"),
        (2, 1),
        "a step may reuse an id; the approval belongs to the newest row"
    );
}

#[test]
fn call_locator_falls_back_when_the_call_predates_its_cursor() {
    let (store, _path) = temp_store();
    store
        .append(&step_event(
            "s-test",
            7,
            3,
            EventType::TOOL_CALL,
            json!({"callId": "c-old", "name": "fs_read"}),
        ))
        .unwrap();
    let log: Arc<dyn EventLog> = store.clone();
    let locator = CallLocator::new(log);
    assert_eq!(locator.locate("c-old"), (7, 3));
}

/// A cancelled/timed-out/error ask is an audit fact with its own decidedBy;
/// it must never reuse the approver's name. This pins lead decision m00378.
#[test]
fn browser_approval_requests_carry_the_host_deadline() {
    let (store, _path) = temp_store();
    let log: Arc<dyn EventLog> = store.clone();
    let approver = RecordingApprover::new(
        Arc::clone(&log),
        "s-test".to_string(),
        Arc::new(FailingApprover(
            "cancelled: operator stopped the ask".to_string(),
        )),
        "web",
        true,
    )
    .with_timeout_ms(30_000);
    let request = ApprovalRequest {
        call: ToolCall::new(
            "call-timed",
            "shell",
            json!({"cmd": "echo hi"}),
            "D:/workspace",
        ),
        reason: "need to run".to_string(),
        approval_id: String::new(),
    };
    let _ = approver.approve(request);
    let events = store.read_all().unwrap();
    let asks: Vec<_> = events
        .iter()
        .filter(|e| e.typ == EventType::APPROVAL_REQUEST.as_str())
        .collect();
    assert_eq!(asks.len(), 1);
    let payload = asks[0].payload.as_ref().unwrap();
    assert_eq!(
        payload.get("timeoutMs").and_then(Value::as_u64),
        Some(30_000)
    );

    // Without the builder the key is absent, not null: older requests and CLI
    // prompt approvals must keep the exact shape readers already parse.
    let plain = RecordingApprover::new(
        Arc::clone(&log),
        "s-test".to_string(),
        Arc::new(FailingApprover("nope".to_string())),
        "prompt",
        false,
    );
    let plain_request = ApprovalRequest {
        call: ToolCall::new(
            "call-plain",
            "shell",
            json!({"cmd": "echo hi"}),
            "D:/workspace",
        ),
        reason: "need to run".to_string(),
        approval_id: String::new(),
    };
    let _ = plain.approve(plain_request);
    let events = store.read_all().unwrap();
    let plain_ask = events
        .iter()
        .rfind(|e| e.typ == EventType::APPROVAL_REQUEST.as_str())
        .expect("plain request row");
    let payload = plain_ask.payload.as_ref().unwrap();
    assert!(payload.get("timeoutMs").is_none());
}

#[test]
fn cancelled_ask_records_decided_by_cancelled() {
    let (store, _path) = temp_store();
    let log: Arc<dyn EventLog> = store.clone();
    let approver = RecordingApprover::new(
        Arc::clone(&log),
        "s-test".to_string(),
        Arc::new(FailingApprover(
            "cancelled: operator stopped the ask".to_string(),
        )),
        "web",
        false,
    );
    let request = ApprovalRequest {
        call: ToolCall::new("call-1", "fs_read", json!({}), "D:/workspace"),
        reason: "need to read".to_string(),
        approval_id: String::new(),
    };
    // The wrapper records the audit lines and propagates the inner error.
    let answer = approver.approve(request);
    assert_eq!(
        answer,
        Err("cancelled: operator stopped the ask".to_string())
    );

    let events = store.read_all().unwrap();
    let decisions: Vec<_> = events
        .iter()
        .filter(|e| e.typ == EventType::APPROVAL_DECISION.as_str())
        .collect();
    assert_eq!(decisions.len(), 1, "exactly one decision line");
    let payload = decisions[0].payload.as_ref().unwrap();
    assert_eq!(
        payload.get("decidedBy").and_then(|v| v.as_str()),
        Some("cancelled")
    );
    assert_eq!(
        payload.get("decision").and_then(|v| v.as_str()),
        Some("deny")
    );
    assert_eq!(
        payload.get("callId").and_then(|v| v.as_str()),
        Some("call-1")
    );
    let requests: Vec<_> = events
        .iter()
        .filter(|e| e.typ == EventType::APPROVAL_REQUEST.as_str())
        .collect();
    assert_eq!(requests.len(), 1, "request is durable before the ask");
    assert_eq!(
        requests[0]
            .payload
            .as_ref()
            .unwrap()
            .get("approvalId")
            .and_then(|v| v.as_str()),
        payload.get("approvalId").and_then(|v| v.as_str()),
        "request and decision share one id"
    );
}

#[test]
fn timeout_and_generic_errors_get_distinct_decided_by() {
    assert_eq!(
        decided_by_for_error("timeout: no decision in 600s"),
        "timeout"
    );
    assert_eq!(decided_by_for_error("context deadline exceeded"), "timeout");
    assert_eq!(decided_by_for_error("error: broken pipe"), "error");
}

#[test]
fn bare_prompt_detection() {
    // Contract §2.5: only a single bare ascii word is a mistyped command.
    assert!(!is_prompt_invocation(&["frobnicate".into()]));
    assert!(!is_prompt_invocation(&["summarize".into()]));
    // Anything with whitespace, non-ascii, or a flag is a prompt.
    assert!(is_prompt_invocation(&["explain this code".into()]));
    assert!(is_prompt_invocation(&["你好".into()]));
    assert!(is_prompt_invocation(&["--model".into(), "x".into()]));
    assert!(!is_prompt_invocation(&[]));
}
