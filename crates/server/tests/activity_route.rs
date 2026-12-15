//! `GET /api/sessions/{id}/todos` and `GET /api/sessions/{id}/activity` against
//! a real loopback listener.
//!
//! The shared `Fixture` lives in `server_features.rs` and is deliberately not
//! imported or edited here, so this file carries the smallest fixture it needs:
//! one temp data dir, one server on an ephemeral port, one authenticated JSON
//! request helper. Events are appended through the server's own store, so every
//! log this test reads is one this build could have written.

use haijiawe_core::{Event, EventType};
use haijiawe_server::api::Options;
use haijiawe_server::Server;
use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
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
        "haijiawe-activity-route-{}-{}-{}",
        label,
        std::process::id(),
        NEXT_DIR.fetch_add(1, Ordering::Relaxed)
    ))
}

struct Fixture {
    addr: String,
    token: String,
    server: Server,
    stop: Arc<AtomicBool>,
    data_dir: PathBuf,
    _temp: TempGuard,
}

impl Fixture {
    fn start(label: &str) -> Self {
        let data_dir = unique_dir(label);
        let options = Options {
            addr: "127.0.0.1:0".to_string(),
            data_dir: data_dir.clone(),
            version: "activity-route-test".to_string(),
            poll_interval: Duration::from_millis(2),
            delta_interval: Duration::from_millis(2),
            ..Options::default()
        };
        let stop = Arc::new(AtomicBool::new(false));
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
            stop,
            data_dir: data_dir.clone(),
            _temp: TempGuard(data_dir),
        }
    }

    fn api(&self, method: &str, path: &str, body: Option<&Value>) -> (u16, Vec<u8>) {
        let bearer = format!("Bearer {}", self.token);
        let origin = format!("http://{}", self.addr);
        let mut request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nX-HAIJIWE-Protocol: 1\r\nOrigin: {origin}\r\nAuthorization: {bearer}\r\n",
            self.addr
        );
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
        (status, response[split + 4..].to_vec())
    }

    fn create_session(&self) -> String {
        let workspace = self.data_dir.join("workspace");
        let _ = fs::create_dir_all(&workspace);
        let body = json!({
            "workspace": workspace.to_string_lossy(),
            "model": "activity-route-model",
        });
        let (status, bytes) = self.api("POST", "/api/sessions", Some(&body));
        assert_eq!(
            status,
            201,
            "create failed: {}",
            String::from_utf8_lossy(&bytes)
        );
        let value: Value = serde_json::from_slice(&bytes).expect("decode create");
        value["session"]["id"].as_str().expect("id").to_string()
    }

    /// Append one event to the session's log.
    ///
    /// The envelope's `session` member is set here rather than in every caller:
    /// the store refuses a record whose session does not match the log it is
    /// being appended to, which is exactly the check that keeps two sessions
    /// from sharing one file.
    fn append(&self, session: &str, mut event: Event) {
        event.session = session.to_string();
        self.server
            .append_event(session, &event)
            .expect("append event");
    }

    fn log_path(&self, session: &str) -> PathBuf {
        self.server.path(session)
    }

    fn get(&self, path: &str) -> (u16, Value) {
        let (status, bytes) = self.api("GET", path, None);
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or_else(|error| {
                panic!(
                    "decode {}: {error}: {}",
                    path,
                    String::from_utf8_lossy(&bytes)
                )
            })
        };
        (status, value)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.server.shutdown();
    }
}

fn call(call_id: &str, tool: &str, args: Value) -> Event {
    Event::new(
        "unused",
        EventType::TOOL_CALL,
        Some(json!({ "callId": call_id, "tool": tool, "args": args })),
    )
}

fn result(call_id: &str, tool: &str, ok: bool) -> Event {
    Event::new(
        "unused",
        EventType::TOOL_RESULT,
        Some(json!({ "callId": call_id, "tool": tool, "ok": ok, "output": "…" })),
    )
}

fn plan_args(items: Value) -> Value {
    json!({ "items": items })
}

#[test]
fn a_session_with_no_plan_answers_an_empty_list_not_404() {
    let fixture = Fixture::start("noplan");
    let session = fixture.create_session();

    let (status, body) = fixture.get(&format!("/api/sessions/{session}/todos"));
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, json!({ "todos": [], "updatedAtSeq": 0 }));
}

#[test]
fn the_newest_readable_plan_is_the_current_plan() {
    let fixture = Fixture::start("plan");
    let session = fixture.create_session();

    fixture.append(
        &session,
        call(
            "c1",
            "todo_write",
            plan_args(json!([{ "text": "read the log", "status": "completed" }])),
        ),
    );
    fixture.append(&session, result("c1", "todo_write", true));
    fixture.append(
        &session,
        call(
            "c2",
            "todo_write",
            plan_args(json!([
                { "text": "write the route", "status": "in_progress" },
                { "text": "run the gate", "status": "pending" }
            ])),
        ),
    );
    fixture.append(&session, result("c2", "todo_write", true));

    let (status, body) = fixture.get(&format!("/api/sessions/{session}/todos"));
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["todos"],
        json!([
            { "text": "write the route", "status": "in_progress" },
            { "text": "run the gate", "status": "pending" }
        ]),
        "the newest readable call is the plan"
    );
    let seq = body["updatedAtSeq"].as_u64().expect("updatedAtSeq");
    assert_eq!(seq, 4, "the plan came from the second call, seq 4: {body}");
}

#[test]
fn a_rejected_plan_does_not_replace_the_last_one_that_landed() {
    let fixture = Fixture::start("rejected");
    let session = fixture.create_session();

    fixture.append(
        &session,
        call(
            "c1",
            "todo_write",
            plan_args(json!([{ "text": "ship it", "status": "in_progress" }])),
        ),
    );
    fixture.append(&session, result("c1", "todo_write", true));
    // 第二次调用被工具拒绝：result 说 ok=false，它的参数不存在。
    fixture.append(
        &session,
        call(
            "c2",
            "todo_write",
            plan_args(json!([{ "text": "too late", "status": "pending" }])),
        ),
    );
    fixture.append(&session, result("c2", "todo_write", false));

    let (status, body) = fixture.get(&format!("/api/sessions/{session}/todos"));
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["todos"],
        json!([{ "text": "ship it", "status": "in_progress" }])
    );
    assert_eq!(body["updatedAtSeq"], 2);
}

#[test]
fn activity_reports_ok_error_and_running_and_counts_a_call_without_a_result_as_running() {
    let fixture = Fixture::start("activity");
    let session = fixture.create_session();

    fixture.append(&session, call("c1", "fs.read", json!({ "path": "a.txt" })));
    fixture.append(&session, result("c1", "fs.read", true));
    fixture.append(&session, call("c2", "shell", json!({ "command": "false" })));
    fixture.append(&session, result("c2", "shell", false));
    // 第三条没有 result：它还在跑，或者进程死在半路。两种情况都只能说 running。
    fixture.append(
        &session,
        call("c3", "shell", json!({ "command": "cargo test" })),
    );

    let (status, body) = fixture.get(&format!("/api/sessions/{session}/activity"));
    assert_eq!(status, 200, "{body}");
    let calls = body["calls"].as_array().expect("calls array");
    assert_eq!(calls.len(), 3, "{body}");
    // 最新的在前。
    assert_eq!(calls[0]["callId"], "c3");
    assert_eq!(calls[0]["state"], "running");
    assert_eq!(calls[0]["tool"], "shell");
    assert!(calls[0]["turn"].as_u64().is_some(), "{body}");
    assert_eq!(calls[1]["callId"], "c2");
    assert_eq!(calls[1]["state"], "error");
    assert_eq!(calls[2]["callId"], "c1");
    assert_eq!(calls[2]["state"], "ok");
    // 没有配对的 result 绝不能被当成成功。
    assert_ne!(calls[0]["state"], "ok");
}

#[test]
fn limit_keeps_the_newest_calls_and_a_bad_limit_is_rejected() {
    let fixture = Fixture::start("limit");
    let session = fixture.create_session();

    for index in 1..=5 {
        fixture.append(
            &session,
            call(&format!("c{index}"), "fs.read", json!({ "path": "a.txt" })),
        );
        fixture.append(&session, result(&format!("c{index}"), "fs.read", true));
    }

    let (status, body) = fixture.get(&format!("/api/sessions/{session}/activity?limit=2"));
    assert_eq!(status, 200, "{body}");
    let calls = body["calls"].as_array().expect("calls array");
    assert_eq!(calls.len(), 2, "{body}");
    assert_eq!(calls[0]["callId"], "c5", "newest first, {body}");
    assert_eq!(calls[1]["callId"], "c4", "newest first, {body}");

    let (status, body) = fixture.get(&format!("/api/sessions/{session}/activity?limit=0"));
    assert_eq!(status, 400, "limit=0 is not a page size: {body}");
}

#[test]
fn a_log_with_a_newer_version_is_500_and_never_an_empty_list() {
    let fixture = Fixture::start("broken");
    let session = fixture.create_session();

    // 整份文件换成一个本版本读不懂的版本：法则 2 说这是错误，不是数据。
    fs::write(
        fixture.log_path(&session),
        "{\"v\":2,\"seq\":1,\"id\":\"aa\",\"ts\":1794787200000,\"session\":\"s\",\"type\":\"tool/call\",\"payload\":{\"callId\":\"c1\",\"tool\":\"todo_write\",\"args\":{\"items\":[]}}}\n",
    )
    .expect("write broken log");

    for path in ["todos", "activity"] {
        let (status, body) = fixture.get(&format!("/api/sessions/{session}/{path}"));
        assert_eq!(status, 500, "{path}: {body}");
        assert_eq!(body["error"]["code"], "log_read_failed", "{path}: {body}");
    }
}

#[test]
fn an_unknown_session_is_404_and_both_routes_create_nothing() {
    let fixture = Fixture::start("unknown");
    let id = "s_01jya7c9q3r5t7v9w1x3y5z7ab";

    for path in ["todos", "activity"] {
        let (status, body) = fixture.get(&format!("/api/sessions/{id}/{path}"));
        assert_eq!(status, 404, "{path}: {body}");
        assert_eq!(body["error"]["code"], "not_found", "{path}: {body}");
    }
    assert!(
        !fixture.log_path(id).exists(),
        "a GET created {}",
        fixture.log_path(id).display()
    );
}
