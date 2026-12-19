//! Process-backend protocol-v2 tests against a native fake worker.
//!
//! The worker is a small binary in this crate, not a platform shell script:
//! PowerShell's first start is slow and can stall on a loaded CI runner, which
//! made these tests time out for reasons unrelated to the backend.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use h_agent_agent::Cancel;
use h_agent_subagent::{Backend, BackendRequest, Mode, ProcessBackend, StopReason};

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

fn worker_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_fake_v2_worker"))
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "h-agent-backend-v2-{tag}-{}-{}",
        std::process::id(),
        NEXT_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("temp dir");
    dir
}

#[test]
fn process_backend_v2_handshakes_runs_and_shuts_down() {
    let dir = temp_dir("run");
    let backend =
        ProcessBackend::new(worker_bin(), Vec::new()).with_timeout(Duration::from_secs(15));
    let out = backend
        .call(&BackendRequest::run("hello", Mode::OneShot, "/w"))
        .expect("protocol-v2 worker completes");
    assert!(out.ok, "{out:?}");
    assert_eq!(out.stop_reason, Some(StopReason::Completed));
    assert_eq!(out.session_id.as_deref(), Some("s1"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn process_backend_v2_forwards_cancel_and_reports_cancelled() {
    let dir = temp_dir("cancel");
    let marker = dir.join("run-started");
    let backend = ProcessBackend::new(worker_bin(), vec![marker.to_string_lossy().into_owned()])
        .with_timeout(Duration::from_secs(15));
    let cancel = Cancel::default();
    let signal = cancel.clone();
    let cancel_started = Arc::new(std::sync::Mutex::new(None::<Instant>));
    let cancel_probe = Arc::clone(&cancel_started);
    let worker_marker = marker.clone();
    let worker = std::thread::spawn(move || {
        // Measure cancellation latency after the fake worker has actually
        // entered the run, not while the process is still starting up.
        let deadline = Instant::now() + Duration::from_secs(10);
        while !worker_marker.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            worker_marker.exists(),
            "fake worker never entered the cancel-me run"
        );
        *cancel_probe.lock().unwrap() = Some(Instant::now());
        signal.cancel();
    });
    let outcome = backend
        .call_with_cancel(
            &BackendRequest::run("cancel-me", Mode::OneShot, "/w"),
            &cancel,
        )
        .expect("a cancelled worker still returns a settled outcome");
    assert_eq!(outcome.stop_reason, Some(StopReason::Cancelled));
    let error = outcome
        .into_result()
        .expect_err("a cancelled run must not look successful");
    worker.join().unwrap();
    assert!(
        h_agent_agent::is_cancelled(&error),
        "expected cancellation sentinel, got: {}",
        error.message()
    );
    let cancel_latency = cancel_started
        .lock()
        .unwrap()
        .expect("cancel was signalled")
        .elapsed();
    assert!(
        cancel_latency < Duration::from_secs(5),
        "cancel took {cancel_latency:?}"
    );
    let _ = fs::remove_dir_all(&dir);
}
