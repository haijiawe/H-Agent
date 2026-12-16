//! The kernel, used the way a fork would use it.
//!
//! Nothing below imports a crate the façade does not re-export: the provider is
//! this file's own wire, the log is the shipped `Store`, and the turn runs
//! through `Agent`. If one of those names stops being exported, this file stops
//! compiling — which is the point. `crates/kernel/README.md` promises the
//! surface is enough to run a turn; a promise nobody compiles is a wish.
//!
//! What is deliberately *not* here: a tool, a workbench, a config file. This is
//! the smallest assembly that produces a real event log, so a failure here is
//! about the kernel and not about the CLI.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use haijiawe_kernel::{
    Agent, AgentOptions, Delta, Event, EventLog, EventType, Provider, Request, Result, Store,
    StoreOptions, Stream,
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

/// A provider with no wire behind it: one canned reply, then a clean end.
struct Canned {
    reply: String,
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

impl Provider for Canned {
    fn stream(&self, _request: &Request) -> Result<Box<dyn Stream>> {
        Ok(Box::new(CannedStream {
            deltas: vec![
                Delta {
                    text: self.reply.clone(),
                    ..Delta::default()
                },
                Delta {
                    stop_reason: Some("stop".to_owned()),
                    ..Delta::default()
                },
            ]
            .into_iter(),
        }))
    }
}

#[test]
fn a_fork_runs_a_turn_through_the_facade_alone() {
    let temp = TempDir::new("turn");
    let event_log = temp.path.join("session.log");
    let store = Store::open(
        &event_log,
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
        Arc::new(Canned {
            reply: "pong!".to_owned(),
        }),
        Arc::clone(&log),
        "test-model",
        "sess-1",
        "/workspace",
    );
    options.system = "you are a test".to_owned();
    let agent = Agent::new(options).expect("build the agent");

    let (result, error) = agent.run("ping");
    assert!(error.is_none(), "the turn failed: {error:?}");
    assert_eq!(result.text, "pong!", "the reply did not come back");

    let events = log.read_all().expect("read the log back");
    let kinds: Vec<&str> = events.iter().map(|event| event.typ.as_str()).collect();
    for expected in ["turn/start", "llm/call", "assistant/message", "turn/end"] {
        assert!(
            kinds.contains(&expected),
            "the turn did not record {expected:?}; it recorded {kinds:?}"
        );
    }
    assert_eq!(
        &kinds[kinds.len().saturating_sub(2)..],
        &["turn/end", "agent/status"],
        "a finished turn closes with turn/end and then returns to idle; it recorded {kinds:?}"
    );

    let reply = events
        .iter()
        .find(|event| event.typ == "assistant/message")
        .expect("assistant/message");
    let payload = reply
        .payload
        .as_ref()
        .map(|payload| payload.to_string())
        .unwrap_or_default();
    assert!(
        payload.contains("pong!"),
        "the recorded reply does not carry the text: {payload}"
    );
}
