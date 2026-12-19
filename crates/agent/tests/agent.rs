//! Public-surface tests for the one-turn loop. Every test drives a real
//! `h_agent_session::Store` on disk and reads it back, so history is exercised
//! through the same path a resumed session uses (I1).

mod common;

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use h_agent_agent::{
    inbox::{self, Inbox, Msg},
    Agent, EventLog, Hook, HookCall, HookOutcome, InboxCursor, Options, Target, ToolResult,
    ToolRunner, TURN_CANCELLED, TURN_COMPLETED, TURN_ERROR,
};
use h_agent_core::{Event, EventType, Result as CoreResult};
use h_agent_llm::{ContentPart, Delta, Message, ToolCall, ToolCallDelta, ToolSpec, Usage};
use serde_json::json;

use common::{
    canonical_stable, open_store, read_all, retryable_error, temp_log, EchoTool, Response,
    ScriptedProvider,
};

const MODEL: &str = "fake-model";
const SESSION: &str = "s_test";
const WORKSPACE: &str = "/work/h";
const SYSTEM: &str = "you are a test assistant";

fn fixed_clock() -> Arc<dyn Fn() -> i64 + Send + Sync> {
    Arc::new(|| 1_000)
}

/// A clock that advances on every read, so a test can tell the request start,
/// the first streamed delta, and the finished message apart.
fn ticking_clock(step: i64) -> Arc<dyn Fn() -> i64 + Send + Sync> {
    let now = Arc::new(AtomicI64::new(1_000));
    Arc::new(move || now.fetch_add(step, Ordering::SeqCst))
}

/// One step that emits a tool call and stops with `tool_calls`.
fn tool_call_step() -> Vec<Delta> {
    vec![
        Delta {
            tool_call: Some(ToolCallDelta {
                index: 0,
                id: "call_1".into(),
                name: "echo".into(),
                args_fragment: "{\"x\":1}".into(),
            }),
            ..Default::default()
        },
        Delta {
            stop_reason: Some("tool_calls".into()),
            ..Default::default()
        },
    ]
}

/// One step that emits a progress note and a tool call, then stops with
/// `tool_calls`. The narration is deliberately non-empty: `RunResult.last_text`
/// must not become the accumulated transcript.
fn narrated_tool_call_step(text: &str) -> Vec<Delta> {
    let mut deltas = vec![Delta {
        text: text.into(),
        ..Default::default()
    }];
    deltas.extend(tool_call_step());
    deltas
}

/// Final step: text, usage, and a normal stop.
fn final_step(text: &str) -> Vec<Delta> {
    vec![
        Delta {
            text: text.into(),
            ..Default::default()
        },
        Delta {
            usage: Some(Usage {
                input_tokens: 11,
                output_tokens: 3,
                ..Default::default()
            }),
            ..Default::default()
        },
        Delta {
            stop_reason: Some("stop".into()),
            ..Default::default()
        },
    ]
}

/// A step that calls `final_answer` with `answer` and stops for tool calls.
fn final_answer_step(answer: &str) -> Vec<Delta> {
    vec![
        Delta {
            tool_call: Some(ToolCallDelta {
                index: 0,
                id: "call_final".into(),
                name: "final_answer".into(),
                args_fragment: json!({"answer": answer}).to_string(),
            }),
            ..Default::default()
        },
        Delta {
            stop_reason: Some("tool_calls".into()),
            ..Default::default()
        },
    ]
}

/// A runner whose only tool behaves like `final_answer`: it returns the value
/// in `meta.finalAnswer` and asks the loop to conclude.
struct FinalAnswerEcho {
    calls: Mutex<Vec<ToolCall>>,
}

impl FinalAnswerEcho {
    fn new() -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
        }
    }
}

impl ToolRunner for FinalAnswerEcho {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "final_answer".into(),
            description: "End the turn with the answer".into(),
            schema: json!({"type": "object"}),
        }]
    }

    fn run(&self, call: ToolCall) -> CoreResult<ToolResult> {
        self.calls.lock().expect("calls lock").push(call);
        Ok(ToolResult {
            output: "42".into(),
            meta: Some(json!({"conclude": true, "finalAnswer": "42"})),
            ..Default::default()
        })
    }
}

/// Golden-byte stability for a two-step turn (tool call -> tool result -> text).
/// The clock is deterministic and ts/id are stripped before comparison.
#[test]
fn two_step_turn_golden_bytes() {
    let path = temp_log("golden-two-step");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::Deltas(tool_call_step()),
        Response::Deltas(final_step("done")),
    ]));
    let tools = Arc::new(EchoTool::new());
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    opt.tools = Some(tools.clone());
    opt.clock = fixed_clock();
    let agent = Agent::new(opt).expect("new agent");

    let (result, error) = agent.run("ping");
    assert!(error.is_none(), "turn failed: {:?}", error);
    assert_eq!(result.turn, 1);
    assert_eq!(result.steps, 2);
    assert_eq!(result.text, "done");
    assert_eq!(result.reason, TURN_COMPLETED);
    assert_eq!(tools.call_count(), 1);
    assert_eq!(provider.close_count(), 2);

    let events = read_all(&open_store(&path));
    let actual: String = events
        .iter()
        .map(canonical_stable)
        .collect::<Vec<_>>()
        .join("\n");
    let golden = include_str!("golden/two_step_turn.json");
    assert_eq!(
        actual.trim_end(),
        golden.trim_end(),
        "canonical event JSON drifted from golden.\nACTUAL:\n{}",
        actual
    );
}

/// Reasoning is a separate advisory channel: it reaches its hook before the
/// answer and never lands in `result.text`.
#[test]
fn streams_reasoning_before_the_answer() {
    let path = temp_log("reasoning-stream");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(vec![
        Delta {
            reasoning: "先查日志".into(),
            ..Default::default()
        },
        Delta {
            reasoning: "，再回答".into(),
            ..Default::default()
        },
        Delta {
            text: "答案".into(),
            ..Default::default()
        },
        Delta {
            stop_reason: Some("stop".into()),
            ..Default::default()
        },
    ])]));
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = Arc::clone(&seen);
    let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    opt.clock = fixed_clock();
    opt.on_reasoning = Some(Arc::new(move |_turn, _step, text| {
        sink.lock().expect("reasoning lock").push(text.to_string());
    }));
    let agent = Agent::new(opt).expect("new agent");

    let (result, error) = agent.run("看看日志");
    assert!(error.is_none(), "turn failed: {:?}", error);
    assert_eq!(result.text, "答案");
    assert_eq!(
        *seen.lock().expect("reasoning lock"),
        vec!["先查日志", "，再回答"]
    );
}

/// `text` keeps the whole transcript for partial rendering, but a caller that
/// scores an answer must read `last_text`: a narration step must not poison the
/// final answer (GAIA eval did exactly that before this field existed).
#[test]
fn last_text_is_only_the_final_assistant_message() {
    let path = temp_log("last-text");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::Deltas(narrated_tool_call_step("I'll check the file.")),
        Response::Deltas(final_step("42")),
    ]));
    let tools = Arc::new(EchoTool::new());
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    opt.tools = Some(tools.clone());
    opt.clock = fixed_clock();
    let agent = Agent::new(opt).expect("new agent");

    let (result, error) = agent.run("ping");
    assert!(error.is_none(), "turn failed: {:?}", error);
    assert_eq!(result.steps, 2);
    assert_eq!(result.text, "I'll check the file.42");
    assert_eq!(result.last_text, "42");
    assert_eq!(result.reason, TURN_COMPLETED);
}

/// A concluding tool is the only place an exact answer can come from; the last
/// assistant message is empty because the tool call ended the turn.
#[test]
fn final_answer_is_carried_outside_the_assistant_text() {
    let path = temp_log("final-answer");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(
        final_answer_step("42"),
    )]));
    let tools = Arc::new(FinalAnswerEcho::new());
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    opt.tools = Some(tools.clone());
    opt.clock = fixed_clock();
    let agent = Agent::new(opt).expect("new agent");

    let (result, error) = agent.run("answer");
    assert!(error.is_none(), "turn failed: {:?}", error);
    assert_eq!(result.steps, 1);
    assert_eq!(result.reason, TURN_COMPLETED);
    assert_eq!(result.final_answer.as_deref(), Some("42"));
    assert_eq!(
        result.last_text, "",
        "the tool call does not become narration"
    );
    assert_eq!(tools.calls.lock().expect("calls").len(), 1);
}

/// Near the end of a turn the model gets one budget note. It is request-only:
/// the durable history still has no such system message.
#[test]
fn a_budget_note_appears_once_in_the_last_five_steps() {
    let path = temp_log("budget-note");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::Deltas(tool_call_step()),
        Response::Deltas(final_step("done")),
    ]));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    opt.tools = Some(Arc::new(EchoTool::new()));
    opt.max_steps = 6;
    opt.clock = fixed_clock();
    let agent = Agent::new(opt).expect("new agent");

    let (_result, error) = agent.run("ping");
    assert!(error.is_none(), "turn failed: {:?}", error);
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    let first = requests[0]
        .messages
        .iter()
        .map(|message| message.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        first.contains("near its step limit") && first.contains("5 steps left"),
        "the first request must carry the budget note: {first}"
    );
    let second = requests[1]
        .messages
        .iter()
        .map(|message| message.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !second.contains("near its step limit"),
        "the note must not persist after the step it warned about: {second}"
    );
}

#[test]
fn a_small_step_budget_still_gets_one_budget_note() {
    // `remaining == 5` never happens when the whole turn has three steps; the
    // note must still arrive exactly once, on the first request.
    let path = temp_log("small-budget-note");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::Deltas(tool_call_step()),
        Response::Deltas(final_step("done")),
    ]));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    opt.tools = Some(Arc::new(EchoTool::new()));
    opt.max_steps = 3;
    opt.clock = fixed_clock();
    let agent = Agent::new(opt).expect("new agent");

    let (_result, error) = agent.run("ping");
    assert!(error.is_none(), "turn failed: {:?}", error);
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    let first = requests[0]
        .messages
        .iter()
        .map(|message| message.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        first.contains("near its step limit") && first.contains("2 steps left"),
        "a three-step turn must be warned at its start: {first}"
    );
    let second = requests[1]
        .messages
        .iter()
        .map(|message| message.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !second.contains("near its step limit"),
        "the note must not repeat after the warned step: {second}"
    );
}

/// Assert the exact event order for a plain one-step text turn.
#[test]
fn one_step_event_order_and_payloads() {
    let path = temp_log("event-order");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(vec![
        Delta {
            text: "pong".into(),
            ..Default::default()
        },
        Delta {
            text: "!".into(),
            ..Default::default()
        },
        Delta {
            stop_reason: Some("stop".into()),
            ..Default::default()
        },
        Delta {
            usage: Some(Usage {
                input_tokens: 11,
                output_tokens: 3,
                ..Default::default()
            }),
            ..Default::default()
        },
    ])]));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    opt.clock = fixed_clock();
    let agent = Agent::new(opt).expect("new agent");

    let (result, error) = agent.run("ping");
    assert!(error.is_none(), "turn failed: {:?}", error);
    assert_eq!(result.text, "pong!");
    assert_eq!(result.reason, TURN_COMPLETED);

    let events = read_all(&open_store(&path));
    let order: Vec<(&str, u32, u32)> = events
        .iter()
        .map(|e| (e.typ.as_str(), e.turn, e.step))
        .collect();
    assert_eq!(
        order,
        vec![
            ("session/start", 0, 0),
            ("agent/status", 0, 0),
            ("turn/start", 1, 0),
            ("user/message", 1, 0),
            ("step/start", 1, 1),
            // G1: the request is named before it goes out, so a reader can tell
            // why a fresh request existed without diffing message bodies.
            ("request/header", 1, 1),
            // H1: and what it carries, without repeating the prompt itself.
            ("request/context", 1, 1),
            ("llm/call", 1, 1),
            ("assistant/message", 1, 1),
            ("step/end", 1, 1),
            ("turn/end", 1, 0),
            ("agent/status", 0, 0),
        ],
        "event order / envelope turn / envelope step changed"
    );

    // Envelope step 1-based, payload index 0-based.
    let step_start = &events[4];
    assert_eq!(
        json!({"index": 0, "model": MODEL}),
        step_start.payload.clone().unwrap()
    );
    // usage payload has exactly the two nonzero members, camelCase.
    let reply = &events[8];
    let payload = reply.payload.as_ref().unwrap();
    assert_eq!(
        payload["usage"],
        json!({"inputTokens": 11, "outputTokens": 3})
    );
    assert_eq!(payload["stopReason"], json!("end_turn"));
}

/// An HTTP-created head has no system body; the loop records the prompt it
/// actually uses before the first request, and only once.
#[test]
fn http_start_without_system_gets_one_session_system_row() {
    let path = temp_log("http-system-row");
    let store = open_store(&path);
    // The HTTP layer writes session/start and the prompt before the resident
    // loop exists, so the head has no system body.
    {
        let ev = h_agent_core::Event::new(
            SESSION,
            h_agent_core::EventType::SESSION_START,
            Some(json!({
                "workspace": WORKSPACE,
                "model": MODEL,
                "startedBy": "api",
            })),
        );
        store.append(&ev).expect("append session/start");
        let mut ts = h_agent_core::Event::new(
            SESSION,
            h_agent_core::EventType::TURN_START,
            Some(json!({"number": 1})),
        );
        ts.turn = 1;
        store.append(&ts).expect("append turn/start");
        let mut um = h_agent_core::Event::new(
            SESSION,
            h_agent_core::EventType::USER_MESSAGE,
            Some(json!({"text": "already written"})),
        );
        um.turn = 1;
        store.append(&um).expect("append user/message");
    }
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(vec![
        Delta {
            text: "ok".into(),
            ..Default::default()
        },
        Delta {
            stop_reason: Some("stop".into()),
            ..Default::default()
        },
    ])]));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    opt.prompt_recorded = true;
    opt.clock = fixed_clock();
    let agent = Agent::new(opt).expect("new agent");

    let (result, error) = agent.run("already written");
    assert!(error.is_none(), "turn failed: {:?}", error);
    assert_eq!(result.text, "ok");

    let events = read_all(&open_store(&path));
    let system_rows: Vec<_> = events
        .iter()
        .filter(|e| e.typ == h_agent_core::EventType::SESSION_SYSTEM.as_str())
        .collect();
    assert_eq!(system_rows.len(), 1, "the prompt must be recorded once");
    let payload = system_rows[0].payload.as_ref().expect("payload");
    assert_eq!(payload.get("system").and_then(|v| v.as_str()), Some(SYSTEM));
    assert_eq!(
        payload.get("systemBytes").and_then(|v| v.as_u64()),
        Some(SYSTEM.len() as u64)
    );
    assert_eq!(
        payload.get("systemTruncated").and_then(|v| v.as_bool()),
        Some(false)
    );
}

/// A hook that rewrites the system block changes what `request/context`
/// fingerprints, while `session/system` keeps saying what was configured. Both
/// facts are true, and only the first describes the bytes on the wire — before
/// this, a hook-layer rewrite of the prefix left no trace in the drift count.
#[test]
fn a_hook_rewritten_system_moves_the_context_digest_but_not_the_session_one() {
    let path = temp_log("hook-system-digest");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(final_step(
        "done",
    ))]));
    let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    opt.clock = fixed_clock();
    opt.hooks.push(Hook::new("redactor", |call| match call {
        HookCall::PreStep { messages, .. } => {
            let mut next = messages.to_vec();
            next[0] = Message::system("you are a redacted assistant");
            Ok(HookOutcome::Messages(next))
        }
        _ => Ok(HookOutcome::Unchanged),
    }));
    let agent = Agent::new(opt).expect("new agent");

    let (_result, error) = agent.run("ping");
    assert!(error.is_none(), "turn failed: {:?}", error);

    let events = read_all(&open_store(&path));
    let context = events
        .iter()
        .find(|e| e.typ == "request/context")
        .and_then(|e| e.payload.as_ref())
        .expect("request/context payload");
    assert_eq!(
        context.get("systemBytes").and_then(|v| v.as_u64()),
        Some("you are a redacted assistant".len() as u64),
        "the row describes the block that was sent"
    );
    assert_eq!(
        context.get("systemFingerprint").and_then(|v| v.as_str()),
        Some(h_agent_core::fingerprint(b"you are a redacted assistant").as_str()),
        "the digest is taken from the request, not from the configuration"
    );
    assert_ne!(
        context.get("systemFingerprint").and_then(|v| v.as_str()),
        Some(h_agent_core::fingerprint(SYSTEM.as_bytes()).as_str()),
        "a rewritten system block must not look like the configured one"
    );
}

/// A per-run system override reaches the wire for that turn only; the next
/// ordinary turn still sends the configured prompt. The resident web host uses
/// this to rank memory against the current message without rebuilding the agent
/// or leaking one turn's ranking into the next.
#[test]
fn a_per_turn_system_override_does_not_change_the_next_turn() {
    let path = temp_log("per-turn-system");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::Deltas(final_step("first")),
        Response::Deltas(final_step("second")),
    ]));
    let provider_dyn: Arc<dyn h_agent_llm::Provider> = Arc::clone(&provider) as _;
    let mut opt = Options::new(provider_dyn, Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    opt.clock = fixed_clock();
    let agent = Agent::new(opt).expect("new agent");

    let (_result, error) = agent.run_with_system("ping", Some("memory ranked for ping"));
    assert!(error.is_none(), "turn failed: {:?}", error);
    let (_result, error) = agent.run("again");
    assert!(error.is_none(), "turn failed: {:?}", error);

    let requests = provider.requests();
    assert_eq!(
        requests[0].messages.first().map(|m| m.content.as_str()),
        Some("memory ranked for ping")
    );
    assert_eq!(
        requests[1].messages.first().map(|m| m.content.as_str()),
        Some(SYSTEM),
        "the override must not become the configured prompt"
    );
}

#[test]
fn a_retry_writes_the_attempt_before_the_answer() {
    let path = temp_log("retry-attempt");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(vec![
        Delta {
            text: "second try".into(),
            ..Default::default()
        },
        Delta {
            stop_reason: Some("stop".into()),
            ..Default::default()
        },
    ])]));
    let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    opt.turn_attempt = 2;
    opt.retry_of = 7;
    opt.clock = fixed_clock();
    let agent = Agent::new(opt).expect("new agent");
    let (result, error) = agent.run("try again");
    assert!(error.is_none(), "turn failed: {:?}", error);
    assert_eq!(result.turn, 1);

    let events = read_all(&open_store(&path));
    let start = events
        .iter()
        .find(|event| event.typ == h_agent_core::EventType::TURN_START.as_str())
        .expect("turn/start");
    let payload = start.payload.as_ref().expect("payload");
    assert_eq!(payload["attempt"], json!(2));
    assert_eq!(payload["retryOf"], json!(7));
}

/// PromptRecorded: when the HTTP layer already wrote turn/start and
/// user/message, the loop adopts the open turn and never writes the prompt a
/// second time.
#[test]
fn prompt_recorded_does_not_duplicate_prompt() {
    let path = temp_log("prompt-recorded");
    let store = open_store(&path);
    // Simulate the HTTP layer: session/start + turn/start(2) + user/message
    // already in the log, with the turn still open (no turn/end).
    {
        let ev = h_agent_core::Event::new(
            SESSION,
            h_agent_core::EventType::SESSION_START,
            Some(json!({
                "workspace": WORKSPACE,
                "model": MODEL,
                "startedBy": "http",
                "system": SYSTEM,
            })),
        );
        store.append(&ev).expect("append session/start");
        let mut ts = h_agent_core::Event::new(
            SESSION,
            h_agent_core::EventType::TURN_START,
            Some(json!({"number": 1})),
        );
        ts.turn = 1;
        store.append(&ts).expect("append turn/start");
        let mut um = h_agent_core::Event::new(
            SESSION,
            h_agent_core::EventType::USER_MESSAGE,
            Some(json!({"text": "already written", "attachments": []})),
        );
        um.turn = 1;
        store.append(&um).expect("append user/message");
    }
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(vec![
        Delta {
            text: "ok".into(),
            ..Default::default()
        },
        Delta {
            stop_reason: Some("stop".into()),
            ..Default::default()
        },
    ])]));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    opt.prompt_recorded = true;
    opt.clock = fixed_clock();
    let agent = Agent::new(opt).expect("new agent");

    let (result, error) = agent.run("already written");
    assert!(error.is_none(), "turn failed: {:?}", error);
    assert_eq!(result.turn, 1, "adopted the already-open turn");
    assert_eq!(result.text, "ok");

    let events = read_all(&open_store(&path));
    let turn_starts = events
        .iter()
        .filter(|e| e.typ == h_agent_core::EventType::TURN_START.as_str())
        .count();
    let user_messages = events
        .iter()
        .filter(|e| e.typ == h_agent_core::EventType::USER_MESSAGE.as_str())
        .count();
    assert_eq!(turn_starts, 1, "turn/start written twice");
    assert_eq!(user_messages, 1, "user/message written twice");
    // The provider saw exactly one user message (no duplicate in history).
    let reqs = provider.requests();
    assert_eq!(reqs.len(), 1);
    let user_count = reqs[0]
        .messages
        .iter()
        .filter(|m| m.role == h_agent_llm::Role::User)
        .count();
    assert_eq!(user_count, 1, "prompt duplicated in model history");
}

/// Retry before the first text fragment recovers; no error event is recorded.
#[test]
fn retry_before_text_succeeds() {
    let path = temp_log("retry-before");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::StartErr(retryable_error("overloaded", "overloaded")),
        Response::Deltas(vec![
            Delta {
                text: "recovered".into(),
                ..Default::default()
            },
            Delta {
                stop_reason: Some("stop".into()),
                ..Default::default()
            },
        ]),
    ]));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.clock = fixed_clock();
    let agent = Agent::new(opt).expect("new agent");

    let (result, error) = agent.run("retry please");
    assert!(error.is_none(), "turn failed: {:?}", error);
    assert_eq!(result.text, "recovered");
    assert_eq!(provider.requests().len(), 2, "expected exactly one retry");
    let events = read_all(&open_store(&path));
    assert!(
        !events
            .iter()
            .any(|e| e.typ == h_agent_core::EventType::ERROR.as_str()),
        "recovered failure must not leave an error event"
    );
}

/// A non-retryable failure is normally fatal, but a `request-error` hook may know
/// the failure is transient and ask the loop to retry it anyway.
#[test]
fn a_request_error_hook_can_override_a_non_retryable_failure() {
    use h_agent_agent::{Hook, HookCall, HookOutcome, Hooks};

    let path = temp_log("hook-retry");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![
        // Refused is not retryable by the transport policy, so only a hook can
        // bring this turn back.
        Response::StartErr(h_agent_core::Error::new(
            h_agent_core::ErrorKind::Refused,
            "policy refused",
        )),
        Response::Deltas(vec![
            Delta {
                text: "recovered".into(),
                ..Default::default()
            },
            Delta {
                stop_reason: Some("stop".into()),
                ..Default::default()
            },
        ]),
    ]));
    let mut hooks = Hooks::none();
    hooks.push(Hook::new("transient", |call| match call {
        HookCall::RequestError { .. } => Ok(HookOutcome::Retry),
        _ => Ok(HookOutcome::Unchanged),
    }));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.clock = fixed_clock();
    opt.hooks = hooks;
    let agent = Agent::new(opt).expect("new agent");

    let (result, error) = agent.run("retry via hook");
    assert!(error.is_none(), "turn failed: {:?}", error);
    assert_eq!(result.text, "recovered");
    assert_eq!(
        provider.requests().len(),
        2,
        "the hook forced exactly one retry"
    );
}

/// A retryable failure after text must NOT retry (would duplicate text), and
/// must write one partial assistant/message with stopReason error + an error
/// event + turn/end error.
#[test]
fn no_retry_after_text() {
    let path = temp_log("no-retry-after");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![Response::DeltasThenErr(
        vec![Delta {
            text: "par".into(),
            ..Default::default()
        }],
        retryable_error("reset after text", "io"),
    )]));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.clock = fixed_clock();
    opt.max_retries = 2;
    let agent = Agent::new(opt).expect("new agent");

    let (result, error) = agent.run("do not duplicate");
    assert!(error.is_some(), "mid-stream error must fail the turn");
    assert_eq!(result.reason, TURN_ERROR);
    assert_eq!(provider.requests().len(), 1, "text must not be retried");
    let events = read_all(&open_store(&path));
    let replies: Vec<_> = events
        .iter()
        .filter(|e| e.typ == h_agent_core::EventType::ASSISTANT_MESSAGE.as_str())
        .collect();
    assert!(
        replies.is_empty(),
        "DSH writes only assistant/attempt on provider error, never a message row"
    );
    assert!(
        events
            .iter()
            .any(|e| e.typ == h_agent_core::EventType::ASSISTANT_ATTEMPT.as_str()),
        "the failed attempt must be recorded"
    );
    assert!(
        events
            .iter()
            .any(|e| e.typ == h_agent_core::EventType::ERROR.as_str()),
        "the failure must leave an error event"
    );
    assert!(
        events
            .iter()
            .any(|e| e.typ == h_agent_core::EventType::TURN_END.as_str()
                && e.payload.as_ref().and_then(|p| p.get("reason")) == Some(&json!(TURN_ERROR))),
        "the turn must end as error"
    );
}

/// No tools configured: a tool call from the model is refused with an error
/// event and turn error, but the tool/call event is still recorded.
#[test]
fn no_tools_refusal() {
    let path = temp_log("no-tools");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(
        tool_call_step(),
    )]));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.clock = fixed_clock();
    let agent = Agent::new(opt).expect("new agent");

    let (result, error) = agent.run("read notes");
    assert!(error.is_some(), "no-tools turn must fail");
    assert_eq!(result.reason, TURN_ERROR);
    let events = read_all(&open_store(&path));
    assert!(
        events
            .iter()
            .any(|e| e.typ == h_agent_core::EventType::TOOL_CALL.as_str()),
        "tool/call must be recorded even when refused"
    );
    assert!(events.iter().any(|e| {
        e.typ == h_agent_core::EventType::ERROR.as_str()
            && e.payload
                .as_ref()
                .and_then(|p| p.get("code"))
                .and_then(|v| v.as_str())
                == Some("tool_unavailable")
    }));
}

/// Cancellation before the first delta closes the stream once and writes a
/// cancelled turn/end with no error event.
#[test]
fn cancel_before_first_delta() {
    let path = temp_log("cancel-early");
    let store = open_store(&path);
    let cancel = h_agent_agent::Cancel::default();
    let provider = Arc::new(ScriptedProvider::new(vec![Response::CancelOnFirstRecv(
        cancel.clone(),
    )]));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.clock = fixed_clock();
    opt.cancel = cancel;
    let agent = Agent::new(opt).expect("new agent");

    let (result, error) = agent.run("stop");
    assert!(error.is_some(), "cancelled turn returns an error");
    assert_eq!(result.reason, TURN_CANCELLED);
    assert_eq!(provider.close_count(), 1, "stream closed exactly once");
    let events = read_all(&open_store(&path));
    assert!(
        !events
            .iter()
            .any(|e| e.typ == h_agent_core::EventType::ERROR.as_str()),
        "cancelled turn must not emit an error event"
    );
    assert!(events.iter().any(|e| {
        e.typ == h_agent_core::EventType::TURN_END.as_str()
            && e.payload
                .as_ref()
                .and_then(|p| p.get("reason"))
                .and_then(|v| v.as_str())
                == Some(TURN_CANCELLED)
    }));
}

/// Resume rebuilds history from the log: turn 2 sees turn 1's messages.
#[test]
fn resume_rebuilds_history_from_log() {
    let path = temp_log("resume");
    {
        let store = open_store(&path);
        let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(vec![
            Delta {
                text: "reply one".into(),
                ..Default::default()
            },
            Delta {
                stop_reason: Some("stop".into()),
                ..Default::default()
            },
        ])]));
        let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
        opt.system = SYSTEM.into();
        opt.clock = fixed_clock();
        let agent = Agent::new(opt).expect("new agent");
        let (r, e) = agent.run("first");
        assert!(e.is_none());
        assert_eq!(r.text, "reply one");
    }
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(vec![
        Delta {
            text: "reply two".into(),
            ..Default::default()
        },
        Delta {
            stop_reason: Some("stop".into()),
            ..Default::default()
        },
    ])]));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    opt.clock = fixed_clock();
    let agent = Agent::new(opt).expect("new agent");
    let (r, e) = agent.run("second");
    assert!(e.is_none());
    assert_eq!(r.turn, 2);
    assert_eq!(r.text, "reply two");

    let reqs = provider.requests();
    assert_eq!(reqs.len(), 1);
    let roles: Vec<&str> = reqs[0].messages.iter().map(|m| m.role.as_str()).collect();
    assert_eq!(roles, vec!["system", "user", "assistant", "user"]);
    let texts: Vec<&str> = reqs[0]
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .collect();
    assert_eq!(texts, vec![SYSTEM, "first", "reply one", "second"]);

    let events = read_all(&open_store(&path));
    let starts = events
        .iter()
        .filter(|e| e.typ == h_agent_core::EventType::SESSION_START.as_str())
        .count();
    assert_eq!(starts, 1, "resume must not start a new session");
}

/// Attachments reach the model: the hook turns the references in the log into
/// image parts, and the provider sees them in the message it is asked to answer.
///
/// The two halves of this claim are tested together on purpose. A hook that fires
/// but whose parts never leave `to_llm_messages_with_parts` would look
/// implemented from the outside, and so would a request whose array form came
/// from somewhere else.
#[test]
fn attachment_parts_reach_the_provider_request() {
    let path = temp_log("attachments");
    let blob_root = std::env::temp_dir().join(format!("agent-agent-blobs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&blob_root);
    let blobs = h_agent_session::Blobs::new(blob_root.join("blobs"));
    let id = blobs.put(&[0x89, 0x50, 0x4E, 0x47]).expect("write blob");

    let store = open_store(&path);
    // The HTTP layer wrote the prompt, including the reference. History is
    // rebuilt from this, never from a cached message list.
    {
        let ev = h_agent_core::Event::new(
            SESSION,
            h_agent_core::EventType::SESSION_START,
            Some(json!({
                "workspace": WORKSPACE,
                "model": MODEL,
                "startedBy": "http",
                "system": SYSTEM,
            })),
        );
        store.append(&ev).expect("append session/start");
        let mut ts = h_agent_core::Event::new(
            SESSION,
            h_agent_core::EventType::TURN_START,
            Some(json!({"number": 1})),
        );
        ts.turn = 1;
        store.append(&ts).expect("append turn/start");
        let mut um = h_agent_core::Event::new(
            SESSION,
            h_agent_core::EventType::USER_MESSAGE,
            Some(json!({
                "text": "what is in this picture?",
                "attachments": [{
                    "kind": "image",
                    "id": id,
                    "mediaType": "image/png",
                    "name": "shot.png",
                    "bytes": 4,
                }],
            })),
        );
        um.turn = 1;
        store.append(&um).expect("append user/message");
    }

    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(vec![
        Delta {
            text: "a four byte png".into(),
            ..Default::default()
        },
        Delta {
            stop_reason: Some("stop".into()),
            ..Default::default()
        },
    ])]));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    opt.prompt_recorded = true;
    opt.clock = fixed_clock();
    opt.attachments = Some(Arc::new(agent_cli_like_hook(blob_root.clone())));
    let agent = Agent::new(opt).expect("new agent");
    let (result, error) = agent.run("what is in this picture?");
    assert!(error.is_none(), "turn failed: {:?}", error);
    assert_eq!(result.text, "a four byte png");

    let reqs = provider.requests();
    assert_eq!(reqs.len(), 1);
    let user = reqs[0]
        .messages
        .iter()
        .find(|m| m.role == h_agent_llm::Role::User)
        .expect("a user message");
    assert!(
        user.has_parts(),
        "the image never reached the request: {user:?}"
    );
    assert_eq!(user.content, "what is in this picture?");
    assert_eq!(user.parts.len(), 1);
    match &user.parts[0] {
        h_agent_llm::ContentPart::Image { media_type, data } => {
            assert_eq!(media_type, "image/png");
            assert_eq!(data, &[0x89, 0x50, 0x4E, 0x47]);
        }
        other => panic!("expected an image part, got {other:?}"),
    }

    let _ = std::fs::remove_dir_all(&blob_root);
}

#[test]
fn a_hidden_range_is_not_sent_but_the_prompt_still_is() {
    // The whole point of an addressable block: the next request pays for the
    // summary, not for what the summary replaced. Asserted on the provider's
    // own view of the messages, because that is the only place the saving is
    // real — the log keeps every record.
    let path = temp_log("hidden");
    let store = open_store(&path);
    {
        store
            .append(&h_agent_core::Event::new(
                SESSION,
                h_agent_core::EventType::SESSION_START,
                Some(json!({
                    "workspace": WORKSPACE,
                    "model": MODEL,
                    "startedBy": "cli",
                    "system": SYSTEM,
                })),
            ))
            .expect("append session/start");
        let mut ts = h_agent_core::Event::new(
            SESSION,
            h_agent_core::EventType::TURN_START,
            Some(json!({"number": 1})),
        );
        ts.turn = 1;
        store.append(&ts).expect("append turn/start");
        let mut um = h_agent_core::Event::new(
            SESSION,
            h_agent_core::EventType::USER_MESSAGE,
            Some(json!({"text": "the old question"})),
        );
        um.turn = 1;
        store.append(&um).expect("append user/message");
        let mut am = h_agent_core::Event::new(
            SESSION,
            h_agent_core::EventType::ASSISTANT_MESSAGE,
            Some(json!({"text": "the old answer", "stopReason": "stop"})),
        );
        am.turn = 1;
        store.append(&am).expect("append assistant/message");
        // A block over exactly those two records, as `compress` would write it.
        let mut cb = h_agent_core::Event::new(
            SESSION,
            h_agent_core::EventType::CONTEXT_COMPRESSED,
            Some(json!({
                "blockId": "a".repeat(32),
                "from": um.seq,
                "to": am.seq,
                "summary": "a question was asked and answered",
                "messages": 2,
            })),
        );
        cb.turn = 1;
        store.append(&cb).expect("append context/compressed");
        let mut ts2 = h_agent_core::Event::new(
            SESSION,
            h_agent_core::EventType::TURN_START,
            Some(json!({"number": 2})),
        );
        ts2.turn = 2;
        store.append(&ts2).expect("append turn/start");
        let mut um2 = h_agent_core::Event::new(
            SESSION,
            h_agent_core::EventType::USER_MESSAGE,
            Some(json!({"text": "the new question"})),
        );
        um2.turn = 2;
        store.append(&um2).expect("append user/message");
    }

    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(vec![
        Delta {
            text: "an answer to the new question".into(),
            ..Default::default()
        },
        Delta {
            stop_reason: Some("stop".into()),
            ..Default::default()
        },
    ])]));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    opt.prompt_recorded = true; // this test wrote its own turn/start + user/message
    opt.clock = fixed_clock();
    // What the CLI builds from the ledger: the block covers the first turn.
    opt.hidden = Some(Arc::new(|seq: u64| (3..=4).contains(&seq)));
    let agent = Agent::new(opt).expect("new agent");
    let (_result, error) = agent.run("the new question");
    assert!(error.is_none(), "turn failed: {:?}", error);

    let reqs = provider.requests();
    assert_eq!(reqs.len(), 1);
    let texts: Vec<&str> = reqs[0]
        .messages
        .iter()
        .filter(|m| !m.content.is_empty())
        .map(|m| m.content.as_str())
        .collect();
    assert!(
        !texts.iter().any(|t| t.contains("the old question")),
        "a hidden record reached the provider: {texts:?}"
    );
    assert!(
        !texts.iter().any(|t| t.contains("the old answer")),
        "a hidden record reached the provider: {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t.contains("the new question")),
        "the live prompt was lost: {texts:?}"
    );
}

/// The same lookup the CLI wires into `Options::attachments`, spelled here so the
/// test does not depend on `h-agent-cli` (which would be a cycle: the CLI is a
/// consumer of this crate).
fn agent_cli_like_hook(
    data_dir: std::path::PathBuf,
) -> impl Fn(&h_agent_session::projection::Message) -> Vec<h_agent_llm::ContentPart> + Send + Sync {
    let blobs = h_agent_session::Blobs::new(data_dir.join("blobs"));
    move |message: &h_agent_session::projection::Message| {
        message
            .attachments
            .iter()
            .filter(|a| a.kind == "image" || a.media_type.starts_with("image/"))
            .filter(|a| !a.id.trim().is_empty())
            .filter_map(|a| {
                let data = blobs.get(&a.id).ok()?;
                let media_type = if a.media_type.trim().is_empty() {
                    "image/png".to_string()
                } else {
                    a.media_type.clone()
                };
                Some(h_agent_llm::ContentPart::image(media_type, data))
            })
            .collect()
    }
}

/// Hiding one side of a tool pair must hide the other.
///
/// A request carrying a tool message with no call (or a call with no result) is
/// rejected by every provider, so the hidden set is closed over pairs before
/// anything is filtered. This test hides only the assistant record that made the
/// call and asserts the result went with it.
#[test]
fn hiding_a_tool_call_takes_its_result_with_it() {
    let path = temp_log("pairs");
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::Deltas(tool_call_step()),
        Response::Deltas(final_step("done")),
    ]));
    let mut opt = Options::new(
        provider.clone(),
        Arc::new(open_store(&path)),
        MODEL,
        SESSION,
        WORKSPACE,
    );
    opt.system = SYSTEM.into();
    // The call has to reach a real tool: the loop refuses a tool call it cannot
    // answer, and that refusal would happen before the pairing ever mattered.
    opt.tools = Some(Arc::new(EchoTool::new()));
    opt.clock = fixed_clock();
    let agent = Agent::new(opt).expect("new agent");
    let (_result, error) = agent.run("call the tool");
    assert!(error.is_none(), "first turn failed: {:?}", error);

    // The call is its own `tool/call` record; the assistant message before it is
    // the record that carries it in the projection, so that is the seq to hide.
    let events = read_all(&open_store(&path));
    let call_index = events
        .iter()
        .position(|e| e.typ == h_agent_core::EventType::TOOL_CALL.as_str())
        .expect("the log records the call");
    let call_seq = events[..call_index]
        .iter()
        .rev()
        .find(|e| e.typ == h_agent_core::EventType::ASSISTANT_MESSAGE.as_str())
        .map(|e| e.seq)
        .expect("an assistant record precedes its call");

    let provider2 = Arc::new(ScriptedProvider::new(vec![Response::Deltas(final_step(
        "second answer",
    ))]));
    let mut opt2 = Options::new(
        provider2.clone(),
        Arc::new(open_store(&path)),
        MODEL,
        SESSION,
        WORKSPACE,
    );
    opt2.system = SYSTEM.into();
    opt2.clock = fixed_clock();
    opt2.hidden = Some(Arc::new(move |seq: u64| seq == call_seq));
    let agent2 = Agent::new(opt2).expect("new agent");
    let (_result, error) = agent2.run("what happened");
    assert!(error.is_none(), "second turn failed: {:?}", error);

    let reqs = provider2.requests();
    assert_eq!(reqs.len(), 1);
    let has_tool_message = reqs[0]
        .messages
        .iter()
        .any(|m| m.role == h_agent_llm::Role::Tool);
    assert!(
        !has_tool_message,
        "the result outlived its call, which every provider rejects: {:?}",
        reqs[0].messages.iter().map(|m| m.role).collect::<Vec<_>>()
    );
    let calls = reqs[0]
        .messages
        .iter()
        .map(|m| m.tool_calls.len())
        .sum::<usize>();
    assert_eq!(calls, 0, "the hidden call still asked for a result");
}

/// G1: a retried attempt is on the record. Before `assistant/attempt` existed a
/// turn that failed twice and then succeeded looked exactly like one clean call,
/// which is the difference between "the provider was fine" and "the provider was
/// fine on the third try".
#[test]
fn a_retried_attempt_is_recorded_before_the_answer() {
    let path = temp_log("attempt-retry");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::StartErr(retryable_error("connection reset", "io")),
        Response::Deltas(final_step("recovered")),
    ]));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    opt.clock = fixed_clock();
    opt.max_retries = 2;
    let agent = Agent::new(opt).expect("new agent");

    let (result, error) = agent.run("ping");
    assert!(error.is_none(), "turn failed: {:?}", error);
    assert_eq!(result.text, "recovered");
    assert_eq!(provider.requests().len(), 2, "the loop must have retried");

    let events = read_all(&open_store(&path));
    let attempt = events
        .iter()
        .find(|e| e.typ == "assistant/attempt")
        .expect("a failed attempt must leave a row");
    let payload = attempt.payload.as_ref().expect("payload");
    assert_eq!(payload["attempt"], json!(0));
    assert_eq!(payload["outcome"], json!("retry"));
    assert_eq!(payload["retryable"], json!(true));
    assert_eq!(payload["code"], json!("io"));

    // Exactly one attempt row, and exactly one visible answer.
    let attempts = events
        .iter()
        .filter(|e| e.typ == "assistant/attempt")
        .count();
    let answers = events
        .iter()
        .filter(|e| e.typ == "assistant/message")
        .count();
    assert_eq!(attempts, 1, "one failed attempt, one row");
    assert_eq!(answers, 1, "the successful attempt is the only answer");
}

/// A failed attempt can consume tokens before it fails. Those tokens belong to
/// that attempt's row, not to the successful answer after the retry.
#[test]
fn a_failed_attempt_records_the_usage_it_consumed() {
    let path = temp_log("attempt-usage");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::DeltasThenErr(
            vec![Delta {
                usage: Some(Usage {
                    input_tokens: 9,
                    output_tokens: 2,
                    ..Default::default()
                }),
                ..Default::default()
            }],
            retryable_error("reset after usage", "io"),
        ),
        Response::Deltas(final_step("recovered")),
    ]));
    let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    opt.clock = fixed_clock();
    opt.max_retries = 2;
    let agent = Agent::new(opt).expect("new agent");

    let (result, error) = agent.run("ping");
    assert!(error.is_none(), "turn failed: {:?}", error);
    assert_eq!(result.text, "recovered");

    let events = read_all(&open_store(&path));
    let attempt = events
        .iter()
        .find(|e| e.typ == "assistant/attempt")
        .expect("the failed attempt must leave a row");
    let payload = attempt.payload.as_ref().expect("payload");
    assert_eq!(payload["usage"]["inputTokens"], json!(9));
    assert_eq!(payload["usage"]["outputTokens"], json!(2));
    assert_eq!(payload["outcome"], json!("retry"));
    assert_eq!(
        payload["stream"][0]["type"], "usage",
        "a failed attempt must keep the fragments it received: {payload}"
    );
    assert_eq!(payload["stream"][0]["usage"]["inputTokens"], json!(9));
}

/// G1: the header says why a request exists. The first one of a turn is
/// `initial`; the one after a tool result is the next of the same `series`.
#[test]
fn the_request_header_names_why_the_request_exists() {
    let path = temp_log("request-reason");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::Deltas(tool_call_step()),
        Response::Deltas(final_step("done")),
    ]));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    opt.clock = fixed_clock();
    opt.tools = Some(Arc::new(EchoTool::new()));
    let agent = Agent::new(opt).expect("new agent");

    let (result, error) = agent.run("ping");
    assert!(error.is_none(), "turn failed: {:?}", error);
    assert_eq!(result.text, "done");

    let events = read_all(&open_store(&path));
    let reasons: Vec<String> = events
        .iter()
        .filter(|e| e.typ == "request/header")
        .map(|e| {
            e.payload
                .as_ref()
                .and_then(|p| p["reason"].as_str())
                .unwrap_or("")
                .to_string()
        })
        .collect();
    assert_eq!(reasons, vec!["initial", "series"]);
}

/// G2: observers see the loop's events, and a bad observer cannot stop the
/// turn. `emit` is called for every appended row; `serial` runs once, at the
/// boundary between the last step and the turn's own close.
#[test]
fn dispatch_observes_every_event_and_survives_a_panicking_listener() {
    use std::sync::Mutex;

    let path = temp_log("dispatch-observe");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(final_step(
        "pong",
    ))]));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    opt.clock = fixed_clock();

    let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    let serial_hits: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let serial_sink = Arc::clone(&serial_hits);

    opt.dispatch = h_agent_agent::Dispatch::none()
        // Registration order matters: the panicking listener goes first, so a
        // loop that let one throw end the chain would never reach the recorder.
        .on_emit(Arc::new(|_: &h_agent_agent::EventView<'_>| {
            panic!("observer blew up")
        }))
        .on_emit(Arc::new(move |view: &h_agent_agent::EventView<'_>| {
            sink.lock().unwrap().push(view.typ.to_string());
        }))
        .on_serial(Arc::new(move |view: &h_agent_agent::EventView<'_>| {
            serial_sink.lock().unwrap().push(view.typ.to_string());
        }));

    let agent = Agent::new(opt).expect("new agent");
    let (result, error) = agent.run("ping");
    assert!(error.is_none(), "turn failed: {:?}", error);
    assert_eq!(result.text, "pong");

    let observed = seen.lock().unwrap().clone();
    assert!(
        observed.contains(&"session/start".to_string()),
        "the recorder never ran: {observed:?}"
    );
    assert!(observed.contains(&"llm/call".to_string()), "{observed:?}");
    assert!(
        observed.contains(&"assistant/message".to_string()),
        "{observed:?}"
    );
    assert!(observed.contains(&"turn/end".to_string()), "{observed:?}");
    assert_eq!(
        *serial_hits.lock().unwrap(),
        vec!["agent/turn-stopping".to_string()],
        "the serial surface runs once, at the DSH turn-stopping boundary"
    );
}

/// G2: with no listeners the loop is inert — same events, same bytes.
#[test]
fn an_empty_dispatch_changes_nothing() {
    let path = temp_log("dispatch-inert");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(final_step(
        "pong",
    ))]));
    let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    opt.clock = fixed_clock();
    assert!(opt.dispatch.is_empty());

    let agent = Agent::new(opt).expect("new agent");
    let (result, error) = agent.run("ping");
    assert!(error.is_none(), "turn failed: {:?}", error);
    assert_eq!(result.text, "pong");

    let events = read_all(&open_store(&path));
    let types: Vec<&str> = events.iter().map(|e| e.typ.as_str()).collect();
    assert_eq!(
        types,
        vec![
            "session/start",
            "agent/status",
            "turn/start",
            "user/message",
            "step/start",
            "request/header",
            "request/context",
            "llm/call",
            "assistant/message",
            "step/end",
            "turn/end",
            "agent/status",
        ]
    );
}

// ---- the resident surface (G3/G4) -----------------------------------------
//
// The queue lives in the log, so these tests deliberately do not use any
// in-memory handle: one test builds a second `Agent` over the same file to
// prove the pending work is visible to a process that never saw it queued.

#[test]
fn a_queued_turn_survives_in_the_log_until_kick_runs_it() {
    let path = temp_log("inbox-kick");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::Deltas(final_step("first answer")),
        Response::Deltas(final_step("second answer")),
    ]));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    opt.max_steps = 2;
    let agent = Agent::new(opt).expect("new agent");

    assert!(agent.when_idle(), "nothing has run yet");
    assert_eq!(agent.phase(), "idle");
    assert!(agent.pending().expect("pending").is_empty());

    agent
        .enqueue("first prompt", Target::NextTurn)
        .expect("queue the first");
    agent
        .enqueue("second prompt", Target::NextTurn)
        .expect("queue the second");
    assert_eq!(
        agent.pending().expect("pending").next_turn.len(),
        2,
        "two prompts are waiting, and no turn has started"
    );

    let (results, error) = agent.kick();
    assert!(error.is_none(), "kick failed: {error:?}");
    assert_eq!(results.len(), 2, "one turn per queued message");
    assert_eq!(results[0].text, "first answer");
    assert_eq!(results[1].text, "second answer");
    assert_eq!(results[0].turn, 1);
    assert_eq!(results[1].turn, 2);

    assert!(
        agent.pending().expect("pending").is_empty(),
        "kick must claim what it ran, in the log and not just in memory"
    );
    assert!(agent.when_idle());

    let events = read_all(&open_store(&path));
    let queued = events.iter().filter(|e| e.typ == "agent/inbox").count();
    assert_eq!(queued, 4, "two enqueues plus two claims are four rows");
    let turns = events.iter().filter(|e| e.typ == "turn/start").count();
    assert_eq!(turns, 2);
}

#[test]
fn a_paused_queue_keeps_the_message_until_resume() {
    let path = temp_log("inbox-pause");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(final_step(
        "ran after resume",
    ))]));
    let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    opt.max_steps = 2;
    let agent = Agent::new(opt).expect("new agent");

    agent
        .enqueue("hold this turn", Target::NextTurn)
        .expect("queue");
    agent.set_paused(true).expect("pause");
    assert!(agent.pending().expect("pending").paused);

    let (results, error) = agent.kick();
    assert!(error.is_none(), "a paused kick is not an error: {error:?}");
    assert!(results.is_empty(), "a paused queue claims nothing");
    let pending = agent.pending().expect("pending");
    assert_eq!(pending.next_turn.len(), 1, "the message is still queued");

    let events = read_all(&open_store(&path));
    assert_eq!(
        events.iter().filter(|e| e.typ == "turn/start").count(),
        0,
        "a paused queue must not start a turn"
    );
    let inbox_rows = events.iter().filter(|e| e.typ == "agent/inbox").count();
    agent.set_paused(true).expect("pause again");
    assert_eq!(
        read_all(&open_store(&path))
            .iter()
            .filter(|e| e.typ == "agent/inbox")
            .count(),
        inbox_rows,
        "pausing an already paused queue appends nothing"
    );

    agent.set_paused(false).expect("resume");
    let (results, error) = agent.kick();
    assert!(error.is_none(), "kick failed after resume: {error:?}");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].text, "ran after resume");
    assert!(agent.pending().expect("pending").is_empty());
}

#[test]
fn a_queued_message_plan_flag_is_restored_after_its_turn() {
    let path = temp_log("inbox-plan-restore");
    let store: Arc<dyn EventLog> = Arc::new(open_store(&path));
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(final_step(
        "planned answer",
    ))]));
    let mut opt = Options::new(provider, Arc::clone(&store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    opt.max_steps = 2;
    let agent = Agent::new(opt).expect("new agent");
    agent.enqueue("discard me", Target::NextTurn).expect("seed");
    agent.clear_inbox().expect("clear seed");

    let pending = agent.pending().expect("pending");
    let mut msg = Msg::new("plan this turn").expect("msg");
    msg.plan = Some(true);
    let event = inbox::enqueue(SESSION, Target::NextTurn, &pending, &msg);
    store.append(&event).expect("append plan msg");

    let (results, error) = agent.kick();
    assert!(error.is_none(), "kick failed: {error:?}");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].text, "planned answer");
    assert!(
        !agent.plan_mode(),
        "the one-message override must not stick"
    );

    let events = store.read_all().expect("read log");
    let plan_rows: Vec<&Event> = events
        .iter()
        .filter(|event| event.typ == "plan/mode")
        .collect();
    assert_eq!(plan_rows.len(), 2, "on for the turn, off after it");
    assert_eq!(
        plan_rows[0].payload.as_ref().expect("payload")["active"],
        json!(true)
    );
    assert_eq!(
        plan_rows[1].payload.as_ref().expect("payload")["active"],
        json!(false)
    );
    assert_eq!(
        plan_rows[1].payload.as_ref().expect("payload")["from"],
        json!(true)
    );
}

#[test]
fn a_pending_fold_sees_a_row_appended_after_the_first_call() {
    let path = temp_log("inbox-cursor");
    let store: Arc<dyn h_agent_agent::EventLog> = Arc::new(open_store(&path));
    let provider = Arc::new(ScriptedProvider::new(Vec::new()));
    let mut opt = Options::new(provider, Arc::clone(&store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    let agent = Agent::new(opt).expect("new agent");

    assert!(agent.pending().expect("first pending").is_empty());

    let first = Msg::new("queued after the fold").expect("first id");
    store
        .append(&inbox::enqueue(
            SESSION,
            Target::NextTurn,
            &Inbox::default(),
            &first,
        ))
        .expect("append first");
    let pending = agent.pending().expect("second pending");
    assert_eq!(pending.next_turn.len(), 1);
    assert_eq!(pending.next_turn[0].text, first.text);

    let second = Msg::new("queued later").expect("second id");
    store
        .append(&inbox::enqueue(
            SESSION,
            Target::NextTurn,
            &pending,
            &second,
        ))
        .expect("append second");
    let pending = agent.pending().expect("third pending");
    assert_eq!(
        pending.next_turn.len(),
        2,
        "the cursor must add only the new row, not replay the first"
    );
    assert_eq!(pending.next_turn[0].text, first.text);
    assert_eq!(pending.next_turn[1].text, second.text);
}

/// A log whose prefix can be truncated between calls, without a second file
/// handle. The cursor only needs `tail_offset` and `read_after`; the byte unit
/// is this double's record count, which is enough to exercise the rewind.
struct RewindableLog {
    events: Mutex<Vec<Event>>,
}

impl RewindableLog {
    fn new(events: Vec<Event>) -> Self {
        Self {
            events: Mutex::new(events),
        }
    }

    fn truncate(&self, len: usize) {
        self.events.lock().expect("log").truncate(len);
    }
}

impl EventLog for RewindableLog {
    fn append(&self, event: &Event) -> CoreResult<u64> {
        let mut events = self.events.lock().expect("log");
        events.push(event.clone());
        Ok(events.len() as u64)
    }

    fn last_seq(&self) -> u64 {
        self.events.lock().expect("log").len() as u64
    }

    fn read_all(&self) -> CoreResult<Vec<Event>> {
        Ok(self.events.lock().expect("log").clone())
    }

    fn read_after(
        &self,
        offset: u64,
        visit: &mut dyn FnMut(&Event) -> CoreResult<()>,
    ) -> CoreResult<Option<u64>> {
        let events = self.events.lock().expect("log");
        for event in events.iter().skip(offset as usize) {
            visit(event)?;
        }
        Ok(Some(events.len() as u64))
    }

    fn tail_offset(&self) -> CoreResult<Option<u64>> {
        Ok(Some(self.events.lock().expect("log").len() as u64))
    }
}

/// A store whose next `sync` fails once the log's last row has `fail_on`.
/// The sync failure is independent of the append path, so a test can prove
/// the loop refuses to send a request or start a tool without a durable log.
struct FlakySyncLog {
    inner: h_agent_session::Store,
    fail_on: &'static str,
    failed: std::sync::atomic::AtomicBool,
}

impl FlakySyncLog {
    fn new(inner: h_agent_session::Store, fail_on: &'static str) -> Self {
        Self {
            inner,
            fail_on,
            failed: std::sync::atomic::AtomicBool::new(false),
        }
    }
}

impl EventLog for FlakySyncLog {
    fn append(&self, event: &Event) -> CoreResult<u64> {
        EventLog::append(&self.inner, event)
    }

    fn last_seq(&self) -> u64 {
        EventLog::last_seq(&self.inner)
    }

    fn sync(&self) -> CoreResult<()> {
        if !self.failed.load(Ordering::SeqCst) {
            let events = EventLog::read_all(&self.inner)?;
            if events.last().is_some_and(|event| event.typ == self.fail_on) {
                self.failed.store(true, Ordering::SeqCst);
                return Err(h_agent_core::Error::new(
                    h_agent_core::ErrorKind::Io,
                    "device rejected the flush",
                ));
            }
        }
        EventLog::sync(&self.inner)
    }

    fn read_all(&self) -> CoreResult<Vec<Event>> {
        EventLog::read_all(&self.inner)
    }

    fn read_after(
        &self,
        offset: u64,
        visit: &mut dyn FnMut(&Event) -> CoreResult<()>,
    ) -> CoreResult<Option<u64>> {
        EventLog::read_after(&self.inner, offset, visit)
    }

    fn tail_offset(&self) -> CoreResult<Option<u64>> {
        EventLog::tail_offset(&self.inner)
    }
}

#[test]
fn a_failed_model_request_checkpoint_stops_before_the_provider_call() {
    let path = temp_log("checkpoint-model");
    let log = Arc::new(FlakySyncLog::new(open_store(&path), "llm/call"));
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(final_step(
        "never streamed",
    ))]));
    let mut opt = Options::new(provider.clone(), log, MODEL, SESSION, WORKSPACE);
    opt.clock = fixed_clock();
    let agent = Agent::new(opt).expect("new agent");

    let (result, error) = agent.run("hello");
    assert!(error.is_some(), "a failed barrier must fail the turn");
    assert_eq!(result.reason, TURN_ERROR);
    assert!(
        provider.requests().is_empty(),
        "no provider request may be sent after a failed durability barrier"
    );
    let events = read_all(&open_store(&path));
    assert!(events.iter().any(|event| {
        event.typ == h_agent_core::EventType::ERROR.as_str()
            && event
                .payload
                .as_ref()
                .and_then(|payload| payload.get("message"))
                .and_then(|value| value.as_str())
                .is_some_and(|message| message.contains("before model-request failed"))
    }));
}

#[test]
fn a_failed_tool_call_checkpoint_skips_the_tool_and_pairs_every_call() {
    let path = temp_log("checkpoint-tool");
    let log = Arc::new(FlakySyncLog::new(open_store(&path), "step/end"));
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(
        tool_call_step(),
    )]));
    let tools = Arc::new(EchoTool::new());
    let mut opt = Options::new(provider.clone(), log, MODEL, SESSION, WORKSPACE);
    opt.clock = fixed_clock();
    opt.tools = Some(tools.clone());
    let agent = Agent::new(opt).expect("new agent");

    let (result, error) = agent.run("use echo");
    assert!(error.is_some(), "a failed barrier must fail the turn");
    assert_eq!(result.reason, TURN_ERROR);
    assert_eq!(
        tools.call_count(),
        0,
        "the tool body must not start without a durable barrier"
    );
    let events = read_all(&open_store(&path));
    assert!(events
        .iter()
        .any(|event| event.typ == h_agent_core::EventType::TOOL_CALL.as_str()));
    let result_event = events
        .iter()
        .find(|event| event.typ == h_agent_core::EventType::TOOL_RESULT.as_str())
        .expect("a skipped call must still have a result row");
    let payload = result_event.payload.as_ref().expect("payload");
    assert_eq!(payload.get("callId"), Some(&json!("call_1")));
    assert_eq!(payload.get("ok"), Some(&json!(false)));
    assert_eq!(payload.get("code"), Some(&json!("tool_not_started")));
    assert!(payload
        .get("output")
        .and_then(|value| value.as_str())
        .is_some_and(|output| output.starts_with("not started:")));
}

#[test]
fn a_truncated_log_drops_the_cached_inbox_and_replays_the_new_prefix() {
    let first = Msg::new("only survivor").expect("first id");
    let first_event = inbox::enqueue(SESSION, Target::NextTurn, &Inbox::default(), &first);
    let log = RewindableLog::new(vec![first_event]);
    let mut cursor = InboxCursor::new();

    let pending = cursor.pending(&log).expect("first fold");
    assert_eq!(pending.next_turn.len(), 1);

    let second = Msg::new("lost by truncation").expect("second id");
    let second_event = inbox::enqueue(SESSION, Target::NextTurn, &pending, &second);
    log.append(&second_event).expect("append second");
    assert_eq!(
        cursor.pending(&log).expect("second fold").next_turn.len(),
        2
    );

    log.truncate(1);
    let pending = cursor.pending(&log).expect("after truncation");
    assert_eq!(
        pending.next_turn.len(),
        1,
        "a tail before the cursor must discard the cached queue, not append to it"
    );
    assert_eq!(pending.next_turn[0].text, first.text);
}

#[test]
fn a_prompt_queued_in_one_process_is_pending_in_the_next() {
    let path = temp_log("inbox-second-process");
    {
        let provider = Arc::new(ScriptedProvider::new(Vec::new()));
        let mut opt = Options::new(
            provider,
            Arc::new(open_store(&path)),
            MODEL,
            SESSION,
            WORKSPACE,
        );
        opt.system = SYSTEM.into();
        let first = Agent::new(opt).expect("new agent");
        first
            .enqueue("work that outlives me", Target::NextTurn)
            .expect("queue");
    }

    // A completely fresh agent over the same file. Nothing was handed over in
    // memory, so anything it sees came from the log.
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(final_step(
        "picked up",
    ))]));
    let mut opt = Options::new(
        provider,
        Arc::new(open_store(&path)),
        MODEL,
        SESSION,
        WORKSPACE,
    );
    opt.system = SYSTEM.into();
    let second = Agent::new(opt).expect("new agent");

    let pending = second.pending().expect("pending");
    assert_eq!(pending.next_turn.len(), 1);
    assert_eq!(pending.next_turn[0].text, "work that outlives me");

    let (results, error) = second.kick();
    assert!(error.is_none(), "kick failed: {error:?}");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].text, "picked up");
}

#[test]
fn a_next_step_message_is_taken_before_a_next_turn_one() {
    let path = temp_log("inbox-order");
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::Deltas(final_step("answered the step")),
        Response::Deltas(final_step("answered the turn")),
    ]));
    let mut opt = Options::new(
        provider,
        Arc::new(open_store(&path)),
        MODEL,
        SESSION,
        WORKSPACE,
    );
    opt.system = SYSTEM.into();
    let agent = Agent::new(opt).expect("new agent");

    // Queued in the order a slow caller would: the turn message first.
    agent
        .enqueue("for the next turn", Target::NextTurn)
        .expect("queue turn");
    agent
        .enqueue("for the next step", Target::NextStep)
        .expect("queue step");

    let (results, error) = agent.kick();
    assert!(error.is_none(), "kick failed: {error:?}");
    assert_eq!(
        results.len(),
        1,
        "one claim batch (all next-step + one next-turn) is one turn"
    );
    assert_eq!(results[0].text, "answered the step");
    let prompts: Vec<String> = read_all(&open_store(&path))
        .iter()
        .filter(|e| e.typ == "user/message")
        .filter_map(|e| e.payload.as_ref())
        .filter_map(|p| p["text"].as_str().map(str::to_string))
        .collect();
    assert_eq!(prompts, vec!["for the next step", "for the next turn"]);
}

#[test]
fn a_maintenance_window_is_on_the_record_but_a_turn_is_not() {
    let path = temp_log("inbox-maintenance");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(final_step(
        "done",
    ))]));
    let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    let agent = Agent::new(opt).expect("new agent");

    let (_, error) = agent.run("ping");
    assert!(error.is_none(), "turn failed: {error:?}");
    let status_rows = |path: &std::path::PathBuf| {
        read_all(&open_store(path))
            .iter()
            .filter(|e| e.typ == "agent/status")
            .count()
    };
    assert_eq!(
        status_rows(&path),
        2,
        "an ordinary turn records running and the return to idle"
    );

    agent
        .run_maintenance(|| Ok(()))
        .expect("maintenance window");
    assert_eq!(
        status_rows(&path),
        4,
        "entering and leaving maintenance are both recorded"
    );
    assert_eq!(agent.phase(), "idle");
}

#[test]
fn a_steer_queued_for_the_next_step_is_recorded_and_reaches_the_model() {
    let path = temp_log("inbox-steer");
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::Deltas(tool_call_step()),
        Response::Deltas(final_step("steered and done")),
    ]));
    let tools = Arc::new(EchoTool::new());
    let mut opt = Options::new(
        provider.clone(),
        Arc::new(open_store(&path)),
        MODEL,
        SESSION,
        WORKSPACE,
    );
    opt.system = SYSTEM.into();
    opt.tools = Some(tools.clone());
    let agent = Agent::new(opt).expect("new agent");

    // Queued before the turn starts, the way another process would leave it.
    agent
        .enqueue("actually check the second file", Target::NextStep)
        .expect("queue the steer");

    let (result, error) = agent.run("look at the first file");
    assert!(error.is_none(), "turn failed: {error:?}");
    assert_eq!(result.steps, 2);

    // The steer was recorded, so the log says what the model was told.
    let events = read_all(&open_store(&path));
    let steered: Vec<&serde_json::Value> = events
        .iter()
        .filter(|e| e.typ == "user/message")
        .filter_map(|e| e.payload.as_ref())
        .filter(|p| p.get("steering").and_then(|v| v.as_bool()) == Some(true))
        .collect();
    assert_eq!(steered.len(), 1, "one steered prompt, one row");
    assert_eq!(
        steered[0].get("text").and_then(|v| v.as_str()),
        Some("actually check the second file")
    );

    // And the second request actually carried it.
    let reqs = provider.requests();
    assert_eq!(reqs.len(), 2);
    let last = reqs.last().expect("a second request");
    assert!(
        last.messages
            .iter()
            .any(|m| m.content.contains("actually check the second file")),
        "the steer must be in the request, not merely in the log"
    );

    // The queue is drained in the log, not only in this process.
    assert!(agent.pending().expect("pending").next_step.is_empty());
}

/// H1: `request/context` names what the request carried, and omits rather than
/// guesses when the caller did not say.
#[test]
fn the_request_context_row_names_what_went_out() {
    let path = temp_log("request-context");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(final_step(
        "pong",
    ))]));
    let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    opt.clock = fixed_clock();
    // What the CLI sets when the base URL named a host.
    opt.provider_name = "api.example.test:8443".into();
    // An operator-stated window travels with the request facts. Zero (the
    // default) means "not stated" and is omitted; this test pins the stated form.
    opt.context.window_tokens = 128_000;
    let agent = Agent::new(opt).expect("new agent");

    let (_result, error) = agent.run("ping");
    assert!(error.is_none(), "turn failed: {:?}", error);

    let events = read_all(&open_store(&path));
    let row = events
        .iter()
        .find(|e| e.typ == "request/context")
        .expect("a request/context row");
    let payload = row.payload.as_ref().expect("a payload");
    assert_eq!(payload["provider"], json!("api.example.test:8443"));
    assert_eq!(payload["model"], json!(MODEL));
    assert_eq!(payload["messages"], json!(2));
    assert_eq!(payload["tools"], json!(0));
    assert_eq!(payload["systemBytes"], json!(SYSTEM.len()));
    // The fingerprint is the digest of the prompt, not of something else: it
    // must match what a reader computing the same digest would get.
    assert_eq!(
        payload["systemFingerprint"],
        json!(h_agent_core::fingerprint(SYSTEM.as_bytes()))
    );
    assert_eq!(
        payload["systemFingerprint"].as_str().map(str::len),
        Some(16)
    );
    // Nothing was configured, so the sampling members are absent, not null.
    assert!(payload.get("temperature").is_none());
    assert!(payload.get("maxTokens").is_none());
    assert_eq!(payload["contextWindow"], json!(128_000));
    assert!(payload.get("stop").is_none());
}

/// H1: an unnamed endpoint omits `provider` instead of inventing a label.
#[test]
fn a_request_with_no_named_endpoint_omits_the_provider() {
    let path = temp_log("request-context-anon");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(final_step(
        "pong",
    ))]));
    let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    opt.clock = fixed_clock();
    let agent = Agent::new(opt).expect("new agent");

    let (_result, error) = agent.run("ping");
    assert!(error.is_none(), "turn failed: {:?}", error);

    let events = read_all(&open_store(&path));
    let payload = events
        .iter()
        .find(|e| e.typ == "request/context")
        .and_then(|e| e.payload.clone())
        .expect("a request/context row");
    assert!(
        payload.get("provider").is_none(),
        "an unstated endpoint must be absent, not empty: {payload}"
    );
    assert!(
        payload.get("contextWindow").is_none(),
        "an unstated window must be absent, not zero: {payload}"
    );
}

/// H2: a cancelled turn says *who* stopped it. `cancelled` alone cannot tell an
/// operator pressing stop from an owner being disposed.
#[test]
fn a_cancelled_turn_records_who_stopped_it() {
    let path = temp_log("cancel-cause");
    let store = open_store(&path);
    let cancel = h_agent_agent::Cancel::default();
    // The provider raises the token with a cause, the way the HTTP layer does.
    let raiser = cancel.clone();
    let provider = Arc::new(ScriptedProvider::new(vec![Response::CancelOnFirstRecv(
        raiser.clone(),
    )]));
    let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.clock = fixed_clock();
    opt.cancel = cancel;
    let agent = Agent::new(opt).expect("new agent");

    let (_result, error) = agent.run("stop");
    assert!(error.is_some(), "cancelled turn returns an error");

    let events = read_all(&open_store(&path));
    let end = events
        .iter()
        .find(|e| e.typ == h_agent_core::EventType::TURN_END.as_str())
        .and_then(|e| e.payload.clone())
        .expect("a turn/end row");
    assert_eq!(end["reason"], json!(TURN_CANCELLED));
    assert_eq!(
        end.get("cancelledBy").and_then(|v| v.as_str()),
        Some("unknown"),
        "a bare cancel() names itself unknown rather than staying silent: {end}"
    );
}

/// H2: a completed turn carries no `cancelledBy`. The member means "someone
/// stopped this", and writing it on success would make it noise.
#[test]
fn a_completed_turn_has_no_cancelled_by() {
    let path = temp_log("cancel-absent");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(final_step(
        "pong",
    ))]));
    let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.clock = fixed_clock();
    let agent = Agent::new(opt).expect("new agent");

    let (_result, error) = agent.run("ping");
    assert!(error.is_none());

    let events = read_all(&open_store(&path));
    let end = events
        .iter()
        .find(|e| e.typ == h_agent_core::EventType::TURN_END.as_str())
        .and_then(|e| e.payload.clone())
        .expect("a turn/end row");
    assert_eq!(end["reason"], json!(TURN_COMPLETED));
    assert!(
        end.get("cancelledBy").is_none(),
        "a turn nobody stopped must not name a stopper: {end}"
    );
}

/// H6: a rewrite is transient, and the loop's next step proves it.
///
/// DSH guarantees this property by deep-freezing the objects it hands out. In
/// Rust there is nothing to freeze — `messages` is a `Vec<Message>` the hook is
/// given by reference and must clone to change — so the guarantee has to be
/// *observed* instead: the first step is rewritten, and the second step rebuilds
/// its request from the log and sends the original words again. If someone ever
/// makes `pre-step` mutate the durable history, this test goes red: the redaction
/// would compound step after step, and the log would stop matching what the model
/// was told.
#[test]
fn a_transient_rewrite_does_not_reach_the_next_step() {
    let path = temp_log("immut-transient");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::Deltas(tool_call_step()),
        Response::Deltas(final_step("done")),
    ]));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    opt.clock = fixed_clock();
    opt.tools = Some(Arc::new(EchoTool::new()));

    let mut hooks = h_agent_agent::Hooks::none();
    hooks.push(h_agent_agent::Hook::new(
        "redactor",
        |call: &h_agent_agent::HookCall<'_>| match call {
            h_agent_agent::HookCall::PreStep { messages, .. } => {
                let mut rewritten = messages.to_vec();
                for message in &mut rewritten {
                    if message.role == h_agent_llm::Role::User {
                        message.content = "REDACTED".into();
                    }
                }
                Ok(h_agent_agent::HookOutcome::Messages(rewritten))
            }
            _ => Ok(h_agent_agent::HookOutcome::Unchanged),
        },
    ));
    opt.hooks = hooks;

    let agent = Agent::new(opt).expect("new agent");
    let (result, error) = agent.run("the real question");
    assert!(error.is_none(), "turn failed: {:?}", error);
    assert_eq!(result.text, "done");

    let requests = provider.requests();
    assert_eq!(requests.len(), 2, "two steps were expected");
    for (index, request) in requests.iter().enumerate() {
        let sent: Vec<&str> = request
            .messages
            .iter()
            .map(|m| m.content.as_str())
            .collect();
        assert!(
            sent.contains(&"REDACTED"),
            "the hook did not run on step {index}: {sent:?}"
        );
        assert!(
            !sent.contains(&"the real question"),
            "step {index} sent the unredacted prompt: {sent:?}"
        );
    }

    // What the hook changed is what went out, not what was recorded. The durable
    // log still carries the operator's own words, so a later reader — and the
    // projection that feeds the next process — sees the truth rather than one
    // hook's opinion of it. That is the property `deepFreeze` buys in DSH, and
    // the one a test has to buy here.
    let reader = open_store(&path);
    let events = read_all(&reader);
    let recorded: Vec<&str> = events
        .iter()
        .filter(|event| event.typ == "user/message")
        .filter_map(|event| event.payload.as_ref())
        .filter_map(|payload| payload.get("text"))
        .filter_map(|text| text.as_str())
        .collect();
    assert!(
        recorded.contains(&"the real question"),
        "the prompt was not recorded verbatim: {recorded:?}"
    );
    assert!(
        !recorded.contains(&"REDACTED"),
        "the rewrite was written to the log: {recorded:?}"
    );
}

/// H6: each request is a snapshot, not a window onto history that keeps growing.
///
/// The loop builds a fresh `Vec<Message>` per step, so the first request must stay
/// exactly as it was after the tool result is appended for the second one. A loop
/// that passed a shared vector and pushed into it would satisfy every behavioural
/// assertion elsewhere and fail only here.
#[test]
fn an_earlier_request_is_a_snapshot_not_a_window_into_later_history() {
    let path = temp_log("immut-snapshot");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::Deltas(tool_call_step()),
        Response::Deltas(final_step("done")),
    ]));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    opt.clock = fixed_clock();
    opt.tools = Some(Arc::new(EchoTool::new()));

    let agent = Agent::new(opt).expect("new agent");
    let (_, error) = agent.run("ping");
    assert!(error.is_none(), "turn failed: {:?}", error);

    let requests = provider.requests();
    assert_eq!(requests.len(), 2, "two steps were expected");
    let (first, second) = (&requests[0], &requests[1]);
    assert!(
        first.messages.len() < second.messages.len(),
        "the second request must carry more turns than the first"
    );
    assert_eq!(
        first.messages.last().expect("a prompt").content,
        "ping",
        "the first request must still end with the prompt it was built for"
    );
    for (index, message) in first.messages.iter().enumerate() {
        assert_eq!(
            &second.messages[index], message,
            "the second request changed message {index}, so the first was not a snapshot"
        );
    }
}

/// Reasoning belongs on the message, not in the answer, and both destinations
/// are asserted: `text` is what the user sees; `reasoning` is only the record.
#[test]
fn reasoning_is_recorded_on_the_message_and_kept_out_of_the_text() {
    let path = temp_log("reasoning");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(vec![
        Delta {
            reasoning: "think ".into(),
            ..Default::default()
        },
        Delta {
            reasoning: "again".into(),
            ..Default::default()
        },
        Delta {
            text: "answer".into(),
            ..Default::default()
        },
        Delta {
            stop_reason: Some("stop".into()),
            ..Default::default()
        },
    ])]));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.clock = fixed_clock();
    let agent = Agent::new(opt).expect("new agent");

    let (result, error) = agent.run("think for me");
    assert!(error.is_none(), "turn failed: {:?}", error);
    assert_eq!(result.text, "answer", "reasoning leaked into the answer");

    let events = read_all(&open_store(&path));
    let reply = events
        .iter()
        .find(|e| e.typ == h_agent_core::EventType::ASSISTANT_MESSAGE.as_str())
        .expect("one assistant/message");
    let payload = reply.payload.as_ref().expect("payload");
    assert_eq!(payload["text"], json!("answer"));
    assert_eq!(payload["reasoning"], json!("think again"));
}

/// A provider that never thinks out loud leaves the member out entirely:
/// "no reasoning" must not become an empty string that looks like one.
#[test]
fn a_step_without_reasoning_has_no_member() {
    let path = temp_log("no-reasoning");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(vec![
        Delta {
            text: "plain".into(),
            ..Default::default()
        },
        Delta {
            stop_reason: Some("stop".into()),
            ..Default::default()
        },
    ])]));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.clock = fixed_clock();
    let agent = Agent::new(opt).expect("new agent");

    let (result, error) = agent.run("say something");
    assert!(error.is_none(), "turn failed: {:?}", error);
    assert_eq!(result.text, "plain");
    let events = read_all(&open_store(&path));
    let reply = events
        .iter()
        .find(|e| e.typ == h_agent_core::EventType::ASSISTANT_MESSAGE.as_str())
        .expect("one assistant/message");
    let payload = reply.payload.as_ref().expect("payload");
    assert!(
        payload.get("reasoning").is_none(),
        "empty reasoning must not be written"
    );
}

/// A tool whose result is long enough that a 32-byte cap is a real saving.
struct LongTool;

impl h_agent_agent::ToolRunner for LongTool {
    fn specs(&self) -> Vec<h_agent_llm::ToolSpec> {
        vec![h_agent_llm::ToolSpec {
            name: "echo".into(),
            description: "Echo the input at length".into(),
            schema: json!({"type": "object"}),
        }]
    }
    fn run(&self, _call: h_agent_llm::ToolCall) -> h_agent_core::Result<h_agent_agent::ToolResult> {
        Ok(h_agent_agent::ToolResult {
            output: "y".repeat(400),
            ..Default::default()
        })
    }
}

fn prune_options() -> Option<h_agent_agent::PruneOptions> {
    Some(h_agent_agent::PruneOptions {
        keep_recent: 0,
        max_output_bytes: 32,
    })
}

/// The trim reaches the wire and its exact replacement lands on the log as
/// `compaction/prune`; the original `tool/result` keeps every byte.
#[test]
fn a_trimmed_result_reaches_the_wire_and_its_prune_is_on_the_log() {
    let path = temp_log("prune-wire");
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::Deltas(tool_call_step()),
        Response::Deltas(final_step("done")),
    ]));
    let mut opt = Options::new(
        provider.clone(),
        Arc::new(open_store(&path)),
        MODEL,
        SESSION,
        WORKSPACE,
    );
    opt.system = SYSTEM.into();
    opt.tools = Some(Arc::new(LongTool));
    opt.clock = fixed_clock();
    // A line that permits the rewrite. (Both hosts in the built-in table deny
    // it: an automatic-cache line reuses the prefix it was given.)
    opt.cache = h_agent_llm::CachePolicy {
        allows_history_rewrite: true,
        ..h_agent_llm::UNKNOWN
    };
    opt.prune = prune_options();
    let (_, error) = Agent::new(opt).expect("new agent").run("ping");
    assert!(error.is_none(), "turn 1 failed: {:?}", error);

    let provider2 = Arc::new(ScriptedProvider::new(vec![Response::Deltas(final_step(
        "again",
    ))]));
    let mut opt2 = Options::new(
        provider2.clone(),
        Arc::new(open_store(&path)),
        MODEL,
        SESSION,
        WORKSPACE,
    );
    opt2.system = SYSTEM.into();
    opt2.tools = Some(Arc::new(LongTool));
    opt2.clock = fixed_clock();
    opt2.cache = h_agent_llm::CachePolicy {
        allows_history_rewrite: true,
        ..h_agent_llm::UNKNOWN
    };
    opt2.prune = prune_options();
    let (result, error) = Agent::new(opt2).expect("new agent").run("again");
    assert!(error.is_none(), "turn 2 failed: {:?}", error);
    assert_eq!(result.turn, 2);

    // What the provider saw: the result was shortened, not dropped.
    let requests = provider2.requests();
    let tool_message = requests[0]
        .messages
        .iter()
        .find(|m| m.role == h_agent_llm::Role::Tool)
        .expect("turn 2 carries the tool result");
    assert!(
        tool_message.content.len() < 400,
        "result went out untrimmed ({} bytes)",
        tool_message.content.len()
    );
    assert!(tool_message.content.contains("[pruned"));

    // What the log kept: every byte of the original result, plus one durable
    // surface row naming the exact replacement the model saw.
    let events = read_all(&open_store(&path));
    let full = "y".repeat(400);
    assert!(
        events.iter().any(|e| serde_json::to_string(&e.payload)
            .expect("payload to json")
            .contains(&full)),
        "the log no longer holds the untrimmed result"
    );
    let tool_result = events
        .iter()
        .find(|e| e.typ == "tool/result")
        .expect("the first turn wrote a tool result");
    let prune = events
        .iter()
        .find(|e| e.typ == "compaction/prune")
        .expect("the trim is on the log");
    let payload = prune.payload.as_ref().expect("payload");
    let item = payload
        .get("items")
        .and_then(|items| items.get(0))
        .expect("one replacement");
    assert_eq!(
        item.get("seq").and_then(|v| v.as_u64()),
        Some(tool_result.seq),
        "the prune points at the tool result it replaces"
    );
    assert_eq!(
        item.get("callId").and_then(|v| v.as_str()),
        tool_result
            .payload
            .as_ref()
            .and_then(|p| p.get("callId"))
            .and_then(|v| v.as_str()),
    );
    assert_eq!(item.get("bytesBefore").and_then(|v| v.as_u64()), Some(400));
    assert!(
        item.get("bytesAfter")
            .and_then(|v| v.as_u64())
            .unwrap_or(400)
            < 400
    );
    assert!(item
        .get("output")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .contains("[pruned"));
    assert!(
        payload
            .get("bytesSaved")
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
            > 300
    );

    // What the request row says: one result, and a saving that matches the wire.
    let trimmed = events
        .iter()
        .find(|e| {
            e.typ == "request/context" && e.payload.as_ref().and_then(|p| p.get("pruned")).is_some()
        })
        .expect("a request row reports the trim");
    let payload = trimmed.payload.as_ref().expect("payload");
    assert_eq!(payload.get("pruned").and_then(|v| v.as_u64()), Some(1));
    assert!(
        payload
            .get("prunedBytes")
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
            > 300
    );
}

/// A line that forbids history rewrites gets the knife taken away, and the row
/// says so instead of looking like a trim that found nothing.
#[test]
fn a_line_that_forbids_rewrites_reports_the_prune_as_blocked() {
    let path = temp_log("prune-blocked");
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::Deltas(tool_call_step()),
        Response::Deltas(final_step("done")),
    ]));
    let mut opt = Options::new(
        provider.clone(),
        Arc::new(open_store(&path)),
        MODEL,
        SESSION,
        WORKSPACE,
    );
    opt.system = SYSTEM.into();
    opt.tools = Some(Arc::new(LongTool));
    opt.clock = fixed_clock();
    // The built-in table says OpenAI's line does not allow a rewrite.
    opt.cache = h_agent_llm::policy_for("api.openai.com");
    opt.prune = prune_options();
    let (_, error) = Agent::new(opt).expect("new agent").run("ping");
    assert!(error.is_none(), "turn failed: {:?}", error);

    let events = read_all(&open_store(&path));
    let rows: Vec<_> = events
        .iter()
        .filter(|e| e.typ == "request/context")
        .collect();
    assert!(!rows.is_empty());
    for row in rows {
        let payload = row.payload.as_ref().expect("payload");
        assert_eq!(
            payload.get("pruneBlocked").and_then(|v| v.as_bool()),
            Some(true),
            "a refused prune must be visible: {}",
            payload
        );
        assert!(payload.get("pruned").is_none(), "nothing may be trimmed");
    }
}

/// The 12th identical call in one turn is refused before it reaches the runner,
/// and the log says so in the same place a real result would be.
#[test]
fn the_twelfth_identical_call_is_refused_not_run() {
    let path = temp_log("repeat-refusal");
    let mut deltas = Vec::new();
    for index in 0..13 {
        deltas.push(Delta {
            tool_call: Some(ToolCallDelta {
                index,
                id: format!("call_{index}"),
                name: "echo".into(),
                args_fragment: "{\"x\":1}".into(),
            }),
            ..Default::default()
        });
    }
    deltas.push(Delta {
        stop_reason: Some("tool_calls".into()),
        ..Default::default()
    });
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::Deltas(deltas),
        Response::Deltas(final_step("done")),
    ]));
    let tools = Arc::new(EchoTool::new());
    let mut opt = Options::new(
        provider.clone(),
        Arc::new(open_store(&path)),
        MODEL,
        SESSION,
        WORKSPACE,
    );
    opt.system = SYSTEM.into();
    opt.tools = Some(tools.clone());
    opt.clock = fixed_clock();
    let (result, error) = Agent::new(opt).expect("new agent").run("go");
    assert!(error.is_none(), "turn failed: {:?}", error);
    assert_eq!(result.reason, TURN_COMPLETED);
    assert_eq!(
        tools.call_count(),
        11,
        "the 12th and 13th calls must never reach the runner"
    );

    let events = read_all(&open_store(&path));
    let results: Vec<&h_agent_core::Event> = events
        .iter()
        .filter(|e| e.typ == h_agent_core::EventType::TOOL_RESULT.as_str())
        .collect();
    assert_eq!(results.len(), 13, "every call still gets a result");
    let refused: Vec<&&h_agent_core::Event> = results
        .iter()
        .filter(|e| {
            e.payload
                .as_ref()
                .and_then(|p| p.get("code"))
                .and_then(|c| c.as_str())
                == Some("repeat_refused")
        })
        .collect();
    assert_eq!(
        refused.len(),
        2,
        "only the calls past the limit are refused"
    );
    let payload = refused[0].payload.as_ref().expect("payload");
    assert_eq!(payload.get("ok"), Some(&json!(false)));
    assert!(
        payload
            .get("output")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .contains("12 times"),
        "the refusal names the count: {}",
        payload
    );
}

/// The first output delta leaves a measurable decode window on the message:
/// request start -> first token is `firstTokenMs`, and the rest of
/// `durationMs` is the decode time the UI divides output tokens by.
#[test]
fn first_token_ms_records_the_decode_window() {
    let path = temp_log("first-token");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(vec![
        Delta {
            text: "po".into(),
            ..Default::default()
        },
        Delta {
            text: "ng".into(),
            ..Default::default()
        },
        Delta {
            usage: Some(Usage {
                input_tokens: 11,
                output_tokens: 3,
                ..Default::default()
            }),
            ..Default::default()
        },
        Delta {
            stop_reason: Some("stop".into()),
            ..Default::default()
        },
    ])]));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    opt.clock = ticking_clock(10);
    let agent = Agent::new(opt).expect("new agent");

    let (result, error) = agent.run("ping");
    assert!(error.is_none(), "turn failed: {:?}", error);
    assert_eq!(result.text, "pong");

    let events = read_all(&open_store(&path));
    let message = events
        .iter()
        .find(|e| e.typ == h_agent_core::EventType::ASSISTANT_MESSAGE.as_str())
        .expect("assistant/message");
    let payload = message.payload.as_ref().expect("payload");
    let first = payload
        .get("firstTokenMs")
        .and_then(|value| value.as_i64())
        .expect("firstTokenMs");
    let duration = payload
        .get("durationMs")
        .and_then(|value| value.as_i64())
        .expect("durationMs");
    assert!(first > 0, "first token must be measured: {payload}");
    assert!(
        first <= duration,
        "the first token cannot be after the completed message: {payload}"
    );

    // The stream keeps every fragment boundary, not just the concatenated
    // answer: a replay can tell when each piece arrived, which a single
    // `durationMs` cannot.
    let stream = payload
        .get("stream")
        .and_then(|value| value.as_array())
        .expect("stream");
    assert_eq!(stream[0]["type"], "text-chunks");
    assert_eq!(stream[0]["texts"], json!(["po", "ng"]));
    assert!(stream[0]["time0"].as_i64().expect("time0") > 0);
    assert_eq!(
        stream[0]["dt"].as_array().expect("dt").len(),
        stream[0]["texts"].as_array().expect("texts").len() - 1,
        "a run with n fragments must carry n-1 gaps: {payload}"
    );
    let last = stream.last().expect("finish");
    assert_eq!(last["type"], "finish");
}

/// A runner whose result asks the loop to write a progress row. The payload is
/// deliberately dirty: a plugin may do the same, and the loop must sanitize it.
struct ProgressStub;

impl ToolRunner for ProgressStub {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "progress".into(),
            description: "Report progress".into(),
            schema: json!({"type": "object"}),
        }]
    }
    fn run(&self, _call: ToolCall) -> h_agent_core::Result<ToolResult> {
        Ok(ToolResult {
            output: "progress recorded".into(),
            meta: Some(json!({
                "progress": {"text": "  halfway  ", "percent": 101, "injected": true}
            })),
            ..Default::default()
        })
    }
}

struct BatchProgressStub;

impl ToolRunner for BatchProgressStub {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "batch".into(),
            description: "Run several calls".into(),
            schema: json!({"type": "object"}),
        }]
    }
    fn run(&self, _call: ToolCall) -> h_agent_core::Result<ToolResult> {
        Ok(ToolResult {
            output: "batch ok".into(),
            meta: Some(json!({
                "progress": [
                    {"text": "  first  ", "percent": 10},
                    {"text": "second", "percent": 20}
                ]
            })),
            ..Default::default()
        })
    }
}

/// A batch forwards progress from its nested calls as an array; each valid row
/// becomes its own event, and an invalid member does not poison the others.
#[test]
fn batch_progress_emits_one_row_per_nested_report() {
    let path = temp_log("batch-progress");
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::Deltas(vec![
            Delta {
                tool_call: Some(ToolCallDelta {
                    index: 0,
                    id: "call_b".into(),
                    name: "batch".into(),
                    args_fragment: "{}".into(),
                }),
                ..Default::default()
            },
            Delta {
                stop_reason: Some("tool_calls".into()),
                ..Default::default()
            },
        ]),
        Response::Deltas(final_step("done")),
    ]));
    let mut opt = Options::new(
        provider,
        Arc::new(open_store(&path)),
        MODEL,
        SESSION,
        WORKSPACE,
    );
    opt.system = SYSTEM.into();
    opt.tools = Some(Arc::new(BatchProgressStub));
    opt.clock = fixed_clock();
    let (_, error) = Agent::new(opt).expect("new agent").run("go");
    assert!(error.is_none(), "turn failed: {:?}", error);

    let events = read_all(&open_store(&path));
    let rows: Vec<_> = events
        .iter()
        .filter(|event| event.typ == "progress/update")
        .filter_map(|event| event.payload.as_ref())
        .collect();
    assert_eq!(rows.len(), 2, "expected two progress rows: {rows:?}");
    assert_eq!(rows[0].get("text"), Some(&json!("first")));
    assert_eq!(rows[0].get("percent"), Some(&json!(10)));
    assert_eq!(rows[1].get("text"), Some(&json!("second")));
}

/// A progress row is written by the loop, right after its tool result, with only
/// the contract members kept — and it never becomes a message the model sees.
#[test]
fn progress_meta_writes_a_row_after_the_result_and_stays_out_of_history() {
    let path = temp_log("progress-meta");
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::Deltas(vec![
            Delta {
                tool_call: Some(ToolCallDelta {
                    index: 0,
                    id: "call_1".into(),
                    name: "progress".into(),
                    args_fragment: "{\"text\":\"halfway\"}".into(),
                }),
                ..Default::default()
            },
            Delta {
                stop_reason: Some("tool_calls".into()),
                ..Default::default()
            },
        ]),
        Response::Deltas(final_step("done")),
    ]));
    let mut opt = Options::new(
        provider.clone(),
        Arc::new(open_store(&path)),
        MODEL,
        SESSION,
        WORKSPACE,
    );
    opt.system = SYSTEM.into();
    opt.tools = Some(Arc::new(ProgressStub));
    opt.clock = fixed_clock();
    let (result, error) = Agent::new(opt).expect("new agent").run("go");
    assert!(error.is_none(), "turn failed: {:?}", error);
    assert_eq!(result.reason, TURN_COMPLETED);

    let events = read_all(&open_store(&path));
    let result_at = events
        .iter()
        .position(|e| e.typ == h_agent_core::EventType::TOOL_RESULT.as_str())
        .expect("a tool result");
    let progress_at = events
        .iter()
        .position(|e| e.typ == "progress/update")
        .expect("a progress row");
    assert_eq!(
        progress_at,
        result_at + 1,
        "the row follows the result it explains"
    );
    let payload = events[progress_at].payload.as_ref().expect("payload");
    assert_eq!(payload.get("text"), Some(&json!("halfway")));
    assert_eq!(payload.get("percent"), None, "101 is not a percent");
    assert_eq!(payload.get("injected"), None, "unknown members are dropped");

    let requests = provider.requests();
    assert_eq!(
        requests[1].messages.len(),
        4,
        "system, user, assistant call, tool result — a progress message would be a fifth: {:?}",
        requests[1].messages
    );
    let history = serde_json::to_string(&requests[1].messages).expect("serialize history");
    assert!(
        history.contains("progress recorded") && !history.contains("\"content\":\"halfway\""),
        "the model sees the tool result, never the row: {history}"
    );
}

/// The output cap is a request member, not a suggestion: it must reach the
/// provider on the first request and stay absent when the operator left it at
/// the provider default.
#[test]
fn max_tokens_reaches_the_provider_only_when_configured() {
    let path = temp_log("max-tokens");
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(final_step(
        "done",
    ))]));
    let mut opt = Options::new(
        provider.clone(),
        Arc::new(open_store(&path)),
        MODEL,
        SESSION,
        WORKSPACE,
    );
    opt.system = SYSTEM.into();
    opt.max_tokens = Some(128);
    let (_, error) = Agent::new(opt).expect("new agent").run("go");
    assert!(error.is_none(), "turn failed: {:?}", error);
    assert_eq!(provider.requests()[0].max_tokens, Some(128));

    let path = temp_log("max-tokens-default");
    let provider = Arc::new(ScriptedProvider::new(vec![Response::Deltas(final_step(
        "done",
    ))]));
    let mut opt = Options::new(
        provider.clone(),
        Arc::new(open_store(&path)),
        MODEL,
        SESSION,
        WORKSPACE,
    );
    opt.system = SYSTEM.into();
    let (_, error) = Agent::new(opt).expect("new agent").run("go");
    assert!(error.is_none(), "turn failed: {:?}", error);
    assert_eq!(
        provider.requests()[0].max_tokens,
        None,
        "the default must stay the provider's default"
    );
}

#[test]
fn the_oldest_image_is_offloaded_and_recorded_once() {
    let path = temp_log("image-offload");
    let store = open_store(&path);
    let provider = Arc::new(ScriptedProvider::new(vec![
        Response::Deltas(final_step("one")),
        Response::Deltas(final_step("two")),
        Response::Deltas(final_step("three")),
    ]));
    let mut opt = Options::new(provider, Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.system = SYSTEM.into();
    opt.clock = fixed_clock();
    opt.attachments = Some(Arc::new(|_| {
        vec![ContentPart::image("image/png", vec![9u8; 4])]
    }));
    opt.context.max_images = 1;
    opt.context.max_image_bytes = 0;
    let agent = Agent::new(opt).expect("new agent");

    let (first, error) = agent.run("first image");
    assert!(error.is_none(), "first turn failed: {error:?}");
    assert_eq!(first.text, "one");
    let (second, error) = agent.run("second image");
    assert!(error.is_none(), "second turn failed: {error:?}");
    assert_eq!(second.text, "two");
    let (third, error) = agent.run("third image");
    assert!(error.is_none(), "third turn failed: {error:?}");
    assert_eq!(third.text, "three");

    let events = read_all(&open_store(&path));
    let offloads: Vec<&Event> = events
        .iter()
        .filter(|event| event.typ == EventType::IMAGE_OFFLOAD.as_str())
        .collect();
    assert_eq!(offloads.len(), 1, "one image was over the budget");
    let payload = offloads[0].payload.as_ref().expect("payload");
    let first_user = events
        .iter()
        .find(|event| event.typ == EventType::USER_MESSAGE.as_str())
        .expect("first user message");
    assert_eq!(
        payload.get("seq").and_then(|value| value.as_u64()),
        Some(first_user.seq)
    );
    assert_eq!(
        payload.get("part").and_then(|value| value.as_u64()),
        Some(0)
    );
    assert_eq!(
        payload.get("reason").and_then(|value| value.as_str()),
        Some("image_budget")
    );
}
