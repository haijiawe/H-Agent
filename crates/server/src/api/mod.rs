//! The frozen surface between `h-agent-server` and whoever runs a turn.
//!
//! Layer L3. The HTTP layer owns sessions, the event log's seq counter and the
//! WebSocket fan-out; the runner owns a model call and its tool loop. Keeping
//! this trait in the consumer (server) prevents the runner from needing to know
//! HTTP, and lets the CLI and the e2e harness supply their own implementations.
//! `forge-go/internal/server/runner.go` is the Go oracle. This file is owned by
//! the lead: an implementor reports a needed change instead of editing it.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use h_agent_core::{Event, Result};

use crate::ratelimit::RateLimit;

/// Last header value matching `name` case-insensitively. Shared by the HTTP
/// request and reply carriers so both resolve repeated headers the same way.
pub(crate) fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .rev()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

/// Cooperative cancellation. There is no async runtime in this workspace:
/// cancellation is a flag the loop checks between stream deltas, never a thread
/// kill, and closing the stream is the runner's job.
#[derive(Debug, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl Clone for CancelToken {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl CancelToken {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// Advisory streaming text. The `assistant/message` event stays authoritative;
/// a lost delta is repaired by replaying the log.
pub trait DeltaSink: Send + Sync {
    fn delta(&self, turn: u32, step: u32, text: &str);

    /// Advisory thinking text. It is a separate channel from the answer: the
    /// default no-op keeps every existing sink source-compatible, while the
    /// WebSocket sink overrides it to send `DeltaFrame.reasoning`.
    fn reasoning(&self, _turn: u32, _step: u32, _text: &str) {}
}

/// Text typed while a turn is running: in-memory only, never a second
/// `user/message` event written by the loop.
pub trait SteeringSource: Send + Sync {
    fn take_steering(&self) -> Vec<String>;
}

/// Everything a runner may learn from the server for one turn.
#[derive(Clone, Default)]
pub struct TurnContext {
    pub cancel: CancelToken,
    pub delta: Option<Arc<dyn DeltaSink>>,
    pub steering: Option<Arc<dyn SteeringSource>>,
    /// The turn runs in plan mode: observing tools only, writes refused. The
    /// server does not interpret this; the runner applies it to its agent and
    /// the loop enforces it.
    pub plan: bool,
}

impl TurnContext {
    pub fn delta(&self, turn: u32, step: u32, text: &str) {
        if let Some(sink) = &self.delta {
            sink.delta(turn, step, text);
        }
    }
    pub fn reasoning(&self, turn: u32, step: u32, text: &str) {
        if let Some(sink) = &self.delta {
            sink.reasoning(turn, step, text);
        }
    }
    pub fn take_steering(&self) -> Vec<String> {
        self.steering
            .as_ref()
            .map(|source| source.take_steering())
            .unwrap_or_default()
    }
}

/// One turn of work. `run_turn` must append its own `turn/end` even when it is
/// cancelled; `cancel` only flips the token and appends nothing.
pub trait TurnRunner: Send + Sync {
    fn run_turn(&self, ctx: &TurnContext, session_id: &str, text: &str) -> Result<()>;
    fn cancel(&self) -> Result<()>;
    /// Fold older history into one summary record. `Ok(false)` means there was
    /// nothing worth compacting; the default refuses because a runner that
    /// cannot build a summarizer must not pretend it compacted anything.
    fn compact(&self, _session_id: &str) -> Result<bool> {
        Err(h_agent_core::Error::new(
            h_agent_core::ErrorKind::Invalid,
            "compact is not supported by this runner",
        ))
    }
    /// Wake / arm the resident inbox drain after the HTTP layer appended a
    /// durable `agent/inbox` row. Runners without a resident host keep the
    /// default: the row still lives in the log, and the next direct turn drains
    /// it. The real web runner builds its resident host here and lets the
    /// watcher claim the row asynchronously.
    fn wake_inbox(&self, _session_id: &str) -> Result<()> {
        Ok(())
    }
    /// Ask the model for a fresh session title from all human prompts so far.
    /// Returns `(title, seq)`; the default refuses because a runner without a
    /// model provider cannot generate one.
    fn regenerate_title(&self, _session_id: &str) -> Result<(String, u64)> {
        Err(h_agent_core::Error::new(
            h_agent_core::ErrorKind::Invalid,
            "title regeneration is not supported by this runner",
        ))
    }
}

/// One command a person typed into the browser terminal.
///
/// This is the second half of the frozen seam: the server owns the socket, the
/// frames and the two log lines, the runner owns the process. Splitting it that
/// way keeps `h-agent-server` free of `h-agent-exec` and `h-agent-sandbox`, so the
/// HTTP layer still cannot start a process on its own.
pub struct TerminalRequest {
    /// The line exactly as typed. Shell parsing is the runner's job, because
    /// only the runner knows which shell this host has.
    pub command: String,
    /// Absolute directory the command starts in, already checked to sit inside
    /// the session's workspace.
    pub cwd: PathBuf,
    /// Flipped by a `cancel` frame or by a socket that went away. The runner
    /// must stop the process when it sees this, and must not outlive it.
    pub cancel: CancelToken,
}

/// Where a running command's output goes.
///
/// Called on the reader thread once per chunk, so an implementation must not
/// block: a slow sink stalls one pipe and can deadlock the child. The bytes are
/// not text yet; the server splits them on character boundaries.
pub trait TerminalSink: Send + Sync {
    fn output(&self, stream: &str, bytes: &[u8]);
}

/// What one command produced, in the terms `terminal/end` records.
#[derive(Debug, Clone, Default)]
pub struct TerminalOutcome {
    /// The child's exit status, or `-1` when no process ran.
    pub exit_code: i32,
    pub duration_ms: i64,
    /// True when the run ended because the cancel token flipped.
    pub cancelled: bool,
    /// Bounded tails, already marked `(truncated)` by the caller that cut them.
    pub stdout_tail: String,
    pub stderr_tail: String,
    /// Why nothing ran, or an empty string. Set iff `exit_code == -1`.
    pub message: String,
}

/// Bytes merged from a persistent terminal's output stream.
///
/// The callback runs on the PTY reader thread, so it must not block: a slow
/// sink stalls the child's terminal.
pub trait PtySink: Send + Sync {
    fn output(&self, bytes: &[u8]);
}

/// How to open one persistent interactive terminal.
pub struct PtySpawn {
    /// Absolute directory inside the session workspace, already resolved by
    /// the server. The shell starts here and may later `cd` on its own.
    pub cwd: PathBuf,
    pub cols: u16,
    pub rows: u16,
    pub sink: Arc<dyn PtySink>,
}

/// One live interactive shell owned by a browser socket.
///
/// `poll_exit` is called from a monitor thread while the connection thread
/// writes input and resizes. Implementations serialize that access, and
/// `kill` must be idempotent because both the monitor and a closing socket can
/// reach it.
pub trait PtyProcess: Send {
    fn write(&mut self, bytes: &[u8]) -> Result<()>;
    fn resize(&mut self, cols: u16, rows: u16) -> Result<()>;
    fn kill(&mut self);
    fn poll_exit(&mut self) -> Option<i32>;
    fn pid(&self) -> u32;
}

pub type PtyFactory = Arc<dyn Fn(&str, PtySpawn) -> Result<Box<dyn PtyProcess>> + Send + Sync>;

/// Runs one terminal command line for one session.
///
/// Implementations must be usable from the connection thread and must return
/// only after the process is reaped: the caller writes `terminal/end` next, and
/// a line that outlived its process would make the log disagree with the world.
pub trait TerminalRunner: Send + Sync {
    fn run(
        &self,
        request: &TerminalRequest,
        sink: Arc<dyn TerminalSink>,
    ) -> Result<TerminalOutcome>;
}

/// How the browser UI is found. `None` means the build embedded it; a checkout
/// that never ran `make web` embeds a placeholder page with status 200.
/// Tests inject a temporary directory so no build step is needed.
pub enum StaticSource {
    Embedded,
    Dir(PathBuf),
}

/// Server configuration. Every zero-ish value has a safe default except
/// `data_dir`, which is required: all state lives under it.
pub struct Options {
    pub addr: String,
    pub data_dir: PathBuf,
    pub version: String,
    /// Empty means "load or create `<dataDir>/token`".
    pub token: String,
    /// `None` means no runner: `POST /messages` answers 503, which is how the
    /// HTTP conformance corpus exercises the surface without a model.
    pub new_runner: Option<Arc<dyn Fn(&str) -> Arc<dyn TurnRunner> + Send + Sync>>,
    /// `None` means no terminal: the WS upgrade answers 403, which is how a
    /// read-only session refuses it. The CLI supplies the process-starting half
    /// because this crate must not know how to spawn anything. The second argument
    /// is the session's recorded sandbox mode (`read-only`, `workspace-write`,
    /// `full-access`), so the factory returns the runner that actually enforces that
    /// mode, or `None` when this host cannot enforce it; the server refuses the
    /// socket rather than running a wider runner.
    pub new_terminal:
        Option<Arc<dyn Fn(&str, &str) -> Option<Arc<dyn TerminalRunner>> + Send + Sync>>,
    /// `None` means no interactive PTY: a PTY cannot be wrapped by the
    /// workspace sandbox, so the CLI supplies this only for full-access hosts.
    pub new_pty: Option<PtyFactory>,
    pub static_source: StaticSource,
    pub poll_interval: Duration,
    pub ping_interval: Duration,
    pub delta_interval: Duration,
    /// How many turn-starting requests one session may send per window. See
    /// [`crate::ratelimit`]; `RateLimit::disabled()` is for callers that drive
    /// the server themselves and know their own rate.
    pub rate_limit: RateLimit,
    /// What this process can offer, for `GET /api/capabilities`. The CLI fills
    /// this in once at startup because discovering it needs crates this one must
    /// not depend on; the default is an empty report, which is honest for a
    /// server embedded in a test.
    pub capabilities: crate::capabilities::Report,
    /// The model line this process started with, for `GET /api/providers`.
    ///
    /// The CLI fills this in once at startup because reading `config.json`, the
    /// subscription catalogue and the token file needs crates this one must not
    /// depend on. The default is an unavailable snapshot, which is honest for a
    /// server embedded in a test: it can serve the route without claiming a
    /// provider it never built.
    pub providers: crate::providers_route::Report,
    /// The read-only environment report for `GET /api/doctor`. `None` means this
    /// server was embedded without a CLI, so the route answers 501 rather than
    /// inventing checks it cannot run.
    pub doctor_admin: Option<crate::doctor_route::AdminHandle>,
    /// The read-only desktop preview for `/api/desktop/state` and
    /// `/api/desktop/frame`. `None` means this process has no desktop surface
    /// (read-only or remote sessions, or an embedded server), so the routes
    /// answer 501 instead of capturing someone else's screen.
    pub desktop_admin: Option<crate::desktop_route::AdminHandle>,
    /// The derived session index. `None` means this server was embedded without
    /// a CLI, so the index routes answer 501 instead of reading a data
    /// directory they were never told about.
    pub index_admin: Option<crate::index_route::AdminHandle>,
    /// The write half of the provider panel. `None` means this server was
    /// embedded without a CLI, so the provider write routes answer 501 instead
    /// of pretending to edit a config or a token file.
    pub provider_admin: Option<crate::providers_route::AdminHandle>,
    /// The platform folder chooser behind `POST /api/workspaces/pick`. `None`
    /// means this server was embedded without a CLI, so the route answers 501
    /// instead of pretending to have opened a window it cannot open.
    pub folder_admin: Option<crate::folder_route::AdminHandle>,
    /// The write half of the workspace maintenance panel: worktrees and
    /// pre-edit checkpoints. `None` means this server was embedded without a
    /// CLI, so those routes answer 501 instead of pretending to spawn git or
    /// touch snapshot bytes.
    pub maintenance_admin: Option<crate::maintenance_route::AdminHandle>,
    /// The process-spawning half of the subagent/team control panel. `None`
    /// means this server was embedded without a CLI, so prompt and team
    /// dispatch answer 501 instead of pretending to start a model. Interrupt
    /// stays available because it is a marker file, not a process.
    pub control_admin: Option<crate::control_route::AdminHandle>,
    /// The capability packs this process can offer, for `GET /api/workbenches`
    /// and for validating a create or a switch. The CLI fills this in once at
    /// startup for the same reason as `capabilities`: reading packs needs a
    /// crate this one must not depend on. The default is empty, which means this
    /// server offers no workbench and refuses every named one — a caller that
    /// forgot the wire fails closed instead of accepting a slug it cannot run.
    pub workbenches: Vec<h_agent_protocol::WorkbenchInfo>,
    /// The slug a create request that names no workbench starts in. Empty means
    /// the server records none and a reader reports empty (events-v1 §4.0.14):
    /// the default belongs to the process, not to the log.
    pub default_workbench: String,
    /// Approval modes a new session may choose. Empty means this process did
    /// not expose the choice, so a create request that names one is refused.
    /// The CLI derives these from its `--approve` flag; a server embedded in a
    /// test starts with no choice, which is the fail-closed default.
    pub approvals: Vec<String>,
    /// The approval mode a create request that names none runs under. Empty
    /// means the process recorded none; such a session falls back to the
    /// reader's process default.
    pub default_approve: String,
    /// May `PUT /file` write into the workspace?
    ///
    /// The default is `false`: a server started without being told it may edit
    /// files is not allowed to, so a missing wire in a caller fails closed
    /// instead of quietly handing every session a write surface. The CLI turns it
    /// on for sessions whose sandbox mode is not read-only.
    pub workspace_write: bool,
    /// The filesystem behind `/files`, `/file`, `/file/revert`, `/diff` and
    /// `/search`.
    ///
    /// `None` means the local checkout, which is what `h-agent web` does by
    /// default and what ADR-0006's shared tree requires. `h-agent web --ssh-fs`
    /// supplies a remote implementation so the file panel and the model's
    /// `fs_*` tools describe the same tree.
    pub workspace_backend: Option<crate::workspace_route::SharedBackend>,
    /// The CLI-owned periphery handle behind `/api/periphery/*` and the public
    /// webhook, IM and share routes. `None` means this process was embedded
    /// without the CLI, so those routes answer 503 instead of pretending the
    /// capability exists.
    pub periphery_admin: Option<std::sync::Arc<dyn crate::periphery::Admin>>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            addr: "127.0.0.1:0".into(),
            data_dir: PathBuf::new(),
            version: env!("CARGO_PKG_VERSION").into(),
            token: String::new(),
            new_runner: None,
            new_terminal: None,
            new_pty: None,
            static_source: StaticSource::Embedded,
            poll_interval: Duration::from_millis(25),
            ping_interval: Duration::from_secs(30),
            delta_interval: Duration::from_millis(50),
            rate_limit: RateLimit::default(),
            capabilities: crate::capabilities::Report::default(),
            providers: crate::providers_route::Report::default(),
            doctor_admin: None,
            desktop_admin: None,
            index_admin: None,
            provider_admin: None,
            folder_admin: None,
            maintenance_admin: None,
            control_admin: None,
            workbenches: Vec::new(),
            default_workbench: String::new(),
            approvals: Vec::new(),
            default_approve: String::new(),
            workspace_write: false,
            workspace_backend: None,
            periphery_admin: None,
        }
    }
}

/// The one writer of every session log served by this process. Two writers
/// would assign the same `seq` twice; the runner uses this handle instead of
/// opening the log itself.
pub trait EventWriter: Send + Sync {
    fn append(&self, session_id: &str, event: &Event) -> Result<u64>;
    fn last_seq(&self, session_id: &str) -> u64;
    fn path(&self, session_id: &str) -> PathBuf;
}

/// A request the server can answer without a socket.
///
/// The socket transport parses bytes into this shape and hands them to
/// [`crate::Server::call`]; a second transport — an embedder, a different
/// listener, a test — does the same and needs nothing else. It carries headers,
/// not a verdict: `authorize`, the protocol check and every route stay the
/// server's job, so taking this door cannot skip one of them.
#[derive(Debug, Clone, Default)]
pub struct Call {
    pub method: String,
    pub path: String,
    pub query: Vec<(String, String)>,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Call {
    pub fn new(method: impl Into<String>, path: impl Into<String>) -> Self {
        Self {
            method: method.into(),
            path: path.into(),
            ..Self::default()
        }
    }

    pub fn get(path: impl Into<String>) -> Self {
        Self::new("GET", path)
    }

    pub fn post(path: impl Into<String>) -> Self {
        Self::new("POST", path)
    }

    pub fn put(path: impl Into<String>) -> Self {
        Self::new("PUT", path)
    }

    pub fn delete(path: impl Into<String>) -> Self {
        Self::new("DELETE", path)
    }

    /// One query parameter. Repeated names are kept, in order, the way the
    /// socket parser keeps them.
    pub fn query(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.query.push((name.into(), value.into()));
        self
    }

    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    pub fn body(mut self, bytes: impl Into<Vec<u8>>) -> Self {
        self.body = bytes.into();
        self
    }

    /// The credential this request carries, exactly as `authorize` reads it.
    pub fn bearer(self, token: &str) -> Self {
        self.header("Authorization", format!("Bearer {token}"))
    }
}

/// What the server answered, still as data.
///
/// `status` is the only field a caller must read; `headers` and `body` are the
/// same bytes the socket would have written, so a new transport forwards them
/// instead of re-encoding them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Reply {
    pub fn header(&self, name: &str) -> Option<&str> {
        header_value(&self.headers, name)
    }

    /// The body parsed as JSON, or `None` when it is not JSON.
    pub fn json(&self) -> Option<serde_json::Value> {
        serde_json::from_slice(&self.body).ok()
    }
}
