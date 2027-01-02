//! RPC-backed session leases: a small JSON/HTTP coordinator and client helper.
//!
//! This is a single-coordinator protocol for hosts that cannot share a trusted
//! filesystem or OS lock. It is deliberately not a consensus protocol: by
//! default the coordinator keeps lease state in memory and restarting it
//! fences every current holder until they acquire again. Starting the
//! coordinator with `--state-file <path>` persists every epoch/owner/tombstone
//! atomically, so a restart resumes active leases and monotonic epochs instead
//! of fencing them. The coordinator speaks plain HTTP
//! over a loopback or trusted private network; put TLS (or an SSH tunnel)
//! in front of it for untrusted networks and set a bearer token with
//! `H_AGENT_SESSION_LEASE_TOKEN`.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use h_agent_core::{Error, ErrorKind, Result};
use h_agent_net::{Client, ClientOptions};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::lease::is_safe_session_id;

pub const SESSION_LEASE_URL_ENV: &str = "H_AGENT_SESSION_LEASE_URL";
pub const SESSION_LEASE_TOKEN_ENV: &str = "H_AGENT_SESSION_LEASE_TOKEN";
pub const SESSION_LEASE_CA_FILE_ENV: &str = "H_AGENT_SESSION_LEASE_CA_FILE";

const MAX_HTTP_HEAD: usize = 64 << 10;
const MAX_HTTP_BODY: usize = 64 << 10;
const MAX_TTL_MS: u64 = 86_400_000;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const STATE_VERSION: u32 = 1;
const MAX_STATE_BYTES: u64 = 8 << 20;

fn lease_error(kind: ErrorKind, message: impl Into<String>) -> Error {
    Error::new(kind, message.into())
}

/// Client-side endpoint for the JSON lease protocol.
#[derive(Clone)]
pub struct RpcEndpoint {
    client: Arc<Client>,
    url: String,
    token: Option<String>,
}

impl std::fmt::Debug for RpcEndpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RpcEndpoint")
            .field("url", &self.url)
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

impl RpcEndpoint {
    /// Build an endpoint from `http(s)://host:port[/prefix]`. The URL is
    /// validated by the HTTP client on the first request.
    pub fn new(url: &str, token: Option<String>, ca_file: Option<PathBuf>) -> Result<Self> {
        let url = url.trim().trim_end_matches('/').to_string();
        if url.is_empty() {
            return Err(lease_error(
                ErrorKind::Invalid,
                format!("lease: {SESSION_LEASE_URL_ENV} is empty"),
            ));
        }
        if token
            .as_deref()
            .is_some_and(|value| value.trim().is_empty())
        {
            return Err(lease_error(
                ErrorKind::Invalid,
                format!("lease: {SESSION_LEASE_TOKEN_ENV} is empty"),
            ));
        }
        let client = Client::new(ClientOptions {
            timeout: REQUEST_TIMEOUT,
            max_bytes: MAX_HTTP_BODY + MAX_HTTP_HEAD,
            ca_file,
            ..ClientOptions::default()
        })
        .map_err(|error| {
            lease_error(
                ErrorKind::Io,
                format!("lease rpc client: {}", error.message()),
            )
        })?;
        Ok(Self {
            client: Arc::new(client),
            url,
            token,
        })
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// POST one JSON request to `/lease/<action>` and decode the JSON reply.
    pub fn call(&self, action: &str, body: &Value) -> Result<Value> {
        let endpoint = format!("{}/lease/{action}", self.url);
        let mut headers = Vec::new();
        if let Some(token) = &self.token {
            headers.push(("Authorization".to_string(), format!("Bearer {token}")));
        }
        let payload = serde_json::to_vec(body).map_err(|error| {
            lease_error(ErrorKind::Invalid, format!("lease rpc payload: {error}"))
        })?;
        let response = self
            .client
            .post_json_with_headers(&endpoint, &headers, &payload)
            .map_err(|error| {
                lease_error(
                    ErrorKind::Io,
                    format!("lease rpc request failed: {}", error.message()),
                )
            })?;
        let value: Value = serde_json::from_slice(&response.body)
            .unwrap_or_else(|_| json!({"ok": false, "message": response.error_summary()}));
        if response.is_success() {
            if value.get("ok").and_then(Value::as_bool) == Some(true) {
                return Ok(value);
            }
            return Err(lease_error(
                ErrorKind::Conflict,
                format!("lease rpc: malformed success response: {value}"),
            ));
        }
        let message = value
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| response.error_summary());
        let kind = match response.status {
            400 | 405 | 413 => ErrorKind::Invalid,
            401 | 403 | 404 => ErrorKind::Invalid,
            500 => ErrorKind::Io,
            _ => ErrorKind::Conflict,
        };
        Err(lease_error(kind, format!("lease rpc: {message}")))
    }
}

#[derive(Debug, Clone)]
enum RpcError {
    BadRequest(String),
    Conflict(String),
    Internal(String),
}

impl RpcError {
    fn status(&self) -> u16 {
        match self {
            Self::BadRequest(_) => 400,
            Self::Conflict(_) => 409,
            Self::Internal(_) => 500,
        }
    }

    fn message(&self) -> &str {
        match self {
            Self::BadRequest(message) | Self::Conflict(message) | Self::Internal(message) => {
                message
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RpcRecord {
    epoch: u64,
    owner: String,
    expires_at_ms: u64,
    active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CoordinatorState {
    version: u32,
    records: HashMap<String, RpcRecord>,
}

/// Lease state for a single coordinator. All operations are serialized by one
/// mutex, so acquire/takeover is a single atomic decision. With a state file,
/// every mutation is sealed to disk before it is acknowledged.
#[derive(Debug, Default)]
pub struct LeaseCoordinator {
    records: Mutex<HashMap<String, RpcRecord>>,
    state_file: Option<PathBuf>,
}

impl LeaseCoordinator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Build a coordinator backed by `path`. An existing state file is loaded
    /// and validated before serving; a corrupt or unsafe file fails startup
    /// instead of silently fencing or handing out leases.
    pub fn with_state_file(path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|error| {
                    lease_error(
                        ErrorKind::Io,
                        format!("lease state dir {}: {error}", parent.display()),
                    )
                })?;
            }
        }
        let records = if path.exists() {
            let meta = std::fs::metadata(&path).map_err(|error| {
                lease_error(
                    ErrorKind::Io,
                    format!("lease state {}: {error}", path.display()),
                )
            })?;
            if meta.len() > MAX_STATE_BYTES {
                return Err(lease_error(
                    ErrorKind::Invalid,
                    format!(
                        "lease state {} is too large ({} bytes)",
                        path.display(),
                        meta.len()
                    ),
                ));
            }
            let bytes = std::fs::read(&path).map_err(|error| {
                lease_error(
                    ErrorKind::Io,
                    format!("lease state {}: {error}", path.display()),
                )
            })?;
            let state: CoordinatorState = serde_json::from_slice(&bytes).map_err(|error| {
                lease_error(
                    ErrorKind::Invalid,
                    format!("lease state {} is not valid JSON: {error}", path.display()),
                )
            })?;
            if state.version != STATE_VERSION {
                return Err(lease_error(
                    ErrorKind::Invalid,
                    format!(
                        "lease state {} has unsupported version {}",
                        path.display(),
                        state.version
                    ),
                ));
            }
            for (session, record) in &state.records {
                if !is_safe_session_id(session) {
                    return Err(lease_error(
                        ErrorKind::Invalid,
                        format!("lease state {} has an unsafe session id", path.display()),
                    ));
                }
                if record.epoch == 0 {
                    return Err(lease_error(
                        ErrorKind::Invalid,
                        format!(
                            "lease state {} has epoch 0 for session {session}",
                            path.display()
                        ),
                    ));
                }
                Self::validate_owner(&record.owner).map_err(|error| {
                    lease_error(
                        ErrorKind::Invalid,
                        format!("lease state {}: {}", path.display(), error.message()),
                    )
                })?;
            }
            state.records
        } else {
            HashMap::new()
        };
        Ok(Self {
            records: Mutex::new(records),
            state_file: Some(path),
        })
    }

    fn persist_locked(
        &self,
        records: &HashMap<String, RpcRecord>,
    ) -> std::result::Result<(), RpcError> {
        let Some(path) = self.state_file.as_ref() else {
            return Ok(());
        };
        let state = CoordinatorState {
            version: STATE_VERSION,
            records: records.clone(),
        };
        let bytes = serde_json::to_vec(&state)
            .map_err(|error| RpcError::Internal(format!("lease state encode: {error}")))?;
        let temp = path.with_extension(format!("json.tmp-{}", std::process::id()));
        if let Err(error) = std::fs::write(&temp, &bytes) {
            let _ = std::fs::remove_file(&temp);
            return Err(RpcError::Internal(format!(
                "lease state write {}: {error}",
                temp.display()
            )));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o600));
        }
        match std::fs::rename(&temp, path) {
            Ok(()) => Ok(()),
            Err(_) if path.exists() => {
                if let Err(error) = std::fs::remove_file(path) {
                    let _ = std::fs::remove_file(&temp);
                    return Err(RpcError::Internal(format!(
                        "lease state replace {}: {error}",
                        path.display()
                    )));
                }
                std::fs::rename(&temp, path).map_err(|error| {
                    let _ = std::fs::remove_file(&temp);
                    RpcError::Internal(format!("lease state replace {}: {error}", path.display()))
                })
            }
            Err(error) => {
                let _ = std::fs::remove_file(&temp);
                Err(RpcError::Internal(format!(
                    "lease state write {}: {error}",
                    path.display()
                )))
            }
        }
    }

    fn now_ms() -> Result<u64> {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis() as u64)
            .map_err(|_| {
                lease_error(
                    ErrorKind::Io,
                    "lease rpc: system clock is before Unix epoch",
                )
            })
    }

    fn validate_ttl(ttl_ms: u64) -> std::result::Result<(), RpcError> {
        if ttl_ms == 0 || ttl_ms > MAX_TTL_MS {
            return Err(RpcError::BadRequest(format!(
                "lease ttlMs must be in 1..={MAX_TTL_MS}"
            )));
        }
        Ok(())
    }

    fn validate_owner(owner: &str) -> std::result::Result<(), RpcError> {
        if owner.is_empty()
            || owner.len() > 256
            || owner.bytes().any(|byte| !(0x21..=0x7e).contains(&byte))
        {
            return Err(RpcError::BadRequest(
                "lease owner must be 1..=256 printable ASCII bytes".to_string(),
            ));
        }
        Ok(())
    }

    fn validate_session(session: &str) -> std::result::Result<(), RpcError> {
        if !is_safe_session_id(session) {
            return Err(RpcError::BadRequest(
                "lease session id is not a safe name".to_string(),
            ));
        }
        Ok(())
    }

    fn acquire(
        &self,
        session: &str,
        owner: &str,
        ttl_ms: u64,
    ) -> std::result::Result<u64, RpcError> {
        Self::validate_session(session)?;
        Self::validate_owner(owner)?;
        Self::validate_ttl(ttl_ms)?;
        let now =
            Self::now_ms().map_err(|error| RpcError::BadRequest(error.message().to_string()))?;
        let mut records = self
            .records
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(current) = records.get(session) {
            if current.active && current.expires_at_ms > now {
                return Err(RpcError::Conflict(format!(
                    "session {session} is already owned by another host"
                )));
            }
        }
        let epoch = records
            .get(session)
            .map(|current| current.epoch.checked_add(1))
            .unwrap_or(Some(1))
            .ok_or_else(|| RpcError::Conflict("lease epoch overflow".to_string()))?;
        let previous = records.get(session).cloned();
        records.insert(
            session.to_string(),
            RpcRecord {
                epoch,
                owner: owner.to_string(),
                expires_at_ms: now.saturating_add(ttl_ms),
                active: true,
            },
        );
        if let Err(error) = self.persist_locked(&records) {
            if let Some(previous) = previous {
                records.insert(session.to_string(), previous);
            } else {
                records.remove(session);
            }
            return Err(error);
        }
        Ok(epoch)
    }

    fn check_current(
        records: &HashMap<String, RpcRecord>,
        session: &str,
        owner: &str,
        epoch: u64,
        now: u64,
    ) -> std::result::Result<(), RpcError> {
        let Some(current) = records.get(session) else {
            return Err(RpcError::Conflict(format!(
                "session {session} has no active lease"
            )));
        };
        if current.epoch != epoch {
            return Err(RpcError::Conflict(format!(
                "session {session} lease moved from epoch {epoch} to {}",
                current.epoch
            )));
        }
        if !current.active {
            return Err(RpcError::Conflict(format!(
                "session {session} epoch {epoch} was released"
            )));
        }
        if current.owner != owner {
            return Err(RpcError::Conflict(format!(
                "session {session} epoch {epoch} is owned by another host"
            )));
        }
        if current.expires_at_ms <= now {
            return Err(RpcError::Conflict(format!(
                "session {session} epoch {epoch} expired"
            )));
        }
        Ok(())
    }

    fn renew(
        &self,
        session: &str,
        owner: &str,
        epoch: u64,
        ttl_ms: u64,
    ) -> std::result::Result<u64, RpcError> {
        Self::validate_session(session)?;
        Self::validate_owner(owner)?;
        Self::validate_ttl(ttl_ms)?;
        let now =
            Self::now_ms().map_err(|error| RpcError::BadRequest(error.message().to_string()))?;
        let mut records = self
            .records
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Self::check_current(&records, session, owner, epoch, now)?;
        let previous = records.get(session).cloned();
        if let Some(current) = records.get_mut(session) {
            current.expires_at_ms = now.saturating_add(ttl_ms);
        }
        if let Err(error) = self.persist_locked(&records) {
            if let Some(previous) = previous {
                records.insert(session.to_string(), previous);
            }
            return Err(error);
        }
        Ok(epoch)
    }

    fn verify(&self, session: &str, owner: &str, epoch: u64) -> std::result::Result<u64, RpcError> {
        Self::validate_session(session)?;
        Self::validate_owner(owner)?;
        let now =
            Self::now_ms().map_err(|error| RpcError::BadRequest(error.message().to_string()))?;
        let records = self
            .records
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Self::check_current(&records, session, owner, epoch, now)?;
        Ok(epoch)
    }

    fn release(&self, session: &str, owner: &str, epoch: u64) -> std::result::Result<(), RpcError> {
        Self::validate_session(session)?;
        Self::validate_owner(owner)?;
        let mut records = self
            .records
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(current) = records.get_mut(session) else {
            return Err(RpcError::Conflict(format!(
                "session {session} has no active lease"
            )));
        };
        if current.epoch != epoch || current.owner != owner {
            return Err(RpcError::Conflict(format!(
                "session {session} epoch {epoch} is not owned by this host"
            )));
        }
        let previous = current.clone();
        current.active = false;
        current.expires_at_ms = 0;
        if let Err(error) = self.persist_locked(&records) {
            records.insert(session.to_string(), previous);
            return Err(error);
        }
        Ok(())
    }
}

/// Serve the JSON lease protocol on `listener` until `shutdown` is set (or
/// forever when `shutdown` is `None`). The listener is put in non-blocking
/// mode so shutdown and Ctrl-C style flips are observed without a request.
pub fn serve_lease_http(
    listener: TcpListener,
    coordinator: Arc<LeaseCoordinator>,
    token: Option<String>,
    shutdown: Option<Arc<AtomicBool>>,
) -> std::io::Result<()> {
    listener.set_nonblocking(true)?;
    loop {
        if shutdown
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
        {
            return Ok(());
        }
        match listener.accept() {
            Ok((stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
                let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
                handle_connection(stream, &coordinator, token.as_deref());
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => return Err(error),
        }
    }
}

fn handle_connection(mut stream: TcpStream, coordinator: &LeaseCoordinator, token: Option<&str>) {
    let response = match read_request(&mut stream) {
        Ok((method, _, _, _)) if method != "POST" => {
            (405, json!({"ok": false, "message": "use POST"}))
        }
        Ok((_, path, headers, body)) => {
            if let Some(expected) = token {
                let authorized = headers
                    .iter()
                    .find(|(name, _)| name == "authorization")
                    .map(|(_, value)| {
                        constant_time_eq(value.as_bytes(), format!("Bearer {expected}").as_bytes())
                    })
                    .unwrap_or(false);
                if !authorized {
                    (401, json!({"ok": false, "message": "unauthorized"}))
                } else {
                    dispatch(&path, &body, coordinator)
                }
            } else {
                dispatch(&path, &body, coordinator)
            }
        }
        Err(message) => (400, json!({"ok": false, "message": message})),
    };
    let (status, value) = response;
    let body = serde_json::to_string(&value).unwrap_or_else(|_| "{\"ok\":false}".to_string());
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        _ => "Internal Server Error",
    };
    let wire = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(wire.as_bytes());
    let _ = stream.flush();
}

type ParsedRequest = (String, String, Vec<(String, String)>, Vec<u8>);

fn read_request(stream: &mut TcpStream) -> std::result::Result<ParsedRequest, String> {
    let mut buffer = Vec::new();
    let head_end = loop {
        if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break position + 4;
        }
        if buffer.len() > MAX_HTTP_HEAD {
            return Err("request head is too large".to_string());
        }
        let mut chunk = [0u8; 4096];
        let read = stream
            .read(&mut chunk)
            .map_err(|error| format!("read request: {error}"))?;
        if read == 0 {
            return Err("connection closed before request head".to_string());
        }
        buffer.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8_lossy(&buffer[..head_end]).to_string();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts
        .next()
        .unwrap_or("")
        .split('?')
        .next()
        .unwrap_or("")
        .to_string();
    if method != "POST" {
        return Ok((method, path, Vec::new(), Vec::new()));
    }
    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
    }
    let length = headers
        .iter()
        .find(|(name, _)| name == "content-length")
        .and_then(|(_, value)| value.parse::<usize>().ok())
        .ok_or_else(|| "missing or invalid Content-Length".to_string())?;
    if length > MAX_HTTP_BODY {
        return Err("request body is too large".to_string());
    }
    let mut body = buffer[head_end..].to_vec();
    while body.len() < length {
        let mut chunk = [0u8; 4096];
        let read = stream
            .read(&mut chunk)
            .map_err(|error| format!("read request body: {error}"))?;
        if read == 0 {
            return Err("connection closed before request body".to_string());
        }
        body.extend_from_slice(&chunk[..read]);
    }
    body.truncate(length);
    Ok((method, path, headers, body))
}

fn dispatch(path: &str, body: &[u8], coordinator: &LeaseCoordinator) -> (u16, Value) {
    let value: Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(_) => {
            return (
                400,
                json!({"ok": false, "message": "request body is not JSON"}),
            )
        }
    };
    let result: std::result::Result<Value, RpcError> = match path {
        "/lease/acquire" => {
            let session = string_field(&value, "session");
            let owner = string_field(&value, "owner");
            let ttl_ms = u64_field(&value, "ttlMs");
            match (session, owner, ttl_ms) {
                (Some(session), Some(owner), Some(ttl_ms)) => coordinator
                    .acquire(session, owner, ttl_ms)
                    .map(|epoch| json!({"ok": true, "epoch": epoch})),
                _ => Err(RpcError::BadRequest(
                    "acquire needs string session, owner and u64 ttlMs".to_string(),
                )),
            }
        }
        "/lease/renew" => {
            let session = string_field(&value, "session");
            let owner = string_field(&value, "owner");
            let epoch = u64_field(&value, "epoch");
            let ttl_ms = u64_field(&value, "ttlMs");
            match (session, owner, epoch, ttl_ms) {
                (Some(session), Some(owner), Some(epoch), Some(ttl_ms)) => coordinator
                    .renew(session, owner, epoch, ttl_ms)
                    .map(|epoch| json!({"ok": true, "epoch": epoch})),
                _ => Err(RpcError::BadRequest(
                    "renew needs string session, owner, u64 epoch and ttlMs".to_string(),
                )),
            }
        }
        "/lease/verify" => {
            let session = string_field(&value, "session");
            let owner = string_field(&value, "owner");
            let epoch = u64_field(&value, "epoch");
            match (session, owner, epoch) {
                (Some(session), Some(owner), Some(epoch)) => coordinator
                    .verify(session, owner, epoch)
                    .map(|epoch| json!({"ok": true, "epoch": epoch})),
                _ => Err(RpcError::BadRequest(
                    "verify needs string session, owner and u64 epoch".to_string(),
                )),
            }
        }
        "/lease/release" => {
            let session = string_field(&value, "session");
            let owner = string_field(&value, "owner");
            let epoch = u64_field(&value, "epoch");
            match (session, owner, epoch) {
                (Some(session), Some(owner), Some(epoch)) => coordinator
                    .release(session, owner, epoch)
                    .map(|()| json!({"ok": true})),
                _ => Err(RpcError::BadRequest(
                    "release needs string session, owner and u64 epoch".to_string(),
                )),
            }
        }
        _ => return (404, json!({"ok": false, "message": "unknown lease action"})),
    };
    match result {
        Ok(value) => (200, value),
        Err(error) => (
            error.status(),
            json!({"ok": false, "message": error.message()}),
        ),
    }
}

fn string_field<'a>(value: &'a Value, name: &str) -> Option<&'a str> {
    value.get(name).and_then(Value::as_str)
}

fn u64_field(value: &Value, name: &str) -> Option<u64> {
    value.get(name).and_then(Value::as_u64)
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right) {
        diff |= a ^ b;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coordinator_acquires_fences_renews_and_releases() {
        let coordinator = LeaseCoordinator::new();
        let epoch = coordinator
            .acquire("s1", "owner-a", 10_000)
            .expect("acquire");
        assert_eq!(epoch, 1);
        assert!(coordinator.acquire("s1", "owner-b", 10_000).is_err());
        assert!(coordinator.verify("s1", "owner-b", 1).is_err());
        assert!(coordinator.verify("s1", "owner-a", 2).is_err());
        assert_eq!(coordinator.verify("s1", "owner-a", 1).expect("verify"), 1);
        assert_eq!(
            coordinator
                .renew("s1", "owner-a", 1, 10_000)
                .expect("renew"),
            1
        );
        coordinator.release("s1", "owner-a", 1).expect("release");
        assert!(coordinator.verify("s1", "owner-a", 1).is_err());
        let next = coordinator
            .acquire("s1", "owner-b", 10_000)
            .expect("takeover");
        assert_eq!(next, 2);
        assert!(coordinator.verify("s1", "owner-a", 1).is_err());
        assert!(coordinator.acquire("bad/id", "owner-a", 10_000).is_err());
        assert!(coordinator.acquire("s2", "owner-a", 0).is_err());
    }

    #[test]
    fn coordinator_takeover_after_expiry_increments_epoch() {
        let coordinator = LeaseCoordinator::new();
        coordinator.acquire("s1", "owner-a", 30).expect("acquire");
        std::thread::sleep(Duration::from_millis(60));
        assert!(coordinator.verify("s1", "owner-a", 1).is_err());
        assert!(coordinator.renew("s1", "owner-a", 1, 1000).is_err());
        let next = coordinator
            .acquire("s1", "owner-b", 10_000)
            .expect("takeover");
        assert_eq!(next, 2);
        assert!(coordinator.acquire("s1", "owner-c", 10_000).is_err());
    }

    #[test]
    fn coordinator_state_file_survives_restart_and_keeps_epochs_monotonic() {
        let dir = std::env::temp_dir().join(format!(
            "h-agent-lease-state-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        let path = dir.join("leases.json");
        let first = LeaseCoordinator::with_state_file(&path).expect("first coordinator");
        assert_eq!(first.acquire("s1", "owner-a", 10_000).expect("acquire"), 1);
        assert!(path.is_file(), "acquire must persist the state file");

        let restarted = LeaseCoordinator::with_state_file(&path).expect("restart coordinator");
        assert_eq!(
            restarted
                .verify("s1", "owner-a", 1)
                .expect("verify after restart"),
            1
        );
        assert!(restarted.acquire("s1", "owner-b", 10_000).is_err());
        restarted
            .renew("s1", "owner-a", 1, 10_000)
            .expect("renew after restart");
        restarted
            .release("s1", "owner-a", 1)
            .expect("release after restart");
        assert!(restarted.verify("s1", "owner-a", 1).is_err());

        let third = LeaseCoordinator::with_state_file(&path).expect("third coordinator");
        assert!(third.verify("s1", "owner-a", 1).is_err());
        assert_eq!(
            third
                .acquire("s1", "owner-b", 10_000)
                .expect("takeover after restart"),
            2
        );

        let bad_version = dir.join("bad-version.json");
        std::fs::write(&bad_version, r#"{"version":99,"records":{}}"#).expect("write bad version");
        assert!(LeaseCoordinator::with_state_file(&bad_version).is_err());
        let bad_json = dir.join("bad-json.json");
        std::fs::write(&bad_json, "{not json").expect("write bad json");
        assert!(LeaseCoordinator::with_state_file(&bad_json).is_err());
        let unsafe_session = dir.join("unsafe-session.json");
        std::fs::write(
            &unsafe_session,
            r#"{"version":1,"records":{"../x":{"epoch":1,"owner":"owner-a","expiresAtMs":1,"active":true}}}"#,
        )
        .expect("write unsafe session");
        assert!(LeaseCoordinator::with_state_file(&unsafe_session).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn http_server_round_trips_with_bearer_token_and_shutdown() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = listener.local_addr().expect("addr");
        let coordinator = Arc::new(LeaseCoordinator::new());
        let shutdown = Arc::new(AtomicBool::new(false));
        let server = {
            let coordinator = Arc::clone(&coordinator);
            let shutdown = Arc::clone(&shutdown);
            std::thread::spawn(move || {
                serve_lease_http(
                    listener,
                    coordinator,
                    Some("secret-token".to_string()),
                    Some(shutdown),
                )
            })
        };
        let endpoint = RpcEndpoint::new(
            &format!("http://{address}"),
            Some("secret-token".to_string()),
            None,
        )
        .expect("endpoint");
        let acquired = endpoint
            .call(
                "acquire",
                &json!({"session":"s1","owner":"owner-a","ttlMs":10_000}),
            )
            .expect("acquire");
        assert_eq!(acquired["epoch"], json!(1));
        let verified = endpoint
            .call(
                "verify",
                &json!({"session":"s1","owner":"owner-a","epoch":1}),
            )
            .expect("verify");
        assert_eq!(verified["ok"], json!(true));
        let released = endpoint
            .call(
                "release",
                &json!({"session":"s1","owner":"owner-a","epoch":1}),
            )
            .expect("release");
        assert_eq!(released["ok"], json!(true));

        let unauthorized = RpcEndpoint::new(
            &format!("http://{address}"),
            Some("wrong".to_string()),
            None,
        )
        .expect("endpoint");
        assert!(unauthorized
            .call(
                "verify",
                &json!({"session":"s1","owner":"owner-a","epoch":1})
            )
            .is_err());
        shutdown.store(true, Ordering::Relaxed);
        server
            .join()
            .expect("server thread")
            .expect("server result");
    }
}
