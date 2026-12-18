//! A second place a child can run.
//!
//! Until now every child ran inside this process: `Runner` opened a child log,
//! built a set of tools and drove a fresh `h_agent_agent::Agent`. That is the
//! simple case and it stays the default. This module names the *seam* that lets
//! a child run somewhere else — another process on this machine, started by us,
//! speaking one JSON object per line over stdio.
//!
//! The rule that keeps this honest: a backend is only worth the abstraction once
//! there is a second real implementation. The one here spawns *our own binary*
//! in worker mode (`h-agent subagent worker`), which is a genuine second process
//! with its own memory, its own crash domain and its own environment. It is not
//! a DSH or DS server; nothing here talks to one.
//!
//! The wire is deliberately boring: one request line in, one response line out,
//! both `BackendRequest`/`BackendOutcome` below. A worker that says anything
//! other than one JSON line is a bug, and we fail loudly rather than guess.

use crate::child::{ChildRun, Usage};
use crate::descriptor::Mode;
use h_agent_core::{Error, ErrorKind, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Wait for a child to exit without passing `deadline`.
///
/// `None` means the deadline elapsed while the child was still running; the
/// caller decides whether to kill it.
pub(crate) fn wait_until_exit(
    child: &mut std::process::Child,
    deadline: Instant,
) -> std::io::Result<Option<std::process::ExitStatus>> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Bumped only when the request or response shape changes incompatibly. A
/// worker that speaks a different version refuses; we never silently coerce.
pub const BACKEND_PROTOCOL_VERSION: u32 = 1;

/// How long we wait for a spawned worker to answer one request before giving up.
pub const DEFAULT_BACKEND_TIMEOUT: Duration = Duration::from_secs(600);

/// One request to a backend. `op` is `"run"` (a fresh child) or `"resume"`
/// (append a turn to an existing child; `child` names it).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackendRequest {
    pub v: u32,
    pub op: String,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// The sibling name the parent reserved for this child. Optional so older
    /// workers keep parsing the request under protocol v1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// A child id the parent already minted and recorded in its catalog. Only
    /// sent to backends that advertise `preallocates_child_id`; the worker must
    /// use this exact id in its response.
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "childId")]
    pub child_id: Option<String>,
    /// The parent's data directory, so the worker opens the child log (and the
    /// cross-process interrupt marker) in the same place as the parent.
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "dataDir")]
    pub data_dir: Option<String>,
    /// The parent session id recorded in the child head when the backend runs a
    /// fresh child.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// What the child starts with: absent/`"fresh"` is a new context, `"fork"`
    /// asks the worker to copy the parent's completed turns before its own
    /// first turn. Only sent to backends that advertise `forks_parent_history`;
    /// the worker reads the parent log from `dataDir` itself, because the
    /// snapshot can be much larger than one request line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inherit: Option<String>,
}

impl BackendRequest {
    /// A request to start a fresh child.
    pub fn run(prompt: impl Into<String>, mode: Mode, workspace: impl Into<String>) -> Self {
        BackendRequest {
            v: BACKEND_PROTOCOL_VERSION,
            op: "run".to_string(),
            prompt: prompt.into(),
            system: None,
            model: None,
            workspace: Some(workspace.into()),
            schema: None,
            child: None,
            mode: Some(mode.as_str().to_string()),
            label: None,
            child_id: None,
            data_dir: None,
            parent: None,
            inherit: None,
        }
    }

    /// A request to append a turn to an existing child.
    pub fn resume(child: impl Into<String>, prompt: impl Into<String>) -> Self {
        BackendRequest {
            v: BACKEND_PROTOCOL_VERSION,
            op: "resume".to_string(),
            prompt: prompt.into(),
            system: None,
            model: None,
            workspace: None,
            schema: None,
            child: Some(child.into()),
            mode: None,
            label: None,
            child_id: None,
            data_dir: None,
            parent: None,
            inherit: None,
        }
    }

    pub fn with_system(mut self, system: impl Into<String>) -> Self {
        self.system = Some(system.into());
        self
    }

    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = Some(model.into());
        self
    }

    /// Say where the child works. `run` sets it from its argument; `resume` does
    /// not, because the id used to be enough — but a backend that has to name the
    /// directory the child ran in (ACP's `session/load` does) needs it, and
    /// guessing the caller's current directory would be a different child's cwd.
    pub fn with_workspace(mut self, workspace: impl Into<String>) -> Self {
        self.workspace = Some(workspace.into());
        self
    }

    pub fn with_schema(mut self, schema: Value) -> Self {
        self.schema = Some(schema);
        self
    }

    /// Name the child before the worker starts it. The response must echo this
    /// exact session id.
    pub fn with_child_id(mut self, child_id: impl Into<String>) -> Self {
        self.child_id = Some(child_id.into());
        self
    }

    /// Run the child in the parent's data directory instead of the worker's
    /// process default.
    pub fn with_data_dir(mut self, data_dir: impl Into<String>) -> Self {
        self.data_dir = Some(data_dir.into());
        self
    }

    /// Record the parent session in the child head.
    pub fn with_parent(mut self, parent: impl Into<String>) -> Self {
        self.parent = Some(parent.into());
        self
    }

    /// Attach the caller's label to a fresh child descriptor.
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Ask the worker to start the child from the parent's completed turns
    /// (`"fork"`). Only sent to a backend that advertises `forks_parent_history`.
    pub fn with_inherit(mut self, inherit: impl Into<String>) -> Self {
        self.inherit = Some(inherit.into());
        self
    }

    /// The one JSON line we put on the worker's stdin.
    pub fn to_line(&self) -> Result<String> {
        let mut text = serde_json::to_string(self).map_err(|e| {
            Error::new(
                ErrorKind::Json,
                format!("subagent backend: encode request: {e}"),
            )
        })?;
        text.push('\n');
        Ok(text)
    }
}

/// What a worker answers. `ok:false` carries `error`/`code` and no result; a
/// worker that reports a failed child is *data*, not a transport error.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackendOutcome {
    pub v: u32,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured: Option<Value>,
    #[serde(default)]
    pub turns: usize,
    #[serde(default)]
    pub steps: usize,
    /// Token usage folded by the worker from its own child log. Optional so a
    /// worker built before the field existed still parses under protocol v1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

impl BackendOutcome {
    pub fn success(
        session_id: impl Into<String>,
        text: impl Into<String>,
        turns: usize,
        steps: usize,
    ) -> Self {
        BackendOutcome {
            v: BACKEND_PROTOCOL_VERSION,
            ok: true,
            session_id: Some(session_id.into()),
            text: Some(text.into()),
            structured: None,
            turns,
            steps,
            usage: None,
            error: None,
            code: None,
        }
    }

    pub fn failure(code: impl Into<String>, message: impl Into<String>) -> Self {
        BackendOutcome {
            v: BACKEND_PROTOCOL_VERSION,
            ok: false,
            session_id: None,
            text: None,
            structured: None,
            turns: 0,
            steps: 0,
            usage: None,
            error: Some(message.into()),
            code: Some(code.into()),
        }
    }

    pub fn with_structured(mut self, value: Value) -> Self {
        self.structured = Some(value);
        self
    }

    /// Attach the token usage the worker folded from its child log.
    pub fn with_usage(mut self, usage: Usage) -> Self {
        self.usage = Some(usage);
        self
    }

    /// Parse one response line. A version we do not speak is refused, not coerced.
    pub fn parse_line(line: &str) -> Result<BackendOutcome> {
        let outcome: BackendOutcome = serde_json::from_str(line).map_err(|e| {
            Error::new(
                ErrorKind::Json,
                format!("subagent backend: decode response: {e}"),
            )
        })?;
        if outcome.v != BACKEND_PROTOCOL_VERSION {
            return Err(Error::new(
                ErrorKind::UnsupportedVersion,
                format!(
                    "subagent backend: worker speaks protocol {} but this build speaks {}",
                    outcome.v, BACKEND_PROTOCOL_VERSION
                ),
            ));
        }
        Ok(outcome)
    }

    /// Turn a failed outcome into the error the caller should surface.
    pub fn into_result(self) -> Result<ChildRun> {
        if self.ok {
            Ok(ChildRun {
                id: self.session_id.unwrap_or_default(),
                mode: Mode::OneShot,
                text: self.text.unwrap_or_default(),
                structured: self.structured,
                turns: self.turns,
                steps: self.steps,
                usage: self.usage.unwrap_or_default(),
                ..ChildRun::default()
            })
        } else {
            Err(Error::new(
                ErrorKind::Refused,
                self.error.unwrap_or_else(|| {
                    "subagent backend: the worker reported a failure".to_string()
                }),
            ))
        }
    }
}

/// One place a child can run.
pub trait Backend: Send + Sync {
    /// A short name for logs and tests.
    fn name(&self) -> &str;
    /// Whether a `run` request may carry `childId` and this backend will use
    /// that exact id. A backend that returns a different id after being handed
    /// one fails the delegation instead of silently creating a second identity.
    fn preallocates_child_id(&self) -> bool {
        false
    }
    /// Whether a `run` request may carry `inherit: "fork"` and this backend
    /// knows how to start the child from a copy of the parent's completed
    /// turns. A backend that says no is refused before any request is sent
    /// (fail closed) instead of silently forgetting the parent history.
    fn forks_parent_history(&self) -> bool {
        false
    }
    /// Send one request and wait for one outcome.
    fn call(&self, request: &BackendRequest) -> Result<BackendOutcome>;
}

/// A backend that spawns `program args...`, writes one request line to its
/// stdin, and reads one response line from its stdout. stderr is inherited so a
/// worker's diagnostics reach the operator instead of vanishing.
pub struct ProcessBackend {
    program: PathBuf,
    args: Vec<String>,
    timeout: Duration,
}

impl ProcessBackend {
    pub fn new(program: impl Into<PathBuf>, args: Vec<String>) -> Self {
        ProcessBackend {
            program: program.into(),
            args,
            timeout: DEFAULT_BACKEND_TIMEOUT,
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

impl Backend for ProcessBackend {
    fn name(&self) -> &str {
        "process"
    }

    fn preallocates_child_id(&self) -> bool {
        true
    }

    /// The shipped worker (`h-agent subagent worker`) opens the parent log in
    /// `dataDir` and forks it itself; see `run_worker` in `subagent_cmd.rs`.
    fn forks_parent_history(&self) -> bool {
        true
    }

    fn call(&self, request: &BackendRequest) -> Result<BackendOutcome> {
        let deadline = Instant::now() + self.timeout;
        let mut child = Command::new(&self.program)
            .args(&self.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| {
                Error::new(
                    ErrorKind::Io,
                    format!(
                        "subagent backend: cannot spawn {}: {e}",
                        self.program.display()
                    ),
                )
            })?;

        let line = request.to_line()?;
        {
            let stdin = child.stdin.as_mut().ok_or_else(|| {
                Error::new(ErrorKind::Io, "subagent backend: worker has no stdin")
            })?;
            stdin.write_all(line.as_bytes()).map_err(|e| {
                Error::new(
                    ErrorKind::Io,
                    format!("subagent backend: write request: {e}"),
                )
            })?;
        }
        // Close stdin so a worker that reads to EOF is not left waiting.
        drop(child.stdin.take());

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error::new(ErrorKind::Io, "subagent backend: worker has no stdout"))?;

        // Read on a thread so the timeout does not depend on the worker exiting.
        let (tx, rx) = mpsc::channel();
        let reader = match std::thread::Builder::new()
            .name("subagent-reader".to_string())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut buf = String::new();
                let read = reader.read_line(&mut buf);
                let _ = tx.send((read, buf));
            }) {
            Ok(reader) => reader,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Error::new(
                    ErrorKind::Io,
                    format!("subagent backend: cannot start reader thread: {error}"),
                ));
            }
        };

        let (outcome, join_reader) = match rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            Ok((read, buf)) => (
                (|| {
                    let n = read.map_err(|e| {
                        Error::new(
                            ErrorKind::Io,
                            format!("subagent backend: read response: {e}"),
                        )
                    })?;
                    if n == 0 {
                        return Err(Error::new(
                            ErrorKind::Io,
                            "subagent backend: the worker closed its output without a response line",
                        ));
                    }
                    BackendOutcome::parse_line(buf.trim_end())
                })(),
                true,
            ),
            Err(_) => {
                let _ = child.kill();
                (
                    Err(Error::new(
                        ErrorKind::Refused,
                        format!(
                            "subagent backend: the worker did not answer within {}s",
                            self.timeout.as_secs()
                        ),
                    )),
                    false,
                )
            }
        };

        if !join_reader {
            // The timeout branch already killed the child. Reap with a bounded
            // grace instead of blocking forever on an unresponsive process.
            let _ = wait_until_exit(&mut child, Instant::now() + Duration::from_secs(1));
            return outcome;
        }
        match wait_until_exit(&mut child, deadline) {
            Ok(Some(_)) => {
                let _ = reader.join();
                outcome
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = wait_until_exit(&mut child, Instant::now() + Duration::from_secs(1));
                Err(Error::new(
                    ErrorKind::Refused,
                    format!(
                        "subagent backend: the worker answered but did not exit within {}s",
                        self.timeout.as_secs()
                    ),
                ))
            }
            Err(error) => {
                let _ = child.kill();
                let _ = wait_until_exit(&mut child, Instant::now() + Duration::from_secs(1));
                Err(Error::new(
                    ErrorKind::Io,
                    format!("subagent backend: wait for the worker: {error}"),
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_round_trips_through_one_line() {
        let req = BackendRequest::run("do it", Mode::Continuable, "/w")
            .with_model("m")
            .with_system("sys")
            .with_schema(serde_json::json!({"type": "object"}))
            .with_child_id("20260101-000000-deadbeef")
            .with_data_dir("/data")
            .with_parent("parent-1")
            .with_label("worker")
            .with_inherit("fork");
        let line = req.to_line().unwrap();
        assert!(line.ends_with('\n'));
        let back: BackendRequest = serde_json::from_str(line.trim_end()).unwrap();
        assert_eq!(back, req);
        assert_eq!(back.op, "run");
        assert_eq!(back.mode.as_deref(), Some("continuable"));
        assert_eq!(back.child_id.as_deref(), Some("20260101-000000-deadbeef"));
        assert_eq!(back.data_dir.as_deref(), Some("/data"));
        assert_eq!(back.parent.as_deref(), Some("parent-1"));
        assert_eq!(back.inherit.as_deref(), Some("fork"));
        // An older worker ignores the extra field and still parses the request.
        let old: BackendRequest =
            serde_json::from_str(r#"{"v":1,"op":"run","prompt":"hi","mode":"one-shot"}"#).unwrap();
        assert!(old.child_id.is_none());
        assert!(old.data_dir.is_none());
        assert!(old.inherit.is_none());
    }

    #[test]
    fn a_resume_request_names_the_child() {
        let req = BackendRequest::resume("abc-123", "more");
        assert_eq!(req.op, "resume");
        assert_eq!(req.child.as_deref(), Some("abc-123"));
        assert!(req.workspace.is_none());
    }

    #[test]
    fn a_success_outcome_parses_into_a_child_run() {
        let line = r#"{"v":1,"ok":true,"sessionId":"s1","text":"hi","structured":{"a":1},"turns":2,"steps":3}"#;
        let out = BackendOutcome::parse_line(line).unwrap();
        assert!(out.ok);
        let run = out.into_result().unwrap();
        assert_eq!(run.id, "s1");
        assert_eq!(run.text, "hi");
        assert_eq!(run.turns, 2);
        assert_eq!(run.steps, 3);
        assert!(run.structured.is_some());
    }

    #[test]
    fn usage_round_trips_through_the_backend_response_and_stays_optional() {
        let usage = Usage {
            input_tokens: 120,
            output_tokens: 45,
            cache_read_tokens: 30,
            cache_write_tokens: 7,
        };
        let outcome = BackendOutcome::success("s1", "hi", 1, 2).with_usage(usage.clone());
        let line = serde_json::to_string(&outcome).unwrap();
        let parsed = BackendOutcome::parse_line(&line).unwrap();
        assert_eq!(parsed.usage.as_ref(), Some(&usage));
        let run = parsed.into_result().unwrap();
        assert_eq!(run.usage, usage);

        let old = r#"{"v":1,"ok":true,"sessionId":"s2","text":"old","turns":1,"steps":1}"#;
        let parsed = BackendOutcome::parse_line(old).unwrap();
        assert!(parsed.usage.is_none());
        let run = parsed.into_result().unwrap();
        assert!(
            run.usage.is_empty(),
            "an older worker reports zero usage, not a parse error"
        );
    }

    #[test]
    fn a_failure_outcome_becomes_an_error_not_a_panic() {
        let line = r#"{"v":1,"ok":false,"error":"boom","code":"bad"}"#;
        let out = BackendOutcome::parse_line(line).unwrap();
        let err = out.into_result().unwrap_err();
        assert!(err.message().contains("boom"));
    }

    #[test]
    fn a_foreign_protocol_version_is_refused() {
        let line = r#"{"v":2,"ok":true,"text":"hi"}"#;
        let err = BackendOutcome::parse_line(line).unwrap_err();
        assert!(err.message().contains("protocol 2"));
    }

    #[cfg(windows)]
    fn canned(program: &mut Command, body: &str) {
        // Write the body to a temp file and `type` it: ignores stdin, prints one
        // line, exits — a minimal stand-in for a worker's response.
        let mut path = std::env::temp_dir();
        path.push(format!("agent-backend-test-{}.json", std::process::id()));
        std::fs::write(&path, body).unwrap();
        program.args(["/c", "type"]).arg(&path);
    }

    #[cfg(unix)]
    fn canned(program: &mut Command, body: &str) {
        use std::io::Write as _;
        let mut path = std::env::temp_dir();
        path.push(format!("agent-backend-test-{}.json", std::process::id()));
        let mut f = std::fs::File::create(&path).unwrap();
        f.write_all(body.as_bytes()).unwrap();
        drop(f);
        program.args(["-c", &format!("cat {}", path.display())]);
    }

    #[cfg(windows)]
    fn shell() -> &'static str {
        "cmd"
    }
    #[cfg(unix)]
    fn shell() -> &'static str {
        "sh"
    }

    #[test]
    fn process_backend_spawns_reads_and_parses_a_response() {
        let body = r#"{"v":1,"ok":true,"sessionId":"spawned","text":"from a process","turns":1,"steps":1}"#;
        // Build a ProcessBackend whose program is the shell and whose args `type`
        // a canned file. We cannot pass a closure, so we inline the shell args.
        let mut cmd = Command::new(shell());
        canned(&mut cmd, body);
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let backend = ProcessBackend::new(shell(), args);
        assert!(backend.preallocates_child_id());
        assert!(backend.forks_parent_history());
        let out = backend
            .call(&BackendRequest::run("hi", Mode::OneShot, "/w"))
            .unwrap();
        assert!(out.ok);
        assert_eq!(out.session_id.as_deref(), Some("spawned"));
    }

    #[cfg(windows)]
    fn holding_worker() -> (&'static str, Vec<String>) {
        (
            "cmd",
            vec![
                "/C".to_string(),
                "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe \
                 -NoProfile -Command \"Start-Sleep -Seconds 4\" & exit"
                    .to_string(),
            ],
        )
    }

    #[cfg(unix)]
    fn holding_worker() -> (&'static str, Vec<String>) {
        ("sh", vec!["-c".to_string(), "sleep 4 & wait".to_string()])
    }

    #[test]
    fn a_timeout_returns_even_when_a_descendant_holds_stdout() {
        use std::time::Instant;

        let (program, args) = holding_worker();
        let backend = ProcessBackend::new(program, args).with_timeout(Duration::from_millis(100));
        let started = Instant::now();
        let error = backend
            .call(&BackendRequest::run("hi", Mode::OneShot, "/w"))
            .expect_err("a worker that never answers must time out");
        assert!(
            error.message().contains("did not answer"),
            "{}",
            error.message()
        );
        // The direct child is killed, but the shell's child still holds the
        // stdout pipe. Joining the reader would wait for it; the timeout must
        // not.
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "the timeout waited {:?}",
            started.elapsed()
        );
    }

    #[cfg(windows)]
    fn answering_then_hanging_worker() -> (&'static str, Vec<String>) {
        (
            "cmd",
            vec![
                "/C".to_string(),
                "echo {\"v\":1,\"ok\":true,\"sessionId\":\"late\",\"text\":\"hi\",\"turns\":1,\"steps\":1} & ping -n 6 127.0.0.1 >nul"
                    .to_string(),
            ],
        )
    }

    #[cfg(unix)]
    fn answering_then_hanging_worker() -> (&'static str, Vec<String>) {
        (
            "sh",
            vec![
                "-c".to_string(),
                "printf '%s\\n' '{\"v\":1,\"ok\":true,\"sessionId\":\"late\",\"text\":\"hi\",\"turns\":1,\"steps\":1}'; sleep 5"
                    .to_string(),
            ],
        )
    }

    #[test]
    fn answering_without_exiting_still_times_out() {
        use std::time::Instant;

        let (program, args) = answering_then_hanging_worker();
        let backend = ProcessBackend::new(program, args).with_timeout(Duration::from_millis(1200));
        let started = Instant::now();
        let error = backend
            .call(&BackendRequest::run("hi", Mode::OneShot, "/w"))
            .expect_err("a worker that answers and then hangs must time out");
        assert!(
            error.message().contains("did not exit"),
            "{}",
            error.message()
        );
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "the wait after the response was unbounded: {:?}",
            started.elapsed()
        );
    }
}
