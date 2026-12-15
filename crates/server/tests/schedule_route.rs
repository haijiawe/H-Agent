//! `GET /api/schedules` on a real loopback listener: shapes, empty state,
//! and the diagnostic an unreadable registry produces.
//!
//! The route is a read of `<dataDir>/schedules/tasks.json`; these cases build
//! that file with `haijiawe_schedule::Registry` so they exercise the answer,
//! not `haijiawe schedule add`.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use haijiawe_schedule::{Registry, Task};
use haijiawe_server::api::Options;
use haijiawe_server::Server;
use serde_json::{json, Value};

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

struct TempGuard(PathBuf);

impl Drop for TempGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// One server on an ephemeral port, one temp data dir, one GET helper.
struct Fixture {
    addr: String,
    token: String,
    data_dir: PathBuf,
    _temp: TempGuard,
}

impl Fixture {
    fn start(label: &str) -> Self {
        let data_dir = std::env::temp_dir().join(format!(
            "haijiawe-schedule-route-{}-{}-{}",
            label,
            std::process::id(),
            NEXT_DIR.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&data_dir);
        fs::create_dir_all(&data_dir).expect("data dir");
        let options = Options {
            addr: "127.0.0.1:0".to_string(),
            data_dir: data_dir.clone(),
            version: "schedule-route-test".to_string(),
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

    fn get(&self, path: &str) -> String {
        self.api("GET", path, None).2
    }

    /// One request with the same headers the browser sends. The body is an
    /// optional JSON value; every write route requires an Origin and the
    /// protocol header, so tests must not take a shortcut around them.
    fn api(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> (u16, Vec<(String, String)>, String) {
        self.api_with_origin(method, path, body, true)
    }

    fn api_without_origin(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> (u16, Vec<(String, String)>, String) {
        self.api_with_origin(method, path, body, false)
    }

    fn api_with_origin(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        with_origin: bool,
    ) -> (u16, Vec<(String, String)>, String) {
        let payload = body.map(|value| value.to_string()).unwrap_or_default();
        let bearer = format!("Bearer {}", self.token);
        let origin = if with_origin {
            format!("Origin: http://{}\r\n", self.addr)
        } else {
            String::new()
        };
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nX-HAIJIWE-Protocol: 1\r\n{origin}Authorization: {bearer}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}",
            self.addr,
            payload.len()
        );
        let mut stream = TcpStream::connect(&self.addr).expect("connect");
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        stream.write_all(request.as_bytes()).expect("write");
        let mut response = Vec::new();
        stream.read_to_end(&mut response).expect("read");
        let split = response
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .expect("header terminator");
        let head = String::from_utf8_lossy(&response[..split]);
        let status = head
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse().ok())
            .expect("status line");
        let headers = head
            .lines()
            .skip(1)
            .filter_map(|line| line.split_once(':'))
            .map(|(name, value)| (name.trim().to_string(), value.trim().to_string()))
            .collect();
        let body = String::from_utf8(response[split + 4..].to_vec()).expect("utf8 body");
        (status, headers, body)
    }
}

#[test]
fn a_missing_registry_is_an_empty_list_and_still_names_the_path() {
    let fixture = Fixture::start("empty");
    let body = fixture.get("/api/schedules");
    assert!(body.contains("\"tasks\":[]"), "{body}");
    // The path is reported even when the file does not exist: an operator has
    // to be able to find where the registry would live.
    assert!(body.contains("tasks.json"), "{body}");
}

#[test]
fn a_recorded_task_reports_its_rule_and_a_next_occurrence() {
    let fixture = Fixture::start("one");
    // 与 CLI 一致：单数 `schedule`（crates/cli/src/goal/schedulecmd.rs:208）。
    let registry = Registry::open(fixture.data_dir.join("schedule"));
    let task = Task::new(
        "FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
        "stand up",
        1_794_873_600_000,
        1_794_873_600_000,
    );
    registry.add(task).expect("add");

    let body = fixture.get("/api/schedules");
    assert!(body.contains("stand up"), "{body}");
    assert!(body.contains("FREQ=DAILY"), "{body}");
    assert!(body.contains("\"nextMs\":"), "{body}");
    assert!(!body.contains("\"nextMs\":null"), "{body}");
}

#[test]
fn an_unreadable_registry_explains_itself_instead_of_failing() {
    let fixture = Fixture::start("broken");
    fs::create_dir_all(fixture.data_dir.join("schedule")).expect("schedule dir");
    // An empty file is not an empty list: the registry refuses it precisely so
    // the next save cannot erase every schedule. The route must say so.
    fs::write(fixture.data_dir.join("schedule").join("tasks.json"), "").expect("write");

    let body = fixture.get("/api/schedules");
    assert!(body.contains("\"tasks\":[]"), "{body}");
    assert!(body.contains("could not be read"), "{body}");
}

#[test]
fn posting_a_task_writes_it_and_returns_the_same_report_as_get() {
    let fixture = Fixture::start("add");
    let (status, _, body) = fixture.api(
        "POST",
        "/api/schedules",
        Some(&json!({
            "rule": "FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
            "prompt": "read the inbox",
            "target": "s_01jya7c9q3r5t7v9w1x3y5zz",
        })),
    );
    assert_eq!(status, 201, "{body}");
    let report: Value = serde_json::from_str(&body).expect("decode add");
    let task = &report["tasks"][0];
    assert_eq!(task["prompt"], "read the inbox");
    assert_eq!(task["rule"], "FREQ=DAILY;BYHOUR=9;BYMINUTE=0");
    assert_eq!(task["target"], "s_01jya7c9q3r5t7v9w1x3y5zz");
    assert_eq!(
        task["sandbox"], "workspace-write",
        "an add without a sandbox gets the confined mode"
    );
    assert!(task["nextMs"].is_i64(), "{report}");
    assert_eq!(report["diagnostics"], json!([]));

    let body = fixture.get("/api/schedules");
    let read_back: Value = serde_json::from_str(&body).expect("decode get");
    assert_eq!(read_back, report);
}

#[test]
fn deleting_a_task_removes_the_row_and_returns_the_remaining_report() {
    let fixture = Fixture::start("delete");
    let (status, _, body) = fixture.api(
        "POST",
        "/api/schedules",
        Some(&json!({ "rule": "FREQ=HOURLY;BYMINUTE=0", "prompt": "tick" })),
    );
    assert_eq!(status, 201, "{body}");
    let report: Value = serde_json::from_str(&body).expect("decode add");
    let id = report["tasks"][0]["id"].as_str().expect("id").to_string();

    let (status, _, body) = fixture.api("DELETE", &format!("/api/schedules/{id}"), None);
    assert_eq!(status, 200, "{body}");
    let after: Value = serde_json::from_str(&body).expect("decode delete");
    assert_eq!(after["tasks"], json!([]));
    assert_eq!(after["diagnostics"], json!([]));

    let (status, _, body) = fixture.api("DELETE", &format!("/api/schedules/{id}"), None);
    assert_eq!(status, 404, "{body}");
    assert!(
        body.contains("no such scheduled task"),
        "a stale delete must say the row is gone: {body}"
    );
}

#[test]
fn patching_a_task_changes_it_and_pausing_keeps_it_out_of_the_tick() {
    let fixture = Fixture::start("patch");
    let (status, _, body) = fixture.api(
        "POST",
        "/api/schedules",
        Some(&json!({ "rule": "FREQ=HOURLY;BYMINUTE=0", "prompt": "tick" })),
    );
    assert_eq!(status, 201, "{body}");
    let report: Value = serde_json::from_str(&body).expect("decode add");
    let id = report["tasks"][0]["id"].as_str().expect("id").to_string();

    let (status, _, body) = fixture.api(
        "PATCH",
        &format!("/api/schedules/{id}"),
        Some(&json!({ "prompt": "stand up", "paused": true })),
    );
    assert_eq!(status, 200, "{body}");
    let after: Value = serde_json::from_str(&body).expect("decode patch");
    assert_eq!(after["tasks"][0]["prompt"], "stand up");
    assert_eq!(after["tasks"][0]["paused"], true);
    assert_eq!(after["tasks"][0]["rule"], "FREQ=HOURLY;BYMINUTE=0");

    // Paused is a property of the registry, not only of the answer: the tick
    // reads the same file and must see it.
    let registry = Registry::open(fixture.data_dir.join("schedule"));
    assert!(
        registry.due(i64::MAX).expect("due works").is_empty(),
        "a paused task must not be handed to the tick"
    );

    let (status, _, body) = fixture.api(
        "PATCH",
        &format!("/api/schedules/{id}"),
        Some(&json!({ "paused": false, "rule": "FREQ=DAILY;BYHOUR=9;BYMINUTE=0" })),
    );
    assert_eq!(status, 200, "{body}");
    let resumed: Value = serde_json::from_str(&body).expect("decode resume");
    assert_eq!(resumed["tasks"][0]["paused"], false);
    assert_eq!(
        resumed["tasks"][0]["rule"],
        "FREQ=DAILY;BYHOUR=9;BYMINUTE=0"
    );
}

#[test]
fn a_patch_with_nothing_to_change_or_a_bad_rule_is_refused_without_writing() {
    let fixture = Fixture::start("patch-invalid");
    let (status, _, body) = fixture.api(
        "POST",
        "/api/schedules",
        Some(&json!({ "rule": "FREQ=HOURLY;BYMINUTE=0", "prompt": "tick" })),
    );
    assert_eq!(status, 201, "{body}");
    let report: Value = serde_json::from_str(&body).expect("decode add");
    let id = report["tasks"][0]["id"].as_str().expect("id").to_string();

    let (status, _, body) = fixture.api("PATCH", &format!("/api/schedules/{id}"), Some(&json!({})));
    assert_eq!(status, 422, "{body}");

    let (status, _, body) = fixture.api(
        "PATCH",
        &format!("/api/schedules/{id}"),
        Some(&json!({ "rule": "not an rrule" })),
    );
    assert_eq!(status, 422, "{body}");

    let read_back: Value =
        serde_json::from_str(&fixture.get("/api/schedules")).expect("decode get");
    assert_eq!(read_back["tasks"][0]["rule"], "FREQ=HOURLY;BYMINUTE=0");
    assert_eq!(read_back["tasks"][0]["prompt"], "tick");
    assert_eq!(read_back["tasks"][0]["paused"], false);

    let (status, _, body) = fixture.api(
        "PATCH",
        "/api/schedules/s_01jya7c9q3r5t7v9w1x3y5zz",
        Some(&json!({ "paused": true })),
    );
    assert_eq!(status, 404, "{body}");
}

#[test]
fn patching_a_task_needs_the_same_origin_as_every_other_write() {
    let fixture = Fixture::start("patch-origin");
    let (status, _, body) = fixture.api(
        "POST",
        "/api/schedules",
        Some(&json!({ "rule": "FREQ=HOURLY;BYMINUTE=0", "prompt": "tick" })),
    );
    assert_eq!(status, 201, "{body}");
    let report: Value = serde_json::from_str(&body).expect("decode add");
    let id = report["tasks"][0]["id"].as_str().expect("id").to_string();

    let (status, _, body) = fixture.api_without_origin(
        "PATCH",
        &format!("/api/schedules/{id}"),
        Some(&json!({ "paused": true })),
    );
    assert_eq!(status, 403, "{body}");
    let after: Value = serde_json::from_str(&fixture.get("/api/schedules")).expect("decode get");
    assert_eq!(after["tasks"][0]["paused"], false);
}

#[test]
fn running_a_task_now_queues_one_delivery_without_firing_a_turn() {
    let fixture = Fixture::start("run-now");
    let (status, _, body) = fixture.api(
        "POST",
        "/api/schedules",
        Some(&json!({ "rule": "FREQ=DAILY;BYHOUR=9;BYMINUTE=0", "prompt": "now" })),
    );
    assert_eq!(status, 201, "{body}");
    let report: Value = serde_json::from_str(&body).expect("decode add");
    let id = report["tasks"][0]["id"].as_str().expect("id").to_string();

    let (status, _, body) = fixture.api("POST", &format!("/api/schedules/{id}/run"), None);
    assert_eq!(status, 200, "{body}");
    let queued: Value = serde_json::from_str(&body).expect("decode run");
    assert!(queued["tasks"][0]["runRequestedMs"].is_i64(), "{queued}");
    assert_eq!(queued["tasks"][0]["runs"], 0, "a queue is not a run yet");

    // The tick reads the same registry: a paused task with a queued manual run
    // is delivered once, and the request is cleared when the run is recorded.
    let (status, _, _) = fixture.api(
        "PATCH",
        &format!("/api/schedules/{id}"),
        Some(&json!({ "paused": true })),
    );
    assert_eq!(status, 200);
    let registry = Registry::open(fixture.data_dir.join("schedule"));
    let due = registry.due(i64::MAX).expect("due works");
    assert_eq!(due.len(), 1, "a manual run wins over pause");
    registry
        .mark_run(&id, due[0].at_ms)
        .expect("record the manual run");
    let after = registry.get(&id).expect("get").expect("present");
    assert_eq!(after.run_requested_ms, None);
    assert_eq!(after.runs, 1);

    let (status, _, body) = fixture.api("POST", "/api/schedules/nope/run", None);
    assert_eq!(status, 404, "{body}");
}

#[test]
fn running_a_task_now_needs_the_same_origin_as_every_other_write() {
    let fixture = Fixture::start("run-origin");
    let (status, _, body) = fixture.api(
        "POST",
        "/api/schedules",
        Some(&json!({ "rule": "FREQ=HOURLY;BYMINUTE=0", "prompt": "tick" })),
    );
    assert_eq!(status, 201, "{body}");
    let report: Value = serde_json::from_str(&body).expect("decode add");
    let id = report["tasks"][0]["id"].as_str().expect("id").to_string();

    let (status, _, body) =
        fixture.api_without_origin("POST", &format!("/api/schedules/{id}/run"), None);
    assert_eq!(status, 403, "{body}");
    let after: Value = serde_json::from_str(&fixture.get("/api/schedules")).expect("decode get");
    assert!(
        after["tasks"][0]["runRequestedMs"].is_null(),
        "a cross-site run must not queue anything: {after}"
    );
}

#[test]
fn an_invalid_rule_is_rejected_before_the_registry_is_written() {
    let fixture = Fixture::start("bad-rule");
    for body in [
        json!({ "rule": "not an rrule", "prompt": "never" }),
        json!({ "rule": "FREQ=DAILY", "prompt": "   " }),
        json!({ "rule": "", "prompt": "empty rule" }),
        json!({ "rule": "FREQ=DAILY", "prompt": "past", "startMs": -1 }),
        json!({ "rule": "FREQ=DAILY", "prompt": "escape", "target": "../../outside" }),
        json!({ "rule": "FREQ=DAILY", "prompt": "escape", "target": "C:evil" }),
        json!({ "rule": "FREQ=DAILY", "prompt": "escape", "target": ".hidden" }),
    ] {
        let (status, _, message) = fixture.api("POST", "/api/schedules", Some(&body));
        assert_eq!(status, 422, "{body}: {message}");
    }
    let path = fixture.data_dir.join("schedule").join("tasks.json");
    assert!(
        !path.exists(),
        "a rejected rule must not leave a registry behind: {}",
        path.display()
    );
}

#[test]
fn schedule_writes_on_an_unknown_id_are_not_found() {
    let fixture = Fixture::start("unknown-id");
    let (status, _, body) =
        fixture.api("DELETE", "/api/schedules/s_01jya7c9q3r5t7v9w1x3y5zz", None);
    assert_eq!(status, 404, "{body}");
}

#[test]
fn deleting_a_task_needs_the_same_origin_as_every_other_write() {
    let fixture = Fixture::start("delete-origin");
    let (status, _, body) = fixture.api(
        "POST",
        "/api/schedules",
        Some(&json!({ "rule": "FREQ=HOURLY;BYMINUTE=0", "prompt": "tick" })),
    );
    assert_eq!(status, 201, "{body}");
    let report: Value = serde_json::from_str(&body).expect("decode add");
    let id = report["tasks"][0]["id"].as_str().expect("id");

    let (status, _, body) =
        fixture.api_without_origin("DELETE", &format!("/api/schedules/{id}"), None);
    assert_eq!(status, 403, "{body}");
    let after = fixture.get("/api/schedules");
    assert!(
        after.contains(id),
        "a cross-site delete must leave the task in place: {after}"
    );
}

#[test]
fn unsupported_methods_name_what_is_allowed() {
    let fixture = Fixture::start("method");
    let (status, headers, _) = fixture.api("PUT", "/api/schedules", Some(&json!({})));
    assert_eq!(status, 405);
    assert_eq!(
        headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("Allow"))
            .map(|(_, value)| value.as_str()),
        Some("GET, POST")
    );
}
