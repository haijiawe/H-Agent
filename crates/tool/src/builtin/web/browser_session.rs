//! `browser_session`: a persistent, local-only browser behind the same URL and
//! path rules as `browser_check`.
//!
//! The helper is the existing Node/CDP file in `--serve` mode. One tool instance
//! owns at most one session; `close` or dropping the tool kills the helper and
//! its browser. The session lives in this harness process, not on disk: a
//! restart loses it, and the tool says so in its description.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};

use crate::builtin::browser::{find_browser, node_program, validate_url, write_helper};
use crate::contract::{Call, Result, Tool, CODE_IO_ERROR, CODE_OUTSIDE_WORKSPACE, ERR_BAD_ARGS};
use crate::truncate::{truncate, Limits};

const DEFAULT_TIMEOUT_MS: u64 = 15_000;
const MAX_TIMEOUT_MS: u64 = 60_000;
const MAX_SELECTORS: usize = 50;
const MAX_URL_BYTES: usize = 4096;

pub const SESSION_CODE_FAILED: &str = "browser_session_failed";
pub const SESSION_CODE_MISSING: &str = "browser_session_missing";
pub const SESSION_CODE_EXISTS: &str = "browser_session_exists";
pub const SESSION_CODE_RUNTIME: &str = "browser_session_runtime";

/// One live helper and its reader thread. The reader exists so a request can
/// time out instead of blocking the whole turn on a wedged browser.
struct Session {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<std::io::Result<String>>,
    helper_path: PathBuf,
    dead: bool,
}

/// The helper gets its own timeout (`timeoutMs`), plus this margin for process
/// and pipe scheduling. The Rust side must not give up before the helper does.
fn wait_for(timeout_ms: u64) -> Duration {
    Duration::from_millis(timeout_ms.saturating_add(5_000))
}

impl Session {
    fn start(workspace: &str) -> std::result::Result<Self, String> {
        let node = node_program();
        let helper_path = write_helper("agent-browser-session")
            .map_err(|err| format!("browser_session: cannot write Node helper: {err}"))?;
        let mut command = Command::new(node);
        command
            .arg(&helper_path)
            .arg("--serve")
            .current_dir(workspace)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command
            .spawn()
            .map_err(|err| format!("browser_session: cannot start Node helper: {err}"))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "browser_session: helper stdin was not piped".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "browser_session: helper stdout was not piped".to_string())?;
        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .name("agent-browser-session".into())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                loop {
                    let mut line = String::new();
                    match reader.read_line(&mut line) {
                        Ok(0) => {
                            let _ = tx.send(Err(std::io::Error::new(
                                std::io::ErrorKind::UnexpectedEof,
                                "browser helper closed stdout",
                            )));
                            return;
                        }
                        Ok(_) => {
                            if tx.send(Ok(line)).is_err() {
                                return;
                            }
                        }
                        Err(err) => {
                            let _ = tx.send(Err(err));
                            return;
                        }
                    }
                }
            })
            .map_err(|err| format!("browser_session: reader thread: {err}"))?;
        Ok(Self {
            child,
            stdin,
            lines: rx,
            helper_path,
            dead: false,
        })
    }

    fn request(&mut self, request: &Value, wait: Duration) -> std::result::Result<Value, String> {
        let line = serde_json::to_string(request)
            .map_err(|err| format!("browser_session: encode request: {err}"))?;
        if let Err(err) = self
            .stdin
            .write_all(format!("{line}\n").as_bytes())
            .and_then(|_| self.stdin.flush())
        {
            self.dead = true;
            return Err(format!("browser_session: helper stdin: {err}"));
        }
        let line = match self.lines.recv_timeout(wait) {
            Ok(Ok(line)) => line,
            Ok(Err(err)) => {
                self.dead = true;
                return Err(format!("browser_session: helper read: {err}"));
            }
            Err(RecvTimeoutError::Timeout) => {
                self.dead = true;
                return Err(format!(
                    "browser_session: helper did not answer within {wait:?}"
                ));
            }
            Err(RecvTimeoutError::Disconnected) => {
                self.dead = true;
                return Err("browser_session: helper reader stopped".to_string());
            }
        };
        let response: Value = match serde_json::from_str(line.trim()) {
            Ok(response) => response,
            Err(err) => {
                self.dead = true;
                return Err(format!(
                    "browser_session: helper returned non-JSON: {err}: {}",
                    line.trim().chars().take(200).collect::<String>()
                ));
            }
        };
        if response.get("ok").and_then(Value::as_bool) != Some(true) {
            let code = response
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or(SESSION_CODE_FAILED);
            let message = response
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("browser session failed");
            return Err(format!("{code}: {message}"));
        }
        Ok(response)
    }

    fn close(&mut self) {
        if !self.dead {
            let _ = self.request(&json!({"action": "close"}), Duration::from_secs(1));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_file(&self.helper_path);
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_file(&self.helper_path);
    }
}

pub struct BrowserSessionTool {
    limits: Limits,
    session: Mutex<Option<Session>>,
}

impl BrowserSessionTool {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            session: Mutex::new(None),
        }
    }

    fn with_session<T>(
        &self,
        call: impl FnOnce(&mut Session) -> std::result::Result<T, String>,
    ) -> std::result::Result<T, String> {
        let mut guard = self
            .session
            .lock()
            .map_err(|_| "browser_session: session lock poisoned".to_string())?;
        let Some(session) = guard.as_mut() else {
            return Err(format!(
                "{SESSION_CODE_MISSING}: start the browser session before using it"
            ));
        };
        let (outcome, dead) = {
            let outcome = call(session);
            (outcome, session.dead)
        };
        // A timed-out or broken stream has no reliable way to know which
        // request a later line answers. Drop the whole session instead of
        // letting a stale response satisfy the next action.
        if dead {
            drop(guard.take());
        }
        outcome
    }
}

impl Tool for BrowserSessionTool {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> h_agent_llm::ToolSpec {
        h_agent_llm::ToolSpec {
            name: "browser_session".into(),
            description: "Drive one persistent headless browser for multi-step page work.\n\nActions: start (url), navigate (url), snapshot, click (selector), type (selector, text), press (key), screenshot (path), status, close.\n\nLocal to this harness process: restarting H loses the session. URL rules match browser_check — loopback or workspace file:// by default, ordinary http(s) only with allowRemote — and screenshots stay under the workspace. Use browser_check for a one-shot pass/fail check; use this only when several actions must share one page.".into(),
            schema: json!({
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": {"type": "string", "enum": ["start", "navigate", "snapshot", "click", "type", "press", "screenshot", "status", "close"]},
                    "url": {"type": "string", "description": "For start or navigate."},
                    "allowRemote": {"type": "boolean", "description": "Allow an ordinary http(s) URL. Default false."},
                    "selector": {"type": "string", "description": "CSS selector for click, type or snapshot."},
                    "selectors": {"type": "array", "items": {"type": "string"}, "maxItems": 50, "description": "Selectors to report in snapshot."},
                    "text": {"type": "string", "description": "Text for type."},
                    "key": {"type": "string", "description": "Key name for press, e.g. Enter."},
                    "path": {"type": "string", "description": "Workspace-relative PNG path."},
                    "width": {"type": "integer", "minimum": 320, "maximum": 4096},
                    "height": {"type": "integer", "minimum": 320, "maximum": 4096},
                    "timeoutMs": {"type": "integer", "minimum": 1000, "maximum": 60000},
                    "maxText": {"type": "integer", "minimum": 100, "maximum": 20000, "description": "Snapshot text cap. Default 20000."}
                }
            }),
        }
    }

    fn parallel_safe(&self) -> bool {
        false
    }

    fn timeout(&self) -> Option<Duration> {
        Some(Duration::from_millis(MAX_TIMEOUT_MS + 10_000))
    }

    fn call(&self, call: Call) -> Result {
        let action = call
            .args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let timeout_ms = call
            .args
            .get("timeoutMs")
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_TIMEOUT_MS);
        if !(1_000..=MAX_TIMEOUT_MS).contains(&timeout_ms) {
            return Result::error(
                ERR_BAD_ARGS,
                "browser_session: timeoutMs must be between 1000 and 60000",
            );
        }
        match action.as_str() {
            "start" => self.start(&call, timeout_ms),
            "navigate" => self.navigate(&call, timeout_ms),
            "snapshot" => self.snapshot(&call),
            "click" => self.simple(&call, "click", "selector", None, timeout_ms),
            "type" => self.simple(&call, "type", "selector", Some("text"), timeout_ms),
            "press" => self.simple(&call, "press", "key", None, timeout_ms),
            "screenshot" => self.screenshot(&call),
            "status" => self.status(),
            "close" => self.close(),
            _ => Result::error(
                ERR_BAD_ARGS,
                format!("browser_session: unknown action {action:?}; want start, navigate, snapshot, click, type, press, screenshot, status, or close"),
            ),
        }
    }
}

impl BrowserSessionTool {
    fn start(&self, call: &Call, timeout_ms: u64) -> Result {
        let url = call.args.get("url").and_then(Value::as_str).unwrap_or("");
        let allow_remote = call
            .args
            .get("allowRemote")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if url.len() > MAX_URL_BYTES {
            return Result::error(ERR_BAD_ARGS, "browser_session: url is too long");
        }
        if !url.is_empty() {
            if let Err(message) = validate_url(url, &call.workspace, allow_remote) {
                return Result::error(crate::builtin::CODE_BAD_URL, message);
            }
        }
        let width = viewport(call, "width");
        let height = viewport(call, "height");
        if let Err(message) = width.as_ref().and(height.as_ref()) {
            return Result::error(ERR_BAD_ARGS, format!("browser_session: {message}"));
        }
        if find_browser().is_none() {
            return Result::error(
                crate::builtin::CODE_BROWSER_MISSING,
                "browser_session: no Chromium browser found; install Edge/Chrome/Chromium or set H_AGENT_BROWSER",
            );
        }
        let mut guard = match self.session.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if guard.is_some() {
            return Result::error(
                SESSION_CODE_EXISTS,
                "browser_session: a session is already live; close it before starting another",
            );
        }
        let mut session = match Session::start(&call.workspace) {
            Ok(session) => session,
            Err(err) => return Result::error(SESSION_CODE_RUNTIME, err),
        };
        let request = json!({
            "action": "start",
            "url": if url.is_empty() { Value::Null } else { json!(url) },
            "allowRemote": allow_remote,
            "workspace": call.workspace,
            "width": width.unwrap_or(1440),
            "height": height.unwrap_or(900),
            "timeoutMs": timeout_ms,
            "browser": find_browser().map(|path| path.to_string_lossy().to_string()),
        });
        match session.request(&request, wait_for(timeout_ms)) {
            Ok(response) => {
                let pid = response.get("pid").and_then(Value::as_u64);
                let browser = response
                    .get("browser")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                *guard = Some(session);
                Result::ok(format!(
                    "browser_session: started{}",
                    if url.is_empty() { "" } else { " and navigated" }
                ))
                .with_meta("pid", json!(pid))
                .with_meta("browser", json!(browser))
            }
            Err(err) => {
                session.close();
                Result::error(SESSION_CODE_FAILED, format!("browser_session: {err}"))
            }
        }
    }

    fn navigate(&self, call: &Call, timeout_ms: u64) -> Result {
        let url = match call.args.get("url").and_then(Value::as_str) {
            Some(url) if !url.is_empty() => url,
            _ => return Result::error(ERR_BAD_ARGS, "browser_session: navigate needs url"),
        };
        if url.len() > MAX_URL_BYTES {
            return Result::error(ERR_BAD_ARGS, "browser_session: url is too long");
        }
        let allow_remote = call
            .args
            .get("allowRemote")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if let Err(message) = validate_url(url, &call.workspace, allow_remote) {
            return Result::error(crate::builtin::CODE_BAD_URL, message);
        }
        match self.with_session(|session| {
            session.request(
                &json!({
                    "action": "navigate", "url": url, "allowRemote": allow_remote, "timeoutMs": timeout_ms
                }),
                wait_for(timeout_ms),
            )
        }) {
            Ok(response) => Result::ok(format!(
                "browser_session: navigated to {:?}",
                response.get("url").and_then(Value::as_str).unwrap_or(url)
            )),
            Err(err) => result_error(err),
        }
    }

    fn snapshot(&self, call: &Call) -> Result {
        let selectors = match selectors(call) {
            Ok(selectors) => selectors,
            Err(err) => return Result::error(ERR_BAD_ARGS, err),
        };
        let max_text = call
            .args
            .get("maxText")
            .and_then(Value::as_u64)
            .unwrap_or(20_000)
            .clamp(100, 20_000);
        match self.with_session(|session| {
            session.request(
                &json!({
                    "action": "snapshot", "selectors": selectors, "maxText": max_text
                }),
                wait_for(MAX_TIMEOUT_MS),
            )
        }) {
            Ok(response) => {
                let title = response.get("title").and_then(Value::as_str).unwrap_or("");
                let url = response.get("url").and_then(Value::as_str).unwrap_or("");
                let text = response.get("text").and_then(Value::as_str).unwrap_or("");
                let mut out = format!("title: {title:?}\nurl: {url}\n\n{text}");
                if let Some(items) = response.get("selectors").and_then(Value::as_array) {
                    out.push_str("\n\nselectors:");
                    for item in items {
                        let selector = item.get("selector").and_then(Value::as_str).unwrap_or("");
                        let visible = item
                            .get("visible")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        out.push_str(&format!("\n  {selector}: visible={visible}"));
                    }
                }
                let (output, truncated) = truncate(&out, self.limits);
                let mut result = Result::ok(output)
                    .with_meta("title", json!(title))
                    .with_meta("url", json!(url))
                    .with_meta("selectors", json!(selectors.len()));
                if truncated {
                    result.truncated = true;
                }
                result
            }
            Err(err) => result_error(err),
        }
    }

    fn simple(
        &self,
        call: &Call,
        action: &str,
        field: &str,
        extra: Option<&str>,
        timeout_ms: u64,
    ) -> Result {
        let value = match call.args.get(field).and_then(Value::as_str) {
            Some(value) if !value.trim().is_empty() => value,
            _ => {
                return Result::error(
                    ERR_BAD_ARGS,
                    format!("browser_session: {action} needs {field}"),
                )
            }
        };
        let mut request = json!({"action": action, "timeoutMs": timeout_ms});
        request[field] = json!(value);
        if let Some(extra) = extra {
            let value = match call.args.get(extra).and_then(Value::as_str) {
                Some(value) => value,
                None => {
                    return Result::error(
                        ERR_BAD_ARGS,
                        format!("browser_session: {action} needs {extra}"),
                    )
                }
            };
            request[extra] = json!(value);
        }
        match self.with_session(|session| session.request(&request, wait_for(timeout_ms))) {
            Ok(_) => Result::ok(format!("browser_session: {action} ok")),
            Err(err) => result_error(err),
        }
    }

    fn screenshot(&self, call: &Call) -> Result {
        let raw = match call.args.get("path").and_then(Value::as_str) {
            Some(path) if !path.trim().is_empty() => path,
            _ => return Result::error(ERR_BAD_ARGS, "browser_session: screenshot needs path"),
        };
        let path = match crate::path::resolve(&call.workspace, raw) {
            Ok(path) => path,
            Err(err) => {
                return Result::error(
                    if crate::path::is_outside(&err) {
                        CODE_OUTSIDE_WORKSPACE
                    } else {
                        CODE_IO_ERROR
                    },
                    format!("browser_session: screenshot: {err}"),
                )
            }
        };
        let Some(relative) = crate::path::rel(&call.workspace, &path) else {
            return Result::error(
                CODE_OUTSIDE_WORKSPACE,
                format!("browser_session: screenshot {raw:?} is outside the workspace"),
            );
        };
        match self.with_session(|session| {
            session.request(
                &json!({"action": "screenshot", "path": path.to_string_lossy()}),
                wait_for(MAX_TIMEOUT_MS),
            )
        }) {
            Ok(response) => {
                let bytes = response.get("bytes").and_then(Value::as_u64).unwrap_or(0);
                Result::ok(format!(
                    "browser_session: screenshot {relative} ({bytes} bytes)"
                ))
                .with_meta("screenshotPath", json!(relative))
                .with_meta("bytes", json!(bytes))
            }
            Err(err) => result_error(err),
        }
    }

    fn status(&self) -> Result {
        match self.with_session(|session| {
            session.request(&json!({"action": "status"}), wait_for(MAX_TIMEOUT_MS))
        }) {
            Ok(response) => {
                let title = response.get("title").and_then(Value::as_str).unwrap_or("");
                let url = response.get("url").and_then(Value::as_str).unwrap_or("");
                let pid = response.get("pid").and_then(Value::as_u64);
                Result::ok(format!("browser_session: live title={title:?} url={url:?}"))
                    .with_meta("pid", json!(pid))
            }
            Err(err) => result_error(err),
        }
    }

    fn close(&self) -> Result {
        let mut guard = match self.session.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        match guard.take() {
            Some(mut session) => {
                session.close();
                Result::ok("browser_session: closed")
            }
            None => Result::error(SESSION_CODE_MISSING, "browser_session: no session is live"),
        }
    }
}

fn viewport(call: &Call, field: &str) -> std::result::Result<u32, String> {
    match call.args.get(field) {
        None => Ok(if field == "width" { 1440 } else { 900 }),
        Some(value) => {
            let number = value
                .as_u64()
                .ok_or_else(|| format!("{field} must be an integer"))?;
            if !(320..=4096).contains(&number) {
                return Err(format!("{field} must be between 320 and 4096"));
            }
            Ok(number as u32)
        }
    }
}

fn selectors(call: &Call) -> std::result::Result<Vec<String>, String> {
    let Some(values) = call.args.get("selectors") else {
        return Ok(Vec::new());
    };
    let Some(values) = values.as_array() else {
        return Err("selectors must be an array of strings".into());
    };
    if values.len() > MAX_SELECTORS {
        return Err(format!("at most {MAX_SELECTORS} selectors"));
    }
    let mut out = Vec::new();
    for value in values {
        let selector = value
            .as_str()
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| "selectors must be non-empty strings".to_string())?;
        out.push(selector.to_string());
    }
    Ok(out)
}

fn result_error(err: String) -> Result {
    let (code, message) = err
        .split_once(':')
        .map(|(code, message)| (code.trim().to_string(), message.trim().to_string()))
        .unwrap_or_else(|| (SESSION_CODE_FAILED.to_string(), err));
    Result::error(code, format!("browser_session: {message}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(workspace: &std::path::Path, args: Value) -> Call {
        Call::new(
            "c1",
            "browser_session",
            args,
            workspace.to_string_lossy().to_string(),
        )
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "agent-browser-session-{}-{tag}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch");
        dir
    }

    #[test]
    fn the_schema_names_all_actions_and_is_not_parallel() {
        let tool = BrowserSessionTool::new(Limits::default());
        let spec = tool.spec();
        assert_eq!(spec.name, "browser_session");
        let actions = spec.schema["properties"]["action"]["enum"]
            .as_array()
            .expect("enum");
        for action in [
            "start",
            "navigate",
            "snapshot",
            "click",
            "type",
            "press",
            "screenshot",
            "status",
            "close",
        ] {
            assert!(actions.iter().any(|value| value == action), "{action}");
        }
        assert!(!tool.parallel_safe());
        assert_eq!(tool.timeout(), Some(Duration::from_secs(70)));
    }

    #[test]
    fn using_a_session_before_start_is_a_typed_missing_error() {
        let dir = scratch("missing");
        let tool = BrowserSessionTool::new(Limits::default());
        for args in [
            json!({"action": "status"}),
            json!({"action": "snapshot"}),
            json!({"action": "close"}),
        ] {
            let result = tool.call(call(&dir, args));
            assert!(result.is_error);
            assert_eq!(result.code, SESSION_CODE_MISSING);
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(windows)]
    fn idle_process() -> Child {
        Command::new("cmd")
            .args(["/C", "ping -n 6 127.0.0.1 >nul"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn idle process")
    }

    #[cfg(unix)]
    fn idle_process() -> Child {
        Command::new("sh")
            .args(["-c", "sleep 30"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn idle process")
    }

    #[test]
    fn a_timed_out_request_marks_the_session_dead() {
        let mut child = idle_process();
        let stdin = child.stdin.take().expect("stdin piped");
        let (_tx, rx) = std::sync::mpsc::channel();
        let mut session = Session {
            child,
            stdin,
            lines: rx,
            helper_path: std::env::temp_dir().join(format!(
                "agent-browser-session-test-{}-timeout.mjs",
                std::process::id()
            )),
            dead: false,
        };
        let error = session
            .request(&json!({"action": "status"}), Duration::from_millis(50))
            .expect_err("an idle helper must time out");
        assert!(error.contains("did not answer"), "{error}");
        assert!(
            session.dead,
            "a timed-out stream cannot answer the next request reliably"
        );
    }

    #[test]
    fn a_helper_error_response_keeps_the_stream_alive() {
        let mut child = idle_process();
        let stdin = child.stdin.take().expect("stdin piped");
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(Ok(
            "{\"ok\":false,\"code\":\"browser_bad_args\",\"message\":\"bad\"}\n".to_string(),
        ))
        .expect("queue error response");
        tx.send(Ok("{\"ok\":true,\"status\":\"ok\"}\n".to_string()))
            .expect("queue success response");
        let mut session = Session {
            child,
            stdin,
            lines: rx,
            helper_path: std::env::temp_dir().join(format!(
                "agent-browser-session-test-{}-error.mjs",
                std::process::id()
            )),
            dead: false,
        };
        let error = session
            .request(&json!({"action": "status"}), Duration::from_secs(1))
            .expect_err("helper error must surface");
        assert!(error.contains("browser_bad_args"), "{error}");
        assert!(
            !session.dead,
            "a protocol-level error keeps the stream in sync"
        );
        let response = session
            .request(&json!({"action": "status"}), Duration::from_secs(1))
            .expect("next response still matches the next request");
        assert_eq!(response["status"], "ok");
    }

    #[test]
    fn an_remote_url_is_refused_before_any_helper_starts() {
        let dir = scratch("url");
        let tool = BrowserSessionTool::new(Limits::default());
        let result = tool.call(call(
            &dir,
            json!({"action": "navigate", "url": "https://example.com/"}),
        ));
        assert!(result.is_error);
        assert_eq!(result.code, crate::builtin::CODE_BAD_URL);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn snapshot_rejects_too_many_selectors_before_the_helper() {
        let dir = scratch("selectors");
        let tool = BrowserSessionTool::new(Limits::default());
        let selectors: Vec<String> = (0..(MAX_SELECTORS + 1))
            .map(|index| format!("#s{index}"))
            .collect();
        let result = tool.call(call(
            &dir,
            json!({"action": "snapshot", "selectors": selectors}),
        ));
        assert!(result.is_error);
        assert_eq!(result.code, ERR_BAD_ARGS);
        let _ = fs::remove_dir_all(dir);
    }
}
