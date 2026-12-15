//! Live remote-filesystem checks. Ignored by default because they need an SSH
//! server; run with:
//!
//! ```powershell
//! $env:HAIJIWE_SSH_TEST_TARGET='h@127.0.0.1'
//! $env:HAIJIWE_SSH_TEST_WORKSPACE='/workspace'
//! $env:HAIJIWE_SSH_TEST_PORT='2222'
//! $env:HAIJIWE_SSH_TEST_IDENTITY='C:\haijiawe-target\haijiawe-ssh-fs\id_ed25519'
//! cargo test -p haijiawe-tool --test remote_fs_live -- --ignored
//! ```
//!
//! The test proves the operations run in the remote directory and refuse a
//! symlink that leaves it. It is not part of `check.ps1`: a machine without the
//! container should not report a pass it did not earn.

use std::sync::Mutex;
use std::time::Duration;

use haijiawe_exec::Pipe;
use haijiawe_tool::builtin::{
    RemoteBrowserCheck, RemoteEnvironmentTool, RemoteFs, RemoteFsEdit, RemoteFsGlob, RemoteFsGrep,
    RemoteFsRead, RemoteFsReadImage, RemoteFsWrite, RemotePresentTool, RemoteWorktreeTool,
};
use haijiawe_tool::truncate::DefaultLimits;
use haijiawe_tool::{Call, RemoteSandbox, RemoteShell, Tool};
use serde_json::json;

fn remote() -> (RemoteShell, String) {
    let target = std::env::var("HAIJIWE_SSH_TEST_TARGET").expect("HAIJIWE_SSH_TEST_TARGET");
    let workspace =
        std::env::var("HAIJIWE_SSH_TEST_WORKSPACE").expect("HAIJIWE_SSH_TEST_WORKSPACE");
    let identity = std::env::var("HAIJIWE_SSH_TEST_IDENTITY").expect("HAIJIWE_SSH_TEST_IDENTITY");
    let port: u16 = std::env::var("HAIJIWE_SSH_TEST_PORT")
        .expect("HAIJIWE_SSH_TEST_PORT")
        .parse()
        .expect("a numeric port");
    let shell = RemoteShell::new(target, workspace.clone())
        .expect("remote shell")
        .with_port(port)
        .with_identity(identity)
        .expect("identity");
    (shell, workspace)
}

fn call(name: &str, args: serde_json::Value) -> Call {
    Call::new("live-1", name, args, ".")
}

/// Both tests reset `/workspace`; run them one at a time so one reset cannot
/// delete the file the other is about to read.
static WORKSPACE_LOCK: Mutex<()> = Mutex::new(());

fn reset(shell: &RemoteShell) {
    let command = shell.command(
        "rm -rf ./* ./.[!.]* 2>/dev/null || true",
        Duration::from_secs(10),
    );
    let result = Pipe.run(command).expect("ssh");
    assert_eq!(result.exit_code, 0, "{:?}", result.stderr);
}

#[test]
#[ignore = "requires HAIJIWE_SSH_TEST_TARGET, WORKSPACE, PORT and IDENTITY"]
fn remote_file_tools_round_trip_and_refuse_an_escaping_symlink() {
    let _guard = WORKSPACE_LOCK.lock().expect("workspace lock");
    let (shell, workspace) = remote();
    reset(&shell);
    let fs = RemoteFs::new(shell.clone());

    let write = RemoteFsWrite::new(fs.clone()).call(call(
        "fs_write",
        json!({"path": "notes/hello.txt", "content": "alpha\nbeta\n"}),
    ));
    assert!(!write.is_error, "{}", write.output);
    assert!(write.output.contains("notes/hello.txt"), "{}", write.output);

    let read = RemoteFsRead::new(fs.clone()).call(call(
        "fs_read",
        json!({"path": "notes/hello.txt", "offset": 2, "limit": 1}),
    ));
    assert!(!read.is_error, "{}", read.output);
    assert_eq!(read.output, "beta\n");
    assert_eq!(read.meta.get("totalLines").unwrap(), &json!(2));

    let edit = RemoteFsEdit::new(fs.clone()).call(call(
        "fs_edit",
        json!({"path": "notes/hello.txt", "old": "alpha", "new": "gamma"}),
    ));
    assert!(!edit.is_error, "{}", edit.output);
    assert!(edit.output.contains("replaced 1"), "{}", edit.output);

    let glob = RemoteFsGlob::new(fs.clone()).call(call("fs_glob", json!({"pattern": "**/*.txt"})));
    assert!(!glob.is_error, "{}", glob.output);
    assert!(glob.output.contains("notes/hello.txt"), "{}", glob.output);

    let grep = RemoteFsGrep::new(fs.clone()).call(call(
        "fs_grep",
        json!({"pattern": "gamma", "include": "*.txt"}),
    ));
    assert!(!grep.is_error, "{}", grep.output);
    assert!(
        grep.output.contains("notes/hello.txt:1:"),
        "{}",
        grep.output
    );

    let file_grep = RemoteFsGrep::new(fs.clone()).call(call(
        "fs_grep",
        json!({"pattern": "gamma", "path": "notes/hello.txt"}),
    ));
    assert!(!file_grep.is_error, "{}", file_grep.output);
    assert!(
        file_grep.output.contains("notes/hello.txt:1:"),
        "{}",
        file_grep.output
    );

    let create_link = shell.command("ln -s /etc/passwd escape.txt", Duration::from_secs(10));
    let created = Pipe.run(create_link).expect("ssh");
    assert_eq!(created.exit_code, 0, "{:?}", created.stderr);

    let escaped =
        RemoteFsRead::new(fs.clone()).call(call("fs_read", json!({"path": "escape.txt"})));
    assert!(escaped.is_error, "{}", escaped.output);
    assert!(
        escaped.output.contains("outside the remote workspace"),
        "{}",
        escaped.output
    );

    let escaped_write = RemoteFsWrite::new(fs.clone()).call(call(
        "fs_write",
        json!({"path": "escape.txt", "content": "must-not-land-in-etc\n"}),
    ));
    assert!(escaped_write.is_error, "{}", escaped_write.output);
    assert!(
        escaped_write
            .output
            .contains("outside the remote workspace"),
        "{}",
        escaped_write.output
    );

    let outside_parent = RemoteFsWrite::new(fs.clone()).call(call(
        "fs_write",
        json!({"path": "../outside.txt", "content": "nope"}),
    ));
    assert!(outside_parent.is_error, "{}", outside_parent.output);

    let cleanup = shell.command(
        "rm -rf ./* ./.[!.]* 2>/dev/null || true",
        Duration::from_secs(10),
    );
    let _ = Pipe.run(cleanup);

    assert_eq!(workspace, shell.workspace());
}

#[test]
#[ignore = "requires HAIJIWE_SSH_TEST_TARGET, WORKSPACE, PORT and IDENTITY"]
fn remote_image_environment_and_present_use_the_same_workspace() {
    let _guard = WORKSPACE_LOCK.lock().expect("workspace lock");
    let (shell, workspace) = remote();
    reset(&shell);
    let fs = RemoteFs::new(shell.clone());

    // A one-pixel PNG; the point is the bytes and media sniff, not decoding.
    const PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    let make_png = shell.command(
        &format!("printf '%s' '{PNG_B64}' | base64 -d > shot.png"),
        Duration::from_secs(10),
    );
    let png = Pipe.run(make_png).expect("ssh");
    assert_eq!(png.exit_code, 0, "{:?}", png.stderr);

    let image =
        RemoteFsReadImage::new(fs.clone()).call(call("read_image", json!({"path": "shot.png"})));
    assert!(!image.is_error, "{}", image.output);
    assert_eq!(image.meta.get("imagePath").unwrap(), &json!("shot.png"));
    assert_eq!(image.parts.len(), 1);
    match &image.parts[0] {
        haijiawe_llm::ContentPart::Image { media_type, data } => {
            assert_eq!(media_type, "image/png");
            assert!(data.starts_with(&[0x89, b'P', b'N', b'G']), "{data:?}");
        }
        other => panic!("expected an image part, got {other:?}"),
    }

    let environment = RemoteFsWrite::new(fs.clone()).call(call(
        "fs_write",
        json!({
            "path": ".haijiawe/environment.json",
            "content": "{\"version\":1,\"verify\":{\"test\":[\"printf remote-ok\"]}}"
        }),
    ));
    assert!(!environment.is_error, "{}", environment.output);
    let declared = RemoteEnvironmentTool::new(fs.clone()).call(call("environment", json!({})));
    assert!(!declared.is_error, "{}", declared.output);
    assert_eq!(declared.meta.get("present").unwrap(), &json!(true));
    assert_eq!(
        declared.meta.get("remoteWorkspace").unwrap(),
        &json!(workspace)
    );
    assert!(
        declared.output.contains("printf remote-ok"),
        "{}",
        declared.output
    );

    let data = std::env::temp_dir().join(format!(
        "haijiawe-remote-live-present-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&data);
    std::fs::create_dir_all(&data).expect("data dir");
    let artifact = RemoteFsWrite::new(fs.clone()).call(call(
        "fs_write",
        json!({"path": "reports/q3.md", "content": "# Q3\n"}),
    ));
    assert!(!artifact.is_error, "{}", artifact.output);
    let presented = RemotePresentTool::new(DefaultLimits, data.clone(), fs.clone()).call(call(
        "present",
        json!({"path": "reports/q3.md", "description": "Q3 report"}),
    ));
    assert!(!presented.is_error, "{}", presented.output);
    assert_eq!(
        presented.meta.get("path").unwrap(),
        &json!(format!("{}:{workspace}/reports/q3.md", shell.target()))
    );
    let manifest = std::fs::read_to_string(data.join("presented.jsonl")).expect("manifest");
    let line: serde_json::Value = serde_json::from_str(manifest.trim()).expect("json line");
    assert_eq!(line["remote"]["workspace"], json!(workspace));
    let _ = std::fs::remove_dir_all(&data);

    let cleanup = shell.command(
        "rm -rf ./* ./.[!.]* 2>/dev/null || true",
        Duration::from_secs(10),
    );
    let _ = Pipe.run(cleanup);
}

#[test]
#[ignore = "requires HAIJIWE_SSH_TEST_TARGET, WORKSPACE, PORT and IDENTITY"]
fn remote_worktree_create_list_remove_runs_on_the_ssh_host() {
    let _guard = WORKSPACE_LOCK.lock().expect("workspace lock");
    let (shell, workspace) = remote();
    reset(&shell);

    let init = shell.command(
        "git init -q -b main && \
         git config user.email worktree@example.invalid && \
         git config user.name 'remote worktree test' && \
         printf 'remote seed\n' > README.md && \
         git add README.md && git commit -qm init",
        Duration::from_secs(20),
    );
    let result = Pipe.run(init).expect("ssh");
    assert_eq!(result.exit_code, 0, "{:?}", result.stderr);

    let tool = RemoteWorktreeTool::new(DefaultLimits, RemoteFs::new(shell.clone()));
    let created = tool.call(call("worktree", json!({"action":"create","name":"turn-1"})));
    assert!(!created.is_error, "{}", created.output);
    assert_eq!(
        created.meta.get("path").unwrap(),
        &json!(format!("{workspace}/.haijiawe/worktrees/turn-1"))
    );
    assert_eq!(created.meta.get("remote").unwrap(), &json!(true));

    let listed = tool.call(call("worktree", json!({"action":"list"})));
    assert!(!listed.is_error, "{}", listed.output);
    assert!(listed.output.contains("turn-1\t"), "{}", listed.output);
    assert!(listed.output.contains("\tturn-1"), "{}", listed.output);

    let removed = tool.call(call("worktree", json!({"action":"remove","name":"turn-1"})));
    assert!(!removed.is_error, "{}", removed.output);
    let gone = shell.command(
        "test ! -e .haijiawe/worktrees/turn-1",
        Duration::from_secs(10),
    );
    let gone = Pipe.run(gone).expect("ssh");
    assert_eq!(gone.exit_code, 0, "{:?}", gone.stderr);

    let cleanup = shell.command(
        "rm -rf ./* ./.[!.]* 2>/dev/null || true",
        Duration::from_secs(10),
    );
    let _ = Pipe.run(cleanup);
}

#[test]
#[ignore = "requires a remote host with Node 22 and Chrome/Chromium"]
fn remote_browser_check_runs_the_helper_and_screenshot_on_the_ssh_host() {
    let _guard = WORKSPACE_LOCK.lock().expect("workspace lock");
    let (shell, workspace) = remote();
    reset(&shell);
    let fs = RemoteFs::new(shell.clone());
    assert!(
        RemoteBrowserCheck::available(&fs),
        "the test host must expose Node 22 and a Chromium browser"
    );

    let page = RemoteFsWrite::new(fs.clone()).call(call(
        "fs_write",
        json!({
            "path": "page.html",
            "content": "<!doctype html><title>Remote Gate</title><body><h1 id=\"ok\">REMOTE BROWSER OK</h1></body>"
        }),
    ));
    assert!(!page.is_error, "{}", page.output);

    let tool = RemoteBrowserCheck::new(fs.clone());
    let checked = tool.call(call(
        "browser_check",
        json!({
            "url": format!("file://{workspace}/page.html"),
            "selectors": ["#ok"],
            "text": ["REMOTE BROWSER OK"],
            "screenshot": "artifacts/remote-browser.png",
            "timeoutMs": 30000
        }),
    ));
    assert!(!checked.is_error, "{}", checked.output);
    assert!(checked.output.contains("Remote Gate"), "{}", checked.output);
    assert_eq!(
        checked.meta.get("screenshotPath").unwrap(),
        &json!("artifacts/remote-browser.png")
    );
    assert_eq!(
        checked.meta.get("screenshotRemotePath").unwrap(),
        &json!(format!("{workspace}/artifacts/remote-browser.png"))
    );
    let shot = fs.read("artifacts/remote-browser.png").expect("remote png");
    assert!(
        shot.starts_with(&[0x89, b'P', b'N', b'G']),
        "{:?}",
        &shot[..4]
    );

    let cleanup = shell.command(
        "rm -rf ./* ./.[!.]* 2>/dev/null || true",
        Duration::from_secs(10),
    );
    let _ = Pipe.run(cleanup);
}

#[test]
#[ignore = "requires a remote host with bubblewrap and a writable workspace"]
fn remote_sandbox_makes_the_host_read_only_and_bounds_the_command() {
    let _guard = WORKSPACE_LOCK.lock().expect("workspace lock");
    let (shell, _workspace) = remote();
    let sandbox = shell.probe_sandbox();
    assert!(
        sandbox.is_available(),
        "the test host must have bubblewrap: {sandbox:?}"
    );
    let sandbox = match sandbox {
        RemoteSandbox::Bubblewrap { .. } => sandbox,
        RemoteSandbox::Unavailable { .. } => unreachable!(),
    };
    let shell = shell.with_sandbox(sandbox);

    // The workspace is writable, and the rest of the account is not: `/home`
    // is writable without bubblewrap, so a failure there is a real mount,
    // not the ordinary UNIX permission check.
    let run = |command: &str, seconds: u64| {
        Pipe.run(shell.command(command, Duration::from_secs(seconds)))
            .expect("ssh")
    };
    let write_inside = run(
        "printf 'sandboxed\\n' > .haijiawe-sandbox-check && cat .haijiawe-sandbox-check",
        10,
    );
    assert_eq!(write_inside.exit_code, 0, "{:?}", write_inside.stderr);
    assert!(
        write_inside.stdout.starts_with(b"sandboxed"),
        "{:?}",
        write_inside.stdout
    );

    let write_home = run("printf blocked > /home/h/outside-sandbox", 10);
    assert_ne!(write_home.exit_code, 0, "HOME parent must be read-only");
    let stderr = String::from_utf8_lossy(&write_home.stderr).to_ascii_lowercase();
    assert!(
        stderr.contains("read-only") || stderr.contains("permission denied"),
        "{:?}",
        write_home.stderr
    );

    // The remote `timeout` is the real deadline even if the SSH client lives.
    let timed = run("sleep 5", 2);
    assert_eq!(timed.exit_code, 124, "{:?}", timed.stderr);
    assert!(
        timed.duration < Duration::from_secs(5),
        "remote timeout should fire before sleep ends: {:?}",
        timed.duration
    );
}
