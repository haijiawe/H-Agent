//! Structured delegation: the child finishes by CALLING `structured_output`,
//! and the parent reads the submitted object back out of the child's own log.
//!
//! These tests use the same scripted provider and on-disk log as the rest of
//! the crate, because in this crate the log is the only truth: a "successful"
//! structured result must be provable from `tool/call` + `tool/result` records.

mod common;

use std::sync::Arc;

use common::*;
use h_agent_subagent::{Options, Runner, CODE_BAD_OUTPUT, STRUCTURED_OUTPUT_TOOL};
use h_agent_tool::Call;
use serde_json::{json, Value};

const FIXED_NOW_MS: i64 = 1_777_863_721_000;

fn result_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "name": { "type": "string" },
            "age": { "type": "integer" },
            "tags": { "type": "array", "items": { "type": "string" } }
        },
        "required": ["name", "tags"]
    })
}

fn make_runner(
    dir: &TempDir,
    provider: Arc<ScriptedProvider>,
    schema: Option<Value>,
) -> Arc<Runner> {
    let mut opt = Options::new(
        provider,
        dir.path(),
        dir.path().join("workspace").to_string_lossy().into_owned(),
        "test-model",
    );
    opt.now = Arc::new(|| FIXED_NOW_MS);
    opt.clock = Arc::new(|| FIXED_NOW_MS);
    opt.structured_schema = schema;
    Arc::new(Runner::new(opt).expect("runner"))
}

fn call_tool(runner: &Arc<Runner>, id: &str, args: Value) -> h_agent_tool::Result {
    runner.tool().call(Call::new(id, "subagent", args, ""))
}

/// The child calls `structured_output` with a valid object; the parent must
/// surface that object both in the tool result meta and, parsed, as the output.
#[test]
fn a_structured_submission_reaches_the_parent_as_an_object() {
    let dir = TempDir::new("structured-ok");
    let submitted = json!({"name": "ada", "age": 36, "tags": ["math", "code"]});
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::Deltas(vec![
            tool_delta(0, "tc-1", STRUCTURED_OUTPUT_TOOL, &submitted.to_string()),
            stop("tool_calls"),
        ]),
        // The loop always asks the model once more after a tool call.
        text_response("done"),
    ]));
    let runner = make_runner(&dir, provider.clone(), Some(result_schema()));

    let res = call_tool(&runner, "call-1", json!({"prompt": "produce a record"}));

    assert!(res.is_ok(), "structured result must be a success: {res:?}");
    assert_eq!(res.code, "");
    assert_eq!(res.meta["structured"], submitted);
    let parsed: Value = serde_json::from_str(&res.output).expect("output is JSON");
    assert_eq!(parsed, submitted);

    // The tool was advertised to the child, and the log records both the call
    // (with its args) and a successful result.
    let first_request = &provider.requests()[0];
    assert!(
        first_request
            .tools
            .iter()
            .any(|t| t.name == STRUCTURED_OUTPUT_TOOL),
        "the child must be offered structured_output: {:?}",
        first_request
            .tools
            .iter()
            .map(|t| &t.name)
            .collect::<Vec<_>>()
    );

    let id = child_ids(dir.path())
        .into_iter()
        .next()
        .expect("one child log");
    let events = read_events_at(&dir.sessions().join(format!("{id}.jsonl")));
    let call = first(&events, "tool/call").expect("tool/call");
    let call_payload = payload(call);
    assert_eq!(call_payload["tool"], json!(STRUCTURED_OUTPUT_TOOL));
    assert_eq!(call_payload["args"], submitted);
    let result = first(&events, "tool/result").expect("tool/result");
    assert_eq!(payload(result)["ok"], json!(true));
}

/// A schema was required but the child just answered in prose: the delegation
/// is a failure (`bad_output`), never a success carrying the text.
#[test]
fn a_missing_structured_submission_is_bad_output() {
    let dir = TempDir::new("structured-missing");
    let provider = Arc::new(ScriptedProvider::new(vec![text_response(
        "I would rather explain in prose",
    )]));
    let runner = make_runner(&dir, provider, Some(result_schema()));

    let res = call_tool(&runner, "call-1", json!({"prompt": "produce a record"}));

    assert!(!res.is_ok(), "missing submission must fail: {res:?}");
    assert_eq!(res.code, CODE_BAD_OUTPUT);
    assert!(
        !res.output.contains("prose"),
        "the prose must not be passed off as the structured result: {}",
        res.output
    );
}

/// The per-call `schema` argument overrides the runner default and is what the
/// child actually sees: a schema passed on the call must reach the child even
/// when the runner itself has none.
#[test]
fn a_per_call_schema_argument_reaches_the_child() {
    let dir = TempDir::new("structured-arg");
    let submitted = json!({"name": "grace", "tags": []});
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::Deltas(vec![
            tool_delta(0, "tc-1", STRUCTURED_OUTPUT_TOOL, &submitted.to_string()),
            stop("tool_calls"),
        ]),
        text_response("done"),
    ]));
    let runner = make_runner(&dir, provider.clone(), None);

    let res = call_tool(
        &runner,
        "call-1",
        json!({"prompt": "produce a record", "schema": result_schema()}),
    );

    assert!(res.is_ok(), "{res:?}");
    assert_eq!(res.meta["structured"], submitted);
    assert!(
        provider.requests()[0]
            .tools
            .iter()
            .any(|t| t.name == STRUCTURED_OUTPUT_TOOL),
        "a per-call schema must still register the terminal tool"
    );
}

/// `receipt: true` is the shortcut for the built-in handoff receipt: the child
/// is offered `structured_output` with the receipt schema, and the submitted
/// object comes back both in `meta.structured` and as the parsed output.
#[test]
fn receipt_true_uses_the_builtin_receipt_schema() {
    let dir = TempDir::new("receipt-shortcut");
    let receipt = json!({
        "answer": "顶层有 2 个目录和 1 个文件",
        "evidence": [{"file": "README.md", "line": 1, "note": "目录说明"}],
        "tried": [],
        "open": [],
        "next": "按目录顺序逐个读"
    });
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::Deltas(vec![
            tool_delta(0, "tc-1", STRUCTURED_OUTPUT_TOOL, &receipt.to_string()),
            stop("tool_calls"),
        ]),
        text_response("done"),
    ]));
    let runner = make_runner(&dir, provider.clone(), None);

    let res = call_tool(
        &runner,
        "call-1",
        json!({"prompt": "看看顶层", "receipt": true}),
    );

    assert!(
        res.is_ok(),
        "a submitted receipt must be a success: {res:?}"
    );
    assert_eq!(res.meta["structured"], receipt);
    let parsed: Value = serde_json::from_str(&res.output).expect("output is JSON");
    assert_eq!(parsed, receipt);
    let terminal = provider.requests()[0]
        .tools
        .iter()
        .find(|t| t.name == STRUCTURED_OUTPUT_TOOL)
        .expect("structured_output advertised")
        .clone();
    assert!(
        terminal.schema["required"] == json!(["answer"]),
        "the receipt schema requires `answer`: {}",
        terminal.schema
    );
    for field in ["answer", "evidence", "tried", "open", "next"] {
        assert!(
            terminal.schema["properties"].get(field).is_some(),
            "{field} missing from the receipt schema"
        );
    }
}

#[test]
fn receipt_and_schema_together_are_refused() {
    let dir = TempDir::new("receipt-schema-both");
    let provider = Arc::new(ScriptedProvider::new(vec![text_response("never runs")]));
    let runner = make_runner(&dir, provider.clone(), None);

    let res = call_tool(
        &runner,
        "call-1",
        json!({"prompt": "x", "receipt": true, "schema": result_schema()}),
    );

    assert_eq!(res.code, "bad_args", "{res:?}");
    assert!(res.output.contains("mutually exclusive"), "{}", res.output);
    assert!(provider.requests().is_empty(), "no model call may happen");
}

/// A `brief` is rendered under the prompt as the child's first user message:
/// task first, then the handoff sheet with only the sections that were filled.
#[test]
fn a_brief_is_rendered_into_the_child_first_message() {
    let dir = TempDir::new("brief-rendered");
    let provider = Arc::new(ScriptedProvider::new(vec![text_response("done")]));
    let runner = make_runner(&dir, provider.clone(), None);

    let res = call_tool(
        &runner,
        "call-1",
        json!({
            "prompt": "列出 demo-workspace 的顶层目录。",
            "brief": {
                "goal": "确认工作区顶层有哪些目录",
                "context": "父代理已经看过 Cargo.toml，没有额外的 workspace 成员。",
                "files": ["Cargo.toml", "crates/"],
                "constraints": ["只读，不要改任何文件"],
                "avoid": ["别再跑 cargo build"],
                "done": "给出顶层目录清单和依据文件"
            }
        }),
    );

    assert!(res.is_ok(), "{res:?}");
    let requests = provider.requests();
    assert_eq!(requests.len(), 1);
    let content = &requests[0].messages.last().unwrap().content;
    assert!(
        content.starts_with("列出 demo-workspace 的顶层目录。"),
        "{content}"
    );
    assert!(content.contains("**交接单（父代理附上）**"), "{content}");
    assert!(
        content.contains("**目标**：确认工作区顶层有哪些目录"),
        "{content}"
    );
    assert!(content.contains("父代理已经看过 Cargo.toml"), "{content}");
    assert!(content.contains("- `Cargo.toml`"), "{content}");
    assert!(content.contains("- 只读，不要改任何文件"), "{content}");
    assert!(content.contains("- 别再跑 cargo build"), "{content}");
    assert!(
        content.contains("**完成标准**：给出顶层目录清单和依据文件"),
        "{content}"
    );
}

/// An unknown brief field is refused before any model call begins.
#[test]
fn an_unknown_brief_field_is_bad_args_before_any_model_call() {
    let dir = TempDir::new("brief-unknown");
    let provider = Arc::new(ScriptedProvider::new(vec![text_response("never runs")]));
    let runner = make_runner(&dir, provider.clone(), None);

    let res = call_tool(
        &runner,
        "call-1",
        json!({"prompt": "x", "brief": {"goals": "typo"}}),
    );

    assert_eq!(res.code, "bad_args", "{res:?}");
    assert!(res.output.contains("goals"), "{}", res.output);
    assert!(provider.requests().is_empty(), "no model call may happen");
}

/// Without a brief the child's first message is exactly the prompt: the
/// handoff sheet is additive, never a second copy of the task.
#[test]
fn without_a_brief_the_prompt_is_sent_unchanged() {
    let dir = TempDir::new("brief-absent");
    let provider = Arc::new(ScriptedProvider::new(vec![text_response("done")]));
    let runner = make_runner(&dir, provider.clone(), None);

    let res = call_tool(&runner, "call-1", json!({"prompt": "just the task"}));

    assert!(res.is_ok(), "{res:?}");
    let requests = provider.requests();
    let content = &requests[0].messages.last().unwrap().content;
    assert_eq!(content, "just the task");
}

fn receipt(answer: &str) -> Value {
    json!({"answer": answer, "evidence": [], "tried": [], "open": [], "next": ""})
}

/// `tools: ["read-only"]` is the same preset the CLI's `--tools read-only`
/// accepts: it is expanded to the read-only set before it lands on the child's
/// descriptor, instead of being recorded as a tool literally named `read-only`
/// (which would match nothing and leave the child with no tools at all).
#[test]
fn the_read_only_tool_preset_expands_to_the_read_only_set() {
    let dir = TempDir::new("tools-preset");
    let provider = Arc::new(ScriptedProvider::new(vec![
        text_response("done"),
        text_response("done again"),
    ]));
    let runner = make_runner(&dir, provider, None);

    let res = call_tool(
        &runner,
        "call-1",
        json!({"prompt": "x", "tools": ["read-only"]}),
    );
    assert!(res.is_ok(), "{res:?}");
    let id = child_ids(dir.path()).into_iter().next().expect("child log");
    let events = read_events_at(&dir.sessions().join(format!("{id}.jsonl")));
    let descriptor = first(&events, "subagent/descriptor").expect("descriptor");
    let allow = payload(descriptor)["toolFilter"]["allow"].clone();
    let expect: Vec<Value> = h_agent_subagent::tools::READ_ONLY
        .iter()
        .map(|name| json!(name))
        .collect();
    assert_eq!(allow, Value::Array(expect));

    let res = call_tool(&runner, "call-2", json!({"prompt": "x", "tools": ["none"]}));
    assert!(res.is_ok(), "{res:?}");
    let ids = child_ids(dir.path());
    let second = ids
        .iter()
        .find(|other| other.as_str() != id)
        .expect("second child");
    let events = read_events_at(&dir.sessions().join(format!("{second}.jsonl")));
    let descriptor = first(&events, "subagent/descriptor").expect("descriptor");
    assert_eq!(payload(descriptor)["toolFilter"]["allow"], json!([]));
}

/// The result schema is part of the child, not of one call: a resumed turn of
/// a child created with `receipt: true` is still offered `structured_output`,
/// and the second turn's submission — not the first turn's — is what the
/// parent gets back.
#[test]
fn a_resumed_turn_keeps_the_receipt_contract_and_returns_this_turns_receipt() {
    let dir = TempDir::new("resume-receipt-kept");
    let first = receipt("第一轮的结论");
    let second = receipt("第二轮的结论");
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::Deltas(vec![
            tool_delta(0, "tc-1", STRUCTURED_OUTPUT_TOOL, &first.to_string()),
            stop("tool_calls"),
        ]),
        text_response("done"),
        Response::Deltas(vec![
            tool_delta(0, "tc-2", STRUCTURED_OUTPUT_TOOL, &second.to_string()),
            stop("tool_calls"),
        ]),
        text_response("done"),
    ]));
    let runner = make_runner(&dir, provider.clone(), None);

    let res1 = call_tool(
        &runner,
        "call-1",
        json!({"prompt": "第一轮", "continuable": true, "receipt": true}),
    );
    assert!(res1.is_ok(), "first turn must succeed: {res1:?}");
    assert_eq!(res1.meta["structured"], first);
    let id = res1.meta["sessionId"]
        .as_str()
        .expect("session id")
        .to_string();

    let res2 = call_tool(&runner, "call-2", json!({"prompt": "第二轮", "resume": id}));
    assert!(res2.is_ok(), "resumed turn must succeed: {res2:?}");
    assert_eq!(
        res2.meta["structured"], second,
        "the resumed turn's receipt must be returned, not the stale one"
    );
    // The receipt JSON comes first; the bracketed continuation line names the
    // session so the parent model can resume it without a second lookup.
    let expected = serde_json::to_string(&second).expect("json");
    assert!(res2.output.starts_with(&expected), "{}", res2.output);
    assert!(
        res2.output.ends_with(&format!("subagent resume={id}]")),
        "{}",
        res2.output
    );

    let requests = provider.requests();
    assert_eq!(requests.len(), 4);
    assert!(
        requests[2]
            .tools
            .iter()
            .any(|t| t.name == STRUCTURED_OUTPUT_TOOL),
        "the resumed turn must still be offered structured_output: {:?}",
        requests[2]
            .tools
            .iter()
            .map(|t| &t.name)
            .collect::<Vec<_>>()
    );
}

/// A resumed turn that answers in prose despite the child's receipt contract
/// is `bad_output`. The previous turn's receipt sits earlier in the same log and
/// must not be re-read and passed off as this turn's answer.
#[test]
fn a_resumed_turn_without_a_submission_is_bad_output_not_the_old_receipt() {
    let dir = TempDir::new("resume-receipt-stale");
    let first = receipt("上一轮的结论，绝不能被当成这一轮的回答");
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::Deltas(vec![
            tool_delta(0, "tc-1", STRUCTURED_OUTPUT_TOOL, &first.to_string()),
            stop("tool_calls"),
        ]),
        text_response("done"),
        text_response("这一轮只用文字回答，没有提交回执"),
    ]));
    let runner = make_runner(&dir, provider.clone(), None);

    let res1 = call_tool(
        &runner,
        "call-1",
        json!({"prompt": "第一轮", "continuable": true, "receipt": true}),
    );
    assert!(res1.is_ok(), "first turn must succeed: {res1:?}");
    let id = res1.meta["sessionId"]
        .as_str()
        .expect("session id")
        .to_string();

    let res2 = call_tool(&runner, "call-2", json!({"prompt": "第二轮", "resume": id}));
    assert!(!res2.is_ok(), "missing receipt must fail: {res2:?}");
    assert_eq!(res2.code, CODE_BAD_OUTPUT);
    assert!(
        !res2.output.contains("上一轮的结论"),
        "the stale receipt must never be returned as this turn's answer: {}",
        res2.output
    );
    assert!(res2.meta.get("structured").is_none(), "{:?}", res2.meta);
}

/// A runner whose parent log exists, so a background delegation has somewhere
/// to leave its settlement notice.
fn make_background_runner(
    dir: &TempDir,
    provider: Arc<ScriptedProvider>,
) -> (Arc<Runner>, std::path::PathBuf) {
    std::fs::create_dir_all(dir.sessions()).expect("sessions dir");
    let parent_log = dir.sessions().join("parent.jsonl");
    {
        let store =
            h_agent_session::Store::open(&parent_log, h_agent_session::Options::default())
                .expect("parent store");
        store
            .append(&h_agent_core::Event::new(
                "parent",
                h_agent_core::EventType::SESSION_START,
                Some(json!({"workspace": "w", "model": "test-model", "startedBy": "cli"})),
            ))
            .expect("append");
    }
    let mut opt = Options::new(
        provider,
        dir.path(),
        dir.path().join("workspace").to_string_lossy().into_owned(),
        "test-model",
    );
    opt.now = Arc::new(|| FIXED_NOW_MS);
    opt.clock = Arc::new(|| FIXED_NOW_MS);
    opt.parent_session_id = "parent".into();
    opt.parent_log = Some(parent_log.clone());
    (Arc::new(Runner::new(opt).expect("runner")), parent_log)
}

/// Poll the parent log's next-turn inbox until the settlement notice arrives.
fn wait_for_notice(parent_log: &std::path::Path) -> String {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        if let Ok(store) =
            h_agent_session::Store::open(parent_log, h_agent_session::Options::default())
        {
            let mut events = Vec::new();
            let _ = store.read_from(0, |ev| {
                events.push(ev.clone());
                Ok(())
            });
            let inbox = h_agent_agent::inbox::fold(&events);
            if let Some(msg) = inbox.next_turn.first() {
                return msg.text.clone();
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no settlement notice arrived"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// A background child can carry a receipt just like a foreground one: it is
/// offered `structured_output`, and the later settlement message quotes the
/// submitted receipt (plus the session id it already returned).
#[test]
fn a_background_child_with_a_receipt_carries_it_in_the_settlement_message() {
    let dir = TempDir::new("bg-receipt");
    let submitted = receipt("后台子代理的结论");
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::Deltas(vec![
            tool_delta(0, "tc-1", STRUCTURED_OUTPUT_TOOL, &submitted.to_string()),
            stop("tool_calls"),
        ]),
        text_response("done"),
    ]));
    let (runner, parent_log) = make_background_runner(&dir, provider.clone());

    let res = call_tool(
        &runner,
        "call-1",
        json!({"prompt": "后台做", "background": true, "receipt": true}),
    );
    assert!(
        res.is_ok(),
        "starting a background child with a receipt must succeed: {res:?}"
    );
    assert!(
        res.output.contains("structured result is required"),
        "the caller is told a receipt is due: {}",
        res.output
    );
    let id = res.meta["sessionId"]
        .as_str()
        .expect("session id")
        .to_string();
    let notice = wait_for_notice(&parent_log);
    assert!(
        provider.requests()[0]
            .tools
            .iter()
            .any(|t| t.name == STRUCTURED_OUTPUT_TOOL),
        "the background child must be offered structured_output"
    );
    assert!(notice.contains(&id), "the notice names the child: {notice}");
    assert!(
        notice.contains("Structured result: "),
        "the notice carries the receipt: {notice}"
    );
    assert!(notice.contains("后台子代理的结论"), "{notice}");
    assert!(!notice.contains("bad output"), "{notice}");
}

/// A background child that finishes in prose despite its receipt contract is
/// reported as bad output in the settlement message, not passed off as a
/// receipt and not silently dropped.
#[test]
fn a_background_child_that_skips_its_receipt_is_reported_as_bad_output() {
    let dir = TempDir::new("bg-receipt-missing");
    let provider = Arc::new(ScriptedProvider::new(vec![text_response(
        "后台做完了但没有交回执",
    )]));
    let (runner, parent_log) = make_background_runner(&dir, provider.clone());

    let res = call_tool(
        &runner,
        "call-1",
        json!({"prompt": "后台做", "background": true, "receipt": true}),
    );
    assert!(res.is_ok(), "the start itself succeeds: {res:?}");

    let notice = wait_for_notice(&parent_log);
    assert!(notice.contains("bad output"), "{notice}");
    assert!(
        notice.contains("without submitting the structured result"),
        "{notice}"
    );
    assert!(notice.contains("后台做完了但没有交回执"), "{notice}");
    assert!(!notice.contains("Structured result:"), "{notice}");
}
