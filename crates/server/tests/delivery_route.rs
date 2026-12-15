//! `GET /api/sessions/{id}/delivery` against a real loopback listener.
//!
//! The fixture writes the same wrapper `haijiawe verify --session` and `haijiawe pr`
//! write under `<dataDir>/reports/sessions/<id>/`. No command is started and no
//! session log is changed by the route; the session is created only so the
//! route has something to ask about.

use haijiawe_server::api::Options;
use haijiawe_server::Server;
use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

struct TempGuard(PathBuf);

impl Drop for TempGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

struct Fixture {
    addr: String,
    token: String,
    server: Server,
    data_dir: PathBuf,
    _temp: TempGuard,
}

impl Fixture {
    fn start(label: &str) -> Self {
        let data_dir = std::env::temp_dir().join(format!(
            "haijiawe-delivery-route-{}-{}-{}",
            label,
            std::process::id(),
            NEXT_DIR.fetch_add(1, Ordering::Relaxed)
        ));
        let options = Options {
            addr: "127.0.0.1:0".to_string(),
            data_dir: data_dir.clone(),
            version: "delivery-route-test".to_string(),
            poll_interval: Duration::from_millis(2),
            delta_interval: Duration::from_millis(2),
            ..Options::default()
        };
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
            data_dir: data_dir.clone(),
            _temp: TempGuard(data_dir),
        }
    }

    fn api(&self, method: &str, path: &str) -> (u16, Vec<u8>) {
        let bearer = format!("Bearer {}", self.token);
        let origin = format!("http://{}", self.addr);
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nX-HAIJIWE-Protocol: 1\r\nOrigin: {origin}\r\nAuthorization: {bearer}\r\n\r\n",
            self.addr
        );
        let mut stream = TcpStream::connect(&self.addr).expect("connect");
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        stream.write_all(request.as_bytes()).expect("write request");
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
            "model": "delivery-route-model",
        });
        // This fixture needs an authenticated POST body; keep the helper local
        // instead of threading an optional body through every read.
        let bytes = serde_json::to_vec(&body).expect("encode");
        let bearer = format!("Bearer {}", self.token);
        let origin = format!("http://{}", self.addr);
        let request = format!(
            "POST /api/sessions HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nX-HAIJIWE-Protocol: 1\r\nOrigin: {origin}\r\nAuthorization: {bearer}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\n\r\n",
            self.addr,
            bytes.len()
        );
        let mut stream = TcpStream::connect(&self.addr).expect("connect");
        stream.write_all(request.as_bytes()).expect("write request");
        stream.write_all(&bytes).expect("write body");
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
            .and_then(|code| code.parse::<u16>().ok())
            .expect("status");
        assert_eq!(status, 201, "{}", String::from_utf8_lossy(&response));
        let value: Value = serde_json::from_slice(&response[split + 4..]).expect("decode");
        value["session"]["id"].as_str().expect("id").to_string()
    }

    fn write_report(&self, session: &str, kind: &str, body: &str) {
        let dir = self.data_dir.join("reports").join("sessions").join(session);
        fs::create_dir_all(&dir).expect("reports");
        fs::write(dir.join(format!("{kind}.json")), body).expect("report");
    }
}

fn verify_wrapper() -> String {
    serde_json::json!({
        "version": 1,
        "recordedAt": 1_700_000_000_000_i64,
        "report": {
            "workspace": "/w",
            "manifest": ".haijiawe/environment.json",
            "sandbox": "workspace-write",
            "dryRun": false,
            "passed": 1,
            "total": 2,
            "commands": [
                {"kind":"test","command":"cargo test","status":"pass","exitCode":0,"code":"","durationMs":12,"output":"","truncated":false},
                {"kind":"lint","command":"cargo clippy","status":"fail","exitCode":1,"code":"tool_failed","durationMs":34,"output":"warning","truncated":false}
            ]
        }
    })
    .to_string()
}

fn pr_wrapper() -> String {
    serde_json::json!({
        "version": 1,
        "recordedAt": 1_700_000_000_000_i64,
        "report": {
            "title": "Add delivery panel",
            "session": null,
            "git": {"repo":"owner/repo","branch":"feat/delivery","head":"abc","base":"main","status":"","stat":"","diff":null,"clean":true,"changedFiles":3,"statusTruncated":false,"statTruncated":false,"diffTruncated":false},
            "verify": null,
            "publish": null,
            "markdown": "# Add delivery panel",
            "error": null
        }
    })
    .to_string()
}

#[test]
fn a_session_with_no_recorded_report_answers_with_two_absent_fields() {
    let fixture = Fixture::start("empty");
    let session = fixture.create_session();
    let (status, bytes) = fixture.api("GET", &format!("/api/sessions/{session}/delivery"));
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let value: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(value["session"], session);
    assert!(value.get("verify").is_none(), "{value}");
    assert!(value.get("pullRequest").is_none(), "{value}");
}

#[test]
fn recorded_reports_are_returned_with_their_commands_and_branch() {
    let fixture = Fixture::start("recorded");
    let session = fixture.create_session();
    fixture.write_report(&session, "verify", &verify_wrapper());
    fixture.write_report(&session, "pr", &pr_wrapper());
    let (status, bytes) = fixture.api("GET", &format!("/api/sessions/{session}/delivery"));
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let value: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(value["verify"]["passed"], 1);
    assert_eq!(value["verify"]["total"], 2);
    assert_eq!(value["verify"]["commands"][1]["status"], "fail");
    assert_eq!(value["verify"]["recordedAt"], 1_700_000_000_000_i64);
    assert_eq!(value["pullRequest"]["title"], "Add delivery panel");
    assert_eq!(value["pullRequest"]["git"]["branch"], "feat/delivery");
}

#[test]
fn a_newer_wrapper_version_is_a_named_error_not_an_empty_panel() {
    let fixture = Fixture::start("version");
    let session = fixture.create_session();
    fixture.write_report(
        &session,
        "verify",
        r#"{"version":2,"recordedAt":1,"report":{}}"#,
    );
    let (status, bytes) = fixture.api("GET", &format!("/api/sessions/{session}/delivery"));
    assert_eq!(status, 500, "{}", String::from_utf8_lossy(&bytes));
    let value: Value = serde_json::from_slice(&bytes).expect("json");
    assert!(
        value["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("v2"),
        "{value}"
    );
}

#[test]
fn an_unknown_session_and_a_path_like_id_are_both_404() {
    let fixture = Fixture::start("missing");
    for id in ["nosuchsession", "..%2Fescape"] {
        let (status, bytes) = fixture.api("GET", &format!("/api/sessions/{id}/delivery"));
        assert_eq!(status, 404, "{}", String::from_utf8_lossy(&bytes));
    }
}

#[test]
fn the_route_is_read_only() {
    let fixture = Fixture::start("method");
    let session = fixture.create_session();
    let (status, bytes) = fixture.api("POST", &format!("/api/sessions/{session}/delivery"));
    assert_eq!(status, 405, "{}", String::from_utf8_lossy(&bytes));
    let _ = fixture.server;
}
