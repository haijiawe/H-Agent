//! `h-agent sdk`: a stdio JSON-RPC 2.0 server for external hosts.
//!
//! Framing is one JSON object per line on stdin and stdout. stdout carries
//! nothing but protocol frames; diagnostics go to stderr. The server exposes
//! the resident agent over sessions: `initialize`, `session/new`,
//! `session/resume`, `session/list`, `session/prompt`, `session/cancel`,
//! `session/close`, `ping`, and `shutdown`.
//!
//! `session/prompt` is accepted immediately (`accepted`, `queued`) and the turn
//! reports through `session/turnStarted`, `session/event`, `session/delta` and
//! `session/turnFinished` notifications, so the client can keep issuing
//! `session/cancel` and queue another prompt while a turn is running. Every
//! session owns one worker thread and one `Host`; closing the session cancels
//! the running turn and drops its runtime once the turn settles.

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use h_agent_agent::{Cancel, EventLog, EventView, Options as AgentOptions, RunResult};
use h_agent_config::Config;
use h_agent_llm::Provider;
use h_agent_runtime::{
    exec_sandbox::tool_sandbox_with_spec, wiring::system_for_with_tools, Host, Runtime,
    RuntimeOptions,
};
use h_agent_sandbox::{Mode, Spec};
use h_agent_session::Store;
use serde_json::{json, Value};

pub const USAGE: &str = "usage: h-agent sdk [flags]

Start a stdio JSON-RPC 2.0 server (one JSON object per line, stdout carries
only protocol frames, diagnostics go to stderr). Intended for embedding the
H-Agent kernel in another program without speaking HTTP.

flags:
  --workspace <dir>   default workspace for new sessions (default: cwd)
  --data-dir <dir>    data directory (default: configured data dir)
  --model <name>      default model (default: configured model)
  --mode <mode>       sandbox mode: read-only | workspace-write | full-access
                      (default: read-only)
  --help              print this text

methods:
  initialize        handshake; returns protocolVersion, serverInfo, capabilities
  ping              liveness check
  session/new       params: {workspace?, model?, mode?, system?, sessionId?}
  session/resume    params: {sessionId, workspace?, model?, mode?, system?}
  session/list      list live sessions
  session/prompt    params: {sessionId, text, system?}; returns {accepted, queued}
  session/cancel    params: {sessionId}; cancels the running turn
  session/close     params: {sessionId}; closes the session and its runtime
  shutdown          cancel all sessions and stop the server

notifications (server -> client):
  session/turnStarted   {sessionId, requestId}
  session/event         {sessionId, event: {type, turn, step, payload?}}
  session/delta         {sessionId, requestId, text}
  session/turnFinished  {sessionId, requestId, ok, stopReason, finalAnswer?, error?}

exit codes: 0 ok, 1 failure, 2 usage
";

const PROTOCOL_VERSION: &str = "1";
const EXIT_OK: i32 = 0;
const EXIT_FAILURE: i32 = 1;
const EXIT_USAGE: i32 = 2;

/// Shared stdout writer. One lock so a background turn notification can never
/// interleave bytes with a response frame.
pub type Writer = Arc<Mutex<Box<dyn Write + Send>>>;

/// Provider construction is injectable so tests can run sessions without a
/// network LLM; production passes [`crate::build_provider`].
pub struct ServerOptions {
    pub config: Config,
    pub data_dir: PathBuf,
    pub workspace: PathBuf,
    pub model: String,
    pub mode: String,
    pub provider: Arc<dyn Provider>,
    pub provider_label: String,
}

impl ServerOptions {
    fn from_config(mut config: Config, overrides: &CliOverrides) -> Result<Self, String> {
        if let Some(dir) = &overrides.data_dir {
            config.data_dir = dir.to_string_lossy().into_owned();
        }
        let data_dir = if config.data_dir.trim().is_empty() {
            crate::default_data_dir().map_err(|error| error.message().to_string())?
        } else {
            PathBuf::from(config.data_dir.trim())
        };
        let workspace = overrides
            .workspace
            .clone()
            .unwrap_or(std::env::current_dir().map_err(|error| format!("cwd: {error}"))?);
        let mode = overrides
            .mode
            .clone()
            .unwrap_or_else(|| "read-only".to_string());
        normalize_mode(&mode)?;
        let model = overrides
            .model
            .clone()
            .unwrap_or_else(|| config.model.trim().to_string());
        let (provider, provider_label) = crate::build_provider(&config)
            .map_err(|error| format!("provider: {}", error.message()))?;
        Ok(Self {
            config,
            data_dir,
            workspace,
            model,
            mode,
            provider,
            provider_label,
        })
    }
}

fn normalize_mode(mode: &str) -> Result<Mode, String> {
    match mode.trim().to_ascii_lowercase().as_str() {
        "read-only" => Ok(Mode::ReadOnly),
        "workspace-write" => Ok(Mode::WorkspaceWrite),
        "full-access" => Ok(Mode::FullAccess),
        other => Err(format!(
            "mode {other:?} is not one of read-only, workspace-write, full-access"
        )),
    }
}

fn valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 96
        && id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
        && !id.starts_with('.')
}

#[derive(Default)]
struct CliOverrides {
    workspace: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    model: Option<String>,
    mode: Option<String>,
}

fn parse_overrides(args: &[String]) -> Result<CliOverrides, (i32, String)> {
    let mut overrides = CliOverrides::default();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].clone();
        let mut value = |name: &str| -> Result<String, (i32, String)> {
            i += 1;
            args.get(i)
                .cloned()
                .ok_or_else(|| (EXIT_USAGE, format!("sdk: {name} needs a value")))
        };
        if arg == "--help" || arg == "-h" {
            return Err((EXIT_OK, USAGE.to_string()));
        } else if let Some(raw) = arg.strip_prefix("--workspace=") {
            overrides.workspace = Some(PathBuf::from(raw));
        } else if arg == "--workspace" {
            overrides.workspace = Some(PathBuf::from(value("--workspace")?));
        } else if let Some(raw) = arg.strip_prefix("--data-dir=") {
            overrides.data_dir = Some(PathBuf::from(raw));
        } else if arg == "--data-dir" {
            overrides.data_dir = Some(PathBuf::from(value("--data-dir")?));
        } else if let Some(raw) = arg.strip_prefix("--model=") {
            overrides.model = Some(raw.to_string());
        } else if arg == "--model" {
            overrides.model = Some(value("--model")?);
        } else if let Some(raw) = arg.strip_prefix("--mode=") {
            overrides.mode = Some(raw.to_string());
        } else if arg == "--mode" {
            overrides.mode = Some(value("--mode")?);
        } else {
            return Err((
                EXIT_USAGE,
                format!("sdk: unknown argument {arg:?}\n\n{USAGE}"),
            ));
        }
        i += 1;
    }
    Ok(overrides)
}

/// Entry point used by `h-agent sdk`.
pub fn run(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        let _ = stdout.write_all(USAGE.as_bytes());
        return EXIT_OK;
    }
    let overrides = match parse_overrides(args) {
        Ok(overrides) => overrides,
        Err((code, message)) => {
            if code == EXIT_OK {
                let _ = stdout.write_all(message.as_bytes());
            } else {
                let _ = writeln!(stderr, "{message}");
            }
            return code;
        }
    };
    let config =
        match h_agent_config::default_path().and_then(|path| h_agent_config::Config::load(&path)) {
            Ok(config) => config,
            Err(error) => {
                let _ = writeln!(stderr, "sdk: config: {}", error.message());
                return EXIT_FAILURE;
            }
        };
    crate::adopt_store_policy(&config);
    let options = match ServerOptions::from_config(config, &overrides) {
        Ok(options) => options,
        Err(message) => {
            let _ = writeln!(stderr, "sdk: {message}");
            return EXIT_FAILURE;
        }
    };
    let writer: Writer = Arc::new(Mutex::new(Box::new(std::io::stdout())));
    let stdin = std::io::stdin();
    let input = stdin.lock();
    match serve(input, writer, options) {
        Ok(()) => EXIT_OK,
        Err(message) => {
            let _ = writeln!(stderr, "sdk: {message}");
            EXIT_FAILURE
        }
    }
}

/// Run the line-framed JSON-RPC loop over any reader/writer pair. Returns when
/// stdin closes or a `shutdown` request is handled.
pub fn serve<R: BufRead>(input: R, writer: Writer, options: ServerOptions) -> Result<(), String> {
    let mut server = Server::new(writer, options);
    for line in input.lines() {
        let line = match line {
            Ok(line) => line,
            Err(error) => return Err(format!("read stdin: {error}")),
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if server.handle_line(trimmed) {
            break;
        }
    }
    server.close_all();
    Ok(())
}

struct Server {
    writer: Writer,
    options: ServerOptions,
    sessions: BTreeMap<String, Arc<Session>>,
}

struct Session {
    id: String,
    workspace: String,
    model: String,
    mode: String,
    tools: Vec<String>,
    shared: Arc<SessionShared>,
    sender: Sender<WorkerMessage>,
    join: Mutex<Option<JoinHandle<()>>>,
}

struct SessionShared {
    id: String,
    cancel: Cancel,
    busy: AtomicBool,
    current_request: Mutex<Option<Value>>,
}

enum WorkerMessage {
    Prompt {
        request_id: Value,
        text: String,
        system: Option<String>,
    },
    Close,
}

struct BuildSpec {
    config: Config,
    provider: Arc<dyn Provider>,
    provider_label: String,
    model: String,
    mode: Mode,
    mode_name: String,
    workspace: String,
    data_dir: PathBuf,
    session_id: String,
    system: String,
    log_path: PathBuf,
}

struct RpcError {
    code: i64,
    message: String,
}

type ReadyResult = Result<(Vec<String>, Arc<SessionShared>), String>;

impl RpcError {
    fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

fn rpc_invalid_params(message: impl Into<String>) -> RpcError {
    RpcError::new(-32602, message)
}

fn write_frame(writer: &Writer, frame: &Value) {
    let Ok(line) = serde_json::to_string(frame) else {
        return;
    };
    if let Ok(mut out) = writer.lock() {
        let _ = out.write_all(line.as_bytes());
        let _ = out.write_all(b"\n");
        let _ = out.flush();
    }
}

fn notify(writer: &Writer, method: &str, params: Value) {
    write_frame(
        writer,
        &json!({"jsonrpc": "2.0", "method": method, "params": params}),
    );
}

impl Server {
    fn new(writer: Writer, options: ServerOptions) -> Self {
        Self {
            writer,
            options,
            sessions: BTreeMap::new(),
        }
    }

    fn handle_line(&mut self, line: &str) -> bool {
        let value: Value = match serde_json::from_str(line) {
            Ok(value) => value,
            Err(error) => {
                self.respond_error(
                    Value::Null,
                    RpcError::new(-32700, format!("parse error: {error}")),
                );
                return false;
            }
        };
        if !value.is_object() {
            self.respond_error(
                Value::Null,
                RpcError::new(-32600, "invalid request: expected a JSON object"),
            );
            return false;
        }
        let id = value.get("id").cloned();
        let method = value.get("method").and_then(Value::as_str).unwrap_or("");
        if method.is_empty() {
            if let Some(id) = id {
                self.respond_error(
                    id,
                    RpcError::new(-32600, "invalid request: method is required"),
                );
            }
            return false;
        }
        // Notifications (no id) never get a response.
        let Some(id) = id else {
            return false;
        };
        let params = value.get("params").cloned().unwrap_or(Value::Null);
        match method {
            "initialize" => {
                let protocol = params
                    .get("protocolVersion")
                    .and_then(Value::as_str)
                    .unwrap_or(PROTOCOL_VERSION);
                self.respond(
                    id,
                    json!({
                        "protocolVersion": PROTOCOL_VERSION,
                        "clientProtocolVersion": protocol,
                        "serverInfo": {
                            "name": "h-agent",
                            "version": crate::version_line(),
                        },
                        "capabilities": {
                            "sessions": true,
                            "streaming": true,
                            "cancel": true,
                            "queue": true,
                            "tools": true,
                            "resume": true,
                        },
                        "defaults": {
                            "workspace": self.options.workspace.to_string_lossy(),
                            "model": self.options.model,
                            "mode": self.options.mode,
                        }
                    }),
                );
                false
            }
            "ping" => {
                self.respond(id, json!({}));
                false
            }
            "session/new" => match self.session_new(&params) {
                Ok(result) => {
                    self.respond(id, result);
                    false
                }
                Err(error) => {
                    self.respond_error(id, error);
                    false
                }
            },
            "session/resume" => match self.session_resume(&params) {
                Ok(result) => {
                    self.respond(id, result);
                    false
                }
                Err(error) => {
                    self.respond_error(id, error);
                    false
                }
            },
            "session/list" => {
                let rows: Vec<Value> = self
                    .sessions
                    .values()
                    .map(|session| {
                        json!({
                            "sessionId": session.id,
                            "workspace": session.workspace,
                            "model": session.model,
                            "mode": session.mode,
                            "busy": session.shared.busy.load(Ordering::Acquire),
                            "tools": session.tools,
                        })
                    })
                    .collect();
                self.respond(id, json!({"sessions": rows}));
                false
            }
            "session/prompt" => match self.session_prompt(&params, &id) {
                Ok(result) => {
                    self.respond(id, result);
                    false
                }
                Err(error) => {
                    self.respond_error(id, error);
                    false
                }
            },
            "session/cancel" => match self.session_cancel(&params) {
                Ok(result) => {
                    self.respond(id, result);
                    false
                }
                Err(error) => {
                    self.respond_error(id, error);
                    false
                }
            },
            "session/close" => match self.session_close(&params) {
                Ok(result) => {
                    self.respond(id, result);
                    false
                }
                Err(error) => {
                    self.respond_error(id, error);
                    false
                }
            },
            "shutdown" => {
                self.close_all();
                self.respond(id, json!({"bye": true}));
                true
            }
            other => {
                self.respond_error(
                    id,
                    RpcError::new(-32601, format!("method not found: {other}")),
                );
                false
            }
        }
    }

    fn respond(&self, id: Value, result: Value) {
        write_frame(
            &self.writer,
            &json!({"jsonrpc": "2.0", "id": id, "result": result}),
        );
    }

    fn respond_error(&self, id: Value, error: RpcError) {
        write_frame(
            &self.writer,
            &json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {"code": error.code, "message": error.message}
            }),
        );
    }

    fn mint_session_id(&self) -> Result<String, RpcError> {
        let base = crate::new_session_id()
            .map_err(|error| RpcError::new(-32000, format!("session id: {}", error.message())))?;
        Ok(format!("sdk-{base}"))
    }

    fn session_new(&mut self, params: &Value) -> Result<Value, RpcError> {
        let session_id = match params.get("sessionId").and_then(Value::as_str) {
            Some(id) => {
                if !valid_session_id(id) {
                    return Err(rpc_invalid_params(
                        "sessionId must match ^[A-Za-z0-9][A-Za-z0-9._-]{0,95}$",
                    ));
                }
                if self.sessions.contains_key(id) {
                    return Err(RpcError::new(409, format!("session {id:?} already exists")));
                }
                id.to_string()
            }
            None => self.mint_session_id()?,
        };
        self.create_session(&session_id, params, false)
    }

    fn session_resume(&mut self, params: &Value) -> Result<Value, RpcError> {
        let Some(session_id) = params.get("sessionId").and_then(Value::as_str) else {
            return Err(rpc_invalid_params("session/resume requires sessionId"));
        };
        if !valid_session_id(session_id) {
            return Err(rpc_invalid_params("sessionId is not a valid session id"));
        }
        if self.sessions.contains_key(session_id) {
            return Err(RpcError::new(
                409,
                format!("session {session_id:?} is already live"),
            ));
        }
        let log_path = self
            .options
            .data_dir
            .join("sessions")
            .join(format!("{session_id}.jsonl"));
        if !log_path.is_file() {
            return Err(RpcError::new(
                404,
                format!(
                    "session {session_id:?} has no log at {}",
                    log_path.display()
                ),
            ));
        }
        self.create_session(session_id, params, true)
    }

    fn create_session(
        &mut self,
        session_id: &str,
        params: &Value,
        resumed: bool,
    ) -> Result<Value, RpcError> {
        let workspace = match params.get("workspace").and_then(Value::as_str) {
            Some(raw) if !raw.trim().is_empty() => PathBuf::from(raw.trim()),
            _ => self.options.workspace.clone(),
        };
        let workspace = std::fs::canonicalize(&workspace).map_err(|error| {
            rpc_invalid_params(format!("workspace {}: {error}", workspace.display()))
        })?;
        let model = match params.get("model").and_then(Value::as_str) {
            Some(raw) if !raw.trim().is_empty() => raw.trim().to_string(),
            _ => self.options.model.clone(),
        };
        if model.is_empty() {
            return Err(rpc_invalid_params(
                "no model configured; set model in config, pass --model, or pass model to session/new",
            ));
        }
        let mode_name = match params.get("mode").and_then(Value::as_str) {
            Some(raw) => raw.trim().to_ascii_lowercase(),
            None => self.options.mode.clone(),
        };
        let mode = normalize_mode(&mode_name).map_err(rpc_invalid_params)?;
        let system = params
            .get("system")
            .and_then(Value::as_str)
            .unwrap_or("You are H, an agent embedded through the h-agent SDK. Answer the user directly and use tools when they help.")
            .to_string();
        let data_dir = self.options.data_dir.clone();
        let sessions_dir = data_dir.join("sessions");
        std::fs::create_dir_all(&sessions_dir).map_err(|error| {
            RpcError::new(
                -32000,
                format!("create {}: {error}", sessions_dir.display()),
            )
        })?;
        let log_path = sessions_dir.join(format!("{session_id}.jsonl"));
        let spec = BuildSpec {
            config: self.options.config.clone(),
            provider: Arc::clone(&self.options.provider),
            provider_label: self.options.provider_label.clone(),
            model: model.clone(),
            mode,
            mode_name: mode_name.clone(),
            workspace: workspace.to_string_lossy().into_owned(),
            data_dir,
            session_id: session_id.to_string(),
            system,
            log_path,
        };
        let writer = Arc::clone(&self.writer);
        let (ready_tx, ready_rx) = mpsc::channel::<ReadyResult>();
        let (sender, receiver) = mpsc::channel::<WorkerMessage>();
        let worker_writer = Arc::clone(&writer);
        let worker_session_id = session_id.to_string();
        let join = std::thread::Builder::new()
            .name(format!("h-agent-sdk-{session_id}"))
            .spawn(move || {
                run_worker(spec, worker_writer, receiver, ready_tx, worker_session_id);
            })
            .map_err(|error| RpcError::new(-32000, format!("spawn session worker: {error}")))?;
        let (tools, shared) = match ready_rx.recv() {
            Ok(Ok(built)) => built,
            Ok(Err(message)) => {
                let _ = join.join();
                return Err(RpcError::new(
                    -32000,
                    format!("session init failed: {message}"),
                ));
            }
            Err(_) => {
                let _ = join.join();
                return Err(RpcError::new(
                    -32000,
                    "session worker stopped before it was ready",
                ));
            }
        };
        let session = Arc::new(Session {
            id: session_id.to_string(),
            workspace: workspace.to_string_lossy().into_owned(),
            model: model.clone(),
            mode: mode_name.clone(),
            tools: tools.clone(),
            shared,
            sender,
            join: Mutex::new(Some(join)),
        });
        self.sessions.insert(session_id.to_string(), session);
        Ok(json!({
            "sessionId": session_id,
            "workspace": workspace.to_string_lossy(),
            "model": model,
            "mode": mode_name,
            "tools": tools,
            "resumed": resumed,
        }))
    }

    fn lookup(&self, params: &Value) -> Result<Arc<Session>, RpcError> {
        let session_id = params
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| rpc_invalid_params("sessionId is required"))?;
        self.sessions
            .get(session_id)
            .cloned()
            .ok_or_else(|| RpcError::new(404, format!("no live session {session_id:?}")))
    }

    fn session_prompt(&self, params: &Value, request_id: &Value) -> Result<Value, RpcError> {
        let session = self.lookup(params)?;
        let text = params
            .get("text")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .ok_or_else(|| rpc_invalid_params("session/prompt requires non-empty text"))?;
        let system = params
            .get("system")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let queued = session.shared.busy.load(Ordering::Acquire);
        session
            .sender
            .send(WorkerMessage::Prompt {
                request_id: request_id.clone(),
                text: text.to_string(),
                system,
            })
            .map_err(|_| RpcError::new(-32000, format!("session {:?} is closed", session.id)))?;
        Ok(json!({
            "accepted": true,
            "queued": queued,
            "sessionId": session.id,
        }))
    }

    fn session_cancel(&self, params: &Value) -> Result<Value, RpcError> {
        let session = self.lookup(params)?;
        let was_busy = session.shared.busy.load(Ordering::Acquire);
        session.shared.cancel.cancel();
        Ok(json!({
            "sessionId": session.id,
            "cancelled": was_busy,
        }))
    }

    fn session_close(&mut self, params: &Value) -> Result<Value, RpcError> {
        let session = self.lookup(params)?;
        self.sessions.remove(&session.id);
        session.shared.cancel.cancel();
        let _ = session.sender.send(WorkerMessage::Close);
        Ok(json!({"sessionId": session.id, "closed": true}))
    }

    fn close_all(&mut self) {
        let sessions: Vec<Arc<Session>> = self.sessions.values().cloned().collect();
        self.sessions.clear();
        for session in sessions {
            session.shared.cancel.cancel();
            let _ = session.sender.send(WorkerMessage::Close);
            let handle = match session.join.lock() {
                Ok(mut guard) => guard.take(),
                Err(poisoned) => poisoned.into_inner().take(),
            };
            if let Some(handle) = handle {
                let _ = handle.join();
            }
        }
    }
}

fn run_worker(
    spec: BuildSpec,
    writer: Writer,
    receiver: Receiver<WorkerMessage>,
    ready: Sender<ReadyResult>,
    session_id: String,
) {
    let (host, shared, tools) = match build_host(&spec, &writer, &session_id) {
        Ok(built) => built,
        Err(message) => {
            let _ = ready.send(Err(message));
            return;
        }
    };
    if ready.send(Ok((tools, Arc::clone(&shared)))).is_err() {
        return;
    }
    while let Ok(message) = receiver.recv() {
        match message {
            WorkerMessage::Close => break,
            WorkerMessage::Prompt {
                request_id,
                text,
                system,
            } => {
                // A cancel that arrived while this prompt was queued must not
                // poison the new turn: reset before claiming busy.
                shared.cancel.reset();
                match shared.current_request.lock() {
                    Ok(mut guard) => *guard = Some(request_id.clone()),
                    Err(poisoned) => *poisoned.into_inner() = Some(request_id.clone()),
                }
                shared.busy.store(true, Ordering::Release);
                notify(
                    &writer,
                    "session/turnStarted",
                    json!({"sessionId": session_id, "requestId": request_id}),
                );
                let (result, error) = match system.as_deref() {
                    Some(system) => host.run_with_system(&text, Some(system)),
                    None => host.run(&text),
                };
                let cancelled = shared.cancel.is_cancelled();
                let (ok, stop_reason, error_text) = match &error {
                    None => (true, "completed", None),
                    Some(error) => {
                        let message = error.message().to_string();
                        if cancelled || h_agent_agent::is_cancelled(error) {
                            (false, "cancelled", Some(message))
                        } else {
                            (false, "error", Some(message))
                        }
                    }
                };
                let finish = finish_payload(
                    &session_id,
                    &request_id,
                    &result,
                    ok,
                    stop_reason,
                    error_text,
                );
                shared.busy.store(false, Ordering::Release);
                match shared.current_request.lock() {
                    Ok(mut guard) => *guard = None,
                    Err(poisoned) => *poisoned.into_inner() = None,
                }
                notify(&writer, "session/turnFinished", finish);
            }
        }
    }
    host.close();
}

fn finish_payload(
    session_id: &str,
    request_id: &Value,
    result: &RunResult,
    ok: bool,
    stop_reason: &str,
    error: Option<String>,
) -> Value {
    let final_answer = result
        .final_answer
        .clone()
        .filter(|text| !text.is_empty())
        .or_else(|| {
            if result.last_text.is_empty() {
                None
            } else {
                Some(result.last_text.clone())
            }
        });
    let mut payload = json!({
        "sessionId": session_id,
        "requestId": request_id,
        "ok": ok,
        "stopReason": stop_reason,
    });
    if let Some(answer) = final_answer {
        payload["finalAnswer"] = json!(answer);
    }
    if let Some(error) = error {
        payload["error"] = json!(error);
    }
    payload
}

fn build_host(
    spec: &BuildSpec,
    writer: &Writer,
    session_id: &str,
) -> Result<(Host, Arc<SessionShared>, Vec<String>), String> {
    let cfg = spec.config.clone();
    let mut sandbox_spec = Spec::new(spec.mode);
    sandbox_spec.workspace = spec.workspace.clone();
    sandbox_spec.wrapper = std::env::current_exe()
        .ok()
        .map(|path| path.to_string_lossy().into_owned());
    let enforcer = h_agent_sandbox::new(sandbox_spec.clone(), None)
        .map_err(|error| format!("sandbox: {}", error.message()))?;
    let exec_sandbox = tool_sandbox_with_spec(enforcer.into(), sandbox_spec);

    let store = Arc::new(
        Store::open(
            &spec.log_path,
            h_agent_session::Options {
                ..crate::store_policy(&cfg)
            },
        )
        .map_err(|error| format!("open {}: {}", spec.log_path.display(), error.message()))?,
    );
    let log: Arc<dyn EventLog> = store;

    let runtime = Runtime::build(
        RuntimeOptions::builder(
            &cfg,
            Arc::clone(&spec.provider),
            spec.model.clone(),
            spec.data_dir.clone(),
            spec.workspace.clone(),
            spec.mode_name.clone(),
        )
        .log(Some(spec.log_path.clone()))
        .provider_name(spec.provider_label.clone())
        .exec_sandbox(Some(exec_sandbox))
        .parent_session(spec.session_id.clone())
        .build(),
    )
    .map_err(|error| format!("runtime: {}", error.message()))?;

    let tools: Vec<String> = {
        let mut names: Vec<String> = runtime.names();
        names.sort();
        names
    };
    let system = system_for_with_tools(None, &spec.system, &runtime.catalog());
    let mut options = AgentOptions::new(
        Arc::clone(&spec.provider),
        log,
        spec.model.clone(),
        spec.session_id.clone(),
        spec.workspace.clone(),
    );
    options.system = system;
    options.workbench = "general".into();
    options.provider_name = spec.provider_label.clone();
    runtime.apply_agent_defaults(&mut options);

    let cancel = options.cancel.clone();
    let shared = Arc::new(SessionShared {
        id: session_id.to_string(),
        cancel: cancel.clone(),
        busy: AtomicBool::new(false),
        current_request: Mutex::new(None),
    });

    let delta_shared = Arc::clone(&shared);
    let delta_writer = Arc::clone(writer);
    options.on_delta = Some(Arc::new(move |_turn: u32, _step: u32, text: &str| {
        let request_id = delta_shared
            .current_request
            .lock()
            .ok()
            .and_then(|guard| guard.clone());
        notify(
            &delta_writer,
            "session/delta",
            json!({
                "sessionId": delta_shared.id,
                "requestId": request_id,
                "text": text,
            }),
        );
    }));

    let event_shared = Arc::clone(&shared);
    let event_writer = Arc::clone(writer);
    let listener = Arc::new(move |view: &EventView<'_>| {
        notify(
            &event_writer,
            "session/event",
            json!({
                "sessionId": event_shared.id,
                "event": {
                    "type": view.typ,
                    "turn": view.turn,
                    "step": view.step,
                    "payload": view.payload,
                },
            }),
        );
    });
    options.dispatch = options.dispatch.clone().on_emit(listener);

    let host = Host::from_runtime(runtime, options)
        .map_err(|error| format!("host: {}", error.message()))?;
    Ok((host, shared, tools))
}

#[cfg(test)]
mod tests {
    use super::*;
    use h_agent_core::Result as CoreResult;
    use h_agent_llm::{Delta, Request, Stream};
    use std::path::Path;
    use std::sync::atomic::AtomicUsize;

    struct CountingProvider {
        calls: AtomicUsize,
    }

    struct OneShotStream {
        text: String,
        delivered: bool,
    }

    impl Provider for CountingProvider {
        fn stream(&self, _request: &Request) -> CoreResult<Box<dyn Stream>> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(OneShotStream {
                text: format!("hello-{call}"),
                delivered: false,
            }))
        }
    }

    impl Stream for OneShotStream {
        fn recv(&mut self) -> CoreResult<Option<Delta>> {
            if self.delivered {
                return Ok(None);
            }
            self.delivered = true;
            Ok(Some(Delta {
                text: self.text.clone(),
                reasoning: String::new(),
                tool_call: None,
                usage: None,
                stop_reason: Some("stop".into()),
            }))
        }

        fn close(&mut self) {}
    }

    fn test_options(dir: &Path) -> ServerOptions {
        let mut cfg = Config::defaults();
        cfg.skills.roots.clear();
        cfg.workbench.roots.clear();
        cfg.data_dir = dir.to_string_lossy().into_owned();
        ServerOptions {
            config: cfg,
            data_dir: dir.to_path_buf(),
            workspace: dir.to_path_buf(),
            model: "test-model".into(),
            mode: "read-only".into(),
            provider: Arc::new(CountingProvider {
                calls: AtomicUsize::new(0),
            }),
            provider_label: "test".into(),
        }
    }

    fn buffer_writer() -> (Writer, Arc<Mutex<Vec<u8>>>) {
        let buffer = Arc::new(Mutex::new(Vec::new()));
        struct Shared(Arc<Mutex<Vec<u8>>>);
        impl Write for Shared {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0
                    .lock()
                    .map_err(|_| std::io::Error::other("poisoned"))?
                    .extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        (
            Arc::new(Mutex::new(Box::new(Shared(Arc::clone(&buffer))))),
            buffer,
        )
    }

    fn parse_frames(buffer: &Arc<Mutex<Vec<u8>>>) -> Vec<Value> {
        let bytes = buffer.lock().expect("buffer").clone();
        String::from_utf8_lossy(&bytes)
            .lines()
            .filter(|line| !line.trim().is_empty())
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .collect()
    }

    #[test]
    fn initialize_and_unknown_methods_follow_jsonrpc() {
        let dir = std::env::temp_dir().join(format!("h-agent-sdk-init-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let (writer, buffer) = buffer_writer();
        let input = std::io::Cursor::new(
            b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"1\"}}\n\
              {\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n\
              {\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"nope\"}\n\
              not json\n"
                .to_vec(),
        );
        serve(input, writer, test_options(&dir)).expect("serve");
        let frames = parse_frames(&buffer);
        assert_eq!(frames.len(), 4, "{frames:?}");
        assert_eq!(frames[0]["result"]["protocolVersion"], json!("1"));
        assert_eq!(
            frames[0]["result"]["capabilities"]["streaming"],
            json!(true)
        );
        assert_eq!(frames[1]["result"], json!({}));
        assert_eq!(frames[2]["error"]["code"], json!(-32601));
        assert_eq!(frames[3]["error"]["code"], json!(-32700));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn session_ids_are_validated_against_traversal() {
        assert!(valid_session_id("sdk-2026-abc"));
        assert!(!valid_session_id("../escape"));
        assert!(!valid_session_id(".hidden"));
        assert!(!valid_session_id(""));
        assert!(normalize_mode("read-only").is_ok());
        assert!(normalize_mode("workspace-write").is_ok());
        assert!(normalize_mode("root-shell").is_err());
    }

    #[test]
    fn usage_lists_the_stdio_contract() {
        assert!(USAGE.contains("h-agent sdk"));
        assert!(USAGE.contains("session/prompt"));
        assert!(USAGE.contains("session/cancel"));
        assert!(USAGE.contains("stdout carries"));
    }

    fn wait_for_frame(
        buffer: &Arc<Mutex<Vec<u8>>>,
        predicate: impl Fn(&Value) -> bool,
    ) -> Option<Value> {
        for _ in 0..400 {
            let frames = parse_frames(buffer);
            if let Some(found) = frames.iter().find(|frame| predicate(frame)) {
                return Some(found.clone());
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        None
    }

    #[test]
    fn session_prompt_streams_deltas_and_finishes() {
        let dir = std::env::temp_dir().join(format!("h-agent-sdk-turn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let (writer, buffer) = buffer_writer();
        let mut server = Server::new(writer, test_options(&dir));
        server.handle_line(
            &json!({"jsonrpc":"2.0","id":1,"method":"session/new","params":{"sessionId":"sdk-test-turn"}})
                .to_string(),
        );
        let created = wait_for_frame(&buffer, |frame| frame.get("id") == Some(&json!(1)))
            .expect("session/new response");
        assert!(
            created.get("result").is_some(),
            "session/new failed: {created:?}"
        );
        server.handle_line(
            &json!({"jsonrpc":"2.0","id":2,"method":"session/prompt","params":{"sessionId":"sdk-test-turn","text":"hi"}})
                .to_string(),
        );
        let finished = wait_for_frame(&buffer, |frame| {
            frame.get("method") == Some(&json!("session/turnFinished"))
        })
        .expect("turnFinished notification");
        assert_eq!(finished["params"]["ok"], json!(true), "{finished:?}");
        assert_eq!(finished["params"]["stopReason"], json!("completed"));
        let saw_delta = parse_frames(&buffer)
            .iter()
            .any(|frame| frame.get("method") == Some(&json!("session/delta")));
        assert!(saw_delta, "expected at least one session/delta frame");
        let saw_event = parse_frames(&buffer)
            .iter()
            .any(|frame| frame.get("method") == Some(&json!("session/event")));
        assert!(saw_event, "expected at least one session/event frame");
        server.handle_line(
            &json!({"jsonrpc":"2.0","id":3,"method":"session/close","params":{"sessionId":"sdk-test-turn"}})
                .to_string(),
        );
        let closed = wait_for_frame(&buffer, |frame| frame.get("id") == Some(&json!(3)))
            .expect("session/close response");
        assert_eq!(closed["result"]["closed"], json!(true));
        server.close_all();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
