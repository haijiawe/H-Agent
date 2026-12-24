//! `h-agent web` — serve the browser UI on loopback.
//!
//! Layer L3. Ported from `forge-go/cmd/forge/web.go`. The server owns every log
//! append; this runner owns only the model loop and answering approvals by
//! polling the log through a DecisionWatcher. Prompt events are written by the
//! HTTP layer, so the agent adopts the open turn (`prompt_recorded = true`).

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use h_agent_agent::{EventLog, Options as AgentOptions, ProviderSummarizer};
use h_agent_config::Config;
use h_agent_core::{event::parse_log, Event, EventType, Result};
use h_agent_llm::Provider;
use h_agent_protocol::decision;
use h_agent_protocol::{CreateSessionRequest, CreateSessionResponse};
use h_agent_sandbox::{mode_from_str, Mode as SandboxMode, Spec as SandboxSpec};
use h_agent_server::{Options as ServerOptions, TurnContext, TurnRunner};
use h_agent_session::DecisionWatcher;

use h_agent_tool::{ApprovalRequest, Approver};
use serde_json::json;

use crate::chat::{AlwaysApprover, RecordingApprover};
use crate::reorder_flags;
use crate::resident::SessionLease;
use crate::VERSION;

const EXIT_OK: i32 = 0;
const EXIT_FAILURE: i32 = 1;
const EXIT_USAGE: i32 = 2;

const WEB_USAGE: &str = "usage: h-agent web [flags]\n\n\
Serve the browser UI on loopback (default 127.0.0.1:8420).\n\n\
  --addr <host:port>  listen address (loopback only)\n\
  --model <name>      model to use (otherwise config.json's \"model\")\n\
  --workspace <dir>   workspace root (default current directory)\n\
  --no-browser        do not open the browser\n\
  --sandbox <mode>    read-only, workspace-write or full-access\n\
  --ssh <target>      run shell commands on an OpenSSH host (requires --sandbox full-access and --ssh-workspace)\n\
  --ssh-workspace <dir> absolute remote directory commands run in\n\
  --ssh-fs            make the browser files, editor, diff, search and terminal use --ssh-workspace\n\
  --ssh-sandbox       confine remote shell commands with bubblewrap on the SSH host (workspace-write only)\n\
  --ssh-port <n>      non-default OpenSSH port (with --ssh; otherwise uses ~/.ssh/config)\n\
  --ssh-identity <path> identity file passed to OpenSSH as -i (with --ssh)\n\
  --approve <mode>    web, auto, never or always (default web; auto lets the model review each call and falls back to the browser on deny/error)\n\
  --workbench <slug>  capability pack to start in (default general)\n\n\
exit: 0 clean shutdown, 1 error, 2 usage error, 130 interrupted\n";

const WEB_VALUE_FLAGS: &[&str] = &[
    "addr",
    "model",
    "workspace",
    "sandbox",
    "ssh",
    "ssh-workspace",
    "ssh-port",
    "ssh-identity",
    "approve",
    "workbench",
];
const DEFAULT_ADDR: &str = "127.0.0.1:8420";
/// Below this many log records the web surface does not attempt compaction: a
/// short session would lose a turn or two while paying for a provider call and
/// appending a record that can never be removed.
const WEB_COMPACT_MESSAGE_EVENTS: u64 = 200;
const READY_TIMEOUT: Duration = Duration::from_secs(5);
/// Host-side deadline for browser approvals and questions. The request payload
/// carries it as `timeoutMs`; the server owns the timer so interacting with the
/// card can hold it, and the CLI simply waits for the decision the server writes.
const APPROVAL_TIMEOUT: Duration = Duration::from_secs(30);
const APPROVAL_POLL: Duration = Duration::from_millis(150);

mod approvals;
mod desktop;
mod log;
mod options;
mod resume;
mod run;
mod runner;
mod session_message;

pub(crate) use options::{parse_web_flags, WebOptions};

use approvals::*;
use log::*;
use options::*;
#[cfg(all(test, windows))]
use run::plain_workspace;
use runner::*;

pub use run::run;

/// Locks a web-runner mutex, recovering the data if another thread panicked
/// while holding it. The guarded values are plain handles (runner cache, turn
/// slots, host map, cancel flags, model/effort strings), so a poisoned lock
/// must not take the whole web host down; callers re-check what they need.
pub(super) fn lock_recover<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as TestMutex;

    /// Tests that assert exact host-build counts share a process-wide epoch.
    /// Serialise them with the one test that bumps that epoch; otherwise a
    /// concurrent bump turns a legitimate reuse into a rebuild.
    static EPOCH_LOCK: TestMutex<()> = TestMutex::new(());

    fn epoch_guard() -> std::sync::MutexGuard<'static, ()> {
        EPOCH_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_string()).collect()
    }

    /// The regression that cost a whole evening: a turn stalled forever because
    /// the tool-wiring note was written to stderr, which was a pipe nobody was
    /// draining. The note must land in a file, and an empty note list must not
    /// create one.
    #[test]
    fn diagnostics_go_to_a_file_and_not_to_stderr() {
        let dir = std::env::temp_dir().join(format!("h-agent-web-notes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");

        note_diagnostics(&dir, &[]);
        assert!(
            !dir.join("web.log").exists(),
            "an empty note list must not create a diagnostics file"
        );

        note_diagnostics(&dir, &["skill: root missing".to_string()]);
        note_diagnostics(&dir, &["mcp server skipped: boom".to_string()]);
        let text = std::fs::read_to_string(dir.join("web.log")).expect("diagnostics file");
        assert!(text.contains("h-agent web: skill: root missing"), "{text}");
        assert!(
            text.contains("h-agent web: mcp server skipped: boom"),
            "{text}"
        );
        assert_eq!(
            text.lines().count(),
            2,
            "each note is one line and appends: {text}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn flags_and_positional_rejection() {
        let mut err = Vec::new();
        assert_eq!(
            run(&args(&["extra"]), &mut Vec::new(), &mut err),
            EXIT_USAGE
        );
        assert!(String::from_utf8_lossy(&err).contains("takes flags only"));
    }

    #[test]
    fn child_approval_writes_one_parent_request_and_waits_for_the_click() {
        use h_agent_session::{Options as StoreOptions, Store};
        use h_agent_tool::Call;

        let dir =
            std::env::temp_dir().join(format!("h-agent-web-child-approval-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("session.jsonl");
        let store: Arc<Store> =
            Arc::new(Store::open(&path, StoreOptions::default()).expect("store"));
        store
            .append(&crate::chat::step_event(
                "s-child",
                7,
                1,
                EventType::TURN_START,
                json!({}),
            ))
            .expect("turn start");

        let approver = WebChildApprover {
            log: Arc::clone(&store) as Arc<dyn EventLog>,
            session: "s-child".to_string(),
            path: path.clone(),
            cancel: h_agent_agent::Cancel::default(),
        };
        let clicker = {
            let store = Arc::clone(&store);
            thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(5);
                loop {
                    let events = store.read_all().expect("read");
                    if let Some(request) = events
                        .iter()
                        .find(|event| event.typ == EventType::APPROVAL_REQUEST.as_str())
                    {
                        let id = request
                            .payload
                            .as_ref()
                            .and_then(|payload| payload.get("approvalId"))
                            .and_then(|value| value.as_str())
                            .expect("approval id")
                            .to_string();
                        store
                            .append(&crate::chat::step_event(
                                "s-child",
                                7,
                                1,
                                EventType::APPROVAL_DECISION,
                                json!({
                                    "approvalId": id,
                                    "callId": "child-call-1",
                                    "decision": "allow",
                                    "decidedBy": "user",
                                }),
                            ))
                            .expect("decision");
                        return;
                    }
                    assert!(Instant::now() < deadline, "the child never asked");
                    thread::sleep(Duration::from_millis(10));
                }
            })
        };

        let answer = approver.approve(ApprovalRequest {
            call: Call::new(
                "child-call-1",
                "web_fetch",
                json!({"url": "https://example.com"}),
                "/ws",
            ),
            reason: "network access".to_string(),
            approval_id: String::new(),
        });
        assert_eq!(answer, Ok(true), "the click is the answer");
        clicker.join().expect("clicker");

        let events = store.read_all().expect("read");
        let requests: Vec<_> = events
            .iter()
            .filter(|event| event.typ == EventType::APPROVAL_REQUEST.as_str())
            .collect();
        assert_eq!(requests.len(), 1, "one child call, one parent card");
        assert_eq!(requests[0].turn, 7, "the card belongs to the open turn");
        assert_eq!(
            requests[0]
                .payload
                .as_ref()
                .and_then(|payload| payload.get("from"))
                .and_then(|value| value.as_str()),
            Some("subagent")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn verbatim_workspace_is_plain_for_child_processes() {
        assert_eq!(
            plain_workspace(std::path::PathBuf::from(r"\\?\E:\work\h")),
            std::path::PathBuf::from(r"E:\work\h"),
        );
        assert_eq!(
            plain_workspace(std::path::PathBuf::from(r"\\?\UNC\server\share\work")),
            std::path::PathBuf::from(r"\\server\share\work"),
        );
    }

    #[test]
    fn approve_prompt_is_rejected_with_web_hint() {
        let mut err = Vec::new();
        let code = run(&args(&["--approve", "prompt"]), &mut Vec::new(), &mut err);
        assert_eq!(code, EXIT_USAGE);
        let text = String::from_utf8_lossy(&err);
        assert!(text.contains("--approve=prompt"), "{text}");
        assert!(text.contains("--approve=web"), "{text}");
    }

    #[test]
    fn approve_unknown_is_rejected() {
        let mut err = Vec::new();
        assert_eq!(
            run(&args(&["--approve=bogus"]), &mut Vec::new(), &mut err),
            EXIT_USAGE
        );
        assert!(String::from_utf8_lossy(&err).contains("use web, auto, never or always"));
    }

    #[test]
    fn approve_modes() {
        let mut err = Vec::new();
        assert_eq!(web_approve_mode("", &mut err), Ok(WebApproveMode::Web));
        assert_eq!(web_approve_mode("web", &mut err), Ok(WebApproveMode::Web));
        assert_eq!(web_approve_mode("auto", &mut err), Ok(WebApproveMode::Auto));
        assert_eq!(
            web_approve_mode("never", &mut err),
            Ok(WebApproveMode::Never)
        );
        assert_eq!(
            web_approve_mode("always", &mut err),
            Ok(WebApproveMode::Always)
        );
    }

    #[test]
    fn approval_caps_only_offer_what_the_flag_allows() {
        assert_eq!(WebApproveMode::Never.allowed(), vec!["never"]);
        assert_eq!(WebApproveMode::Web.allowed(), vec!["never", "web", "auto"]);
        assert_eq!(
            WebApproveMode::Always.allowed(),
            vec!["never", "web", "auto", "always"]
        );
        assert!(WebApproveMode::Never.rank() < WebApproveMode::Web.rank());
        assert_eq!(WebApproveMode::Web.rank(), WebApproveMode::Auto.rank());
        assert!(WebApproveMode::Auto.rank() < WebApproveMode::Always.rank());
    }

    #[test]
    fn parse_flags_after_value_and_equals() {
        let parsed = parse_web_flags(
            &args(&["--model", "m1", "--approve=never", "--no-browser"]),
            &mut Vec::new(),
        )
        .expect("flags parse");
        assert_eq!(parsed.model, "m1");
        assert_eq!(parsed.approve, "never");
        assert!(parsed.no_browser);
        assert_eq!(parsed.addr, DEFAULT_ADDR);

        let parsed = parse_web_flags(
            &args(&["--ssh", "deploy@host", "--ssh-workspace=/srv/repo"]),
            &mut Vec::new(),
        )
        .expect("ssh flags parse");
        assert_eq!(parsed.ssh, "deploy@host");
        assert_eq!(parsed.ssh_workspace, "/srv/repo");

        let parsed = parse_web_flags(
            &args(&[
                "--ssh",
                "deploy@host",
                "--ssh-workspace",
                "/srv/repo",
                "--ssh-port",
                "2222",
                "--ssh-identity",
                "/home/me/.ssh/id_ed25519",
                "--ssh-fs",
            ]),
            &mut Vec::new(),
        )
        .expect("extended ssh flags parse");
        assert_eq!(parsed.ssh_port, Some(2222));
        assert_eq!(parsed.ssh_identity, "/home/me/.ssh/id_ed25519");
        assert!(parsed.ssh_fs);
    }

    #[test]
    fn a_bad_ssh_port_is_a_usage_error_at_parse_time() {
        let mut err = Vec::new();
        let code = parse_web_flags(&args(&["--ssh-port", "0"]), &mut err)
            .expect_err("zero is out of range");
        assert_eq!(code, EXIT_USAGE);
        assert!(String::from_utf8_lossy(&err).contains("--ssh-port"));
    }

    // -----------------------------------------------------------------------
    // Compaction on the web surface
    // -----------------------------------------------------------------------

    /// A provider that answers every request with one delta and then closes.
    /// The summarizer never offers tools, so a single text delta is a complete
    /// answer for it.
    struct FixedProvider(String);

    struct FixedStream {
        text: Option<String>,
    }

    impl h_agent_llm::Stream for FixedStream {
        fn recv(&mut self) -> Result<Option<h_agent_llm::Delta>> {
            Ok(self.text.take().map(|text| h_agent_llm::Delta {
                text,
                ..Default::default()
            }))
        }
        fn close(&mut self) {}
    }

    impl Provider for FixedProvider {
        fn stream(&self, _request: &h_agent_llm::Request) -> Result<Box<dyn h_agent_llm::Stream>> {
            Ok(Box::new(FixedStream {
                text: Some(self.0.clone()),
            }))
        }
    }

    /// Records every request so a test can inspect the tools and system prompt
    /// the real wiring produced.
    struct CapturingProvider {
        seen: Arc<Mutex<Vec<h_agent_llm::Request>>>,
        text: String,
    }

    impl Provider for CapturingProvider {
        fn stream(&self, request: &h_agent_llm::Request) -> Result<Box<dyn h_agent_llm::Stream>> {
            self.seen.lock().expect("requests").push(request.clone());
            Ok(Box::new(FixedStream {
                text: Some(self.text.clone()),
            }))
        }
    }

    /// Answers the turn with text, and the post-turn extractor with JSON. The
    /// two calls share a provider in production, so the test uses the same
    /// shape and tells them apart by the extractor's own system prompt.
    struct TurnAndMemoryProvider;

    struct TurnAndMemoryStream {
        text: Option<String>,
    }

    impl h_agent_llm::Stream for TurnAndMemoryStream {
        fn recv(&mut self) -> Result<Option<h_agent_llm::Delta>> {
            Ok(self.text.take().map(|text| h_agent_llm::Delta {
                text,
                ..Default::default()
            }))
        }
        fn close(&mut self) {}
    }

    impl Provider for TurnAndMemoryProvider {
        fn stream(&self, request: &h_agent_llm::Request) -> Result<Box<dyn h_agent_llm::Stream>> {
            let system = request
                .messages
                .first()
                .map(|message| message.content.as_str())
                .unwrap_or("");
            let text = if system.contains("extract durable memories") {
                json!({
                    "memories": [{
                        "text": "这个项目的提交信息一律用中文。",
                        "scope": "project",
                        "confidence": 0.95
                    }]
                })
                .to_string()
            } else {
                "answer".to_string()
            };
            Ok(Box::new(TurnAndMemoryStream { text: Some(text) }))
        }
    }

    /// The web surface must fold history the same way the CLI does: one summary
    /// record that replaces a run of complete turns, written through the server
    /// because the server owns the seq counter.
    ///
    /// The claim this test pins is the one the README used to get wrong. The
    /// summary lands *in the current turn*, appended after the HTTP layer's
    /// `turn/start` + `user/message`; the plan's `replaces` stops at the last
    /// closed turn, so the open tail is re-applied after the summary by
    /// projection. Nothing is deferred to the next turn.
    #[test]
    fn web_compaction_folds_closed_turns_into_one_summary() {
        let dir = std::env::temp_dir().join(format!("h-agent-web-compact-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");

        let server = Arc::new(
            h_agent_server::Server::new(ServerOptions {
                addr: "127.0.0.1:0".to_string(),
                data_dir: dir.clone(),
                version: "test".to_string(),
                token: "test-token".to_string(),
                ..ServerOptions::default()
            })
            .expect("server"),
        );
        let session = "web_compact_session";
        server
            .append_event(
                session,
                &Event::new(session, EventType::SESSION_START, Some(json!({}))),
            )
            .expect("session/start");

        // 60 complete turns of four events each: comfortably over the 200-record
        // floor and an exact multiple of a turn, so the plan's `to` is the last
        // turn/end and nothing has to be guessed.
        for turn in 1..=60u32 {
            for typ in [
                EventType::TURN_START,
                EventType::USER_MESSAGE,
                EventType::ASSISTANT_MESSAGE,
                EventType::TURN_END,
            ] {
                // The summarizer projects `text`, so a fixture that only carries
                // `turn` projects to zero messages and the summarizer answers an
                // empty string without an error. Seed what the product writes.
                let text = format!("turn {turn} of the fold");
                let payload = match typ {
                    EventType::USER_MESSAGE => json!({ "text": text }),
                    EventType::ASSISTANT_MESSAGE => json!({ "text": text }),
                    _ => json!({ "turn": turn }),
                };
                let mut event = Event::new(session, typ, Some(payload));
                event.turn = turn;
                server.append_event(session, &event).expect("seed event");
            }
        }
        // The HTTP layer writes these two before the runner runs, which is what
        // makes "the summary lands one turn late" false.
        for typ in [EventType::TURN_START, EventType::USER_MESSAGE] {
            let mut event = Event::new(session, typ, Some(json!({ "text": "open" })));
            event.turn = 61;
            server.append_event(session, &event).expect("open tail");
        }

        let runner = WebRunner::new(
            Arc::clone(&server),
            Arc::new(FixedProvider("the fold, in the model's words".to_string())),
            String::new(),
            "fixed-model".to_string(),
            dir.to_string_lossy().to_string(),
            SandboxMode::ReadOnly,
            WebApproveMode::Never,
            TurnEnv {
                cfg: Arc::new(Config::default()),
                data_dir: dir.clone(),
                system: String::new(),
                workbenches: Arc::new(crate::workbenches::Packs::fixed(
                    h_agent_workbench::builtin().expect("built-in packs parse"),
                )),
                selected: crate::workbenches::DEFAULT_SLUG.to_string(),
            },
        );
        assert!(
            runner.compact(session).expect("compaction runs"),
            "241 records must produce a summary"
        );

        let log = std::fs::read_to_string(server.path(session)).expect("log");
        let events = parse_log(&log).expect("log parses");
        let summary = events.last().expect("a summary is the last record");
        assert_eq!(
            summary.typ,
            EventType::COMPACTION_SUMMARY.as_str(),
            "tail was {:?}",
            events
                .iter()
                .rev()
                .take(3)
                .map(|event| event.typ.clone())
                .collect::<Vec<_>>()
        );
        assert_eq!(
            summary.payload.as_ref().expect("payload")["summary"],
            json!("the fold, in the model's words")
        );
        // The replacement stops at the last closed turn: turn 61 is still open,
        // so its turn/start and user/message stay outside the folded range.
        let replaces = &summary.payload.as_ref().expect("payload")["replaces"];
        assert_eq!(replaces["from"], json!(1));
        let to = replaces["to"].as_u64().expect("to is a seq");
        let folded = events
            .iter()
            .find(|event| event.seq == to)
            .expect("the folded range ends on a real record");
        assert_eq!(
            folded.typ,
            EventType::TURN_END.as_str(),
            "a plan may only cut at a turn boundary"
        );
        assert!(
            events
                .iter()
                .any(|event| event.seq > to && event.typ == EventType::USER_MESSAGE.as_str()),
            "the open prompt must survive the fold"
        );

        // A second call must not mint a second summary of the same range.
        assert!(
            !runner.compact(session).expect("second compaction runs"),
            "an already-folded range must not be folded twice"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A log can hold hundreds of records that project to no messages at all:
    /// turns that only called tools, or messages written without text. The
    /// summarizer answers those with an empty string and no error, so the fold
    /// has to refuse them itself — otherwise the session loses its history and
    /// gains no account of it.
    #[test]
    fn web_compaction_refuses_an_empty_summary() {
        let dir = std::env::temp_dir().join(format!("h-agent-web-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");

        let server = Arc::new(
            h_agent_server::Server::new(ServerOptions {
                addr: "127.0.0.1:0".to_string(),
                data_dir: dir.clone(),
                version: "test".to_string(),
                token: "test-token".to_string(),
                ..ServerOptions::default()
            })
            .expect("server"),
        );
        let session = "web_empty_summary";
        server
            .append_event(
                session,
                &Event::new(session, EventType::SESSION_START, Some(json!({}))),
            )
            .expect("session/start");
        for turn in 1..=60u32 {
            for typ in [
                EventType::TURN_START,
                EventType::USER_MESSAGE,
                EventType::ASSISTANT_MESSAGE,
                EventType::TURN_END,
            ] {
                let mut event = Event::new(session, typ, Some(json!({ "turn": turn })));
                event.turn = turn;
                server.append_event(session, &event).expect("seed event");
            }
        }
        let before = std::fs::read(server.path(session)).expect("log before");

        let runner = WebRunner::new(
            Arc::clone(&server),
            Arc::new(FixedProvider(String::new())),
            String::new(),
            "fixed-model".to_string(),
            dir.to_string_lossy().to_string(),
            SandboxMode::ReadOnly,
            WebApproveMode::Never,
            TurnEnv {
                cfg: Arc::new(Config::default()),
                data_dir: dir.clone(),
                system: String::new(),
                workbenches: Arc::new(crate::workbenches::Packs::fixed(
                    h_agent_workbench::builtin().expect("built-in packs parse"),
                )),
                selected: crate::workbenches::DEFAULT_SLUG.to_string(),
            },
        );

        assert!(
            !runner.compact(session).expect("compaction answers"),
            "an empty summary is refused rather than appended"
        );
        let after = std::fs::read(server.path(session)).expect("log after");
        assert_eq!(before, after, "a refused fold must not touch the log");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The point of H4: work queued by somebody else is consumed by the turn that
    /// is already running, without the operator sending anything else.
    ///
    /// The queue lives in the log, so "another process" is simulated by appending
    /// the same record that process would write. Nothing about this involves a
    /// timer or a background thread: `run_turn` simply asks after it is done.
    #[test]
    fn a_message_queued_by_another_process_is_drained_after_the_turn() {
        let dir = std::env::temp_dir().join(format!("h-agent-web-drain-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");

        let server = Arc::new(
            h_agent_server::Server::new(ServerOptions {
                addr: "127.0.0.1:0".to_string(),
                data_dir: dir.clone(),
                version: "test".to_string(),
                token: "test-token".to_string(),
                ..ServerOptions::default()
            })
            .expect("server"),
        );
        let session = "web_drain_session";
        server
            .append_event(
                session,
                &Event::new(session, EventType::SESSION_START, Some(json!({}))),
            )
            .expect("session/start");
        // What the HTTP layer writes before it calls the runner.
        for typ in [EventType::TURN_START, EventType::USER_MESSAGE] {
            let mut event = Event::new(session, typ, Some(json!({ "text": "first question" })));
            event.turn = 1;
            server.append_event(session, &event).expect("open turn");
        }
        // Somebody else asks for work to happen after this turn.
        let queued = h_agent_agent::inbox::Msg::new("work from another process")
            .expect("message id")
            .with_source("cli");
        let empty = h_agent_agent::inbox::fold(&[]);
        let enqueue = h_agent_agent::inbox::enqueue(
            session,
            h_agent_agent::inbox::Target::NextTurn,
            &empty,
            &queued,
        );
        server.append_event(session, &enqueue).expect("queued");

        let runner = WebRunner::new(
            Arc::clone(&server),
            Arc::new(FixedProvider("answer".to_string())),
            String::new(),
            "fixed-model".to_string(),
            dir.to_string_lossy().to_string(),
            SandboxMode::ReadOnly,
            WebApproveMode::Never,
            TurnEnv {
                cfg: Arc::new(Config::default()),
                data_dir: dir.clone(),
                system: String::new(),
                workbenches: Arc::new(crate::workbenches::Packs::fixed(
                    h_agent_workbench::builtin().expect("built-in packs parse"),
                )),
                selected: crate::workbenches::DEFAULT_SLUG.to_string(),
            },
        );
        runner
            .run_turn(&TurnContext::default(), session, "first question")
            .expect("turn runs");

        let events = parse_log(&std::fs::read_to_string(server.path(session)).expect("log"))
            .expect("log parses");
        let ends = events
            .iter()
            .filter(|event| event.typ == EventType::TURN_END.as_str())
            .count();
        assert_eq!(ends, 2, "the queued message must run as its own turn");
        let asked: Vec<&str> = events
            .iter()
            .filter(|event| event.typ == EventType::USER_MESSAGE.as_str())
            .filter_map(|event| event.payload.as_ref()?.get("text")?.as_str())
            .collect();
        assert!(
            asked.contains(&"work from another process"),
            "the drained prompt must reach the model, saw {asked:?}"
        );
        let left = h_agent_agent::inbox::fold(&events);
        assert!(
            left.is_empty(),
            "a drained queue must be empty afterwards, saw {left:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A background child settles after the turn that launched it has already
    /// returned. No HTTP request exists for that row, so the log itself must
    /// wake the idle host: this is the difference between "the turn drains what
    /// was already queued" and "the host is resident".
    #[test]
    fn an_idle_host_is_woken_by_a_queue_written_after_its_turn() {
        let dir = std::env::temp_dir().join(format!("h-agent-web-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");

        let server = Arc::new(
            h_agent_server::Server::new(ServerOptions {
                addr: "127.0.0.1:0".to_string(),
                data_dir: dir.clone(),
                version: "test".to_string(),
                token: "test-token".to_string(),
                ..ServerOptions::default()
            })
            .expect("server"),
        );
        let session = "web_watch_session";
        server
            .append_event(
                session,
                &Event::new(session, EventType::SESSION_START, Some(json!({}))),
            )
            .expect("session/start");
        for typ in [EventType::TURN_START, EventType::USER_MESSAGE] {
            let mut event = Event::new(session, typ, Some(json!({ "text": "first question" })));
            event.turn = 1;
            server.append_event(session, &event).expect("open turn");
        }

        let runner = WebRunner::new(
            Arc::clone(&server),
            Arc::new(FixedProvider("answer".to_string())),
            String::new(),
            "fixed-model".to_string(),
            dir.to_string_lossy().to_string(),
            SandboxMode::ReadOnly,
            WebApproveMode::Never,
            TurnEnv {
                cfg: Arc::new(Config::default()),
                data_dir: dir.clone(),
                system: String::new(),
                workbenches: Arc::new(crate::workbenches::Packs::fixed(
                    h_agent_workbench::builtin().expect("built-in packs parse"),
                )),
                selected: crate::workbenches::DEFAULT_SLUG.to_string(),
            },
        );
        runner
            .run_turn(&TurnContext::default(), session, "first question")
            .expect("turn runs");

        // The host is now idle. A background child's settlement is appended by
        // the subagent runner, not by a request, so only the watcher can see it.
        let queued = h_agent_agent::inbox::Msg::new("background child settled")
            .expect("message id")
            .with_source("subagent");
        let empty = h_agent_agent::inbox::fold(&[]);
        let enqueue = h_agent_agent::inbox::enqueue(
            session,
            h_agent_agent::inbox::Target::NextTurn,
            &empty,
            &queued,
        );
        server.append_event(session, &enqueue).expect("queued");

        let deadline = Instant::now() + Duration::from_secs(8);
        let mut events = Vec::new();
        while Instant::now() < deadline {
            if let Ok(text) = std::fs::read_to_string(server.path(session)) {
                if let Ok(parsed) = parse_log(&text) {
                    let ends = parsed
                        .iter()
                        .filter(|event| event.typ == EventType::TURN_END.as_str())
                        .count();
                    if ends >= 2 {
                        events = parsed;
                        break;
                    }
                }
            }
            thread::sleep(Duration::from_millis(50));
        }
        let ends = events
            .iter()
            .filter(|event| event.typ == EventType::TURN_END.as_str())
            .count();
        assert_eq!(
            ends, 2,
            "the idle host must run the settlement without another message"
        );
        let asked: Vec<&str> = events
            .iter()
            .filter(|event| event.typ == EventType::USER_MESSAGE.as_str())
            .filter_map(|event| event.payload.as_ref()?.get("text")?.as_str())
            .collect();
        assert!(
            asked.contains(&"background child settled"),
            "the watcher's prompt must reach the model, saw {asked:?}"
        );
        let left = h_agent_agent::inbox::fold(&events);
        assert!(
            left.is_empty(),
            "the watcher must consume the settlement, saw {left:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A chat workbench must reach the provider with no tools and without the
    /// repository's standing instructions. The unit test covers the prompt
    /// function; this one covers the wiring a real web turn goes through.
    #[test]
    fn a_chat_session_sends_no_tools_and_no_repository_instructions() {
        let dir = std::env::temp_dir().join(format!("h-agent-web-chat-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let workspace = dir.join("workspace");
        std::fs::create_dir_all(&workspace).expect("workspace");
        std::fs::write(
            workspace.join("AGENTS.md"),
            "# AGENTS.md\n\nchat-must-not-see-this-project-rule",
        )
        .expect("agents file");

        let server = Arc::new(
            h_agent_server::Server::new(ServerOptions {
                addr: "127.0.0.1:0".to_string(),
                data_dir: dir.clone(),
                version: "test".to_string(),
                token: "test-token".to_string(),
                ..ServerOptions::default()
            })
            .expect("server"),
        );
        let session = "web_chat_session";
        server
            .append_event(
                session,
                &Event::new(
                    session,
                    EventType::SESSION_START,
                    Some(json!({ "workbench": "chat" })),
                ),
            )
            .expect("session/start");
        for typ in [EventType::TURN_START, EventType::USER_MESSAGE] {
            let mut event = Event::new(session, typ, Some(json!({ "text": "解释一下质数" })));
            event.turn = 1;
            server.append_event(session, &event).expect("open turn");
        }

        let seen = Arc::new(Mutex::new(Vec::new()));
        let provider = CapturingProvider {
            seen: Arc::clone(&seen),
            text: "答案".to_string(),
        };
        let runner = WebRunner::new(
            Arc::clone(&server),
            Arc::new(provider),
            String::new(),
            "fixed-model".to_string(),
            workspace.to_string_lossy().to_string(),
            SandboxMode::ReadOnly,
            WebApproveMode::Never,
            TurnEnv {
                cfg: Arc::new(Config::default()),
                data_dir: dir.clone(),
                system: String::new(),
                workbenches: Arc::new(crate::workbenches::Packs::fixed(
                    h_agent_workbench::builtin().expect("built-in packs parse"),
                )),
                selected: crate::workbenches::DEFAULT_SLUG.to_string(),
            },
        );
        runner
            .run_turn(&TurnContext::default(), session, "解释一下质数")
            .expect("turn runs");

        let requests = seen.lock().expect("requests");
        let first = requests.first().expect("the turn called the provider");
        let names: Vec<&str> = first.tools.iter().map(|tool| tool.name.as_str()).collect();
        assert!(
            first.tools.is_empty(),
            "chat must not send tools: {names:?}"
        );
        let system = first
            .messages
            .first()
            .map(|message| message.content.as_str())
            .unwrap_or("");
        assert!(
            !system.contains("chat-must-not-see-this-project-rule"),
            "chat must not receive AGENTS.md: {system}"
        );
        assert!(
            system.contains("对话工作台"),
            "chat prompt missing: {system}"
        );
        drop(requests);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A coding session must start with the stable core plus `tool_search`,
    /// not with every schema the build owns.
    #[test]
    fn a_coding_session_starts_with_core_tools_and_tool_search() {
        let dir =
            std::env::temp_dir().join(format!("h-agent-web-coding-search-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let workspace = dir.join("workspace");
        std::fs::create_dir_all(&workspace).expect("workspace");

        let server = Arc::new(
            h_agent_server::Server::new(ServerOptions {
                addr: "127.0.0.1:0".to_string(),
                data_dir: dir.clone(),
                version: "test".to_string(),
                token: "test-token".to_string(),
                ..ServerOptions::default()
            })
            .expect("server"),
        );
        let session = "web_coding_search";
        server
            .append_event(
                session,
                &Event::new(
                    session,
                    EventType::SESSION_START,
                    Some(json!({ "workbench": "coding" })),
                ),
            )
            .expect("session/start");
        for typ in [EventType::TURN_START, EventType::USER_MESSAGE] {
            let mut event = Event::new(session, typ, Some(json!({ "text": "看一下仓库结构" })));
            event.turn = 1;
            server.append_event(session, &event).expect("open turn");
        }

        let seen = Arc::new(Mutex::new(Vec::new()));
        let provider = CapturingProvider {
            seen: Arc::clone(&seen),
            text: "答案".to_string(),
        };
        let runner = WebRunner::new(
            Arc::clone(&server),
            Arc::new(provider),
            String::new(),
            "fixed-model".to_string(),
            workspace.to_string_lossy().to_string(),
            SandboxMode::ReadOnly,
            WebApproveMode::Never,
            TurnEnv {
                cfg: Arc::new(Config::default()),
                data_dir: dir.clone(),
                system: String::new(),
                workbenches: Arc::new(crate::workbenches::Packs::fixed(
                    h_agent_workbench::builtin().expect("built-in packs parse"),
                )),
                selected: crate::workbenches::DEFAULT_SLUG.to_string(),
            },
        );
        runner
            .run_turn(&TurnContext::default(), session, "看一下仓库结构")
            .expect("turn runs");

        let requests = seen.lock().expect("requests");
        let first = requests.first().expect("the turn called the provider");
        let names: Vec<&str> = first.tools.iter().map(|tool| tool.name.as_str()).collect();
        assert!(names.contains(&"fs_read"), "{names:?}");
        assert!(names.contains(&"shell"), "{names:?}");
        assert!(names.contains(&"tool_search"), "{names:?}");
        assert!(!names.contains(&"repo_map"), "{names:?}");
        assert!(!names.contains(&"web_search"), "{names:?}");
        assert!(!names.contains(&"batch"), "{names:?}");
        assert!(
            names.len() < 15,
            "coding must not advertise the whole registry: {names:?}"
        );
        let system = first
            .messages
            .first()
            .map(|message| message.content.as_str())
            .unwrap_or("");
        assert!(system.contains("工具分两层"), "{system}");
        assert!(system.contains("## 原生工具目录"), "{system}");
        assert!(
            system.contains("`repo_map` —"),
            "the catalog must come from the registry: {system}"
        );
        assert!(
            !system.contains("`fs_read` —"),
            "core tools are already advertised and must not be repeated: {system}"
        );
        drop(requests);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A completed web turn must leave a durable preference in the notebook
    /// even when the model never calls the `memory` tool. The extractor runs on
    /// a worker thread, so the test polls for the file instead of joining it.
    #[test]
    fn a_web_turn_extracts_memory_after_the_answer() {
        let dir =
            std::env::temp_dir().join(format!("h-agent-web-memory-extract-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");

        let server = Arc::new(
            h_agent_server::Server::new(ServerOptions {
                addr: "127.0.0.1:0".to_string(),
                data_dir: dir.clone(),
                version: "test".to_string(),
                token: "test-token".to_string(),
                ..ServerOptions::default()
            })
            .expect("server"),
        );
        let session = "web_memory_extract";
        server
            .append_event(
                session,
                &Event::new(session, EventType::SESSION_START, Some(json!({}))),
            )
            .expect("session/start");
        for typ in [EventType::TURN_START, EventType::USER_MESSAGE] {
            let mut event = Event::new(
                session,
                typ,
                Some(json!({ "text": "请记住：这个项目的提交信息一律用中文。" })),
            );
            event.turn = 1;
            server.append_event(session, &event).expect("open turn");
        }

        let runner = WebRunner::new(
            Arc::clone(&server),
            Arc::new(TurnAndMemoryProvider),
            String::new(),
            "fixed-model".to_string(),
            dir.to_string_lossy().to_string(),
            SandboxMode::ReadOnly,
            WebApproveMode::Never,
            TurnEnv {
                cfg: Arc::new(Config::default()),
                data_dir: dir.clone(),
                system: String::new(),
                workbenches: Arc::new(crate::workbenches::Packs::fixed(
                    h_agent_workbench::builtin().expect("built-in packs parse"),
                )),
                selected: crate::workbenches::DEFAULT_SLUG.to_string(),
            },
        );
        runner
            .run_turn(
                &TurnContext::default(),
                session,
                "请记住：这个项目的提交信息一律用中文。",
            )
            .expect("turn runs");

        let path = dir.join("memory").join("memory.jsonl");
        for _ in 0..100 {
            if path.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let log = std::fs::read_to_string(&path).expect("auto-extracted memory file");
        assert!(log.contains("提交信息一律用中文"), "{log}");
        let list = h_agent_server::memory_route::report(
            &dir,
            h_agent_protocol::memory_scope::PROJECT,
            &dir.to_string_lossy(),
        )
        .expect("memory report");
        assert_eq!(list.entries.len(), 1);
        assert_eq!(
            list.entries[0].scope,
            h_agent_protocol::memory_scope::PROJECT
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Idle eviction is a function of an injected clock, not of a sleep.
    #[test]
    fn host_cache_evicts_by_idle_time() {
        let now = Instant::now();
        let mut cache: HostCache<u32> = HostCache::default();
        cache.insert(
            "old".to_string(),
            Arc::new(1),
            now - Duration::from_secs(10),
        );
        cache.insert("fresh".to_string(), Arc::new(2), now);

        assert_eq!(
            cache.evict(now, 0, Duration::from_secs(5), |_| true, |_| {}),
            1,
            "only the host idle past the TTL may go"
        );
        assert_eq!(cache.len(), 1);
        assert!(cache.get("fresh", now).is_some());
        assert!(cache.get("old", now).is_none());
    }

    /// The count limit is LRU, not insertion order: a host used later survives
    /// even though it was inserted first.
    #[test]
    fn host_cache_evicts_the_least_recently_used() {
        let now = Instant::now();
        let mut cache: HostCache<u32> = HostCache::default();
        cache.insert(
            "first".to_string(),
            Arc::new(1),
            now - Duration::from_secs(2),
        );
        cache.insert(
            "second".to_string(),
            Arc::new(2),
            now - Duration::from_secs(1),
        );
        // Touch `first` so `second` is now the oldest.
        assert!(cache.get("first", now).is_some());

        assert_eq!(cache.evict(now, 1, Duration::ZERO, |_| true, |_| {}), 1);
        assert!(
            cache.get("first", now).is_some(),
            "recently used host stays"
        );
        assert!(cache.get("second", now).is_none(), "LRU host is evicted");
    }

    /// A host serving a turn must not be dropped, even when it is over both
    /// limits. The cap may temporarily yield to correctness.
    #[test]
    fn host_cache_never_evicts_a_busy_host() {
        let now = Instant::now();
        let mut cache: HostCache<u32> = HostCache::default();
        cache.insert(
            "busy".to_string(),
            Arc::new(1),
            now - Duration::from_secs(60),
        );
        assert_eq!(
            cache.evict(now, 0, Duration::from_secs(5), |_| false, |_| {}),
            0,
            "a busy host is not an eviction candidate"
        );
        assert_eq!(cache.len(), 1);
        assert_eq!(
            cache.evict(now, 1, Duration::ZERO, |_| false, |_| {}),
            0,
            "the count cap also yields while every host is busy"
        );
    }

    /// One agent per session, not one per turn.
    ///
    /// The observable part is `hosts`: two turns of the same session must leave
    /// exactly one entry, and both turns must have produced an answer. The point
    /// of caching is not the map — it is that the tool registry, MCP servers and
    /// plugins are dialled once per session instead of once per message.
    #[test]
    fn a_session_keeps_one_agent_across_turns() {
        let _epoch = epoch_guard();
        let dir = std::env::temp_dir().join(format!("h-agent-web-resident-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");

        let server = Arc::new(
            h_agent_server::Server::new(ServerOptions {
                addr: "127.0.0.1:0".to_string(),
                data_dir: dir.clone(),
                version: "test".to_string(),
                token: "test-token".to_string(),
                ..ServerOptions::default()
            })
            .expect("server"),
        );
        let session = "web_resident_session";
        server
            .append_event(
                session,
                &Event::new(session, EventType::SESSION_START, Some(json!({}))),
            )
            .expect("session/start");

        let runner = WebRunner::new(
            Arc::clone(&server),
            Arc::new(FixedProvider("answer".to_string())),
            String::new(),
            "fixed-model".to_string(),
            dir.to_string_lossy().to_string(),
            SandboxMode::ReadOnly,
            WebApproveMode::Never,
            TurnEnv {
                cfg: Arc::new(Config::default()),
                data_dir: dir.clone(),
                system: String::new(),
                workbenches: Arc::new(crate::workbenches::Packs::fixed(
                    h_agent_workbench::builtin().expect("built-in packs parse"),
                )),
                selected: crate::workbenches::DEFAULT_SLUG.to_string(),
            },
        );

        for (index, text) in ["first", "second"].iter().enumerate() {
            let turn = index as u32 + 1;
            for typ in [EventType::TURN_START, EventType::USER_MESSAGE] {
                let mut event = Event::new(session, typ, Some(json!({ "text": text })));
                event.turn = turn;
                server.append_event(session, &event).expect("open turn");
            }
            runner
                .run_turn(&TurnContext::default(), session, text)
                .expect("turn runs");
        }

        assert_eq!(
            runner.host_builds.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "two turns of one session must build one resident agent, not one each"
        );
        let hosts = runner.hosts.lock().expect("hosts lock");
        assert_eq!(hosts.len(), 1, "one session, one entry");
        drop(hosts);

        let events = parse_log(&std::fs::read_to_string(server.path(session)).expect("log"))
            .expect("log parses");
        let ends = events
            .iter()
            .filter(|event| event.typ == EventType::TURN_END.as_str())
            .count();
        assert_eq!(ends, 2, "both turns must close");
        let answers = events
            .iter()
            .filter(|event| event.typ == EventType::ASSISTANT_MESSAGE.as_str())
            .count();
        assert_eq!(answers, 2, "both turns must produce an answer");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A restart must close the turn a dead process left open, once, and must
    /// not touch a turn that a live host still owns.
    #[test]
    fn a_dead_turns_open_turn_is_recovered_once() {
        let dir = std::env::temp_dir().join(format!(
            "h-agent-web-recover-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock after epoch")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let server = h_agent_server::Server::new(ServerOptions {
            addr: "127.0.0.1:0".to_string(),
            data_dir: dir.clone(),
            version: "test".to_string(),
            token: "test-token".to_string(),
            ..ServerOptions::default()
        })
        .expect("server");
        let session = "web_recover_session";
        server
            .append_event(
                session,
                &Event::new(session, EventType::SESSION_START, Some(json!({}))),
            )
            .expect("session/start");
        for (typ, payload) in [
            (EventType::TURN_START, json!({ "number": 1 })),
            (
                EventType::USER_MESSAGE,
                json!({ "text": "before the crash" }),
            ),
        ] {
            let mut event = Event::new(session, typ, Some(payload));
            event.turn = 1;
            server.append_event(session, &event).expect("open turn");
        }

        assert_eq!(
            recover_open_turn(&server, &dir, session).expect("recovery runs"),
            Some((1, 0)),
            "an open turn must be closed"
        );
        assert!(
            recover_open_turn(&server, &dir, session)
                .expect("second recovery runs")
                .is_none(),
            "a closed turn must not be closed twice"
        );

        let events =
            parse_log(&std::fs::read_to_string(server.path(session)).expect("log")).expect("parse");
        let end = events
            .iter()
            .find(|event| event.typ == EventType::TURN_END.as_str())
            .expect("turn/end landed");
        assert_eq!(end.turn, 1);
        let payload = end.payload.as_ref().expect("payload");
        assert_eq!(payload["reason"], "interrupted");
        assert!(
            payload.get("cancelledBy").is_none(),
            "nobody cancelled a turn the host abandoned"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Startup used to repair only the session that blocked `POST /sessions`.
    /// Every other crashed session stayed `running` in the sidebar forever.
    #[test]
    fn startup_sweep_closes_every_dead_open_turn_but_not_a_live_one() {
        let dir = std::env::temp_dir().join(format!(
            "h-agent-web-sweep-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock after epoch")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let server = h_agent_server::Server::new(ServerOptions {
            addr: "127.0.0.1:0".to_string(),
            data_dir: dir.clone(),
            version: "test".to_string(),
            token: "test-token".to_string(),
            ..ServerOptions::default()
        })
        .expect("server");

        let open_turn = |session: &str| {
            server
                .append_event(
                    session,
                    &Event::new(
                        session,
                        EventType::SESSION_START,
                        Some(json!({ "workspace": "/w" })),
                    ),
                )
                .expect("session/start");
            for (typ, payload) in [
                (EventType::TURN_START, json!({ "number": 1 })),
                (
                    EventType::USER_MESSAGE,
                    json!({ "text": "before the crash" }),
                ),
            ] {
                let mut event = Event::new(session, typ, Some(payload));
                event.turn = 1;
                server.append_event(session, &event).expect("open turn");
            }
        };
        for session in ["sweep_a", "sweep_b", "sweep_live"] {
            open_turn(session);
        }
        let live = SessionLease::acquire(&dir, "sweep_live").expect("live host lease");

        let mut recovered = recover_dead_turns(&server, &dir).expect("sweep runs");
        recovered.sort_by(|a, b| a.session_id.cmp(&b.session_id));
        assert_eq!(
            recovered
                .iter()
                .map(|open| open.session_id.as_str())
                .collect::<Vec<_>>(),
            ["sweep_a", "sweep_b"],
            "only the two dead sessions may be closed"
        );
        assert!(recovered
            .iter()
            .all(|open| open.turn == 1 && open.steps == 0));

        let ends = |session: &str| {
            parse_log(&std::fs::read_to_string(server.path(session)).expect("log"))
                .expect("parse")
                .into_iter()
                .filter(|event| event.typ == EventType::TURN_END.as_str())
                .count()
        };
        assert_eq!(ends("sweep_a"), 1);
        assert_eq!(ends("sweep_b"), 1);
        assert_eq!(ends("sweep_live"), 0, "a live host's turn must stay open");

        drop(live);
        assert_eq!(
            recover_dead_turns(&server, &dir)
                .expect("second sweep runs")
                .len(),
            1,
            "the released session is recovered on the next start"
        );
        assert_eq!(ends("sweep_live"), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A crashed turn makes `POST /sessions` answer `409` for its workspace.
    /// Recovery has to find that session before a new one can be created; this
    /// covers the lookup the start-up retry uses.
    #[test]
    fn a_crashed_session_is_found_by_workspace_and_recovered() {
        let dir = std::env::temp_dir().join(format!(
            "h-agent-web-conflict-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock after epoch")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let server = h_agent_server::Server::new(ServerOptions {
            addr: "127.0.0.1:0".to_string(),
            data_dir: dir.clone(),
            version: "test".to_string(),
            token: "test-token".to_string(),
            ..ServerOptions::default()
        })
        .expect("server");
        let session = "crashed_workspace";
        let workspace_path = dir.join("workspace");
        std::fs::create_dir_all(&workspace_path).expect("workspace");
        let workspace = workspace_path.to_string_lossy().to_string();
        server
            .append_event(
                session,
                &Event::new(
                    session,
                    EventType::SESSION_START,
                    Some(json!({ "workspace": workspace, "cwd": workspace })),
                ),
            )
            .expect("session/start");
        for (typ, payload) in [
            (EventType::TURN_START, json!({ "number": 1 })),
            (EventType::USER_MESSAGE, json!({ "text": "left open" })),
        ] {
            let mut event = Event::new(session, typ, Some(payload));
            event.turn = 1;
            server.append_event(session, &event).expect("open turn");
        }

        assert_eq!(
            server
                .active_session_for_workspace(&workspace)
                .expect("lookup"),
            Some(session.to_string())
        );
        assert!(
            server
                .active_session_for_workspace(&dir.join("other").to_string_lossy())
                .expect("lookup")
                .is_none(),
            "another workspace must not match"
        );
        assert_eq!(
            recover_conflicting_session(&server, &dir, &workspace).expect("conflict recovery"),
            Some((session.to_string(), 1, 0))
        );
        assert!(
            server
                .active_session_for_workspace(&workspace)
                .expect("lookup after recovery")
                .is_none(),
            "the session is idle after its open turn is closed"
        );
        let request = CreateSessionRequest {
            workspace: workspace.clone(),
            model: None,
            profile: None,
            workbench: None,
            approve: None,
        };
        let created = server
            .create_session(&request)
            .expect("a new session can start after the crashed one is closed");
        assert_ne!(created.session.id, session);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recovery_refuses_a_live_hosts_turn() {
        let dir = std::env::temp_dir().join(format!(
            "h-agent-web-recover-live-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock after epoch")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let server = h_agent_server::Server::new(ServerOptions {
            addr: "127.0.0.1:0".to_string(),
            data_dir: dir.clone(),
            version: "test".to_string(),
            token: "test-token".to_string(),
            ..ServerOptions::default()
        })
        .expect("server");
        let session = "web_recover_live";
        server
            .append_event(
                session,
                &Event::new(session, EventType::SESSION_START, Some(json!({}))),
            )
            .expect("session/start");
        for (typ, payload) in [
            (EventType::TURN_START, json!({ "number": 1 })),
            (EventType::USER_MESSAGE, json!({ "text": "still running" })),
        ] {
            let mut event = Event::new(session, typ, Some(payload));
            event.turn = 1;
            server.append_event(session, &event).expect("open turn");
        }
        let live = SessionLease::acquire(&dir, session).expect("live host lease");
        let conflict =
            recover_open_turn(&server, &dir, session).expect_err("live host must refuse");
        assert_eq!(conflict.kind(), h_agent_core::ErrorKind::Conflict);
        assert!(
            ensure_session_available(&dir, session).is_err(),
            "starting a second web UI over a live host must fail"
        );
        let events =
            parse_log(&std::fs::read_to_string(server.path(session)).expect("log")).expect("parse");
        assert!(
            !events
                .iter()
                .any(|event| event.typ == EventType::TURN_END.as_str()),
            "nothing may close a live turn"
        );
        drop(live);
        assert!(
            ensure_session_available(&dir, session).is_ok(),
            "the session is available after the live host releases it"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A second host must not be able to claim a session while the first holds
    /// it, and must be able to take over only after the first host releases the
    /// lease. This is the cross-process half of the resident-host contract; the
    /// unit tests in `resident` cover the lease itself.
    #[test]
    fn a_second_host_cannot_claim_a_live_session() {
        let dir = std::env::temp_dir().join(format!(
            "h-agent-web-lease-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock after epoch")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");

        let server = Arc::new(
            h_agent_server::Server::new(ServerOptions {
                addr: "127.0.0.1:0".to_string(),
                data_dir: dir.clone(),
                version: "test".to_string(),
                token: "test-token".to_string(),
                ..ServerOptions::default()
            })
            .expect("server"),
        );
        let session = "web_lease_session";
        server
            .append_event(
                session,
                &Event::new(session, EventType::SESSION_START, Some(json!({}))),
            )
            .expect("session/start");
        for typ in [EventType::TURN_START, EventType::USER_MESSAGE] {
            let mut event = Event::new(session, typ, Some(json!({ "text": "first" })));
            event.turn = 1;
            server.append_event(session, &event).expect("open turn");
        }

        let new_runner = || {
            WebRunner::new(
                Arc::clone(&server),
                Arc::new(FixedProvider("answer".to_string())),
                String::new(),
                "fixed-model".to_string(),
                dir.to_string_lossy().to_string(),
                SandboxMode::ReadOnly,
                WebApproveMode::Never,
                TurnEnv {
                    cfg: Arc::new(Config::default()),
                    data_dir: dir.clone(),
                    system: String::new(),
                    workbenches: Arc::new(crate::workbenches::Packs::fixed(
                        h_agent_workbench::builtin().expect("built-in packs parse"),
                    )),
                    selected: crate::workbenches::DEFAULT_SLUG.to_string(),
                },
            )
        };
        let first = new_runner();
        let second = new_runner();

        first
            .run_turn(&TurnContext::default(), session, "first")
            .expect("the first host runs the turn");
        let refused = match second.host_for(session) {
            Ok(_) => panic!("a live lease must refuse a second host"),
            Err(error) => error,
        };
        assert_eq!(refused.kind(), h_agent_core::ErrorKind::Conflict);
        assert_eq!(
            second.host_builds.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "a refused host must not build an agent"
        );

        // Evicting the first host drops its `SessionLease`; only then may the
        // second claim the session, and the epoch must advance.
        first.hosts.lock().expect("hosts lock").remove(session);
        let takeover = second
            .host_for(session)
            .expect("the released lease is free");
        assert_eq!(takeover.lease.epoch(), 2);
        drop(takeover);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A settings write must invalidate the resident host even when the session
    /// log, pack, model and sandbox are unchanged. The next turn rebuilds the
    /// tool registry from the files the operator just edited.
    #[test]
    fn a_capability_epoch_change_rebuilds_the_next_host() {
        let _epoch = epoch_guard();
        let dir = std::env::temp_dir().join(format!(
            "h-agent-web-capability-epoch-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");

        let server = Arc::new(
            h_agent_server::Server::new(ServerOptions {
                addr: "127.0.0.1:0".to_string(),
                data_dir: dir.clone(),
                version: "test".to_string(),
                token: "test-token".to_string(),
                ..ServerOptions::default()
            })
            .expect("server"),
        );
        let session = "web_capability_epoch";
        server
            .append_event(
                session,
                &Event::new(session, EventType::SESSION_START, Some(json!({}))),
            )
            .expect("session/start");

        let mut cfg = Config::defaults();
        cfg.web.max_resident_sessions = 4;
        cfg.web.resident_idle_secs = 3600;
        let runner = WebRunner::new(
            Arc::clone(&server),
            Arc::new(FixedProvider("answer".to_string())),
            String::new(),
            "fixed-model".to_string(),
            dir.to_string_lossy().to_string(),
            SandboxMode::ReadOnly,
            WebApproveMode::Never,
            TurnEnv {
                cfg: Arc::new(cfg),
                data_dir: dir.clone(),
                system: String::new(),
                workbenches: Arc::new(crate::workbenches::Packs::fixed(
                    h_agent_workbench::builtin().expect("built-in packs parse"),
                )),
                selected: crate::workbenches::DEFAULT_SLUG.to_string(),
            },
        );

        drop(runner.host_for(session).expect("first host"));
        assert_eq!(
            runner.host_builds.load(Ordering::SeqCst),
            1,
            "one build for one session"
        );

        crate::capabilities_epoch::bump();
        drop(runner.host_for(session).expect("second host"));
        assert_eq!(
            runner.host_builds.load(Ordering::SeqCst),
            2,
            "the epoch change must force a rebuild instead of reusing the old tools"
        );
    }

    /// A file written by the creator with ordinary file tools (a new plugin
    /// manifest, a mode, a UI panel) changes no in-process epoch and is not
    /// visible in the session log, yet the next turn must rebuild its host so
    /// the new capability is loaded automatically.
    #[test]
    fn a_capability_file_change_rebuilds_the_next_host() {
        let _epoch = epoch_guard();
        let dir = std::env::temp_dir().join(format!(
            "h-agent-web-capability-files-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");

        let server = Arc::new(
            h_agent_server::Server::new(ServerOptions {
                addr: "127.0.0.1:0".to_string(),
                data_dir: dir.clone(),
                version: "test".to_string(),
                token: "test-token".to_string(),
                ..ServerOptions::default()
            })
            .expect("server"),
        );
        let session = "web_capability_files";
        server
            .append_event(
                session,
                &Event::new(session, EventType::SESSION_START, Some(json!({}))),
            )
            .expect("session/start");

        let mut cfg = Config::defaults();
        cfg.web.max_resident_sessions = 4;
        cfg.web.resident_idle_secs = 3600;
        let runner = WebRunner::new(
            Arc::clone(&server),
            Arc::new(FixedProvider("answer".to_string())),
            String::new(),
            "fixed-model".to_string(),
            dir.to_string_lossy().to_string(),
            SandboxMode::ReadOnly,
            WebApproveMode::Never,
            TurnEnv {
                cfg: Arc::new(cfg),
                data_dir: dir.clone(),
                system: String::new(),
                workbenches: Arc::new(crate::workbenches::Packs::fixed(
                    h_agent_workbench::builtin().expect("built-in packs parse"),
                )),
                selected: crate::workbenches::DEFAULT_SLUG.to_string(),
            },
        );

        drop(runner.host_for(session).expect("first host"));
        drop(runner.host_for(session).expect("unchanged reuse"));
        assert_eq!(
            runner.host_builds.load(Ordering::SeqCst),
            1,
            "nothing changed, so the resident host must be reused"
        );

        let plugin = dir.join("plugins").join("weather");
        std::fs::create_dir_all(plugin.join("ui")).expect("plugin dir");
        std::fs::write(
            plugin.join("plugin.json"),
            r#"{
              "name": "weather",
              "version": "0.1.0",
              "description": "forecast",
              "runtime": "node",
              "entry": "index.js",
              "contributes": { "ui": { "entry": "index.html", "title": "Weather" } }
            }"#,
        )
        .expect("manifest");
        std::fs::write(plugin.join("index.js"), "// stub\n").expect("entry");
        std::fs::write(plugin.join("ui/index.html"), "<h1>weather</h1>").expect("panel");

        drop(runner.host_for(session).expect("rebuilt host"));
        assert_eq!(
            runner.host_builds.load(Ordering::SeqCst),
            2,
            "a plugin file written outside the process must force a rebuild"
        );
    }

    /// A bounded cache must evict and rebuild without losing the log.
    ///
    /// The second session pushes the first over `maxResidentSessions`; the
    /// first session then asks again and must get a new agent. Its earlier
    /// events are still on disk, contiguous, and a third turn appends after
    /// them rather than starting a second history.
    #[test]
    fn a_capacity_limit_evicts_and_rebuilds_a_session() {
        let _epoch = epoch_guard();
        let dir = std::env::temp_dir().join(format!("h-agent-web-evict-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");

        let server = Arc::new(
            h_agent_server::Server::new(ServerOptions {
                addr: "127.0.0.1:0".to_string(),
                data_dir: dir.clone(),
                version: "test".to_string(),
                token: "test-token".to_string(),
                ..ServerOptions::default()
            })
            .expect("server"),
        );
        let sessions = ["web_evict_a", "web_evict_b"];
        for session in sessions {
            server
                .append_event(
                    session,
                    &Event::new(session, EventType::SESSION_START, Some(json!({}))),
                )
                .expect("session/start");
        }

        let mut cfg = Config::defaults();
        cfg.web.max_resident_sessions = 1;
        cfg.web.resident_idle_secs = 0;
        let runner = WebRunner::new(
            Arc::clone(&server),
            Arc::new(FixedProvider("answer".to_string())),
            String::new(),
            "fixed-model".to_string(),
            dir.to_string_lossy().to_string(),
            SandboxMode::ReadOnly,
            WebApproveMode::Never,
            TurnEnv {
                cfg: Arc::new(cfg),
                data_dir: dir.clone(),
                system: String::new(),
                workbenches: Arc::new(crate::workbenches::Packs::fixed(
                    h_agent_workbench::builtin().expect("built-in packs parse"),
                )),
                selected: crate::workbenches::DEFAULT_SLUG.to_string(),
            },
        );

        let open_turn = |session: &str, turn: u32, text: &str| {
            for typ in [EventType::TURN_START, EventType::USER_MESSAGE] {
                let mut event = Event::new(session, typ, Some(json!({ "text": text })));
                event.turn = turn;
                server.append_event(session, &event).expect("open turn");
            }
        };

        open_turn(sessions[0], 1, "a1");
        runner
            .run_turn(&TurnContext::default(), sessions[0], "a1")
            .expect("a1 runs");
        open_turn(sessions[1], 1, "b1");
        runner
            .run_turn(&TurnContext::default(), sessions[1], "b1")
            .expect("b1 runs");

        assert_eq!(
            runner.host_evictions.load(Ordering::SeqCst),
            1,
            "the second session must evict the first"
        );
        {
            let hosts = runner.hosts.lock().expect("hosts lock");
            assert_eq!(hosts.len(), 1, "the cap is one resident host");
            assert!(hosts.entries.contains_key(sessions[1]));
        }

        open_turn(sessions[0], 2, "a2");
        runner
            .run_turn(&TurnContext::default(), sessions[0], "a2")
            .expect("a2 runs after rebuild");

        assert_eq!(
            runner.host_builds.load(Ordering::SeqCst),
            3,
            "a, b, then a rebuilt: the third build is the eviction witness"
        );
        assert_eq!(
            runner.host_evictions.load(Ordering::SeqCst),
            2,
            "the rebuilt a evicts b"
        );

        let events = parse_log(&std::fs::read_to_string(server.path(sessions[0])).expect("log"))
            .expect("log parses");
        assert!(
            events.windows(2).all(|pair| pair[1].seq == pair[0].seq + 1),
            "the rebuilt host must append after the old history, not fork it"
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| event.typ == EventType::TURN_END.as_str())
                .count(),
            2,
            "both a turns must remain readable"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The token is reset between turns.
    ///
    /// Without the reset this is the bug that only appears after an operator
    /// presses stop once: every later turn of that session begins cancelled and
    /// answers nothing, and the log says the operator stopped it.
    #[test]
    fn a_cancelled_turn_does_not_cancel_the_next_one() {
        let dir = std::env::temp_dir().join(format!("h-agent-web-reset-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");

        let server = Arc::new(
            h_agent_server::Server::new(ServerOptions {
                addr: "127.0.0.1:0".to_string(),
                data_dir: dir.clone(),
                version: "test".to_string(),
                token: "test-token".to_string(),
                ..ServerOptions::default()
            })
            .expect("server"),
        );
        let session = "web_reset_session";
        server
            .append_event(
                session,
                &Event::new(session, EventType::SESSION_START, Some(json!({}))),
            )
            .expect("session/start");

        let runner = WebRunner::new(
            Arc::clone(&server),
            Arc::new(FixedProvider("answer".to_string())),
            String::new(),
            "fixed-model".to_string(),
            dir.to_string_lossy().to_string(),
            SandboxMode::ReadOnly,
            WebApproveMode::Never,
            TurnEnv {
                cfg: Arc::new(Config::default()),
                data_dir: dir.clone(),
                system: String::new(),
                workbenches: Arc::new(crate::workbenches::Packs::fixed(
                    h_agent_workbench::builtin().expect("built-in packs parse"),
                )),
                selected: crate::workbenches::DEFAULT_SLUG.to_string(),
            },
        );

        for (index, text) in ["first", "second"].iter().enumerate() {
            let turn = index as u32 + 1;
            for typ in [EventType::TURN_START, EventType::USER_MESSAGE] {
                let mut event = Event::new(session, typ, Some(json!({ "text": text })));
                event.turn = turn;
                server.append_event(session, &event).expect("open turn");
            }
            runner
                .run_turn(&TurnContext::default(), session, text)
                .expect("turn runs");
            if index == 0 {
                // The operator stops after the first turn has already finished,
                // which is exactly how a token left set would leak forward.
                runner.cancel().expect("cancel");
            }
        }

        let events = parse_log(&std::fs::read_to_string(server.path(session)).expect("log"))
            .expect("log parses");
        let reasons: Vec<String> = events
            .iter()
            .filter(|event| event.typ == EventType::TURN_END.as_str())
            .filter_map(|event| {
                event
                    .payload
                    .as_ref()?
                    .get("reason")?
                    .as_str()
                    .map(str::to_string)
            })
            .collect();
        assert_eq!(
            reasons,
            vec!["completed".to_string(), "completed".to_string()],
            "the second turn inherited a cancellation"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
