//! 批次结算：一个工具可以宣告「本轮到此为止」，取消也不再留下没有结果的调用。
//!
//! 两条不变式靠这里守：日志里每个 tool/call 都有对应的 tool/result（配对），
//! 而没跑的那一条必须能被读者一眼认出是「没跑」而不是「失败了」。

mod common;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use haijiawe_agent::{Agent, Cancel, Options, ToolResult, ToolRunner};
use haijiawe_core::EventType;
use haijiawe_llm::{Delta, ToolCall, ToolCallDelta, ToolSpec};
use serde_json::json;

use common::{open_store, read_all, temp_log, Response, ScriptedProvider};

const MODEL: &str = "fake-model";
const SESSION: &str = "s_test";
const WORKSPACE: &str = "/work/h";

/// 一个串行 runner：可以按 call id 让某一条结果带 conclude，也可以按 call id
/// 触发取消。串行是故意的——只有串行才能证明「后面的调用没有派发出去」。
struct Settler {
    ran: Mutex<Vec<String>>,
    conclude_on: Option<String>,
    cancel_on: Option<(String, Cancel)>,
    after_conclude_ran: AtomicBool,
    runs: AtomicUsize,
}

impl Settler {
    fn new(conclude_on: Option<&str>, cancel_on: Option<(&str, Cancel)>) -> Self {
        Self {
            ran: Mutex::new(Vec::new()),
            conclude_on: conclude_on.map(str::to_string),
            cancel_on: cancel_on.map(|(id, cancel)| (id.to_string(), cancel)),
            after_conclude_ran: AtomicBool::new(false),
            runs: AtomicUsize::new(0),
        }
    }

    fn ran(&self) -> Vec<String> {
        self.ran.lock().expect("ran lock").clone()
    }

    fn runs(&self) -> usize {
        self.runs.load(Ordering::SeqCst)
    }

    fn ran_after_conclude(&self) -> bool {
        self.after_conclude_ran.load(Ordering::SeqCst)
    }
}

impl ToolRunner for Settler {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "step".into(),
            description: "do one thing".into(),
            schema: json!({"type": "object"}),
        }]
    }

    fn run(&self, call: ToolCall) -> haijiawe_core::Result<ToolResult> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        if self.conclude_on.as_deref() == Some(call.id.as_str()) {
            self.after_conclude_ran.store(true, Ordering::SeqCst);
        }
        self.ran.lock().expect("ran lock").push(call.id.clone());
        if let Some((id, cancel)) = &self.cancel_on {
            if id == &call.id {
                // 执行到这一条时用户按了停止：这条本身跑完了，后面的不该再派发。
                cancel.cancel();
            }
        }
        let mut result = ToolResult {
            output: format!("done {}", call.id),
            ..Default::default()
        };
        if self.conclude_on.as_deref() == Some(call.id.as_str()) {
            result.meta = Some(json!({"conclude": true}));
        }
        Ok(result)
    }
}

/// 一步要三条同工具的调用（默认串行），后面再跟一个文本步。
fn scripted(ids: &[&str]) -> Vec<Response> {
    let mut deltas: Vec<Delta> = ids
        .iter()
        .enumerate()
        .map(|(index, id)| Delta {
            tool_call: Some(ToolCallDelta {
                index,
                id: (*id).to_string(),
                name: "step".into(),
                args_fragment: "{}".into(),
            }),
            ..Default::default()
        })
        .collect();
    deltas.push(Delta {
        stop_reason: Some("tool_calls".into()),
        ..Default::default()
    });
    vec![
        Response::Deltas(deltas),
        Response::Deltas(vec![
            Delta {
                text: "done".into(),
                ..Default::default()
            },
            Delta {
                stop_reason: Some("stop".into()),
                ..Default::default()
            },
        ]),
    ]
}

fn run_settler(
    tag: &str,
    ids: &[&str],
    conclude_on: Option<&str>,
    cancel: Option<Cancel>,
) -> (
    Arc<Settler>,
    Arc<ScriptedProvider>,
    Vec<haijiawe_core::Event>,
    Option<haijiawe_core::Error>,
) {
    let path = temp_log(tag);
    let store = open_store(&path);
    let provider: Arc<ScriptedProvider> = Arc::new(ScriptedProvider::new(scripted(ids)));
    let cancel_pair = match (&cancel, conclude_on) {
        (Some(c), _) => Some(("c1", c.clone())),
        _ => None,
    };
    let runner = Arc::new(Settler::new(conclude_on, cancel_pair));
    let mut opt = Options::new(provider.clone(), Arc::new(store), MODEL, SESSION, WORKSPACE);
    opt.tools = Some(runner.clone());
    if let Some(c) = cancel {
        opt.cancel = c;
    }
    let agent = Agent::new(opt).expect("new agent");
    let (_result, error) = agent.run("go");
    let events = read_all(&open_store(&path));
    (runner, provider, events, error)
}

fn results(events: &[haijiawe_core::Event]) -> Vec<(String, bool, String)> {
    events
        .iter()
        .filter(|e| e.typ == EventType::TOOL_RESULT.0)
        .map(|e| {
            let p = e.payload.as_ref().expect("payload");
            let id = p
                .get("callId")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let ok = p.get("ok").and_then(|v| v.as_bool()).unwrap_or(true);
            let code = p
                .get("code")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            (id, ok, code)
        })
        .collect()
}

/// 第二条宣告本轮结束：第三条不许再跑，但三条结果都要在日志里。
#[test]
fn a_concluding_result_stops_the_rest_of_the_batch() {
    let (runner, provider, events, error) =
        run_settler("settle-conclude", &["c0", "c1", "c2"], Some("c1"), None);
    assert!(error.is_none(), "turn failed: {:?}", error);
    assert_eq!(
        runner.ran(),
        vec!["c0", "c1"],
        "c2 must never be dispatched"
    );
    assert_eq!(runner.runs(), 2);
    let rows = results(&events);
    assert_eq!(
        rows,
        vec![
            ("c0".to_string(), true, String::new()),
            ("c1".to_string(), true, String::new()),
            ("c2".to_string(), false, "skipped".to_string()),
        ],
        "the skipped record must name the code, in call order"
    );
    // 结束在一句话之后：模型不再被问第二次。
    assert_eq!(
        provider.requests().len(),
        1,
        "no second step should be asked"
    );
}

/// 取消发生在第二条：三条结果都要落盘，第三条标 cancelled，返回值仍是取消。
#[test]
fn cancellation_leaves_no_orphan_tool_call() {
    let cancel = Cancel::default();
    let (runner, provider, events, error) =
        run_settler("settle-cancel", &["c0", "c1", "c2"], None, Some(cancel));
    let error = error.expect("a cancelled turn returns an error");
    assert!(
        haijiawe_agent::is_cancelled(&error),
        "expected cancel: {error:?}"
    );
    assert_eq!(runner.ran(), vec!["c0", "c1"]);
    let rows = results(&events);
    assert_eq!(
        rows.len(),
        3,
        "every tool/call needs a tool/result: {rows:?}"
    );
    assert_eq!(rows[2].0, "c2");
    assert_eq!(
        rows[2].2, "cancelled",
        "the record must say cancellation, not a tool failure"
    );
    assert_eq!(provider.requests().len(), 1);
}

/// 没有 conclude、没有取消时，行为和以前逐字一致：三条都跑，模型被问第二次。
#[test]
fn a_plain_batch_is_untouched() {
    let (runner, provider, events, error) =
        run_settler("settle-plain", &["c0", "c1", "c2"], None, None);
    assert!(error.is_none(), "turn failed: {:?}", error);
    assert_eq!(runner.ran(), vec!["c0", "c1", "c2"]);
    assert!(!runner.ran_after_conclude(), "nothing concluded");
    let rows = results(&events);
    assert!(rows.iter().all(|(_, ok, code)| *ok && code.is_empty()));
    assert_eq!(provider.requests().len(), 2, "the loop keeps going");
}
