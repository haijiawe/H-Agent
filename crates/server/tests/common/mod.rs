//! The loopback server fixture shared by the route tests.
//!
//! Every route test used to carry its own copy of the same thirty-line
//! `Fixture::start` and the same raw HTTP/1.1 `call`. When one of them learned
//! something the others did not (a longer bind deadline, a different header),
//! the difference was invisible: the tests still passed, they just stopped
//! testing the same server. This module is the one copy.
//!
//! Tests that genuinely need a different setup still start their own server
//! (the terminal and WebSocket tests do); this is for the plain HTTP routes
//! that differ only in a temp-dir prefix.

#![allow(dead_code)]

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use haijiawe_server::api::Options;
use haijiawe_server::Server;
use serde_json::Value;

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

struct TempGuard(PathBuf);

impl Drop for TempGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A running server plus its token and data directory. Dropping it removes
/// the data directory; the listener thread is detached, exactly as the
/// per-test copies were.
pub struct Fixture {
    pub addr: String,
    pub token: String,
    pub data_dir: PathBuf,
    _temp: Option<TempGuard>,
}

impl Fixture {
    /// Start a server with the defaults every HTTP route test uses: an
    /// ephemeral loopback port, a fresh temp dir, and the short poll intervals
    /// that keep the suite fast.
    pub fn start(prefix: &str, label: &str, version: &str) -> Self {
        Self::with(prefix, label, version, |_| {})
    }

    /// Start a server and let the caller adjust `Options` after the defaults
    /// (workspace write, custom limits, ...).
    pub fn with(
        prefix: &str,
        label: &str,
        version: &str,
        configure: impl FnOnce(&mut Options),
    ) -> Self {
        let data_dir = std::env::temp_dir().join(format!(
            "{prefix}-{label}-{}-{}",
            std::process::id(),
            NEXT_DIR.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&data_dir);
        fs::create_dir_all(&data_dir).expect("data dir");
        let mut options = Options {
            addr: "127.0.0.1:0".to_string(),
            data_dir: data_dir.clone(),
            version: version.to_string(),
            poll_interval: Duration::from_millis(2),
            delta_interval: Duration::from_millis(2),
            ..Options::default()
        };
        configure(&mut options);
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
            data_dir: data_dir.clone(),
            _temp: Some(TempGuard(data_dir)),
        }
    }

    /// Start a second server on an **existing** data directory. The directory
    /// belongs to the caller; this fixture must not delete it on drop, which is
    /// exactly what lets a test prove that a restart reads the disk.
    pub fn start_at(data_dir: &Path, label: &str) -> Self {
        let options = Options {
            addr: "127.0.0.1:0".to_string(),
            data_dir: data_dir.to_path_buf(),
            version: format!("shared-fixture-{label}"),
            poll_interval: Duration::from_millis(2),
            delta_interval: Duration::from_millis(2),
            ..Options::default()
        };
        let server = Server::new(options).expect("restart server");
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
            data_dir: data_dir.to_path_buf(),
            _temp: None,
        }
    }

    /// `POST /api/memory/remember`, the common shape in the memory tests.
    pub fn remember(&self, scope: &str, workspace: &str, text: &str) -> (u16, String) {
        self.call(
            "POST",
            "/api/memory",
            Some(&serde_json::json!({
                "scope": scope,
                "workspace": workspace,
                "text": text,
            })),
        )
    }

    /// `GET /api/memory?<query>`.
    pub fn list(&self, query: &str) -> (u16, String) {
        self.call("GET", &format!("/api/memory?{query}"), None)
    }

    /// `POST /api/memory/compact`: preview with `dry_run=true`, or append the
    /// forget rows with `dry_run=false`.
    pub fn compact(&self, scope: &str, workspace: &str, dry_run: bool) -> (u16, String) {
        self.call(
            "POST",
            "/api/memory/compact",
            Some(&serde_json::json!({
                "scope": scope,
                "workspace": workspace,
                "dryRun": dry_run,
            })),
        )
    }

    /// One raw HTTP/1.1 request on one connection, with the protocol, Origin
    /// and bearer headers the server requires. Returns `(status, body)`.
    pub fn call(&self, method: &str, path: &str, body: Option<&Value>) -> (u16, String) {
        let bearer = format!("Bearer {}", self.token);
        let origin = format!("http://{}", self.addr);
        let mut request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nX-HAIJIWE-Protocol: 1\r\nOrigin: {origin}\r\nAuthorization: {bearer}\r\n",
            self.addr
        );
        let bytes = body.map(|value| serde_json::to_vec(value).expect("encode"));
        if let Some(bytes) = &bytes {
            request.push_str("Content-Type: application/json; charset=utf-8\r\n");
            request.push_str(&format!("Content-Length: {}\r\n", bytes.len()));
        }
        request.push_str("\r\n");

        let mut stream = TcpStream::connect(&self.addr).expect("connect");
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        stream.write_all(request.as_bytes()).expect("write");
        if let Some(bytes) = &bytes {
            stream.write_all(bytes).expect("write body");
        }
        let mut response = Vec::new();
        stream.read_to_end(&mut response).expect("read");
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
        (
            status,
            String::from_utf8(response[split + 4..].to_vec()).expect("utf8 body"),
        )
    }

    /// The same request with an `Idempotency-Key`, for the routes that
    /// treat a replay differently from a new call.
    pub fn call_key(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        key: &str,
    ) -> (u16, String) {
        let bearer = format!("Bearer {}", self.token);
        let origin = format!("http://{}", self.addr);
        let mut request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nX-HAIJIWE-Protocol: 1\r\nOrigin: {origin}\r\nAuthorization: {bearer}\r\nIdempotency-Key: {key}\r\n",
            self.addr
        );
        let bytes = body.map(|value| serde_json::to_vec(value).expect("encode"));
        if let Some(bytes) = &bytes {
            request.push_str("Content-Type: application/json; charset=utf-8\r\n");
            request.push_str(&format!("Content-Length: {}\r\n", bytes.len()));
        }
        request.push_str("\r\n");

        let mut stream = TcpStream::connect(&self.addr).expect("connect");
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        stream.write_all(request.as_bytes()).expect("write");
        if let Some(bytes) = &bytes {
            stream.write_all(bytes).expect("write body");
        }
        let mut response = Vec::new();
        stream.read_to_end(&mut response).expect("read");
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
        (
            status,
            String::from_utf8(response[split + 4..].to_vec()).expect("utf8 body"),
        )
    }

    /// Create one session in this fixture's data dir and return its id. Uses
    /// a workspace under the temp dir so the route under test always has one.
    pub fn create(&self) -> String {
        let workspace = self.data_dir.join("workspace");
        fs::create_dir_all(&workspace).expect("workspace");
        let (status, body) = self.call(
            "POST",
            "/api/sessions",
            Some(&serde_json::json!({ "workspace": workspace.display().to_string() })),
        );
        assert_eq!(status, 201, "{body}");
        let value: Value = serde_json::from_str(&body).expect("json");
        value["session"]["id"].as_str().expect("id").to_string()
    }

    /// The memory manifest path inside this fixture's data dir.
    pub fn store_path(&self) -> PathBuf {
        self.data_dir.join("memory").join("memory.jsonl")
    }

    pub fn store_bytes(&self) -> Vec<u8> {
        fs::read(self.store_path()).unwrap_or_default()
    }

    pub fn store_lines(&self) -> usize {
        String::from_utf8(self.store_bytes())
            .expect("utf8 store")
            .lines()
            .filter(|line| !line.trim().is_empty())
            .count()
    }

    /// The same path under a name that says what it is outside the memory
    /// route tests.
    pub fn memory_path(&self) -> PathBuf {
        self.store_path()
    }
}

/// The memory route's `entries` array, parsed once so each test asserts on
/// JSON rather than on string formatting.
pub fn entries(body: &str) -> Vec<Value> {
    let value: Value = serde_json::from_str(body).expect("json");
    value["entries"].as_array().cloned().unwrap_or_default()
}

/// Most tests only need the address; this keeps the type name visible in
/// signatures without requiring a path import at every call site.
pub fn addr_of(fixture: &Fixture) -> &str {
    fixture.addr.as_str()
}

/// A temp directory the test can hand to `Options::data_dir` when it needs to
/// inspect the files directly rather than through the fixture.
pub fn temp_dir(prefix: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "{prefix}-{}-{}",
        std::process::id(),
        NEXT_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).expect("temp dir");
    path
}

/// `create_dir_all` is repeated at call sites; keeping this alias makes the
/// shared fixture usable from a test that only has a `&Path`.
pub fn ensure_dir(path: &Path) {
    fs::create_dir_all(path).expect("create dir");
}
