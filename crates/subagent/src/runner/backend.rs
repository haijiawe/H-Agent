//! A second place a child can run.
//!
//! Until now every child ran inside this process: `Runner` opened a child log,
//! built a set of tools and drove a fresh `h_agent_agent::Agent`. That is the
//! simple case and it stays the default. This module names the *seam* that lets
//! a child run somewhere else — another process on this machine, started by us,
//! speaking one JSON object per line over stdio.
//!
//! Protocol v2 adds an `initialize` handshake, request ids, `cancel` and
//! `shutdown`, structured stop reasons, and safe diagnostics. Protocol v1
//! workers (one request line in, one response line out, then exit) remain
//! supported through [`ProcessBackend::with_protocol`] and the wire types stay
//! readable in both versions.
//!
//! The wire is deliberately boring: one JSON object per line in both
//! directions. A worker that says anything other than JSON lines is a bug, and
//! we fail loudly rather than guess.

use crate::child::{ChildRun, Usage};
use crate::descriptor::Mode;
use h_agent_agent::Cancel;
use h_agent_core::{Error, ErrorKind, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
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

/// The legacy one-line wire. Kept for workers built before handshakes existed.
pub const BACKEND_PROTOCOL_V1: u32 = 1;
/// The current wire: initialize, id-correlated run/cancel/shutdown, safe
/// diagnostics and structured stop reasons.
pub const BACKEND_PROTOCOL_VERSION: u32 = 2;

/// How long we wait for a spawned worker to answer one request before giving up.
pub const DEFAULT_BACKEND_TIMEOUT: Duration = Duration::from_secs(600);
/// How long a cancelled run gets to settle and reap its child before we
/// escalate to terminating the worker process.
pub const CANCEL_GRACE: Duration = Duration::from_secs(5);
/// Grace period for a worker to exit after a clean `shutdown` request.
const SHUTDOWN_GRACE: Duration = Duration::from_millis(1500);
/// Grace period after EOF on stdin before a POSIX terminate signal is sent.
const EOF_GRACE: Duration = Duration::from_millis(300);
/// Grace period between terminate and forced kill.
const TERM_GRACE: Duration = Duration::from_millis(500);

static NEXT_REQUEST_ID: AtomicU64 = AtomicU64::new(1);

fn next_id(prefix: &str) -> String {
    format!(
        "{prefix}-{}-{}",
        std::process::id(),
        NEXT_REQUEST_ID.fetch_add(1, Ordering::Relaxed)
    )
}

/// Client side of the initialize handshake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackendHandshake {
    /// Protocol versions the caller speaks, newest first.
    pub protocols: Vec<u32>,
    /// Capabilities the caller promises to honour.
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<BackendClientInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackendClientInfo {
    pub name: String,
    pub version: String,
}

/// Structured stop reason. A failed call still settles as data; callers can
/// tell cancellation from a deadline, a limit, or a provider error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StopReason {
    Completed,
    Cancelled,
    Timeout,
    Limit,
    Error,
    Refused,
    Aborted,
}

impl StopReason {
    pub fn as_str(self) -> &'static str {
        match self {
            StopReason::Completed => "completed",
            StopReason::Cancelled => "cancelled",
            StopReason::Timeout => "timeout",
            StopReason::Limit => "limit",
            StopReason::Error => "error",
            StopReason::Refused => "refused",
            StopReason::Aborted => "aborted",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim() {
            "completed" => Some(StopReason::Completed),
            "cancelled" | "canceled" => Some(StopReason::Cancelled),
            "timeout" | "timed-out" => Some(StopReason::Timeout),
            "limit" | "max-tokens" => Some(StopReason::Limit),
            "error" => Some(StopReason::Error),
            "refused" => Some(StopReason::Refused),
            "aborted" => Some(StopReason::Aborted),
            _ => None,
        }
    }
}

/// A diagnostic safe to copy into a parent transcript: fixed stage and
/// category only, never stderr, paths, prompts, environment or credentials.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SafeDiagnostic {
    /// Lifecycle stage: `initialize`, `run`, `resume`, `cancel`, `shutdown` or
    /// `process`.
    pub stage: String,
    /// Fixed category: `limit`, `access-policy`, `service`, `transport`,
    /// `product-error`, `invalid-result`, `process`, `cancelled` or `unknown`.
    pub category: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "httpStatusCode"
    )]
    pub http_status: Option<u16>,
}

impl SafeDiagnostic {
    pub fn new(stage: impl Into<String>, category: impl Into<String>) -> Self {
        SafeDiagnostic {
            stage: stage.into(),
            category: category.into(),
            http_status: None,
        }
    }

    pub fn message(&self) -> String {
        let mut text = format!(
            "subagent backend: {} failed ({})",
            self.stage, self.category
        );
        if let Some(status) = self.http_status {
            text.push_str(&format!(" [http {status}]"));
        }
        text
    }
}

/// One request to a backend. `op` is `"initialize"`, `"run"`, `"resume"`,
/// `"cancel"` or `"shutdown"`; protocol v1 workers only ever see `run`/`resume`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackendRequest {
    pub v: u32,
    pub op: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default)]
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
    /// Protocol v2: initialize payload on the first request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handshake: Option<BackendHandshake>,
    /// Protocol v2 cancel: the request id whose run should stop.
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "targetId")]
    pub target_id: Option<String>,
}

impl BackendRequest {
    fn blank(op: &str) -> Self {
        BackendRequest {
            v: BACKEND_PROTOCOL_VERSION,
            op: op.to_string(),
            id: None,
            prompt: String::new(),
            system: None,
            model: None,
            workspace: None,
            schema: None,
            child: None,
            mode: None,
            label: None,
            child_id: None,
            data_dir: None,
            parent: None,
            inherit: None,
            handshake: None,
            target_id: None,
        }
    }

    /// A request to start a fresh child.
    pub fn run(prompt: impl Into<String>, mode: Mode, workspace: impl Into<String>) -> Self {
        BackendRequest {
            op: "run".to_string(),
            prompt: prompt.into(),
            workspace: Some(workspace.into()),
            mode: Some(mode.as_str().to_string()),
            ..BackendRequest::blank("run")
        }
    }

    /// A request to append a turn to an existing child.
    pub fn resume(child: impl Into<String>, prompt: impl Into<String>) -> Self {
        BackendRequest {
            op: "resume".to_string(),
            prompt: prompt.into(),
            child: Some(child.into()),
            ..BackendRequest::blank("resume")
        }
    }

    /// Protocol v2 handshake request. The first line on a v2 worker's stdin.
    pub fn initialize(id: impl Into<String>) -> Self {
        BackendRequest {
            id: Some(id.into()),
            handshake: Some(BackendHandshake {
                protocols: vec![BACKEND_PROTOCOL_VERSION, BACKEND_PROTOCOL_V1],
                capabilities: vec![
                    "cancel".to_string(),
                    "shutdown".to_string(),
                    "id-correlation".to_string(),
                ],
                client: Some(BackendClientInfo {
                    name: "h-agent".to_string(),
                    version: env!("CARGO_PKG_VERSION").to_string(),
                }),
            }),
            ..BackendRequest::blank("initialize")
        }
    }

    /// Protocol v2 cancel request naming the run request id to stop.
    pub fn cancel(id: impl Into<String>, target_id: impl Into<String>) -> Self {
        BackendRequest {
            id: Some(id.into()),
            target_id: Some(target_id.into()),
            ..BackendRequest::blank("cancel")
        }
    }

    /// Protocol v2 graceful shutdown request.
    pub fn shutdown(id: impl Into<String>) -> Self {
        BackendRequest {
            id: Some(id.into()),
            ..BackendRequest::blank("shutdown")
        }
    }

    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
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

/// What a worker answers. `ok:false` carries `error`/`code` (v1) or a safe
/// `diagnostic` (v2) and no result; a worker that reports a failed child is
/// *data*, not a transport error.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackendOutcome {
    pub v: u32,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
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
    /// Protocol v2 structured stop reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<StopReason>,
    /// Protocol v2 safe failure diagnostic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<SafeDiagnostic>,
    /// Protocol v2 handshake acknowledgement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// Protocol v2 cancel acknowledgement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted: Option<bool>,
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
            op: None,
            id: None,
            session_id: Some(session_id.into()),
            text: Some(text.into()),
            structured: None,
            turns,
            steps,
            usage: None,
            error: None,
            code: None,
            stop_reason: Some(StopReason::Completed),
            diagnostic: None,
            capabilities: None,
            pid: None,
            accepted: None,
        }
    }

    pub fn failure(code: impl Into<String>, message: impl Into<String>) -> Self {
        BackendOutcome {
            v: BACKEND_PROTOCOL_VERSION,
            ok: false,
            op: None,
            id: None,
            session_id: None,
            text: None,
            structured: None,
            turns: 0,
            steps: 0,
            usage: None,
            error: Some(message.into()),
            code: Some(code.into()),
            stop_reason: Some(StopReason::Error),
            diagnostic: None,
            capabilities: None,
            pid: None,
            accepted: None,
        }
    }

    /// A protocol v2 failure that carries only fixed, safe fields.
    pub fn failure_safe(
        stage: impl Into<String>,
        category: impl Into<String>,
        stop_reason: StopReason,
    ) -> Self {
        BackendOutcome {
            v: BACKEND_PROTOCOL_VERSION,
            ok: false,
            op: None,
            id: None,
            session_id: None,
            text: None,
            structured: None,
            turns: 0,
            steps: 0,
            usage: None,
            error: None,
            code: None,
            stop_reason: Some(stop_reason),
            diagnostic: Some(SafeDiagnostic::new(stage, category)),
            capabilities: None,
            pid: None,
            accepted: None,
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

    pub fn with_op(mut self, op: impl Into<String>) -> Self {
        self.op = Some(op.into());
        self
    }

    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    pub fn with_stop_reason(mut self, reason: StopReason) -> Self {
        self.stop_reason = Some(reason);
        self
    }

    pub fn with_diagnostic(mut self, stage: &str, category: &str) -> Self {
        self.diagnostic = Some(SafeDiagnostic::new(stage, category));
        self
    }

    /// Handshake acknowledgement with the capabilities this worker offers.
    pub fn ready(id: Option<String>, pid: Option<u32>) -> Self {
        BackendOutcome {
            v: BACKEND_PROTOCOL_VERSION,
            ok: true,
            op: Some("initialize".to_string()),
            id,
            session_id: None,
            text: None,
            structured: None,
            turns: 0,
            steps: 0,
            usage: None,
            error: None,
            code: None,
            stop_reason: Some(StopReason::Completed),
            diagnostic: None,
            capabilities: Some(vec![
                "run".to_string(),
                "resume".to_string(),
                "cancel".to_string(),
                "shutdown".to_string(),
                "graceful-shutdown".to_string(),
                "id-correlation".to_string(),
            ]),
            pid,
            accepted: None,
        }
    }

    /// Acknowledgement for a cancel request.
    pub fn cancel_ack(id: Option<String>, accepted: bool) -> Self {
        BackendOutcome {
            v: BACKEND_PROTOCOL_VERSION,
            ok: true,
            op: Some("cancel".to_string()),
            id,
            session_id: None,
            text: None,
            structured: None,
            turns: 0,
            steps: 0,
            usage: None,
            error: None,
            code: None,
            stop_reason: Some(StopReason::Completed),
            diagnostic: None,
            capabilities: None,
            pid: None,
            accepted: Some(accepted),
        }
    }

    /// Acknowledgement for a shutdown request.
    pub fn shutdown_ack(id: Option<String>) -> Self {
        BackendOutcome {
            v: BACKEND_PROTOCOL_VERSION,
            ok: true,
            op: Some("shutdown".to_string()),
            id,
            session_id: None,
            text: None,
            structured: None,
            turns: 0,
            steps: 0,
            usage: None,
            error: None,
            code: None,
            stop_reason: Some(StopReason::Completed),
            diagnostic: None,
            capabilities: None,
            pid: None,
            accepted: None,
        }
    }

    /// Parse one response line. Versions 1 and 2 are understood; anything else
    /// is refused, not coerced.
    pub fn parse_line(line: &str) -> Result<BackendOutcome> {
        let outcome: BackendOutcome = serde_json::from_str(line).map_err(|e| {
            Error::new(
                ErrorKind::Json,
                format!("subagent backend: decode response: {e}"),
            )
        })?;
        if outcome.v != BACKEND_PROTOCOL_V1 && outcome.v != BACKEND_PROTOCOL_VERSION {
            return Err(Error::new(
                ErrorKind::UnsupportedVersion,
                format!(
                    "subagent backend: worker speaks protocol {} but this build speaks {} and {}",
                    outcome.v, BACKEND_PROTOCOL_VERSION, BACKEND_PROTOCOL_V1
                ),
            ));
        }
        Ok(outcome)
    }

    /// Turn a failed outcome into the error the caller should surface. A
    /// cancelled outcome becomes the shared cancellation sentinel so callers
    /// can tell "stopped" from "failed".
    pub fn into_result(self) -> Result<ChildRun> {
        if self.ok {
            return Ok(ChildRun {
                id: self.session_id.unwrap_or_default(),
                mode: Mode::OneShot,
                text: self.text.unwrap_or_default(),
                structured: self.structured,
                turns: self.turns,
                steps: self.steps,
                usage: self.usage.unwrap_or_default(),
                cancelled: self.stop_reason == Some(StopReason::Cancelled),
                ..ChildRun::default()
            });
        }
        if self.stop_reason == Some(StopReason::Cancelled) {
            return Err(h_agent_agent::cancelled_error());
        }
        let message = self
            .error
            .or_else(|| self.diagnostic.as_ref().map(SafeDiagnostic::message))
            .unwrap_or_else(|| "subagent backend: the worker reported a failure".to_string());
        Err(Error::new(ErrorKind::Refused, message))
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
    /// Send one request while observing a cancellation token. Backends that
    /// can cancel in flight override this; the default keeps the simple
    /// synchronous contract for third-party backends.
    fn call_with_cancel(
        &self,
        request: &BackendRequest,
        cancel: &Cancel,
    ) -> Result<BackendOutcome> {
        let _ = cancel;
        self.call(request)
    }
}

/// Names that look like credentials are removed from a worker's inherited
/// environment. The worker reads its own configuration from its data
/// directory; it has no reason to inherit the operator's cloud keys.
pub fn is_sensitive_env_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    // Variables the process loader or shell genuinely needs stay.
    const SAFE: &[&str] = &[
        "PATH",
        "PATHEXT",
        "HOME",
        "USERPROFILE",
        "HOMEDRIVE",
        "HOMEPATH",
        "APPDATA",
        "LOCALAPPDATA",
        "PROGRAMDATA",
        "PROGRAMFILES",
        "PROGRAMFILES(X86)",
        "COMMONPROGRAMFILES",
        "SYSTEMROOT",
        "WINDIR",
        "COMSPEC",
        "TEMP",
        "TMP",
        "TMPDIR",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "TERM",
        "PWD",
        "SHELL",
        "USER",
        "LOGNAME",
        "OS",
        "NUMBER_OF_PROCESSORS",
        "PROCESSOR_ARCHITECTURE",
        "XDG_RUNTIME_DIR",
        "XDG_CONFIG_HOME",
    ];
    if SAFE.contains(&upper.as_str()) {
        return false;
    }
    const NEEDLES: &[&str] = &[
        "TOKEN",
        "SECRET",
        "PASSWORD",
        "PASSWD",
        "API_KEY",
        "APIKEY",
        "ACCESS_KEY",
        "PRIVATE_KEY",
        "CREDENTIAL",
        "AUTH",
        "COOKIE",
        "PASSPHRASE",
        "BEARER",
        "SESSION_KEY",
    ];
    NEEDLES.iter().any(|needle| upper.contains(needle))
}

/// Inherit the parent's environment minus anything credential-shaped.
pub fn scrub_environment(command: &mut Command) -> &mut Command {
    command.env_clear();
    for (key, value) in std::env::vars_os() {
        let name = key.to_string_lossy();
        if !is_sensitive_env_name(&name) {
            command.env(key, value);
        }
    }
    command
}

/// The v1 wire: spawn, write one line, close stdin, read one line, wait for the
/// worker to exit.
fn call_v1(
    program: &PathBuf,
    args: &[String],
    timeout: Duration,
    line: &str,
) -> Result<BackendOutcome> {
    let deadline = Instant::now() + timeout;
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    scrub_environment(&mut command);
    let mut child = command.spawn().map_err(|e| {
        Error::new(
            ErrorKind::Io,
            format!("subagent backend: cannot spawn {}: {e}", program.display()),
        )
    })?;
    {
        let stdin = child
            .stdin
            .as_mut()
            .ok_or_else(|| Error::new(ErrorKind::Io, "subagent backend: worker has no stdin"))?;
        stdin.write_all(line.as_bytes()).map_err(|e| {
            Error::new(
                ErrorKind::Io,
                format!("subagent backend: write request: {e}"),
            )
        })?;
    }
    drop(child.stdin.take());
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| Error::new(ErrorKind::Io, "subagent backend: worker has no stdout"))?;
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
    let outcome = match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok((read, buf)) => {
            let bytes = read.map_err(|e| {
                Error::new(
                    ErrorKind::Io,
                    format!("subagent backend: read response: {e}"),
                )
            })?;
            if bytes == 0 {
                Err(Error::new(
                    ErrorKind::Io,
                    "subagent backend: the worker closed its output without a response line",
                ))
            } else {
                BackendOutcome::parse_line(buf.trim_end())
            }
        }
        Err(_) => {
            let _ = child.kill();
            let _ = wait_until_exit(&mut child, Instant::now() + Duration::from_secs(1));
            return Err(Error::new(
                ErrorKind::Refused,
                format!(
                    "subagent backend: the worker did not answer within {}s",
                    timeout.as_secs()
                ),
            ));
        }
    };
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
                    timeout.as_secs()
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

/// A backend that spawns `program args...` and speaks the newline-delimited
/// JSON protocol over stdio. Protocol 2 (the default) learns the worker's
/// capabilities with `initialize`, correlates responses by `id`, forwards
/// cancellation, and asks for a graceful `shutdown`. Protocol 1 is the legacy
/// one-line mode for older workers.
pub struct ProcessBackend {
    program: PathBuf,
    args: Vec<String>,
    timeout: Duration,
    protocol: u32,
}

impl ProcessBackend {
    pub fn new(program: impl Into<PathBuf>, args: Vec<String>) -> Self {
        ProcessBackend {
            program: program.into(),
            args,
            timeout: DEFAULT_BACKEND_TIMEOUT,
            protocol: BACKEND_PROTOCOL_VERSION,
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Choose the wire version. Only 1 and 2 are defined; any other value falls
    /// back to the current protocol rather than silently speaking a dialect.
    pub fn with_protocol(mut self, protocol: u32) -> Self {
        self.protocol = if protocol == BACKEND_PROTOCOL_V1 {
            BACKEND_PROTOCOL_V1
        } else {
            BACKEND_PROTOCOL_VERSION
        };
        self
    }

    /// Talk the legacy one-line protocol to an older worker.
    pub fn with_legacy_v1(self) -> Self {
        self.with_protocol(BACKEND_PROTOCOL_V1)
    }

    fn spawn(&self) -> Result<Child> {
        let mut command = Command::new(&self.program);
        command
            .args(&self.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        scrub_environment(&mut command);
        command.spawn().map_err(|e| {
            Error::new(
                ErrorKind::Io,
                format!(
                    "subagent backend: cannot spawn {}: {e}",
                    self.program.display()
                ),
            )
        })
    }
}

enum LineEvent {
    Line(String),
    Closed,
    Failed(String),
}

fn write_line(stdin: &mut impl Write, request: &BackendRequest) -> Result<()> {
    let line = request.to_line()?;
    stdin.write_all(line.as_bytes()).map_err(|e| {
        Error::new(
            ErrorKind::Io,
            format!("subagent backend: write request: {e}"),
        )
    })?;
    stdin.flush().map_err(|e| {
        Error::new(
            ErrorKind::Io,
            format!("subagent backend: flush request: {e}"),
        )
    })
}

fn send_posix_signal(child: &Child, signal: &str) -> bool {
    #[cfg(unix)]
    {
        Command::new("kill")
            .arg(signal)
            .arg(child.id().to_string())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        let _ = (child, signal);
        false
    }
}

/// Close stdin, try a graceful signal, then force-kill. Returns true when the
/// process was reaped.
fn terminate_and_reap(child: &mut Child, stdin: Option<std::process::ChildStdin>) -> bool {
    drop(stdin);
    if matches!(
        wait_until_exit(child, Instant::now() + EOF_GRACE),
        Ok(Some(_))
    ) {
        return true;
    }
    if send_posix_signal(child, "-TERM")
        && matches!(
            wait_until_exit(child, Instant::now() + TERM_GRACE),
            Ok(Some(_))
        )
    {
        return true;
    }
    let _ = child.kill();
    matches!(
        wait_until_exit(child, Instant::now() + Duration::from_secs(1)),
        Ok(Some(_))
    )
}

fn cleanup_after_outcome(child: &mut Child, mut stdin: Option<std::process::ChildStdin>) -> bool {
    if let Some(pipe) = stdin.as_mut() {
        let shutdown = BackendRequest::shutdown(next_id("shutdown"));
        let _ = write_line(pipe, &shutdown);
    }
    // Closing stdin gives a well-behaved worker EOF as a second shutdown hint.
    drop(stdin.take());
    if matches!(
        wait_until_exit(child, Instant::now() + SHUTDOWN_GRACE),
        Ok(Some(_))
    ) {
        return true;
    }
    send_posix_signal(child, "-TERM");
    if matches!(
        wait_until_exit(child, Instant::now() + TERM_GRACE),
        Ok(Some(_))
    ) {
        return true;
    }
    let _ = child.kill();
    matches!(
        wait_until_exit(child, Instant::now() + Duration::from_secs(1)),
        Ok(Some(_))
    )
}

impl ProcessBackend {
    fn call_v2(&self, request: &BackendRequest, cancel: &Cancel) -> Result<BackendOutcome> {
        let deadline = Instant::now() + self.timeout;
        let mut child = self.spawn()?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| Error::new(ErrorKind::Io, "subagent backend: worker has no stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error::new(ErrorKind::Io, "subagent backend: worker has no stdout"))?;

        let (line_tx, line_rx) = mpsc::channel::<LineEvent>();
        if let Err(error) = std::thread::Builder::new()
            .name("subagent-v2-reader".to_string())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                loop {
                    let mut line = String::new();
                    match reader.read_line(&mut line) {
                        Ok(0) => {
                            let _ = line_tx.send(LineEvent::Closed);
                            break;
                        }
                        Ok(_) => {
                            if line_tx.send(LineEvent::Line(line)).is_err() {
                                break;
                            }
                        }
                        Err(err) => {
                            let _ = line_tx.send(LineEvent::Failed(err.to_string()));
                            break;
                        }
                    }
                }
            })
        {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error::new(
                ErrorKind::Io,
                format!("subagent backend: cannot start reader thread: {error}"),
            ));
        }

        // 1. Handshake. No child work starts until the worker says it speaks
        // the protocol and offers cancellation.
        let init_id = next_id("init");
        let init = BackendRequest::initialize(init_id.clone());
        write_line(&mut stdin, &init)?;
        let ack = match wait_for_response(&line_rx, &init_id, deadline) {
            Ok(ack) => ack,
            Err(err) => {
                terminate_and_reap(&mut child, Some(stdin));
                return Err(err);
            }
        };
        if !ack.ok {
            terminate_and_reap(&mut child, Some(stdin));
            return Err(ack.into_result().expect_err("not ok"));
        }
        let capabilities = ack.capabilities.unwrap_or_default();
        let supports_cancel = capabilities.iter().any(|cap| cap == "cancel");
        let supports_run = capabilities.iter().any(|cap| cap == "run");
        if !supports_run || !supports_cancel {
            terminate_and_reap(&mut child, Some(stdin));
            return Err(Error::new(
                ErrorKind::UnsupportedVersion,
                "subagent backend: worker handshake lacks the run or cancel capability",
            ));
        }

        // 2. Run, watching the caller's cancellation token while we wait.
        let run_id = next_id("run");
        let mut run_request = request.clone();
        run_request.v = BACKEND_PROTOCOL_VERSION;
        run_request.id = Some(run_id.clone());
        write_line(&mut stdin, &run_request)?;

        let mut cancel_sent = false;
        let mut cancel_id: Option<String> = None;
        let mut cancel_deadline: Option<Instant> = None;
        let mut response: Option<BackendOutcome> = None;
        let mut forced: Option<Error> = None;
        loop {
            if cancel.is_cancelled() && !cancel_sent {
                let id = next_id("cancel");
                let cancel_request = BackendRequest::cancel(id.clone(), run_id.clone());
                let _ = write_line(&mut stdin, &cancel_request);
                cancel_id = Some(id);
                cancel_sent = true;
                cancel_deadline = Some(Instant::now() + CANCEL_GRACE);
            }
            let now = Instant::now();
            if now >= deadline {
                forced = Some(Error::new(
                    ErrorKind::Refused,
                    format!(
                        "subagent backend: the worker did not answer within {}s",
                        self.timeout.as_secs()
                    ),
                ));
                break;
            }
            if let Some(limit) = cancel_deadline {
                if now >= limit {
                    forced = Some(Error::new(
                        ErrorKind::Refused,
                        "subagent backend: cancellation did not settle within the grace period",
                    ));
                    break;
                }
            }
            let wait = Duration::from_millis(20).min(deadline.saturating_duration_since(now));
            match line_rx.recv_timeout(wait) {
                Ok(LineEvent::Line(line)) => {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let message = match serde_json::from_str::<BackendOutcome>(trimmed) {
                        Ok(message) => message,
                        Err(err) => {
                            forced = Some(Error::new(
                                ErrorKind::Json,
                                format!("subagent backend: decode response: {err}"),
                            ));
                            break;
                        }
                    };
                    if message.v != BACKEND_PROTOCOL_VERSION {
                        forced = Some(Error::new(
                            ErrorKind::UnsupportedVersion,
                            format!(
                                "subagent backend: worker answered with protocol {}",
                                message.v
                            ),
                        ));
                        break;
                    }
                    if cancel_id.is_some() && message.id == cancel_id {
                        continue;
                    }
                    if message.id.as_deref() == Some(run_id.as_str()) {
                        response = Some(message);
                        break;
                    }
                    // Unknown/unsolicited message: ignore a stale id from a
                    // custom worker, but never treat it as the run result.
                }
                Ok(LineEvent::Closed) => {
                    forced = Some(Error::new(
                        ErrorKind::Io,
                        "subagent backend: the worker closed its output without a response line",
                    ));
                    break;
                }
                Ok(LineEvent::Failed(message)) => {
                    forced = Some(Error::new(
                        ErrorKind::Io,
                        format!("subagent backend: read response: {message}"),
                    ));
                    break;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    forced = Some(Error::new(
                        ErrorKind::Io,
                        "subagent backend: the worker closed its output without a response line",
                    ));
                    break;
                }
            }
        }

        if let Some(error) = forced {
            // The run did not settle. Send cancel when we have not already,
            // close stdin, and reap with a bounded escalation.
            if !cancel_sent {
                let id = next_id("cancel");
                let cancel_request = BackendRequest::cancel(id, run_id.clone());
                let _ = write_line(&mut stdin, &cancel_request);
            }
            let _ = write_line(&mut stdin, &BackendRequest::shutdown(next_id("shutdown")));
            let reaped = terminate_and_reap(&mut child, Some(stdin));
            if !reaped {
                return Err(Error::new(
                    ErrorKind::Io,
                    "subagent backend: worker could not be reaped after cancellation",
                ));
            }
            return Err(error);
        }

        let mut outcome = response.expect("response or forced error");
        if outcome.id.is_none() {
            outcome.id = Some(run_id);
        }
        // 3. Clean shutdown: ask, wait, signal, kill, reap. A successful
        // outcome is not reported before the worker process is gone.
        let reaped = cleanup_after_outcome(&mut child, Some(stdin));
        if !reaped {
            return Err(Error::new(
                ErrorKind::Io,
                "subagent backend: worker could not be reaped after shutdown",
            ));
        }
        Ok(outcome)
    }
}

fn wait_for_response(
    rx: &mpsc::Receiver<LineEvent>,
    expected_id: &str,
    deadline: Instant,
) -> Result<BackendOutcome> {
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err(Error::new(
                ErrorKind::Refused,
                "subagent backend: worker did not complete the initialize handshake in time",
            ));
        }
        match rx
            .recv_timeout(Duration::from_millis(20).min(deadline.saturating_duration_since(now)))
        {
            Ok(LineEvent::Line(line)) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let message = BackendOutcome::parse_line(trimmed)?;
                if message.id.as_deref() == Some(expected_id) || message.id.is_none() {
                    return Ok(message);
                }
            }
            Ok(LineEvent::Closed) => {
                return Err(Error::new(
                    ErrorKind::Io,
                    "subagent backend: the worker closed its output during the handshake",
                ))
            }
            Ok(LineEvent::Failed(message)) => {
                return Err(Error::new(
                    ErrorKind::Io,
                    format!("subagent backend: read response: {message}"),
                ))
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(Error::new(
                    ErrorKind::Io,
                    "subagent backend: the worker closed its output during the handshake",
                ))
            }
        }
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
        self.call_with_cancel(request, &Cancel::default())
    }

    fn call_with_cancel(
        &self,
        request: &BackendRequest,
        cancel: &Cancel,
    ) -> Result<BackendOutcome> {
        if self.protocol == BACKEND_PROTOCOL_V1 {
            let mut legacy = request.clone();
            legacy.v = BACKEND_PROTOCOL_V1;
            legacy.id = None;
            legacy.handshake = None;
            legacy.target_id = None;
            let line = legacy.to_line()?;
            let outcome = call_v1(&self.program, &self.args, self.timeout, &line)?;
            return Ok(outcome);
        }
        self.call_v2(request, cancel)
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
        assert_eq!(back.v, BACKEND_PROTOCOL_VERSION);
        assert_eq!(back.mode.as_deref(), Some("continuable"));
        assert_eq!(back.child_id.as_deref(), Some("20260101-000000-deadbeef"));
        assert_eq!(back.data_dir.as_deref(), Some("/data"));
        assert_eq!(back.parent.as_deref(), Some("parent-1"));
        assert_eq!(back.inherit.as_deref(), Some("fork"));
        // An older worker ignores the extra fields and still parses the request.
        let old: BackendRequest =
            serde_json::from_str(r#"{"v":1,"op":"run","prompt":"hi","mode":"one-shot"}"#).unwrap();
        assert!(old.child_id.is_none());
        assert!(old.data_dir.is_none());
        assert!(old.inherit.is_none());
        assert!(old.id.is_none());
    }

    #[test]
    fn v2_control_requests_are_typed_and_round_trip() {
        let init = BackendRequest::initialize("init-1");
        assert_eq!(init.op, "initialize");
        assert_eq!(init.id.as_deref(), Some("init-1"));
        let handshake = init.handshake.unwrap();
        assert_eq!(handshake.protocols, vec![2, 1]);
        assert!(handshake.client.is_some());

        let cancel = BackendRequest::cancel("c-1", "run-9");
        assert_eq!(cancel.op, "cancel");
        assert_eq!(cancel.target_id.as_deref(), Some("run-9"));
        let line = cancel.to_line().unwrap();
        let back: BackendRequest = serde_json::from_str(line.trim_end()).unwrap();
        assert_eq!(back, cancel);

        let shutdown = BackendRequest::shutdown("s-1");
        assert_eq!(shutdown.op, "shutdown");
        assert!(shutdown.target_id.is_none());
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
        assert_eq!(parsed.stop_reason, Some(StopReason::Completed));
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
    fn v2_cancelled_outcome_is_the_cancellation_sentinel() {
        let outcome = BackendOutcome::failure_safe("run", "cancelled", StopReason::Cancelled)
            .with_id("run-1");
        let err = outcome.into_result().unwrap_err();
        assert!(h_agent_agent::is_cancelled(&err), "{}", err.message());
    }

    #[test]
    fn v2_safe_diagnostic_carries_no_raw_message() {
        let outcome = BackendOutcome::failure_safe("run", "service", StopReason::Error)
            .with_op("run")
            .with_id("run-2");
        let line = serde_json::to_string(&outcome).unwrap();
        assert!(!line.contains("\"error\":"), "{line}");
        let parsed = BackendOutcome::parse_line(&line).unwrap();
        let err = parsed.into_result().unwrap_err();
        assert!(err.message().contains("run failed (service)"));
    }

    #[test]
    fn a_foreign_protocol_version_is_refused() {
        let line = r#"{"v":3,"ok":true,"text":"hi"}"#;
        let err = BackendOutcome::parse_line(line).unwrap_err();
        assert!(err.message().contains("protocol 3"));
    }

    #[test]
    fn sensitive_environment_names_are_scrubbed_but_loader_variables_survive() {
        for name in [
            "OPENAI_API_KEY",
            "ANTHROPIC_API_KEY",
            "GITHUB_TOKEN",
            "AWS_SECRET_ACCESS_KEY",
            "SSH_AUTH_SOCK",
            "DB_PASSWORD",
            "GOOGLE_APPLICATION_CREDENTIALS",
            "SESSION_KEY",
        ] {
            assert!(is_sensitive_env_name(name), "{name} should be scrubbed");
        }
        for name in ["PATH", "SYSTEMROOT", "TEMP", "LANG", "HOME", "USERPROFILE"] {
            assert!(!is_sensitive_env_name(name), "{name} must survive");
        }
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
    fn process_backend_spawns_reads_and_parses_a_v1_response() {
        let body = r#"{"v":1,"ok":true,"sessionId":"spawned","text":"from a process","turns":1,"steps":1}"#;
        let mut cmd = Command::new(shell());
        canned(&mut cmd, body);
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let backend = ProcessBackend::new(shell(), args).with_legacy_v1();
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
        let backend = ProcessBackend::new(program, args)
            .with_legacy_v1()
            .with_timeout(Duration::from_millis(100));
        let started = Instant::now();
        let error = backend
            .call(&BackendRequest::run("hi", Mode::OneShot, "/w"))
            .expect_err("a worker that never answers must time out");
        assert!(
            error.message().contains("did not answer"),
            "{}",
            error.message()
        );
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
        let backend = ProcessBackend::new(program, args)
            .with_legacy_v1()
            .with_timeout(Duration::from_millis(1200));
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

    #[cfg(windows)]
    fn fake_v2_worker(directory: &std::path::Path) -> (PathBuf, Vec<String>) {
        let script = directory.join("fake-v2-worker.ps1");
        let body = r#"
param([string]$Marker = '')
function Emit($obj) {
  [Console]::Out.WriteLine(($obj | ConvertTo-Json -Compress -Depth 6))
  [Console]::Out.Flush()
}
$initialized = $false
while ($null -ne ($line = [Console]::In.ReadLine())) {
  $req = $line | ConvertFrom-Json
  switch ($req.op) {
    'initialize' {
      $initialized = $true
      Emit @{v=2; ok=$true; op='initialize'; id=$req.id; capabilities=@('run','resume','cancel','shutdown')}
    }
    'run' {
      if (-not $initialized) { Emit @{v=2; ok=$false; op='run'; id=$req.id; stopReason='refused'; diagnostic=@{stage='run'; category='invalid-result'}}; continue }
      if ($req.prompt -eq 'cancel-me') {
        if ($Marker -ne '') { [System.IO.File]::WriteAllText($Marker, 'started') }
        while ($null -ne ($next = [Console]::In.ReadLine())) {
          $r = $next | ConvertFrom-Json
          if ($r.op -eq 'cancel') {
            Emit @{v=2; ok=$true; op='cancel'; id=$r.id; accepted=$true}
            Emit @{v=2; ok=$false; op='run'; id=$req.id; stopReason='cancelled'; diagnostic=@{stage='run'; category='cancelled'}}
            break
          } elseif ($r.op -eq 'shutdown') {
            Emit @{v=2; ok=$true; op='shutdown'; id=$r.id}
            exit 0
          }
        }
      } else {
        Emit @{v=2; ok=$true; op='run'; id=$req.id; sessionId='s1'; text='ok'; turns=1; steps=1; stopReason='completed'}
      }
    }
    'shutdown' { Emit @{v=2; ok=$true; op='shutdown'; id=$req.id}; exit 0 }
  }
}
"#;
        std::fs::write(&script, body).unwrap();
        let marker = directory.join("run-started");
        (
            PathBuf::from("powershell.exe"),
            vec![
                "-NoProfile".to_string(),
                "-ExecutionPolicy".to_string(),
                "Bypass".to_string(),
                "-File".to_string(),
                script.to_string_lossy().into_owned(),
                marker.to_string_lossy().into_owned(),
            ],
        )
    }

    #[cfg(unix)]
    fn fake_v2_worker(directory: &std::path::Path) -> (PathBuf, Vec<String>) {
        use std::os::unix::fs::PermissionsExt;
        let script = directory.join("fake-v2-worker.sh");
        let body = r#"#!/bin/sh
marker="$1"
while IFS= read -r line; do
  case "$line" in
    *'"op":"initialize"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
      printf '{"v":2,"ok":true,"op":"initialize","id":"%s","capabilities":["run","resume","cancel","shutdown"]}\n' "$id"
      ;;
    *'"op":"run"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
      case "$line" in
        *cancel-me*)
          if [ -n "$marker" ]; then : > "$marker"; fi
          while IFS= read -r next; do
            case "$next" in
              *'"op":"cancel"'*)
                cid=$(printf '%s' "$next" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
                printf '{"v":2,"ok":true,"op":"cancel","id":"%s","accepted":true}\n' "$cid"
                printf '{"v":2,"ok":false,"op":"run","id":"%s","stopReason":"cancelled","diagnostic":{"stage":"run","category":"cancelled"}}\n' "$id"
                break
                ;;
              *'"op":"shutdown"'*)
                exit 0
                ;;
            esac
          done
          ;;
        *)
          printf '{"v":2,"ok":true,"op":"run","id":"%s","sessionId":"s1","text":"ok","turns":1,"steps":1,"stopReason":"completed"}\n' "$id"
          ;;
      esac
      ;;
    *'"op":"shutdown"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
      printf '{"v":2,"ok":true,"op":"shutdown","id":"%s"}\n' "$id"
      exit 0
      ;;
  esac
done
"#;
        std::fs::write(&script, body).unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();
        let marker = directory.join("run-started");
        (
            PathBuf::from("sh"),
            vec![
                script.to_string_lossy().into_owned(),
                marker.to_string_lossy().into_owned(),
            ],
        )
    }

    #[test]
    fn process_backend_v2_handshakes_runs_and_shuts_down() {
        let dir = std::env::temp_dir().join(format!(
            "h-agent-backend-v2-{}-{}",
            std::process::id(),
            next_id("test")
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let (program, args) = fake_v2_worker(&dir);
        // PowerShell's first cold start can be slow on loaded CI runners, so
        // give the worker handshake more room than a warm process needs.
        let backend = ProcessBackend::new(program, args).with_timeout(Duration::from_secs(30));
        let out = backend
            .call(&BackendRequest::run("hello", Mode::OneShot, "/w"))
            .unwrap();
        assert!(out.ok, "{out:?}");
        assert_eq!(out.stop_reason, Some(StopReason::Completed));
        assert_eq!(out.session_id.as_deref(), Some("s1"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn process_backend_v2_forwards_cancel_and_reports_cancelled() {
        let dir = std::env::temp_dir().join(format!(
            "h-agent-backend-v2-cancel-{}-{}",
            std::process::id(),
            next_id("test")
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let (program, args) = fake_v2_worker(&dir);
        let marker = dir.join("run-started");
        let backend = ProcessBackend::new(program, args).with_timeout(Duration::from_secs(30));
        let cancel = Cancel::default();
        let signal = cancel.clone();
        let cancel_started = std::sync::Arc::new(std::sync::Mutex::new(None::<Instant>));
        let cancel_probe = cancel_started.clone();
        let worker = std::thread::spawn(move || {
            // Measure cancellation latency after the fake worker has actually
            // entered the run, not while PowerShell is still starting up.
            let deadline = Instant::now() + Duration::from_secs(25);
            while !marker.exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(
                marker.exists(),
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
        let _ = std::fs::remove_dir_all(&dir);
    }
}
