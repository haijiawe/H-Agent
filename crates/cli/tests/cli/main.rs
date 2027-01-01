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

const EXPECTED_USAGE: &str = "h-agent — an agent harness\n\nusage:\n  h-agent --version              print version (fast path, no config)\n  h-agent chat [flags] [prompt]  run one turn and stream the answer to stdout\n  h-agent \"<prompt>\"             shorthand for h-agent chat\n  h-agent web [flags]            serve the browser UI on loopback\n  h-agent daemon <command>       start, stop or inspect a resident host\n  h-agent session <command>      operate on a session log without running a turn\n  h-agent config <command>       read or write one config key\n  h-agent trace <sessionId>      summarize one session log for debugging\n  h-agent cost [flags]           aggregate tokens and optional cost across sessions\n  h-agent cache probe [flags]    measure the prompt-cache TTL of a line (spends tokens)\n  h-agent auth <command>         log in via OAuth or save a browser/email login (login|status|logout|browser|email)\n  h-agent mcp <command>          log in to an HTTP MCP server (login|status|logout)\n  h-agent eval [flags]           run the deterministic agent-loop eval\n  h-agent verify [flags]         run the repository's declared verify commands\n  h-agent pr [flags]             render a PR draft from a session log\n  h-agent github <command>       save, remove or inspect a GitHub token; read CI/PR state and rerun a workflow\n  h-agent index [flags]          rebuild or query the search index\n  h-agent memory <command>       list, forget, compact, or purge the memory notebook\n  h-agent goal <command>         record, inspect or close a goal\n  h-agent schedule <command>     record recurring prompts and run the ones due\n  h-agent job daemon [flags]     run the background-job host for a workspace\n  h-agent job ensure [flags]     start or reuse the background-job host for a workspace\n  h-agent job rerun <id> [flags] rerun a terminal or orphaned job as a new job\n  h-agent job kill <id> [flags]  ask the owner or daemon to cancel one job\n  h-agent job stop [flags]       ask that host to stop and wait for it\n  h-agent job prune [flags]      remove terminal or orphaned job records\n  h-agent plugin <command>       inspect the installed plugin set\n  h-agent source <command>       stage, verify, promote or roll back source edits\n  h-agent expert <command>       list or show the expert roster\n  h-agent skill <command>        list or show the skills the model was offered\n  h-agent self <command>         repair an eval failure in an isolated worktree\n  h-agent subagent <command>     list, walk, resume, stop, or run a child\n  h-agent team <command>         list teams, or run one over a shared board\n  h-agent market <command>       install or remove plugin bundles\n  h-agent office <command>       read or write Office documents natively\n  h-agent connector <command>    install, inspect or run third-party CLI connectors\n  h-agent share <command>        create, list or revoke share links (view or chat)\n  h-agent forge <command>        bind and refresh GitHub/GitLab PR and MR state\n  h-agent voice <command> [flags]  transcribe, inspect or synthesize speech\n  h-agent sdk [flags]            serve the stdio JSON-RPC 2.0 embedding API\n  h-agent doctor [flags]         check the environment\n  h-agent update [flags]         check, install or roll back a release\n  h-agent help                   this message\n\ndocs: docs/README.md\n";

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
        // FIXME: Audit that the environment access only happens in single-threaded code.
        unsafe { std::env::set_var("H_AGENT_HOME", &dir.path) };
        AgentHome { old, _lock: lock }
    }
}

impl Drop for AgentHome {
    fn drop(&mut self) {
        match &self.old {
            // FIXME: Audit that the environment access only happens in single-threaded code.
            Some(value) => unsafe { std::env::set_var("H_AGENT_HOME", value) },
            // FIXME: Audit that the environment access only happens in single-threaded code.
            None => unsafe { std::env::remove_var("H_AGENT_HOME") },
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
                // FIXME: Audit that the environment access only happens in single-threaded code.
                Some(value) => unsafe { std::env::set_var(name, value) },
                // FIXME: Audit that the environment access only happens in single-threaded code.
                None => unsafe { std::env::remove_var(name) },
            }
        }
        EnvVars { saved, _lock: lock }
    }
}

impl Drop for EnvVars {
    fn drop(&mut self) {
        for (name, value) in &self.saved {
            match value {
                // FIXME: Audit that the environment access only happens in single-threaded code.
                Some(value) => unsafe { std::env::set_var(name, value) },
                // FIXME: Audit that the environment access only happens in single-threaded code.
                None => unsafe { std::env::remove_var(name) },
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
                let _ = stream.set_nonblocking(false);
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
    // Keep the bytes already read if Windows turns the server's close into an
    // RST under load: `read_to_string` would discard the whole response on the
    // error, turning a valid 200 into status 0.
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match std::io::Read::read(&mut stream, &mut chunk) {
            Ok(0) => break,
            Ok(read) => bytes.extend_from_slice(&chunk[..read]),
            Err(_) => break,
        }
    }
    let raw = String::from_utf8_lossy(&bytes);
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
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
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

mod delivery;
mod doctor_jobs;
mod observability;
mod periphery;
mod runtime_flows;
