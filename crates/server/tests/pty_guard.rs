//! The interactive PTY socket and the read-only guard report.
//!
//! The CLI owns real process creation, so these tests drive the listener with
//! a fake `PtyProcess` and assert the seam: refusals, the ready/output/exit
//! frames, input/resize/kill forwarding, and cleanup when the socket closes.
//! The guard report is exercised against the same fixture because it shares
//! the options that say which terminal modes this host offers.

use h_agent_server::api::{
    Options, PtyFactory, PtyProcess, PtySink, PtySpawn, TerminalOutcome, TerminalRequest,
    TerminalRunner, TerminalSink,
};
use h_agent_server::{Server, WS_SUBPROTOCOL};
use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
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
        "agent-pty-{}-{}-{}",
        label,
        std::process::id(),
        NEXT_DIR.fetch_add(1, Ordering::Relaxed)
    ))
}

#[derive(Default)]
struct FakeShared {
    spawns: Vec<(String, PathBuf, u16, u16)>,
    writes: Vec<u8>,
    resizes: Vec<(u16, u16)>,
    kills: usize,
    exit_code: Option<i32>,
    booted: bool,
}

struct FakeProcess {
    shared: Arc<Mutex<FakeShared>>,
    sink: Arc<dyn PtySink>,
}

impl PtyProcess for FakeProcess {
    fn write(&mut self, bytes: &[u8]) -> h_agent_core::Result<()> {
        let text = String::from_utf8_lossy(bytes).to_string();
        if let Ok(mut state) = self.shared.lock() {
            state.writes.extend_from_slice(bytes);
            if text.contains("exit") {
                state.exit_code = Some(7);
            }
        }
        self.sink.output(format!("echo:{text}").as_bytes());
        Ok(())
    }

    fn resize(&mut self, cols: u16, rows: u16) -> h_agent_core::Result<()> {
        if let Ok(mut state) = self.shared.lock() {
            state.resizes.push((cols, rows));
        }
        self.sink
            .output(format!("resize:{cols}x{rows}\n").as_bytes());
        Ok(())
    }

    fn kill(&mut self) {
        if let Ok(mut state) = self.shared.lock() {
            state.kills += 1;
            if state.exit_code.is_none() {
                state.exit_code = Some(137);
            }
        }
    }

    fn poll_exit(&mut self) -> Option<i32> {
        let mut boot = None;
        let mut exit = None;
        if let Ok(mut state) = self.shared.lock() {
            if !state.booted {
                state.booted = true;
                boot = Some("boot\r\n");
            }
            exit = state.exit_code.take();
        }
        if let Some(text) = boot {
            self.sink.output(text.as_bytes());
        }
        exit
    }

    fn pid(&self) -> u32 {
        4242
    }
}

struct NoopRunner;

impl TerminalRunner for NoopRunner {
    fn run(
        &self,
        _request: &TerminalRequest,
        _sink: Arc<dyn TerminalSink>,
    ) -> h_agent_core::Result<TerminalOutcome> {
        Ok(TerminalOutcome {
            exit_code: 0,
            duration_ms: 0,
            cancelled: false,
            stdout_tail: String::new(),
            stderr_tail: String::new(),
            message: String::new(),
        })
    }
}

struct Fixture {
    addr: String,
    token: String,
    server: Server,
    shared: Option<Arc<Mutex<FakeShared>>>,
    _temp: TempGuard,
}

impl Fixture {
    fn start(offer_pty: bool, offer_terminal: bool, default_approve: &str) -> Self {
        let data_dir = unique_dir("socket");
        let workspace = data_dir.join("workspace");
        fs::create_dir_all(&workspace).expect("workspace");
        let shared = Arc::new(Mutex::new(FakeShared::default()));
        let active_shared = Arc::clone(&shared);
        let new_pty: Option<PtyFactory> = if offer_pty {
            Some(Arc::new(move |session: &str, spawn: PtySpawn| {
                if let Ok(mut state) = active_shared.lock() {
                    state.spawns.push((
                        session.to_string(),
                        spawn.cwd.clone(),
                        spawn.cols,
                        spawn.rows,
                    ));
                }
                Ok(Box::new(FakeProcess {
                    shared: Arc::clone(&active_shared),
                    sink: spawn.sink,
                }) as Box<dyn PtyProcess>)
            }))
        } else {
            None
        };
        type TerminalFactory =
            Option<Arc<dyn Fn(&str, &str) -> Option<Arc<dyn TerminalRunner>> + Send + Sync>>;
        let new_terminal: TerminalFactory = if offer_terminal {
            Some(Arc::new(|_session: &str, _mode: &str| {
                Some(Arc::new(NoopRunner) as Arc<dyn TerminalRunner>)
            }))
        } else {
            None
        };
        let options = Options {
            addr: "127.0.0.1:0".to_string(),
            data_dir: data_dir.clone(),
            version: "pty-test".to_string(),
            poll_interval: Duration::from_millis(2),
            delta_interval: Duration::from_millis(2),
            approvals: vec!["web".to_string(), "auto".to_string(), "never".to_string()],
            default_approve: default_approve.to_string(),
            new_pty,
            new_terminal,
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
            shared: offer_pty.then_some(shared),
            _temp: TempGuard(data_dir),
        }
    }

    fn workspace(&self) -> PathBuf {
        self._temp.0.join("workspace")
    }

    fn raw_request(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> (u16, Vec<(String, String)>, Vec<u8>) {
        let mut stream = TcpStream::connect(&self.addr).expect("connect");
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        let mut request = format!("{method} {path} HTTP/1.1\r\nHost: {}\r\n", self.addr);
        for (key, value) in headers {
            request.push_str(key);
            request.push_str(": ");
            request.push_str(value);
            request.push_str("\r\n");
        }
        if !headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("Connection"))
        {
            request.push_str("Connection: close\r\n");
        }
        if !body.is_empty() {
            request.push_str(&format!("Content-Length: {}\r\n", body.len()));
        }
        request.push_str("\r\n");
        stream.write_all(request.as_bytes()).expect("write request");
        stream.write_all(body).expect("write body");
        let mut response = Vec::new();
        stream.read_to_end(&mut response).expect("read response");
        let split = response
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("header terminator");
        let head = std::str::from_utf8(&response[..split]).expect("utf8 head");
        let mut lines = head.split("\r\n");
        let status = lines
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse().ok())
            .expect("status");
        let parsed = lines
            .filter_map(|line| line.split_once(':'))
            .map(|(key, value)| (key.trim().to_string(), value.trim().to_string()))
            .collect();
        (status, parsed, response[split + 4..].to_vec())
    }

    fn api(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        extra: &[(&str, &str)],
    ) -> (u16, Vec<(String, String)>, Vec<u8>) {
        let bearer = format!("Bearer {}", self.token);
        let origin = format!("http://{}", self.addr);
        let mut headers = vec![
            ("X-H-Agent-Protocol", "1"),
            ("Origin", origin.as_str()),
            ("Authorization", bearer.as_str()),
            ("Content-Type", "application/json; charset=utf-8"),
        ];
        for &(name, value) in extra {
            headers.retain(|(existing, _)| !existing.eq_ignore_ascii_case(name));
            if !value.is_empty() {
                headers.push((name, value));
            }
        }
        let bytes = body.map(|value| serde_json::to_vec(value).expect("encode body"));
        self.raw_request(method, path, &headers, bytes.as_deref().unwrap_or(&[]))
    }

    fn api_json(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        extra: &[(&str, &str)],
    ) -> (u16, Value) {
        let (status, _, bytes) = self.api(method, path, body, extra);
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or_else(|error| {
                panic!(
                    "decode response ({error}): {}",
                    String::from_utf8_lossy(&bytes)
                )
            })
        };
        (status, value)
    }

    fn create_session(&self) -> String {
        let body = json!({
            "workspace": self.workspace().to_string_lossy(),
            "model": "pty-model",
        });
        let (status, value) = self.api_json("POST", "/api/sessions", Some(&body), &[]);
        assert_eq!(status, 201, "create failed: {value}");
        value["session"]["id"].as_str().expect("id").to_string()
    }

    /// New sessions start narrowed; PTY is only legal for full-access sessions, so
    /// tests that exercise the socket must widen the session first.
    fn widen_to_full_access(&self, session: &str) {
        let key = format!("full-access-{session}");
        let (status, changed) = self.api_json(
            "POST",
            &format!("/api/sessions/{session}/permission"),
            Some(&json!({ "preset": "danger-full-access", "confirm": true })),
            &[("Idempotency-Key", key.as_str())],
        );
        assert_eq!(status, 201, "permission: {changed}");
        assert_eq!(changed["sandbox"], "full-access");
    }

    /// Open the PTY socket the way a browser does: cookie credential, the WS
    /// subprotocol, and the optional path including query parameters.
    fn upgrade(&self, path_and_query: &str) -> TcpStream {
        let mut stream = TcpStream::connect(&self.addr).expect("connect ws");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        let request = format!(
            "GET {path_and_query} HTTP/1.1\r\n\
             Host: {}\r\n\
             Upgrade: websocket\r\n\
             Connection: keep-alive, Upgrade\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
             Sec-WebSocket-Version: 13\r\n\
             Sec-WebSocket-Protocol: {WS_SUBPROTOCOL}\r\n\
             Origin: http://{}\r\n\
             Cookie: h_agent_token={}\r\n\r\n",
            self.addr, self.addr, self.token
        );
        stream.write_all(request.as_bytes()).expect("send upgrade");
        stream
    }

    fn shared(&self) -> Arc<Mutex<FakeShared>> {
        Arc::clone(self.shared.as_ref().expect("fake pty shared"))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.server.shutdown();
    }
}

fn read_ws_frame(stream: &mut TcpStream) -> (u8, Vec<u8>) {
    let mut head = [0u8; 2];
    stream.read_exact(&mut head).expect("ws head");
    let opcode = head[0] & 0x0f;
    let mut length = (head[1] & 0x7f) as usize;
    if length == 126 {
        let mut bytes = [0u8; 2];
        stream.read_exact(&mut bytes).expect("ws len16");
        length = u16::from_be_bytes(bytes) as usize;
    } else if length == 127 {
        let mut bytes = [0u8; 8];
        stream.read_exact(&mut bytes).expect("ws len64");
        length = u64::from_be_bytes(bytes) as usize;
    }
    let mut payload = vec![0u8; length];
    stream.read_exact(&mut payload).expect("ws payload");
    (opcode, payload)
}

fn write_masked_frame(stream: &mut TcpStream, opcode: u8, payload: &[u8]) {
    let mask = [0x37, 0xfa, 0x21, 0x3d];
    let mut frame = vec![0x80 | opcode];
    if payload.len() < 126 {
        frame.push(0x80 | payload.len() as u8);
    } else {
        frame.push(0x80 | 126);
        frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    }
    frame.extend_from_slice(&mask);
    for (index, byte) in payload.iter().enumerate() {
        frame.push(byte ^ mask[index & 3]);
    }
    stream.write_all(&frame).expect("write client frame");
    stream.flush().expect("flush client frame");
}

fn read_upgrade_head(stream: &mut TcpStream) -> String {
    let mut response = Vec::new();
    let mut byte = [0u8; 1];
    while !response.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte).expect("handshake byte");
        response.push(byte[0]);
    }
    String::from_utf8(response).expect("handshake utf8")
}

fn send_json(stream: &mut TcpStream, value: &Value) {
    let body = serde_json::to_vec(value).expect("encode frame");
    write_masked_frame(stream, 0x1, &body);
}

fn read_json(stream: &mut TcpStream) -> Value {
    let (opcode, payload) = read_ws_frame(stream);
    assert_eq!(opcode, 0x1, "expected a text frame");
    serde_json::from_slice(&payload).expect("decode frame")
}

fn decode_base64(text: &str) -> Vec<u8> {
    fn value(byte: u8) -> Option<u8> {
        match byte {
            b'A'..=b'Z' => Some(byte - b'A'),
            b'a'..=b'z' => Some(byte - b'a' + 26),
            b'0'..=b'9' => Some(byte - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let mut out = Vec::new();
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for byte in text.bytes() {
        if byte == b'=' {
            break;
        }
        let Some(six) = value(byte) else { continue };
        buffer = (buffer << 6) | u32::from(six);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buffer >> bits) & 0xff) as u8);
        }
    }
    out
}

#[test]
fn pty_is_refused_before_upgrade_when_the_host_offers_none() {
    let fixture = Fixture::start(false, true, "web");
    let session = fixture.create_session();
    let (status, headers, bytes) = fixture.api(
        "GET",
        &format!("/api/sessions/{session}/pty?cols=100&rows=40"),
        None,
        &[("Upgrade", "websocket")],
    );
    assert_eq!(status, 403, "{}", String::from_utf8_lossy(&bytes));
    assert!(
        headers
            .iter()
            .any(|(key, _)| key.eq_ignore_ascii_case("Content-Type")),
        "a refusal is a JSON error, not a bare 403"
    );
    let value: Value = serde_json::from_slice(&bytes).expect("decode refusal");
    assert_eq!(value["error"]["code"], "forbidden");
    assert!(
        value["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("full-access"),
        "{value}"
    );
}

#[test]
fn pty_refuses_a_read_only_session_even_when_the_host_has_a_factory() {
    let fixture = Fixture::start(true, true, "web");
    let session = fixture.create_session();
    let (status, changed) = fixture.api_json(
        "POST",
        &format!("/api/sessions/{session}/permission"),
        Some(&json!({ "preset": "read-only", "confirm": false })),
        &[("Idempotency-Key", "narrow-readonly")],
    );
    assert_eq!(status, 201, "permission: {changed}");
    assert_eq!(changed["sandbox"], "read-only");

    let (status, _, bytes) = fixture.api(
        "GET",
        &format!("/api/sessions/{session}/pty"),
        None,
        &[("Upgrade", "websocket")],
    );
    assert_eq!(status, 403, "{}", String::from_utf8_lossy(&bytes));
    let value: Value = serde_json::from_slice(&bytes).expect("decode refusal");
    assert_eq!(value["error"]["code"], "forbidden");
    assert!(
        value["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("read-only"),
        "{value}"
    );
    assert!(
        fixture.shared().lock().expect("shared").spawns.is_empty(),
        "a refused session must not start a shell"
    );
}

#[test]
fn pty_refuses_a_workspace_write_session_even_on_a_full_access_host() {
    let fixture = Fixture::start(true, true, "web");
    let session = fixture.create_session();
    let (status, changed) = fixture.api_json(
        "POST",
        &format!("/api/sessions/{session}/permission"),
        Some(&json!({ "preset": "workspace-write", "confirm": false })),
        &[("Idempotency-Key", "narrow-workspace-write")],
    );
    assert_eq!(status, 201, "permission: {changed}");
    assert_eq!(changed["sandbox"], "workspace-write");

    let (status, _, bytes) = fixture.api(
        "GET",
        &format!("/api/sessions/{session}/pty"),
        None,
        &[("Upgrade", "websocket")],
    );
    assert_eq!(status, 403, "{}", String::from_utf8_lossy(&bytes));
    let value: Value = serde_json::from_slice(&bytes).expect("decode refusal");
    assert_eq!(value["error"]["code"], "forbidden");
    let message = value["error"]["message"].as_str().unwrap_or("");
    assert!(
        message.contains("workspace-write") && message.contains("full-access"),
        "{value}"
    );
    assert!(
        fixture.shared().lock().expect("shared").spawns.is_empty(),
        "a narrowed session must not start an unsandboxed shell"
    );
}

#[test]
fn pty_ready_output_input_resize_kill_and_exit_travel_over_the_socket() {
    let fixture = Fixture::start(true, true, "web");
    let session = fixture.create_session();
    fixture.widen_to_full_access(&session);
    let mut stream = fixture.upgrade(&format!("/api/sessions/{session}/pty?cols=100&rows=40"));
    let head = read_upgrade_head(&mut stream);
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    assert!(
        head.contains(&format!("Sec-WebSocket-Protocol: {WS_SUBPROTOCOL}")),
        "{head}"
    );

    let ready = read_json(&mut stream);
    assert_eq!(ready["kind"], "ready");
    assert_eq!(ready["protocol"], 1);
    assert_eq!(ready["pid"], 4242);
    assert_eq!(ready["cols"], 100);
    assert_eq!(ready["rows"], 40);
    assert_eq!(
        ready["cwd"].as_str().unwrap_or(""),
        fixture.workspace().to_string_lossy()
    );

    // The fake shell writes "boot\r\n" on its first exit poll, which runs only
    // after `ready` was sent; ordering is therefore part of the contract.
    let boot = read_json(&mut stream);
    assert_eq!(boot["kind"], "output");
    assert_eq!(boot["protocol"], 1);
    assert_eq!(
        decode_base64(boot["data"].as_str().expect("data")),
        b"boot\r\n"
    );

    send_json(
        &mut stream,
        &json!({ "kind": "input", "text": "echo hi\n" }),
    );
    let echoed = loop {
        let frame = read_json(&mut stream);
        if frame["kind"] == "output" {
            let text = String::from_utf8(decode_base64(frame["data"].as_str().expect("data")))
                .expect("utf8 output");
            if text.contains("echo:echo hi") {
                break text;
            }
        } else {
            panic!("unexpected frame while waiting for echo: {frame}");
        }
    };
    assert!(echoed.contains("echo hi"), "{echoed:?}");
    assert_eq!(
        fixture.shared().lock().expect("shared").writes,
        b"echo hi\n"
    );

    send_json(
        &mut stream,
        &json!({ "kind": "resize", "cols": 132, "rows": 43 }),
    );
    let resized = loop {
        let frame = read_json(&mut stream);
        if frame["kind"] == "output" {
            let text = String::from_utf8(decode_base64(frame["data"].as_str().expect("data")))
                .expect("utf8 output");
            if text.contains("resize:132x43") {
                break text;
            }
        } else {
            panic!("unexpected frame while waiting for resize: {frame}");
        }
    };
    assert!(resized.contains("resize:132x43"), "{resized:?}");
    assert_eq!(
        fixture.shared().lock().expect("shared").resizes,
        vec![(132, 43)]
    );

    // An out-of-bounds resize is denied and never reaches the process.
    send_json(
        &mut stream,
        &json!({ "kind": "resize", "cols": 5, "rows": 43 }),
    );
    let denied = read_json(&mut stream);
    assert_eq!(denied["kind"], "denied");
    assert!(
        denied["reason"]
            .as_str()
            .unwrap_or("")
            .contains("resize needs cols and rows"),
        "{denied}"
    );
    assert_eq!(
        fixture.shared().lock().expect("shared").resizes,
        vec![(132, 43)]
    );

    // "exit" tells the fake shell to report exit code 7 on its next poll.
    send_json(&mut stream, &json!({ "kind": "input", "text": "exit\n" }));
    let exit = loop {
        let frame = read_json(&mut stream);
        if frame["kind"] == "exit" {
            break frame;
        }
        assert_eq!(frame["kind"], "output", "unexpected frame: {frame}");
    };
    assert_eq!(exit["exitCode"], 7);
    assert_eq!(exit["protocol"], 1);

    // The monitor thread is done; closing the socket still kills the process.
    drop(stream);
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let kills = fixture.shared().lock().expect("shared").kills;
        if kills >= 1 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "closing the socket must kill the shell"
        );
        thread::sleep(Duration::from_millis(10));
    }

    let spawns = fixture.shared().lock().expect("shared").spawns.clone();
    assert_eq!(spawns.len(), 1);
    assert_eq!(spawns[0].0, session);
    assert_eq!(spawns[0].1, fixture.workspace());
    assert_eq!((spawns[0].2, spawns[0].3), (100, 40));
}

#[test]
fn pty_socket_close_kills_the_shell_and_clamps_requested_dimensions() {
    let fixture = Fixture::start(true, true, "web");
    let session = fixture.create_session();
    fixture.widen_to_full_access(&session);
    let mut stream = fixture.upgrade(&format!("/api/sessions/{session}/pty?cols=5&rows=9999"));
    let head = read_upgrade_head(&mut stream);
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    let ready = read_json(&mut stream);
    assert_eq!(ready["kind"], "ready");
    assert_eq!(ready["cols"], 20, "tiny cols clamp to the minimum");
    assert_eq!(ready["rows"], 200, "huge rows clamp to the maximum");

    let spawns = fixture.shared().lock().expect("shared").spawns.clone();
    assert_eq!(spawns.len(), 1);
    assert_eq!((spawns[0].2, spawns[0].3), (20, 200));

    // Closing the browser socket without asking to kill still reaps the shell.
    drop(stream);
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let kills = fixture.shared().lock().expect("shared").kills;
        if kills >= 1 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "a closed pty socket must kill its shell"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn guard_reports_auto_review_hooks_and_terminal_capabilities() {
    let fixture = Fixture::start(true, true, "web");
    let session = fixture.create_session();
    let hook_dir = fixture.workspace().join(".claude");
    fs::create_dir_all(&hook_dir).expect("hook dir");
    let hooks = json!({
        "hooks": {
            "PreToolUse": [
                {"matcher": "shell", "hooks": [
                    {"type": "command", "command": "echo pre", "timeout": 12}
                ]}
            ],
            "SessionStart": [
                {"hooks": [{"type": "command", "command": "echo start"}]}
            ]
        }
    });
    fs::write(hook_dir.join("hooks.json"), hooks.to_string()).expect("write hooks");

    let (status, guard) =
        fixture.api_json("GET", &format!("/api/sessions/{session}/guard"), None, &[]);
    assert_eq!(status, 200, "guard: {guard}");
    assert_eq!(guard["sessionId"], session);
    assert_eq!(guard["autoReview"]["active"], false);
    assert_eq!(guard["autoReview"]["mode"], "web");
    assert_eq!(guard["autoReview"]["processCap"], "web");
    assert!(guard["autoReview"]["sandbox"].is_string(), "{guard}");
    assert_eq!(guard["terminal"]["command"], true);
    assert_eq!(guard["terminal"]["interactive"], true);

    let files = guard["externalHooks"]["files"]
        .as_array()
        .expect("hook files");
    assert_eq!(files.len(), 1, "{guard}");
    assert!(files[0].as_str().unwrap_or("").ends_with("hooks.json"));
    let rows = guard["externalHooks"]["hooks"]
        .as_array()
        .expect("hook rows");
    assert_eq!(rows.len(), 2, "{guard}");
    let pre = rows
        .iter()
        .find(|row| row["event"] == "PreToolUse")
        .expect("PreToolUse row");
    assert_eq!(pre["command"], "echo pre");
    assert_eq!(pre["matcher"], "shell");
    assert_eq!(pre["timeoutSec"], 12);
    assert_eq!(pre["active"], true);
    let start = rows
        .iter()
        .find(|row| row["event"] == "SessionStart")
        .expect("SessionStart row");
    assert_eq!(start["active"], true);
    assert_eq!(guard["externalHooks"]["notes"], json!([]), "{guard}");

    // Recording the auto approval mode flips auto-review on for this session.
    let (status, changed) = fixture.api_json(
        "POST",
        &format!("/api/sessions/{session}/approve"),
        Some(&json!({ "approve": "auto" })),
        &[("Idempotency-Key", "approve-auto")],
    );
    assert_eq!(status, 201, "approve: {changed}");
    let (status, guard) =
        fixture.api_json("GET", &format!("/api/sessions/{session}/guard"), None, &[]);
    assert_eq!(status, 200, "guard: {guard}");
    assert_eq!(guard["autoReview"]["active"], true);
    assert_eq!(guard["autoReview"]["mode"], "auto");
    assert_eq!(guard["autoReview"]["processCap"], "web");
}

#[test]
fn guard_keeps_auto_review_inactive_when_the_process_cap_is_never() {
    let fixture = Fixture::start(false, false, "never");
    let session = fixture.create_session();
    let (status, changed) = fixture.api_json(
        "POST",
        &format!("/api/sessions/{session}/approve"),
        Some(&json!({ "approve": "auto" })),
        &[("Idempotency-Key", "approve-auto-no-pty")],
    );
    assert_eq!(status, 201, "approve: {changed}");
    let (status, guard) =
        fixture.api_json("GET", &format!("/api/sessions/{session}/guard"), None, &[]);
    assert_eq!(status, 200, "guard: {guard}");
    assert_eq!(guard["autoReview"]["active"], false);
    assert_eq!(guard["autoReview"]["mode"], "auto");
    assert_eq!(guard["autoReview"]["processCap"], "never");
    assert_eq!(guard["terminal"]["command"], false);
    assert_eq!(guard["terminal"]["interactive"], false);
    assert_eq!(guard["externalHooks"]["files"], json!([]));
    assert_eq!(guard["externalHooks"]["hooks"], json!([]));
    assert_eq!(guard["externalHooks"]["notes"], json!([]));

    let (status, missing) = fixture.api_json("GET", "/api/sessions/sess_missing/guard", None, &[]);
    assert_eq!(status, 404, "missing guard: {missing}");
}
