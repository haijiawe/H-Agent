//! HTTP coordinator/cluster for session leases: a small JSON/HTTP coordinator
//! and client helper.
//!
//! A standalone coordinator keeps lease state in memory or persists it to a
//! state file; `--peers` enables a Raft-style replicated cluster with
//! PreVote, log compaction/snapshots and joint-consensus membership changes.
//! The coordinator speaks plain HTTP over a loopback or trusted private
//! network; put TLS (or an SSH tunnel) in front of it for untrusted networks
//! and set a bearer token with `H_AGENT_SESSION_LEASE_TOKEN`.

use std::collections::{BTreeMap, HashMap};
use std::hash::{Hash, Hasher};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use h_agent_core::{Error, ErrorKind, Result};
use h_agent_net::{Client, ClientOptions};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::lease::is_safe_session_id;

mod state;
use state::{apply_committed_inner, load_state_file};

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
const HEARTBEAT_INTERVAL: Duration = Duration::from_millis(120);
const ELECTION_TIMEOUT_MIN_MS: u64 = 500;
const ELECTION_TIMEOUT_JITTER_MS: u64 = 400;
const RAFT_RPC_TIMEOUT: Duration = Duration::from_millis(200);
const MAX_APPEND_ENTRIES: usize = 64;
const MAX_STORED_RESPONSES: usize = 256;
const LOG_COMPACT_THRESHOLD: usize = 32;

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
struct LogEntry {
    term: u64,
    #[serde(default)]
    command: Option<Command>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind")]
enum Command {
    Noop,
    Acquire {
        session: String,
        owner: String,
        ttl_ms: u64,
        now_ms: u64,
    },
    Renew {
        session: String,
        owner: String,
        epoch: u64,
        ttl_ms: u64,
        now_ms: u64,
    },
    Release {
        session: String,
        owner: String,
        epoch: u64,
    },
    Membership {
        members: Vec<String>,
        #[serde(default)]
        joint: bool,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Role {
    #[default]
    Follower,
    Candidate,
    Leader,
}

struct SnapshotPayload {
    records: HashMap<String, RpcRecord>,
    members: Vec<String>,
    pending_members: Option<Vec<String>>,
    leader_commit: u64,
}

struct RaftMeta {
    term: u64,
    voted_for: Option<String>,
    log: Vec<LogEntry>,
    snapshot_index: u64,
    snapshot_term: u64,
    commit_index: u64,
    last_applied: u64,
    role: Role,
    leader_id: Option<String>,
    next_index: HashMap<String, u64>,
    match_index: HashMap<String, u64>,
}

impl RaftMeta {
    /// Absolute index of the last retained log entry, or the snapshot index
    /// when the log suffix is empty.
    fn last_index(&self) -> u64 {
        self.snapshot_index + self.log.len() as u64
    }

    fn last_term(&self) -> u64 {
        self.log
            .last()
            .map(|entry| entry.term)
            .unwrap_or(self.snapshot_term)
    }

    fn term_at(&self, index: u64) -> Option<u64> {
        if index == 0 {
            return None;
        }
        if index == self.snapshot_index {
            return (self.snapshot_index > 0).then_some(self.snapshot_term);
        }
        if index > self.snapshot_index {
            self.log
                .get((index - self.snapshot_index - 1) as usize)
                .map(|entry| entry.term)
        } else {
            None
        }
    }

    fn entry_at(&self, index: u64) -> Option<&LogEntry> {
        if index <= self.snapshot_index {
            return None;
        }
        self.log.get((index - self.snapshot_index - 1) as usize)
    }

    fn compact_to(&mut self, index: u64, term: u64) {
        if index <= self.snapshot_index || index > self.last_index() {
            return;
        }
        let drop_count = (index - self.snapshot_index) as usize;
        self.log.drain(0..drop_count.min(self.log.len()));
        self.snapshot_index = index;
        self.snapshot_term = term;
    }

    /// Replace local state with a leader snapshot, retaining a matching log
    /// suffix when the snapshot falls inside the current log.
    fn install_snapshot(
        &mut self,
        snapshot_index: u64,
        snapshot_term: u64,
        records: &mut HashMap<String, RpcRecord>,
        members: &mut Vec<String>,
        pending_members: &mut Option<Vec<String>>,
        payload: SnapshotPayload,
    ) {
        let suffix_matches = snapshot_index >= self.snapshot_index
            && self.term_at(snapshot_index) == Some(snapshot_term);
        if suffix_matches {
            let drop_count = (snapshot_index - self.snapshot_index) as usize;
            self.log.drain(0..drop_count.min(self.log.len()));
        } else {
            self.log.clear();
        }
        let old_commit = self.commit_index;
        *records = payload.records;
        if !payload.members.is_empty() {
            *members = payload.members;
        }
        *pending_members = payload.pending_members;
        self.snapshot_index = snapshot_index;
        self.snapshot_term = snapshot_term;
        self.last_applied = snapshot_index;
        self.commit_index = if suffix_matches {
            old_commit.min(self.last_index()).max(snapshot_index)
        } else {
            snapshot_index
        };
        let target_commit = payload
            .leader_commit
            .min(self.last_index())
            .max(self.commit_index);
        self.commit_index = target_commit;
    }
}

impl Default for RaftMeta {
    fn default() -> Self {
        Self {
            term: 0,
            voted_for: None,
            log: Vec::new(),
            snapshot_index: 0,
            snapshot_term: 0,
            commit_index: 0,
            last_applied: 0,
            role: Role::Follower,
            leader_id: None,
            next_index: HashMap::new(),
            match_index: HashMap::new(),
        }
    }
}

#[derive(Default)]
struct Inner {
    records: HashMap<String, RpcRecord>,
    /// Sorted cluster member base URLs including this node when it is a
    /// member. Empty on non-cluster coordinators.
    members: Vec<String>,
    /// New configuration while a joint-consensus membership change is in
    /// progress; both `members` and this list must form majorities until the
    /// final configuration entry commits.
    pending_members: Option<Vec<String>>,
    raft: RaftMeta,
    responses: BTreeMap<u64, (u16, Value)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CoordinatorState {
    version: u32,
    records: HashMap<String, RpcRecord>,
    #[serde(default)]
    term: u64,
    #[serde(default)]
    voted_for: Option<String>,
    #[serde(default)]
    log: Vec<LogEntry>,
    #[serde(default)]
    snapshot_index: u64,
    #[serde(default)]
    snapshot_term: u64,
    #[serde(default)]
    commit_index: u64,
    #[serde(default)]
    members: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_members: Option<Vec<String>>,
}

struct RuntimeState {
    election_deadline: Instant,
    last_heartbeat: Instant,
    /// Last time a valid leader AppendEntries/InstallSnapshot arrived. Kept
    /// separate from the randomized election deadline so failed PreVotes
    /// cannot keep a stale "recent leader" window alive forever.
    last_leader_contact: Option<Instant>,
    rng_state: u64,
}

struct ClusterConfig {
    id: String,
    joining: AtomicBool,
    token: Option<String>,
    client: Arc<Client>,
    forward_client: Arc<Client>,
    op_lock: Mutex<()>,
    runtime: Mutex<RuntimeState>,
}

/// Lease state for one coordinator. Without a cluster all operations are
/// serialized by one mutex, so acquire/takeover is a single atomic decision.
/// With `--peers` the coordinator runs a Raft-style replicated log: lease
/// mutations commit on a majority, followers forward client calls to the
/// current leader, and a new leader continues from the highest committed
/// epoch. With a state file, committed state and the replicated log are sealed
/// to disk before they are acknowledged.
pub struct LeaseCoordinator {
    inner: Mutex<Inner>,
    state_file: Option<PathBuf>,
    cluster: Option<ClusterConfig>,
}

impl Default for LeaseCoordinator {
    fn default() -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            state_file: None,
            cluster: None,
        }
    }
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
        let inner = load_state_file(&path)?;
        Ok(Self {
            inner: Mutex::new(inner),
            state_file: Some(path),
            cluster: None,
        })
    }

    /// Build a replicated coordinator. `id` is this node's advertised base URL
    /// (for example `http://10.0.0.1:8790`) and `peers` are the other nodes'
    /// base URLs. A state file persists the Raft term, vote, log and snapshots
    /// of applied lease records.
    pub fn with_cluster(
        state_file: Option<PathBuf>,
        id: String,
        peers: Vec<String>,
        token: Option<String>,
    ) -> Result<Self> {
        Self::with_cluster_mode(state_file, id, peers, token, false)
    }

    /// Build a replicated coordinator that starts as a non-voting joiner until
    /// it hears from a leader after being added through `/raft/membership`.
    pub fn with_cluster_joining(
        state_file: Option<PathBuf>,
        id: String,
        peers: Vec<String>,
        token: Option<String>,
    ) -> Result<Self> {
        Self::with_cluster_mode(state_file, id, peers, token, true)
    }

    fn with_cluster_mode(
        state_file: Option<PathBuf>,
        id: String,
        peers: Vec<String>,
        token: Option<String>,
        joining: bool,
    ) -> Result<Self> {
        let id = id.trim().trim_end_matches('/').to_string();
        if !is_cluster_node_id(&id) {
            return Err(lease_error(
                ErrorKind::Invalid,
                "lease cluster node id must be 1..=256 printable ASCII bytes",
            ));
        }
        let mut normalized = Vec::new();
        for peer in peers {
            let peer = peer.trim().trim_end_matches('/').to_string();
            if peer.is_empty() {
                return Err(lease_error(
                    ErrorKind::Invalid,
                    "lease cluster peer URL must not be empty",
                ));
            }
            if peer == id {
                return Err(lease_error(
                    ErrorKind::Invalid,
                    "lease cluster peer list must not include this node",
                ));
            }
            if normalized.contains(&peer) {
                return Err(lease_error(
                    ErrorKind::Invalid,
                    format!("lease cluster peer {peer} is duplicated"),
                ));
            }
            normalized.push(peer);
        }
        let mut inner = match state_file.as_deref() {
            Some(path) => load_state_file(path)?,
            None => Inner::default(),
        };
        if inner.members.is_empty() {
            let mut members = normalized.clone();
            members.push(id.clone());
            members.sort();
            inner.members = members;
        }
        let client = Client::new(ClientOptions {
            timeout: RAFT_RPC_TIMEOUT,
            max_bytes: MAX_HTTP_BODY * 8,
            ..ClientOptions::default()
        })
        .map_err(|error| {
            lease_error(
                ErrorKind::Io,
                format!("lease cluster client: {}", error.message()),
            )
        })?;
        let forward_client = Client::new(ClientOptions {
            timeout: REQUEST_TIMEOUT + Duration::from_secs(2),
            max_bytes: MAX_HTTP_BODY + MAX_HTTP_HEAD,
            ..ClientOptions::default()
        })
        .map_err(|error| {
            lease_error(
                ErrorKind::Io,
                format!("lease cluster forward client: {}", error.message()),
            )
        })?;
        let seed = election_seed(&id);
        let timeout_ms = ELECTION_TIMEOUT_MIN_MS + (seed % ELECTION_TIMEOUT_JITTER_MS);
        let now = Instant::now();
        Ok(Self {
            inner: Mutex::new(inner),
            state_file,
            cluster: Some(ClusterConfig {
                id,
                joining: AtomicBool::new(joining),
                token: token.filter(|value| !value.trim().is_empty()),
                client: Arc::new(client),
                forward_client: Arc::new(forward_client),
                op_lock: Mutex::new(()),
                runtime: Mutex::new(RuntimeState {
                    election_deadline: now + Duration::from_millis(timeout_ms),
                    last_heartbeat: now,
                    last_leader_contact: None,
                    rng_state: seed | 1,
                }),
            }),
        })
    }

    pub fn cluster_id(&self) -> Option<&str> {
        self.cluster.as_ref().map(|cluster| cluster.id.as_str())
    }

    pub fn leader_id(&self) -> Option<String> {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.raft.leader_id.clone()
    }

    fn persist_inner(&self, inner: &Inner) -> std::result::Result<(), RpcError> {
        let Some(path) = self.state_file.as_ref() else {
            return Ok(());
        };
        let state = CoordinatorState {
            version: STATE_VERSION,
            records: inner.records.clone(),
            term: inner.raft.term,
            voted_for: inner.raft.voted_for.clone(),
            log: inner.raft.log.clone(),
            snapshot_index: inner.raft.snapshot_index,
            snapshot_term: inner.raft.snapshot_term,
            commit_index: inner.raft.commit_index,
            members: inner.members.clone(),
            pending_members: inner.pending_members.clone(),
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
        if self.cluster.is_some() {
            let value = self.cluster_propose(Command::Acquire {
                session: session.to_string(),
                owner: owner.to_string(),
                ttl_ms,
                now_ms: now,
            })?;
            return value
                .get("epoch")
                .and_then(Value::as_u64)
                .ok_or_else(|| RpcError::Internal("lease acquire reply has no epoch".to_string()));
        }
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(current) = inner.records.get(session) {
            if current.active && current.expires_at_ms > now {
                return Err(RpcError::Conflict(format!(
                    "session {session} is already owned by another host"
                )));
            }
        }
        let epoch = inner
            .records
            .get(session)
            .map(|current| current.epoch.checked_add(1))
            .unwrap_or(Some(1))
            .ok_or_else(|| RpcError::Conflict("lease epoch overflow".to_string()))?;
        let previous = inner.records.get(session).cloned();
        inner.records.insert(
            session.to_string(),
            RpcRecord {
                epoch,
                owner: owner.to_string(),
                expires_at_ms: now.saturating_add(ttl_ms),
                active: true,
            },
        );
        if let Err(error) = self.persist_inner(&inner) {
            if let Some(previous) = previous {
                inner.records.insert(session.to_string(), previous);
            } else {
                inner.records.remove(session);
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
        if self.cluster.is_some() {
            let value = self.cluster_propose(Command::Renew {
                session: session.to_string(),
                owner: owner.to_string(),
                epoch,
                ttl_ms,
                now_ms: now,
            })?;
            return value
                .get("epoch")
                .and_then(Value::as_u64)
                .ok_or_else(|| RpcError::Internal("lease renew reply has no epoch".to_string()));
        }
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Self::check_current(&inner.records, session, owner, epoch, now)?;
        let previous = inner.records.get(session).cloned();
        if let Some(current) = inner.records.get_mut(session) {
            current.expires_at_ms = now.saturating_add(ttl_ms);
        }
        if let Err(error) = self.persist_inner(&inner) {
            if let Some(previous) = previous {
                inner.records.insert(session.to_string(), previous);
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
        if self.cluster.is_some() {
            return self.cluster_verify(session, owner, epoch, now);
        }
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Self::check_current(&inner.records, session, owner, epoch, now)?;
        Ok(epoch)
    }

    fn release(&self, session: &str, owner: &str, epoch: u64) -> std::result::Result<(), RpcError> {
        Self::validate_session(session)?;
        Self::validate_owner(owner)?;
        if self.cluster.is_some() {
            self.cluster_propose(Command::Release {
                session: session.to_string(),
                owner: owner.to_string(),
                epoch,
            })?;
            return Ok(());
        }
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(current) = inner.records.get_mut(session) else {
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
        if let Err(error) = self.persist_inner(&inner) {
            inner.records.insert(session.to_string(), previous);
            return Err(error);
        }
        Ok(())
    }

    fn reset_election_deadline(&self, cluster: &ClusterConfig) {
        let mut runtime = cluster
            .runtime
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        runtime.election_deadline = Self::next_election_deadline(&mut runtime);
    }

    fn note_leader_contact(&self, cluster: &ClusterConfig) {
        let mut runtime = cluster
            .runtime
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        runtime.last_leader_contact = Some(Instant::now());
        runtime.election_deadline = Self::next_election_deadline(&mut runtime);
    }

    fn next_election_deadline(runtime: &mut RuntimeState) -> Instant {
        runtime.rng_state = runtime
            .rng_state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let jitter_ms = (runtime.rng_state >> 33) % ELECTION_TIMEOUT_JITTER_MS;
        Instant::now() + Duration::from_millis(ELECTION_TIMEOUT_MIN_MS + jitter_ms)
    }

    fn step_down(&self, new_term: u64) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut changed = false;
        if new_term > inner.raft.term {
            inner.raft.term = new_term;
            inner.raft.voted_for = None;
            changed = true;
        }
        if inner.raft.role != Role::Follower {
            changed = true;
        }
        inner.raft.role = Role::Follower;
        inner.raft.leader_id = None;
        inner.raft.next_index.clear();
        inner.raft.match_index.clear();
        if changed {
            let _ = self.persist_inner(&inner);
        }
        drop(inner);
        if let Some(cluster) = self.cluster.as_ref() {
            self.reset_election_deadline(cluster);
        }
    }

    /// Drive elections and leader heartbeats. Called periodically by the HTTP
    /// server ticker; harmless on single-node coordinators.
    pub fn tick_cluster(&self) {
        let Some(cluster) = self.cluster.as_ref() else {
            return;
        };
        if cluster.joining.load(Ordering::Relaxed) {
            return;
        }
        let (role, is_member) = {
            let inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            (inner.raft.role, is_member_any(&inner, &cluster.id))
        };
        if !is_member {
            return;
        }
        if role == Role::Leader {
            let due = {
                let mut runtime = cluster
                    .runtime
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let now = Instant::now();
                if now.duration_since(runtime.last_heartbeat) >= HEARTBEAT_INTERVAL {
                    runtime.last_heartbeat = now;
                    true
                } else {
                    false
                }
            };
            if due {
                self.replicate_all();
                self.maybe_finalize_joint_membership();
            }
            return;
        }
        let due = {
            let runtime = cluster
                .runtime
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            Instant::now() >= runtime.election_deadline
        };
        if due {
            self.start_election();
        }
    }

    fn maybe_finalize_joint_membership(&self) {
        let Some(cluster) = self.cluster.as_ref() else {
            return;
        };
        if cluster.joining.load(Ordering::Relaxed) {
            return;
        }
        let Ok(_guard) = cluster.op_lock.try_lock() else {
            return;
        };
        let appended = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if inner.raft.role != Role::Leader {
                return;
            }
            let Some(pending) = inner.pending_members.clone() else {
                return;
            };
            let start = inner.raft.commit_index + 1;
            let end = inner.raft.last_index();
            let already_pending = (start..=end).any(|index| {
                inner.raft.entry_at(index).is_some_and(|entry| {
                    matches!(
                        entry.command.as_ref(),
                        Some(Command::Membership { members, joint: false }) if members == &pending
                    )
                })
            });
            if already_pending {
                return;
            }
            let term = inner.raft.term;
            inner.raft.log.push(LogEntry {
                term,
                command: Some(Command::Membership {
                    members: pending,
                    joint: false,
                }),
            });
            if let Err(error) = self.persist_inner(&inner) {
                eprintln!("lease coordinator: {}", error.message());
            }
            true
        };
        if appended {
            self.replicate_all();
        }
    }

    fn start_election(&self) {
        let Some(cluster) = self.cluster.as_ref() else {
            return;
        };
        if cluster.joining.load(Ordering::Relaxed) {
            return;
        }
        // Phase 1: PreVote asks peers whether an election could succeed
        // without bumping any term, so a partitioned node cannot disrupt a
        // healthy leader.
        let (observed_term, last_log_index, last_log_term, peers, members, pending) = {
            let inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if inner.raft.role == Role::Leader {
                return;
            }
            if !is_member_any(&inner, &cluster.id) {
                return;
            }
            {
                let runtime = cluster
                    .runtime
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if Instant::now() < runtime.election_deadline {
                    return;
                }
            }
            let peers = replication_peers(&inner, &cluster.id);
            (
                inner.raft.term,
                inner.raft.last_index(),
                inner.raft.last_term(),
                peers,
                inner.members.clone(),
                inner.pending_members.clone(),
            )
        };
        let pre_term = observed_term.saturating_add(1);
        let pre_request = VoteRequest {
            term: pre_term,
            candidate_id: cluster.id.clone(),
            last_log_index,
            last_log_term,
        };
        let pre_body = request_json(&pre_request);
        let pre_responses: Vec<(String, Value)> = std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for peer in &peers {
                let client = Arc::clone(&cluster.client);
                let peer = peer.clone();
                let body = pre_body.clone();
                let token = cluster.token.clone();
                handles.push(scope.spawn(move || {
                    peer_post(&client, &peer, "/raft/prevote", &body, token.as_deref())
                        .map(|(_, value)| (peer, value))
                }));
            }
            handles
                .into_iter()
                .filter_map(|handle| handle.join().ok().flatten())
                .collect()
        });
        let mut pre_voters = vec![cluster.id.clone()];
        for (peer, response) in &pre_responses {
            let response_term = response.get("term").and_then(Value::as_u64).unwrap_or(0);
            if response_term > observed_term {
                self.step_down(response_term);
                return;
            }
            if response.get("voteGranted").and_then(Value::as_bool) == Some(true) {
                pre_voters.push(peer.clone());
            }
        }
        if !has_quorum(&members, pending.as_deref(), |member| {
            pre_voters.iter().any(|voter| voter == member)
        }) {
            self.reset_election_deadline(cluster);
            return;
        }
        // A leader heartbeat may have arrived while PreVote responses were in
        // flight; only start the real election if the deadline is still due.
        let (term, last_log_index, last_log_term, peers, members, pending) = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if inner.raft.role == Role::Leader || inner.raft.term != observed_term {
                return;
            }
            if !is_member_any(&inner, &cluster.id) {
                return;
            }
            {
                let runtime = cluster
                    .runtime
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if Instant::now() < runtime.election_deadline {
                    return;
                }
            }
            inner.raft.term = inner.raft.term.saturating_add(1);
            inner.raft.voted_for = Some(cluster.id.clone());
            inner.raft.role = Role::Candidate;
            inner.raft.leader_id = None;
            inner.raft.next_index.clear();
            inner.raft.match_index.clear();
            if let Err(error) = self.persist_inner(&inner) {
                eprintln!("lease coordinator: {}", error.message());
            }
            self.reset_election_deadline(cluster);
            let peers = replication_peers(&inner, &cluster.id);
            (
                inner.raft.term,
                inner.raft.last_index(),
                inner.raft.last_term(),
                peers,
                inner.members.clone(),
                inner.pending_members.clone(),
            )
        };
        let request = VoteRequest {
            term,
            candidate_id: cluster.id.clone(),
            last_log_index,
            last_log_term,
        };
        let body = request_json(&request);
        let responses: Vec<(String, Value)> = std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for peer in &peers {
                let client = Arc::clone(&cluster.client);
                let peer = peer.clone();
                let body = body.clone();
                let token = cluster.token.clone();
                handles.push(scope.spawn(move || {
                    peer_post(&client, &peer, "/raft/vote", &body, token.as_deref())
                        .map(|(_, value)| (peer, value))
                }));
            }
            handles
                .into_iter()
                .filter_map(|handle| handle.join().ok().flatten())
                .collect()
        });
        let mut voters = vec![cluster.id.clone()];
        for (peer, response) in &responses {
            let response_term = response.get("term").and_then(Value::as_u64).unwrap_or(0);
            if response_term > term {
                self.step_down(response_term);
                return;
            }
            if response.get("voteGranted").and_then(Value::as_bool) == Some(true) {
                voters.push(peer.clone());
            }
        }
        if !has_quorum(&members, pending.as_deref(), |member| {
            voters.iter().any(|voter| voter == member)
        }) {
            return;
        }
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if inner.raft.role != Role::Candidate || inner.raft.term != term {
            return;
        }
        inner.raft.role = Role::Leader;
        inner.raft.leader_id = Some(cluster.id.clone());
        let next = inner.raft.last_index() + 1;
        for peer in replication_peers(&inner, &cluster.id) {
            inner.raft.next_index.insert(peer.clone(), next);
            inner.raft.match_index.insert(peer, 0);
        }
        // A no-op entry in the new term lets the leader commit entries left
        // uncommitted by a previous term once it establishes its majority.
        inner.raft.log.push(LogEntry {
            term,
            command: Some(Command::Noop),
        });
        if let Err(error) = self.persist_inner(&inner) {
            eprintln!("lease coordinator: {}", error.message());
        }
        drop(inner);
        self.replicate_all();
    }

    fn ensure_quorum(&self) -> std::result::Result<bool, RpcError> {
        let Some(cluster) = self.cluster.as_ref() else {
            return Ok(true);
        };
        let (role, term) = {
            let inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            (inner.raft.role, inner.raft.term)
        };
        if role != Role::Leader {
            return Ok(false);
        }
        let contacted = self.replicate_all();
        let (role, after_term, members, pending_members, is_member) = {
            let inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            (
                inner.raft.role,
                inner.raft.term,
                inner.members.clone(),
                inner.pending_members.clone(),
                is_member_any(&inner, &cluster.id),
            )
        };
        Ok(role == Role::Leader
            && after_term == term
            && is_member
            && has_quorum(&members, pending_members.as_deref(), |member| {
                member == cluster.id || contacted.iter().any(|peer| peer == member)
            }))
    }

    fn replicate_all(&self) -> Vec<String> {
        let Some(cluster) = self.cluster.as_ref() else {
            return Vec::new();
        };
        let peers = {
            let inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            replication_peers(&inner, &cluster.id)
        };
        let mut contacted = Vec::new();
        for peer in &peers {
            if self.replicate_peer(cluster, peer) {
                contacted.push(peer.clone());
            }
        }
        contacted
    }

    fn replicate_peer(&self, cluster: &ClusterConfig, peer: &str) -> bool {
        let (term, path, body, fallback_match) = {
            let inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if inner.raft.role != Role::Leader {
                return false;
            }
            let term = inner.raft.term;
            let last_index = inner.raft.last_index();
            let snapshot_index = inner.raft.snapshot_index;
            let next = inner
                .raft
                .next_index
                .get(peer)
                .copied()
                .unwrap_or(last_index + 1)
                .clamp(1, last_index + 1);
            if next <= snapshot_index {
                let request = InstallSnapshotRequest {
                    term,
                    leader_id: cluster.id.clone(),
                    snapshot_index: inner.raft.snapshot_index,
                    snapshot_term: inner.raft.snapshot_term,
                    records: inner.records.clone(),
                    members: inner.members.clone(),
                    pending_members: inner.pending_members.clone(),
                    leader_commit: inner.raft.commit_index,
                };
                (
                    term,
                    "/raft/snapshot",
                    request_json(&request),
                    request.snapshot_index,
                )
            } else {
                let prev_index = next - 1;
                let prev_term = inner.raft.term_at(prev_index).unwrap_or(0);
                let start = (next - snapshot_index - 1) as usize;
                let end = (start + MAX_APPEND_ENTRIES).min(inner.raft.log.len());
                let entries = inner.raft.log[start..end].to_vec();
                let entry_count = entries.len() as u64;
                let request = AppendRequest {
                    term,
                    leader_id: cluster.id.clone(),
                    prev_log_index: prev_index,
                    prev_log_term: prev_term,
                    entries,
                    leader_commit: inner.raft.commit_index,
                };
                (
                    term,
                    "/raft/append",
                    request_json(&request),
                    prev_index + entry_count,
                )
            }
        };
        let Some((_, response)) =
            peer_post(&cluster.client, peer, path, &body, cluster.token.as_deref())
        else {
            return false;
        };
        let response_term = response.get("term").and_then(Value::as_u64).unwrap_or(0);
        if response_term > term {
            self.step_down(response_term);
            return false;
        }
        let success = response.get("success").and_then(Value::as_bool) == Some(true);
        let mut changed = false;
        {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if inner.raft.role != Role::Leader || inner.raft.term != term {
                return false;
            }
            if success {
                let match_index = response
                    .get("matchIndex")
                    .and_then(Value::as_u64)
                    .unwrap_or(fallback_match);
                let matched = inner.raft.match_index.entry(peer.to_string()).or_insert(0);
                if match_index > *matched {
                    *matched = match_index;
                }
                let next = inner.raft.next_index.entry(peer.to_string()).or_insert(1);
                *next = (*next).max(match_index + 1);
                changed = self.advance_commit_locked(&mut inner);
            } else {
                let last_index = inner.raft.last_index();
                let conflict = response
                    .get("conflictIndex")
                    .and_then(Value::as_u64)
                    .unwrap_or(1);
                let next = inner.raft.next_index.entry(peer.to_string()).or_insert(1);
                let proposed = conflict.clamp(1, last_index.max(1));
                *next = if proposed < *next {
                    proposed
                } else {
                    next.saturating_sub(1).max(1)
                };
            }
        }
        if changed {
            let inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Err(error) = self.persist_inner(&inner) {
                eprintln!("lease coordinator: {}", error.message());
            }
        }
        true
    }

    fn advance_commit_locked(&self, inner: &mut Inner) -> bool {
        let self_id = self
            .cluster
            .as_ref()
            .map(|cluster| cluster.id.clone())
            .unwrap_or_default();
        let last_index = inner.raft.last_index();
        let term = inner.raft.term;
        let mut changed = false;
        for index in (inner.raft.commit_index + 1)..=last_index {
            if inner.raft.term_at(index) != Some(term) {
                continue;
            }
            // Evaluate each entry against the configuration in effect at that
            // index: applying a committed joint entry switches subsequent
            // entries to the joint old+new quorum.
            let quorum = has_quorum(&inner.members, inner.pending_members.as_deref(), |member| {
                member == self_id
                    || inner.raft.match_index.get(member).copied().unwrap_or(0) >= index
            });
            if quorum {
                inner.raft.commit_index = index;
                apply_committed_inner(inner);
                changed = true;
            }
        }
        changed
    }

    fn cluster_propose(&self, command: Command) -> std::result::Result<Value, RpcError> {
        let Some(cluster) = self.cluster.as_ref() else {
            return Err(RpcError::Internal(
                "lease cluster is not configured".to_string(),
            ));
        };
        let _guard = cluster
            .op_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.cluster_propose_locked(command)
    }

    fn cluster_propose_locked(&self, command: Command) -> std::result::Result<Value, RpcError> {
        if !self.ensure_quorum()? {
            return Err(RpcError::Conflict(
                "lease coordinator has no quorum or is not leader".to_string(),
            ));
        }
        let (term, index) = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if inner.raft.role != Role::Leader {
                return Err(RpcError::Conflict(
                    "lease coordinator is not the leader".to_string(),
                ));
            }
            let term = inner.raft.term;
            inner.raft.log.push(LogEntry {
                term,
                command: Some(command),
            });
            let index = inner.raft.snapshot_index + inner.raft.log.len() as u64;
            self.persist_inner(&inner)?;
            (term, index)
        };
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            self.replicate_all();
            let response = {
                let inner = self
                    .inner
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if inner.raft.role != Role::Leader || inner.raft.term != term {
                    return Err(RpcError::Conflict(
                        "lease coordinator leadership changed while committing".to_string(),
                    ));
                }
                if inner.raft.commit_index >= index {
                    Some(inner.responses.get(&index).cloned())
                } else {
                    None
                }
            };
            if let Some(stored) = response {
                match stored {
                    Some((200, value)) => return Ok(value),
                    Some((status, value)) => {
                        return Err(rpc_error_from_response(status, &value));
                    }
                    None => {
                        return Err(RpcError::Internal(
                            "lease command committed without a stored reply".to_string(),
                        ));
                    }
                }
            }
            if Instant::now() >= deadline {
                return Err(RpcError::Conflict(
                    "lease command did not reach a quorum in time".to_string(),
                ));
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    fn cluster_verify(
        &self,
        session: &str,
        owner: &str,
        epoch: u64,
        now: u64,
    ) -> std::result::Result<u64, RpcError> {
        let Some(cluster) = self.cluster.as_ref() else {
            return Err(RpcError::Internal(
                "lease cluster is not configured".to_string(),
            ));
        };
        let _guard = cluster
            .op_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !self.ensure_quorum()? {
            return Err(RpcError::Conflict(
                "lease coordinator has no quorum".to_string(),
            ));
        }
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Self::check_current(&inner.records, session, owner, epoch, now)?;
        Ok(epoch)
    }

    fn handle_prevote_request(&self, value: &Value) -> (u16, Value) {
        let Some(cluster) = self.cluster.as_ref() else {
            return (
                404,
                json!({"ok": false, "message": "lease coordinator is not in cluster mode"}),
            );
        };
        let request: VoteRequest = match serde_json::from_value(value.clone()) {
            Ok(request) => request,
            Err(error) => {
                return (
                    400,
                    json!({"ok": false, "message": format!("invalid prevote request: {error}")}),
                )
            }
        };
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if request.term <= inner.raft.term
            || !is_member_any(&inner, &request.candidate_id)
            || inner.raft.role == Role::Leader
        {
            return (
                200,
                json!({"ok": true, "term": inner.raft.term, "voteGranted": false}),
            );
        }
        let (within_election_timeout, recently_heard_leader) = {
            let runtime = cluster
                .runtime
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let now = Instant::now();
            let recent = runtime.last_leader_contact.is_some_and(|contact| {
                now.saturating_duration_since(contact)
                    < Duration::from_millis(ELECTION_TIMEOUT_MIN_MS)
            });
            (now < runtime.election_deadline, recent)
        };
        // A follower that received a real leader heartbeat within the
        // minimum election timeout, or a candidate still inside its own
        // election window, rejects disruptive pre-votes. Failed pre-votes
        // only reset the randomized deadline, never `last_leader_contact`,
        // so a stopped leader's followers eventually grant pre-votes again.
        let active_candidate = inner.raft.role == Role::Candidate && within_election_timeout;
        if recently_heard_leader || active_candidate {
            return (
                200,
                json!({"ok": true, "term": inner.raft.term, "voteGranted": false}),
            );
        }
        let local_last_index = inner.raft.last_index();
        let local_last_term = inner.raft.last_term();
        let up_to_date = request.last_log_term > local_last_term
            || (request.last_log_term == local_last_term
                && request.last_log_index >= local_last_index);
        (
            200,
            json!({"ok": true, "term": inner.raft.term, "voteGranted": up_to_date}),
        )
    }

    fn handle_vote_request(&self, value: &Value) -> (u16, Value) {
        let Some(cluster) = self.cluster.as_ref() else {
            return (
                404,
                json!({"ok": false, "message": "lease coordinator is not in cluster mode"}),
            );
        };
        let request: VoteRequest = match serde_json::from_value(value.clone()) {
            Ok(request) => request,
            Err(error) => {
                return (
                    400,
                    json!({"ok": false, "message": format!("invalid vote request: {error}")}),
                )
            }
        };
        let mut changed = false;
        let (term, granted) = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !is_member_any(&inner, &request.candidate_id) {
                return (
                    200,
                    json!({"ok": true, "term": inner.raft.term, "voteGranted": false}),
                );
            }
            if request.term < inner.raft.term {
                return (
                    200,
                    json!({"ok": true, "term": inner.raft.term, "voteGranted": false}),
                );
            }
            if request.term > inner.raft.term {
                inner.raft.term = request.term;
                inner.raft.voted_for = None;
                inner.raft.role = Role::Follower;
                inner.raft.leader_id = None;
                changed = true;
            }
            let local_last_index = inner.raft.last_index();
            let local_last_term = inner.raft.last_term();
            let up_to_date = request.last_log_term > local_last_term
                || (request.last_log_term == local_last_term
                    && request.last_log_index >= local_last_index);
            let can_vote = inner
                .raft
                .voted_for
                .as_deref()
                .map(|voted| voted == request.candidate_id)
                .unwrap_or(true);
            let granted = up_to_date && can_vote;
            if granted {
                inner.raft.voted_for = Some(request.candidate_id.clone());
                inner.raft.role = Role::Follower;
                changed = true;
                self.reset_election_deadline(cluster);
            }
            let term = inner.raft.term;
            if changed {
                if let Err(error) = self.persist_inner(&inner) {
                    return (500, json!({"ok": false, "message": error.message()}));
                }
            }
            (term, granted)
        };
        (
            200,
            json!({"ok": true, "term": term, "voteGranted": granted}),
        )
    }

    fn handle_append_request(&self, value: &Value) -> (u16, Value) {
        let Some(cluster) = self.cluster.as_ref() else {
            return (
                404,
                json!({"ok": false, "message": "lease coordinator is not in cluster mode"}),
            );
        };
        let request: AppendRequest = match serde_json::from_value(value.clone()) {
            Ok(request) => request,
            Err(error) => {
                return (
                    400,
                    json!({"ok": false, "message": format!("invalid append request: {error}")}),
                )
            }
        };
        let mut changed = false;
        let (status, response) = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !is_member_any(&inner, &request.leader_id) {
                return (
                    200,
                    json!({
                        "ok": true,
                        "term": inner.raft.term,
                        "success": false,
                        "conflictIndex": 1
                    }),
                );
            }
            cluster.joining.store(false, Ordering::Relaxed);
            if request.term < inner.raft.term {
                return (
                    200,
                    json!({
                        "ok": true,
                        "term": inner.raft.term,
                        "success": false,
                        "conflictIndex": inner.raft.last_index() + 1
                    }),
                );
            }
            if request.term > inner.raft.term {
                inner.raft.term = request.term;
                inner.raft.voted_for = None;
                changed = true;
            }
            if inner.raft.role != Role::Follower {
                inner.raft.role = Role::Follower;
                changed = true;
            }
            inner.raft.leader_id = Some(request.leader_id.clone());
            self.note_leader_contact(cluster);
            let last_index = inner.raft.last_index();
            if request.prev_log_index > last_index {
                if changed {
                    let _ = self.persist_inner(&inner);
                }
                return (
                    200,
                    json!({
                        "ok": true,
                        "term": request.term,
                        "success": false,
                        "conflictIndex": last_index + 1
                    }),
                );
            }
            if request.prev_log_index < inner.raft.snapshot_index {
                if changed {
                    let _ = self.persist_inner(&inner);
                }
                return (
                    200,
                    json!({
                        "ok": true,
                        "term": request.term,
                        "success": false,
                        "conflictIndex": inner.raft.snapshot_index + 1
                    }),
                );
            }
            if request.prev_log_index > 0 {
                let prev_term = inner.raft.term_at(request.prev_log_index).unwrap_or(0);
                if prev_term != request.prev_log_term {
                    if changed {
                        let _ = self.persist_inner(&inner);
                    }
                    return (
                        200,
                        json!({
                            "ok": true,
                            "term": request.term,
                            "success": false,
                            "conflictIndex": request.prev_log_index
                        }),
                    );
                }
            }
            let entry_count = request.entries.len() as u64;
            let snapshot_index = inner.raft.snapshot_index;
            let start_rel = (request.prev_log_index - snapshot_index) as usize;
            for (rel, entry) in (start_rel..).zip(request.entries) {
                if rel < inner.raft.log.len() {
                    if inner.raft.log[rel].term != entry.term {
                        inner.raft.log.truncate(rel);
                        inner.raft.log.push(entry);
                        changed = true;
                    }
                } else if rel == inner.raft.log.len() {
                    inner.raft.log.push(entry);
                    changed = true;
                } else {
                    break;
                }
            }
            if request.leader_commit > inner.raft.commit_index {
                let new_commit = request.leader_commit.min(inner.raft.last_index());
                if new_commit > inner.raft.commit_index {
                    inner.raft.commit_index = new_commit;
                    apply_committed_inner(&mut inner);
                    changed = true;
                }
            }
            let term = inner.raft.term;
            if changed {
                if let Err(error) = self.persist_inner(&inner) {
                    (500, json!({"ok": false, "message": error.message()}))
                } else {
                    (
                        200,
                        json!({
                            "ok": true,
                            "term": term,
                            "success": true,
                            "matchIndex": request.prev_log_index + entry_count
                        }),
                    )
                }
            } else {
                (
                    200,
                    json!({
                        "ok": true,
                        "term": term,
                        "success": true,
                        "matchIndex": request.prev_log_index + entry_count
                    }),
                )
            }
        };
        (status, response)
    }

    fn handle_snapshot_request(&self, value: &Value) -> (u16, Value) {
        let Some(cluster) = self.cluster.as_ref() else {
            return (
                404,
                json!({"ok": false, "message": "lease coordinator is not in cluster mode"}),
            );
        };
        let request: InstallSnapshotRequest = match serde_json::from_value(value.clone()) {
            Ok(request) => request,
            Err(error) => {
                return (
                    400,
                    json!({"ok": false, "message": format!("invalid snapshot request: {error}")}),
                )
            }
        };
        if request.snapshot_index == 0 || request.snapshot_term == 0 {
            return (
                400,
                json!({"ok": false, "message": "snapshot index and term must be non-zero"}),
            );
        }
        if !request.members.is_empty() {
            if let Err(message) = validate_members(&request.members) {
                return (400, json!({"ok": false, "message": message}));
            }
        }
        if let Some(pending) = &request.pending_members {
            if request.members.is_empty() {
                return (
                    400,
                    json!({"ok": false, "message": "pending members require a current membership"}),
                );
            }
            if let Err(message) = validate_members(pending) {
                return (400, json!({"ok": false, "message": message}));
            }
            if pending == &request.members {
                return (
                    400,
                    json!({"ok": false, "message": "pending members must differ from current members"}),
                );
            }
        }
        for (session, record) in &request.records {
            if !is_safe_session_id(session) {
                return (
                    400,
                    json!({"ok": false, "message": "snapshot has an unsafe session id"}),
                );
            }
            if record.epoch == 0 {
                return (
                    400,
                    json!({"ok": false, "message": "snapshot has epoch 0 for a lease"}),
                );
            }
            if let Err(error) = LeaseCoordinator::validate_owner(&record.owner) {
                return (
                    400,
                    json!({"ok": false, "message": error.message().to_string()}),
                );
            }
        }
        let (_, response) = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !is_member_any(&inner, &request.leader_id) {
                return (
                    200,
                    json!({
                        "ok": true,
                        "term": inner.raft.term,
                        "success": false,
                        "conflictIndex": 1
                    }),
                );
            }
            cluster.joining.store(false, Ordering::Relaxed);
            if request.term < inner.raft.term {
                return (
                    200,
                    json!({
                        "ok": true,
                        "term": inner.raft.term,
                        "success": false,
                        "conflictIndex": 1
                    }),
                );
            }
            let mut changed = false;
            if request.term > inner.raft.term {
                inner.raft.term = request.term;
                inner.raft.voted_for = None;
                changed = true;
            }
            if inner.raft.role != Role::Follower {
                inner.raft.role = Role::Follower;
                changed = true;
            }
            inner.raft.leader_id = Some(request.leader_id.clone());
            self.note_leader_contact(cluster);
            if request.snapshot_index > inner.raft.snapshot_index {
                let snapshot_index = request.snapshot_index;
                let snapshot_term = request.snapshot_term;
                let payload = SnapshotPayload {
                    records: request.records,
                    members: request.members,
                    pending_members: request.pending_members,
                    leader_commit: request.leader_commit,
                };
                {
                    let Inner {
                        records,
                        members,
                        pending_members,
                        raft,
                        responses,
                    } = &mut *inner;
                    raft.install_snapshot(
                        snapshot_index,
                        snapshot_term,
                        records,
                        members,
                        pending_members,
                        payload,
                    );
                    responses.clear();
                }
                apply_committed_inner(&mut inner);
                let term = inner.raft.term;
                let response = match self.persist_inner(&inner) {
                    Ok(()) => json!({
                        "ok": true,
                        "term": term,
                        "success": true,
                        "matchIndex": snapshot_index
                    }),
                    Err(error) => json!({"ok": false, "message": error.message()}),
                };
                (term, response)
            } else {
                // A newer snapshot already supersedes this one; still track
                // any commit advance carried by the leader.
                let mut applied = false;
                if request.leader_commit > inner.raft.commit_index {
                    let new_commit = request
                        .leader_commit
                        .min(inner.raft.last_index())
                        .max(inner.raft.snapshot_index);
                    if new_commit > inner.raft.commit_index {
                        inner.raft.commit_index = new_commit;
                        apply_committed_inner(&mut inner);
                        applied = true;
                    }
                }
                if changed || applied {
                    if let Err(error) = self.persist_inner(&inner) {
                        return (500, json!({"ok": false, "message": error.message()}));
                    }
                }
                let term = inner.raft.term;
                (
                    term,
                    json!({
                        "ok": true,
                        "term": term,
                        "success": true,
                        "matchIndex": request.snapshot_index
                    }),
                )
            }
        };
        let status = if response.get("ok").and_then(Value::as_bool) == Some(false) {
            500
        } else {
            200
        };
        (status, response)
    }

    fn handle_membership_request(&self, value: &Value) -> (u16, Value) {
        let Some(cluster) = self.cluster.as_ref() else {
            return (
                404,
                json!({"ok": false, "message": "lease coordinator is not in cluster mode"}),
            );
        };
        let _guard = cluster
            .op_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let add = string_field(value, "add");
        let remove = string_field(value, "remove");
        let (is_add, raw_member) = match (add, remove) {
            (Some(member), None) => (true, member),
            (None, Some(member)) => (false, member),
            _ => {
                return (
                    400,
                    json!({"ok": false, "message": "membership needs exactly one of string add or remove"}),
                )
            }
        };
        let member = raw_member.trim().trim_end_matches('/').to_string();
        if !is_cluster_node_id(&member) {
            return (
                400,
                json!({"ok": false, "message": "cluster member id must be 1..=256 printable ASCII bytes"}),
            );
        }
        let new_members = {
            let inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if inner.raft.role != Role::Leader {
                return (
                    409,
                    json!({"ok": false, "message": "lease coordinator is not the leader"}),
                );
            }
            if inner.pending_members.is_some() {
                return (
                    409,
                    json!({"ok": false, "message": "a joint membership change is already in progress"}),
                );
            }
            let mut members = inner.members.clone();
            if is_add {
                if members.contains(&member) {
                    return (
                        409,
                        json!({"ok": false, "message": format!("cluster member {member} already exists")}),
                    );
                }
                if members.len() >= 64 {
                    return (
                        409,
                        json!({"ok": false, "message": "cluster membership is limited to 64 nodes"}),
                    );
                }
                members.push(member.clone());
            } else {
                if member == cluster.id {
                    return (
                        400,
                        json!({"ok": false, "message": "the leader cannot remove itself"}),
                    );
                }
                if !members.contains(&member) {
                    return (
                        409,
                        json!({"ok": false, "message": format!("cluster member {member} does not exist")}),
                    );
                }
                members.retain(|existing| existing != &member);
            }
            members.sort();
            if let Err(message) = validate_members(&members) {
                return (400, json!({"ok": false, "message": message}));
            }
            members
        };
        // Joint consensus: first commit C_old,new (both configurations must
        // form majorities), then commit C_new to leave the joint state.
        if let Err(error) = self.cluster_propose_locked(Command::Membership {
            members: new_members.clone(),
            joint: true,
        }) {
            return (
                error.status(),
                json!({"ok": false, "message": error.message()}),
            );
        }
        match self.cluster_propose_locked(Command::Membership {
            members: new_members,
            joint: false,
        }) {
            Ok(value) => {
                // New members may need a few rounds to backtrack and catch
                // up; removed reachable members get a final commit notice so
                // they learn they left the configuration.
                for _ in 0..3 {
                    let _ = self.replicate_peer(cluster, &member);
                }
                (200, value)
            }
            Err(error) => (
                error.status(),
                json!({"ok": false, "message": error.message()}),
            ),
        }
    }

    fn raft_status(&self) -> (u16, Value) {
        let Some(cluster) = self.cluster.as_ref() else {
            return (
                404,
                json!({"ok": false, "message": "lease coordinator is not in cluster mode"}),
            );
        };
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let role = match inner.raft.role {
            Role::Follower => "follower",
            Role::Candidate => "candidate",
            Role::Leader => "leader",
        };
        let peers = replication_peers(&inner, &cluster.id);
        let mut status = json!({
            "ok": true,
            "id": cluster.id,
            "role": role,
            "term": inner.raft.term,
            "leaderId": inner.raft.leader_id,
            "commitIndex": inner.raft.commit_index,
            "lastApplied": inner.raft.last_applied,
            "logLength": inner.raft.log.len(),
            "snapshotIndex": inner.raft.snapshot_index,
            "snapshotTerm": inner.raft.snapshot_term,
            "members": inner.members.clone(),
            "peers": peers
        });
        if let Some(pending) = &inner.pending_members {
            status["jointMembers"] = json!(pending);
        }
        (200, status)
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VoteRequest {
    term: u64,
    candidate_id: String,
    last_log_index: u64,
    last_log_term: u64,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AppendRequest {
    term: u64,
    leader_id: String,
    prev_log_index: u64,
    prev_log_term: u64,
    entries: Vec<LogEntry>,
    leader_commit: u64,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InstallSnapshotRequest {
    term: u64,
    leader_id: String,
    snapshot_index: u64,
    snapshot_term: u64,
    records: HashMap<String, RpcRecord>,
    #[serde(default)]
    members: Vec<String>,
    #[serde(default)]
    pending_members: Option<Vec<String>>,
    leader_commit: u64,
}

fn request_json<T: Serialize>(request: &T) -> Value {
    serde_json::to_value(request).unwrap_or(Value::Null)
}

fn election_seed(id: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    id.hash(&mut hasher);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0);
    hasher.finish() ^ now.rotate_left(17)
}

fn is_cluster_node_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
}

fn validate_members(members: &[String]) -> std::result::Result<(), String> {
    if members.is_empty() {
        return Err("membership must not be empty".to_string());
    }
    if members.len() > 64 {
        return Err("membership must contain at most 64 nodes".to_string());
    }
    for (index, member) in members.iter().enumerate() {
        if !is_cluster_node_id(member) {
            return Err("cluster member id must be 1..=256 printable ASCII bytes".to_string());
        }
        if members[..index].contains(member) {
            return Err(format!("cluster member {member} is duplicated"));
        }
    }
    Ok(())
}

fn is_member_in(members: &[String], id: &str) -> bool {
    members.iter().any(|member| member == id)
}

fn is_member_any(inner: &Inner, id: &str) -> bool {
    is_member_in(&inner.members, id)
        || inner
            .pending_members
            .as_ref()
            .is_some_and(|pending| is_member_in(pending, id))
}

fn replication_peers(inner: &Inner, self_id: &str) -> Vec<String> {
    let mut peers: Vec<String> = inner
        .members
        .iter()
        .chain(inner.pending_members.iter().flatten())
        .filter(|member| member.as_str() != self_id)
        .cloned()
        .collect();
    peers.sort();
    peers.dedup();
    peers
}

fn has_quorum(
    members: &[String],
    pending_members: Option<&[String]>,
    has_support: impl Fn(&str) -> bool,
) -> bool {
    let reaches_majority = |config: &[String]| {
        !config.is_empty()
            && config
                .iter()
                .filter(|member| has_support(member.as_str()))
                .count()
                > config.len() / 2
    };
    reaches_majority(members) && pending_members.is_none_or(reaches_majority)
}

fn validate_command_fields(command: &Command) -> std::result::Result<(), String> {
    match command {
        Command::Noop => Ok(()),
        Command::Acquire {
            session,
            owner,
            ttl_ms,
            ..
        } => {
            LeaseCoordinator::validate_session(session).map_err(|e| e.message().to_string())?;
            LeaseCoordinator::validate_owner(owner).map_err(|e| e.message().to_string())?;
            LeaseCoordinator::validate_ttl(*ttl_ms).map_err(|e| e.message().to_string())
        }
        Command::Renew {
            session,
            owner,
            ttl_ms,
            ..
        } => {
            LeaseCoordinator::validate_session(session).map_err(|e| e.message().to_string())?;
            LeaseCoordinator::validate_owner(owner).map_err(|e| e.message().to_string())?;
            LeaseCoordinator::validate_ttl(*ttl_ms).map_err(|e| e.message().to_string())
        }
        Command::Release { session, owner, .. } => {
            LeaseCoordinator::validate_session(session).map_err(|e| e.message().to_string())?;
            LeaseCoordinator::validate_owner(owner).map_err(|e| e.message().to_string())
        }
        Command::Membership { members, .. } => validate_members(members),
    }
}

fn rpc_error_from_response(status: u16, value: &Value) -> RpcError {
    let message = value
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("lease command failed")
        .to_string();
    match status {
        400 => RpcError::BadRequest(message),
        409 => RpcError::Conflict(message),
        _ => RpcError::Internal(message),
    }
}

fn post_json_status(
    client: &Client,
    base_url: &str,
    path: &str,
    body: &Value,
    token: Option<&str>,
) -> std::result::Result<(u16, Value), String> {
    let endpoint = format!("{}{}", base_url.trim_end_matches('/'), path);
    let mut headers = Vec::new();
    if let Some(token) = token {
        headers.push(("Authorization".to_string(), format!("Bearer {token}")));
    }
    let payload = serde_json::to_vec(body).map_err(|error| error.to_string())?;
    let response = client
        .post_json_with_headers(&endpoint, &headers, &payload)
        .map_err(|error| error.message().to_string())?;
    let value: Value = serde_json::from_slice(&response.body)
        .unwrap_or_else(|_| json!({"ok": false, "message": response.error_summary()}));
    Ok((response.status, value))
}

fn peer_post(
    client: &Client,
    base_url: &str,
    path: &str,
    body: &Value,
    token: Option<&str>,
) -> Option<(u16, Value)> {
    post_json_status(client, base_url, path, body, token).ok()
}

fn forward_to_leader(
    path: &str,
    value: &Value,
    coordinator: &LeaseCoordinator,
) -> std::result::Result<(u16, Value), String> {
    let Some(cluster) = coordinator.cluster.as_ref() else {
        return Err("lease coordinator is not in cluster mode".to_string());
    };
    let Some(leader) = coordinator.leader_id() else {
        return Err("no lease coordinator leader is elected".to_string());
    };
    if leader == cluster.id {
        return Err("coordinator believes it is the leader".to_string());
    }
    post_json_status(
        &cluster.forward_client,
        &leader,
        path,
        value,
        cluster.token.as_deref(),
    )
}

/// Serve the JSON lease protocol on `listener` until `shutdown` is set (or
/// forever when `shutdown` is `None`). Connections are handled on short-lived
/// threads so a follower forwarding a client call can still receive leader
/// replication. In cluster mode a ticker drives elections and heartbeats.
pub fn serve_lease_http(
    listener: TcpListener,
    coordinator: Arc<LeaseCoordinator>,
    token: Option<String>,
    shutdown: Option<Arc<AtomicBool>>,
) -> std::io::Result<()> {
    listener.set_nonblocking(true)?;
    if coordinator.cluster.is_some() {
        let ticker = Arc::clone(&coordinator);
        let ticker_shutdown = shutdown.clone();
        std::thread::spawn(move || loop {
            if ticker_shutdown
                .as_ref()
                .is_some_and(|flag| flag.load(Ordering::Relaxed))
            {
                break;
            }
            ticker.tick_cluster();
            std::thread::sleep(Duration::from_millis(20));
        });
    }
    loop {
        if shutdown
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
        {
            return Ok(());
        }
        match listener.accept() {
            Ok((stream, _)) => {
                let coordinator = Arc::clone(&coordinator);
                let token = token.clone();
                std::thread::spawn(move || {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
                    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
                    handle_connection(stream, &coordinator, token.as_deref());
                });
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
    let max_body = if path == "/raft/snapshot" {
        MAX_STATE_BYTES as usize
    } else {
        MAX_HTTP_BODY
    };
    if length > max_body {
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
        "/raft/prevote" => return coordinator.handle_prevote_request(&value),
        "/raft/vote" => return coordinator.handle_vote_request(&value),
        "/raft/append" => return coordinator.handle_append_request(&value),
        "/raft/snapshot" => return coordinator.handle_snapshot_request(&value),
        "/raft/membership" => {
            if let Some(cluster) = coordinator.cluster.as_ref() {
                let role = coordinator
                    .inner
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .raft
                    .role;
                if role != Role::Leader {
                    return match forward_to_leader(path, &value, coordinator) {
                        Ok(response) => response,
                        Err(message) => (
                            409,
                            json!({
                                "ok": false,
                                "message": format!("membership request failed: {message}"),
                                "leaderId": cluster.id
                            }),
                        ),
                    };
                }
            }
            return coordinator.handle_membership_request(&value);
        }
        "/raft/status" => return coordinator.raft_status(),
        "/lease/acquire" | "/lease/renew" | "/lease/verify" | "/lease/release" => {
            if let Some(cluster) = coordinator.cluster.as_ref() {
                let role = coordinator
                    .inner
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .raft
                    .role;
                if role != Role::Leader {
                    return match forward_to_leader(path, &value, coordinator) {
                        Ok(response) => response,
                        Err(message) => (
                            409,
                            json!({
                                "ok": false,
                                "message": format!("lease coordinator forwarded request failed: {message}"),
                                "leaderId": cluster.id
                            }),
                        ),
                    };
                }
            }
            match path {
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
                _ => unreachable!(),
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
mod tests;
