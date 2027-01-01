//! Cross-process ownership of one session.
//!
//! A lease is who may advance a session *now*, not a fact about the
//! conversation: it is a sidecar under `<data_dir>/leases`, never an event row.
//! The log stays the truth for what happened; this file is the truth for who
//! is allowed to write the next row.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::lease_rpc::{
    RpcEndpoint, SESSION_LEASE_CA_FILE_ENV, SESSION_LEASE_TOKEN_ENV, SESSION_LEASE_URL_ENV,
};

/// The on-disk header for a local OS-lock session lease.
const LEASE_MAGIC: &str = "agent-session-lease-v1";
/// The on-disk header for one epoch file in a shared-filesystem lease.
const SHARED_LEASE_MAGIC: &str = "agent-session-shared-lease-v1";

/// Environment variable choosing `local` (default) or `shared` lease mode for
/// [`SessionLease::acquire_configured`].
pub const SESSION_LEASE_MODE_ENV: &str = "H_AGENT_SESSION_LEASE_MODE";
/// Environment variable overriding the shared lease TTL in milliseconds.
pub const SESSION_LEASE_TTL_ENV: &str = "H_AGENT_SESSION_LEASE_TTL_MS";
/// Default shared-filesystem lease TTL (30 seconds).
pub const DEFAULT_SHARED_LEASE_TTL_MS: u64 = 30_000;

static NEXT_OWNER: AtomicU64 = AtomicU64::new(1);
static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);

/// An exclusive claim on one session, held for as long as its host lives.
///
/// The default backend is an OS file lock, not a PID in a file: if a host dies
/// the kernel drops the lock, so the next host on the same machine can take
/// over immediately. For hosts sharing a filesystem (NFS/SMB) where cross-host
/// locks are not trusted, [`SessionLease::acquire_shared`] uses per-epoch files
/// under `<data_dir>/leases/<id>.shared/` with an owner token, expiry and a
/// heartbeat thread; taking over increments the epoch and `ensure_current`
/// fences the old host out before its next write.
#[derive(Debug)]
pub struct SessionLease {
    path: PathBuf,
    epoch: u64,
    backend: LeaseBackend,
}

enum LeaseBackend {
    Local {
        file: Mutex<File>,
    },
    Shared {
        dir: PathBuf,
        owner: String,
        ttl_ms: u64,
        stop: Mutex<Option<Sender<()>>>,
    },
    Rpc {
        endpoint: RpcEndpoint,
        session: String,
        owner: String,
        ttl_ms: u64,
        stop: Mutex<Option<Sender<()>>>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LeaseState {
    Active,
    Released,
}

#[derive(Clone, Debug)]
struct SharedRecord {
    epoch: u64,
    owner: String,
    expires_at_ms: u64,
    state: LeaseState,
}

impl SessionLease {
    /// Claim `session_id` under `data_dir` with the local OS-lock backend, or
    /// report who already owns it.
    ///
    /// The caller must keep the returned value alive for the whole time it can
    /// write the session. Dropping it releases the OS lock.
    pub fn acquire(data_dir: &Path, session_id: &str) -> h_agent_core::Result<Self> {
        if !is_safe_session_id(session_id) {
            return Err(lease_error(
                h_agent_core::ErrorKind::Invalid,
                format!("lease: session id {session_id:?} is not a safe file name"),
            ));
        }
        let path = lease_path(data_dir, session_id);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                lease_error(
                    h_agent_core::ErrorKind::Io,
                    format!("lease: could not create {}: {error}", parent.display()),
                )
            })?;
        }
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|error| {
                lease_error(
                    h_agent_core::ErrorKind::Io,
                    format!("lease: could not open {}: {error}", path.display()),
                )
            })?;
        match file.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(lease_error(
                    h_agent_core::ErrorKind::Conflict,
                    format!(
                        "lease: session {session_id} is already owned by another host; \
                         close that host or wait for it to exit"
                    ),
                ));
            }
            Err(std::fs::TryLockError::Error(error)) => {
                return Err(lease_error(
                    h_agent_core::ErrorKind::Io,
                    format!("lease: could not lock {}: {error}", path.display()),
                ));
            }
        }

        let previous = read_epoch(&mut file, &path)?;
        let epoch = previous.saturating_add(1);
        write_local_record(&mut file, &path, epoch)?;
        // The lock is already held; syncing the record makes the epoch survive
        // the same crash that releases the lock. Without this a restart could
        // read a torn epoch and hand out a number that never existed.
        file.sync_all().map_err(|error| {
            lease_error(
                h_agent_core::ErrorKind::Io,
                format!("lease: could not sync {}: {error}", path.display()),
            )
        })?;
        Ok(Self {
            path,
            epoch,
            backend: LeaseBackend::Local {
                file: Mutex::new(file),
            },
        })
    }

    /// Claim `session_id` choosing the backend from the environment:
    /// `H_AGENT_SESSION_LEASE_MODE=local` (default) or `shared`, with
    /// `H_AGENT_SESSION_LEASE_TTL_MS` overriding the shared TTL.
    pub fn acquire_configured(data_dir: &Path, session_id: &str) -> h_agent_core::Result<Self> {
        let mode = std::env::var(SESSION_LEASE_MODE_ENV).ok();
        match mode
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            None => Self::acquire(data_dir, session_id),
            Some(value) if value.eq_ignore_ascii_case("local") => {
                Self::acquire(data_dir, session_id)
            }
            Some(value) if value.eq_ignore_ascii_case("shared") => {
                let raw_ttl = std::env::var(SESSION_LEASE_TTL_ENV).ok();
                let ttl_ms = parse_shared_ttl(raw_ttl.as_deref())?;
                Self::acquire_shared(data_dir, session_id, Duration::from_millis(ttl_ms))
            }
            Some(value) if value.eq_ignore_ascii_case("rpc") => {
                let raw_ttl = std::env::var(SESSION_LEASE_TTL_ENV).ok();
                let ttl_ms = parse_shared_ttl(raw_ttl.as_deref())?;
                let url = std::env::var(SESSION_LEASE_URL_ENV)
                    .ok()
                    .map(|value| value.trim().to_string())
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| {
                        lease_error(
                            h_agent_core::ErrorKind::Invalid,
                            format!(
                                "lease: {SESSION_LEASE_MODE_ENV}=rpc needs {SESSION_LEASE_URL_ENV}"
                            ),
                        )
                    })?;
                let token = std::env::var(SESSION_LEASE_TOKEN_ENV)
                    .ok()
                    .map(|value| value.trim().to_string())
                    .filter(|value| !value.is_empty());
                let ca_file = std::env::var(SESSION_LEASE_CA_FILE_ENV)
                    .ok()
                    .map(|value| value.trim().to_string())
                    .filter(|value| !value.is_empty())
                    .map(PathBuf::from);
                Self::acquire_rpc(
                    session_id,
                    &url,
                    token.as_deref(),
                    ca_file.as_deref(),
                    Duration::from_millis(ttl_ms),
                )
            }
            Some(other) => Err(lease_error(
                h_agent_core::ErrorKind::Invalid,
                format!(
                    "lease: unknown {SESSION_LEASE_MODE_ENV} {other:?}; use local, shared or rpc"
                ),
            )),
        }
    }

    /// Claim `session_id` under a directory shared by multiple machines using
    /// immutable per-epoch records and a TTL heartbeat.
    ///
    /// Each takeover creates the next numbered record with `create_new`, so
    /// two hosts racing for one expired epoch cannot both win. The owner token
    /// distinguishes processes on different machines; `release()` marks the
    /// current record released, and dropping a live host lets the heartbeat
    /// stop so its record expires after `ttl`.
    pub fn acquire_shared(
        data_dir: &Path,
        session_id: &str,
        ttl: Duration,
    ) -> h_agent_core::Result<Self> {
        if !is_safe_session_id(session_id) {
            return Err(lease_error(
                h_agent_core::ErrorKind::Invalid,
                format!("lease: session id {session_id:?} is not a safe file name"),
            ));
        }
        let ttl_ms = u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX);
        if ttl_ms == 0 {
            return Err(lease_error(
                h_agent_core::ErrorKind::Invalid,
                "lease: shared lease ttl must be at least 1 ms".to_string(),
            ));
        }
        let dir = shared_lease_dir(data_dir, session_id);
        fs::create_dir_all(&dir).map_err(|error| {
            lease_error(
                h_agent_core::ErrorKind::Io,
                format!("lease: could not create {}: {error}", dir.display()),
            )
        })?;
        let owner = owner_token();
        for _ in 0..16 {
            let now = now_ms()?;
            let current = current_shared_record(&dir)?;
            let next_epoch = match &current {
                Some(record)
                    if record.state == LeaseState::Active && record.expires_at_ms > now =>
                {
                    return Err(lease_error(
                        h_agent_core::ErrorKind::Conflict,
                        format!(
                            "lease: session {session_id} is already owned by another host; \
                             close that host or wait for its lease to expire"
                        ),
                    ));
                }
                Some(record) => record.epoch.saturating_add(1),
                None => 1,
            };
            let record = SharedRecord {
                epoch: next_epoch,
                owner: owner.clone(),
                expires_at_ms: now.saturating_add(ttl_ms),
                state: LeaseState::Active,
            };
            let path = shared_epoch_path(&dir, next_epoch);
            if create_shared_record(&path, &record)? {
                let (stop_tx, stop_rx) = mpsc::channel();
                if let Err(error) =
                    spawn_heartbeat(path.clone(), next_epoch, owner.clone(), ttl_ms, stop_rx)
                {
                    let _ = fs::remove_file(&path);
                    return Err(lease_error(
                        h_agent_core::ErrorKind::Io,
                        format!("lease: could not start heartbeat thread: {error}"),
                    ));
                }
                return Ok(Self {
                    path,
                    epoch: next_epoch,
                    backend: LeaseBackend::Shared {
                        dir,
                        owner,
                        ttl_ms,
                        stop: Mutex::new(Some(stop_tx)),
                    },
                });
            }
            // Another host created this epoch between our scan and create_new;
            // scan again and either see its live record or try the next epoch.
        }
        Err(lease_error(
            h_agent_core::ErrorKind::Conflict,
            format!("lease: could not claim session {session_id} after repeated races"),
        ))
    }

    /// Claim `session_id` from an HTTP lease coordinator (`H_AGENT_SESSION_LEASE_URL`).
    ///
    /// The coordinator serializes acquire/takeover and fences stale epochs; a
    /// background thread renews the lease every `ttl/3`. `ensure_current()`
    /// verifies the epoch with the coordinator before every write. The
    /// coordinator is a single in-memory authority, not a consensus cluster.
    pub fn acquire_rpc(
        session_id: &str,
        url: &str,
        token: Option<&str>,
        ca_file: Option<&Path>,
        ttl: Duration,
    ) -> h_agent_core::Result<Self> {
        if !is_safe_session_id(session_id) {
            return Err(lease_error(
                h_agent_core::ErrorKind::Invalid,
                format!("lease: session id {session_id:?} is not a safe file name"),
            ));
        }
        let ttl_ms = u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX);
        if ttl_ms == 0 {
            return Err(lease_error(
                h_agent_core::ErrorKind::Invalid,
                "lease: rpc lease ttl must be at least 1 ms".to_string(),
            ));
        }
        let endpoint = RpcEndpoint::new(
            url,
            token.map(str::to_string),
            ca_file.map(Path::to_path_buf),
        )?;
        let owner = owner_token();
        let response = endpoint.call(
            "acquire",
            &serde_json::json!({
                "session": session_id,
                "owner": owner,
                "ttlMs": ttl_ms,
            }),
        )?;
        let epoch = response
            .get("epoch")
            .and_then(serde_json::Value::as_u64)
            .filter(|epoch| *epoch > 0)
            .ok_or_else(|| {
                lease_error(
                    h_agent_core::ErrorKind::Conflict,
                    format!("lease rpc: acquire response has no valid epoch: {response}"),
                )
            })?;
        let (stop_tx, stop_rx) = mpsc::channel();
        if let Err(error) = spawn_rpc_heartbeat(
            endpoint.clone(),
            session_id.to_string(),
            owner.clone(),
            epoch,
            ttl_ms,
            stop_rx,
        ) {
            let _ = endpoint.call(
                "release",
                &serde_json::json!({
                    "session": session_id,
                    "owner": owner,
                    "epoch": epoch,
                }),
            );
            return Err(lease_error(
                h_agent_core::ErrorKind::Io,
                format!("lease: could not start rpc heartbeat thread: {error}"),
            ));
        }
        Ok(Self {
            path: PathBuf::from(format!("rpc:{}", endpoint.url())),
            epoch,
            backend: LeaseBackend::Rpc {
                endpoint,
                session: session_id.to_string(),
                owner,
                ttl_ms,
                stop: Mutex::new(Some(stop_tx)),
            },
        })
    }

    /// The generation this host owns. Every successful takeover increments it.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Release the lease while keeping this value alive.
    ///
    /// A host being replaced on a live model switch still has `Arc`s to its
    /// `EventLog` (and therefore to this lease) until every turn-scoped reader
    /// has drained. Releasing here lets the replacement claim the next epoch;
    /// the stale host then fails [`Self::ensure_current`] before it can write
    /// again.
    pub fn release(&self) {
        match &self.backend {
            LeaseBackend::Local { file } => {
                let file = file.lock().unwrap_or_else(|poison| poison.into_inner());
                let _ = file.unlock();
            }
            LeaseBackend::Shared { owner, stop, .. } => {
                let sender = {
                    let mut guard = stop.lock().unwrap_or_else(|poison| poison.into_inner());
                    guard.take()
                };
                drop(sender);
                let Ok(text) = fs::read_to_string(&self.path) else {
                    return;
                };
                let Ok(mut record) = parse_shared_record(&text, &self.path) else {
                    return;
                };
                if record.epoch != self.epoch
                    || record.owner != *owner
                    || record.state != LeaseState::Active
                {
                    return;
                }
                record.state = LeaseState::Released;
                record.expires_at_ms = 0;
                let _ = replace_shared_record(&self.path, &record);
            }
            LeaseBackend::Rpc {
                endpoint,
                session,
                owner,
                stop,
                ..
            } => {
                let sender = {
                    let mut guard = stop.lock().unwrap_or_else(|poison| poison.into_inner());
                    guard.take()
                };
                drop(sender);
                let _ = endpoint.call(
                    "release",
                    &serde_json::json!({
                        "session": session,
                        "owner": owner,
                        "epoch": self.epoch,
                    }),
                );
            }
        }
    }

    /// Refuse to proceed if the lease on disk no longer names this host.
    ///
    /// For the local backend the OS lock already prevents another process from
    /// taking over while this value is alive; this check catches a lease file
    /// removed or replaced by an operator. For the shared backend it also
    /// catches a higher epoch created by another machine after this host's
    /// heartbeat stopped or its TTL expired.
    pub fn ensure_current(&self) -> h_agent_core::Result<()> {
        match &self.backend {
            LeaseBackend::Local { file } => {
                let mut file = file.lock().unwrap_or_else(|poison| poison.into_inner());
                file.seek(SeekFrom::Start(0)).map_err(|error| {
                    lease_error(
                        h_agent_core::ErrorKind::Conflict,
                        format!("lease: could not seek {}: {error}", self.path.display()),
                    )
                })?;
                let mut text = String::new();
                file.read_to_string(&mut text).map_err(|error| {
                    lease_error(
                        h_agent_core::ErrorKind::Conflict,
                        format!("lease: could not read {}: {error}", self.path.display()),
                    )
                })?;
                let epoch = parse_epoch(&text, &self.path)?;
                if epoch != self.epoch {
                    return Err(lease_error(
                        h_agent_core::ErrorKind::Conflict,
                        format!(
                            "lease: session lease moved from epoch {} to {epoch}; \
                             this host no longer owns the session",
                            self.epoch
                        ),
                    ));
                }
                Ok(())
            }
            LeaseBackend::Shared { dir, owner, .. } => {
                let current = current_shared_record(dir).map_err(|error| {
                    lease_error(
                        h_agent_core::ErrorKind::Conflict,
                        format!(
                            "lease: could not verify {}: {}",
                            self.path.display(),
                            error.message()
                        ),
                    )
                })?;
                let Some(record) = current else {
                    return Err(lease_error(
                        h_agent_core::ErrorKind::Conflict,
                        format!(
                            "lease: session lease under {} is missing; this host no longer owns the session",
                            dir.display()
                        ),
                    ));
                };
                if record.epoch != self.epoch {
                    return Err(lease_error(
                        h_agent_core::ErrorKind::Conflict,
                        format!(
                            "lease: session lease moved from epoch {} to {}; \
                             this host no longer owns the session",
                            self.epoch, record.epoch
                        ),
                    ));
                }
                if record.state != LeaseState::Active {
                    return Err(lease_error(
                        h_agent_core::ErrorKind::Conflict,
                        format!(
                            "lease: epoch {} was released; this host no longer owns the session",
                            self.epoch
                        ),
                    ));
                }
                if record.owner != *owner {
                    return Err(lease_error(
                        h_agent_core::ErrorKind::Conflict,
                        format!(
                            "lease: epoch {} is owned by another host; this host no longer owns the session",
                            self.epoch
                        ),
                    ));
                }
                let now = now_ms().map_err(|error| {
                    lease_error(
                        h_agent_core::ErrorKind::Conflict,
                        error.message().to_string(),
                    )
                })?;
                if record.expires_at_ms <= now {
                    return Err(lease_error(
                        h_agent_core::ErrorKind::Conflict,
                        format!(
                            "lease: epoch {} expired; this host no longer owns the session",
                            self.epoch
                        ),
                    ));
                }
                Ok(())
            }
            LeaseBackend::Rpc {
                endpoint,
                session,
                owner,
                ..
            } => {
                let response = endpoint
                    .call(
                        "verify",
                        &serde_json::json!({
                            "session": session,
                            "owner": owner,
                            "epoch": self.epoch,
                        }),
                    )
                    .map_err(|error| {
                        lease_error(
                            h_agent_core::ErrorKind::Conflict,
                            format!("lease: could not verify rpc lease: {}", error.message()),
                        )
                    })?;
                let epoch = response
                    .get("epoch")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0);
                if epoch != self.epoch {
                    return Err(lease_error(
                        h_agent_core::ErrorKind::Conflict,
                        format!(
                            "lease: rpc lease moved from epoch {} to {epoch}; \
                             this host no longer owns the session",
                            self.epoch
                        ),
                    ));
                }
                Ok(())
            }
        }
    }
}

impl Drop for SessionLease {
    fn drop(&mut self) {
        self.release();
    }
}

impl fmt::Debug for LeaseBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LeaseBackend::Local { .. } => f.write_str("Local"),
            LeaseBackend::Shared { dir, ttl_ms, .. } => f
                .debug_struct("Shared")
                .field("dir", dir)
                .field("ttl_ms", ttl_ms)
                .finish(),
            LeaseBackend::Rpc {
                endpoint, ttl_ms, ..
            } => f
                .debug_struct("Rpc")
                .field("endpoint", endpoint)
                .field("ttl_ms", ttl_ms)
                .finish(),
        }
    }
}

fn lease_error(kind: h_agent_core::ErrorKind, message: String) -> h_agent_core::Error {
    h_agent_core::Error::new(kind, message)
}

fn write_local_record(file: &mut File, path: &Path, epoch: u64) -> h_agent_core::Result<()> {
    file.set_len(0).map_err(|error| {
        lease_error(
            h_agent_core::ErrorKind::Io,
            format!("lease: could not reset {}: {error}", path.display()),
        )
    })?;
    file.seek(SeekFrom::Start(0)).map_err(|error| {
        lease_error(
            h_agent_core::ErrorKind::Io,
            format!("lease: could not seek {}: {error}", path.display()),
        )
    })?;
    let record = format!(
        "{LEASE_MAGIC}\nepoch {epoch}\nowner {}\n",
        std::process::id()
    );
    file.write_all(record.as_bytes()).map_err(|error| {
        lease_error(
            h_agent_core::ErrorKind::Io,
            format!("lease: could not write {}: {error}", path.display()),
        )
    })
}

fn shared_lease_dir(data_dir: &Path, session_id: &str) -> PathBuf {
    data_dir.join("leases").join(format!("{session_id}.shared"))
}

fn shared_epoch_path(dir: &Path, epoch: u64) -> PathBuf {
    dir.join(format!("{epoch:020}.lease"))
}

fn parse_shared_ttl(value: Option<&str>) -> h_agent_core::Result<u64> {
    match value.map(str::trim).filter(|value| !value.is_empty()) {
        None => Ok(DEFAULT_SHARED_LEASE_TTL_MS),
        Some(raw) => raw
            .parse::<u64>()
            .ok()
            .filter(|ms| *ms > 0)
            .ok_or_else(|| {
                lease_error(
                    h_agent_core::ErrorKind::Invalid,
                    format!(
                        "lease: {SESSION_LEASE_TTL_ENV}={raw:?} must be a positive integer of milliseconds"
                    ),
                )
            }),
    }
}

fn now_ms() -> h_agent_core::Result<u64> {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| {
            lease_error(
                h_agent_core::ErrorKind::Io,
                "lease: system clock is before the Unix epoch".to_string(),
            )
        })?
        .as_millis();
    u64::try_from(millis).map_err(|_| {
        lease_error(
            h_agent_core::ErrorKind::Io,
            "lease: system clock is out of range".to_string(),
        )
    })
}

fn owner_token() -> String {
    let host = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "host".to_string());
    let host: String = host
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let sequence = NEXT_OWNER.fetch_add(1, Ordering::Relaxed);
    format!(
        "{}:{}:{nanos}:{sequence}",
        if host.is_empty() { "host" } else { &host },
        std::process::id()
    )
}

fn render_shared_record(record: &SharedRecord) -> String {
    let state = match record.state {
        LeaseState::Active => "active",
        LeaseState::Released => "released",
    };
    format!(
        "{SHARED_LEASE_MAGIC}\nepoch {}\nowner {}\nexpires {}\nstate {state}\n",
        record.epoch, record.owner, record.expires_at_ms
    )
}

fn parse_shared_record(text: &str, path: &Path) -> h_agent_core::Result<SharedRecord> {
    let mut lines = text.lines();
    if lines.next() != Some(SHARED_LEASE_MAGIC) {
        return Err(lease_error(
            h_agent_core::ErrorKind::Invalid,
            format!(
                "lease: {} is not a {SHARED_LEASE_MAGIC} file; refusing to guess its owner",
                path.display()
            ),
        ));
    }
    let mut epoch = None;
    let mut owner = None;
    let mut expires = None;
    let mut state = None;
    for line in lines {
        if let Some(value) = line.strip_prefix("epoch ") {
            epoch = value.trim().parse::<u64>().ok();
        } else if let Some(value) = line.strip_prefix("owner ") {
            let value = value.trim();
            if !value.is_empty() && !value.chars().any(char::is_whitespace) {
                owner = Some(value.to_string());
            }
        } else if let Some(value) = line.strip_prefix("expires ") {
            expires = value.trim().parse::<u64>().ok();
        } else if let Some(value) = line.strip_prefix("state ") {
            state = match value.trim() {
                "active" => Some(LeaseState::Active),
                "released" => Some(LeaseState::Released),
                _ => None,
            };
        }
    }
    let (Some(epoch), Some(owner), Some(expires_at_ms), Some(state)) =
        (epoch, owner, expires, state)
    else {
        return Err(lease_error(
            h_agent_core::ErrorKind::Invalid,
            format!(
                "lease: {} has an incomplete shared lease record",
                path.display()
            ),
        ));
    };
    Ok(SharedRecord {
        epoch,
        owner,
        expires_at_ms,
        state,
    })
}

/// Newest epoch record under `dir`, if any. A malformed record at the newest
/// epoch fails closed with `Invalid` instead of falling back to an older one.
fn current_shared_record(dir: &Path) -> h_agent_core::Result<Option<SharedRecord>> {
    let entries = fs::read_dir(dir).map_err(|error| {
        lease_error(
            h_agent_core::ErrorKind::Io,
            format!("lease: could not list {}: {error}", dir.display()),
        )
    })?;
    let mut best: Option<(u64, PathBuf)> = None;
    for entry in entries {
        let entry = entry.map_err(|error| {
            lease_error(
                h_agent_core::ErrorKind::Io,
                format!("lease: could not list {}: {error}", dir.display()),
            )
        })?;
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) != Some("lease") {
            continue;
        }
        let Some(file_epoch) = path
            .file_stem()
            .and_then(|value| value.to_str())
            .and_then(|value| value.parse::<u64>().ok())
        else {
            continue;
        };
        let replace = match &best {
            None => true,
            Some((seen, _)) => file_epoch > *seen,
        };
        if replace {
            best = Some((file_epoch, path));
        }
    }
    let Some((file_epoch, path)) = best else {
        return Ok(None);
    };
    let text = fs::read_to_string(&path).map_err(|error| {
        lease_error(
            h_agent_core::ErrorKind::Io,
            format!("lease: could not read {}: {error}", path.display()),
        )
    })?;
    let record = parse_shared_record(&text, &path)?;
    if record.epoch != file_epoch {
        return Err(lease_error(
            h_agent_core::ErrorKind::Invalid,
            format!(
                "lease: {} filename epoch {file_epoch} does not match record epoch {}",
                path.display(),
                record.epoch
            ),
        ));
    }
    Ok(Some(record))
}

fn create_shared_record(path: &Path, record: &SharedRecord) -> h_agent_core::Result<bool> {
    let mut file = match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => return Ok(false),
        Err(error) => {
            return Err(lease_error(
                h_agent_core::ErrorKind::Io,
                format!("lease: could not create {}: {error}", path.display()),
            ));
        }
    };
    let text = render_shared_record(record);
    if let Err(error) = file
        .write_all(text.as_bytes())
        .and_then(|_| file.sync_all())
    {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(lease_error(
            h_agent_core::ErrorKind::Io,
            format!("lease: could not write {}: {error}", path.display()),
        ));
    }
    Ok(true)
}

fn replace_shared_record(path: &Path, record: &SharedRecord) -> h_agent_core::Result<()> {
    let sequence = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!(
        "tmp.{}.{}.{sequence}",
        std::process::id(),
        now_ms().unwrap_or(0)
    ));
    let text = render_shared_record(record);
    let result = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)
    })();
    result.map_err(|error| {
        let _ = fs::remove_file(&tmp);
        lease_error(
            h_agent_core::ErrorKind::Io,
            format!("lease: could not replace {}: {error}", path.display()),
        )
    })
}

fn spawn_heartbeat(
    path: PathBuf,
    epoch: u64,
    owner: String,
    ttl_ms: u64,
    stop: Receiver<()>,
) -> std::io::Result<()> {
    let interval = Duration::from_millis((ttl_ms / 3).max(1));
    std::thread::Builder::new()
        .name("h-agent-lease-heartbeat".into())
        .spawn(move || loop {
            match stop.recv_timeout(interval) {
                Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {
                    if !renew_shared_lease(&path, epoch, &owner, ttl_ms) {
                        break;
                    }
                }
            }
        })?;
    Ok(())
}

fn spawn_rpc_heartbeat(
    endpoint: RpcEndpoint,
    session: String,
    owner: String,
    epoch: u64,
    ttl_ms: u64,
    stop: Receiver<()>,
) -> std::io::Result<()> {
    let interval = Duration::from_millis((ttl_ms / 3).max(20));
    std::thread::Builder::new()
        .name("h-agent-lease-rpc".into())
        .spawn(move || loop {
            match stop.recv_timeout(interval) {
                Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {
                    let body = serde_json::json!({
                        "session": session,
                        "owner": owner,
                        "epoch": epoch,
                        "ttlMs": ttl_ms,
                    });
                    match endpoint.call("renew", &body) {
                        Ok(_) => {}
                        Err(error) if error.kind() == h_agent_core::ErrorKind::Conflict => break,
                        Err(_) => {}
                    }
                }
            }
        })?;
    Ok(())
}

/// Refresh our own epoch record if it is still ours and active. Returns false
/// when the file disappeared, changed owner/state, or became unreadable so the
/// heartbeat thread stops instead of recreating a stolen lease.
fn renew_shared_lease(path: &Path, epoch: u64, owner: &str, ttl_ms: u64) -> bool {
    let Ok(text) = fs::read_to_string(path) else {
        return false;
    };
    let Ok(mut record) = parse_shared_record(&text, path) else {
        return false;
    };
    if record.epoch != epoch || record.owner != owner || record.state != LeaseState::Active {
        return false;
    }
    let Ok(now) = now_ms() else {
        return false;
    };
    record.expires_at_ms = now.saturating_add(ttl_ms);
    // A transient write failure is retried on the next tick; the record still
    // expires on schedule if the failure persists, which is fail closed.
    if replace_shared_record(path, &record).is_err() {
        return true;
    }
    true
}

pub(crate) fn is_safe_session_id(session_id: &str) -> bool {
    !session_id.is_empty()
        && session_id != "."
        && session_id != ".."
        && !session_id.contains("..")
        && !session_id.chars().any(|c| {
            c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
}

fn lease_path(data_dir: &Path, session_id: &str) -> PathBuf {
    data_dir.join("leases").join(format!("{session_id}.lease"))
}

fn read_epoch(file: &mut File, path: &Path) -> h_agent_core::Result<u64> {
    let mut text = String::new();
    file.seek(SeekFrom::Start(0)).map_err(|error| {
        h_agent_core::Error::new(
            h_agent_core::ErrorKind::Io,
            format!("lease: could not seek {}: {error}", path.display()),
        )
    })?;
    file.read_to_string(&mut text).map_err(|error| {
        h_agent_core::Error::new(
            h_agent_core::ErrorKind::Io,
            format!("lease: could not read {}: {error}", path.display()),
        )
    })?;
    if text.trim().is_empty() {
        return Ok(0);
    }
    parse_epoch(&text, path)
}

fn parse_epoch(text: &str, path: &Path) -> h_agent_core::Result<u64> {
    let mut lines = text.lines();
    if lines.next() != Some(LEASE_MAGIC) {
        return Err(h_agent_core::Error::new(
            h_agent_core::ErrorKind::Invalid,
            format!(
                "lease: {} is not a {LEASE_MAGIC} file; refusing to guess its epoch",
                path.display()
            ),
        ));
    }
    let epoch = lines
        .find_map(|line| line.strip_prefix("epoch "))
        .and_then(|value| value.trim().parse::<u64>().ok())
        .ok_or_else(|| {
            h_agent_core::Error::new(
                h_agent_core::ErrorKind::Invalid,
                format!("lease: {} has no readable epoch", path.display()),
            )
        })?;
    Ok(epoch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use h_agent_core::ErrorKind;

    fn scratch(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        std::env::temp_dir().join(format!("agent-lease-{name}-{}-{nanos}", std::process::id()))
    }

    #[test]
    fn one_session_has_one_host_at_a_time() {
        let dir = scratch("exclusive");
        let session = "lease_exclusive";
        let first = SessionLease::acquire(&dir, session).expect("first host claims the session");
        assert_eq!(first.epoch(), 1);

        let refused = SessionLease::acquire(&dir, session)
            .expect_err("a second host must not own the same session");
        assert_eq!(refused.kind(), ErrorKind::Conflict);
        assert!(
            refused.message().contains("already owned"),
            "the refusal must say why: {}",
            refused.message()
        );

        drop(first);
        let second = SessionLease::acquire(&dir, session).expect("the lease is free after drop");
        assert_eq!(second.epoch(), 2, "a takeover increments the epoch");
        drop(second);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn release_frees_the_lock_while_the_old_handle_is_alive() {
        let dir = scratch("release");
        let session = "lease_release";
        let first = std::sync::Arc::new(
            SessionLease::acquire(&dir, session).expect("first host claims the session"),
        );
        // An event log or a finishing turn can still hold this handle after the
        // host cache lets go of it. That must not keep the lease locked.
        let event_log_handle = std::sync::Arc::clone(&first);
        first.release();

        let second = SessionLease::acquire(&dir, session)
            .expect("a released lease is free while the old Arc lives");
        assert_eq!(second.epoch(), 2, "the replacement takes the next epoch");
        let stale = first
            .ensure_current()
            .expect_err("the old handle must not write");
        assert_eq!(stale.kind(), ErrorKind::Conflict);

        drop(event_log_handle);
        drop(second);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_absent_lease_starts_at_epoch_one() {
        let dir = scratch("fresh");
        let lease = SessionLease::acquire(&dir, "lease_fresh").expect("fresh lease");
        assert_eq!(lease.epoch(), 1);
        drop(lease);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_replaced_epoch_is_refused() {
        let dir = scratch("epoch");
        let lease = SessionLease::acquire(&dir, "lease_epoch").expect("lease");
        lease
            .ensure_current()
            .expect("this host still owns its epoch");

        // Rewrite through the handle that holds the lock. Another process
        // cannot do this while the lock is alive, but an operator or a broken
        // recovery tool can; the epoch check is what refuses to write after it.
        let LeaseBackend::Local { file } = &lease.backend else {
            panic!("expected local backend");
        };
        {
            let mut file = file.lock().unwrap_or_else(|poison| poison.into_inner());
            file.set_len(0).expect("truncate lease");
            file.seek(SeekFrom::Start(0)).expect("seek lease");
            file.write_all(format!("{LEASE_MAGIC}\nepoch 99\nowner 1\n").as_bytes())
                .expect("replace lease record");
            file.sync_all().expect("sync lease");
        }
        let error = lease
            .ensure_current()
            .expect_err("a replaced epoch must stop this host");
        assert_eq!(error.kind(), ErrorKind::Conflict);
        drop(lease);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unreadable_lease_fails_closed() {
        let dir = scratch("bad");
        std::fs::create_dir_all(dir.join("leases")).expect("leases dir");
        std::fs::write(dir.join("leases").join("lease_bad.lease"), "not a lease\n")
            .expect("bad record");
        let error = SessionLease::acquire(&dir, "lease_bad")
            .expect_err("an unknown lease format must not be guessed");
        assert_eq!(error.kind(), ErrorKind::Invalid);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_session_id_cannot_escape_the_lease_directory() {
        let dir = scratch("path");
        for id in ["", ".", "..", "../out", "a/b", r"a\b", "C:name"] {
            let error = SessionLease::acquire(&dir, id)
                .expect_err("a path-like session id must be refused");
            assert_eq!(error.kind(), ErrorKind::Invalid, "id {id:?}");
            let error = SessionLease::acquire_shared(&dir, id, Duration::from_secs(5))
                .expect_err("a path-like session id must be refused in shared mode too");
            assert_eq!(error.kind(), ErrorKind::Invalid, "shared id {id:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn spawn_test_rpc_coordinator() -> (
        String,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
        std::thread::JoinHandle<std::io::Result<()>>,
    ) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind rpc coordinator");
        let address = listener.local_addr().expect("coordinator address");
        let coordinator = std::sync::Arc::new(super::super::lease_rpc::LeaseCoordinator::new());
        let shutdown = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let thread_shutdown = std::sync::Arc::clone(&shutdown);
        let server = std::thread::spawn(move || {
            super::super::lease_rpc::serve_lease_http(
                listener,
                coordinator,
                None,
                Some(thread_shutdown),
            )
        });
        (format!("http://{address}"), shutdown, server)
    }

    #[test]
    fn rpc_lease_serializes_hosts_fences_stale_epochs_and_renews() {
        let (url, shutdown, server) = spawn_test_rpc_coordinator();
        let first =
            SessionLease::acquire_rpc("rpc_s1", &url, None, None, Duration::from_millis(180))
                .expect("first rpc host claims the lease");
        assert_eq!(first.epoch(), 1);
        first.ensure_current().expect("fresh rpc lease is current");

        let refused =
            SessionLease::acquire_rpc("rpc_s1", &url, None, None, Duration::from_millis(180))
                .expect_err("a second host must not own a live rpc lease");
        assert_eq!(refused.kind(), ErrorKind::Conflict);

        // Sleep past one TTL without contacting the coordinator from the test:
        // the background heartbeat must have renewed the lease.
        std::thread::sleep(Duration::from_millis(280));
        first
            .ensure_current()
            .expect("rpc heartbeat kept the lease alive past its ttl");

        first.release();
        let stale = first
            .ensure_current()
            .expect_err("a released rpc host must not write before anyone takes over");
        assert_eq!(stale.kind(), ErrorKind::Conflict);

        let second =
            SessionLease::acquire_rpc("rpc_s1", &url, None, None, Duration::from_millis(500))
                .expect("a released rpc lease can be taken over immediately");
        assert_eq!(second.epoch(), 2);
        second
            .ensure_current()
            .expect("replacement rpc lease is current");
        let stale = first
            .ensure_current()
            .expect_err("the old rpc epoch must be fenced out after takeover");
        assert_eq!(stale.kind(), ErrorKind::Conflict);
        assert!(
            stale.message().contains("moved from epoch 1 to 2"),
            "{}",
            stale.message()
        );
        drop(second);

        shutdown.store(true, std::sync::atomic::Ordering::Relaxed);
        server.join().expect("coordinator thread").expect("serve");
    }

    #[test]
    fn shared_lease_excludes_other_hosts_and_fences_the_old_one() {
        let dir = scratch("shared_exclusive");
        let session = "lease_shared_exclusive";
        let first = SessionLease::acquire_shared(&dir, session, Duration::from_secs(5))
            .expect("first host claims the shared lease");
        assert_eq!(first.epoch(), 1);
        first
            .ensure_current()
            .expect("fresh shared lease is current");

        let refused = SessionLease::acquire_shared(&dir, session, Duration::from_secs(5))
            .expect_err("a second host must not own a live shared lease");
        assert_eq!(refused.kind(), ErrorKind::Conflict);
        assert!(refused.message().contains("already owned"));

        first.release();
        let stale = first
            .ensure_current()
            .expect_err("a released host must not write before anyone takes over");
        assert_eq!(stale.kind(), ErrorKind::Conflict);

        let second = SessionLease::acquire_shared(&dir, session, Duration::from_secs(5))
            .expect("a released shared lease can be taken over immediately");
        assert_eq!(second.epoch(), 2);
        second
            .ensure_current()
            .expect("replacement lease is current");
        let stale = first
            .ensure_current()
            .expect_err("the old epoch must be fenced out after takeover");
        assert_eq!(stale.kind(), ErrorKind::Conflict);
        assert!(stale.message().contains("moved from epoch 1 to 2"));

        drop(second);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shared_lease_takes_over_after_expiry_and_stops_the_old_heartbeat() {
        let dir = scratch("shared_expiry");
        let session = "lease_shared_expiry";
        let first = SessionLease::acquire_shared(&dir, session, Duration::from_secs(5))
            .expect("first host claims the shared lease");
        let (owner, ttl_ms) = match &first.backend {
            LeaseBackend::Shared {
                owner,
                ttl_ms,
                stop,
                ..
            } => {
                let sender = stop
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .take();
                drop(sender);
                (owner.clone(), *ttl_ms)
            }
            LeaseBackend::Local { .. } | LeaseBackend::Rpc { .. } => {
                panic!("expected shared backend")
            }
        };

        // Simulate a crashed host whose heartbeat is gone and whose record has
        // already expired: the next host must be allowed to claim the epoch.
        let text = std::fs::read_to_string(&first.path).expect("read first record");
        let mut record = parse_shared_record(&text, &first.path).expect("parse first record");
        record.expires_at_ms = 1;
        record.owner = owner.clone();
        replace_shared_record(&first.path, &record).expect("expire first record");
        assert_eq!(ttl_ms, 5_000);

        let second = SessionLease::acquire_shared(&dir, session, Duration::from_secs(5))
            .expect("an expired shared lease can be taken over");
        assert_eq!(second.epoch(), 2);
        let stale = first
            .ensure_current()
            .expect_err("the expired host must be fenced out");
        assert_eq!(stale.kind(), ErrorKind::Conflict);
        assert!(stale.message().contains("moved from epoch 1 to 2"));
        second.ensure_current().expect("new owner is current");

        drop(second);
        drop(first);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shared_lease_fails_closed_on_bad_records() {
        let dir = scratch("shared_bad");
        let shared_dir = shared_lease_dir(&dir, "lease_shared_bad");
        std::fs::create_dir_all(&shared_dir).expect("shared lease dir");
        std::fs::write(shared_epoch_path(&shared_dir, 1), "not a shared lease\n")
            .expect("bad shared record");
        let error = SessionLease::acquire_shared(&dir, "lease_shared_bad", Duration::from_secs(5))
            .expect_err("a bad shared lease record must not be guessed");
        assert_eq!(error.kind(), ErrorKind::Invalid);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shared_lease_concurrent_hosts_have_one_winner() {
        let dir = scratch("shared_race");
        let threads = 6;
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(threads));
        let mut handles = Vec::new();
        for _ in 0..threads {
            let dir = dir.clone();
            let barrier = std::sync::Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                SessionLease::acquire_shared(&dir, "lease_shared_race", Duration::from_secs(5))
            }));
        }
        let results: Vec<_> = handles
            .into_iter()
            .map(|handle| handle.join().expect("acquire thread"))
            .collect();
        let mut winners = Vec::new();
        let mut losers = 0;
        for result in results {
            match result {
                Ok(lease) => winners.push(lease),
                Err(error) => {
                    assert!(
                        matches!(error.kind(), ErrorKind::Conflict | ErrorKind::Invalid),
                        "unexpected loser error: {:?} {}",
                        error.kind(),
                        error.message()
                    );
                    losers += 1;
                }
            }
        }
        assert_eq!(winners.len(), 1, "only one concurrent host may win");
        assert_eq!(losers, threads - 1);
        assert_eq!(winners[0].epoch(), 1);
        winners[0].ensure_current().expect("winner is current");
        drop(winners);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shared_ttl_parsing_uses_default_and_rejects_bad_values() {
        assert_eq!(
            parse_shared_ttl(None).expect("default ttl"),
            DEFAULT_SHARED_LEASE_TTL_MS
        );
        assert_eq!(parse_shared_ttl(Some(" 250 ")).expect("explicit ttl"), 250);
        for bad in ["0", "abc", "-1"] {
            let error = parse_shared_ttl(Some(bad)).expect_err("bad ttl must be refused");
            assert_eq!(error.kind(), ErrorKind::Invalid, "ttl {bad:?}");
        }
    }
}
