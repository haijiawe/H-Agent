//! Live `pty` tool acceptance. Run on Windows:
//!
//! `cargo test -p haijiawe-tool --offline --test pty_live -- --ignored --nocapture`

use std::fs;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use haijiawe_tool::{Call, Limits, PtyTool, Tool};
use serde_json::{json, Value};

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "haijiawe-pty-tool-live-{}-{tag}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("scratch");
    dir
}

fn call(workspace: &std::path::Path, args: Value) -> Call {
    Call::new("c1", "pty", args, workspace.to_string_lossy().to_string())
}

#[test]
#[ignore = "requires Windows ConPTY and powershell.exe"]
fn a_live_pty_start_write_read_resize_and_kill() {
    if !cfg!(windows) {
        eprintln!("SKIP: pty is Windows-only");
        return;
    }
    let dir = scratch("live");
    let tool = PtyTool::new(Limits::default());
    let started = tool.call(call(
        &dir,
        json!({
            "action": "start",
            "command": "powershell.exe",
            "args": ["-NoLogo", "-NoProfile", "-NoExit"],
            "cols": 80,
            "rows": 24
        }),
    ));
    assert!(
        !started.is_error,
        "start: {} {}",
        started.code, started.output
    );
    let id = started.meta.get("id").and_then(Value::as_str).expect("id");
    let id = id.to_string();

    let wrote = tool.call(call(
        &dir,
        json!({"action": "write", "id": id, "text": "Write-Output pty-tool-live"}),
    ));
    assert!(!wrote.is_error, "write: {} {}", wrote.code, wrote.output);

    let mut found = false;
    let started_at = Instant::now();
    while started_at.elapsed() < Duration::from_secs(10) {
        let read = tool.call(call(&dir, json!({"action": "read", "id": id})));
        assert!(!read.is_error, "read: {} {}", read.code, read.output);
        if read.output.contains("pty-tool-live") {
            found = true;
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    assert!(found, "pty log never contained the marker");

    let resized = tool.call(call(
        &dir,
        json!({"action": "resize", "id": id, "cols": 100, "rows": 30}),
    ));
    assert!(
        !resized.is_error,
        "resize: {} {}",
        resized.code, resized.output
    );

    let status = tool.call(call(&dir, json!({"action": "status", "id": id})));
    assert!(
        !status.is_error,
        "status: {} {}",
        status.code, status.output
    );
    assert!(status.output.contains("running"), "{}", status.output);

    let killed = tool.call(call(&dir, json!({"action": "kill", "id": id})));
    assert!(!killed.is_error, "kill: {} {}", killed.code, killed.output);
    let _ = fs::remove_dir_all(dir);
}
