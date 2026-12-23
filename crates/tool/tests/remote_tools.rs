//! The remote readers share one SSH transport but must not share one
//! answer shape with their local counterparts. These tests drive all three
//! through a scripted runner so a regression in the marker protocol, the
//! size gate or the manifest path is visible without a live host.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use h_agent_exec::{Command as ExecCommand, Result as ExecResult, Runner};
use h_agent_tool::builtin::environment::RemoteEnvironmentTool;
use h_agent_tool::builtin::present::RemotePresentTool;
use h_agent_tool::builtin::remote_fs::{RemoteFs, RemoteFsReadImage};
use h_agent_tool::builtin::RemoteBrowserCheck;
use h_agent_tool::truncate::DefaultLimits;
use h_agent_tool::{Call, Tool};
use regex::Regex;
use serde_json::{json, Value};

struct Reply {
    body: Vec<u8>,
    exit_code: i32,
}

/// Answers each script with one queued body and copies the generated nonce
/// marker back, exactly as a remote shell would.
struct ScriptedRunner {
    replies: Mutex<VecDeque<Reply>>,
}

impl ScriptedRunner {
    fn new(replies: Vec<Reply>) -> Self {
        Self {
            replies: Mutex::new(replies.into()),
        }
    }

    fn ok(body: Vec<u8>) -> Reply {
        Reply { body, exit_code: 0 }
    }
}

impl Runner for ScriptedRunner {
    fn run(&self, command: ExecCommand) -> h_agent_core::Result<ExecResult> {
        let joined = command.args.join(" ");
        let marker = Regex::new(r"__H_FS_[0-9]+_[0-9]+__")
            .expect("marker regex")
            .find(&joined)
            .expect("script carries a marker")
            .as_str()
            .to_string();
        let reply = self
            .replies
            .lock()
            .expect("reply queue")
            .pop_front()
            .expect("one scripted reply per remote call");
        let mut stdout = marker.into_bytes();
        stdout.push(b'\n');
        stdout.extend(reply.body);
        Ok(ExecResult {
            exit_code: reply.exit_code,
            stdout,
            stderr: Vec::new(),
            duration: Duration::ZERO,
            truncated: false,
            cancelled: false,
        })
    }
}

fn remote(replies: Vec<Reply>) -> RemoteFs {
    let shell = h_agent_tool::RemoteShell::new("deploy@host", "/srv/repo").expect("remote shell");
    RemoteFs::new(shell).with_runner(Arc::new(ScriptedRunner::new(replies)))
}

#[test]
fn a_remote_png_arrives_as_an_image_part() {
    const PNG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut read_body = b"8\n".to_vec();
    read_body.extend_from_slice(&PNG);
    let tool = RemoteFsReadImage::new(remote(vec![
        ScriptedRunner::ok(b"file\t8\n".to_vec()),
        ScriptedRunner::ok(read_body),
    ]));
    let result = tool.call(Call::new(
        "c1",
        "read_image",
        json!({"path":"artifacts/shot.png"}),
        ".",
    ));
    assert!(!result.is_error, "{}", result.output);
    assert_eq!(
        result.meta.get("imagePath"),
        Some(&json!("artifacts/shot.png"))
    );
    assert_eq!(result.meta.get("remoteTarget"), Some(&json!("deploy@host")));
    match &result.parts[0] {
        h_agent_llm::ContentPart::Image { media_type, data } => {
            assert_eq!(media_type, "image/png");
            assert_eq!(data.as_slice(), PNG);
        }
        other => panic!("expected an image part, got {other:?}"),
    }
}

#[test]
fn a_remote_environment_is_read_with_the_local_version_gate() {
    let manifest = br#"{"version":1,"setup":["pnpm install"],"verify":{"test":["pnpm test"]}}"#;
    let mut read_body = format!("{}\n", manifest.len()).into_bytes();
    read_body.extend_from_slice(manifest);
    let tool = RemoteEnvironmentTool::new(remote(vec![
        ScriptedRunner::ok(format!("file\t{}\n", manifest.len()).into_bytes()),
        ScriptedRunner::ok(read_body),
    ]));
    let result = tool.call(Call::new("c1", "environment", json!({}), "."));
    assert!(!result.is_error, "{}", result.output);
    assert_eq!(result.meta.get("present"), Some(&json!(true)));
    assert!(result.output.contains("pnpm install"), "{}", result.output);

    let bad_body = br#"{"version":2}"#;
    let mut bad_read = format!("{}\n", bad_body.len()).into_bytes();
    bad_read.extend_from_slice(bad_body);
    let bad = RemoteEnvironmentTool::new(remote(vec![
        ScriptedRunner::ok(b"file\t18\n".to_vec()),
        ScriptedRunner::ok(bad_read),
    ]));
    let refused = bad.call(Call::new("c2", "environment", json!({}), "."));
    assert!(refused.is_error, "{}", refused.output);
    assert_eq!(refused.code, h_agent_tool::CODE_UNSUPPORTED_ENVIRONMENT);
}

#[test]
fn a_remote_handoff_records_a_remote_path_in_the_local_manifest() {
    let data = std::env::temp_dir().join(format!("agent-remote-present-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    std::fs::create_dir_all(&data).expect("data dir");
    let tool = RemotePresentTool::new(
        DefaultLimits,
        data.clone(),
        remote(vec![ScriptedRunner::ok(b"file\t12\n".to_vec())]),
    );
    let result = tool.call(Call::new(
        "c1",
        "present",
        json!({"path":"reports/q3.md","description":"Q3 report"}),
        ".",
    ));
    assert!(!result.is_error, "{}", result.output);
    assert_eq!(
        result.meta.get("path"),
        Some(&json!("deploy@host:/srv/repo/reports/q3.md"))
    );
    let manifest = std::fs::read_to_string(data.join("presented.jsonl")).expect("manifest");
    let line: serde_json::Value = serde_json::from_str(manifest.trim()).expect("json line");
    assert_eq!(line["path"], json!("deploy@host:/srv/repo/reports/q3.md"));
    assert_eq!(line["remote"]["target"], json!("deploy@host"));
    assert_eq!(line["remote"]["workspace"], json!("/srv/repo"));
    let _ = std::fs::remove_dir_all(&data);
}

/// A remote shell that answers the write protocol with its own marker and
/// answers the browser helper with a fixed JSON report. This keeps the
/// remote-browser test independent of a live Chromium install while still
/// exercising the real `RemoteFs` write/read protocol.
struct BrowserRunner {
    report: Value,
}

impl Runner for BrowserRunner {
    fn run(&self, command: ExecCommand) -> h_agent_core::Result<ExecResult> {
        let joined = command.args.join(" ");
        let stdout = if joined.contains("node ") {
            serde_json::to_vec(&self.report).expect("report json")
        } else {
            match Regex::new(r"__H_FS_[0-9]+_[0-9]+__")
                .expect("marker regex")
                .find(&joined)
            {
                Some(marker) => format!("{}\n", marker.as_str()).into_bytes(),
                _ => Vec::new(),
            }
        };
        Ok(ExecResult {
            exit_code: 0,
            stdout,
            stderr: Vec::new(),
            duration: Duration::ZERO,
            truncated: false,
            cancelled: false,
        })
    }
}

fn browser_tool(report: Value) -> RemoteBrowserCheck {
    let shell = h_agent_tool::RemoteShell::new("deploy@host", "/srv/repo").expect("remote shell");
    let fs = RemoteFs::new(shell).with_runner(Arc::new(BrowserRunner { report }));
    RemoteBrowserCheck::new(fs)
}

#[test]
fn a_remote_browser_check_returns_the_remote_report_and_meta() {
    let tool = browser_tool(json!({
        "ok": true,
        "title": "Remote page",
        "selectors": [{"selector": "body", "visible": true}],
        "text": [],
        "actions": [],
        "console": []
    }));
    let result = tool.call(Call::new(
        "c1",
        "browser_check",
        json!({"url":"http://127.0.0.1:9/"}),
        ".",
    ));
    assert!(!result.is_error, "{}", result.output);
    assert!(result.output.contains("Remote page"), "{}", result.output);
    assert_eq!(result.meta.get("remoteTarget"), Some(&json!("deploy@host")));
    assert_eq!(
        result.meta.get("remoteWorkspace"),
        Some(&json!("/srv/repo"))
    );
    assert_eq!(
        result.meta.get("screenshotPath"),
        Some(&serde_json::Value::Null)
    );
}

#[test]
fn a_remote_browser_screenshot_is_reported_as_both_relative_and_remote() {
    let tool = browser_tool(json!({
        "ok": true,
        "title": "Remote page",
        "selectors": [],
        "text": [],
        "actions": [],
        "console": [],
        "screenshot": {"bytes": 123}
    }));
    let result = tool.call(Call::new(
        "c1",
        "browser_check",
        json!({"url":"http://127.0.0.1:9/","screenshot":"reports/shot.png"}),
        ".",
    ));
    assert!(!result.is_error, "{}", result.output);
    assert_eq!(
        result.meta.get("screenshotPath"),
        Some(&json!("reports/shot.png"))
    );
    assert_eq!(
        result.meta.get("screenshotRemotePath"),
        Some(&json!("/srv/repo/reports/shot.png"))
    );
    assert!(result.output.contains("remote: /srv/repo/reports/shot.png"));
}

#[test]
fn a_remote_browser_check_refuses_an_outside_file_url_before_ssh() {
    let tool = browser_tool(json!({"ok": true}));
    let result = tool.call(Call::new(
        "c1",
        "browser_check",
        json!({"url":"file:///etc/passwd"}),
        ".",
    ));
    assert!(result.is_error);
    assert_eq!(result.code, h_agent_tool::builtin::CODE_BAD_URL);
    assert!(result.output.contains("outside the remote workspace"));
}
