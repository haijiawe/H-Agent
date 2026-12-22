//! M-02 latency harness: `GET /api/sessions` with 100 sessions.
//!
//! This is a real loopback server serving real logs from a temp data directory;
//! it is not a microbenchmark of `Store::list`. The audit's acceptance was
//! p95 < 100 ms for 100 sessions, so the test measures exactly that shape and
//! fails if the cached list path regresses past the budget.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use h_agent_server::api::Options;
use h_agent_server::Server;
use serde_json::{json, Value};

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

/// Both cases assert wall-clock p95 budgets against real filesystem reads; run
/// them one at a time so they do not compete for the same disk queue.
fn bench_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

struct TempGuard(PathBuf);

impl Drop for TempGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Fixture {
    addr: String,
    token: String,
    data_dir: PathBuf,
    _temp: TempGuard,
}

impl Fixture {
    fn start(label: &str) -> Self {
        let data_dir = std::env::temp_dir().join(format!(
            "agent-list-latency-{}-{}-{}",
            label,
            std::process::id(),
            NEXT_DIR.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&data_dir);
        fs::create_dir_all(&data_dir).expect("data dir");
        let options = Options {
            addr: "127.0.0.1:0".to_string(),
            data_dir: data_dir.clone(),
            version: "list-latency-test".to_string(),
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
            data_dir: data_dir.clone(),
            _temp: TempGuard(data_dir),
        }
    }

    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> (u16, String) {
        let bearer = format!("Bearer {}", self.token);
        let origin = format!("http://{}", self.addr);
        let mut request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nX-H-Agent-Protocol: 1\r\nOrigin: {origin}\r\nAuthorization: {bearer}\r\n",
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

    fn create(&self, index: usize) {
        let workspace = self.data_dir.join(format!("workspace-{index}"));
        fs::create_dir_all(&workspace).expect("workspace");
        let (status, body) = self.call(
            "POST",
            "/api/sessions",
            Some(&json!({ "workspace": workspace.display().to_string() })),
        );
        assert_eq!(status, 201, "{body}");
    }
}

fn percentile(sorted: &[Duration], percent: usize) -> Duration {
    let index = (sorted.len() * percent).div_ceil(100).saturating_sub(1);
    sorted[index]
}

#[test]
fn listing_one_hundred_sessions_stays_under_100ms_p95() {
    let _bench = bench_lock()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let fixture = Fixture::start("hundred");
    for index in 0..100 {
        fixture.create(index);
    }
    // Warm the cache and the HTTP path once; the measurement is for a list a
    // reader opens after the first load.
    for _ in 0..5 {
        let (status, body) = fixture.call("GET", "/api/sessions?limit=100", None);
        assert_eq!(status, 200, "{body}");
    }
    let mut samples = Vec::with_capacity(100);
    for _ in 0..100 {
        let started = Instant::now();
        let (status, body) = fixture.call("GET", "/api/sessions?limit=100", None);
        samples.push(started.elapsed());
        assert_eq!(status, 200, "{body}");
        let value: Value = serde_json::from_str(&body).expect("json");
        assert_eq!(
            value["sessions"].as_array().map(Vec::len),
            Some(100),
            "{body}"
        );
    }
    samples.sort_unstable();
    let p50 = percentile(&samples, 50);
    let p95 = percentile(&samples, 95);
    eprintln!("list_sessions_100 p50={p50:?} p95={p95:?}");
    assert!(
        p95 < Duration::from_millis(100),
        "p95 {p95:?} exceeds the 100 ms budget"
    );
}

#[test]
fn concurrent_session_listing_stays_under_250ms_p95() {
    let _bench = bench_lock()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    const READERS: usize = 8;
    const PER_READER: usize = 25;

    let fixture = Arc::new(Fixture::start("concurrent"));
    for index in 0..100 {
        fixture.create(index);
    }
    for _ in 0..5 {
        let (status, body) = fixture.call("GET", "/api/sessions?limit=100", None);
        assert_eq!(status, 200, "{body}");
    }

    let (sender, receiver) = mpsc::channel();
    let mut workers = Vec::with_capacity(READERS);
    for _ in 0..READERS {
        let fixture = Arc::clone(&fixture);
        let sender = sender.clone();
        workers.push(thread::spawn(move || {
            let mut local = Vec::with_capacity(PER_READER);
            for _ in 0..PER_READER {
                let started = Instant::now();
                let (status, body) = fixture.call("GET", "/api/sessions?limit=100", None);
                local.push(started.elapsed());
                assert_eq!(status, 200, "{body}");
                let value: Value = serde_json::from_str(&body).expect("json");
                assert_eq!(
                    value["sessions"].as_array().map(Vec::len),
                    Some(100),
                    "concurrent list returned the wrong count"
                );
            }
            for sample in local {
                sender.send(sample).expect("send sample");
            }
        }));
    }
    drop(sender);
    for worker in workers {
        worker.join().expect("concurrent reader panicked");
    }
    let mut samples: Vec<Duration> = receiver.iter().collect();
    assert_eq!(samples.len(), READERS * PER_READER);
    samples.sort_unstable();
    let p50 = percentile(&samples, 50);
    let p95 = percentile(&samples, 95);
    eprintln!("list_sessions_100_concurrent p50={p50:?} p95={p95:?}");
    assert!(
        p95 < Duration::from_millis(250),
        "concurrent p95 {p95:?} exceeds the 250 ms budget"
    );
}
