//! Live acceptance for `browser_session`. This starts Edge/Chrome through the
//! Node helper, so it is ignored by default. Run it on a machine with Node 22
//! and a Chromium browser:
//!
//! `cargo test -p haijiawe-tool --offline --test browser_session_live -- --ignored --nocapture`

use std::fs;
use std::path::{Path, PathBuf};

use haijiawe_tool::builtin::BrowserCheck;
use haijiawe_tool::{BrowserSessionTool, Call, Limits, Tool};
use serde_json::json;

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "haijiawe-browser-session-live-{}-{tag}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("scratch");
    dir
}

fn file_url(path: &Path) -> String {
    format!("file:///{}", path.to_string_lossy().replace('\\', "/"))
}

#[test]
#[ignore = "requires Node 22 and a Chromium browser on this machine"]
fn a_live_session_shares_one_page_across_start_snapshot_actions_and_close() {
    if !BrowserCheck::available() {
        eprintln!("SKIP: Node 22 or a Chromium browser is not available");
        return;
    }
    let dir = scratch("live");
    let page = dir.join("index.html");
    let shot = dir.join("shot.png");
    fs::write(
        &page,
        r#"<!doctype html><html><head><title>Session Live</title></head>
<body>
  <div id="out">before</div>
  <button id="go" onclick="document.getElementById('out').textContent='clicked'">go</button>
  <input id="name" onkeydown="if(event.key==='Enter')document.getElementById('out').textContent=this.value">
</body></html>"#,
    )
    .expect("page");

    let tool = BrowserSessionTool::new(Limits::default());
    let workspace = dir.to_string_lossy().to_string();
    let call =
        |args: serde_json::Value| Call::new("live", "browser_session", args, workspace.clone());

    let started = tool.call(call(json!({"action": "start", "url": file_url(&page)})));
    if started.is_error {
        panic!("start failed: {} {}", started.code, started.output);
    }
    assert!(started.output.contains("started"), "{}", started.output);

    let snapshot = tool.call(call(
        json!({"action": "snapshot", "selectors": ["#go", "#out"]}),
    ));
    assert!(
        !snapshot.is_error,
        "snapshot: {} {}",
        snapshot.code, snapshot.output
    );
    assert!(
        snapshot.output.contains("Session Live"),
        "{}",
        snapshot.output
    );
    assert!(snapshot.output.contains("before"), "{}", snapshot.output);

    let clicked = tool.call(call(json!({"action": "click", "selector": "#go"})));
    assert!(
        !clicked.is_error,
        "click: {} {}",
        clicked.code, clicked.output
    );
    let after_click = tool.call(call(json!({"action": "snapshot"})));
    assert!(
        after_click.output.contains("clicked"),
        "{}",
        after_click.output
    );

    let typed = tool.call(call(
        json!({"action": "type", "selector": "#name", "text": "h"}),
    ));
    assert!(!typed.is_error, "type: {} {}", typed.code, typed.output);
    let pressed = tool.call(call(json!({"action": "press", "key": "Enter"})));
    assert!(
        !pressed.is_error,
        "press: {} {}",
        pressed.code, pressed.output
    );
    let after_press = tool.call(call(json!({"action": "snapshot"})));
    assert!(after_press.output.contains("h"), "{}", after_press.output);

    let captured = tool.call(call(json!({"action": "screenshot", "path": "shot.png"})));
    assert!(
        !captured.is_error,
        "screenshot: {} {}",
        captured.code, captured.output
    );
    assert!(shot.is_file(), "screenshot file missing");

    let status = tool.call(call(json!({"action": "status"})));
    assert!(
        !status.is_error,
        "status: {} {}",
        status.code, status.output
    );
    assert!(status.output.contains("Session Live"), "{}", status.output);

    let closed = tool.call(call(json!({"action": "close"})));
    assert!(!closed.is_error, "close: {} {}", closed.code, closed.output);
    let gone = tool.call(call(json!({"action": "status"})));
    assert!(gone.is_error);
    assert_eq!(gone.code, "browser_session_missing");

    let _ = fs::remove_dir_all(dir);
}
