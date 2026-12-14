//! A second dialect on the same seam: the Agent Client Protocol.
//!
//! [`crate::backend`] speaks lines of *our* JSON — one request in, one answer
//! out — which is right for a child that is our own binary and useless for
//! someone else's agent. This module speaks ACP: JSON-RPC 2.0 over
//! newline-delimited JSON on the child's stdin/stdout, the protocol external
//! coding agents expose. One call is one process and one session:
//! `initialize`, then `session/new` (a fresh child) or `session/load` (a resumed
//! one), then `session/prompt`, collect text, stop. Nothing is reused between
//! calls, so there is no warm connection to babysit and no way for one child's
//! state to leak into the next; continuation is explicit, through the session id
//! the child published.
//!
//! **A resumed session replays its history.** `session/load` sends the earlier
//! conversation back as `session/update` notifications before it answers. Those
//! chunks are history and are dropped: the text returned is what arrived after
//! this turn's prompt, or nothing.
//!
//! **What this backend refuses, out loud.** A request it cannot honour is an
//! error naming the field, never a quietly different run:
//!
//! - `resume` without the child's session id — there is nothing to load, and
//!   starting a fresh session in its place would hand back a stranger's answer.
//! - a result `schema` — ACP has no structured-output channel, so a schema can
//!   only be dropped or faked. Neither is acceptable.
//! - a protocol version it does not speak — refused, not coerced.
//!
//! **What it cannot carry, and says so once here.** ACP v1 has no system channel,
//! so `request.system` goes in as the prompt's first text block rather than being
//! discarded. `request.model` is not sent: v1 has no request for it, so the child
//! picks its own model. That is a documented limit, not a silent substitution.
//!
//! **What it will do for the child, and what it will not.** It answers
//! `session/request_permission` (refusing by default) and serves
//! `fs/read_text_file`, confined to the directory the child was given. It does
//! **not** write files and does not run a terminal for the child: a write or a
//! shell command would act with this process's identity and leave no row in the
//! log, which is the one thing this tree does not allow. Those requests are
//! answered with a refusal that says so, not with a generic "unknown method".
//!
//! **Permissions are not this tree's to grant.** When the child asks
//! `session/request_permission`, the answer is `cancelled` by default: approving a
//! tool call on the user's behalf is exactly the decision this project does not
//! take for them. [`Permission::AllowOnce`] exists for an operator who has decided
//! otherwise; even then only an `allow_once`/`allow_always` option is chosen, and
//! a refusal is counted so a failed run can say why.
//!
//! The reader runs on its own thread and every wait is bounded by one deadline, so
//! a child that streams forever or never answers cannot hold the caller.

use crate::backend::{Backend, BackendOutcome, BackendRequest};
use agent_evolution_core::{truncate_utf8, Error, ErrorKind, Result};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

/// The ACP revision this backend speaks. A child that answers with another
/// number is refused rather than talked to in the wrong dialect.
pub const ACP_PROTOCOL_VERSION: u64 = 1;

/// How much of the child's streamed text we are willing to hold. A child that
/// narrates without end is a real failure mode; the cap turns it into a note
/// instead of an out-of-memory.
pub const MAX_TEXT_BYTES: usize = 1 << 20;

/// How long a finished child gets to exit on stdin EOF before it is killed.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(1);

/// What to answer when the child asks permission for a tool call.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Permission {
    /// Answer `cancelled` to every request. The default, because a subagent that
    /// edits files is a decision for the person running it.
    #[default]
    Reject,
    /// Choose the first `allow_once`/`allow_always` option the child offers.
    AllowOnce,
}

/// A child that speaks ACP, spawned once per call.
pub struct AcpBackend {
    program: PathBuf,
    args: Vec<String>,
    timeout: Duration,
    permission: Permission,
}

impl AcpBackend {
    pub fn new(program: impl Into<PathBuf>, args: Vec<String>) -> Self {
        AcpBackend {
            program: program.into(),
            args,
            timeout: crate::backend::DEFAULT_BACKEND_TIMEOUT,
            permission: Permission::default(),
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn with_permission(mut self, permission: Permission) -> Self {
        self.permission = permission;
        self
    }

    /// Refuse the requests this dialect cannot serve, before a process exists.
    fn check(&self, request: &BackendRequest) -> Result<()> {
        if request.op != "run" && request.op != "resume" {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!(
                    "subagent acp: this backend starts or loads one ACP session per call and \
                     cannot `{}`",
                    request.op
                ),
            ));
        }
        if request.op == "resume" && request.child.as_deref().unwrap_or("").trim().is_empty() {
            return Err(Error::new(
                ErrorKind::Invalid,
                "subagent acp: resume needs the child's ACP session id and none was given",
            ));
        }
        if request.schema.is_some() {
            return Err(Error::new(
                ErrorKind::Refused,
                "subagent acp: ACP has no structured-output channel, so the requested result \
                 schema cannot be honoured; ask for text or name a provider that speaks this \
                 tree's protocol",
            ));
        }
        Ok(())
    }

    fn drive(
        &self,
        conn: &mut Conn,
        request: &BackendRequest,
        cwd: &str,
    ) -> Result<BackendOutcome> {
        conn.stage = "initialize";
        let init = conn.request(
            "initialize",
            json!({
                "protocolVersion": ACP_PROTOCOL_VERSION,
                // `loadSession` is a promise that we can take a replayed history
                // and not confuse it with this turn's answer, which we keep.
                // `fs.readTextFile` is the one file capability this client
                // grants, confined to the child's own workspace; writes and a
                // terminal are not advertised because they are not served.
                "clientCapabilities": {
                    "loadSession": true,
                    "fs": {"readTextFile": true, "writeTextFile": false},
                },
            }),
        )?;
        if let Some(version) = init.get("protocolVersion").and_then(Value::as_u64) {
            if version != ACP_PROTOCOL_VERSION {
                return Err(Error::new(
                    ErrorKind::UnsupportedVersion,
                    format!(
                        "subagent acp: the child speaks ACP {version} but this build speaks \
                         {ACP_PROTOCOL_VERSION}"
                    ),
                ));
            }
        }

        let session_id = if request.op == "resume" {
            let child = request
                .child
                .as_deref()
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .ok_or_else(|| {
                    Error::new(
                        ErrorKind::Invalid,
                        "subagent acp: resume needs the child's ACP session id and none was given",
                    )
                })?;
            conn.stage = "session/load";
            // `session/load` replays the conversation as `session/update`
            // notifications. Those chunks are history, not an answer; collecting
            // them would return the entire transcript as this turn's text.
            conn.collect = false;
            conn.request(
                "session/load",
                json!({"sessionId": child, "cwd": cwd, "mcpServers": []}),
            )?;
            conn.collect = true;
            child.to_string()
        } else {
            conn.stage = "session/new";
            let session = conn.request("session/new", json!({"cwd": cwd, "mcpServers": []}))?;
            session
                .get("sessionId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .ok_or_else(|| {
                    Error::new(
                        ErrorKind::Refused,
                        "subagent acp: `session/new` returned no sessionId, so the prompt has \
                         nowhere to go",
                    )
                })?
                .to_string()
        };
        // Whatever path got us here, the answer is the text that arrives after the
        // prompt, and only that.
        conn.text.clear();
        conn.truncated = false;

        let mut blocks: Vec<Value> = Vec::new();
        if let Some(system) = request.system.as_deref().map(str::trim) {
            if !system.is_empty() {
                // ACP v1 has no system channel. Dropping the text would change
                // the request silently; sending it as a block is visible here and
                // in the module doc.
                blocks.push(json!({"type": "text", "text": system}));
            }
        }
        blocks.push(json!({"type": "text", "text": request.prompt}));

        conn.stage = "session/prompt";
        let result = conn.request(
            "session/prompt",
            json!({"sessionId": session_id, "prompt": blocks}),
        )?;
        let text = conn.take_text();
        let stop = result.get("stopReason").and_then(Value::as_str);
        match stop {
            Some("end_turn") => Ok(BackendOutcome::success(session_id, text, 1, 0)),
            Some(other) => Err(Error::new(
                ErrorKind::Refused,
                format!(
                    "subagent acp: the child stopped with {other:?} instead of end_turn after \
                     {} byte(s) of text{}",
                    text.len(),
                    conn.permission_note()
                ),
            )),
            None => Err(Error::new(
                ErrorKind::Refused,
                format!(
                    "subagent acp: `session/prompt` returned no stopReason after {} byte(s) of \
                     text{}",
                    text.len(),
                    conn.permission_note()
                ),
            )),
        }
    }
}

impl Backend for AcpBackend {
    fn name(&self) -> &str {
        "acp"
    }

    fn call(&self, request: &BackendRequest) -> Result<BackendOutcome> {
        self.check(request)?;
        let cwd =
            match request.workspace.as_deref().map(str::trim) {
                Some(workspace) if !workspace.is_empty() => workspace.to_string(),
                _ => return Err(Error::new(
                    ErrorKind::Invalid,
                    "subagent acp: a run needs a workspace; the child requires a cwd and there is \
                     none to send",
                )),
            };
        let mut conn = Conn::spawn(
            &self.program,
            &self.args,
            self.timeout,
            self.permission,
            Path::new(&cwd),
        )?;
        let outcome = self.drive(&mut conn, request, &cwd);
        if outcome.is_ok() {
            conn.shutdown();
        }
        outcome
    }
}

/// One live ACP conversation.
struct Conn {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: Receiver<std::io::Result<Option<String>>>,
    deadline: Instant,
    timeout: Duration,
    /// Which request we are waiting on, so a timeout says where it stopped.
    stage: &'static str,
    next_id: u64,
    text: String,
    truncated: bool,
    /// Whether streamed text belongs to this turn. False while a replayed
    /// history is arriving.
    collect: bool,
    allowed: usize,
    denied: usize,
    permission: Permission,
    /// The directory the child was given. Every `fs/read_text_file` it asks for
    /// has to resolve inside it.
    cwd: PathBuf,
}

impl Conn {
    fn spawn(
        program: &Path,
        args: &[String],
        timeout: Duration,
        permission: Permission,
        cwd: &Path,
    ) -> Result<Conn> {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| {
                Error::new(
                    ErrorKind::Io,
                    format!("subagent acp: cannot spawn {}: {e}", program.display()),
                )
            })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| Error::new(ErrorKind::Io, "subagent acp: the child has no stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error::new(ErrorKind::Io, "subagent acp: the child has no stdout"))?;
        let (tx, rx) = mpsc::channel();
        let reader = std::thread::Builder::new()
            .name("acp-reader".to_string())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                loop {
                    let mut line = String::new();
                    match reader.read_line(&mut line) {
                        Ok(0) => {
                            let _ = tx.send(Ok(None));
                            return;
                        }
                        Ok(_) if line.trim().is_empty() => continue,
                        Ok(_) => {
                            if tx.send(Ok(Some(line))).is_err() {
                                return;
                            }
                        }
                        Err(error) => {
                            let _ = tx.send(Err(error));
                            return;
                        }
                    }
                }
            });
        if let Err(error) = reader {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error::new(
                ErrorKind::Io,
                format!("subagent acp: cannot start the reader thread: {error}"),
            ));
        }
        Ok(Conn {
            child,
            stdin: Some(stdin),
            rx,
            deadline: Instant::now() + timeout,
            timeout,
            stage: "startup",
            next_id: 0,
            text: String::new(),
            truncated: false,
            collect: true,
            allowed: 0,
            denied: 0,
            permission,
            cwd: cwd.to_path_buf(),
        })
    }

    fn timed_out(&self) -> Error {
        Error::new(
            ErrorKind::Refused,
            format!(
                "subagent acp: the child did not answer `{}` within {}s",
                self.stage,
                self.timeout.as_secs()
            ),
        )
    }

    fn send(&mut self, value: &Value) -> Result<()> {
        let stage = self.stage;
        let Some(stdin) = self.stdin.as_mut() else {
            return Err(Error::new(
                ErrorKind::Io,
                format!("subagent acp: stdin is closed, so `{stage}` cannot be sent"),
            ));
        };
        let mut line = serde_json::to_string(value).map_err(|e| {
            Error::new(
                ErrorKind::Json,
                format!("subagent acp: encode `{stage}`: {e}"),
            )
        })?;
        line.push('\n');
        stdin
            .write_all(line.as_bytes())
            .and_then(|()| stdin.flush())
            .map_err(|e| {
                Error::new(
                    ErrorKind::Io,
                    format!("subagent acp: write to the child during `{stage}`: {e}"),
                )
            })
    }

    fn next_message(&mut self) -> Result<Value> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(self.timed_out());
        }
        let stage = self.stage;
        match self.rx.recv_timeout(remaining) {
            Ok(Ok(Some(line))) => serde_json::from_str(&line).map_err(|e| {
                Error::new(
                    ErrorKind::Json,
                    format!("subagent acp: the child wrote a line that is not JSON during `{stage}`: {e}"),
                )
            }),
            Ok(Ok(None)) => Err(Error::new(
                ErrorKind::Io,
                format!("subagent acp: the child closed its output during `{stage}` without answering"),
            )),
            Ok(Err(error)) => Err(Error::new(
                ErrorKind::Io,
                format!("subagent acp: read from the child during `{stage}`: {error}"),
            )),
            Err(RecvTimeoutError::Timeout) => Err(self.timed_out()),
            Err(RecvTimeoutError::Disconnected) => Err(Error::new(
                ErrorKind::Io,
                format!("subagent acp: the reader thread stopped during `{stage}`"),
            )),
        }
    }

    /// Send one JSON-RPC request and read until its response, serving whatever
    /// the agent asks or announces in between.
    fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        loop {
            let message = self.next_message()?;
            let Some(object) = message.as_object() else {
                return Err(Error::new(
                    ErrorKind::Json,
                    format!("subagent acp: the child answered `{method}` with a JSON value that is not an object"),
                ));
            };
            if let Some(peer_method) = object.get("method").and_then(Value::as_str) {
                match object.get("id") {
                    Some(peer_id) if !peer_id.is_null() => {
                        let peer_id = peer_id.clone();
                        self.answer(peer_method, &peer_id, object.get("params"))?;
                    }
                    _ => self.observe(peer_method, object.get("params")),
                }
                continue;
            }
            // We never have two requests open, so anything else is not ours.
            if object.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = object.get("error") {
                return Err(Error::new(
                    ErrorKind::Refused,
                    format!(
                        "subagent acp: the child refused `{method}`: {}",
                        describe_error(error)
                    ),
                ));
            }
            return Ok(object.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    fn reply(&mut self, id: &Value, result: Value) {
        // Best effort on purpose: a child that has already exited cannot hear the
        // answer, and the missing terminal response is the diagnosis the caller
        // needs. Reporting a broken pipe here would replace it with a worse one.
        let _ = self.send(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
    }

    fn reply_error(&mut self, id: &Value, code: i64, message: &str) {
        let _ = self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {"code": code, "message": message},
        }));
    }

    fn answer(&mut self, method: &str, id: &Value, params: Option<&Value>) -> Result<()> {
        match method {
            "session/request_permission" => {
                let choice = match self.permission {
                    Permission::AllowOnce => params
                        .and_then(|p| p.get("options"))
                        .and_then(Value::as_array)
                        .and_then(|options| {
                            options.iter().find(|option| {
                                matches!(
                                    option.get("kind").and_then(Value::as_str),
                                    Some("allow_once") | Some("allow_always")
                                )
                            })
                        })
                        .and_then(|option| option.get("optionId"))
                        .cloned(),
                    Permission::Reject => None,
                };
                match choice {
                    Some(option_id) => {
                        self.allowed += 1;
                        self.reply(
                            id,
                            json!({"outcome": {"outcome": "selected", "optionId": option_id}}),
                        );
                    }
                    None => {
                        self.denied += 1;
                        self.reply(id, json!({"outcome": {"outcome": "cancelled"}}));
                    }
                }
                Ok(())
            }
            "fs/read_text_file" => {
                match serve_read(&self.cwd, params) {
                    Ok(result) => self.reply(id, result),
                    // -32602 is "invalid params", and that is what a path outside
                    // the workspace is: a request this client cannot honour. The
                    // message says which rule it broke, so the child can adapt
                    // instead of retrying blindly.
                    Err(message) => self.reply_error(id, -32602, &message),
                }
                Ok(())
            }
            "fs/write_text_file" => {
                self.reply_error(
                    id,
                    -32601,
                    "this client grants no `fs/write_text_file`: a write belongs in the child's \
                     own tools, where this tree's policy and its log can see it",
                );
                Ok(())
            }
            terminal if terminal.starts_with("terminal/") => {
                self.reply_error(
                    id,
                    -32601,
                    &format!(
                        "this client grants no `{terminal}`: a terminal would let the child act \
                         with this process's identity, and nothing here would record it"
                    ),
                );
                Ok(())
            }
            other => {
                // A request we cannot serve is answered as method-not-found, so
                // the child fails where it asked instead of waiting forever.
                let _ = self.send(&json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {
                        "code": -32601,
                        "message": format!("this client implements no `{other}` request"),
                    },
                }));
                Ok(())
            }
        }
    }

    fn observe(&mut self, method: &str, params: Option<&Value>) {
        if method != "session/update" {
            // Notifications are informational; an extension we do not know is
            // not a reason to fail a run.
            return;
        }
        let Some(update) = params.and_then(|p| p.get("update")) else {
            return;
        };
        if update.get("sessionUpdate").and_then(Value::as_str) != Some("agent_message_chunk") {
            // Thoughts, tool calls and plans stream by; the subagent's answer is
            // the assistant text only.
            return;
        }
        if !self.collect {
            return;
        }
        if let Some(content) = update.get("content") {
            push_content(&mut self.text, content);
        }
        if self.text.len() > MAX_TEXT_BYTES {
            let kept = truncate_utf8(&self.text, MAX_TEXT_BYTES).to_string();
            self.text = kept;
            self.truncated = true;
        }
    }

    fn take_text(&mut self) -> String {
        let mut text = std::mem::take(&mut self.text);
        if self.truncated {
            text.push_str(&format!(
                "\n[acp: the child's text passed {MAX_TEXT_BYTES} bytes; this is the first \
                 {MAX_TEXT_BYTES} bytes]"
            ));
        }
        text
    }

    /// What the permission traffic looked like, for a failure message.
    fn permission_note(&self) -> String {
        if self.denied == 0 && self.allowed == 0 {
            return String::new();
        }
        format!(
            "; the child asked for permission {} time(s) ({} selected, {} refused)",
            self.denied + self.allowed,
            self.allowed,
            self.denied
        )
    }

    /// Ask the child to stop: close its stdin, then insist.
    fn shutdown(&mut self) {
        self.stdin = None;
        let deadline = Instant::now() + SHUTDOWN_GRACE;
        while Instant::now() < deadline {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(_) => break,
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        // Every early return owns the process it started.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Append the text of one ACP content block (or a list of them).
fn push_content(text: &mut String, content: &Value) {
    match content {
        Value::Array(items) => {
            for item in items {
                push_content(text, item);
            }
        }
        Value::Object(map) if map.get("type").and_then(Value::as_str) == Some("text") => {
            if let Some(piece) = map.get("text").and_then(Value::as_str) {
                text.push_str(piece);
            }
        }
        _ => {}
    }
}

/// The largest file this client will read for a child. Above it the answer is a
/// refusal that names the cap, not a silently truncated file: a partial file read
/// as complete is the kind of wrong that looks right.
const MAX_READ_BYTES: u64 = 8 << 20;

/// Serve one `fs/read_text_file`.
///
/// The child may read inside the directory it was given, and nowhere else. Both
/// sides are canonicalised before the comparison, because `..`, a symlink and a
/// drive-relative path are the three ordinary ways a path leaves a directory
/// while still looking like it is in one.
///
/// `line` is a 1-based first line and `limit` a maximum line count; without them
/// the whole file is returned. A window that is still too big is refused rather
/// than cut, and the message says to narrow the window.
fn serve_read(root: &Path, params: Option<&Value>) -> std::result::Result<Value, String> {
    let params = params.ok_or_else(|| "fs/read_text_file needs params".to_string())?;
    let raw = params
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .ok_or_else(|| "fs/read_text_file needs a `path`".to_string())?;

    let asked = Path::new(raw);
    let joined = if asked.is_absolute() {
        asked.to_path_buf()
    } else {
        root.join(asked)
    };
    let root = root.canonicalize().map_err(|error| {
        format!(
            "the workspace {} cannot be resolved, so no read can be confined to it: {error}",
            root.display()
        )
    })?;
    let target = joined
        .canonicalize()
        .map_err(|error| format!("{raw} cannot be opened: {error}"))?;
    if !target.starts_with(&root) {
        return Err(format!(
            "{raw} resolves outside the workspace {}; this client reads only inside it",
            root.display()
        ));
    }

    let size = std::fs::metadata(&target)
        .map_err(|error| format!("{raw} cannot be inspected: {error}"))?
        .len();
    if size > MAX_READ_BYTES {
        return Err(format!(
            "{raw} is {size} bytes, above the {MAX_READ_BYTES}-byte window this client reads"
        ));
    }
    let bytes = std::fs::read(&target).map_err(|error| format!("{raw} cannot be read: {error}"))?;
    let text = String::from_utf8(bytes)
        .map_err(|_| format!("{raw} is not UTF-8 text; this client serves text only"))?;

    let first = params.get("line").and_then(Value::as_u64).unwrap_or(1);
    let first = usize::try_from(first.max(1)).unwrap_or(1);
    let limit = params
        .get("limit")
        .and_then(Value::as_u64)
        .map(|limit| usize::try_from(limit).unwrap_or(usize::MAX))
        .unwrap_or(usize::MAX);

    let mut window = String::new();
    let mut lines = text.split_inclusive('\n');
    // `line` is 1-based; skip the lines before it without materialising them.
    for _ in 1..first {
        if lines.next().is_none() {
            return Ok(json!({"content": ""}));
        }
    }
    for piece in lines.take(limit) {
        window.push_str(piece);
    }
    if window.len() > MAX_TEXT_BYTES {
        return Err(format!(
            "{raw} yields {} bytes at line {first}; above the {MAX_TEXT_BYTES}-byte answer, so \
             ask for a smaller `limit`",
            window.len()
        ));
    }
    Ok(json!({"content": window}))
}

fn describe_error(error: &Value) -> String {
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("(no message)");
    match error.get("code").and_then(Value::as_i64) {
        Some(code) => format!("{code}: {message}"),
        None => message.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::descriptor::Mode;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A fresh directory to serve reads out of.
    fn workspace() -> PathBuf {
        let tag = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "agent-evolution-acp-ws-{}-{tag}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_read_inside_the_workspace_returns_the_text() {
        let root = workspace();
        std::fs::write(root.join("a.txt"), "alpha\nbeta\n").unwrap();
        let out = serve_read(&root, Some(&json!({"path": "a.txt"}))).unwrap();
        assert_eq!(out["content"], "alpha\nbeta\n");
    }

    #[test]
    fn a_read_that_leaves_the_workspace_is_refused_both_ways() {
        let root = workspace();
        let name = format!(
            "{}-secret.txt",
            root.file_name().expect("dir name").to_string_lossy()
        );
        let outside = root.parent().expect("parent").join(&name);
        std::fs::write(&outside, "secret").unwrap();

        let relative = serve_read(&root, Some(&json!({"path": format!("../{name}")})))
            .expect_err("a climb out of the workspace must be refused");
        assert!(relative.contains("outside the workspace"), "{relative}");

        let absolute_path = outside.display().to_string();
        let absolute = serve_read(&root, Some(&json!({"path": absolute_path})))
            .expect_err("an absolute path outside the workspace must be refused");
        assert!(absolute.contains("outside the workspace"), "{absolute}");

        let _ = std::fs::remove_file(&outside);
    }

    #[test]
    fn a_line_window_returns_only_that_window() {
        let root = workspace();
        std::fs::write(root.join("b.txt"), "one\ntwo\nthree\nfour\n").unwrap();
        let out = serve_read(
            &root,
            Some(&json!({"path": "b.txt", "line": 2, "limit": 2})),
        )
        .unwrap();
        assert_eq!(out["content"], "two\nthree\n");

        // A window past the end is empty, not an error: the child asked and the
        // answer is "nothing there".
        let past = serve_read(&root, Some(&json!({"path": "b.txt", "line": 9}))).unwrap();
        assert_eq!(past["content"], "");
    }

    #[test]
    fn a_read_names_what_was_wrong_with_the_request() {
        let root = workspace();
        let missing = serve_read(&root, Some(&json!({}))).unwrap_err();
        assert!(missing.contains("needs a `path`"), "{missing}");

        std::fs::write(root.join("bin.dat"), [0xff, 0xfe, 0x00]).unwrap();
        let binary = serve_read(&root, Some(&json!({"path": "bin.dat"}))).unwrap_err();
        assert!(binary.contains("not UTF-8"), "{binary}");

        let gone = serve_read(&root, Some(&json!({"path": "nope.txt"}))).unwrap_err();
        assert!(gone.contains("cannot be opened"), "{gone}");
    }

    #[test]
    fn a_content_block_and_a_list_of_them_both_contribute_text() {
        let mut text = String::new();
        push_content(&mut text, &json!({"type": "text", "text": "a"}));
        push_content(
            &mut text,
            &json!([{"type": "text", "text": "b"}, {"type": "image", "data": "x"}]),
        );
        push_content(&mut text, &json!({"type": "text", "text": 7}));
        assert_eq!(text, "ab");
    }

    /// A peer that prints a canned JSONL script and then holds its stdin open, so
    /// a request we send mid-conversation finds a reader instead of a dead pipe.
    struct Peer {
        program: String,
        args: Vec<String>,
    }

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    /// A peer that asks *us* for a file and answers with what it was given. The
    /// only way to prove a read is served over the wire rather than merely
    /// unit-tested is to have the child quote the bytes back.
    #[cfg(windows)]
    fn reading_peer() -> Peer {
        const SCRIPT: &str = r#"
while ($null -ne ($line = [Console]::In.ReadLine())) {
  $id = ''
  if ($line -match '"id":([0-9]+)') { $id = $Matches[1] }
  if ($line -like '*"method":"initialize"*') {
    [Console]::Out.WriteLine('{"jsonrpc":"2.0","id":' + $id + ',"result":{"protocolVersion":1}}')
  } elseif ($line -like '*"method":"session/new"*') {
    [Console]::Out.WriteLine('{"jsonrpc":"2.0","id":' + $id + ',"result":{"sessionId":"s"}}')
  } elseif ($line -like '*"method":"session/prompt"*') {
    [Console]::Out.WriteLine('{"jsonrpc":"2.0","id":900,"method":"fs/read_text_file","params":{"path":"a.txt"}}')
    $reply = [Console]::In.ReadLine()
    $text = ($reply | ConvertFrom-Json).result.content
    [Console]::Out.WriteLine('{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"' + $text + '"}}}}')
    [Console]::Out.WriteLine('{"jsonrpc":"2.0","id":' + $id + ',"result":{"stopReason":"end_turn"}}')
  }
  [Console]::Out.Flush()
}
"#;
        let tag = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir();
        let script = dir.join(format!(
            "agent-evolution-acp-reading-{}-{tag}.ps1",
            std::process::id()
        ));
        std::fs::write(&script, SCRIPT).unwrap();
        Peer {
            program: powershell().to_string(),
            args: vec![
                "-NoProfile".to_string(),
                "-ExecutionPolicy".to_string(),
                "Bypass".to_string(),
                "-File".to_string(),
                script.display().to_string(),
            ],
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_child_reads_a_file_inside_its_workspace_over_the_wire() {
        let root = workspace();
        std::fs::write(root.join("a.txt"), "alpha and beta").unwrap();
        let out = backend(&reading_peer())
            .call(&BackendRequest::run(
                "read a.txt and tell me",
                Mode::OneShot,
                root.display().to_string(),
            ))
            .expect("the child answers");
        assert!(out.ok);
        assert_eq!(
            out.text.as_deref(),
            Some("alpha and beta"),
            "the child must receive the bytes this client served"
        );
    }

    #[cfg(windows)]
    fn powershell() -> &'static str {
        r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"
    }

    #[cfg(windows)]
    fn peer(body: &str) -> Peer {
        let tag = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir();
        let stem = format!("agent-evolution-acp-{}-{tag}", std::process::id());
        let script = dir.join(format!("{stem}.ps1"));
        let body_path = dir.join(format!("{stem}.jsonl"));
        std::fs::write(&body_path, body).unwrap();
        std::fs::write(
            &script,
            "Get-Content -LiteralPath $args[0] | ForEach-Object { [Console]::Out.WriteLine($_) }\n\
             [Console]::Out.Flush()\n\
             $null = [Console]::In.ReadToEnd()\n",
        )
        .unwrap();
        Peer {
            program: powershell().to_string(),
            args: vec![
                "-NoProfile".to_string(),
                "-ExecutionPolicy".to_string(),
                "Bypass".to_string(),
                "-File".to_string(),
                script.display().to_string(),
                body_path.display().to_string(),
            ],
        }
    }

    #[cfg(unix)]
    fn peer(body: &str) -> Peer {
        let tag = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "agent-evolution-acp-{}-{tag}.jsonl",
            std::process::id()
        ));
        std::fs::write(&path, body).unwrap();
        Peer {
            program: "sh".to_string(),
            args: vec![
                "-c".to_string(),
                format!("cat '{}'; cat > /dev/null", path.display()),
            ],
        }
    }

    fn backend(peer: &Peer) -> AcpBackend {
        AcpBackend::new(&peer.program, peer.args.clone()).with_timeout(Duration::from_secs(30))
    }

    /// A peer that reads each request and answers by method, recording every line
    /// it was sent. A canned script cannot prove what *we* sent; this can.
    #[cfg(windows)]
    fn scripted_peer() -> (Peer, PathBuf) {
        const SCRIPT: &str = r#"
$log = $args[0]
while ($null -ne ($line = [Console]::In.ReadLine())) {
  [IO.File]::AppendAllText($log, $line + "`n")
  $id = ''
  if ($line -match '"id":([0-9]+)') { $id = $Matches[1] }
  if ($line -like '*"method":"initialize"*') {
    [Console]::Out.WriteLine('{"jsonrpc":"2.0","id":' + $id + ',"result":{"protocolVersion":1}}')
  } elseif ($line -like '*"method":"session/load"*') {
    [Console]::Out.WriteLine('{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"REPLAYED history "}}}}')
    [Console]::Out.WriteLine('{"jsonrpc":"2.0","id":' + $id + ',"result":{}}')
  } elseif ($line -like '*"method":"session/prompt"*') {
    [Console]::Out.WriteLine('{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"second answer"}}}}')
    [Console]::Out.WriteLine('{"jsonrpc":"2.0","id":' + $id + ',"result":{"stopReason":"end_turn"}}')
  }
  [Console]::Out.Flush()
}
"#;
        let tag = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir();
        let stem = format!("agent-evolution-acp-dispatch-{}-{tag}", std::process::id());
        let script = dir.join(format!("{stem}.ps1"));
        let log = dir.join(format!("{stem}.log"));
        std::fs::write(&script, SCRIPT).unwrap();
        (
            Peer {
                program: powershell().to_string(),
                args: vec![
                    "-NoProfile".to_string(),
                    "-ExecutionPolicy".to_string(),
                    "Bypass".to_string(),
                    "-File".to_string(),
                    script.display().to_string(),
                    log.display().to_string(),
                ],
            },
            log,
        )
    }

    #[cfg(unix)]
    fn scripted_peer() -> (Peer, PathBuf) {
        const SCRIPT: &str = r#"
log="$1"
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$log"
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1}}\n' "$id" ;;
    *'"method":"session/load"'*)
      printf '{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"REPLAYED history "}}}}\n'
      printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id" ;;
    *'"method":"session/prompt"'*)
      printf '{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"second answer"}}}}\n'
      printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id" ;;
  esac
done
"#;
        let tag = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir();
        let stem = format!("agent-evolution-acp-dispatch-{}-{tag}", std::process::id());
        let script = dir.join(format!("{stem}.sh"));
        let log = dir.join(format!("{stem}.log"));
        std::fs::write(&script, SCRIPT).unwrap();
        (
            Peer {
                program: "sh".to_string(),
                args: vec![script.display().to_string(), log.display().to_string()],
            },
            log,
        )
    }

    #[test]
    fn a_resume_loads_the_session_and_returns_only_this_turn() {
        let (peer, log) = scripted_peer();
        let out = backend(&peer)
            .call(&BackendRequest::resume("sess-7", "again").with_workspace("/w"))
            .unwrap();
        assert!(out.ok);
        assert_eq!(out.session_id.as_deref(), Some("sess-7"));
        assert_eq!(
            out.text.as_deref(),
            Some("second answer"),
            "the replayed history must not come back as this turn's answer"
        );

        let sent = std::fs::read_to_string(&log).unwrap();
        assert!(sent.contains("session/load"), "{sent}");
        assert!(
            sent.contains("\"loadSession\":true"),
            "a client that loads sessions must say so: {sent}"
        );
        assert!(
            !sent.contains("session/new"),
            "a resume must not also open a second session: {sent}"
        );
    }

    fn chunk(text: &str) -> String {
        json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "s",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": text},
                },
            },
        })
        .to_string()
    }

    #[test]
    fn a_handshake_opens_a_session_and_returns_the_streamed_text() {
        let mut body = String::new();
        body.push_str(
            &json!({"jsonrpc": "2.0", "id": 1, "result": {"protocolVersion": 1}}).to_string(),
        );
        body.push('\n');
        body.push_str(
            &json!({"jsonrpc": "2.0", "id": 2, "result": {"sessionId": "sess-42"}}).to_string(),
        );
        body.push('\n');
        body.push_str(&chunk("Hel"));
        body.push('\n');
        // A non-text update must be consumed, not concatenated.
        body.push_str(
            &json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {"sessionId": "s", "update": {"sessionUpdate": "tool_call", "content": {"type": "text", "text": "nope"}}},
            })
            .to_string(),
        );
        body.push('\n');
        body.push_str(&json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s", "update": {"sessionUpdate": "agent_message_chunk", "content": [{"type": "text", "text": "lo"}, {"type": "text", "text": "!"}]}}}).to_string());
        body.push('\n');
        body.push_str(
            &json!({"jsonrpc": "2.0", "id": 3, "result": {"stopReason": "end_turn"}}).to_string(),
        );
        body.push('\n');

        let peer = peer(&body);
        let out = backend(&peer)
            .call(&BackendRequest::run("hi", Mode::OneShot, "/w"))
            .unwrap();
        assert!(out.ok);
        assert_eq!(out.session_id.as_deref(), Some("sess-42"));
        assert_eq!(out.text.as_deref(), Some("Hello!"));
        assert_eq!(out.turns, 1);
    }

    #[test]
    fn a_permission_request_is_refused_and_the_run_still_finishes() {
        let mut body = String::new();
        body.push_str(
            &json!({"jsonrpc": "2.0", "id": 1, "result": {"protocolVersion": 1}}).to_string(),
        );
        body.push('\n');
        body.push_str(
            &json!({"jsonrpc": "2.0", "id": 2, "result": {"sessionId": "s"}}).to_string(),
        );
        body.push('\n');
        body.push_str(
            &json!({
                "jsonrpc": "2.0",
                "id": 100,
                "method": "session/request_permission",
                "params": {
                    "sessionId": "s",
                    "toolCall": {"kind": "edit"},
                    "options": [{"optionId": "a", "kind": "allow_once"}],
                },
            })
            .to_string(),
        );
        body.push('\n');
        body.push_str(&chunk("done"));
        body.push('\n');
        body.push_str(
            &json!({"jsonrpc": "2.0", "id": 3, "result": {"stopReason": "end_turn"}}).to_string(),
        );
        body.push('\n');

        let peer = peer(&body);
        let out = backend(&peer)
            .call(&BackendRequest::run("hi", Mode::OneShot, "/w"))
            .unwrap();
        assert!(out.ok, "a refused permission is not a transport failure");
        assert_eq!(out.text.as_deref(), Some("done"));
    }

    #[test]
    fn an_error_response_names_the_method_and_the_code() {
        let mut body = String::new();
        body.push_str(
            &json!({"jsonrpc": "2.0", "id": 1, "result": {"protocolVersion": 1}}).to_string(),
        );
        body.push('\n');
        body.push_str(
            &json!({"jsonrpc": "2.0", "id": 2, "error": {"code": -32602, "message": "cwd must be absolute"}})
                .to_string(),
        );
        body.push('\n');

        let peer = peer(&body);
        let err = backend(&peer)
            .call(&BackendRequest::run("hi", Mode::OneShot, "/w"))
            .expect_err("an error response must fail the run");
        assert!(err.message().contains("session/new"), "{}", err.message());
        assert!(err.message().contains("-32602"), "{}", err.message());
        assert!(
            err.message().contains("cwd must be absolute"),
            "{}",
            err.message()
        );
    }

    #[test]
    fn a_foreign_acp_version_is_refused_rather_than_coerced() {
        let mut body = String::new();
        body.push_str(
            &json!({"jsonrpc": "2.0", "id": 1, "result": {"protocolVersion": 9}}).to_string(),
        );
        body.push('\n');

        let peer = peer(&body);
        let err = backend(&peer)
            .call(&BackendRequest::run("hi", Mode::OneShot, "/w"))
            .expect_err("a protocol we do not speak must be refused");
        assert_eq!(err.kind(), ErrorKind::UnsupportedVersion);
        assert!(err.message().contains("ACP 9"), "{}", err.message());
    }

    #[test]
    fn a_resume_without_an_id_or_a_schema_is_refused_before_a_process_exists() {
        let backend = AcpBackend::new("a-program-that-does-not-exist-anywhere", Vec::new());
        let resume = backend
            .call(&BackendRequest::resume("", "more"))
            .expect_err("a resume with no session id must be refused");
        assert!(
            resume.message().contains("session id"),
            "{}",
            resume.message()
        );

        let mut request = BackendRequest::run("hi", Mode::OneShot, "/w");
        request.schema = Some(json!({"type": "object"}));
        let schema = backend
            .call(&request)
            .expect_err("a schema must be refused");
        assert!(
            schema.message().contains("structured-output"),
            "{}",
            schema.message()
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_silent_child_times_out_with_the_stage_it_stopped_at() {
        let backend = AcpBackend::new(
            powershell(),
            vec![
                "-NoProfile".to_string(),
                "-Command".to_string(),
                "Start-Sleep -Seconds 5".to_string(),
            ],
        )
        .with_timeout(Duration::from_millis(150));
        let started = Instant::now();
        let err = backend
            .call(&BackendRequest::run("hi", Mode::OneShot, "/w"))
            .expect_err("a silent child must time out");
        assert!(
            err.message().contains("did not answer `initialize`"),
            "{}",
            err.message()
        );
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "the deadline ran long"
        );
    }
}
