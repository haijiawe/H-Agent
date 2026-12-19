//! The workbench routes: what a pack may claim, and what a switch may not do.
//!
//! Two promises are worth a test of their own. The catalog is a description of
//! capability, so it must never carry the prompt body (a page load is not a
//! publication). And a switch is a log row, so it must be idempotent, refused
//! while a turn is running, and folded by the reader that answers `GET detail`.
//!
//! The packs here are literals rather than files: `h-agent-server` may not depend
//! on the crate that reads them, which is exactly why `Options` carries the
//! catalog in from the CLI. A test that read real packs would be testing the
//! wrong crate.

use h_agent_core::{Event, EventType};
use h_agent_server::api::Options;
use h_agent_server::{Server, TurnContext, TurnRunner};
use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

struct TempGuard(PathBuf);

impl Drop for TempGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

fn unique_dir(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "agent-workbench-route-{}-{}-{}",
        label,
        std::process::id(),
        NEXT_DIR.fetch_add(1, Ordering::Relaxed)
    ))
}

fn pack(slug: &str, dock: &str, deny: &[&str]) -> h_agent_protocol::WorkbenchInfo {
    h_agent_protocol::WorkbenchInfo {
        slug: slug.to_string(),
        name: slug.to_string(),
        description: format!("the {slug} pack"),
        emoji: "*".to_string(),
        dock: dock.to_string(),
        tabs: vec!["files".to_string()],
        tools: vec!["*".to_string()],
        deny: deny.iter().map(|name| name.to_string()).collect(),
        mcp: Vec::new(),
        skills: Vec::new(),
        experts: Vec::new(),
        plugins: Vec::new(),
        ptc_root: false,
        model: None,
        builtin: true,
        path: format!("workbenches/{slug}/WORKBENCH.md"),
    }
}

fn catalog() -> Vec<h_agent_protocol::WorkbenchInfo> {
    vec![
        pack("general", "none", &[]),
        pack("chat", "none", &[]),
        pack("coding", "files", &[]),
        pack("writing", "manuscript", &["shell", "worktree"]),
    ]
}

/// A runner that holds a turn open until released, so the switch route has a
/// live turn to refuse.
struct HoldRunner {
    stop: Arc<AtomicBool>,
    /// Filled in once the fixture has bound: the runner writes its own `turn/end`
    /// (the server never writes one for it), and it needs the server to do that.
    server: Arc<Mutex<Option<Server>>>,
}

impl TurnRunner for HoldRunner {
    fn run_turn(
        &self,
        context: &TurnContext,
        session: &str,
        _text: &str,
    ) -> h_agent_core::Result<()> {
        while !self.stop.load(Ordering::Relaxed) && !context.cancel.is_cancelled() {
            thread::sleep(Duration::from_millis(5));
        }
        let guard = self.server.lock().expect("server slot");
        if let Some(server) = guard.as_ref() {
            let mut end = Event::new(
                session,
                EventType::TURN_END,
                Some(json!({ "reason": "completed", "steps": 0 })),
            );
            end.turn = 1;
            let _ = server.append_event(session, &end);
        }
        Ok(())
    }

    fn cancel(&self) -> h_agent_core::Result<()> {
        Ok(())
    }
}

struct Fixture {
    addr: String,
    token: String,
    server: Server,
    workspace: PathBuf,
    _temp: TempGuard,
}

impl Fixture {
    fn start(_label: &str, options: Options) -> Self {
        let data_dir = options.data_dir.clone();
        let workspace = data_dir.join("workspace");
        fs::create_dir_all(&workspace).expect("workspace");
        fs::write(workspace.join("README.md"), "# demo\n").expect("readme");
        let server = Server::new(options).expect("start server");
        let worker = server.clone();
        thread::spawn(move || {
            let _ = worker.listen_and_serve();
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        let addr = loop {
            if let Some(addr) = server.addr() {
                break addr;
            }
            assert!(Instant::now() < deadline, "server did not bind");
            thread::sleep(Duration::from_millis(2));
        };
        Self {
            addr,
            token: server.token().to_string(),
            server,
            workspace,
            _temp: TempGuard(data_dir),
        }
    }

    fn serving(label: &str) -> Self {
        Self::start(label, offered(unique_dir(label)))
    }

    fn api(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        extra: &[(&str, &str)],
    ) -> (u16, Value) {
        let bearer = format!("Bearer {}", self.token);
        let origin = format!("http://{}", self.addr);
        let mut request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nX-H-Agent-Protocol: 1\r\nOrigin: {origin}\r\nAuthorization: {bearer}\r\n",
            self.addr
        );
        for (key, value) in extra {
            request.push_str(&format!("{key}: {value}\r\n"));
        }
        let bytes = body.map(|value| serde_json::to_vec(value).expect("encode body"));
        if let Some(bytes) = &bytes {
            request.push_str("Content-Type: application/json; charset=utf-8\r\n");
            request.push_str(&format!("Content-Length: {}\r\n", bytes.len()));
        }
        request.push_str("\r\n");
        let mut stream = TcpStream::connect(&self.addr).expect("connect");
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        stream.write_all(request.as_bytes()).expect("write request");
        if let Some(bytes) = &bytes {
            stream.write_all(bytes).expect("write body");
        }
        let mut response = Vec::new();
        stream.read_to_end(&mut response).expect("read response");
        let split = response
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .expect("header terminator");
        let head = std::str::from_utf8(&response[..split]).expect("utf8 head");
        let status = head
            .split("\r\n")
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse().ok())
            .expect("status");
        let body = &response[split + 4..];
        let value = if body.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(body).unwrap_or(Value::Null)
        };
        (status, value)
    }

    fn create(&self, workbench: Option<&str>) -> (u16, Value) {
        self.create_with(workbench, None)
    }

    fn create_with(&self, workbench: Option<&str>, approve: Option<&str>) -> (u16, Value) {
        let mut body = json!({ "workspace": self.workspace.to_string_lossy() });
        if let Some(slug) = workbench {
            body["workbench"] = json!(slug);
        }
        if let Some(mode) = approve {
            body["approve"] = json!(mode);
        }
        self.api("POST", "/api/sessions", Some(&body), &[])
    }

    fn switch(&self, session: &str, slug: &str, key: &str) -> (u16, Value) {
        self.api(
            "POST",
            &format!("/api/sessions/{session}/workbench"),
            Some(&json!({ "workbench": slug })),
            &[("Idempotency-Key", key)],
        )
    }

    fn approve(&self, session: &str, mode: &str, key: &str) -> (u16, Value) {
        self.api(
            "POST",
            &format!("/api/sessions/{session}/approve"),
            Some(&json!({ "approve": mode })),
            &[("Idempotency-Key", key)],
        )
    }

    fn permission(&self, session: &str, preset: &str, confirm: bool, key: &str) -> (u16, Value) {
        self.api(
            "POST",
            &format!("/api/sessions/{session}/permission"),
            Some(&json!({ "preset": preset, "confirm": confirm })),
            &[("Idempotency-Key", key)],
        )
    }

    fn detail(&self, session: &str) -> Value {
        let (status, value) = self.api("GET", &format!("/api/sessions/{session}"), None, &[]);
        assert_eq!(status, 200, "detail: {value}");
        value
    }

    fn rows(&self, session: &str) -> Vec<Value> {
        fs::read_to_string(self.server.path(session))
            .expect("session log")
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).expect("log row"))
            .collect()
    }

    fn wait_idle(&self, session: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let detail = self.detail(session);
            if detail["status"] != "running" {
                return;
            }
            assert!(Instant::now() < deadline, "turn never finished");
            thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.server.shutdown();
    }
}

fn offered(data_dir: PathBuf) -> Options {
    Options {
        addr: "127.0.0.1:0".to_string(),
        data_dir,
        version: "workbench-route-test".to_string(),
        poll_interval: Duration::from_millis(2),
        delta_interval: Duration::from_millis(2),
        workspace_write: true,
        capabilities: h_agent_server::capabilities::Report {
            mode: "workspace-write".to_string(),
            ..Default::default()
        },
        workbenches: catalog(),
        default_workbench: "general".to_string(),
        approvals: vec!["never".into(), "web".into(), "always".into()],
        default_approve: "web".to_string(),
        ..Options::default()
    }
}

#[test]
fn the_catalog_describes_packs_and_never_publishes_their_prompts() {
    let fixture = Fixture::serving("catalog");
    let (status, value) = fixture.api("GET", "/api/workbenches", None, &[]);
    assert_eq!(status, 200, "catalog: {value}");
    let packs = value["workbenches"].as_array().expect("array");
    let slugs: Vec<&str> = packs
        .iter()
        .map(|pack| pack["slug"].as_str().expect("slug"))
        .collect();
    assert_eq!(slugs, vec!["general", "chat", "coding", "writing"]);
    for pack in packs {
        assert!(pack.get("prompt").is_none(), "prompt leaked: {pack}");
        assert!(pack.get("body").is_none(), "body leaked: {pack}");
        assert_eq!(pack["builtin"], true);
    }
    let writing = &packs[3];
    assert_eq!(writing["dock"], "manuscript");
    assert_eq!(writing["deny"], json!(["shell", "worktree"]));
    assert!(
        writing.get("model").is_none(),
        "an unnamed model must be absent"
    );

    assert!(fixture
        .api("GET", "/api/workbenches", None, &[])
        .1
        .get("approvals")
        .is_some());
    let (_, catalog) = fixture.api("GET", "/api/workbenches", None, &[]);
    assert_eq!(catalog["approvals"], json!(["never", "web", "always"]));
    assert_eq!(catalog["defaultApprove"], "web");

    let draft = json!({
        "slug": "new-pack",
        "name": "New pack",
        "description": "",
        "emoji": "🤖",
        "dock": "none",
        "tabs": [],
        "tools": ["*"],
        "deny": [],
        "mcp": [],
        "search": false,
        "core": [],
        "skills": [],
        "experts": [],
        "model": "",
        "prompt": ""
    });
    let (status, value) = fixture.api("POST", "/api/workbenches", Some(&draft), &[]);
    assert_eq!(status, 501, "an embedded server has no editor: {value}");
}

#[test]
fn a_server_that_was_given_no_packs_refuses_every_named_slug() {
    // The default is empty on purpose: a caller that forgot to wire the catalog
    // must not silently run every session under an unrestricted pack.
    let fixture = Fixture::start(
        "empty",
        Options {
            addr: "127.0.0.1:0".to_string(),
            data_dir: unique_dir("empty"),
            version: "workbench-route-test".to_string(),
            workspace_write: true,
            ..Options::default()
        },
    );
    let (status, value) = fixture.api("GET", "/api/workbenches", None, &[]);
    assert_eq!(status, 200);
    assert_eq!(value["workbenches"], json!([]));

    let (status, value) = fixture.create(Some("general"));
    assert_eq!(status, 400, "named slug on an empty catalog: {value}");
    assert_eq!(value["error"]["details"]["known"], json!([]));

    // Omitting the field is still allowed, and records nothing: absence is not
    // "general", and a reader must not invent a default.
    let (status, value) = fixture.create(None);
    assert_eq!(status, 201, "create: {value}");
    let session = value["session"]["id"].as_str().expect("id");
    assert!(fixture.detail(session).get("workbench").is_none());
    assert!(fixture.detail(session).get("approve").is_none());
}

#[test]
fn an_unknown_pack_at_create_names_the_slugs_it_does_offer() {
    let fixture = Fixture::serving("unknown-create");
    let (status, value) = fixture.create(Some("nope"));
    assert_eq!(status, 400, "unknown pack: {value}");
    assert_eq!(value["error"]["message"], "unknown workbench");
    assert_eq!(
        value["error"]["details"]["known"],
        json!(["general", "chat", "coding", "writing"])
    );
    assert_eq!(value["error"]["details"]["workbench"], "nope");
}

#[test]
fn create_records_the_pack_and_omitting_it_uses_the_server_default() {
    let fixture = Fixture::serving("create");
    let (status, value) = fixture.create(Some("writing"));
    assert_eq!(status, 201, "create: {value}");
    let session = value["session"]["id"].as_str().expect("id").to_string();
    assert_eq!(fixture.detail(&session)["workbench"], "writing");
    let start = fixture.rows(&session)[0].clone();
    assert_eq!(start["type"], "session/start");
    assert_eq!(start["payload"]["workbench"], "writing");

    let (status, value) = fixture.create(None);
    assert_eq!(status, 201, "create: {value}");
    let plain = value["session"]["id"].as_str().expect("id").to_string();
    assert_eq!(fixture.detail(&plain)["workbench"], "general");
}

#[test]
fn create_records_a_narrower_approval_mode_and_refuses_a_wider_one() {
    let fixture = Fixture::serving("create-approve");

    let (status, value) = fixture.create_with(Some("general"), Some("never"));
    assert_eq!(status, 201, "narrower mode: {value}");
    let session = value["session"]["id"].as_str().expect("id").to_string();
    assert_eq!(fixture.detail(&session)["approve"], "never");
    let start = fixture.rows(&session)[0].clone();
    assert_eq!(start["payload"]["approve"], "never");

    // Omitting the field records the process default, not an empty one.
    let (status, value) = fixture.create_with(Some("general"), None);
    assert_eq!(status, 201, "default mode: {value}");
    let plain = value["session"]["id"].as_str().expect("id").to_string();
    assert_eq!(fixture.detail(&plain)["approve"], "web");
    assert_eq!(fixture.rows(&plain)[0]["payload"]["approve"], "web");

    let (status, value) = fixture.create_with(Some("general"), Some("always"));
    assert_eq!(status, 201, "an exposed wider mode is allowed: {value}");
    let wide = value["session"]["id"].as_str().expect("id").to_string();
    assert_eq!(fixture.detail(&wide)["approve"], "always");

    let (status, value) = fixture.create_with(Some("general"), Some("sometimes"));
    assert_eq!(status, 400, "unknown mode: {value}");
    assert_eq!(value["error"]["message"], "unknown approval mode");
    assert_eq!(value["error"]["details"]["approve"], "sometimes");
    assert_eq!(
        value["error"]["details"]["known"],
        json!(["never", "web", "always"])
    );
}

#[test]
fn a_server_that_exposed_no_approval_choice_refuses_a_named_one() {
    let fixture = Fixture::start(
        "no-approvals",
        Options {
            addr: "127.0.0.1:0".to_string(),
            data_dir: unique_dir("no-approvals"),
            version: "workbench-route-test".to_string(),
            workspace_write: true,
            workbenches: catalog(),
            default_workbench: "general".to_string(),
            ..Options::default()
        },
    );
    let (status, value) = fixture.create_with(Some("general"), Some("never"));
    assert_eq!(status, 400, "named mode with no exposed choice: {value}");
    assert_eq!(value["error"]["details"]["known"], json!([]));

    let (status, value) = fixture.create_with(Some("general"), None);
    assert_eq!(status, 201, "omit is still valid: {value}");
    let session = value["session"]["id"].as_str().expect("id");
    assert!(fixture.detail(session).get("approve").is_none());
}

#[test]
fn a_switch_needs_a_key_a_slug_and_a_pack_this_server_offers() {
    let fixture = Fixture::serving("switch-validation");
    let (_, value) = fixture.create(Some("writing"));
    let session = value["session"]["id"].as_str().expect("id").to_string();

    let (status, value) = fixture.api(
        "POST",
        &format!("/api/sessions/{session}/workbench"),
        Some(&json!({ "workbench": "coding" })),
        &[],
    );
    assert_eq!(status, 428, "missing key: {value}");

    let (status, value) = fixture.switch(&session, "   ", "key-blank");
    assert_eq!(status, 422, "blank slug: {value}");

    let (status, value) = fixture.switch(&session, "nope", "key-unknown");
    assert_eq!(status, 400, "unknown slug: {value}");
    assert_eq!(
        value["error"]["details"]["known"],
        json!(["general", "chat", "coding", "writing"])
    );

    let (status, _) = fixture.switch("s_does_not_exist", "coding", "key-missing");
    assert_eq!(status, 404);

    // None of those refusals may leave a row behind.
    assert!(fixture
        .rows(&session)
        .iter()
        .all(|row| row["type"] != "workbench/switch"));
    assert_eq!(fixture.detail(&session)["workbench"], "writing");
}

#[test]
fn a_switch_appends_one_row_and_a_replay_appends_none() {
    let fixture = Fixture::serving("switch-replay");
    let (_, value) = fixture.create(Some("writing"));
    let session = value["session"]["id"].as_str().expect("id").to_string();

    let (status, value) = fixture.switch(&session, "coding", "key-one");
    assert_eq!(status, 201, "switch: {value}");
    assert_eq!(value["workbench"], "coding");
    assert_eq!(value["from"], "writing");
    assert_eq!(value["sessionId"], json!(session));
    let seq = value["seq"].as_u64().expect("seq");
    assert!(seq > 1, "the switch follows session/start");

    let (status, replay) = fixture.switch(&session, "coding", "key-one");
    assert_eq!(status, 200, "replay: {replay}");
    assert_eq!(replay["seq"], json!(seq));
    assert_eq!(replay["from"], "writing");

    let rows = fixture.rows(&session);
    let switches: Vec<&Value> = rows
        .iter()
        .filter(|row| row["type"] == "workbench/switch")
        .collect();
    assert_eq!(switches.len(), 1, "a replay must not append a second row");
    assert_eq!(switches[0]["payload"]["workbench"], "coding");
    assert_eq!(switches[0]["payload"]["from"], "writing");
    assert_eq!(switches[0]["payload"]["idempotencyKey"], "key-one");
    assert_eq!(switches[0]["seq"], json!(seq));
    assert_eq!(fixture.detail(&session)["workbench"], "coding");

    // A second, different switch wins: the reader folds the last row.
    let (status, value) = fixture.switch(&session, "writing", "key-two");
    assert_eq!(status, 201, "second switch: {value}");
    assert_eq!(value["from"], "coding");
    assert_eq!(fixture.detail(&session)["workbench"], "writing");

    // The regression this pins: replaying the *first* key now that the state has
    // moved on must still answer with the row that key wrote, not with a `from`
    // recomputed from today's state.
    let (status, late) = fixture.switch(&session, "coding", "key-one");
    assert_eq!(status, 200, "late replay: {late}");
    assert_eq!(late["seq"], json!(seq));
    assert_eq!(late["from"], "writing");
    assert_eq!(late["workbench"], "coding");
    assert_eq!(fixture.detail(&session)["workbench"], "writing");
}

#[test]
fn an_approve_switch_narrows_the_mode_and_a_replay_appends_none() {
    let fixture = Fixture::serving("approve-replay");
    let (_, value) = fixture.create_with(Some("general"), Some("web"));
    let session = value["session"]["id"].as_str().expect("id").to_string();

    let (status, value) = fixture.approve(&session, "never", "approve-one");
    assert_eq!(status, 201, "approve: {value}");
    assert_eq!(value["approve"], "never");
    assert_eq!(value["from"], "web");
    assert_eq!(value["sessionId"], json!(session));
    let seq = value["seq"].as_u64().expect("seq");
    assert!(seq > 1, "the row follows session/start");
    assert_eq!(fixture.detail(&session)["approve"], "never");

    let (status, replay) = fixture.approve(&session, "never", "approve-one");
    assert_eq!(status, 200, "replay: {replay}");
    assert_eq!(replay["seq"], json!(seq));
    assert_eq!(replay["from"], "web");

    let rows = fixture.rows(&session);
    let changes: Vec<&Value> = rows
        .iter()
        .filter(|row| row["type"] == "session/approve")
        .collect();
    assert_eq!(changes.len(), 1, "a replay must not append a second row");
    assert_eq!(changes[0]["payload"]["approve"], "never");
    assert_eq!(changes[0]["payload"]["from"], "web");
    assert_eq!(changes[0]["payload"]["idempotencyKey"], "approve-one");
    assert_eq!(changes[0]["seq"], json!(seq));

    // A second change moves the mode again, and the reader folds the last row.
    let (status, value) = fixture.approve(&session, "always", "approve-two");
    assert_eq!(status, 201, "second change: {value}");
    assert_eq!(value["from"], "never");
    assert_eq!(fixture.detail(&session)["approve"], "always");

    // A late replay of the first key answers with the transition it recorded,
    // not with a `from` recomputed from today's state.
    let (status, late) = fixture.approve(&session, "never", "approve-one");
    assert_eq!(status, 200, "late replay: {late}");
    assert_eq!(late["seq"], json!(seq));
    assert_eq!(late["from"], "web");
    assert_eq!(late["approve"], "never");
    assert_eq!(fixture.detail(&session)["approve"], "always");
}

#[test]
fn an_approve_switch_needs_a_key_and_a_mode_this_server_offers() {
    let fixture = Fixture::serving("approve-validation");
    let (_, value) = fixture.create_with(Some("general"), Some("web"));
    let session = value["session"]["id"].as_str().expect("id").to_string();

    let (status, value) = fixture.api(
        "POST",
        &format!("/api/sessions/{session}/approve"),
        Some(&json!({ "approve": "never" })),
        &[],
    );
    assert_eq!(status, 428, "missing key: {value}");

    let (status, value) = fixture.approve(&session, "  ", "approve-blank");
    assert_eq!(status, 422, "blank mode: {value}");

    let (status, value) = fixture.approve(&session, "sometimes", "approve-unknown");
    assert_eq!(status, 400, "unknown mode: {value}");
    assert_eq!(value["error"]["message"], "unknown approval mode");
    assert_eq!(
        value["error"]["details"]["allowed"],
        json!(["never", "web", "always"])
    );

    let (status, _) = fixture.approve("s_does_not_exist", "never", "approve-missing");
    assert_eq!(status, 404);

    // None of those refusals may leave a row behind.
    assert!(fixture
        .rows(&session)
        .iter()
        .all(|row| row["type"] != "session/approve"));
    assert_eq!(fixture.detail(&session)["approve"], "web");
}

#[test]
fn a_server_that_exposed_one_mode_cannot_be_switched_to_another() {
    let fixture = Fixture::start(
        "approve-capped",
        Options {
            addr: "127.0.0.1:0".to_string(),
            data_dir: unique_dir("approve-capped"),
            version: "workbench-route-test".to_string(),
            workspace_write: true,
            workbenches: catalog(),
            default_workbench: "general".to_string(),
            approvals: vec!["never".into()],
            default_approve: "never".to_string(),
            ..Options::default()
        },
    );
    let (_, value) = fixture.create(None);
    let session = value["session"]["id"].as_str().expect("id").to_string();
    assert_eq!(fixture.detail(&session)["approve"], "never");

    let (status, value) = fixture.approve(&session, "web", "approve-wider");
    assert_eq!(status, 400, "widening past the launch cap: {value}");
    assert_eq!(value["error"]["details"]["allowed"], json!(["never"]));
    assert_eq!(fixture.detail(&session)["approve"], "never");

    // Re-naming the mode already in force is still a legal row: the operator
    // may be restating the decision that a log has to carry.
    let (status, value) = fixture.approve(&session, "never", "approve-same");
    assert_eq!(status, 201, "same mode: {value}");
}

#[test]
fn an_approve_switch_is_accepted_while_a_turn_runs_and_applies_to_the_next_one() {
    let stop = Arc::new(AtomicBool::new(false));
    let runner_stop = Arc::clone(&stop);
    let slot: Arc<Mutex<Option<Server>>> = Arc::new(Mutex::new(None));
    let runner_slot = Arc::clone(&slot);
    let mut options = offered(unique_dir("approve-busy"));
    options.new_runner = Some(Arc::new(move |_| {
        Arc::new(HoldRunner {
            stop: Arc::clone(&runner_stop),
            server: Arc::clone(&runner_slot),
        })
    }));
    let fixture = Fixture::start("approve-busy", options);
    *slot.lock().expect("server slot") = Some(fixture.server.clone());
    let (_, value) = fixture.create_with(Some("coding"), Some("web"));
    let session = value["session"]["id"].as_str().expect("id").to_string();

    let (status, value) = fixture.api(
        "POST",
        &format!("/api/sessions/{session}/messages"),
        Some(&json!({ "text": "hold on" })),
        &[("Idempotency-Key", "approve-message-key")],
    );
    assert_eq!(status, 202, "message: {value}");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if fixture.detail(&session)["status"] == "running" {
            break;
        }
        assert!(Instant::now() < deadline, "turn never became running");
        thread::sleep(Duration::from_millis(5));
    }

    // Unlike a pack switch, this is not refused mid-turn: the row is a decision
    // about the next turn, and the running one keeps the approver it built.
    let (status, value) = fixture.approve(&session, "never", "approve-busy");
    assert_eq!(status, 201, "approve during a turn: {value}");
    assert_eq!(value["from"], "web");
    assert_eq!(fixture.detail(&session)["approve"], "never");

    stop.store(true, Ordering::Relaxed);
    fixture.wait_idle(&session);
    assert_eq!(fixture.detail(&session)["approve"], "never");
}

#[test]
fn a_running_turn_keeps_the_pack_it_started_with() {
    let stop = Arc::new(AtomicBool::new(false));
    let runner_stop = Arc::clone(&stop);
    let slot: Arc<Mutex<Option<Server>>> = Arc::new(Mutex::new(None));
    let runner_slot = Arc::clone(&slot);
    let mut options = offered(unique_dir("switch-busy"));
    options.new_runner = Some(Arc::new(move |_| {
        Arc::new(HoldRunner {
            stop: Arc::clone(&runner_stop),
            server: Arc::clone(&runner_slot),
        })
    }));
    let fixture = Fixture::start("switch-busy", options);
    *slot.lock().expect("server slot") = Some(fixture.server.clone());
    let (_, value) = fixture.create(Some("coding"));
    let session = value["session"]["id"].as_str().expect("id").to_string();

    let (status, value) = fixture.api(
        "POST",
        &format!("/api/sessions/{session}/messages"),
        Some(&json!({ "text": "hold on" })),
        &[("Idempotency-Key", "message-key")],
    );
    assert_eq!(status, 202, "message: {value}");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if fixture.detail(&session)["status"] == "running" {
            break;
        }
        assert!(Instant::now() < deadline, "turn never became running");
        thread::sleep(Duration::from_millis(5));
    }

    let (status, value) = fixture.switch(&session, "writing", "key-busy");
    assert_eq!(status, 409, "switch during a turn: {value}");
    assert_eq!(value["error"]["details"]["turn"], 1);
    assert_eq!(value["error"]["details"]["workbench"], "writing");
    assert_eq!(fixture.detail(&session)["workbench"], "coding");

    // Once the turn is over the same switch is accepted, and the refused one
    // left no row and no idempotency entry behind.
    stop.store(true, Ordering::Relaxed);
    fixture.wait_idle(&session);
    let (status, value) = fixture.switch(&session, "writing", "key-busy");
    assert_eq!(status, 201, "switch after the turn: {value}");
    assert_eq!(value["from"], "coding");
    assert_eq!(fixture.detail(&session)["workbench"], "writing");
}

#[test]
fn the_permission_catalog_bundles_a_sandbox_and_an_approval_per_preset() {
    let fixture = Fixture::serving("permission-catalog");
    let (status, value) = fixture.api("GET", "/api/permissions", None, &[]);
    assert_eq!(status, 200, "catalog: {value}");
    let presets = value["presets"].as_array().expect("presets");
    assert_eq!(presets.len(), 4);
    assert_eq!(presets[0]["value"], "read-only");
    assert_eq!(presets[0]["sandbox"], "read-only");
    assert_eq!(presets[0]["approve"], "web");
    assert_eq!(presets[1]["value"], "workspace-write");
    assert_eq!(presets[1]["sandbox"], "workspace-write");
    assert_eq!(presets[1]["approve"], "web");
    assert_eq!(presets[2]["value"], "auto");
    assert_eq!(presets[2]["sandbox"], "full-access");
    assert_eq!(presets[2]["approve"], "auto");
    assert_eq!(presets[3]["value"], "danger-full-access");
    assert_eq!(presets[3]["sandbox"], "full-access");
    assert_eq!(presets[3]["approve"], "never");
    assert_eq!(value["defaultPreset"], "workspace-write");
    assert_eq!(value["defaultSandbox"], "workspace-write");
    assert_eq!(value["defaultApprove"], "web");
}

#[test]
fn a_read_only_preset_narrows_the_sandbox_and_leaves_the_approval_alone() {
    let fixture = Fixture::serving("permission-read-only");
    let (status, created) = fixture.create(None);
    assert_eq!(status, 201, "create: {created}");
    let session = created["session"]["id"]
        .as_str()
        .expect("session")
        .to_string();

    let (status, value) = fixture.permission(&session, "read-only", false, "key-readonly");
    assert_eq!(status, 201, "read-only: {value}");
    assert_eq!(value["sandbox"], "read-only");
    assert_eq!(value["approve"], "web");
    assert!(value["seqs"]["sandbox"].as_u64().is_some());
    assert!(
        value["seqs"]["approve"].is_null(),
        "approval was already web"
    );
    assert_eq!(fixture.detail(&session)["sandbox"], "read-only");
    assert_eq!(fixture.detail(&session)["approve"], "web");

    // From read-only, full access is a widening and still needs the gate.
    let (status, value) = fixture.permission(&session, "danger-full-access", false, "key-widen");
    assert_eq!(status, 400, "unconfirmed widening: {value}");
    assert_eq!(fixture.detail(&session)["sandbox"], "read-only");

    let (status, value) = fixture.permission(&session, "workspace-write", false, "key-workspace");
    assert_eq!(status, 201, "back to workspace-write: {value}");
    assert_eq!(value["approve"], "web");
    assert!(value["seqs"]["approve"].is_null());
    assert_eq!(fixture.detail(&session)["sandbox"], "workspace-write");
}

#[test]
fn a_permission_switch_writes_both_knobs_and_refuses_an_unconfirmed_widening() {
    let fixture = Fixture::serving("permission-switch");
    let (status, created) = fixture.create(None);
    assert_eq!(status, 201, "create: {created}");
    let session = created["session"]["id"]
        .as_str()
        .expect("session")
        .to_string();

    // Unknown preset: refused, nothing written.
    let (status, value) = fixture.permission(&session, "auto", false, "key-unknown");
    assert_eq!(status, 400, "unknown preset: {value}");
    assert!(fixture
        .rows(&session)
        .iter()
        .all(|row| row["type"] != "sandbox/mode"));

    // Widening without the risk gate is refused and leaves no row.
    let (status, value) =
        fixture.permission(&session, "danger-full-access", false, "key-unconfirmed");
    assert_eq!(status, 400, "unconfirmed widening: {value}");
    assert!(fixture
        .rows(&session)
        .iter()
        .all(|row| row["type"] != "sandbox/mode"));
    assert_eq!(fixture.detail(&session)["sandbox"], "workspace-write");

    // Confirmed: sandbox first, approval second, one key covering both.
    let (status, value) = fixture.permission(&session, "danger-full-access", true, "key-full");
    assert_eq!(status, 201, "confirmed widening: {value}");
    assert_eq!(value["preset"], "danger-full-access");
    assert_eq!(value["sandbox"], "full-access");
    assert_eq!(value["approve"], "never");
    assert!(value["seqs"]["sandbox"].as_u64().is_some());
    assert!(value["seqs"]["approve"].as_u64().is_some());
    let detail = fixture.detail(&session);
    assert_eq!(detail["sandbox"], "full-access");
    assert_eq!(detail["approve"], "never");
    let rows = fixture.rows(&session);
    let sandbox_rows: Vec<&Value> = rows
        .iter()
        .filter(|row| row["type"] == "sandbox/mode")
        .collect();
    assert_eq!(sandbox_rows.len(), 1);
    assert_eq!(sandbox_rows[0]["payload"]["from"], "workspace-write");
    assert_eq!(sandbox_rows[0]["payload"]["idempotencyKey"], "key-full");

    // Replay: 200, and not one extra row.
    let before = fixture.rows(&session).len();
    let (status, value) = fixture.permission(&session, "danger-full-access", true, "key-full");
    assert_eq!(status, 200, "replay: {value}");
    assert_eq!(
        fixture.rows(&session).len(),
        before,
        "a replay must append nothing"
    );

    // Back to workspace-write: both knobs move, no confirmation needed.
    let (status, value) = fixture.permission(&session, "workspace-write", false, "key-back");
    assert_eq!(status, 201, "tightening: {value}");
    assert_eq!(value["sandbox"], "workspace-write");
    assert_eq!(value["approve"], "web");
    assert_eq!(fixture.detail(&session)["sandbox"], "workspace-write");
    assert_eq!(fixture.detail(&session)["approve"], "web");
    assert_eq!(
        fixture
            .rows(&session)
            .iter()
            .filter(|row| row["type"] == "sandbox/mode")
            .count(),
        2
    );

    // Same preset again: 200, both seqs absent, nothing appended.
    let before = fixture.rows(&session).len();
    let (status, value) = fixture.permission(&session, "workspace-write", false, "key-noop");
    assert_eq!(status, 200, "no-op: {value}");
    assert!(value["seqs"]["sandbox"].is_null());
    assert!(value["seqs"]["approve"].is_null());
    assert_eq!(fixture.rows(&session).len(), before);
}
