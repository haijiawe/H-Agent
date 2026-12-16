//! A turn that actually calls a tool, assembled from the façade alone.
//!
//! `minimal_agent.rs` proves a fork can run a reply. This file proves the next
//! thing a fork does: advertise a tool, have the model call it, run it, and see
//! the pair land in the log. Everything below is a name `haijiawe_kernel`
//! re-exports, so the test is also the compile-time check that a host needs no
//! hidden crate — in particular no `serde_json` — to build a `ToolSpec`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use haijiawe_kernel::{
    Agent, AgentOptions, Delta, Event, EventLog, EventType, Provider, Request, Result, Store,
    StoreOptions, Stream, ToolCall, ToolCallDelta, ToolResult, ToolRunner, ToolSpec,
};

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("haijiawe-kernel-{tag}-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// A provider with no wire behind it: call the tool first, then answer.
struct TwoStep {
    calls: AtomicUsize,
}

struct CannedStream {
    deltas: std::vec::IntoIter<Delta>,
}

impl Stream for CannedStream {
    fn recv(&mut self) -> Result<Option<Delta>> {
        Ok(self.deltas.next())
    }

    fn close(&mut self) {}
}

impl Provider for TwoStep {
    fn stream(&self, _request: &Request) -> Result<Box<dyn Stream>> {
        let step = self.calls.fetch_add(1, Ordering::Relaxed);
        let deltas = if step == 0 {
            vec![
                Delta {
                    tool_call: Some(ToolCallDelta {
                        index: 0,
                        id: "call-1".to_owned(),
                        name: "echo".to_owned(),
                        args_fragment: "{\"text\":\"hi\"}".to_owned(),
                    }),
                    ..Delta::default()
                },
                Delta {
                    stop_reason: Some("tool_calls".to_owned()),
                    ..Delta::default()
                },
            ]
        } else {
            vec![
                Delta {
                    text: "done".to_owned(),
                    ..Delta::default()
                },
                Delta {
                    stop_reason: Some("stop".to_owned()),
                    ..Delta::default()
                },
            ]
        };
        Ok(Box::new(CannedStream {
            deltas: deltas.into_iter(),
        }))
    }
}

/// The tool the model is told about, and the tool that answers the call.
struct Echo {
    spec: ToolSpec,
}

impl ToolRunner for Echo {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![self.spec.clone()]
    }

    fn run(&self, call: ToolCall) -> Result<ToolResult> {
        Ok(ToolResult {
            output: format!("echo {} -> {}", call.name, call.args),
            is_error: false,
            code: "ok".to_owned(),
            ..ToolResult::default()
        })
    }
}

#[test]
fn a_fork_runs_a_tool_call_through_the_facade_alone() {
    let temp = TempDir::new("tool-turn");
    let log_path = temp.path.join("session.log");
    let store = Store::open(
        log_path,
        StoreOptions {
            sync_every: 1,
            no_fsync: true,
        },
    )
    .expect("open the log");
    store
        .append(&Event::new("sess-1", EventType::SESSION_START, None))
        .expect("append session/start");
    let log: Arc<dyn EventLog> = Arc::new(store);

    let mut options = AgentOptions::new(
        Arc::new(TwoStep {
            calls: AtomicUsize::new(0),
        }),
        Arc::clone(&log),
        "test-model",
        "sess-1",
        "/workspace",
    );
    options.system = "you are a test".to_owned();
    options.tools = Some(Arc::new(Echo {
        spec: ToolSpec::of("echo", "returns the arguments it was given"),
    }));
    let agent = Agent::new(options).expect("build the agent");

    let (result, error) = agent.run("call the tool");
    assert!(error.is_none(), "the turn failed: {error:?}");
    assert_eq!(result.text, "done", "the second step's text is the answer");

    let events = log.read_all().expect("read the log back");
    let kinds: Vec<&str> = events.iter().map(|event| event.typ.as_str()).collect();
    for expected in [
        "turn/start",
        "tool/call",
        "tool/result",
        "assistant/message",
    ] {
        assert!(
            kinds.contains(&expected),
            "the turn did not record {expected:?}; it recorded {kinds:?}"
        );
    }
    assert_eq!(
        &kinds[kinds.len().saturating_sub(2)..],
        &["turn/end", "agent/status"]
    );

    // The pair must agree on the call id, and the result must carry the bytes
    // the tool returned — not a re-derivation of them.
    let call = events
        .iter()
        .find(|event| event.typ == "tool/call")
        .expect("tool/call");
    let outcome = events
        .iter()
        .find(|event| event.typ == "tool/result")
        .expect("tool/result");
    let call = call
        .payload
        .as_ref()
        .map(|value| value.to_string())
        .unwrap_or_default();
    let outcome = outcome
        .payload
        .as_ref()
        .map(|value| value.to_string())
        .unwrap_or_default();
    assert!(
        call.contains("call-1") && call.contains("echo"),
        "tool/call does not name the call it recorded: {call}"
    );
    assert!(
        outcome.contains("call-1"),
        "tool/result does not point at the call it answers: {outcome}"
    );
    assert!(
        outcome.contains("hi"),
        "tool/result does not carry what the tool returned: {outcome}"
    );
}
