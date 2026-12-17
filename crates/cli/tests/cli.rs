//! CLI surface tests: no process spawning, because `run` takes its streams.
//! Env-mutating tests share one lock; the config path is the only global state
//! doctor reads, and leaking a test's `H_AGENT_HOME` into another would make the
//! suite lie about what it exercised.

use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use h_agent_cli::{reorder_flags, run, USAGE};
use h_agent_core::{Event, EventType};
use h_agent_session::{Options as StoreOptions, Store as SessionStore};

const EXPECTED_USAGE: &str = "h-agent — an agent harness\n\nusage:\n  h-agent --version              print version (fast path, no config)\n  h-agent chat [flags] [prompt]  run one turn and stream the answer to stdout\n  h-agent \"<prompt>\"             shorthand for h-agent chat\n  h-agent web [flags]            serve the browser UI on loopback\n  h-agent daemon <command>       start, stop or inspect a resident host\n  h-agent session <command>      operate on a session log without running a turn\n  h-agent config <command>       read or write one config key\n  h-agent trace <sessionId>      summarize one session log for debugging\n  h-agent cost [flags]           aggregate tokens and optional cost across sessions\n  h-agent cache probe [flags]    measure the prompt-cache TTL of a line (spends tokens)\n  h-agent auth <command>         log in to an OAuth provider (login|status|logout)\n  h-agent mcp <command>          log in to an HTTP MCP server (login|status|logout)\n  h-agent eval [flags]           run the deterministic agent-loop eval\n  h-agent verify [flags]         run the repository's declared verify commands\n  h-agent pr [flags]             render a PR draft from a session log\n  h-agent github <command>       save or remove the GitHub token for PR publish\n  h-agent index [flags]          rebuild or query the search index\n  h-agent memory <command>       list, forget, or compact the memory notebook\n  h-agent goal <command>         record, inspect or close a goal\n  h-agent schedule <command>     record recurring prompts and run the ones due\n  h-agent job daemon [flags]     run the background-job host for a workspace\n  h-agent job ensure [flags]     start or reuse the background-job host for a workspace\n  h-agent job rerun <id> [flags] rerun a terminal or orphaned job as a new job\n  h-agent job kill <id> [flags]  ask the owner or daemon to cancel one job\n  h-agent job stop [flags]       ask that host to stop and wait for it\n  h-agent job prune [flags]      remove terminal or orphaned job records\n  h-agent plugin <command>       inspect the installed plugin set\n  h-agent expert <command>       list or show the expert roster\n  h-agent skill <command>        list or show the skills the model was offered\n  h-agent self <command>         repair an eval failure in an isolated worktree\n  h-agent subagent <command>     list, walk, resume, stop, or run a child\n  h-agent team <command>         list teams, or run one over a shared board\n  h-agent market <command>       install or remove plugin bundles\n  h-agent office <command>       read or write Office documents natively\n  h-agent doctor [flags]         check the environment\n  h-agent help                   this message\n\ndocs: docs/README.md\n";

fn env_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// The web tests each start a real server and a fixture line. Running them at
/// once makes Windows reset loopback connections under load, so they take
/// turns; each test still owns its own home and ephemeral port.
fn web_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock before epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "h-agent-cli-test-{}-{tag}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        TempDir { path }
    }

    fn write(&self, name: &str, contents: &str) {
        fs::write(self.path.join(name), contents).expect("write fixture");
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

struct AgentHome {
    old: Option<OsString>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl AgentHome {
    fn set(dir: &TempDir) -> Self {
        let lock = env_lock()
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let old = std::env::var_os("H_AGENT_HOME");
        std::env::set_var("H_AGENT_HOME", &dir.path);
        AgentHome { old, _lock: lock }
    }
}

impl Drop for AgentHome {
    fn drop(&mut self) {
        match &self.old {
            Some(value) => std::env::set_var("H_AGENT_HOME", value),
            None => std::env::remove_var("H_AGENT_HOME"),
        }
    }
}

struct EnvVars {
    saved: Vec<(String, Option<OsString>)>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl EnvVars {
    fn set(pairs: &[(&str, Option<&str>)]) -> Self {
        let lock = env_lock()
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let saved = pairs
            .iter()
            .map(|(name, _)| (name.to_string(), std::env::var_os(name)))
            .collect();
        for (name, value) in pairs {
            match value {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }
        EnvVars { saved, _lock: lock }
    }
}

impl Drop for EnvVars {
    fn drop(&mut self) {
        for (name, value) in &self.saved {
            match value {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }
    }
}

fn token_env(token: Option<&str>) -> EnvVars {
    EnvVars::set(&[
        ("GITHUB_PAT", token),
        ("GITHUB_TOKEN", None),
        ("GH_TOKEN", None),
        ("H_AGENT_CREDENTIALS", None),
    ])
}

struct MockApi {
    url: String,
    request: mpsc::Receiver<String>,
    handle: thread::JoinHandle<()>,
}

impl MockApi {
    fn respond(status: u16, body: &str) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind mock GitHub");
        let port = listener.local_addr().expect("mock address").port();
        let reason = match status {
            200 => "OK",
            201 => "Created",
            422 => "Unprocessable Entity",
            _ => "Mock",
        };
        let response_body = body.to_string();
        let (tx, request) = mpsc::channel();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept mock request");
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .expect("mock read timeout");
            let mut reader = BufReader::new(stream.try_clone().expect("mock stream clone"));
            let mut head = String::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).expect("read mock header");
                if line == "\r\n" || line == "\n" {
                    break;
                }
                head.push_str(&line);
            }
            let content_length = head
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            let mut body = vec![0u8; content_length];
            reader.read_exact(&mut body).expect("read mock body");
            let request = format!("{head}\r\n{}", String::from_utf8_lossy(&body));
            tx.send(request).expect("send mock request");
            let response = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response_body.len(),
                response_body
            );
            stream
                .write_all(response.as_bytes())
                .expect("write mock response");
        });
        MockApi {
            url: format!("http://127.0.0.1:{port}"),
            request,
            handle,
        }
    }

    fn request(&self) -> String {
        self.request
            .recv_timeout(Duration::from_secs(5))
            .expect("mock request")
    }

    fn finish(self) {
        self.handle.join().expect("mock server thread");
    }
}

/// One scripted answer. Anything left unscripted is a text reply, so a test
/// that only cares about cache counters does not have to script at all.
enum Reply {
    Text,
    ToolCall { name: String, args: String },
}

/// A scripted OpenAI-compatible endpoint. It reports `prompt_cache_hit_tokens:
/// 90` from the second request on (zero for the first). That is enough to prove
/// the whole path — request bytes → provider usage → `llm/call` → `h
/// trace` — without a network or a credential.
struct FakeLlm {
    url: String,
    host: String,
    requests: Arc<Mutex<Vec<String>>>,
    script: Arc<Mutex<std::collections::VecDeque<Reply>>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl FakeLlm {
    fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fake llm");
        let port = listener.local_addr().expect("fake llm address").port();
        listener
            .set_nonblocking(true)
            .expect("fake llm nonblocking");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let script: Arc<Mutex<std::collections::VecDeque<Reply>>> =
            Arc::new(Mutex::new(std::collections::VecDeque::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&requests);
        let answers = Arc::clone(&script);
        let end = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            while !end.load(Ordering::Relaxed) {
                let (mut stream, _) = match listener.accept() {
                    Ok(pair) => pair,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(_) => break,
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                let mut reader = BufReader::new(stream.try_clone().expect("fake llm stream clone"));
                let mut head = String::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    if line == "\r\n" || line == "\n" {
                        break;
                    }
                    head.push_str(&line);
                }
                let length = head
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                let mut body = vec![0u8; length];
                let _ = reader.read_exact(&mut body);
                let cached = {
                    let mut seen = seen.lock().unwrap_or_else(|p| p.into_inner());
                    seen.push(String::from_utf8_lossy(&body).into_owned());
                    if seen.len() == 1 {
                        0
                    } else {
                        90
                    }
                };
                let reply = answers
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .pop_front()
                    .unwrap_or(Reply::Text);
                let (delta, finish) = match reply {
                    Reply::Text => (
                        serde_json::json!({"choices":[{"index":0,"delta":{"content":"ok"}}]}),
                        "stop",
                    ),
                    Reply::ToolCall { name, args } => (
                        serde_json::json!({"choices":[{"index":0,"delta":{"tool_calls":[
                            {"index":0,"id":"call_1","function":{"name":name,"arguments":args}}
                        ]}}]}),
                        "tool_calls",
                    ),
                };
                let mut response = String::from(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
                );
                response.push_str(&format!("data: {delta}\n\n"));
                response.push_str(&format!(
                    "data: {}\n\n",
                    serde_json::json!({"choices":[{"index":0,"delta":{},"finish_reason":finish}]})
                ));
                response.push_str(&format!(
                    "data: {}\n\n",
                    serde_json::json!({"choices":[],"usage":{
                        "prompt_tokens":100,"completion_tokens":2,"prompt_cache_hit_tokens":cached
                    }})
                ));
                response.push_str("data: [DONE]\n\n");
                let _ = stream.write_all(response.as_bytes());
                // Send FIN without tearing down the read half. `Shutdown::Both`
                // here can turn the close into an RST on Windows if the client
                // has not drained the response yet, which surfaces as a flaky
                // os error 10053 in the turn rather than a server bug. Drain
                // anything the client sent after the body and wait for its FIN
                // before dropping the socket; closing with unread bytes is the
                // other way Windows turns a graceful FIN into an RST.
                let _ = stream.shutdown(std::net::Shutdown::Write);
                // Wait for the client's FIN before dropping. A loaded test box
                // can take longer than a quarter second to drain and close; if
                // the socket is dropped first, Windows turns the unread bytes
                // into an RST and the client sees a flaky os error 10053.
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut drain = [0u8; 512];
                loop {
                    match std::io::Read::read(&mut stream, &mut drain) {
                        Ok(0) => break,
                        Ok(_) => continue,
                        Err(error)
                            if error.kind() == std::io::ErrorKind::WouldBlock
                                || error.kind() == std::io::ErrorKind::TimedOut =>
                        {
                            break;
                        }
                        Err(_) => break,
                    }
                }
            }
        });
        FakeLlm {
            url: format!("http://127.0.0.1:{port}/v1"),
            host: format!("127.0.0.1:{port}"),
            requests,
            script,
            stop,
            handle: Some(handle),
        }
    }

    fn base_url(&self) -> &str {
        &self.url
    }

    fn host(&self) -> &str {
        &self.host
    }

    fn count(&self) -> usize {
        self.requests
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .len()
    }

    fn last_request(&self) -> String {
        self.requests
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .last()
            .cloned()
            .unwrap_or_default()
    }

    /// Make the next request answer with a tool call instead of text.
    fn script_tool_call(&self, name: &str, args: &str) {
        self.script
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push_back(Reply::ToolCall {
                name: name.to_string(),
                args: args.to_string(),
            });
    }
}

impl Drop for FakeLlm {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// The smallest HTTP client these tests need: one request, one response, no
/// keep-alive. The server answers JSON with `Content-Length`, so reading to EOF
/// after `Connection: close` yields the body without a chunk decoder.
fn web_request(
    port: u16,
    method: &str,
    path: &str,
    token: &str,
    extra_headers: &str,
    body: &str,
) -> (u16, String) {
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect web");
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nX-H-Agent-Protocol: 1\r\nAuthorization: Bearer {token}\r\n{extra_headers}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream
        .write_all(request.as_bytes())
        .expect("write web request");
    let mut raw = String::new();
    let _ = stream.read_to_string(&mut raw);
    let status = raw
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    let body = raw
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_string())
        .unwrap_or_default();
    (status, body)
}

/// Start the web binary on an OS-assigned port and return the child. The port
/// is read from the child's own startup line by [`wait_for_web_port`], so two
/// tests can never race for the same ephemeral port.
fn spawn_web(
    home: &Path,
    workspace: &str,
    base_url: &str,
    stderr_path: &Path,
    extra_env: &[(&str, &str)],
) -> std::process::Child {
    spawn_web_with_args(home, workspace, base_url, stderr_path, extra_env, &[])
}

fn spawn_web_with_args(
    home: &Path,
    workspace: &str,
    base_url: &str,
    stderr_path: &Path,
    extra_env: &[(&str, &str)],
    extra_args: &[&str],
) -> std::process::Child {
    let stderr = fs::File::create(stderr_path).expect("create web stderr log");
    let mut command = Command::new(env!("CARGO_BIN_EXE_h-agent"));
    command
        .args([
            "web",
            "--addr",
            "127.0.0.1:0",
            "--no-browser",
            "--model",
            "fake",
            "--workspace",
            workspace,
            "--approve",
            "never",
        ])
        .args(extra_args)
        .env("H_AGENT_HOME", home)
        .env("H_AGENT_BASE_URL", base_url)
        .env("H_AGENT_API_KEY", "test-key")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::from(stderr));
    for (name, value) in extra_env {
        command.env(name, value);
    }
    command.spawn().expect("spawn h-agent web")
}

fn wait_for_web_port(stderr_path: &Path) -> u16 {
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(text) = fs::read_to_string(stderr_path) {
            if let Some(port) = text.lines().find_map(|line| {
                line.trim()
                    .strip_prefix("h-agent web: serving http://127.0.0.1:")
                    .and_then(|port| port.trim().parse::<u16>().ok())
            }) {
                return port;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "web did not announce its port; stderr: {}",
            fs::read_to_string(stderr_path).unwrap_or_default()
        );
        thread::sleep(Duration::from_millis(50));
    }
}

/// Kills the served process even when an assertion fails mid-test.
struct WebChild(std::process::Child);

impl Drop for WebChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn git_dir(repo: &Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("--git-dir")
        .arg(repo)
        .args(args)
        .output()
        .expect("spawn git --git-dir");
    assert!(
        output.status.success(),
        "git --git-dir {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn init_publish_repo(dir: &TempDir, bare: &TempDir) {
    git(&bare.path, &["init", "--bare"]);
    git(&dir.path, &["init"]);
    git(&dir.path, &["config", "user.email", "test@example.com"]);
    git(&dir.path, &["config", "user.name", "H Test"]);
    fs::write(dir.path.join("file.txt"), "before\n").expect("initial file");
    git(&dir.path, &["add", "file.txt"]);
    git(&dir.path, &["commit", "-m", "initial"]);
    git(&dir.path, &["branch", "-M", "main"]);
    let bare_url = bare.path.to_string_lossy().to_string();
    git(&dir.path, &["remote", "add", "origin", &bare_url]);
    git(&dir.path, &["push", "-u", "origin", "main"]);
    git(&dir.path, &["checkout", "-b", "feature"]);
    fs::write(dir.path.join("file.txt"), "after\n").expect("feature file");
    git(&dir.path, &["add", "file.txt"]);
    git(&dir.path, &["commit", "-m", "feature"]);
}

fn run_cli(args: &[&str]) -> (i32, String, String) {
    let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let code = run(&args, &mut stdout, &mut stderr);
    (
        code,
        String::from_utf8(stdout).expect("stdout is UTF-8"),
        String::from_utf8(stderr).expect("stderr is UTF-8"),
    )
}

fn git(cwd: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("spawn git");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn init_dirty_repo(dir: &TempDir) {
    git(&dir.path, &["init"]);
    git(&dir.path, &["config", "user.email", "test@example.com"]);
    git(&dir.path, &["config", "user.name", "H Test"]);
    fs::write(dir.path.join("file.txt"), "before\n").expect("initial file");
    git(&dir.path, &["add", "file.txt"]);
    git(&dir.path, &["commit", "-m", "initial"]);
    git(&dir.path, &["branch", "-M", "master"]);
    fs::write(dir.path.join("file.txt"), "after\n").expect("modified file");
    fs::write(dir.path.join("new.txt"), "new\n").expect("untracked file");
}

fn write_session(dir: &TempDir, id: &str, workspace: &Path) -> PathBuf {
    let sessions = dir.path.join("sessions");
    fs::create_dir_all(&sessions).expect("sessions dir");
    let workspace = workspace.to_string_lossy().to_string();
    let rows = vec![
        (
            "session/start",
            0,
            0,
            serde_json::json!({"workspace": workspace, "model": "test-model"}),
        ),
        ("turn/start", 1, 0, serde_json::json!({"number": 1})),
        (
            "user/message",
            1,
            0,
            serde_json::json!({"text": "Add a greeting"}),
        ),
        (
            "assistant/message",
            1,
            1,
            serde_json::json!({"text": "Implemented it."}),
        ),
        (
            "goal/created",
            1,
            1,
            serde_json::json!({"goalId": "g1", "text": "ship the greeting", "maxRounds": 3}),
        ),
        (
            "turn/end",
            1,
            1,
            serde_json::json!({"reason": "completed", "steps": 1}),
        ),
        (
            "session/end",
            0,
            0,
            serde_json::json!({"reason": "completed"}),
        ),
    ];
    let mut text = String::new();
    for (index, (typ, turn, step, payload)) in rows.into_iter().enumerate() {
        let seq = index as u64 + 1;
        let mut event = serde_json::json!({
            "v": 1,
            "seq": seq,
            "id": format!("e{seq}"),
            "ts": seq,
            "session": id,
            "type": typ,
            "payload": payload,
        });
        if turn > 0 {
            event["turn"] = serde_json::json!(turn);
        }
        if step > 0 {
            event["step"] = serde_json::json!(step);
        }
        text.push_str(&event.to_string());
        text.push('\n');
    }
    let path = sessions.join(format!("{id}.jsonl"));
    fs::write(&path, text).expect("session log");
    path
}

/// A child log that `h-agent subagent prompt` can resume: session start,
/// continuable descriptor, and one finished turn, with no terminal end.
fn write_child_session(dir: &TempDir, id: &str, workspace: &Path) -> PathBuf {
    let sessions = dir.path.join("sessions");
    fs::create_dir_all(&sessions).expect("sessions dir");
    let rows = vec![
        (
            "session/start",
            0,
            0,
            serde_json::json!({
                "workspace": workspace.to_string_lossy(),
                "model": "fake",
                "delegationDepth": 1
            }),
        ),
        (
            "subagent/descriptor",
            0,
            0,
            serde_json::json!({
                "version": 3,
                "mode": "continuable",
                "provider": "openai",
                "label": "test child"
            }),
        ),
        ("turn/start", 1, 0, serde_json::json!({"number": 1})),
        (
            "user/message",
            1,
            0,
            serde_json::json!({"text": "first turn"}),
        ),
        (
            "assistant/message",
            1,
            1,
            serde_json::json!({"text": "first answer"}),
        ),
        (
            "turn/end",
            1,
            1,
            serde_json::json!({"reason": "completed", "steps": 1}),
        ),
    ];
    let mut text = String::new();
    for (index, (typ, turn, step, payload)) in rows.into_iter().enumerate() {
        let seq = index as u64 + 1;
        let mut event = serde_json::json!({
            "v": 1,
            "seq": seq,
            "id": format!("e{seq}"),
            "ts": seq,
            "session": id,
            "type": typ,
            "payload": payload,
        });
        if turn > 0 {
            event["turn"] = serde_json::json!(turn);
        }
        if step > 0 {
            event["step"] = serde_json::json!(step);
        }
        text.push_str(&event.to_string());
        text.push('\n');
    }
    let path = sessions.join(format!("{id}.jsonl"));
    fs::write(&path, text).expect("child session log");
    path
}

#[test]
fn memory_compact_previews_then_forgets_an_older_duplicate() {
    let dir = TempDir::new("memory-compact");
    let _home = AgentHome::set(&dir);
    let memory = dir.path.join("memory");
    fs::create_dir_all(&memory).expect("memory dir");
    let file = memory.join("memory.jsonl");
    fs::write(
        &file,
        concat!(
            r#"{"v":1,"seq":1,"id":"old","ts":1,"scope":"global","workspace":"","text":"报告固定四段"}"#,
            "\n",
            r#"{"v":1,"seq":2,"id":"new","ts":2,"scope":"global","workspace":"","text":"报告固定四段"}"#,
            "\n"
        ),
    )
    .expect("seed memory");
    let before = fs::read(&file).expect("before");

    let (code, stdout, stderr) = run_cli(&["memory", "compact", "--dry-run"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("would forget 1 of 2 (1 kept)"), "{stdout}");
    assert!(stdout.contains("dry run: no rows written"), "{stdout}");
    assert_eq!(fs::read(&file).expect("after dry run"), before);
    assert!(
        !dir.path.join("locks").exists(),
        "a dry run must not create the lock directory"
    );

    let (code, stdout, stderr) = run_cli(&["memory", "compact"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("forgot 1 of 2 (1 kept)"), "{stdout}");
    let rows = fs::read_to_string(&file).expect("after compact");
    assert_eq!(rows.lines().count(), 3, "{rows}");

    let (code, stdout, stderr) = run_cli(&["memory", "list"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("1 live memory"), "{stdout}");
    assert!(stdout.contains("#2 global"), "{stdout}");
}

#[test]
fn usage_is_byte_equal_to_the_frozen_contract() {
    assert_eq!(USAGE, EXPECTED_USAGE);
}

#[test]
fn ssh_usage_errors_precede_a_missing_model() {
    let dir = TempDir::new("ssh-flags-no-model");
    let _home = AgentHome::set(&dir);

    let (code, _stdout, stderr) = run_cli(&["chat", "--ssh", "deploy@host", "hi"]);
    assert_eq!(code, 2, "{stderr}");
    assert!(
        stderr.contains("--ssh and --ssh-workspace must be given together"),
        "{stderr}"
    );
}

#[test]
fn ssh_flags_that_cannot_be_honored_are_usage_errors() {
    let dir = TempDir::new("ssh-flags");
    let _home = AgentHome::set(&dir);
    dir.write("config.json", r#"{"model":"ssh-test"}"#);

    let (code, _stdout, stderr) = run_cli(&["chat", "--ssh", "deploy@host", "hi"]);
    assert_eq!(code, 2, "{stderr}");
    assert!(
        stderr.contains("--ssh and --ssh-workspace must be given together"),
        "{stderr}"
    );

    let (code, _stdout, stderr) = run_cli(&["chat", "--ssh-port", "2222", "hi"]);
    assert_eq!(code, 2, "{stderr}");
    assert!(stderr.contains("--ssh-port requires --ssh"), "{stderr}");

    let (code, _stdout, stderr) = run_cli(&["chat", "--ssh-port", "0", "hi"]);
    assert_eq!(code, 2, "{stderr}");
    assert!(stderr.contains("--ssh-port"), "{stderr}");

    let (code, _stdout, stderr) = run_cli(&[
        "chat",
        "--ssh",
        "deploy@host",
        "--ssh-workspace",
        "/srv/repo",
        "hi",
    ]);
    assert_eq!(code, 2, "{stderr}");
    assert!(stderr.contains("full-access"), "{stderr}");
}

#[test]
fn trace_reads_one_log_and_refuses_a_missing_one() {
    let dir = TempDir::new("trace");
    fs::create_dir_all(dir.path.join("sessions")).expect("sessions dir");
    let log = dir.path.join("sessions").join("s1.jsonl");
    fs::write(
        &log,
        [
            r#"{"v":1,"seq":1,"id":"e1","ts":1,"session":"s1","type":"session/start","payload":{"workspace":".","model":"m"}}"#,
            r#"{"v":1,"seq":2,"id":"e2","ts":2,"session":"s1","type":"tool/call","payload":{"callId":"c1","tool":"shell","args":{}}}"#,
            r#"{"v":1,"seq":3,"id":"e3","ts":3,"session":"s1","type":"tool/result","payload":{"callId":"c1","tool":"shell","ok":false,"code":"exit_1"}}"#,
        ]
        .join("\n")
            + "\n",
    )
    .expect("write log");

    let (code, stdout, stderr) = run_cli(&[
        "trace",
        "s1",
        "--json",
        "--data-dir",
        dir.path.to_str().expect("utf8 temp path"),
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("json report");
    assert_eq!(value["session"], "s1");
    assert_eq!(value["summary"]["toolCalls"], 1);
    assert_eq!(value["summary"]["toolErrors"], 1);
    assert_eq!(value["events"].as_array().expect("events").len(), 3);

    let (code, stdout, stderr) = run_cli(&[
        "trace",
        "nope",
        "--data-dir",
        dir.path.to_str().expect("utf8 temp path"),
    ]);
    assert_eq!(code, 1);
    assert!(stdout.is_empty());
    assert!(stderr.contains("no such session log"), "{stderr}");
}

#[test]
fn cost_aggregates_sessions_and_says_when_nothing_is_priced() {
    let dir = TempDir::new("cost");
    fs::create_dir_all(dir.path.join("sessions")).expect("sessions dir");
    for session in ["s1", "s2"] {
        let log = dir.path.join("sessions").join(format!("{session}.jsonl"));
        fs::write(
            &log,
            [
                format!(r#"{{"v":1,"seq":1,"id":"e1","ts":1000,"session":"{session}","turn":1,"type":"turn/start"}}"#),
                format!(r#"{{"v":1,"seq":2,"id":"e2","ts":1000,"session":"{session}","turn":1,"type":"request/header","payload":{{"model":"m1"}}}}"#),
                format!(r#"{{"v":1,"seq":3,"id":"e3","ts":1000,"session":"{session}","turn":1,"type":"request/context","payload":{{"provider":"p1"}}}}"#),
                format!(r#"{{"v":1,"seq":4,"id":"e4","ts":1000,"session":"{session}","turn":1,"type":"assistant/message","payload":{{"usage":{{"inputTokens":100,"outputTokens":50,"cacheReadTokens":10,"cacheWriteTokens":20,"uncachedInputTokens":90}}}}}}"#),
                format!(r#"{{"v":1,"seq":5,"id":"e5","ts":1000,"session":"{session}","turn":1,"type":"turn/end","payload":{{"reason":"completed"}}}}"#),
            ]
            .join("\n")
                + "\n",
        )
        .expect("write log");
    }

    let (code, stdout, stderr) = run_cli(&[
        "cost",
        "--json",
        "--data-dir",
        dir.path.to_str().expect("utf8 temp path"),
    ]);
    assert_eq!(code, 0, "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("json report");
    assert_eq!(value["sessionsRead"], 2);
    assert_eq!(value["totals"]["turns"], 2);
    assert_eq!(value["totals"]["inputTokens"], 200);
    assert_eq!(value["totals"]["outputTokens"], 100);
    assert_eq!(value["priced"], false);
    assert!(value["totals"].get("costUsd").is_none(), "{value}");

    let (code, stdout, stderr) = run_cli(&[
        "cost",
        "--group-by",
        "model",
        "--data-dir",
        dir.path.to_str().expect("utf8 temp path"),
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("m1"), "{stdout}");
    assert!(stdout.contains("no price configured"), "{stdout}");
}

#[test]
fn trace_counts_prefix_breaks_and_the_cache_hit_ratio() {
    let dir = TempDir::new("trace-prefix");
    fs::create_dir_all(dir.path.join("sessions")).expect("sessions dir");
    let log = dir.path.join("sessions").join("s2.jsonl");
    fs::write(
        &log,
        [
            r#"{"v":1,"seq":1,"id":"e1","ts":1,"session":"s2","type":"session/start","payload":{"workspace":".","model":"m"}}"#,
            r#"{"v":1,"seq":2,"id":"e2","ts":2,"session":"s2","turn":1,"step":1,"type":"request/context","payload":{"provider":"api.openai.com","model":"m","messages":1,"tools":2,"systemBytes":10,"systemFingerprint":"aaa"}}"#,
            r#"{"v":1,"seq":3,"id":"e3","ts":3,"session":"s2","turn":1,"step":1,"type":"llm/call","payload":{"model":"m","messages":2,"tools":["read","shell"]}}"#,
            r#"{"v":1,"seq":4,"id":"e4","ts":4,"session":"s2","turn":1,"step":1,"type":"assistant/message","payload":{"text":"hi","stopReason":"stop","usage":{"inputTokens":1000,"outputTokens":5,"cacheReadTokens":900,"uncachedInputTokens":100}}}"#,
            r#"{"v":1,"seq":5,"id":"e5","ts":5,"session":"s2","turn":1,"step":2,"type":"request/context","payload":{"provider":"api.openai.com","model":"m","messages":3,"tools":2,"systemBytes":10,"systemFingerprint":"aaa"}}"#,
            r#"{"v":1,"seq":6,"id":"e6","ts":6,"session":"s2","turn":1,"step":2,"type":"llm/call","payload":{"model":"m","messages":4,"tools":["read","shell"]}}"#,
            r#"{"v":1,"seq":7,"id":"e7","ts":7,"session":"s2","turn":1,"step":3,"type":"request/context","payload":{"provider":"api.openai.com","model":"m","messages":5,"tools":3,"systemBytes":10,"systemFingerprint":"aaa"}}"#,
            r#"{"v":1,"seq":8,"id":"e8","ts":8,"session":"s2","turn":1,"step":3,"type":"llm/call","payload":{"model":"m","messages":6,"tools":["read","shell","present"]}}"#,
            r#"{"v":1,"seq":9,"id":"e9","ts":9,"session":"s2","turn":1,"step":4,"type":"request/context","payload":{"provider":"api.openai.com","model":"m","messages":7,"tools":3,"systemBytes":10,"systemFingerprint":"aaa"}}"#,
            r#"{"v":1,"seq":10,"id":"e10","ts":10,"session":"s2","turn":1,"step":4,"type":"llm/call","payload":{"model":"m","messages":3,"tools":["read","shell","present"]}}"#,
        ]
        .join("\n")
            + "\n",
    )
    .expect("write log");
    let dir_arg = dir.path.to_str().expect("utf8 temp path");

    let (code, stdout, stderr) = run_cli(&["trace", "s2", "--summary", "--data-dir", dir_arg]);
    assert_eq!(code, 0, "{stderr}");
    assert!(
        stdout.contains(
            "cache policy automatic/shared (api.openai.com); history rewrite not allowed"
        ),
        "{stdout}"
    );
    assert!(
        stdout.contains(
            "prefix 1 breaks (first turn 1 step 3: tools +present)  compaction 1  requests 4"
        ),
        "{stdout}"
    );
    assert!(stdout.contains("hit=0.90"), "{stdout}");

    let (code, stdout, stderr) = run_cli(&["trace", "s2", "--json", "--data-dir", dir_arg]);
    assert_eq!(code, 0, "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("json report");
    assert_eq!(value["summary"]["provider"], "api.openai.com");
    let tokens = &value["summary"]["tokens"];
    assert_eq!(tokens["cacheRead"], 900);
    assert_eq!(tokens["uncachedInput"], 100);
    let hit = tokens["hit"].as_f64().expect("hit is a number");
    assert!((hit - 0.9).abs() < 1e-9, "hit {hit}");
    let prefix = &value["summary"]["prefix"];
    assert_eq!(prefix["requests"], 4);
    assert_eq!(prefix["breaks"], 1);
    assert_eq!(prefix["compaction"], 1);
    assert_eq!(prefix["first"]["reason"], "tools +present");
    assert_eq!(prefix["first"]["turn"], 1);
    assert_eq!(prefix["first"]["step"], 3);
}

#[test]
fn trace_says_unknown_instead_of_zero_when_nothing_was_measured() {
    let dir = TempDir::new("trace-unknown");
    fs::create_dir_all(dir.path.join("sessions")).expect("sessions dir");
    let log = dir.path.join("sessions").join("s3.jsonl");
    fs::write(
        &log,
        [
            r#"{"v":1,"seq":1,"id":"e1","ts":1,"session":"s3","type":"session/start","payload":{"workspace":".","model":"m"}}"#,
            r#"{"v":1,"seq":2,"id":"e2","ts":2,"session":"s3","turn":1,"step":1,"type":"request/context","payload":{"provider":"api.example.test","model":"m","messages":1,"tools":0,"systemBytes":10,"systemFingerprint":"aaa"}}"#,
            r#"{"v":1,"seq":3,"id":"e3","ts":3,"session":"s3","turn":1,"step":1,"type":"assistant/message","payload":{"text":"hi","stopReason":"stop","usage":{"inputTokens":10,"outputTokens":2}}}"#,
        ]
        .join("\n")
            + "\n",
    )
    .expect("write log");

    let (code, stdout, stderr) = run_cli(&[
        "trace",
        "s3",
        "--summary",
        "--data-dir",
        dir.path.to_str().expect("utf8 temp path"),
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("hit=unknown"), "{stdout}");
    assert!(
        stdout.contains(
            "cache policy unknown/unknown (api.example.test); history rewrite not allowed"
        ),
        "{stdout}"
    );
    assert!(
        stdout.contains("prefix unknown (no llm/call records; drift not measured)"),
        "{stdout}"
    );
}

#[test]
fn trace_sees_an_edited_tool_description_and_stays_silent_when_it_cannot() {
    let dir = TempDir::new("trace-tools-edited");
    fs::create_dir_all(dir.path.join("sessions")).expect("sessions dir");
    let log = dir.path.join("sessions").join("s4.jsonl");
    fs::write(
        &log,
        [
            r#"{"v":1,"seq":1,"id":"e1","ts":1,"session":"s4","type":"session/start","payload":{"workspace":".","model":"m"}}"#,
            r#"{"v":1,"seq":2,"id":"e2","ts":2,"session":"s4","turn":1,"step":1,"type":"request/context","payload":{"provider":"api.openai.com","model":"m","messages":1,"tools":1,"systemBytes":10,"systemFingerprint":"aaa","toolsFingerprint":"t1"}}"#,
            r#"{"v":1,"seq":3,"id":"e3","ts":3,"session":"s4","turn":1,"step":1,"type":"llm/call","payload":{"model":"m","messages":2,"tools":["read"]}}"#,
            r#"{"v":1,"seq":4,"id":"e4","ts":4,"session":"s4","turn":1,"step":2,"type":"request/context","payload":{"provider":"api.openai.com","model":"m","messages":3,"tools":1,"systemBytes":10,"systemFingerprint":"aaa","toolsFingerprint":"t1"}}"#,
            r#"{"v":1,"seq":5,"id":"e5","ts":5,"session":"s4","turn":1,"step":2,"type":"llm/call","payload":{"model":"m","messages":4,"tools":["read"]}}"#,
            r#"{"v":1,"seq":6,"id":"e6","ts":6,"session":"s4","turn":1,"step":3,"type":"request/context","payload":{"provider":"api.openai.com","model":"m","messages":5,"tools":1,"systemBytes":10,"systemFingerprint":"aaa","toolsFingerprint":"t2"}}"#,
            r#"{"v":1,"seq":7,"id":"e7","ts":7,"session":"s4","turn":1,"step":3,"type":"llm/call","payload":{"model":"m","messages":6,"tools":["read"]}}"#,
            // A log written before `toolsFingerprint` existed: absence is "not
            // recorded", never "unchanged", so this row must not add a break.
            r#"{"v":1,"seq":8,"id":"e8","ts":8,"session":"s4","turn":1,"step":4,"type":"request/context","payload":{"provider":"api.openai.com","model":"m","messages":7,"tools":1,"systemBytes":10,"systemFingerprint":"aaa"}}"#,
            r#"{"v":1,"seq":9,"id":"e9","ts":9,"session":"s4","turn":1,"step":4,"type":"llm/call","payload":{"model":"m","messages":8,"tools":["read"]}}"#,
        ]
        .join("\n")
            + "\n",
    )
    .expect("write log");

    let (code, stdout, stderr) = run_cli(&[
        "trace",
        "s4",
        "--json",
        "--data-dir",
        dir.path.to_str().expect("utf8 temp path"),
    ]);
    assert_eq!(code, 0, "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("json report");
    let prefix = &value["summary"]["prefix"];
    assert_eq!(prefix["requests"], 4);
    assert_eq!(prefix["breaks"], 1, "{stdout}");
    assert_eq!(prefix["first"]["reason"], "tools edited");
    assert_eq!(prefix["first"]["step"], 3);
}

#[test]
fn eval_json_runs_the_scripted_tasks_through_the_real_loop() {
    let (code, stdout, stderr) = run_cli(&["eval", "--json"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("json report");
    assert_eq!(value["passed"], 4);
    assert_eq!(value["total"], 4);
    let tasks = value["tasks"].as_array().expect("task reports");
    assert_eq!(tasks.len(), 4);
    assert_eq!(tasks[0]["task"], "read_one_file");
    assert_eq!(tasks[0]["toolCalls"], 1);
}

#[test]
fn eval_general_live_routes_to_the_live_runner() {
    let home = TempDir::new("general-live-home");
    home.write(
        "config.json",
        r#"{"model": "", "sandbox": "workspace-write", "dataDir": ""}"#,
    );
    let _home = AgentHome::set(&home);
    let (code, stdout, stderr) = run_cli(&["eval", "--general", "--live", "--task", "G1"]);
    assert_eq!(code, 2, "{stdout}\n{stderr}");
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains("no model configured"), "{stderr}");
    assert!(!stderr.contains("not implemented"), "{stderr}");

    let (code, stdout, stderr) = run_cli(&["eval", "--general", "--live", "--list"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("G1"), "{stdout}");
}

#[test]
fn eval_repeat_and_baseline_are_gated_on_general_live() {
    let (code, stdout, stderr) = run_cli(&["eval", "--repeat", "2"]);
    assert_eq!(code, 2, "{stdout}\n{stderr}");
    assert!(
        stderr.contains("--repeat requires --general or --kernel and --live"),
        "{stderr}"
    );

    let (code, stdout, stderr) = run_cli(&["eval", "--general", "--live", "--repeat", "0"]);
    assert_eq!(code, 2, "{stdout}\n{stderr}");
    assert!(
        stderr.contains("--repeat needs an integer from 1 to 10"),
        "{stderr}"
    );

    let (code, stdout, stderr) = run_cli(&["eval", "--baseline", "base.json"]);
    assert_eq!(code, 2, "{stdout}\n{stderr}");
    assert!(
        stderr.contains("--baseline requires --general or --kernel and --live"),
        "{stderr}"
    );

    let (code, stdout, stderr) = run_cli(&[
        "eval",
        "--general",
        "--live",
        "--list",
        "--baseline",
        "base.json",
    ]);
    assert_eq!(code, 2, "{stdout}\n{stderr}");
    assert!(
        stderr.contains("--baseline cannot be combined with --list"),
        "{stderr}"
    );

    let (code, stdout, stderr) = run_cli(&["eval", "--gate"]);
    assert_eq!(code, 2, "{stdout}\n{stderr}");
    assert!(
        stderr.contains("--gate requires --general or --kernel and --live"),
        "{stderr}"
    );

    let (code, stdout, stderr) = run_cli(&["eval", "--general", "--live", "--gate"]);
    assert_eq!(code, 2, "{stdout}\n{stderr}");
    assert!(
        stderr.contains("--gate requires --baseline <file>"),
        "{stderr}"
    );

    let missing = TempDir::new("eval-missing-baseline");
    let (code, stdout, stderr) = run_cli(&[
        "eval",
        "--general",
        "--live",
        "--gate",
        "--baseline",
        missing
            .path
            .join("missing.json")
            .to_str()
            .expect("utf8 path"),
    ]);
    assert_eq!(code, 2, "{stdout}\n{stderr}");
    assert!(stderr.contains("existing baseline"), "{stderr}");

    let (code, stdout, stderr) = run_cli(&["eval", "--general", "--history", "history"]);
    assert_eq!(code, 2, "{stdout}\n{stderr}");
    assert!(
        stderr.contains("--history requires --general or --kernel and --live"),
        "{stderr}"
    );

    let (code, stdout, stderr) = run_cli(&["eval", "--brief", "briefs"]);
    assert_eq!(code, 2, "{stdout}\n{stderr}");
    assert!(
        stderr.contains("--brief requires --general or --kernel and --live"),
        "{stderr}"
    );

    let (code, stdout, stderr) = run_cli(&["eval", "--general", "--brief", "briefs"]);
    assert_eq!(code, 2, "{stdout}\n{stderr}");
    assert!(
        stderr.contains("--brief requires --general or --kernel and --live"),
        "{stderr}"
    );

    let (code, stdout, stderr) = run_cli(&["eval", "--trend"]);
    assert_eq!(code, 2, "{stdout}\n{stderr}");
    assert!(
        stderr.contains("--trend requires --general or --kernel and --history"),
        "{stderr}"
    );
}

#[test]
fn eval_kernel_runs_offline_and_lists_cards() {
    let (code, stdout, stderr) = run_cli(&["eval", "--kernel", "--list"]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    assert!(stdout.contains("K1"), "{stdout}");
    assert!(stdout.contains("K8"), "{stdout}");

    let (code, stdout, stderr) = run_cli(&["eval", "--kernel", "--json"]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("json report");
    assert_eq!(value["mode"], "kernel-offline");
    assert_eq!(value["agentRan"], false);
    assert_eq!(value["total"], 8);
    assert_eq!(value["passed"], 8);
    assert_eq!(value["tasks"][0]["id"], "K1");

    let (code, stdout, stderr) = run_cli(&["eval", "--general", "--kernel"]);
    assert_eq!(code, 2, "{stdout}\n{stderr}");
    assert!(
        stderr.contains("--general and --kernel cannot be combined"),
        "{stderr}"
    );
}

#[test]
fn eval_trend_reads_an_empty_history_without_a_model() {
    let history = TempDir::new("eval-history");
    let (code, stdout, stderr) = run_cli(&[
        "eval",
        "--general",
        "--trend",
        "--history",
        history.path.to_str().expect("utf8 path"),
    ]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    assert!(stdout.contains("0 runs"), "{stdout}");
    assert!(!stderr.contains("no model configured"), "{stderr}");
}

#[test]
fn verify_reads_the_manifest_and_dry_run_executes_nothing() {
    let home = TempDir::new("verify-home");
    let _home = AgentHome::set(&home);
    let workspace = TempDir::new("verify-workspace");
    fs::create_dir_all(workspace.path.join(".h-agent")).expect("manifest dir");
    fs::write(
        workspace.path.join(".h-agent/environment.json"),
        r#"{"version":1,"verify":{"test":["echo test"],"lint":["echo lint"]}}"#,
    )
    .expect("manifest");
    let (code, stdout, stderr) = run_cli(&[
        "verify",
        "--workspace",
        workspace.path.to_str().expect("utf8 path"),
        "--sandbox",
        "full-access",
        "--dry-run",
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("json report");
    assert_eq!(value["total"], 2);
    assert_eq!(value["passed"], 0);
    assert_eq!(value["dryRun"], true);
    assert_eq!(value["commands"][0]["status"], "planned");
    assert_eq!(value["commands"][1]["status"], "planned");
}

#[test]
fn pr_renders_a_read_only_draft_from_a_session_and_a_git_diff() {
    let data = TempDir::new("pr-data");
    let repo = TempDir::new("pr-repo");
    init_dirty_repo(&repo);
    let log = write_session(&data, "pr-session", &repo.path);
    let before = fs::read(&log).expect("read session before");

    let (code, stdout, stderr) = run_cli(&[
        "pr",
        "--session",
        "pr-session",
        "--data-dir",
        data.path.to_str().expect("utf8 data path"),
        "--workspace",
        repo.path.to_str().expect("utf8 workspace"),
        "--diff",
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    assert_eq!(
        fs::read(&log).expect("read session after"),
        before,
        "pr must not repair or rewrite the session log"
    );
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("pr JSON");
    assert_eq!(value["session"]["id"], "pr-session");
    assert_eq!(value["session"]["title"], "Add a greeting");
    assert_eq!(value["session"]["goal"]["text"], "ship the greeting");
    assert_eq!(value["session"]["status"], "ended");
    assert_eq!(value["session"]["turns"], 1);
    assert_eq!(value["git"]["clean"], false);
    assert_eq!(value["git"]["changedFiles"], 2);
    assert!(value["git"]["stat"]
        .as_str()
        .expect("stat")
        .contains("file.txt"));
    assert!(value["git"]["diff"]
        .as_str()
        .expect("diff")
        .contains("-before"));
    assert!(value["verify"].is_null());
    assert!(value["publish"].is_null());
    let markdown = value["markdown"].as_str().expect("markdown");
    assert!(markdown.contains("# Add a greeting"));
    assert!(markdown.contains("## Verification"));
    assert!(markdown.contains("Verification was not run"));
    assert!(!markdown.contains("PASS"));

    // The browser panel is a cache of this same report, written by the command
    // rather than by a second renderer. Its wrapper must carry the version and
    // the report, not a differently-shaped copy.
    let recorded = fs::read_to_string(
        data.path
            .join("reports")
            .join("sessions")
            .join("pr-session")
            .join("pr.json"),
    )
    .expect("pr report cache");
    let cached: serde_json::Value = serde_json::from_str(&recorded).expect("pr cache JSON");
    assert_eq!(cached["version"], 1);
    assert!(cached["recordedAt"].as_i64().unwrap_or(0) > 0);
    assert_eq!(cached["report"]["session"]["id"], "pr-session");
    assert_eq!(cached["report"]["git"]["clean"], false);
    assert_eq!(cached["report"]["markdown"], value["markdown"]);
}

#[test]
fn pr_verify_runs_commands_and_reports_a_pass() {
    let home = TempDir::new("pr-verify-home");
    let _home = AgentHome::set(&home);
    let data = TempDir::new("pr-verify-data");
    let repo = TempDir::new("pr-verify-repo");
    init_dirty_repo(&repo);
    fs::create_dir_all(repo.path.join(".h-agent")).expect("manifest dir");
    fs::write(
        repo.path.join(".h-agent/environment.json"),
        r#"{"version":1,"verify":{"test":["echo test-ok"],"lint":["echo lint-ok"]}}"#,
    )
    .expect("manifest");
    write_session(&data, "pr-verify", &repo.path);

    let (code, stdout, stderr) = run_cli(&[
        "pr",
        "--session",
        "pr-verify",
        "--data-dir",
        data.path.to_str().expect("utf8 data path"),
        "--workspace",
        repo.path.to_str().expect("utf8 workspace"),
        "--verify",
        "--sandbox",
        "full-access",
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("pr JSON");
    assert_eq!(value["verify"]["ran"], true);
    assert_eq!(value["verify"]["passed"], 2);
    assert_eq!(value["verify"]["total"], 2);
    assert!(value["markdown"]
        .as_str()
        .expect("markdown")
        .contains("Verification: 2/2 passed"));
}

#[test]
fn pr_verify_exits_one_when_a_command_fails_and_keeps_the_draft() {
    let home = TempDir::new("pr-fail-home");
    let _home = AgentHome::set(&home);
    let data = TempDir::new("pr-fail-data");
    let repo = TempDir::new("pr-fail-repo");
    init_dirty_repo(&repo);
    fs::create_dir_all(repo.path.join(".h-agent")).expect("manifest dir");
    fs::write(
        repo.path.join(".h-agent/environment.json"),
        r#"{"version":1,"verify":{"test":["echo test-ok"],"lint":["exit 3"]}}"#,
    )
    .expect("manifest");
    write_session(&data, "pr-fail", &repo.path);

    let (code, stdout, stderr) = run_cli(&[
        "pr",
        "--session",
        "pr-fail",
        "--data-dir",
        data.path.to_str().expect("utf8 data path"),
        "--workspace",
        repo.path.to_str().expect("utf8 workspace"),
        "--verify",
        "--sandbox",
        "full-access",
        "--json",
    ]);
    assert_eq!(code, 1, "{stdout}\n{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("pr JSON");
    assert_eq!(value["verify"]["passed"], 1);
    assert_eq!(value["verify"]["total"], 2);
    let markdown = value["markdown"].as_str().expect("markdown");
    assert!(markdown.contains("Verification: 1/2 passed"));
    assert!(markdown.contains("lint`: FAIL"));
}

#[test]
fn pr_verify_without_a_manifest_fails_closed_but_still_prints_the_draft() {
    let home = TempDir::new("pr-nomanifest-home");
    let _home = AgentHome::set(&home);
    let data = TempDir::new("pr-nomanifest-data");
    let repo = TempDir::new("pr-nomanifest-repo");
    init_dirty_repo(&repo);
    write_session(&data, "pr-nomanifest", &repo.path);

    let (code, stdout, stderr) = run_cli(&[
        "pr",
        "--session",
        "pr-nomanifest",
        "--data-dir",
        data.path.to_str().expect("utf8 data path"),
        "--workspace",
        repo.path.to_str().expect("utf8 workspace"),
        "--verify",
        "--sandbox",
        "full-access",
        "--json",
    ]);
    assert_eq!(code, 1, "{stdout}\n{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("pr JSON");
    assert_eq!(value["verify"]["ran"], true);
    assert_eq!(value["verify"]["passed"], 0);
    assert_eq!(value["verify"]["total"], 0);
    assert!(value["verify"]["error"]
        .as_str()
        .expect("verify error")
        .contains("no environment manifest"));
    assert!(value["markdown"]
        .as_str()
        .expect("markdown")
        .contains("Verification FAILED"));
}

#[test]
fn pr_of_a_missing_session_is_a_failure_not_an_empty_draft() {
    let data = TempDir::new("pr-missing-data");
    let repo = TempDir::new("pr-missing-repo");
    let (code, stdout, stderr) = run_cli(&[
        "pr",
        "--session",
        "nope",
        "--data-dir",
        data.path.to_str().expect("utf8 data path"),
        "--workspace",
        repo.path.to_str().expect("utf8 workspace"),
        "--json",
    ]);
    assert_eq!(code, 1);
    assert!(stderr.is_empty(), "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("pr error JSON");
    assert!(value["session"].is_null());
    assert!(value["git"].is_null());
    assert!(value["error"]
        .as_str()
        .expect("error")
        .contains("no such session log"));

    let recorded = fs::read_to_string(
        data.path
            .join("reports")
            .join("sessions")
            .join("nope")
            .join("pr.json"),
    )
    .expect("failed pr report cache");
    let cached: serde_json::Value = serde_json::from_str(&recorded).expect("failed cache JSON");
    assert_eq!(cached["version"], 1);
    assert!(cached["report"]["error"]
        .as_str()
        .expect("cached error")
        .contains("no such session log"));
    assert!(cached["report"]["git"].is_null());
}

#[test]
fn pr_refuses_a_workspace_that_is_not_a_git_repository() {
    let data = TempDir::new("pr-nogit-data");
    let workspace = TempDir::new("pr-nogit-workspace");
    write_session(&data, "pr-nogit", &workspace.path);
    let (code, stdout, stderr) = run_cli(&[
        "pr",
        "--session",
        "pr-nogit",
        "--data-dir",
        data.path.to_str().expect("utf8 data path"),
        "--workspace",
        workspace.path.to_str().expect("utf8 workspace"),
        "--json",
    ]);
    assert_eq!(code, 1);
    assert!(stderr.is_empty(), "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("pr error JSON");
    assert_eq!(value["session"]["id"], "pr-nogit");
    assert!(value["git"].is_null());
    assert!(value["error"]
        .as_str()
        .expect("error")
        .contains("not a git repository"));
}

#[test]
fn pr_help_prints_its_usage() {
    let (code, stdout, stderr) = run_cli(&["pr", "--help"]);
    assert_eq!(code, 0);
    assert!(
        stdout.contains("usage: h-agent pr --session <id> [flags]"),
        "{stdout}"
    );
    assert!(stdout.contains("--publish"), "{stdout}");
    assert!(stderr.is_empty(), "{stderr}");
}

#[test]
fn pr_publish_pushes_and_creates_a_pull_request() {
    let _token = token_env(Some("test-token"));
    let data = TempDir::new("pr-publish-data");
    let repo = TempDir::new("pr-publish-repo");
    let bare = TempDir::new("pr-publish-bare");
    init_publish_repo(&repo, &bare);
    write_session(&data, "pr-publish", &repo.path);
    let api = MockApi::respond(
        201,
        r#"{"number":12,"html_url":"https://github.com/test/fixture/pull/12","state":"open","draft":true,"title":"Publish greeting"}"#,
    );

    let (code, stdout, stderr) = run_cli(&[
        "pr",
        "--session",
        "pr-publish",
        "--data-dir",
        data.path.to_str().expect("utf8 data path"),
        "--workspace",
        repo.path.to_str().expect("utf8 workspace"),
        "--base",
        "main",
        "--title",
        "Publish greeting",
        "--publish",
        "--repo",
        "test/fixture",
        "--branch",
        "pr/feature",
        "--api",
        &api.url,
        "--as-draft",
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    assert!(!stdout.contains("test-token"), "token leaked into stdout");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("pr publish JSON");
    assert_eq!(value["publish"]["requested"], true);
    assert_eq!(value["publish"]["attempted"], true);
    assert_eq!(value["publish"]["pushed"], true);
    assert_eq!(value["publish"]["remote"], "origin");
    assert_eq!(value["publish"]["branch"], "pr/feature");
    assert_eq!(value["publish"]["repo"], "test/fixture");
    assert_eq!(value["publish"]["pullRequest"]["number"], 12);
    assert_eq!(value["publish"]["pullRequest"]["draft"], true);
    assert!(value["publish"]["error"].is_null());
    assert!(value["markdown"]
        .as_str()
        .expect("markdown")
        .contains("h-agent pr --publish"));

    let request = api.request();
    assert!(
        request.starts_with("POST /repos/test/fixture/pulls HTTP/1.1"),
        "{request}"
    );
    assert!(
        request.contains("Authorization: Bearer test-token"),
        "{request}"
    );
    assert!(
        request.contains("Accept: application/vnd.github+json"),
        "{request}"
    );
    assert!(request.contains("\"head\":\"pr/feature\""), "{request}");
    assert!(request.contains("\"base\":\"main\""), "{request}");
    assert!(request.contains("\"draft\":true"), "{request}");
    assert!(request.contains("Publish greeting"), "{request}");
    api.finish();

    git_dir(
        &bare.path,
        &["rev-parse", "--verify", "refs/heads/pr/feature"],
    );
}

#[test]
fn pr_publish_keeps_stdout_markdown_and_reports_the_url_on_stderr() {
    let _token = token_env(Some("test-token"));
    let data = TempDir::new("pr-publish-human-data");
    let repo = TempDir::new("pr-publish-human-repo");
    let bare = TempDir::new("pr-publish-human-bare");
    init_publish_repo(&repo, &bare);
    write_session(&data, "pr-publish-human", &repo.path);
    let api = MockApi::respond(
        201,
        r#"{"number":13,"html_url":"https://github.com/test/fixture/pull/13","state":"open","draft":false,"title":"Add a greeting"}"#,
    );

    let (code, stdout, stderr) = run_cli(&[
        "pr",
        "--session",
        "pr-publish-human",
        "--data-dir",
        data.path.to_str().expect("utf8 data path"),
        "--workspace",
        repo.path.to_str().expect("utf8 workspace"),
        "--base",
        "main",
        "--publish",
        "--repo",
        "test/fixture",
        "--branch",
        "pr/human",
        "--api",
        &api.url,
    ]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    assert!(stdout.starts_with("# Add a greeting"), "{stdout}");
    assert!(!stdout.contains("published"), "{stdout}");
    assert!(stderr.contains("published #13"), "{stderr}");
    api.request();
    api.finish();
}

#[test]
fn pr_publish_refuses_a_dirty_working_tree_and_keeps_the_draft() {
    let data = TempDir::new("pr-publish-dirty-data");
    let repo = TempDir::new("pr-publish-dirty-repo");
    init_dirty_repo(&repo);
    write_session(&data, "pr-publish-dirty", &repo.path);

    let (code, stdout, stderr) = run_cli(&[
        "pr",
        "--session",
        "pr-publish-dirty",
        "--data-dir",
        data.path.to_str().expect("utf8 data path"),
        "--workspace",
        repo.path.to_str().expect("utf8 workspace"),
        "--base",
        "master",
        "--publish",
        "--repo",
        "test/fixture",
        "--json",
    ]);
    assert_eq!(code, 1, "{stdout}\n{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("pr dirty JSON");
    assert_eq!(value["publish"]["attempted"], false);
    assert_eq!(value["publish"]["pushed"], false);
    assert!(value["publish"]["error"]
        .as_str()
        .expect("publish error")
        .contains("working tree is not clean"));
    assert!(value["markdown"]
        .as_str()
        .expect("markdown")
        .contains("## Changes"));
}

#[test]
fn pr_publish_requires_a_token_and_does_not_create_a_branch() {
    let _token = token_env(None);
    let data = TempDir::new("pr-publish-token-data");
    let repo = TempDir::new("pr-publish-token-repo");
    let bare = TempDir::new("pr-publish-token-bare");
    init_publish_repo(&repo, &bare);
    write_session(&data, "pr-publish-token", &repo.path);

    let (code, stdout, stderr) = run_cli(&[
        "pr",
        "--session",
        "pr-publish-token",
        "--data-dir",
        data.path.to_str().expect("utf8 data path"),
        "--workspace",
        repo.path.to_str().expect("utf8 workspace"),
        "--base",
        "main",
        "--publish",
        "--repo",
        "test/fixture",
        "--branch",
        "pr/no-token",
        "--api",
        "http://127.0.0.1:9",
        "--json",
    ]);
    assert_eq!(code, 1, "{stdout}\n{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("pr token JSON");
    assert_eq!(value["publish"]["attempted"], false);
    assert_eq!(value["publish"]["pushed"], false);
    assert!(value["publish"]["error"]
        .as_str()
        .expect("publish error")
        .contains("no GitHub token"));
    let status = Command::new("git")
        .args(["rev-parse", "--verify", "--quiet", "refs/heads/pr/no-token"])
        .current_dir(&repo.path)
        .status()
        .expect("check branch");
    assert!(
        !status.success(),
        "publish must not create a branch without a token"
    );
}

#[test]
fn pr_publish_reports_a_github_error_after_the_push() {
    let _token = token_env(Some("test-token"));
    let data = TempDir::new("pr-publish-422-data");
    let repo = TempDir::new("pr-publish-422-repo");
    let bare = TempDir::new("pr-publish-422-bare");
    init_publish_repo(&repo, &bare);
    write_session(&data, "pr-publish-422", &repo.path);
    let api = MockApi::respond(422, r#"{"message":"Validation Failed"}"#);

    let (code, stdout, stderr) = run_cli(&[
        "pr",
        "--session",
        "pr-publish-422",
        "--data-dir",
        data.path.to_str().expect("utf8 data path"),
        "--workspace",
        repo.path.to_str().expect("utf8 workspace"),
        "--base",
        "main",
        "--publish",
        "--repo",
        "test/fixture",
        "--branch",
        "pr/rejected",
        "--api",
        &api.url,
        "--json",
    ]);
    assert_eq!(code, 1, "{stdout}\n{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("pr 422 JSON");
    assert_eq!(value["publish"]["attempted"], true);
    assert_eq!(value["publish"]["pushed"], true);
    assert!(value["publish"]["pullRequest"].is_null());
    let error = value["publish"]["error"].as_str().expect("publish error");
    assert!(error.contains("HTTP 422"), "{error}");
    assert!(error.contains("Validation Failed"), "{error}");
    assert!(value["markdown"]
        .as_str()
        .expect("markdown")
        .contains("This is the body"));

    api.request();
    api.finish();
    git_dir(
        &bare.path,
        &["rev-parse", "--verify", "refs/heads/pr/rejected"],
    );
}

#[test]
fn pr_publish_does_not_push_when_verification_failed() {
    let data = TempDir::new("pr-publish-verify-data");
    let repo = TempDir::new("pr-publish-verify-repo");
    let bare = TempDir::new("pr-publish-verify-bare");
    init_publish_repo(&repo, &bare);
    fs::create_dir_all(repo.path.join(".h-agent")).expect("manifest dir");
    fs::write(
        repo.path.join(".h-agent/environment.json"),
        r#"{"version":1,"verify":{"test":["exit 3"]}}"#,
    )
    .expect("manifest");
    git(&repo.path, &["add", ".h-agent/environment.json"]);
    git(&repo.path, &["commit", "-m", "manifest"]);
    write_session(&data, "pr-publish-verify", &repo.path);

    let (code, stdout, stderr) = run_cli(&[
        "pr",
        "--session",
        "pr-publish-verify",
        "--data-dir",
        data.path.to_str().expect("utf8 data path"),
        "--workspace",
        repo.path.to_str().expect("utf8 workspace"),
        "--base",
        "main",
        "--publish",
        "--verify",
        "--sandbox",
        "full-access",
        "--repo",
        "test/fixture",
        "--branch",
        "pr/gated",
        "--api",
        "http://127.0.0.1:9",
        "--json",
    ]);
    assert_eq!(code, 1, "{stdout}\n{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("pr gated JSON");
    assert_eq!(value["verify"]["passed"], 0);
    assert_eq!(value["verify"]["total"], 1);
    assert_eq!(value["publish"]["attempted"], false);
    assert_eq!(value["publish"]["pushed"], false);
    assert!(value["publish"]["error"]
        .as_str()
        .expect("publish error")
        .contains("verification did not pass"));
    let status = Command::new("git")
        .args(["rev-parse", "--verify", "--quiet", "refs/heads/pr/gated"])
        .current_dir(&repo.path)
        .status()
        .expect("check gated branch");
    assert!(
        !status.success(),
        "verification failure must not create the branch"
    );
}

#[test]
fn pr_publish_flags_are_usage_errors_without_publish() {
    let (code, stdout, stderr) = run_cli(&["pr", "--session", "s", "--as-draft"]);
    assert_eq!(code, 2);
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains("require --publish"), "{stderr}");

    let (code, stdout, stderr) = run_cli(&[
        "pr",
        "--session",
        "s",
        "--publish",
        "--repo",
        "test/fixture",
    ]);
    assert_eq!(code, 2);
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains("requires --base"), "{stderr}");
}

#[test]
fn version_is_a_fast_path_that_does_not_read_a_broken_config() {
    let dir = TempDir::new("version-fast");
    dir.write("config.json", "{ this is not json at all");
    let _home = AgentHome::set(&dir);
    for flag in ["--version", "-v", "version"] {
        let (code, stdout, stderr) = run_cli(&[flag]);
        assert_eq!(code, 0, "{flag}");
        assert!(stderr.is_empty(), "{flag} wrote stderr: {stderr}");
        let expected = format!("h-agent {} (unknown) ", env!("CARGO_PKG_VERSION"));
        assert!(stdout.starts_with(&expected), "{flag}: {stdout}");
        assert!(stdout.ends_with('\n'));
        assert_eq!(stdout.lines().count(), 1);
    }
}

#[test]
fn mcp_help_prints_its_usage_and_missing_command_is_usage_error() {
    let (code, stdout, stderr) = run_cli(&["mcp", "--help"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("h-agent mcp login <server>"), "{stdout}");
    assert!(stderr.is_empty(), "{stderr}");

    let (code, stdout, stderr) = run_cli(&["mcp"]);
    assert_eq!(code, 2);
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains("h-agent mcp login <server>"), "{stderr}");
}

#[test]
fn mcp_update_can_move_an_entry_key_without_dropping_state() {
    let dir = TempDir::new("mcp-rename");
    dir.write(
        "config.json",
        r#"{"mcp":{"servers":[{"name":"old","transport":"stdio","command":["node"],"disabled":true,"oauth":{"token":"keep"}}]}}"#,
    );
    let _home = AgentHome::set(&dir);
    let (code, stdout, stderr) = run_cli(&[
        "mcp",
        "update",
        "old",
        "--new-name",
        "new",
        "--command",
        "node",
        "--arg",
        "server.js",
    ]);
    assert_eq!(code, 0, "stdout: {stdout}\nstderr: {stderr}");
    assert!(stdout.contains("renamed old to new"), "{stdout}");
    let raw = fs::read_to_string(dir.path.join("config.json")).expect("config");
    let config: serde_json::Value = serde_json::from_str(&raw).expect("json");
    let server = &config["mcp"]["servers"][0];
    assert_eq!(server["name"], "new");
    assert_eq!(server["disabled"], true);
    assert_eq!(server["oauth"]["token"], "keep");
    assert_eq!(server["command"][1], "server.js");
}

#[test]
fn github_help_and_usage_errors() {
    let (code, stdout, stderr) = run_cli(&["github", "--help"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("h-agent github <command>"), "{stdout}");
    assert!(stdout.contains("save --token-stdin"), "{stdout}");
    assert!(stderr.is_empty(), "{stderr}");

    let (code, stdout, stderr) = run_cli(&["github"]);
    assert_eq!(code, 2);
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains("h-agent github <command>"), "{stderr}");

    let (code, stdout, stderr) = run_cli(&["github", "save"]);
    assert_eq!(code, 2);
    assert!(stdout.is_empty(), "{stdout}");
    assert!(
        stderr.contains("save requires --token-stdin"),
        "a token in argv must not be accepted: {stderr}"
    );

    let (code, _stdout, stderr) = run_cli(&["github", "status", "--token-stdin"]);
    assert_eq!(code, 2);
    assert!(stderr.contains("only valid with `save`"), "{stderr}");
}

#[test]
fn office_help_and_usage_errors() {
    let (code, stdout, stderr) = run_cli(&["office", "--help"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("read <path>"), "{stdout}");
    assert!(stdout.contains("write <path> --spec"), "{stdout}");
    assert!(stderr.is_empty(), "{stderr}");

    let (code, stdout, stderr) = run_cli(&["office"]);
    assert_eq!(code, 2);
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains("h-agent office <command>"), "{stderr}");

    let (code, stdout, stderr) = run_cli(&["office", "read"]);
    assert_eq!(code, 2);
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains("needs a .docx"), "{stderr}");

    let (code, stdout, stderr) = run_cli(&["office", "write", "out.docx", "--spec", "--json"]);
    assert_eq!(code, 2);
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains("--spec needs a file path"), "{stderr}");
}

#[test]
fn office_writes_and_reads_a_docx_without_python() {
    let dir = TempDir::new("office-docx");
    let path = dir.path.join("report.docx");
    dir.write(
        "spec.json",
        r#"{"format":"docx","blocks":[
            {"type":"heading","text":"Report","level":1},
            {"type":"paragraph","text":"hello"},
            {"type":"table","rows":[["north","1250"]]}
        ]}"#,
    );
    let (code, stdout, stderr) = run_cli(&[
        "office",
        "write",
        path.to_str().expect("utf-8 path"),
        "--spec",
        dir.path.join("spec.json").to_str().expect("utf-8 path"),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).expect("write JSON");
    assert_eq!(report["format"], "docx");
    assert!(path.exists());

    let (code, stdout, stderr) = run_cli(&[
        "office",
        "read",
        path.to_str().expect("utf-8 path"),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    let summary: serde_json::Value = serde_json::from_str(&stdout).expect("read JSON");
    assert_eq!(summary["format"], "docx");
    assert_eq!(summary["paragraphs"][1], "hello");
    assert_eq!(summary["tables"][0][0][0], "north");
    assert_eq!(summary["tables"][0][0][1], "1250");
}

#[test]
fn office_writes_and_reads_pptx() {
    let dir = TempDir::new("office-pptx");
    dir.write(
        "spec.json",
        r#"{"format":"pptx","slides":[{"title":"One","bullets":["a"]}]}"#,
    );
    let path = dir.path.join("deck.pptx");
    let (code, stdout, stderr) = run_cli(&[
        "office",
        "write",
        path.to_str().expect("utf-8 path"),
        "--spec",
        dir.path.join("spec.json").to_str().expect("utf-8 path"),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).expect("write JSON");
    assert_eq!(report["format"], "pptx");
    assert!(path.exists());

    let (code, stdout, stderr) = run_cli(&[
        "office",
        "read",
        path.to_str().expect("utf-8 path"),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    let summary: serde_json::Value = serde_json::from_str(&stdout).expect("read JSON");
    assert_eq!(summary["format"], "pptx");
    assert_eq!(summary["slides"][0]["text"][0], "One");
    assert_eq!(summary["slides"][0]["text"][1], "a");
}

/// `session list` answers from the SQLite index when it is current, rebuilds it
/// when the logs moved on, and lands on the same rows as the log-only path.
#[test]
fn session_list_reads_the_index_and_refreshes_it_when_a_log_appears() {
    let home = TempDir::new("list-index");
    let data_dir = home.path.join("data");
    fs::create_dir_all(data_dir.join("sessions")).expect("sessions dir");
    let data_dir_json = data_dir.to_string_lossy().replace('\\', "\\\\");
    home.write(
        "config.json",
        &format!("{{\"model\":\"list-index-test\",\"dataDir\":\"{data_dir_json}\"}}"),
    );
    let log = |id: &str, text: &str| {
        format!(
            "{{\"v\":1,\"seq\":1,\"id\":\"{id}-e1\",\"ts\":1700000000000,\"session\":\"{id}\",\
             \"type\":\"session/start\",\"payload\":{{}}}}\n\
             {{\"v\":1,\"seq\":2,\"id\":\"{id}-e2\",\"ts\":1700000000001,\"session\":\"{id}\",\
             \"type\":\"user/message\",\"payload\":{{\"text\":\"{text}\"}}}}\n"
        )
    };
    fs::write(
        data_dir.join("sessions").join("s1.jsonl"),
        log("s1", "first"),
    )
    .expect("log s1");

    let exe = env!("CARGO_BIN_EXE_h-agent");
    let list = |extra: &[&str]| -> Vec<String> {
        let output = Command::new(exe)
            .args(["session", "list", "--json"])
            .args(extra)
            .env("H_AGENT_HOME", &home.path)
            .output()
            .expect("run session list");
        assert_eq!(
            output.status.code(),
            Some(0),
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let rows: Vec<serde_json::Value> =
            serde_json::from_slice(&output.stdout).expect("list json");
        rows.into_iter()
            .map(|row| row["id"].as_str().unwrap_or_default().to_string())
            .collect()
    };

    assert_eq!(list(&[]), vec!["s1".to_string()]);
    assert!(
        data_dir.join("index.db").exists(),
        "the first list builds the index it is about to read"
    );

    fs::write(
        data_dir.join("sessions").join("s2.jsonl"),
        log("s2", "second"),
    )
    .expect("log s2");
    assert_eq!(
        list(&[]),
        vec!["s2".to_string(), "s1".to_string()],
        "a new log makes the index stale, and the read refreshes it"
    );
    assert_eq!(
        list(&["--no-index"]),
        vec!["s2".to_string(), "s1".to_string()],
        "the log path and the index path must agree"
    );
}

#[test]
fn daemon_start_status_and_stop_manage_a_real_host() {
    let home = TempDir::new("daemon-home");
    let workspace = TempDir::new("daemon-workspace");
    let data_dir = home.path.join("data");
    fs::create_dir_all(&data_dir).expect("data dir");
    let config = serde_json::json!({
        "model": "daemon-test-model",
        "dataDir": data_dir.to_string_lossy(),
        "sandbox": "workspace-write",
    });
    home.write("config.json", &config.to_string());

    let port = {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("free port");
        listener.local_addr().expect("free address").port()
    };
    let addr = format!("127.0.0.1:{port}");
    let exe = env!("CARGO_BIN_EXE_h-agent");
    let output = Command::new(exe)
        .args([
            "daemon",
            "start",
            "--addr",
            &addr,
            "--workspace",
            workspace.path.to_str().expect("workspace"),
            "--json",
        ])
        .env("H_AGENT_HOME", &home.path)
        .env("H_AGENT_API_KEY", "daemon-test-key")
        .env("H_AGENT_BASE_URL", "http://127.0.0.1:1/v1")
        .output()
        .expect("run daemon start");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let started: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("daemon start json");
    assert_eq!(started["running"], true);
    assert_eq!(started["managed"], true);
    assert_eq!(started["addr"], addr);

    let output = Command::new(exe)
        .args(["daemon", "status", "--json"])
        .env("H_AGENT_HOME", &home.path)
        .output()
        .expect("run daemon status");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let status: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("daemon status json");
    assert_eq!(status["running"], true);
    assert_eq!(status["pid"], started["pid"]);

    let output = Command::new(exe)
        .args(["daemon", "stop", "--json"])
        .env("H_AGENT_HOME", &home.path)
        .output()
        .expect("run daemon stop");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stopped: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("daemon stop json");
    assert_eq!(stopped["stopped"], true);

    let mut gone = false;
    for _ in 0..20 {
        if TcpStream::connect(("127.0.0.1", port)).is_err() {
            gone = true;
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert!(gone, "host still answers on {addr} after stop");
}

#[test]
fn job_daemon_detach_confirms_a_live_daemon_and_stop_ends_it() {
    let home = TempDir::new("job-detach-home");
    let workspace = TempDir::new("job-detach-workspace");
    home.write(
        "config.json",
        r#"{"model":"job-test-model","sandbox":"workspace-write"}"#,
    );
    let exe = env!("CARGO_BIN_EXE_h-agent");
    let workspace_arg = workspace.path.to_str().expect("workspace utf8");
    let output = Command::new(exe)
        .args([
            "job",
            "daemon",
            "--workspace",
            workspace_arg,
            "--sandbox",
            "workspace-write",
            "--detach",
            "--json",
        ])
        .env("H_AGENT_HOME", &home.path)
        .output()
        .expect("run job daemon --detach");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let started: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("job daemon detach json");
    let pid = started["pid"].as_u64().expect("daemon pid");
    assert_ne!(pid, 0);
    assert_eq!(started["sandbox"], "workspace-write");
    assert!(workspace.path.join(".h-agent/jobs/daemon.json").is_file());

    let output = Command::new(exe)
        .args(["job", "stop", "--workspace", workspace_arg, "--json"])
        .env("H_AGENT_HOME", &home.path)
        .output()
        .expect("run job stop");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stopped: serde_json::Value = serde_json::from_slice(&output.stdout).expect("job stop json");
    assert_eq!(stopped["stopped"], true);
    assert!(
        !h_agent_exec::process_alive(pid as u32),
        "detached job daemon {pid} should be gone after stop"
    );
}

#[test]
fn job_ensure_starts_reuses_conflicts_and_restarts_after_stop() {
    let home = TempDir::new("job-ensure-home");
    let workspace = TempDir::new("job-ensure-workspace");
    home.write(
        "config.json",
        r#"{"model":"job-test-model","sandbox":"workspace-write"}"#,
    );
    let exe = env!("CARGO_BIN_EXE_h-agent");
    let workspace_arg = workspace.path.to_str().expect("workspace utf8");
    let ensure = |sandbox: &str| {
        Command::new(exe)
            .args([
                "job",
                "ensure",
                "--workspace",
                workspace_arg,
                "--sandbox",
                sandbox,
                "--json",
            ])
            .env("H_AGENT_HOME", &home.path)
            .output()
            .expect("run job ensure")
    };
    let stop = || {
        Command::new(exe)
            .args(["job", "stop", "--workspace", workspace_arg, "--json"])
            .env("H_AGENT_HOME", &home.path)
            .output()
            .expect("run job stop")
    };

    let output = ensure("workspace-write");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let started: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("job ensure json");
    let pid = started["pid"].as_u64().expect("daemon pid");
    assert_ne!(pid, 0);
    assert_eq!(started["sandbox"], "workspace-write");
    assert_eq!(started["reused"], false);
    assert!(workspace.path.join(".h-agent/jobs/daemon.json").is_file());

    let output = ensure("workspace-write");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let reused: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("job ensure reuse json");
    assert_eq!(reused["pid"].as_u64(), Some(pid));
    assert_eq!(reused["reused"], true);

    let output = ensure("read-only");
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("already running"), "{stderr}");
    assert!(stderr.contains("workspace-write"), "{stderr}");
    assert!(stderr.contains("read-only"), "{stderr}");
    assert!(
        h_agent_exec::process_alive(pid as u32),
        "a sandbox conflict must not replace the live daemon"
    );

    let output = stop();
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !h_agent_exec::process_alive(pid as u32),
        "detached job daemon {pid} should be gone after stop"
    );

    // Once the old manifest/pid is gone, ensure is the restart entry point.
    let output = ensure("workspace-write");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let restarted: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("job ensure restart json");
    let pid2 = restarted["pid"].as_u64().expect("restarted daemon pid");
    assert_ne!(pid2, pid);
    assert_eq!(restarted["reused"], false);
    assert!(h_agent_exec::process_alive(pid2 as u32));

    let output = stop();
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!h_agent_exec::process_alive(pid2 as u32));
}

#[test]
fn job_rerun_starts_a_new_daemon_job_and_kill_stops_a_running_one() {
    let home = TempDir::new("job-rerun-home");
    let workspace = TempDir::new("job-rerun-workspace");
    home.write(
        "config.json",
        r#"{"model":"job-test-model","sandbox":"workspace-write"}"#,
    );
    let exe = env!("CARGO_BIN_EXE_h-agent");
    let workspace_arg = workspace.path.to_str().expect("workspace utf8");
    let jobs = workspace.path.join(".h-agent").join("jobs");
    fs::create_dir_all(&jobs).expect("jobs dir");
    struct DaemonGuard {
        exe: &'static str,
        home: PathBuf,
        workspace: PathBuf,
    }
    impl Drop for DaemonGuard {
        fn drop(&mut self) {
            // Keep a failed assertion from leaking a detached daemon that still
            // holds the test harness's output pipe open.
            let Some(workspace) = self.workspace.to_str() else {
                return;
            };
            let _ = Command::new(self.exe)
                .args(["job", "stop", "--workspace", workspace])
                .env("H_AGENT_HOME", &self.home)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
    }
    let _daemon_guard = DaemonGuard {
        exe,
        home: home.path.clone(),
        workspace: workspace.path.clone(),
    };

    let old_manifest = serde_json::json!({
        "id": "first",
        "command": "echo cli-rerun-ok",
        "description": "retry",
        "startedUnixMs": 1,
        "status": "running",
        "timeoutMs": 0,
    });
    let old_bytes = serde_json::to_vec(&old_manifest).expect("encode old manifest");
    fs::write(jobs.join("first.json"), &old_bytes).expect("write old manifest");
    fs::write(jobs.join("first.log"), "old output\n").expect("write old log");

    let output = Command::new(exe)
        .args([
            "job",
            "rerun",
            "first",
            "--workspace",
            workspace_arg,
            "--sandbox",
            "workspace-write",
            "--json",
        ])
        .env("H_AGENT_HOME", &home.path)
        .output()
        .expect("run job rerun");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let rerun: serde_json::Value = serde_json::from_slice(&output.stdout).expect("job rerun json");
    assert_eq!(rerun["rerunOf"], "first");
    assert_eq!(rerun["daemon"], true);
    let new_id = rerun["id"].as_str().expect("new job id").to_string();
    assert_ne!(new_id, "first");

    // Wait for the daemon to publish the rerun's exit and prove the command ran.
    let mut final_manifest: Option<serde_json::Value> = None;
    for _ in 0..200 {
        if let Ok(bytes) = fs::read(jobs.join(format!("{new_id}.json"))) {
            if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                if value["status"] == "exited" {
                    final_manifest = Some(value);
                    break;
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let final_manifest = final_manifest.expect("rerun job did not exit");
    assert_eq!(final_manifest["rerunOf"], "first");
    let log = fs::read_to_string(jobs.join(format!("{new_id}.log"))).expect("new log");
    assert!(log.contains("cli-rerun-ok"), "{log}");
    assert_eq!(
        fs::read(jobs.join("first.json")).expect("old manifest"),
        old_bytes,
        "rerun must not rewrite the source manifest"
    );
    assert_eq!(
        fs::read_to_string(jobs.join("first.log")).expect("old log"),
        "old output\n"
    );

    // Start a long job by writing the same start request the tool writes
    // (including the daemon instance binding), then check that rerun refuses
    // it while running and kill asks the daemon.
    let long_id = "long-rerun-test";
    let daemon: serde_json::Value =
        serde_json::from_slice(&fs::read(jobs.join("daemon.json")).expect("read daemon manifest"))
            .expect("daemon manifest json");
    // A sandboxed daemon on Windows cannot reach pwsh from its private PATH or
    // ping's IP driver; Windows PowerShell under System32 keeps running inside
    // the sandbox, so the test can exercise a real kill instead of a fast exit.
    let sleep_command = if cfg!(windows) {
        "powershell -NoProfile -Command \"Start-Sleep -Seconds 30\""
    } else {
        "sleep 30"
    };
    let request = serde_json::json!({
        "version": 1,
        "action": "start",
        "id": long_id,
        "command": sleep_command,
        "description": "long",
        "timeoutMs": 60000,
        "requestedUnixMs": 1,
        "targetPid": daemon["pid"],
        "targetStartedUnixMs": daemon["startedUnixMs"],
    });
    let requests = jobs.join("requests");
    fs::create_dir_all(&requests).expect("requests dir");
    let request_tmp = requests.join("req-test.tmp");
    fs::write(
        &request_tmp,
        serde_json::to_vec(&request).expect("encode request"),
    )
    .expect("write request tmp");
    fs::rename(&request_tmp, requests.join("req-test.json")).expect("publish request");

    let mut running = false;
    for _ in 0..200 {
        if let Ok(bytes) = fs::read(jobs.join(format!("{long_id}.json"))) {
            if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                if value["status"] == "running" {
                    running = true;
                    break;
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(running, "daemon did not start the long test job");

    let output = Command::new(exe)
        .args([
            "job",
            "rerun",
            long_id,
            "--workspace",
            workspace_arg,
            "--sandbox",
            "workspace-write",
        ])
        .env("H_AGENT_HOME", &home.path)
        .output()
        .expect("run job rerun on a running job");
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("still running"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let output = Command::new(exe)
        .args([
            "job",
            "kill",
            long_id,
            "--workspace",
            workspace_arg,
            "--sandbox",
            "workspace-write",
            "--json",
        ])
        .env("H_AGENT_HOME", &home.path)
        .output()
        .expect("run job kill");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let killed: serde_json::Value = serde_json::from_slice(&output.stdout).expect("job kill json");
    assert_eq!(killed["id"], long_id);
    let mut terminal = false;
    for _ in 0..300 {
        if let Ok(bytes) = fs::read(jobs.join(format!("{long_id}.json"))) {
            if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                if value["status"] == "killed" {
                    terminal = true;
                    break;
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(terminal, "daemon did not publish the killed state");

    let output = Command::new(exe)
        .args(["job", "stop", "--workspace", workspace_arg, "--json"])
        .env("H_AGENT_HOME", &home.path)
        .output()
        .expect("run job stop");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn job_prune_removes_orphaned_and_terminal_records_and_rejects_flags() {
    let workspace = TempDir::new("job-prune-workspace");
    let jobs = workspace.path.join(".h-agent").join("jobs");
    fs::create_dir_all(&jobs).expect("jobs dir");
    for (id, status) in [("orphan", "running"), ("done", "exited")] {
        let manifest = serde_json::json!({
            "id": id,
            "command": format!("echo {id}"),
            "startedUnixMs": 1,
            "status": status,
            "timeoutMs": 0,
        });
        fs::write(
            jobs.join(format!("{id}.json")),
            serde_json::to_vec(&manifest).expect("encode manifest"),
        )
        .expect("write manifest");
        fs::write(jobs.join(format!("{id}.log")), format!("{id} output\n")).expect("write log");
    }
    let workspace_arg = workspace.path.to_str().expect("workspace utf8");
    let exe = env!("CARGO_BIN_EXE_h-agent");
    let output = Command::new(exe)
        .args(["job", "prune", "--workspace", workspace_arg, "--json"])
        .output()
        .expect("run job prune");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).expect("job prune json");
    assert_eq!(report["count"], 2);
    assert_eq!(report["pruned"], serde_json::json!(["done", "orphan"]));
    for id in ["orphan", "done"] {
        assert!(!jobs.join(format!("{id}.json")).exists());
        assert!(!jobs.join(format!("{id}.log")).exists());
    }

    let output = Command::new(exe)
        .args(["job", "prune", "--workspace", workspace_arg, "--detach"])
        .output()
        .expect("run job prune --detach");
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("`prune` takes only --workspace and --json"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn help_prints_the_usage_text_without_a_config() {
    let dir = TempDir::new("help");
    let _home = AgentHome::set(&dir);
    for args in [vec![], vec!["help"], vec!["-h"], vec!["--help"]] {
        let (code, stdout, stderr) = run_cli(&args);
        assert_eq!(code, 0);
        assert_eq!(stdout, EXPECTED_USAGE);
        assert!(stderr.is_empty());
    }
}

#[test]
fn unknown_command_is_exit_two_with_usage_on_stderr() {
    let (code, stdout, stderr) = run_cli(&["nope"]);
    assert_eq!(code, 2);
    assert!(stdout.is_empty());
    assert!(stderr.starts_with("h-agent: unknown command \"nope\"\n\n"));
    assert!(stderr.ends_with(EXPECTED_USAGE));
}

#[test]
fn bare_config_is_usage_not_a_chat_prompt() {
    let (code, stdout, stderr) = run_cli(&["config"]);
    assert_eq!(code, 2);
    assert!(stdout.is_empty());
    assert!(
        stderr.starts_with("usage: h-agent config <command> [flags]"),
        "{stderr}"
    );
}

#[test]
fn doctor_json_has_the_stable_key_set_and_eighteen_checks_in_order() {
    let dir = TempDir::new("doctor-json");
    dir.write(
        "config.json",
        r#"{"model": "", "sandbox": "workspace-write", "dataDir": ""}"#,
    );
    let _home = AgentHome::set(&dir);
    let (code, stdout, stderr) = run_cli(&["doctor", "--json"]);
    assert_eq!(code, 0, "unexpected failure: {stdout}\n{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON");
    let object = value.as_object().expect("report object");
    for key in [
        "version",
        "os",
        "arch",
        "rustVersion",
        "configPath",
        "workspace",
        "durationMs",
        "checks",
    ] {
        assert!(object.contains_key(key), "missing report key {key}");
    }
    assert_eq!(object.len(), 8, "no extra top-level members");
    assert!(object.get("goVersion").is_none());
    let checks = object["checks"].as_array().expect("checks array");
    let names: Vec<&str> = checks
        .iter()
        .map(|check| check["name"].as_str().expect("name"))
        .collect();
    assert_eq!(
        names,
        vec![
            "config",
            "data dir",
            "workspace",
            "git",
            "sandbox",
            "disk",
            "model",
            "mcp",
            "lsp",
            "proxy",
            "pty",
            "office",
            "general.office",
            "general.browser",
            "general.search",
            "general.asr",
            "general.ocr",
            "general.data"
        ]
    );
    for check in checks {
        assert!(!check["name"].as_str().unwrap_or("").is_empty());
        assert!(!check["status"].as_str().unwrap_or("").is_empty());
        assert!(!check["detail"].as_str().unwrap_or("").is_empty());
        let status = check["status"].as_str().unwrap();
        assert!(
            ["ok", "warn", "fail", "skip"].contains(&status),
            "unexpected status {status}"
        );
    }
}

#[test]
fn doctor_model_check_uses_the_configured_base_url() {
    let fake = FakeLlm::start();
    let dir = TempDir::new("doctor-config-base");
    dir.write(
        "config.json",
        &format!(
            r#"{{"model":"fake","baseUrl":"{}","sandbox":"workspace-write"}}"#,
            fake.base_url()
        ),
    );
    let _home = AgentHome::set(&dir);
    let (code, stdout, stderr) = run_cli(&["doctor", "--json"]);
    assert_eq!(code, 0, "unexpected failure: {stdout}\n{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON");
    let model = value["checks"]
        .as_array()
        .expect("checks")
        .iter()
        .find(|check| check["name"] == "model")
        .expect("model check");
    assert_eq!(model["status"], "ok", "model check: {model}");
    let detail = model["detail"].as_str().expect("detail");
    assert!(
        detail.contains(fake.host()),
        "doctor must probe the configured endpoint, got: {detail}"
    );
    assert!(
        !detail.contains("api.openai.com"),
        "configured baseUrl must win over the default, got: {detail}"
    );
}

#[test]
fn doctor_text_table_names_the_same_checks_in_the_same_order() {
    let dir = TempDir::new("doctor-text");
    dir.write(
        "config.json",
        r#"{"model": "", "sandbox": "workspace-write", "dataDir": ""}"#,
    );
    let _home = AgentHome::set(&dir);
    let (code, stdout, stderr) = run_cli(&["doctor"]);
    assert_eq!(code, 0, "unexpected failure: {stdout}\n{stderr}");
    // The table is the human form of the same report, so a check that only
    // exists in `--json` would be invisible to the operator who runs
    // `h-agent doctor`. A row starts with the status label; the name column is
    // padded, so the name is the first run between two spaces.
    let mut names: Vec<&str> = Vec::new();
    for line in stdout.lines() {
        let Some(status) = line.split_whitespace().next() else {
            continue;
        };
        if !["OK", "WARN", "FAIL", "SKIP"].contains(&status) {
            continue;
        }
        let rest = line[status.len()..].trim_start();
        if let Some(name) = rest.split("  ").next() {
            names.push(name.trim());
        }
    }
    assert_eq!(
        names,
        vec![
            "config",
            "data dir",
            "workspace",
            "git",
            "sandbox",
            "disk",
            "model",
            "mcp",
            "lsp",
            "proxy",
            "pty",
            "office",
            "general.office",
            "general.browser",
            "general.search",
            "general.asr",
            "general.ocr",
            "general.data",
        ],
        "table: {stdout}"
    );
    // The office row must be honest about a machine without the libraries: it
    // reports SKIP or WARN, never FAIL (the harness is fine, the program is not).
    let office = stdout
        .lines()
        .find(|line| {
            let Some(status) = line.split_whitespace().next() else {
                return false;
            };
            ["OK", "WARN", "FAIL", "SKIP"].contains(&status)
                && line[status.len()..].trim_start().starts_with("office")
        })
        .expect("an office row");
    assert!(
        !office.starts_with("FAIL"),
        "an absent program is not a broken harness: {office}"
    );
}

#[test]
fn doctor_invalid_sandbox_config_is_exit_one_and_shows_fail() {
    let dir = TempDir::new("doctor-bad-sandbox");
    dir.write("config.json", r#"{"sandbox": "yolo"}"#);
    let _home = AgentHome::set(&dir);
    let (code, stdout, _stderr) = run_cli(&["doctor"]);
    assert_eq!(code, 1);
    assert!(
        stdout.contains("FAIL"),
        "report must show a failed check: {stdout}"
    );
    assert!(stdout.contains("invalid sandbox mode"));
}

#[test]
fn doctor_skips_unconfigured_model_mcp_and_lsp_but_reports_pty_on_windows() {
    let dir = TempDir::new("doctor-skips");
    dir.write("config.json", r#"{"model": "", "sandbox": "full-access"}"#);
    let _home = AgentHome::set(&dir);
    let (code, stdout, _stderr) = run_cli(&["doctor", "--json"]);
    assert_eq!(code, 0);
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON");
    let checks = value["checks"].as_array().expect("checks");
    let status = |name: &str| {
        checks
            .iter()
            .find(|check| check["name"] == name)
            .map(|check| check["status"].as_str().unwrap().to_string())
            .expect("check exists")
    };
    assert_eq!(status("model"), "skip");
    assert_eq!(status("mcp"), "skip");
    assert_eq!(status("lsp"), "skip");
    // PTY is a platform check, not a configuration one: on Windows it is wired
    // even when full-access is the only mode that registers the tool.
    if cfg!(windows) {
        assert_eq!(status("pty"), "ok");
    } else {
        assert_eq!(status("pty"), "skip");
    }
}

#[test]
fn doctor_unknown_flag_is_exit_two_with_the_flag_package_message() {
    let (code, stdout, stderr) = run_cli(&["doctor", "--nope"]);
    assert_eq!(code, 2);
    assert!(stdout.is_empty());
    assert_eq!(
        stderr,
        "flag provided but not defined: -nope\nUsage of doctor:\n  -json\n    \tmachine-readable output\n  -prune-profiles\n    \tdelete the Windows sandbox profiles this tool created\n  -fix\n    \tmove an unreadable config aside and use defaults\n"
    );
}

#[test]
fn doctor_fix_moves_an_unparseable_config_aside_and_reports_defaults() {
    let dir = TempDir::new("doctor-fix");
    dir.write("config.json", "{not json");
    let _home = AgentHome::set(&dir);
    let (code, stdout, stderr) = run_cli(&["doctor", "--fix", "--json"]);
    assert_eq!(code, 0, "unexpected failure: {stdout}\n{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON");
    let fixes = value["fixes"].as_array().expect("fixes array");
    assert_eq!(fixes.len(), 1, "one repair expected: {stdout}");
    assert!(fixes[0]
        .as_str()
        .unwrap_or("")
        .contains("config.json.invalid-"));
    assert!(
        !dir.path.join("config.json").exists(),
        "original moved away"
    );
    let backups: Vec<_> = fs::read_dir(&dir.path)
        .expect("read temp dir")
        .filter_map(|entry| entry.ok())
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("config.json.invalid-")
        })
        .collect();
    assert_eq!(backups.len(), 1, "one timestamped backup expected");
    assert!(stderr.contains("fixed config:"), "stderr: {stderr}");
}

#[test]
fn doctor_ignores_positional_arguments() {
    let dir = TempDir::new("doctor-positional");
    dir.write("config.json", r#"{"sandbox": "full-access"}"#);
    let _home = AgentHome::set(&dir);
    let (code, stdout, _stderr) = run_cli(&["doctor", "ignored", "--json"]);
    assert_eq!(code, 0, "{stdout}");
    assert!(serde_json::from_str::<serde_json::Value>(&stdout).is_ok());
}

#[test]
fn flags_after_a_positional_are_reordered() {
    let args: Vec<String> = ["chat", "hi", "--model", "x"]
        .iter()
        .map(|arg| arg.to_string())
        .collect();
    assert_eq!(
        reorder_flags(&args, &["model"]),
        vec!["--model", "x", "chat", "hi"]
    );
}

#[test]
fn value_flags_keep_their_value_even_when_it_looks_like_a_flag() {
    let args: Vec<String> = ["chat", "hi", "--system", "be nice", "--model", "x"]
        .iter()
        .map(|arg| arg.to_string())
        .collect();
    assert_eq!(
        reorder_flags(&args, &["system", "model"]),
        vec!["--system", "be nice", "--model", "x", "chat", "hi"]
    );
}

#[test]
fn double_dash_terminator_keeps_the_rest_positional() {
    let args: Vec<String> = ["chat", "hi", "--", "--model", "x"]
        .iter()
        .map(|arg| arg.to_string())
        .collect();
    assert_eq!(
        reorder_flags(&args, &["model"]),
        vec!["--", "chat", "hi", "--model", "x"]
    );
}

#[test]
fn subagent_list_reads_catalog_rows_from_a_session_log() {
    let dir = TempDir::new("subagent-list");
    let sessions = dir.path.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    let log = sessions.join("s1.jsonl");
    let lines = [
        r#"{"v":1,"seq":1,"id":"e1","ts":1700000000000,"session":"s1","type":"session/start","payload":{"workspace":".","model":"m","startedBy":"cli"}}"#,
        r#"{"v":1,"seq":2,"id":"e2","ts":1700000000001,"session":"s1","type":"subagent/catalog","payload":{"version":3,"childId":"child-1","mode":"one-shot","name":"agent-1"}}"#,
    ];
    std::fs::write(&log, lines.join("\n") + "\n").unwrap();

    let (code, stdout, stderr) = run_cli(&[
        "subagent",
        "list",
        "--session",
        "s1",
        "--data-dir",
        dir.path.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "stderr: {stderr}");
    assert!(stdout.contains("agent-1"), "{stdout}");
    assert!(stdout.contains("child-1"), "{stdout}");
}

#[test]
fn subagent_list_of_a_missing_session_is_a_failure_not_an_empty_table() {
    let dir = TempDir::new("subagent-missing");
    let (code, stdout, stderr) = run_cli(&[
        "subagent",
        "list",
        "--session",
        "nope",
        "--data-dir",
        dir.path.to_str().unwrap(),
    ]);
    assert_eq!(code, 1);
    assert!(stdout.is_empty(), "no table on failure: {stdout}");
    assert!(stderr.contains("no such session log"), "{stderr}");
}
/// A transient trim and a refused one are different facts, and each gets its own
/// line; a session that never trimmed gets neither.
#[test]
fn trace_reports_the_request_trim_and_the_refused_one() {
    let dir = TempDir::new("trace-prune");
    fs::create_dir_all(dir.path.join("sessions")).expect("sessions dir");
    let log = dir.path.join("sessions").join("s3.jsonl");
    fs::write(
        &log,
        [
            r#"{"v":1,"seq":1,"id":"e1","ts":1,"session":"s3","type":"session/start","payload":{"workspace":".","model":"m"}}"#,
            r#"{"v":1,"seq":2,"id":"e2","ts":2,"session":"s3","turn":1,"step":1,"type":"request/context","payload":{"provider":"api.openai.com","model":"m","messages":4,"tools":2,"systemBytes":10,"systemFingerprint":"aaa","pruned":2,"prunedBytes":340}}"#,
            r#"{"v":1,"seq":3,"id":"e3","ts":3,"session":"s3","turn":1,"step":2,"type":"request/context","payload":{"provider":"api.openai.com","model":"m","messages":5,"tools":2,"systemBytes":10,"systemFingerprint":"aaa","pruneBlocked":true}}"#,
        ]
        .join("\n")
            + "\n",
    )
    .expect("write log");
    let dir_arg = dir.path.to_str().expect("utf8 temp path");

    let (code, stdout, stderr) = run_cli(&["trace", "s3", "--summary", "--data-dir", dir_arg]);
    assert_eq!(code, 0, "{stderr}");
    assert!(
        stdout.contains("prune 1 requests trimmed 2 results -340 bytes"),
        "{stdout}"
    );
    assert!(
        stdout.contains("prune blocked on 1 requests (policy forbids history rewrite)"),
        "{stdout}"
    );

    let (code, stdout, stderr) = run_cli(&["trace", "s3", "--json", "--data-dir", dir_arg]);
    assert_eq!(code, 0, "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("json report");
    let prune = &value["summary"]["prune"];
    assert_eq!(prune["requests"], 1);
    assert_eq!(prune["results"], 2);
    assert_eq!(prune["bytesSaved"], 340);
    assert_eq!(prune["blockedRequests"], 1);
}
#[test]
fn cache_probe_refuses_to_spend_tokens_without_yes() {
    let (code, stdout, stderr) = run_cli(&["cache", "probe", "--model", "probe-model"]);
    assert_eq!(code, 2, "{stderr}");
    assert!(stdout.contains("would probe probe-model"), "{stdout}");
    assert!(stdout.contains("this spends tokens"), "{stdout}");
}

#[test]
fn cache_probe_rejects_a_window_that_does_not_increase() {
    let (code, _stdout, stderr) = run_cli(&["cache", "probe", "--model", "m", "--wait", "30m,25m"]);
    assert_eq!(code, 2, "{stderr}");
    assert!(stderr.contains("must increase"), "{stderr}");
}

#[test]
fn a_second_chat_turn_reports_its_provider_cache_hits_in_the_trace() {
    let dir = TempDir::new("chat-cache");
    let fake = FakeLlm::start();
    let home = dir.path.to_str().expect("utf8 temp path").to_string();
    let _env = EnvVars::set(&[
        ("H_AGENT_HOME", Some(home.as_str())),
        ("H_AGENT_BASE_URL", Some(fake.base_url())),
        ("H_AGENT_API_KEY", Some("test-key")),
    ]);
    // This test counts the agent's requests and cache fields; the post-turn
    // memory extractor is a second provider call and is exercised separately.
    dir.write("config.json", r#"{"memory":{"autoExtract":false}}"#);

    let (code, _, stderr) = run_cli(&["chat", "--model", "fake", "--session", "c1", "hello"]);
    assert_eq!(code, 0, "first turn: {stderr}");
    let (code, _, stderr) = run_cli(&["chat", "--model", "fake", "--resume", "c1", "again"]);
    assert_eq!(code, 0, "second turn: {stderr}");
    assert_eq!(fake.count(), 2, "one provider request per turn");

    let (code, stdout, stderr) = run_cli(&["trace", "c1", "--data-dir", home.as_str()]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("cacheRead=90"), "{stdout}");
    assert!(stdout.contains("uncachedInput=110"), "{stdout}");
    assert!(stdout.contains("hit=0.45"), "{stdout}");
    assert!(stdout.contains("prefix 0 breaks"), "{stdout}");
    assert!(
        stdout.contains(&format!(
            "cache policy unknown/unknown ({}); history rewrite not allowed",
            fake.host()
        )),
        "{stdout}"
    );
}

#[test]
fn retry_last_opens_a_new_attempt_instead_of_rewriting_the_error_turn() {
    let dir = TempDir::new("chat-retry-last");
    let fake = FakeLlm::start();
    let home = dir.path.to_str().expect("utf8 temp path").to_string();
    let _env = EnvVars::set(&[
        ("H_AGENT_HOME", Some(home.as_str())),
        ("H_AGENT_BASE_URL", Some(fake.base_url())),
        ("H_AGENT_API_KEY", Some("test-key")),
    ]);
    // The retry itself is one provider call; memory extraction is tested on its
    // own and would otherwise make the count two.
    dir.write("config.json", r#"{"memory":{"autoExtract":false}}"#);
    let sessions = dir.path.join("sessions");
    fs::create_dir_all(&sessions).expect("sessions");
    let path = sessions.join("r1.jsonl");
    let store = SessionStore::open(&path, StoreOptions::default()).expect("store");
    let workspace = std::env::current_dir()
        .expect("cwd")
        .to_string_lossy()
        .to_string();
    store
        .append(&Event::new(
            "r1",
            EventType::SESSION_START,
            Some(serde_json::json!({"workspace": workspace, "model": "fake"})),
        ))
        .expect("session/start");
    let mut start = Event::new(
        "r1",
        EventType::TURN_START,
        Some(serde_json::json!({"number": 1})),
    );
    start.turn = 1;
    store.append(&start).expect("turn/start");
    let mut user = Event::new(
        "r1",
        EventType::USER_MESSAGE,
        Some(serde_json::json!({"text": "retry me"})),
    );
    user.turn = 1;
    store.append(&user).expect("user/message");
    let mut end = Event::new(
        "r1",
        EventType::TURN_END,
        Some(serde_json::json!({"reason": "error", "steps": 1})),
    );
    end.turn = 1;
    store.append(&end).expect("turn/end");

    let (code, _stdout, stderr) =
        run_cli(&["chat", "--model", "fake", "--resume", "r1", "--retry-last"]);
    assert_eq!(code, 0, "retry turn: {stderr}");
    assert_eq!(fake.count(), 1, "one provider request for the retry");

    let log = fs::read_to_string(&path).expect("read log");
    let events: Vec<serde_json::Value> = log
        .lines()
        .map(|line| serde_json::from_str(line).expect("event json"))
        .collect();
    let retry = events
        .iter()
        .find(|event| {
            event["type"] == "turn/start" && event["payload"]["number"].as_u64() == Some(2)
        })
        .expect("second turn/start");
    assert_eq!(retry["payload"]["attempt"], serde_json::json!(2));
    assert_eq!(retry["payload"]["retryOf"], serde_json::json!(1));
    let user_text = events
        .iter()
        .filter(|event| event["type"] == "user/message")
        .filter_map(|event| event["payload"]["text"].as_str())
        .next_back()
        .expect("user message");
    assert_eq!(user_text, "retry me");
}

#[test]
fn no_tools_reports_zero_tools_and_an_empty_json_list() {
    let dir = TempDir::new("chat-no-tools");
    let fake = FakeLlm::start();
    let home = dir.path.to_str().expect("utf8 temp path").to_string();
    let _env = EnvVars::set(&[
        ("H_AGENT_HOME", Some(home.as_str())),
        ("H_AGENT_BASE_URL", Some(fake.base_url())),
        ("H_AGENT_API_KEY", Some("test-key")),
    ]);
    // "No tools" is about the agent request; the extractor is a separate,
    // tool-free call with its own test.
    dir.write("config.json", r#"{"memory":{"autoExtract":false}}"#);

    let (code, stdout, stderr) = run_cli(&[
        "chat",
        "--model",
        "fake",
        "--session",
        "nt",
        "--no-tools",
        "--json",
        "hello",
    ]);
    assert_eq!(code, 0, "no-tools turn: {stderr}");
    assert!(
        stderr.contains("tools=0"),
        "diagnostic must not count wiring: {stderr}"
    );
    let report: serde_json::Value =
        serde_json::from_str(stdout.trim()).expect("one JSON report on stdout");
    assert_eq!(report["tools"], serde_json::json!([]));
    // The JSON report is what the CLI printed; this row is what the provider
    // actually received. Before the host fix, `tools=0` in the report coexisted
    // with 31 tool schemas on the wire because `Host::from_runtime` refilled
    // the empty runner.
    let log = dir.path.join("sessions").join("nt.jsonl");
    let text = fs::read_to_string(&log).expect("read no-tools session log");
    let context: Vec<serde_json::Value> = text
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|event| event["type"] == "request/context")
        .collect();
    assert_eq!(context.len(), 1, "one request row: {text}");
    assert_eq!(context[0]["payload"]["tools"], serde_json::json!(0));
    assert!(
        context[0]["payload"]["systemBytes"]
            .as_u64()
            .unwrap_or(u64::MAX)
            < 10_000,
        "tool-less prompt should not carry the repository rules: {text}"
    );
    assert_eq!(fake.count(), 1);
}

#[test]
fn a_trim_on_a_line_that_allows_it_reaches_the_wire_and_the_trace() {
    let dir = TempDir::new("chat-prune");
    let fake = FakeLlm::start();
    fake.script_tool_call("fs_read", r#"{"path":"tests/cli.rs"}"#);
    let host = fake.host().to_string();
    dir.write(
        "config.json",
        &format!(
            "{{\"model\":\"fake\",\"cache\":{{\"providers\":[{{\"host\":\"{host}\",\"mode\":\"automatic\",\"scope\":\"shared\",\"allowsHistoryRewrite\":true}}],\"prune\":{{\"enabled\":true,\"keepRecent\":0,\"maxOutputBytes\":128}}}}}}"
        ),
    );
    let home = dir.path.to_str().expect("utf8 temp path").to_string();
    let _env = EnvVars::set(&[
        ("H_AGENT_HOME", Some(home.as_str())),
        ("H_AGENT_BASE_URL", Some(fake.base_url())),
        ("H_AGENT_API_KEY", Some("test-key")),
    ]);

    let (code, _, stderr) = run_cli(&["chat", "--model", "fake", "--session", "p1", "read it"]);
    assert_eq!(code, 0, "first turn: {stderr}");
    let (code, _, stderr) = run_cli(&["chat", "--model", "fake", "--resume", "p1", "thanks"]);
    assert_eq!(code, 0, "second turn: {stderr}");

    let (code, stdout, stderr) = run_cli(&["trace", "p1", "--data-dir", home.as_str()]);
    assert_eq!(code, 0, "{stderr}");
    assert!(
        stdout.contains(&format!(
            "cache policy automatic/shared ({host}); history rewrite allowed"
        )),
        "{stdout}"
    );
    assert!(
        stdout.contains("prune 1 requests trimmed 1 results"),
        "{stdout}"
    );
    assert!(!stdout.contains("prune blocked"), "{stdout}");
}

#[test]
fn a_declared_cache_policy_reaches_the_trace() {
    let dir = TempDir::new("chat-cache-declared");
    let fake = FakeLlm::start();
    let host = fake.host().to_string();
    dir.write(
        "config.json",
        &format!(
            "{{\"model\":\"fake\",\"cache\":{{\"providers\":[{{\"host\":\"{host}\",\"mode\":\"automatic\",\"scope\":\"shared\"}}]}}}}"
        ),
    );
    let home = dir.path.to_str().expect("utf8 temp path").to_string();
    let _env = EnvVars::set(&[
        ("H_AGENT_HOME", Some(home.as_str())),
        ("H_AGENT_BASE_URL", Some(fake.base_url())),
        ("H_AGENT_API_KEY", Some("test-key")),
    ]);

    let (code, _, stderr) = run_cli(&["chat", "--model", "fake", "--session", "c2", "hello"]);
    assert_eq!(code, 0, "{stderr}");

    let (code, stdout, stderr) = run_cli(&["trace", "c2", "--data-dir", home.as_str()]);
    assert_eq!(code, 0, "{stderr}");
    assert!(
        stdout.contains(&format!(
            "cache policy automatic/shared ({host}); history rewrite not allowed"
        )),
        "{stdout}"
    );
}

#[test]
fn web_turns_apply_the_declared_cache_policy() {
    let _web = web_lock().lock().unwrap_or_else(|p| p.into_inner());
    let home = TempDir::new("web-cache-home");
    let ws = TempDir::new("web-cache-ws");
    let fake = FakeLlm::start();
    let host = fake.host().to_string();
    home.write(
        "config.json",
        &format!(
            "{{\"model\":\"fake\",\"cache\":{{\"providers\":[{{\"host\":\"{host}\",\"mode\":\"automatic\",\"scope\":\"shared\"}}]}}}}"
        ),
    );

    let workspace = ws.path.to_str().expect("utf8 workspace").to_string();
    let stderr_path = home.path.join("web-stderr.log");
    let child = spawn_web(&home.path, &workspace, fake.base_url(), &stderr_path, &[]);
    let port = wait_for_web_port(&stderr_path);
    let _child = WebChild(child);

    // Ready once the token file exists and a request is answered.
    let token_path = home.path.join("token");
    let mut token = String::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        if token.is_empty() {
            token = fs::read_to_string(&token_path)
                .unwrap_or_default()
                .trim()
                .to_string();
        }
        if !token.is_empty() {
            let (status, _) = web_request(port, "GET", "/api/capabilities", &token, "", "");
            if status == 200 {
                break;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "h-agent web did not become ready on 127.0.0.1:{port}"
        );
        thread::sleep(Duration::from_millis(50));
    }

    let (status, body) = web_request(
        port,
        "POST",
        "/api/sessions",
        &token,
        "",
        &format!("{{\"workspace\":{workspace:?},\"model\":\"fake\"}}"),
    );
    assert_eq!(status, 201, "{body}");
    let created: serde_json::Value = serde_json::from_str(&body).expect("create-session json");
    let session = created["session"]["id"]
        .as_str()
        .expect("session id")
        .to_string();

    let (status, body) = web_request(
        port,
        "POST",
        &format!("/api/sessions/{session}/messages"),
        &token,
        "Idempotency-Key: web-cache-1\r\n",
        "{\"text\":\"hello\"}",
    );
    assert_eq!(status, 202, "{body}");

    let log = home.path.join("sessions").join(format!("{session}.jsonl"));
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let text = fs::read_to_string(&log).unwrap_or_default();
        if text.contains("\"type\":\"assistant/message\"") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no assistant message in {log:?}"
        );
        thread::sleep(Duration::from_millis(50));
    }
    let text = fs::read_to_string(&log).expect("read session log");
    // The config declared this host; the row the web turn wrote must say so.
    // A surface that forgot to resolve `[cache]` would write `unknown` here.
    assert!(
        text.contains("\"cacheMode\":\"automatic\"") && text.contains("\"cacheScope\":\"shared\""),
        "{text}"
    );
}

#[test]
fn web_crash_mid_tool_closes_the_turn_and_tells_the_next_model_it_was_interrupted() {
    let _web = web_lock().lock().unwrap_or_else(|p| p.into_inner());
    let home = TempDir::new("web-crash-home");
    let ws = TempDir::new("web-crash-ws");
    home.write(
        "config.json",
        "{\"model\":\"fake\",\"memory\":{\"autoExtract\":false}}",
    );
    let fake = FakeLlm::start();
    let hold = if cfg!(windows) {
        "ping -n 10 127.0.0.1 > NUL"
    } else {
        "sleep 10"
    };
    fake.script_tool_call(
        "shell",
        &serde_json::json!({"command": hold, "description": "recovery hold"}).to_string(),
    );

    let workspace = ws.path.to_str().expect("utf8 workspace").to_string();
    let stderr1 = home.path.join("web-crash-1.log");
    let stderr2 = home.path.join("web-crash-2.log");
    let child = spawn_web_with_args(
        &home.path,
        &workspace,
        fake.base_url(),
        &stderr1,
        &[],
        &["--sandbox", "full-access", "--approve", "always"],
    );
    let port = wait_for_web_port(&stderr1);
    let mut first = WebChild(child);

    let token_path = home.path.join("token");
    let mut token = String::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        if token.is_empty() {
            token = fs::read_to_string(&token_path)
                .unwrap_or_default()
                .trim()
                .to_string();
        }
        if !token.is_empty() {
            let (status, _) = web_request(port, "GET", "/api/capabilities", &token, "", "");
            if status == 200 {
                break;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "web did not become ready; stderr: {}",
            fs::read_to_string(&stderr1).unwrap_or_default()
        );
        thread::sleep(Duration::from_millis(50));
    }

    let (status, body) = web_request(
        port,
        "POST",
        "/api/sessions",
        &token,
        "",
        &format!("{{\"workspace\":{workspace:?},\"model\":\"fake\"}}"),
    );
    assert_eq!(status, 201, "{body}");
    let created: serde_json::Value = serde_json::from_str(&body).expect("create-session json");
    let session = created["session"]["id"]
        .as_str()
        .expect("session id")
        .to_string();
    let log = home.path.join("sessions").join(format!("{session}.jsonl"));

    let (status, body) = web_request(
        port,
        "POST",
        &format!("/api/sessions/{session}/messages"),
        &token,
        "Idempotency-Key: crash-before-tool\r\n",
        "{\"text\":\"hold the shell open\"}",
    );
    assert_eq!(status, 202, "{body}");

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let text = fs::read_to_string(&log).unwrap_or_default();
        if text.contains("\"type\":\"tool/call\"") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "tool call never landed in {log:?}: {text}"
        );
        thread::sleep(Duration::from_millis(50));
    }

    let _ = first.0.kill();
    let _ = first.0.wait();
    drop(first);
    thread::sleep(Duration::from_millis(300));

    let child = spawn_web_with_args(
        &home.path,
        &workspace,
        fake.base_url(),
        &stderr2,
        &[],
        &["--sandbox", "full-access", "--approve", "always"],
    );
    let port = wait_for_web_port(&stderr2);
    let _second = WebChild(child);

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let text = fs::read_to_string(&log).unwrap_or_default();
        let closed = text.lines().any(|line| {
            line.contains("\"type\":\"turn/end\"")
                && line.contains("\"turn\":1")
                && line.contains("\"reason\":\"interrupted\"")
        });
        if closed {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "recovery did not close the crashed turn; stderr: {}",
            fs::read_to_string(&stderr2).unwrap_or_default()
        );
        thread::sleep(Duration::from_millis(50));
    }

    let (status, body) = web_request(
        port,
        "POST",
        &format!("/api/sessions/{session}/messages"),
        &token,
        "Idempotency-Key: crash-after-tool\r\n",
        "{\"text\":\"tell me what happened\"}",
    );
    assert_eq!(status, 202, "{body}");

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let text = fs::read_to_string(&log).unwrap_or_default();
        if text.lines().any(|line| {
            line.contains("\"type\":\"assistant/message\"")
                && line.contains("\"turn\":2")
                && line.contains("\"text\":")
        }) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the second turn never finished: {text}"
        );
        thread::sleep(Duration::from_millis(50));
    }

    let text = fs::read_to_string(&log).expect("read crashed session log");
    assert_eq!(
        text.matches("\"type\":\"tool/call\"").count(),
        1,
        "the killed call must not be replayed: {text}"
    );
    let ends: Vec<serde_json::Value> = text
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|event| event["type"] == "turn/end" && event["turn"] == 1)
        .collect();
    assert_eq!(ends.len(), 1, "one interrupted turn/end: {text}");
    assert_eq!(ends[0]["payload"]["reason"], "interrupted", "{text}");
    assert_eq!(
        ends[0]["payload"]["synthetic"],
        serde_json::json!(true),
        "a crash repair must be marked synthetic: {text}"
    );
    let repairs: Vec<String> = text
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|event| {
            event["turn"] == 1 && event["payload"]["synthetic"] == serde_json::json!(true)
        })
        .filter_map(|event| event["type"].as_str().map(str::to_string))
        .collect();
    assert_eq!(
        repairs.first().map(String::as_str),
        Some("tool/result"),
        "the abandoned call is answered first: {text}"
    );
    assert_eq!(
        repairs.last().map(String::as_str),
        Some("turn/end"),
        "the turn is ended last: {text}"
    );
    let abandoned = text
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|event| {
            event["type"] == "tool/result"
                && event["payload"]["code"] == "abandoned"
                && event["turn"] == 1
        })
        .expect("an abandoned result");
    assert_eq!(abandoned["payload"]["ok"], serde_json::json!(false));
    // The next request has to say the outcome is unknown, not "it failed": a
    // model told only that the call broke will re-run a write to "finish" it.
    let request = fake.last_request();
    assert!(
        request.contains("outcome is unknown"),
        "the next model request must carry the synthetic interrupted result: {request}"
    );
    assert!(
        request.contains("Do not retry blindly"),
        "the repair must tell the model how to decide about a retry: {request}"
    );
}

#[test]
fn web_memory_writes_after_turn_do_not_rewrite_the_next_turn_prefix() {
    let _web = web_lock().lock().unwrap_or_else(|p| p.into_inner());
    let home = TempDir::new("web-memory-prefix-home");
    let ws = TempDir::new("web-memory-prefix-ws");
    let fake = FakeLlm::start();
    home.write(
        "config.json",
        &format!(
            "{{\"model\":\"fake\",\"memory\":{{\"autoExtract\":false}},\"baseUrl\":{:?},\"apiKey\":\"test-key\"}}",
            fake.base_url()
        ),
    );

    let workspace = ws.path.to_str().expect("utf8 workspace").to_string();
    let stderr_path = home.path.join("web-stderr.log");
    let child = spawn_web(&home.path, &workspace, fake.base_url(), &stderr_path, &[]);
    let port = wait_for_web_port(&stderr_path);
    let _child = WebChild(child);

    let token_path = home.path.join("token");
    let mut token = String::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        if token.is_empty() {
            token = fs::read_to_string(&token_path)
                .unwrap_or_default()
                .trim()
                .to_string();
        }
        if !token.is_empty() {
            let (status, _) = web_request(port, "GET", "/api/capabilities", &token, "", "");
            if status == 200 {
                break;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "h-agent web did not become ready on 127.0.0.1:{port}"
        );
        thread::sleep(Duration::from_millis(50));
    }

    let (status, body) = web_request(
        port,
        "POST",
        "/api/sessions",
        &token,
        "",
        &format!("{{\"workspace\":{workspace:?},\"model\":\"fake\"}}"),
    );
    assert_eq!(status, 201, "{body}");
    let created: serde_json::Value = serde_json::from_str(&body).expect("create-session json");
    let session = created["session"]["id"]
        .as_str()
        .expect("session id")
        .to_string();
    let log = home.path.join("sessions").join(format!("{session}.jsonl"));

    let send_turn = |key: &str, text: &str| {
        let (status, body) = web_request(
            port,
            "POST",
            &format!("/api/sessions/{session}/messages"),
            &token,
            &format!("Idempotency-Key: {key}\r\n"),
            &format!("{{\"text\":{text:?}}}"),
        );
        assert_eq!(status, 202, "{body}");
    };
    send_turn("web-prefix-1", "hello");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let text = fs::read_to_string(&log).unwrap_or_default();
        if text.matches("\"type\":\"assistant/message\"").count() >= 1 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "first turn did not settle"
        );
        thread::sleep(Duration::from_millis(50));
    }

    // This is the same write the post-turn extractor makes. It must not touch
    // the prompt of the still-resident host.
    h_agent_server::memory_route::remember(
        &home.path,
        "global",
        "",
        "web prefix freeze regression fact",
        1,
    )
    .expect("write memory");

    send_turn("web-prefix-2", "again");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let text = fs::read_to_string(&log).unwrap_or_default();
        if text.matches("\"type\":\"assistant/message\"").count() >= 2 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "second turn did not settle"
        );
        thread::sleep(Duration::from_millis(50));
    }

    let text = fs::read_to_string(&log).expect("read session log");
    let fingerprints: Vec<String> = text
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|event| event["type"] == "request/context")
        .filter_map(|event| {
            event["payload"]["systemFingerprint"]
                .as_str()
                .map(str::to_string)
        })
        .collect();
    assert_eq!(fingerprints.len(), 2, "one context row per turn: {text}");
    assert_eq!(
        fingerprints[0], fingerprints[1],
        "a memory write must not rewrite the resident host's cached prefix"
    );
}

#[test]
fn web_subagent_prompt_starts_a_real_child_turn() {
    let _web = web_lock().lock().unwrap_or_else(|p| p.into_inner());
    let home = TempDir::new("prompt-e2e-home");
    let ws = TempDir::new("prompt-e2e-ws");
    let fake = FakeLlm::start();
    home.write(
        "config.json",
        &format!(
            "{{\"model\":\"fake\",\"sandbox\":\"full-access\",\"baseUrl\":{:?},\"apiKey\":\"test-key\"}}",
            fake.base_url()
        ),
    );

    let parent = "parent-20261203";
    let child = "20261203-abc123";
    let parent_log = write_session(&home, parent, &ws.path);
    let mut parent_text = fs::read_to_string(&parent_log).expect("parent log");
    parent_text.push_str(
        &serde_json::json!({
            "v": 1,
            "seq": 8,
            "id": "e8",
            "ts": 8,
            "session": parent,
            "type": "subagent/catalog",
            "payload": {
                "version": 3,
                "childId": child,
                "mode": "continuable",
                "name": "kid"
            }
        })
        .to_string(),
    );
    parent_text.push('\n');
    fs::write(&parent_log, parent_text).expect("parent catalog");
    let child_log = write_child_session(&home, child, &ws.path);

    let workspace = ws.path.to_str().expect("utf8 workspace").to_string();
    let stderr_path = home.path.join("web-stderr.log");
    let child_process = spawn_web(&home.path, &workspace, fake.base_url(), &stderr_path, &[]);
    let port = wait_for_web_port(&stderr_path);
    let _child = WebChild(child_process);

    let token_path = home.path.join("token");
    let mut token = String::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        if token.is_empty() {
            token = fs::read_to_string(&token_path)
                .unwrap_or_default()
                .trim()
                .to_string();
        }
        if !token.is_empty() {
            let (status, _) = web_request(port, "GET", "/api/capabilities", &token, "", "");
            if status == 200 {
                break;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "h-agent web did not become ready on 127.0.0.1:{port}"
        );
        thread::sleep(Duration::from_millis(50));
    }

    let (status, body) = web_request(
        port,
        "POST",
        &format!("/api/sessions/{parent}/subagents/{child}/prompt"),
        &token,
        "",
        "{\"text\":\"second turn\"}",
    );
    assert_eq!(status, 202, "{body}");
    let reply: serde_json::Value = serde_json::from_str(&body).expect("prompt reply");
    assert_eq!(reply["child"], child);
    assert_eq!(reply["accepted"], true);

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let text = fs::read_to_string(&child_log).unwrap_or_default();
        if text.contains("\"text\":\"second turn\"")
            && text.matches("\"type\":\"turn/start\"").count() >= 2
            && text.contains("\"text\":\"ok\"")
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the prompt process did not append a second turn to {child_log:?}"
        );
        thread::sleep(Duration::from_millis(50));
    }
    let text = fs::read_to_string(&child_log).expect("read child log");
    assert!(text.contains("\"text\":\"second turn\""));
    assert!(text.contains("\"type\":\"assistant/message\""));
    assert!(
        text.contains("\"text\":\"ok\""),
        "{text} (fixture requests: {})",
        fake.count()
    );
    assert_eq!(fake.count(), 1, "one provider request for the resumed turn");
}

#[test]
fn web_provider_probe_makes_one_real_request_and_never_echoes_the_key() {
    let _web = web_lock().lock().unwrap_or_else(|p| p.into_inner());
    let home = TempDir::new("probe-home");
    let ws = TempDir::new("probe-ws");
    let fake = FakeLlm::start();
    home.write(
        "config.json",
        &format!(
            "{{\"provider\":\"openai\",\"model\":\"fake\",\"sandbox\":\"full-access\",\"baseUrl\":{:?},\"apiKey\":\"test-key\"}}",
            fake.base_url()
        ),
    );

    let workspace = ws.path.to_str().expect("utf8 workspace").to_string();
    let web_stderr = home.path.join("web-stderr.log");
    let child = spawn_web(
        &home.path,
        &workspace,
        fake.base_url(),
        &web_stderr,
        &[("H_AGENT_PROBE_DEBUG", "1")],
    );
    let port = wait_for_web_port(&web_stderr);
    let _child = WebChild(child);

    let token_path = home.path.join("token");
    let mut token = String::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        if token.is_empty() {
            token = fs::read_to_string(&token_path)
                .unwrap_or_default()
                .trim()
                .to_string();
        }
        if !token.is_empty() {
            let (status, _) = web_request(port, "GET", "/api/capabilities", &token, "", "");
            if status == 200 {
                break;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "h-agent web did not become ready on 127.0.0.1:{port}"
        );
        thread::sleep(Duration::from_millis(50));
    }

    let (status, providers) = web_request(port, "GET", "/api/providers", &token, "", "");
    assert_eq!(status, 200, "{providers}");
    let report: serde_json::Value = serde_json::from_str(&providers).expect("providers json");
    assert_eq!(
        report["endpoint"],
        fake.host(),
        "the running web process must point at the fixture: {providers}"
    );

    let (status, body) = web_request(
        port,
        "POST",
        "/api/providers/probe",
        &token,
        "",
        "{\"model\":\"fake\"}",
    );
    assert_eq!(status, 200, "{body}");
    let value: serde_json::Value = serde_json::from_str(&body).expect("probe json");
    let web_debug = fs::read_to_string(&web_stderr).unwrap_or_default();
    let probe_debug = web_debug
        .lines()
        .find(|line| line.contains("provider probe failed"))
        .unwrap_or("(no probe debug line)");
    assert_eq!(
        value["ok"],
        true,
        "{body} (fixture requests: {}; {probe_debug})",
        fake.count()
    );
    assert_eq!(value["provider"], "openai");
    assert_eq!(value["model"], "fake");
    assert_eq!(value["status"], 200);
    assert!(value["latencyMs"].as_u64().is_some(), "{body}");
    assert!(!body.contains("test-key"), "{body}");
    assert_eq!(fake.count(), 1, "one minimal request for the probe");
}

#[test]
fn session_list_show_and_export_read_a_log_without_rewriting_it() {
    let dir = TempDir::new("session-read");
    let _home = AgentHome::set(&dir);
    let workspace = dir.path.join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    let log = write_session(&dir, "s-read", &workspace);
    let before = fs::read(&log).expect("log bytes");

    let (code, out, err) = run_cli(&["session", "list", "--json"]);
    assert_eq!(code, 0, "stderr={err}");
    let rows: serde_json::Value = serde_json::from_str(&out).expect("list json");
    let rows = rows.as_array().expect("array");
    assert_eq!(rows.len(), 1, "{out}");
    assert_eq!(rows[0]["id"], "s-read");
    assert_eq!(rows[0]["title"], "Add a greeting");
    assert_eq!(rows[0]["status"], "ended");

    let (code, out, err) = run_cli(&["session", "show", "s-read", "--json"]);
    assert_eq!(code, 0, "stderr={err}");
    let shown: serde_json::Value = serde_json::from_str(&out).expect("show json");
    assert_eq!(shown["id"], "s-read");
    assert_eq!(shown["title"], "Add a greeting");
    assert_eq!(shown["snapshot"]["session_id"], "s-read");
    assert_eq!(shown["snapshot"]["messages"][0]["text"], "Add a greeting");

    let (code, out, err) = run_cli(&["session", "export", "s-read"]);
    assert_eq!(code, 0, "stderr={err}");
    assert_eq!(out, String::from_utf8(before.clone()).expect("utf8 log"));
    assert!(err.is_empty(), "{err}");
    assert_eq!(fs::read(&log).expect("log bytes after read"), before);

    let target = dir.path.join("exported.jsonl");
    let (code, out, err) = run_cli(&[
        "session",
        "export",
        "s-read",
        "--out",
        &target.to_string_lossy(),
    ]);
    assert_eq!(code, 0, "stderr={err}");
    assert!(out.is_empty(), "{out}");
    assert!(err.contains("exported s-read"), "{err}");
    assert_eq!(fs::read(&target).expect("exported bytes"), before);
}

#[test]
fn config_set_writes_a_typed_key_and_refuses_an_unknown_one() {
    let dir = TempDir::new("config-cmd");
    let _home = AgentHome::set(&dir);
    fs::write(
        dir.path.join("config.json"),
        r#"{"model":"old","debug":false}"#,
    )
    .expect("config fixture");

    let (code, out, err) = run_cli(&["config", "set", "model", "new-model"]);
    assert_eq!(code, 0, "stderr={err}");
    assert!(out.contains("model = \"new-model\""), "{out}");

    let (code, out, err) = run_cli(&["config", "get", "model"]);
    assert_eq!(code, 0, "stderr={err}");
    assert_eq!(out, "new-model\n");

    let (code, out, err) = run_cli(&["config", "get", "model", "--json"]);
    assert_eq!(code, 0, "stderr={err}");
    assert_eq!(out, "\"new-model\"\n");

    let file: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(dir.path.join("config.json")).expect("config"))
            .expect("config json");
    assert_eq!(file["model"], "new-model");
    assert_eq!(file["debug"], false);

    let (code, _out, err) = run_cli(&["config", "set", "modle", "typo"]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("not a key the runtime reads"), "{err}");
    let after: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(dir.path.join("config.json")).expect("config"))
            .expect("config json");
    assert!(after.get("modle").is_none(), "{after}");
}

#[test]
fn config_set_accepts_json_values_and_arrays() {
    let dir = TempDir::new("config-json");
    let _home = AgentHome::set(&dir);
    fs::write(dir.path.join("config.json"), "{}").expect("config fixture");

    let (code, out, err) = run_cli(&["config", "set", "debug", "true"]);
    assert_eq!(code, 0, "stderr={err}");
    assert!(out.contains("debug = true"), "{out}");

    let (code, _out, err) = run_cli(&[
        "config",
        "set",
        "customProviders",
        r#"[{"id":"local","label":"Local","api":"openai","baseUrl":"http://127.0.0.1:1/v1","models":[{"id":"m","name":"M"}]}]"#,
    ]);
    assert_eq!(code, 0, "stderr={err}");

    let (code, out, err) = run_cli(&["config", "get", "customProviders.0.id"]);
    assert_eq!(code, 0, "stderr={err}");
    assert_eq!(out, "local\n");
}
