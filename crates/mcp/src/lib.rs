//! A dependency-free MCP client: JSON-RPC 2.0 over stdio or Streamable HTTP.
//!
//! This crate is an external-protocol client. It deliberately imports no other
//! `agent-evolution-*` crate: MCP is a wire protocol, not an internal session concept.
//! `Dial` only connects; `Client::initialize` performs the handshake.

use std::error::Error as StdError;
use std::fmt;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

mod process;
mod transport;

pub(crate) use transport::{http, jsonrpc, sse, stdio};

/// The revision this client implements.
pub const PROTOCOL_VERSION: &str = "2025-06-18";

/// Sentinel text for a server that can no longer answer (sticky).
#[allow(non_upper_case_globals)]
pub const ERR_SERVER_GONE: &str = "mcp: server gone";
/// Sentinel text for a negotiated revision this client does not implement.
#[allow(non_upper_case_globals)]
pub const ERR_PROTOCOL_VERSION: &str = "mcp: unsupported protocol version";

/// Go-compatible sentinel name for [`ERR_SERVER_GONE`].
#[allow(non_upper_case_globals)]
pub const ErrServerGone: &str = ERR_SERVER_GONE;
/// Go-compatible sentinel name for [`ERR_PROTOCOL_VERSION`].
#[allow(non_upper_case_globals)]
pub const ErrProtocolVersion: &str = ERR_PROTOCOL_VERSION;

const DEFAULT_TIMEOUT_MS: u64 = 60_000;
const MAX_TOOL_PAGES: usize = 100;
const CLIENT_NAME: &str = "agent-evolution";
const CLIENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Sink for child stderr and protocol diagnostics. Defined here so this crate
/// has no dependency on any agent-evolution-internal logger type.
pub trait Logger: Send + Sync {
    fn debug(&self, message: &str);
    fn warn(&self, message: &str);
}

/// A logger that drops every message.
pub struct NoopLogger;

impl Logger for NoopLogger {
    fn debug(&self, _message: &str) {}
    fn warn(&self, _message: &str) {}
}

/// All errors returned by this crate. `Display` text always carries the server
/// name where one is known, so errors from several servers stay attributable.
#[derive(Debug)]
pub enum Error {
    Config(String),
    Io(io::Error),
    Protocol(String),
    HttpStatus { status: u16, detail: String },
    ServerGone(String),
    ProtocolVersion { expected: String, actual: String },
    Timeout(String),
}

impl Error {
    pub fn gone(message: impl Into<String>) -> Self {
        Error::ServerGone(message.into())
    }

    pub fn protocol(message: impl Into<String>) -> Self {
        Error::Protocol(message.into())
    }

    pub fn timeout(message: impl Into<String>) -> Self {
        Error::Timeout(message.into())
    }

    /// True once the server is unusable; later calls fail immediately.
    pub fn is_server_gone(&self) -> bool {
        matches!(self, Error::ServerGone(_))
    }

    /// True when the server negotiated an unsupported MCP revision.
    pub fn is_protocol_version(&self) -> bool {
        matches!(self, Error::ProtocolVersion { .. })
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Config(s) => write!(f, "mcp: config: {s}"),
            Error::Io(e) => write!(f, "mcp: io: {e}"),
            Error::Protocol(s) => write!(f, "mcp: protocol: {s}"),
            Error::HttpStatus { status, detail } => {
                write!(f, "mcp: http status {status}: {detail}")
            }
            Error::ServerGone(s) => write!(f, "{ERR_SERVER_GONE}: {s}"),
            Error::ProtocolVersion { expected, actual } => write!(
                f,
                "{ERR_PROTOCOL_VERSION}: server negotiated {actual:?}, want {expected:?}"
            ),
            Error::Timeout(s) => write!(f, "mcp: timeout: {s}"),
        }
    }
}

impl StdError for Error {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(value: io::Error) -> Self {
        if matches!(
            value.kind(),
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
        ) {
            Error::timeout(format!("io: {value}"))
        } else {
            Error::Io(value)
        }
    }
}

impl From<serde_json::Error> for Error {
    fn from(value: serde_json::Error) -> Self {
        Error::Protocol(format!("invalid JSON: {value}"))
    }
}

/// Which wire transport a [`Server`] uses.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    #[default]
    Stdio,
    Http,
}

impl fmt::Display for Transport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Transport::Stdio => write!(f, "stdio"),
            Transport::Http => write!(f, "http"),
        }
    }
}

/// One MCP server configuration. No logger field: pass the logger to [`Dial`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Server {
    pub name: String,
    pub transport: Transport,
    /// `[program, arg, ...]` for stdio.
    #[serde(default)]
    pub command: Vec<String>,
    /// Explicit environment. Empty means a minimal baseline; see `process`.
    #[serde(default)]
    pub env: Vec<String>,
    #[serde(default)]
    pub url: String,
    /// Additional `Name: value` HTTP request headers.
    #[serde(default)]
    pub headers: Vec<String>,
    /// Per-call timeout in milliseconds; 0 selects 60000.
    #[serde(default)]
    pub timeout_ms: u64,
    /// Retry policy after a transport loss. Only HTTP clients supervise; for
    /// stdio a redial would start a different process with different state.
    #[serde(default)]
    pub reconnect: Reconnect,
}

/// Backoff for a lost HTTP session.
///
/// The inline path already retries once at the moment of failure, because that
/// attempt is usually the one that succeeds. This policy covers what happens
/// when *that* attempt fails too: a background thread wakes after
/// `initial_delay_ms`, doubles the wait on every failure up to `max_delay_ms`,
/// and stops after `max_attempts`. Without it a client whose first reconnect
/// failed stays dead until the caller happens to call again — and a caller that
/// calls in a loop would hammer a server that is still coming back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reconnect {
    pub enabled: bool,
    pub initial_delay_ms: u64,
    pub max_delay_ms: u64,
    pub max_attempts: u32,
}

impl Default for Reconnect {
    fn default() -> Self {
        Reconnect {
            enabled: true,
            initial_delay_ms: 500,
            max_delay_ms: 30_000,
            max_attempts: 10,
        }
    }
}

impl Reconnect {
    /// The wait before attempt `attempt` (0-based). Saturating: a huge attempt
    /// number yields `max_delay_ms`, never an overflow.
    pub fn delay(&self, attempt: u32) -> Duration {
        let shift = attempt.min(32);
        let scaled = self.initial_delay_ms.saturating_mul(1u64 << shift.min(20));
        let cap = if self.max_delay_ms == 0 {
            self.initial_delay_ms
        } else {
            self.max_delay_ms
        };
        Duration::from_millis(scaled.min(cap))
    }
}

impl Server {
    fn label(&self) -> String {
        if !self.name.is_empty() {
            self.name.clone()
        } else {
            self.transport.to_string()
        }
    }
}

/// A tool advertised by `tools/list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDef {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, rename = "inputSchema", alias = "input_schema")]
    pub input_schema: Value,
}

/// One content block of a tool result. `data`/`mime_type` are used by images;
/// `text` is used by text blocks. Unknown fields are ignored on the wire.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Content {
    #[serde(rename = "type")]
    pub type_: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
    #[serde(
        default,
        rename = "mimeType",
        alias = "mime_type",
        skip_serializing_if = "Option::is_none"
    )]
    pub mime_type: Option<String>,
}

/// A `tools/call` result. A tool-level failure is data (`is_error == true`), not
/// a Rust `Err`; protocol and transport failures are `Err`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CallResult {
    #[serde(default)]
    pub content: Vec<Content>,
    #[serde(default, rename = "isError", alias = "is_error")]
    pub is_error: bool,
}

/// The identity a server reports during `initialize`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerInfo {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version: String,
    /// The server's declared capabilities. Kept as JSON so a client can decide
    /// whether `resources/*` or `prompts/*` exist without guessing from errors.
    #[serde(default)]
    pub capabilities: Value,
}

/// Whether a server declared any change-notification surface. This is the
/// capability gate both transports and the CLI tool use: a server that only
/// advertises `resources: {}` may answer `resources/list` and still never emit
/// an update. `prompts.subscribe` is intentionally not counted; it is not part
/// of MCP's list-changed family.
pub fn change_surface(capabilities: &Value) -> bool {
    let flag = |surface: &str, member: &str| {
        capabilities
            .get(surface)
            .and_then(|value| value.get(member))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    flag("resources", "subscribe")
        || flag("resources", "listChanged")
        || flag("prompts", "listChanged")
        || flag("tools", "listChanged")
}

/// A resource advertised by `resources/list`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ResourceDef {
    pub uri: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, rename = "mimeType", alias = "mime_type")]
    pub mime_type: String,
}

/// One `resources/read` content block. A resource is either text or a blob;
/// the two fields are never both meaningful.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ResourceContent {
    pub uri: String,
    #[serde(default, rename = "mimeType", alias = "mime_type")]
    pub mime_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blob: Option<String>,
}

/// A prompt advertised by `prompts/list`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PromptDef {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub arguments: Vec<PromptArgument>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PromptArgument {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub required: bool,
}

/// A `prompts/get` result. `content` is kept as JSON because MCP permits text,
/// image and embedded-resource messages and the caller must not silently drop
/// a shape it does not recognize.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PromptResult {
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub messages: Vec<PromptMessage>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PromptMessage {
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub content: Value,
}

impl ResourceContent {
    /// The resource as model-readable text. Binary blobs are named, not decoded.
    pub fn as_text(&self) -> String {
        if let Some(text) = &self.text {
            return text.clone();
        }
        if let Some(blob) = &self.blob {
            return format!(
                "[resource {} is a {} byte base64 blob at {}; binary resources are not inlined]",
                self.uri,
                blob.len(),
                self.mime_type
            );
        }
        format!("[resource {} has no content]", self.uri)
    }
}

impl PromptResult {
    /// Render prompt messages as text, preserving roles and unknown content.
    pub fn as_text(&self) -> String {
        let mut out = String::new();
        if !self.description.trim().is_empty() {
            out.push_str(self.description.trim());
            out.push_str("\n\n");
        }
        for message in &self.messages {
            let content = match &message.content {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            out.push_str(&format!("[{}] {}\n", message.role, content));
        }
        out
    }
}

/// A server-initiated JSON-RPC notification. The client queues these instead of
/// logging them and forgetting them; a caller drains the queue at a point where
/// it can act on the change. `params` is kept as JSON because the protocol adds
/// notification methods over time and an unknown one is still data.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Notification {
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

impl Notification {
    /// A single stable line for a model or an operator. The params are compact
    /// JSON, never pretty-printed, because a notification is a signal, not a
    /// document.
    pub fn render(&self) -> String {
        if self.params.is_null() {
            self.method.clone()
        } else {
            format!("{} {}", self.method, self.params)
        }
    }
}

/// One initialized-or-initializing connection to an MCP server.
///
/// Methods take `&mut self` as the public contract requires; `clone_handle`
/// returns another owner of the same underlying connection, which is how a
/// caller may close (or call) while another call is in flight.
pub trait Client: Send {
    fn initialize(&mut self) -> Result<ServerInfo, Error>;
    fn tools(&mut self) -> Result<Vec<ToolDef>, Error>;
    fn call(&mut self, name: &str, args: Value) -> Result<CallResult, Error>;
    /// `resources/list`. A server that does not implement resources answers
    /// with a JSON-RPC error; callers must treat that as "this server has none",
    /// not as an empty successful list.
    fn resources(&mut self) -> Result<Vec<ResourceDef>, Error>;
    /// `resources/read`.
    fn read_resource(&mut self, uri: &str) -> Result<Vec<ResourceContent>, Error>;
    /// `resources/subscribe`. A server that did not declare
    /// `resources.subscribe` is refused before a request is sent.
    fn subscribe(&mut self, _uri: &str) -> Result<(), Error> {
        Err(Error::protocol(
            "resources/subscribe: this client does not carry notifications",
        ))
    }
    /// `resources/unsubscribe`.
    fn unsubscribe(&mut self, _uri: &str) -> Result<(), Error> {
        Err(Error::protocol(
            "resources/unsubscribe: this client does not carry notifications",
        ))
    }
    /// Drain notifications that arrived since the previous call. Notifications
    /// are queued by the transport, never replayed as protocol responses. Stdio
    /// fills the queue from its reader thread; HTTP fills it from the POST SSE
    /// stream and, when the server declared a change surface, a long-lived GET
    /// stream that reconnects after EOF or a read timeout.
    fn notifications(&mut self) -> Vec<Notification> {
        Vec::new()
    }
    /// `prompts/list`.
    fn prompts(&mut self) -> Result<Vec<PromptDef>, Error>;
    /// `prompts/get`.
    fn prompt(&mut self, name: &str, arguments: Value) -> Result<PromptResult, Error>;
    fn close(&mut self) -> Result<(), Error>;
    /// Another handle onto the same session and process.
    fn clone_handle(&self) -> Box<dyn Client>;
}

pub(crate) trait Conn: Send + Sync {
    fn round_trip(
        &self,
        deadline: std::time::Instant,
        method: &str,
        payload: &[u8],
        id: u64,
    ) -> Result<jsonrpc::WireMessage, Error>;
    fn notify(
        &self,
        deadline: std::time::Instant,
        method: &str,
        payload: &[u8],
    ) -> Result<(), Error>;
    fn set_protocol(&self, version: &str);
    /// Start a transport-owned push stream after initialization. HTTP uses
    /// this for the optional long-lived GET stream; stdio already has a reader
    /// thread and keeps the default no-op.
    fn start_notifications(&self) {}
    /// Drain server notifications captured by this transport. The default is
    /// empty: a transport that cannot hold a stream is allowed to keep none.
    fn take_notifications(&self) -> Vec<Notification> {
        Vec::new()
    }
    fn close(&self) -> Result<(), Error>;
}

/// Connect to `srv`. For stdio this spawns the child; for HTTP it validates the
/// URL and builds the TLS configuration. No JSON-RPC is exchanged here.
pub fn dial(srv: &Server, logger: Arc<dyn Logger>) -> Result<Box<dyn Client>, Error> {
    let timeout_ms = if srv.timeout_ms == 0 {
        DEFAULT_TIMEOUT_MS
    } else {
        srv.timeout_ms
    };
    let conn: Arc<dyn Conn> = match srv.transport {
        Transport::Stdio => stdio::dial_stdio(srv, &logger)?,
        Transport::Http => http::dial_http(srv, &logger)?,
    };
    let shared = Arc::new(Shared {
        name: srv.label(),
        timeout: Duration::from_millis(timeout_ms),
        server: srv.clone(),
        logger,
        conn: Arc::new(Mutex::new(conn)),
        reconnect_lock: Arc::new(Mutex::new(())),
        next_id: Arc::new(AtomicU64::new(0)),
        state: Arc::new(Mutex::new(ClientState::default())),
        closed_result: Arc::new(Mutex::new(false)),
        retry: Arc::new(Retry::default()),
    });
    // A stdio client is never supervised: redialling a child process that
    // exited would hand the caller a different process with different state,
    // which is a new server, not a repaired one.
    if shared.server.transport == Transport::Http && shared.server.reconnect.enabled {
        spawn_retry(&shared);
    }
    Ok(Box::new(ClientImpl { shared }))
}

/// Start the background repair thread for one HTTP client. A spawn failure is
/// a warning, not a dial failure: without the thread the client behaves the way
/// it did before — the next call retries inline.
fn spawn_retry(shared: &Arc<Shared>) {
    let weak = Arc::downgrade(shared);
    let retry = Arc::clone(&shared.retry);
    let stopper = Arc::clone(&shared.retry);
    let cfg = shared.server.reconnect;
    let name = shared.name.clone();
    let logger = Arc::clone(&shared.logger);
    let thread_logger = Arc::clone(&shared.logger);
    let thread_name = format!("mcp-retry-{name}");
    let spawned = std::thread::Builder::new()
        .name(thread_name)
        .spawn(move || {
            retry_loop(retry, cfg, name, thread_logger, || match weak.upgrade() {
                Some(shared) => shared.reconnect_current(),
                None => {
                    // The client was dropped without `close`; nothing left to
                    // repair, and the weak upgrade will never succeed again.
                    stopper.shutdown();
                    Err(Error::gone("client dropped"))
                }
            });
        });
    if let Err(error) = spawned {
        logger.warn(&format!(
            "server {:?}: retry thread not started: {error}",
            shared.name
        ));
    }
}

/// Non-snake-case spelling of [`dial`], matching the Go entry point.
#[allow(non_snake_case)]
pub fn Dial(srv: &Server, logger: Arc<dyn Logger>) -> Result<Box<dyn Client>, Error> {
    dial(srv, logger)
}

#[derive(Default)]
struct ClientState {
    closed: bool,
    initializing: bool,
    initialized: bool,
    info: Option<ServerInfo>,
}

/// What the retry thread is allowed to do next. `degraded` is set by a caller
/// that saw the transport die and failed to repair it inline; the thread clears
/// it only when a reconnect succeeds.
#[derive(Default)]
struct RetryState {
    degraded: bool,
    attempts: u32,
    gave_up: bool,
    shutdown: bool,
}

/// The handshake between callers and the retry thread. A condvar, not a sleep
/// loop: `close` must be able to stop the thread without waiting out a 30 s
/// backoff.
#[derive(Default)]
struct Retry {
    state: Mutex<RetryState>,
    wake: std::sync::Condvar,
}

impl Retry {
    fn degrade(&self) {
        if let Ok(mut state) = self.state.lock() {
            if state.shutdown {
                return;
            }
            // A loss after a give-up is a new episode: the server may have
            // come back, so the budget starts over.
            if state.gave_up {
                state.attempts = 0;
                state.gave_up = false;
            }
            state.degraded = true;
            self.wake.notify_all();
        }
    }

    fn shutdown(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.shutdown = true;
            state.degraded = false;
            self.wake.notify_all();
        }
    }

    /// Attempts made since the last success, whether the thread gave up, and
    /// whether it is still waiting for work. Tests read this; production code
    /// asks the client, not its retry bookkeeping.
    #[cfg(test)]
    fn snapshot(&self) -> (u32, bool, bool) {
        self.state
            .lock()
            .map(|state| (state.attempts, state.gave_up, state.degraded))
            .unwrap_or((0, false, false))
    }
}

/// Everything a client and its retry thread share. The retry thread holds a
/// `Weak` to this, so a dropped client also stops the thread.
struct Shared {
    name: String,
    timeout: Duration,
    server: Server,
    logger: Arc<dyn Logger>,
    conn: Arc<Mutex<Arc<dyn Conn>>>,
    reconnect_lock: Arc<Mutex<()>>,
    next_id: Arc<AtomicU64>,
    state: Arc<Mutex<ClientState>>,
    closed_result: Arc<Mutex<bool>>,
    retry: Arc<Retry>,
}

/// A handle onto one shared connection. Clones share the connection, the
/// closed flag and the retry thread.
struct ClientImpl {
    shared: Arc<Shared>,
}

impl std::ops::Deref for ClientImpl {
    type Target = Shared;

    fn deref(&self) -> &Shared {
        &self.shared
    }
}

impl Shared {
    fn alive(&self) -> Result<(), Error> {
        if self
            .state
            .lock()
            .map_err(|_| Error::gone("state lock poisoned"))?
            .closed
        {
            return Err(Error::gone(format!(
                "server {:?}: client is closed",
                self.name
            )));
        }
        Ok(())
    }

    fn require_initialized(&self, op: &str) -> Result<(), Error> {
        self.alive()?;
        if !self
            .state
            .lock()
            .map_err(|_| Error::gone("state lock poisoned"))?
            .initialized
        {
            return Err(Error::protocol(format!(
                "server {:?}: {op}: client is not initialized (call initialize first)",
                self.name
            )));
        }
        Ok(())
    }

    /// `resources/subscribe` is negotiated, not guessed. A server that only
    /// advertises `resources` does not necessarily push updates; sending the
    /// request anyway turns a clear capability answer into a protocol error the
    /// caller has to interpret.
    fn require_resource_subscribe(&self, op: &str) -> Result<(), Error> {
        let state = self
            .state
            .lock()
            .map_err(|_| Error::gone("state lock poisoned"))?;
        let allowed = state
            .info
            .as_ref()
            .and_then(|info| info.capabilities.get("resources"))
            .and_then(|resources| resources.get("subscribe"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !allowed {
            return Err(Error::protocol(format!(
                "server {:?}: {op}: server does not declare resources.subscribe",
                self.name
            )));
        }
        Ok(())
    }

    fn conn(&self) -> Result<Arc<dyn Conn>, Error> {
        self.conn
            .lock()
            .map(|guard| Arc::clone(&guard))
            .map_err(|_| Error::gone("connection lock poisoned"))
    }

    /// One request on a specific connection. Reconnection swaps the shared
    /// slot, so a call must keep using the connection it started on.
    fn exchange_on<T: serde::de::DeserializeOwned>(
        &self,
        conn: &dyn Conn,
        method: &str,
        params: Option<Value>,
    ) -> Result<T, Error> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let payload = jsonrpc::encode_request(id, method, params)?;
        let deadline = std::time::Instant::now() + self.timeout;
        let message = conn.round_trip(deadline, method, &payload, id)?;
        if let Some(failure) = message.error {
            return Err(Error::protocol(format!(
                "server {:?}: {method}: JSON-RPC error {}: {}",
                self.name, failure.code, failure.message
            )));
        }
        let result = message.result.unwrap_or(Value::Null);
        serde_json::from_value(result).map_err(|e| {
            Error::protocol(format!(
                "server {:?}: decode {method} result: {e}",
                self.name
            ))
        })
    }

    /// Run one request, reconnecting once when the transport is gone.
    ///
    /// A read-only method is retried on the fresh connection; `tools/call` is
    /// not. The server may have executed the call before the pipe broke, so
    /// replaying it could duplicate a side effect. The connection is repaired
    /// for the next call, and the caller gets the original error.
    fn exchange<T: serde::de::DeserializeOwned>(
        &self,
        method: &str,
        params: Option<Value>,
    ) -> Result<T, Error> {
        self.alive()?;
        let conn = self.conn()?;
        match self.exchange_on(conn.as_ref(), method, params.clone()) {
            Err(error) if error.is_server_gone() => {
                // A stdio server that exited is not a broken pipe: dialing it
                // again would start a different process with different state,
                // so the gone answer stays sticky for that connection.
                if self.server.transport == Transport::Stdio {
                    return Err(error);
                }
                let fresh = match self.reconnect(&conn) {
                    Ok(fresh) => fresh,
                    Err(reconnect_error) => {
                        // The inline attempt is the cheap one and it failed:
                        // hand the repair to the retry thread so the next
                        // window does not depend on this caller coming back.
                        self.retry.degrade();
                        self.logger.warn(&format!(
                            "server {:?}: reconnect after {method} failed: {reconnect_error}",
                            self.name
                        ));
                        return Err(error);
                    }
                };
                if method == "tools/call" {
                    return Err(error);
                }
                self.exchange_on(fresh.as_ref(), method, params)
            }
            other => other,
        }
    }

    /// Replace one dead connection with a fresh one and re-run the handshake.
    ///
    /// `failed` is the connection the caller was using. If another thread has
    /// already swapped it, this returns the current connection without dialing
    /// twice. The old connection is closed only after the new one has
    /// initialized, so a failed reconnect does not destroy a still-usable
    /// transport.
    fn reconnect(&self, failed: &Arc<dyn Conn>) -> Result<Arc<dyn Conn>, Error> {
        let _single = self
            .reconnect_lock
            .lock()
            .map_err(|_| Error::gone("reconnect lock poisoned"))?;
        self.alive()?;
        let current = self.conn()?;
        if !Arc::ptr_eq(&current, failed) {
            return Ok(current);
        }

        let fresh: Arc<dyn Conn> = match self.server.transport {
            Transport::Stdio => stdio::dial_stdio(&self.server, &self.logger)?,
            Transport::Http => http::dial_http(&self.server, &self.logger)?,
        };
        let info = match self.handshake_on(fresh.as_ref()) {
            Ok(info) => info,
            Err(error) => {
                let _ = fresh.close();
                return Err(error);
            }
        };
        if self
            .state
            .lock()
            .map_err(|_| Error::gone("state lock poisoned"))?
            .closed
        {
            let _ = fresh.close();
            return Err(Error::gone(format!(
                "server {:?}: client was closed during reconnect",
                self.name
            )));
        }

        let old = {
            let mut slot = self
                .conn
                .lock()
                .map_err(|_| Error::gone("connection lock poisoned"))?;
            if !Arc::ptr_eq(&slot, failed) {
                // Another thread replaced it between the lookup and this lock.
                let current = Arc::clone(&slot);
                drop(slot);
                let _ = fresh.close();
                return Ok(current);
            }
            std::mem::replace(&mut *slot, Arc::clone(&fresh))
        };
        if let Err(error) = old.close() {
            self.logger.debug(&format!(
                "server {:?}: closing replaced connection: {error}",
                self.name
            ));
        }
        {
            let mut state = self
                .state
                .lock()
                .map_err(|_| Error::gone("state lock poisoned"))?;
            state.initialized = true;
            state.info = Some(info);
        }
        self.logger.warn(&format!(
            "server {:?}: reconnected after transport loss",
            self.name
        ));
        Ok(fresh)
    }

    /// Retry the current connection from outside a call. Used by the retry
    /// thread: it has no failed connection to compare against, so it takes
    /// whatever is in the slot. `reconnect` still refuses to dial twice when
    /// another thread has already swapped it.
    fn reconnect_current(&self) -> Result<(), Error> {
        let current = self.conn()?;
        self.reconnect(&current).map(|_| ())
    }

    /// The handshake on a specific connection, used by both `initialize` and
    /// reconnect. It deliberately does not touch `state`: the caller decides
    /// whether this connection becomes the live one.
    fn handshake_on(&self, conn: &dyn Conn) -> Result<ServerInfo, Error> {
        #[derive(Serialize)]
        struct InitializeParams {
            #[serde(rename = "protocolVersion")]
            protocol_version: String,
            capabilities: Value,
            #[serde(rename = "clientInfo")]
            client_info: ClientInfo,
        }
        #[derive(Serialize)]
        struct ClientInfo {
            name: String,
            version: String,
        }
        #[derive(Deserialize)]
        struct InitializeResult {
            #[serde(rename = "protocolVersion")]
            protocol_version: String,
            #[serde(rename = "serverInfo")]
            server_info: ServerInfo,
            #[serde(default)]
            capabilities: Value,
        }

        let params = InitializeParams {
            protocol_version: PROTOCOL_VERSION.to_string(),
            capabilities: serde_json::json!({}),
            client_info: ClientInfo {
                name: CLIENT_NAME.to_string(),
                version: CLIENT_VERSION.to_string(),
            },
        };
        let result: InitializeResult = self.exchange_on(
            conn,
            "initialize",
            Some(serde_json::to_value(params).map_err(Error::from)?),
        )?;
        if result.protocol_version != PROTOCOL_VERSION {
            return Err(Error::ProtocolVersion {
                expected: PROTOCOL_VERSION.to_string(),
                actual: result.protocol_version,
            });
        }
        conn.set_protocol(PROTOCOL_VERSION);
        let mut server_info = result.server_info;
        server_info.capabilities = result.capabilities;
        let notification = jsonrpc::encode_notification("notifications/initialized", None)?;
        let deadline = std::time::Instant::now() + self.timeout;
        conn.notify(deadline, "notifications/initialized", &notification)?;
        if change_surface(&server_info.capabilities) {
            conn.start_notifications();
        }
        Ok(server_info)
    }
}

/// The retry loop, split from the thread spawn so a test can drive it with a
/// fake reconnect. It waits on the condvar instead of sleeping, so `close`
/// stops it without waiting out a 30 s backoff.
fn retry_loop(
    retry: Arc<Retry>,
    cfg: Reconnect,
    name: String,
    logger: Arc<dyn Logger>,
    mut attempt: impl FnMut() -> Result<(), Error>,
) {
    let mut state = match retry.state.lock() {
        Ok(state) => state,
        Err(_) => return,
    };
    loop {
        while !state.degraded && !state.shutdown {
            state = match retry.wake.wait(state) {
                Ok(state) => state,
                Err(_) => return,
            };
        }
        if state.shutdown {
            return;
        }
        if state.attempts >= cfg.max_attempts {
            state.gave_up = true;
            state.degraded = false;
            logger.warn(&format!(
                "server {name:?}: background reconnect gave up after {} attempts; \
                 the next call still tries once",
                state.attempts
            ));
            continue;
        }
        let delay = cfg.delay(state.attempts);
        drop(state);
        let deadline = std::time::Instant::now() + delay;
        state = match retry.state.lock() {
            Ok(state) => state,
            Err(_) => return,
        };
        loop {
            if state.shutdown {
                return;
            }
            let now = std::time::Instant::now();
            if now >= deadline {
                break;
            }
            state = match retry.wake.wait_timeout(state, deadline - now) {
                Ok((state, _)) => state,
                Err(_) => return,
            };
        }
        drop(state);
        let outcome = attempt();
        state = match retry.state.lock() {
            Ok(state) => state,
            Err(_) => return,
        };
        match outcome {
            Ok(()) => {
                if state.attempts > 0 {
                    logger.warn(&format!(
                        "server {name:?}: reconnected in the background after {} attempts",
                        state.attempts
                    ));
                }
                state.attempts = 0;
                state.gave_up = false;
                state.degraded = false;
            }
            Err(error) => {
                state.attempts += 1;
                logger.debug(&format!(
                    "server {name:?}: background reconnect attempt {} failed: {error}",
                    state.attempts
                ));
            }
        }
    }
}

impl Client for ClientImpl {
    fn initialize(&mut self) -> Result<ServerInfo, Error> {
        self.alive()?;
        {
            let mut state = self
                .state
                .lock()
                .map_err(|_| Error::gone("state lock poisoned"))?;
            if state.initialized {
                return Err(Error::protocol(format!(
                    "server {:?}: already initialized",
                    self.name
                )));
            }
            if state.initializing {
                return Err(Error::protocol(format!(
                    "server {:?}: initialize already in progress",
                    self.name
                )));
            }
            state.initializing = true;
        }
        let finish = |result: Result<ServerInfo, Error>| {
            let mut state = self
                .state
                .lock()
                .map_err(|_| Error::gone("state lock poisoned"))?;
            state.initializing = false;
            if let Ok(info) = &result {
                state.initialized = true;
                state.info = Some(info.clone());
            }
            result
        };

        let conn = self.conn()?;
        let result = self.handshake_on(conn.as_ref());
        finish(result)
    }

    fn tools(&mut self) -> Result<Vec<ToolDef>, Error> {
        self.require_initialized("tools/list")?;
        #[derive(Deserialize)]
        struct ToolsListResult {
            #[serde(default)]
            tools: Vec<ToolDef>,
            #[serde(default, rename = "nextCursor")]
            next_cursor: String,
        }
        let mut all = Vec::new();
        let mut cursor = String::new();
        for _ in 0..MAX_TOOL_PAGES {
            let params = if cursor.is_empty() {
                None
            } else {
                Some(serde_json::json!({ "cursor": cursor }))
            };
            let page: ToolsListResult = self.exchange("tools/list", params)?;
            all.extend(page.tools);
            if page.next_cursor.is_empty() {
                return Ok(all);
            }
            cursor = page.next_cursor;
        }
        Err(Error::protocol(format!(
            "server {:?}: tools/list did not finish within {MAX_TOOL_PAGES} pages",
            self.name
        )))
    }

    fn call(&mut self, name: &str, args: Value) -> Result<CallResult, Error> {
        if name.trim().is_empty() {
            return Err(Error::protocol("tools/call: empty tool name"));
        }
        self.require_initialized("tools/call")?;
        let arguments = if args.is_null() {
            serde_json::json!({})
        } else {
            args
        };
        let params = serde_json::json!({ "name": name, "arguments": arguments });
        self.exchange("tools/call", Some(params))
    }

    fn resources(&mut self) -> Result<Vec<ResourceDef>, Error> {
        self.require_initialized("resources/list")?;
        #[derive(Deserialize)]
        struct ListResult {
            #[serde(default)]
            resources: Vec<ResourceDef>,
            #[serde(default, rename = "nextCursor")]
            next_cursor: String,
            #[serde(default, rename = "next_cursor")]
            next_cursor_snake: String,
        }
        let mut all = Vec::new();
        let mut cursor = String::new();
        for _ in 0..MAX_TOOL_PAGES {
            let params = if cursor.is_empty() {
                None
            } else {
                Some(serde_json::json!({ "cursor": cursor }))
            };
            let page: ListResult = self.exchange("resources/list", params)?;
            all.extend(page.resources);
            let next = if page.next_cursor.is_empty() {
                page.next_cursor_snake
            } else {
                page.next_cursor
            };
            if next.is_empty() {
                return Ok(all);
            }
            cursor = next;
        }
        Err(Error::protocol(format!(
            "server {:?}: resources/list did not finish within {MAX_TOOL_PAGES} pages",
            self.name
        )))
    }

    fn read_resource(&mut self, uri: &str) -> Result<Vec<ResourceContent>, Error> {
        if uri.trim().is_empty() {
            return Err(Error::protocol("resources/read: empty uri"));
        }
        self.require_initialized("resources/read")?;
        #[derive(Deserialize)]
        struct ReadResult {
            #[serde(default)]
            contents: Vec<ResourceContent>,
        }
        let result: ReadResult =
            self.exchange("resources/read", Some(serde_json::json!({ "uri": uri })))?;
        Ok(result.contents)
    }

    fn subscribe(&mut self, uri: &str) -> Result<(), Error> {
        if uri.trim().is_empty() {
            return Err(Error::protocol("resources/subscribe: empty uri"));
        }
        self.require_initialized("resources/subscribe")?;
        self.require_resource_subscribe("resources/subscribe")?;
        let _: Value = self.exchange(
            "resources/subscribe",
            Some(serde_json::json!({ "uri": uri })),
        )?;
        Ok(())
    }

    fn unsubscribe(&mut self, uri: &str) -> Result<(), Error> {
        if uri.trim().is_empty() {
            return Err(Error::protocol("resources/unsubscribe: empty uri"));
        }
        self.require_initialized("resources/unsubscribe")?;
        self.require_resource_subscribe("resources/unsubscribe")?;
        let _: Value = self.exchange(
            "resources/unsubscribe",
            Some(serde_json::json!({ "uri": uri })),
        )?;
        Ok(())
    }

    fn notifications(&mut self) -> Vec<Notification> {
        self.conn()
            .map(|conn| conn.take_notifications())
            .unwrap_or_default()
    }

    fn prompts(&mut self) -> Result<Vec<PromptDef>, Error> {
        self.require_initialized("prompts/list")?;
        #[derive(Deserialize)]
        struct ListResult {
            #[serde(default)]
            prompts: Vec<PromptDef>,
            #[serde(default, rename = "nextCursor")]
            next_cursor: String,
            #[serde(default, rename = "next_cursor")]
            next_cursor_snake: String,
        }
        let mut all = Vec::new();
        let mut cursor = String::new();
        for _ in 0..MAX_TOOL_PAGES {
            let params = if cursor.is_empty() {
                None
            } else {
                Some(serde_json::json!({ "cursor": cursor }))
            };
            let page: ListResult = self.exchange("prompts/list", params)?;
            all.extend(page.prompts);
            let next = if page.next_cursor.is_empty() {
                page.next_cursor_snake
            } else {
                page.next_cursor
            };
            if next.is_empty() {
                return Ok(all);
            }
            cursor = next;
        }
        Err(Error::protocol(format!(
            "server {:?}: prompts/list did not finish within {MAX_TOOL_PAGES} pages",
            self.name
        )))
    }

    fn prompt(&mut self, name: &str, arguments: Value) -> Result<PromptResult, Error> {
        if name.trim().is_empty() {
            return Err(Error::protocol("prompts/get: empty prompt name"));
        }
        self.require_initialized("prompts/get")?;
        let arguments = if arguments.is_null() {
            serde_json::json!({})
        } else {
            arguments
        };
        self.exchange(
            "prompts/get",
            Some(serde_json::json!({ "name": name, "arguments": arguments })),
        )
    }

    fn close(&mut self) -> Result<(), Error> {
        let mut guard = self
            .closed_result
            .lock()
            .map_err(|_| Error::gone("close lock poisoned"))?;
        if *guard {
            return Ok(());
        }
        // Stop the retry thread first: it must not dial again after the
        // operator asked for the client to go away.
        self.retry.shutdown();
        if let Ok(mut state) = self.state.lock() {
            state.closed = true;
            state.initializing = false;
        }
        let conn = self.conn();
        let result = match conn {
            Ok(conn) => conn.close(),
            Err(error) => Err(error),
        };
        *guard = true;
        result
    }

    fn clone_handle(&self) -> Box<dyn Client> {
        Box::new(ClientImpl {
            shared: Arc::clone(&self.shared),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn policy(initial: u64, attempts: u32) -> Reconnect {
        Reconnect {
            enabled: true,
            initial_delay_ms: initial,
            max_delay_ms: 50,
            max_attempts: attempts,
        }
    }

    fn wait_until(mut settled: impl FnMut() -> bool) -> bool {
        for _ in 0..400 {
            if settled() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        settled()
    }

    #[test]
    fn backoff_doubles_and_stops_at_the_cap() {
        let policy = Reconnect {
            enabled: true,
            initial_delay_ms: 500,
            max_delay_ms: 30_000,
            max_attempts: 10,
        };
        let waits: Vec<u128> = (0..8).map(|i| policy.delay(i).as_millis()).collect();
        assert_eq!(
            waits,
            vec![500, 1000, 2000, 4000, 8000, 16_000, 30_000, 30_000]
        );
        // An absurd attempt number saturates instead of shifting over the top.
        assert_eq!(policy.delay(u32::MAX).as_millis(), 30_000);
    }

    #[test]
    fn the_loop_keeps_trying_until_an_attempt_succeeds() {
        let retry = Arc::new(Retry::default());
        let calls = Arc::new(AtomicU32::new(0));
        let loop_retry = Arc::clone(&retry);
        let loop_calls = Arc::clone(&calls);
        std::thread::spawn(move || {
            let attempts = Arc::clone(&loop_calls);
            retry_loop(
                loop_retry,
                policy(1, 5),
                "t".to_string(),
                Arc::new(NoopLogger),
                move || {
                    let seen = attempts.fetch_add(1, Ordering::SeqCst) + 1;
                    if seen < 3 {
                        Err(Error::gone("still down"))
                    } else {
                        Ok(())
                    }
                },
            );
        });

        retry.degrade();
        assert!(wait_until(|| {
            let (remaining, gave_up, degraded) = retry.snapshot();
            remaining == 0 && !gave_up && !degraded
        }));
        retry.shutdown();
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn the_loop_gives_up_after_its_budget_and_says_so() {
        let retry = Arc::new(Retry::default());
        let calls = Arc::new(AtomicU32::new(0));
        let loop_retry = Arc::clone(&retry);
        let loop_calls = Arc::clone(&calls);
        std::thread::spawn(move || {
            let attempts = Arc::clone(&loop_calls);
            retry_loop(
                loop_retry,
                policy(1, 2),
                "t".to_string(),
                Arc::new(NoopLogger),
                move || {
                    attempts.fetch_add(1, Ordering::SeqCst);
                    Err(Error::gone("still down"))
                },
            );
        });

        retry.degrade();
        assert!(wait_until(|| retry.snapshot().1));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        retry.shutdown();
    }

    #[test]
    fn a_shutdown_stops_the_loop_mid_episode() {
        let retry = Arc::new(Retry::default());
        let calls = Arc::new(AtomicU32::new(0));
        let loop_retry = Arc::clone(&retry);
        let loop_calls = Arc::clone(&calls);
        std::thread::spawn(move || {
            let attempts = Arc::clone(&loop_calls);
            retry_loop(
                loop_retry,
                policy(5, 100),
                "t".to_string(),
                Arc::new(NoopLogger),
                move || {
                    attempts.fetch_add(1, Ordering::SeqCst);
                    Err(Error::gone("still down"))
                },
            );
        });

        retry.degrade();
        assert!(wait_until(|| calls.load(Ordering::SeqCst) >= 1));
        retry.shutdown();
        let after_shutdown = calls.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(calls.load(Ordering::SeqCst), after_shutdown);
    }

    #[test]
    fn a_new_loss_after_a_give_up_starts_a_new_episode() {
        let retry = Retry::default();
        retry.state.lock().unwrap().attempts = 4;
        retry.state.lock().unwrap().gave_up = true;
        retry.degrade();
        let (attempts, gave_up, degraded) = retry.snapshot();
        assert_eq!((attempts, gave_up, degraded), (0, false, true));
    }
}
