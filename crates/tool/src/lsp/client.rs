//! One language-server child, its framed request loop and the manager that
//! keeps at most four of them alive.
//!
//! The client is synchronous on purpose: a tool call is one request, and a
//! background async runtime would be a new dependency for a feature whose
//! ownership is already one thread per call. The reader thread is only there so
//! a request can time out while the child is still alive.

use std::collections::BTreeMap;
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::protocol::{file_uri, read_message, write_message};
use super::LspServer;

const MAX_CLIENTS: usize = 4;
const IDLE_LIMIT: Duration = Duration::from_secs(10 * 60);

/// A language-server process plus the channel its reader thread fills.
pub struct LspClient {
    child: Child,
    stdin: ChildStdin,
    messages: Receiver<io::Result<Value>>,
    next_id: i64,
    timeout: Duration,
    root: PathBuf,
    pub server_capabilities: Value,
}

impl LspClient {
    pub fn spawn(server: &LspServer, root: &Path) -> Result<Self, String> {
        let mut command = Command::new(&server.command);
        command.args(&server.args);
        command
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command.spawn().map_err(|err| {
            format!(
                "lsp: could not start {} ({:?}): {err}",
                server.name, server.command
            )
        })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "lsp: server stdin was not piped".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "lsp: server stdout was not piped".to_string())?;
        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .name(format!("agent-lsp-{}", server.name))
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                loop {
                    match read_message(&mut reader) {
                        Ok(Some(value)) => {
                            if tx.send(Ok(value)).is_err() {
                                return;
                            }
                        }
                        Ok(None) => {
                            let _ = tx.send(Err(io::Error::new(
                                io::ErrorKind::UnexpectedEof,
                                "lsp: server closed stdout",
                            )));
                            return;
                        }
                        Err(err) => {
                            let _ = tx.send(Err(err));
                            return;
                        }
                    }
                }
            })
            .map_err(|err| format!("lsp: reader thread: {err}"))?;

        let mut client = Self {
            child,
            stdin,
            messages: rx,
            next_id: 1,
            timeout: Duration::from_millis(server.timeout_ms.max(1000)),
            root: root.to_path_buf(),
            server_capabilities: Value::Null,
        };
        let root_uri = file_uri(root);
        let initialized = client.request(
            "initialize",
            json!({
                "processId": null,
                "clientInfo": {"name": "h-agent", "version": env!("CARGO_PKG_VERSION")},
                "rootUri": root_uri,
                "workspaceFolders": [{"uri": root_uri, "name": "workspace"}],
                "capabilities": {
                    "workspace": {"configuration": true, "workspaceFolders": true},
                    "textDocument": {
                        "documentSymbol": {"hierarchical": true},
                        "definition": {"linkSupport": true},
                        "references": {},
                        "hover": {"contentFormat": ["plaintext", "markdown"]},
                        "diagnostic": {}
                    }
                },
                "initializationOptions": null
            }),
        )?;
        client.server_capabilities = initialized
            .get("capabilities")
            .cloned()
            .unwrap_or(Value::Null);
        client.notify("initialized", json!({}))?;
        Ok(client)
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Send a request and wait for the response with the matching id. A server
    /// request such as `workspace/configuration` is answered here, because a
    /// server that waits for an answer before answering us would otherwise
    /// deadlock the call.
    pub fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        let deadline = Instant::now() + self.timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(format!("lsp: {method} timed out after {:?}", self.timeout));
            }
            let message = match self.messages.recv_timeout(left) {
                Ok(Ok(message)) => message,
                Ok(Err(err)) => return Err(format!("lsp: {method}: {err}")),
                Err(RecvTimeoutError::Timeout) => {
                    return Err(format!("lsp: {method} timed out after {:?}", self.timeout))
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(format!("lsp: {method}: server reader stopped"))
                }
            };
            if message.get("method").is_some() {
                if let Some(request_id) = message.get("id") {
                    self.answer_server(
                        request_id,
                        message.get("method").and_then(Value::as_str).unwrap_or(""),
                    )?;
                }
                continue;
            }
            if message.get("id") != Some(&json!(id)) {
                continue;
            }
            if let Some(error) = message.get("error") {
                return Err(format!(
                    "lsp: {method}: server error {}: {}",
                    error.get("code").map(Value::to_string).unwrap_or_default(),
                    error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown error")
                ));
            }
            return Ok(message.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    pub fn notify(&mut self, method: &str, params: Value) -> Result<(), String> {
        self.send(&json!({"jsonrpc": "2.0", "method": method, "params": params}))
    }

    /// Open a document, run one request, and close it. Closing after every call
    /// keeps the server from serving a stale buffer: this client never sends
    /// `didChange`, because it never writes.
    pub fn with_open_document<T>(
        &mut self,
        uri: &str,
        language_id: &str,
        text: &str,
        request: impl FnOnce(&mut Self) -> Result<T, String>,
    ) -> Result<T, String> {
        self.notify(
            "textDocument/didOpen",
            json!({
                "textDocument": {
                    "uri": uri,
                    "languageId": language_id,
                    "version": 1,
                    "text": text
                }
            }),
        )?;
        let result = request(self);
        let _ = self.notify(
            "textDocument/didClose",
            json!({"textDocument": {"uri": uri}}),
        );
        result
    }

    fn send(&mut self, value: &Value) -> Result<(), String> {
        write_message(&mut self.stdin, value).map_err(|err| format!("lsp: write: {err}"))
    }

    fn answer_server(&mut self, id: &Value, method: &str) -> Result<(), String> {
        let result = match method {
            "workspace/configuration" => json!([]),
            "workspace/workspaceFolders" => json!([{
                "uri": file_uri(&self.root),
                "name": "workspace"
            }]),
            "client/registerCapability" | "client/unregisterCapability" => Value::Null,
            "window/workDoneProgress/create" => Value::Null,
            _ => Value::Null,
        };
        self.send(&json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }
}

impl Drop for LspClient {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Entry {
    client: LspClient,
    last_used: Instant,
}

/// Keeps up to four language servers alive, keyed by server name. One manager
/// belongs to one command; dropping it kills every child it started.
pub struct LspManager {
    servers: Vec<LspServer>,
    clients: BTreeMap<String, Entry>,
}

impl LspManager {
    pub fn new(servers: Vec<LspServer>) -> Self {
        Self {
            servers,
            clients: BTreeMap::new(),
        }
    }

    pub fn servers(&self) -> &[LspServer] {
        &self.servers
    }

    pub fn client_for(&mut self, name: &str, root: &Path) -> Result<&mut LspClient, String> {
        let server = self
            .servers
            .iter()
            .find(|server| server.name == name)
            .cloned()
            .ok_or_else(|| format!("lsp: no server named {name:?} is configured"))?;
        self.evict_idle();
        if self
            .clients
            .get(name)
            .is_some_and(|entry| entry.client.root() == root)
        {
            let entry = self
                .clients
                .get_mut(name)
                .ok_or_else(|| format!("lsp: client {name:?} vanished while borrowing"))?;
            entry.last_used = Instant::now();
            return Ok(&mut entry.client);
        }
        if self.clients.contains_key(name) {
            self.clients.remove(name);
        }
        if self.clients.len() >= MAX_CLIENTS {
            if let Some(oldest) = self
                .clients
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(name, _)| name.clone())
            {
                self.clients.remove(&oldest);
            }
        }
        let client = LspClient::spawn(&server, root)?;
        let entry = self.clients.entry(name.to_string()).or_insert(Entry {
            client,
            last_used: Instant::now(),
        });
        Ok(&mut entry.client)
    }

    fn evict_idle(&mut self) {
        let now = Instant::now();
        self.clients
            .retain(|_, entry| now.duration_since(entry.last_used) < IDLE_LIMIT);
    }
}
