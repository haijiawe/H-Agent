//! `job`: start a command in the background, then poll its log or stop it.
//!
//! A job is a process, not a second session. Without a daemon it is
//! process-local: the event log records the tool calls that started and observed
//! it, but a harness restart drops the job table. With `h-agent job daemon`
//! running for the same workspace and sandbox, a start is submitted to that
//! long-lived process instead, and a later harness process can still read the
//! log and ask the daemon to kill it. Every answer says which of the two owns the
//! job, so a model never claims a live handle it does not have.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use h_agent_exec::{Command, Pipe};
use h_agent_run::{RunRecord, RunStatus, RunStore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::builtin::danger::dangerous;
use crate::builtin::shell::{shell_invocation, SHELL_CODE_BLOCKED};
use crate::contract::{decode_args, Call, Meta, Result as ToolResult, CODE_IO_ERROR, ERR_BAD_ARGS};
use crate::receipt::{self, Claim, Lookup, Receipts};
use crate::truncate::{effective_limits, Limits};
use crate::Tool;

const MAX_LOG_BYTES: usize = 8 << 20;
/// The log is allowed to grow to twice its cap before it is rotated down to the
/// cap, so the rewrite is amortised: one copy per cap-worth of new output instead
/// of one per chunk.
const LOG_ROTATE_AT: usize = MAX_LOG_BYTES * 2;
const DEFAULT_OUTPUT_BYTES: usize = 64 << 10;
const MAX_OUTPUT_BYTES: usize = 512 << 10;
const MAX_JOBS: usize = 64;
const DAEMON_HEARTBEAT: Duration = Duration::from_secs(1);
const DAEMON_STALE: Duration = Duration::from_secs(5);
const DAEMON_ACK: Duration = Duration::from_secs(5);
const DAEMON_POLL: Duration = Duration::from_millis(100);
const JOB_SCOPE_NOTE: &str =
    "jobs without a daemon are process-local: a harness restart cannot resume a live handle. A manifest and its log survive on disk, so a recovered job is reported as orphaned, never as running or exited. While the owning process is alive it watches the shared run record for cancellation, so another process can still ask it to stop the job; with `h-agent job daemon` running for this workspace and sandbox, a later process can also ask that daemon to kill the job.";
static NEXT_JOB: AtomicU64 = AtomicU64::new(1);
static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);

pub struct JobTool {
    limits: Limits,
    manager: Arc<JobManager>,
    receipts: Option<Receipts>,
}

struct JobManager {
    jobs: Mutex<BTreeMap<String, JobRecord>>,
    sandbox: Option<Arc<dyn h_agent_exec::Sandbox>>,
}

struct JobRecord {
    id: String,
    command: String,
    description: String,
    started_unix_ms: u64,
    finished_unix_ms: Option<u64>,
    status: JobStatus,
    exit_code: Option<i32>,
    error: Option<String>,
    log: PathBuf,
    log_bytes: Arc<AtomicUsize>,
    log_truncated: Arc<AtomicBool>,
    /// Bytes the cap refused. `log_truncated` says "something was dropped"; this
    /// says how much, which is what a reader deciding whether to widen the cap
    /// (or start the job again with a filter) actually needs.
    log_dropped: Arc<AtomicUsize>,
    cancelled: Arc<AtomicBool>,
    timeout_ms: u64,
    /// This process holds the runner thread. A recovered manifest does not.
    owned: bool,
    /// Set when this job was started by an explicit rerun of another job.
    rerun_of: Option<String>,
}

/// The durable half of a job: one JSON file next to the log. It is written at
/// start and rewritten at every observed transition. A later process reads it
/// to recover the command, the log and the last known state; it never invents a
/// live handle it does not own.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JobManifest {
    #[serde(default = "manifest_version")]
    version: u32,
    id: String,
    command: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    started_unix_ms: u64,
    #[serde(default)]
    finished_unix_ms: Option<u64>,
    status: String,
    #[serde(default)]
    exit_code: Option<i32>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    timeout_ms: u64,
    /// The job this one was explicitly rerun from, if any. The old manifest
    /// and log are never rewritten; this records the lineage on the new job.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rerun_of: Option<String>,
}

fn manifest_version() -> u32 {
    1
}

/// One request file consumed by `h-agent job daemon`. The tool writes it
/// atomically; the daemon deletes it after acting. An unreadable or unknown
/// request is deleted and logged, never guessed at. Requests name one daemon
/// instance (`target_pid` + `target_started_unix_ms`) so a request left behind
/// by a dead or timed-out daemon is never replayed by a later one, including
/// after a policy change.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DaemonRequest {
    #[serde(default = "manifest_version")]
    version: u32,
    action: String,
    id: String,
    #[serde(default)]
    command: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    timeout_ms: u64,
    #[serde(default)]
    requested_unix_ms: u64,
    #[serde(default)]
    target_pid: u32,
    #[serde(default)]
    target_started_unix_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rerun_of: Option<String>,
}

/// The part of a sandbox policy that decides what a daemon's children may do.
/// A backend name alone (`windows-job-object+appcontainer`) is shared by every
/// mode, so adoption must compare this policy too; otherwise a read-only tool
/// set could submit work to a workspace-write daemon.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct JobDaemonPolicy {
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub extra_write: Vec<String>,
    #[serde(default)]
    pub allow_net: bool,
}

impl JobDaemonPolicy {
    pub fn from_policy(policy: &h_agent_exec::SandboxPolicy) -> Self {
        Self {
            mode: policy.mode.clone(),
            extra_write: policy.extra_write.clone(),
            allow_net: policy.allow_net,
        }
    }
}

/// The daemon's claim to be alive for one workspace. `pid` is checked before
/// the heartbeat age, because a clock jump must not revive a dead process.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DaemonManifest {
    #[serde(default = "manifest_version")]
    version: u32,
    pid: u32,
    workspace: String,
    sandbox: String,
    #[serde(default)]
    policy: JobDaemonPolicy,
    started_unix_ms: u64,
    heartbeat_unix_ms: u64,
}

/// What `h-agent job ensure` needs to know about a workspace's daemon without
/// guessing from a pid alone.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct JobDaemonStatus {
    /// `missing`, `unreadable`, `dead`, `stale` or `active`.
    pub state: &'static str,
    pub pid: Option<u32>,
    pub sandbox: Option<String>,
    pub policy: Option<JobDaemonPolicy>,
    pub heartbeat_age_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn canonical_workspace(workspace: &Path) -> PathBuf {
    fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf())
}

fn next_job_id() -> String {
    format!(
        "j{}-{}",
        std::process::id(),
        NEXT_JOB.fetch_add(1, Ordering::Relaxed)
    )
}

/// Canonical kernel run records for process jobs live beside the frozen
/// `.h-agent/jobs/<id>.json` CLI manifests, under `.h-agent/runs/<id>/run.json`.
fn run_store(workspace: &Path) -> RunStore {
    RunStore::new(crate::state::dir(workspace).join("runs"))
}

fn workspace_from_log(log: &Path) -> Option<&Path> {
    log.parent()?.parent()?.parent()
}

fn run_status_of(status: JobStatus) -> RunStatus {
    match status {
        JobStatus::Running => RunStatus::Running,
        JobStatus::Exited => RunStatus::Completed,
        JobStatus::Failed | JobStatus::Timeout => RunStatus::Failed,
        JobStatus::Killed => RunStatus::Cancelled,
        JobStatus::Orphaned => RunStatus::Orphaned,
    }
}

fn run_record_from_job(job: &JobRecord) -> RunRecord {
    let status = run_status_of(job.status);
    let name = if job.description.trim().is_empty() {
        job.command.clone()
    } else {
        job.description.clone()
    };
    let mut record = RunRecord::new(job.id.clone(), "process", name);
    record.started_at = i64::try_from(job.started_unix_ms).unwrap_or(i64::MAX);
    record.finished_at = job
        .finished_unix_ms
        .map(|ms| i64::try_from(ms).unwrap_or(i64::MAX));
    record.owner_pid = if job.owned {
        Some(std::process::id())
    } else {
        None
    };
    record.status = status;
    if status.is_terminal() {
        record.lease_until = None;
    } else if job.owned {
        record.renew_lease(h_agent_run::DEFAULT_LEASE_MS);
    }
    record.error = job.error.clone().or_else(|| {
        if job.status == JobStatus::Timeout {
            Some(format!("job timed out after {} ms", job.timeout_ms))
        } else {
            None
        }
    });
    record.result = Some(json!({
        "jobStatus": job.status.as_str(),
        "command": job.command,
        "description": job.description,
        "rerunOf": job.rerun_of,
        "exitCode": job.exit_code,
        "timeoutMs": job.timeout_ms,
        "log": format!("{}/jobs/{}.log", crate::state::DIR, job.id),
    }));
    record
}

fn live_owner_record(workspace: &Path, id: &str) -> bool {
    match run_store(workspace).load(id) {
        Ok(Some(record)) => {
            record.status == RunStatus::Running
                && record.owner_pid.is_some_and(h_agent_exec::process_alive)
                && !record.lease_expired(h_agent_core::now_millis())
        }
        _ => false,
    }
}

fn sync_run_record(workspace: &Path, job: &JobRecord) -> Option<String> {
    let store = run_store(workspace);
    let record = run_record_from_job(job);
    // The guard runs under the run lock: a recovered view cannot overwrite a
    // live owner's record, its lease, or its pending cancellation request.
    match store.save_with_guard(&record, |existing, incoming| {
        matches!(incoming.status, RunStatus::Running | RunStatus::Orphaned)
            && existing.status == RunStatus::Running
            && existing.owner_pid.is_some_and(h_agent_exec::process_alive)
            && !existing.lease_expired(h_agent_core::now_millis())
    }) {
        Ok(_) => None,
        Err(err) => Some(format!("could not write run record for {}: {err}", job.id)),
    }
}

fn jobs_dir(workspace: &Path) -> PathBuf {
    crate::state::dir(workspace).join("jobs")
}

fn requests_dir(workspace: &Path) -> PathBuf {
    jobs_dir(workspace).join("requests")
}

fn daemon_manifest_path(workspace: &Path) -> PathBuf {
    jobs_dir(workspace).join("daemon.json")
}

fn read_daemon_manifest(workspace: &Path) -> Result<Option<DaemonManifest>, String> {
    let path = daemon_manifest_path(workspace);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("could not read {}: {err}", path.display())),
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|err| format!("unreadable daemon manifest {}: {err}", path.display()))
}

/// Report whether the manifest describes an active daemon, a live process
/// whose heartbeat is stale, a dead pid, unreadable bytes, or no manifest.
/// Callers can therefore refuse to start a second daemon when the pid is still
/// alive even though a clock jump or suspension made the heartbeat stale.
pub fn job_daemon_status(workspace: &Path) -> JobDaemonStatus {
    match read_daemon_manifest(workspace) {
        Ok(None) => JobDaemonStatus {
            state: "missing",
            pid: None,
            sandbox: None,
            policy: None,
            heartbeat_age_ms: None,
            detail: None,
        },
        Err(detail) => JobDaemonStatus {
            state: "unreadable",
            pid: None,
            sandbox: None,
            policy: None,
            heartbeat_age_ms: None,
            detail: Some(detail),
        },
        Ok(Some(manifest)) => {
            let age = now_unix_ms().saturating_sub(manifest.heartbeat_unix_ms);
            let state = if manifest.pid == 0 || !h_agent_exec::process_alive(manifest.pid) {
                "dead"
            } else if age > DAEMON_STALE.as_millis() as u64 {
                "stale"
            } else {
                "active"
            };
            JobDaemonStatus {
                state,
                pid: Some(manifest.pid),
                sandbox: Some(manifest.sandbox),
                policy: Some(manifest.policy),
                heartbeat_age_ms: Some(age),
                detail: None,
            }
        }
    }
}

/// The live daemon for this workspace, if its pid is still alive and its last
/// heartbeat is recent. A stale heartbeat is not a daemon: an unreachable live
/// handle is exactly what "orphaned" exists to describe.
fn daemon_active(workspace: &Path) -> Option<DaemonManifest> {
    let manifest = read_daemon_manifest(workspace).ok().flatten()?;
    if manifest.pid == 0 || !h_agent_exec::process_alive(manifest.pid) {
        return None;
    }
    if now_unix_ms().saturating_sub(manifest.heartbeat_unix_ms) > DAEMON_STALE.as_millis() as u64 {
        return None;
    }
    Some(manifest)
}

fn write_daemon_manifest(
    workspace: &Path,
    pid: u32,
    sandbox: &str,
    policy: &JobDaemonPolicy,
    started_unix_ms: u64,
) -> Result<(), String> {
    let path = daemon_manifest_path(workspace);
    let manifest = DaemonManifest {
        version: manifest_version(),
        pid,
        workspace: canonical_workspace(workspace)
            .to_string_lossy()
            .into_owned(),
        sandbox: sandbox.to_string(),
        policy: policy.clone(),
        started_unix_ms,
        heartbeat_unix_ms: now_unix_ms(),
    };
    let body = serde_json::to_vec_pretty(&manifest)
        .map_err(|err| format!("could not encode {}: {err}", path.display()))?;
    // A reader must never observe a half-written heartbeat. Publish through a
    // process-owned temporary file and replace the manifest in one rename.
    let temporary = path.with_extension(format!("tmp.{}", std::process::id()));
    fs::write(&temporary, body)
        .map_err(|err| format!("could not write {}: {err}", temporary.display()))?;
    if let Err(err) = fs::rename(&temporary, &path) {
        let _ = fs::remove_file(&temporary);
        return Err(format!("could not publish {}: {err}", path.display()));
    }
    Ok(())
}

fn write_daemon_request(workspace: &Path, request: &DaemonRequest) -> Result<(), String> {
    let directory = requests_dir(workspace);
    fs::create_dir_all(&directory)
        .map_err(|err| format!("could not create {}: {err}", directory.display()))?;
    let sequence = NEXT_REQUEST.fetch_add(1, Ordering::Relaxed);
    let name = format!(
        "req-{}-{}-{sequence}.json",
        now_unix_ms(),
        std::process::id()
    );
    let path = directory.join(name);
    let temporary = path.with_extension("tmp");
    let body = serde_json::to_vec_pretty(request)
        .map_err(|err| format!("could not encode {}: {err}", path.display()))?;
    fs::write(&temporary, body)
        .map_err(|err| format!("could not write {}: {err}", temporary.display()))?;
    fs::rename(&temporary, &path)
        .map_err(|err| format!("could not publish {}: {err}", path.display()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JobStatus {
    Running,
    Exited,
    Failed,
    Timeout,
    Killed,
    /// Recovered from a manifest written by an earlier harness process. The
    /// command may still be alive, but this process owns no handle and must not
    /// claim to know its exit.
    Orphaned,
}

impl JobStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Exited => "exited",
            Self::Failed => "failed",
            Self::Timeout => "timeout",
            Self::Killed => "killed",
            Self::Orphaned => "orphaned",
        }
    }

    /// A manifest alone never proves this process owns a live child. A row that
    /// still says `running` is treated as orphaned until a fresh run record
    /// names a live owner for it; an active daemon manifest for the workspace
    /// does not prove that daemon owns *this* job (it may have just started
    /// after an older owner died).
    fn from_manifest(value: &str) -> Self {
        match value {
            "exited" => Self::Exited,
            "failed" => Self::Failed,
            "timeout" => Self::Timeout,
            "killed" => Self::Killed,
            _ => Self::Orphaned,
        }
    }
}

#[derive(Deserialize)]
struct JobArgs {
    action: String,
    #[serde(default)]
    id: String,
    #[serde(default)]
    command: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    timeout_ms: u64,
    #[serde(default)]
    from: u64,
    #[serde(default)]
    max_bytes: u64,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    status: String,
    /// Optional stable token for a `start`. Present only when a receipt store
    /// is configured; other actions reject it rather than ignore it.
    #[serde(default, rename = "idempotencyKey")]
    idempotency_key: String,
}

/// Keep the last `keep` bytes of an open log and drop the front, in place.
///
/// In place because the file is already open for writing by the job's observer and
/// a rename would swap the handle every reader is holding. The tail is read
/// first, then written back at offset zero and the file is cut: a crash between
/// the write and the cut leaves a longer file with the newest bytes at the front
/// duplicated, which the reader survives, while the reverse order would leave a
/// torn log.
fn rotate_log(file: &mut std::fs::File, keep: usize) -> std::io::Result<usize> {
    use std::io::{Read, Seek, SeekFrom};
    let len = file.metadata()?.len() as usize;
    if len <= keep {
        return Ok(len);
    }
    let mut tail = vec![0u8; keep];
    file.seek(SeekFrom::Start((len - keep) as u64))?;
    file.read_exact(&mut tail)?;
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&tail)?;
    file.set_len(keep as u64)?;
    file.seek(SeekFrom::End(0))?;
    Ok(keep)
}

impl JobManager {
    fn new(sandbox: Option<Arc<dyn h_agent_exec::Sandbox>>) -> Self {
        Self {
            jobs: Mutex::new(BTreeMap::new()),
            sandbox,
        }
    }

    fn sandbox_name(&self) -> &str {
        self.sandbox
            .as_ref()
            .map(|sandbox| sandbox.name())
            .unwrap_or("none")
    }

    fn daemon_policy(&self) -> JobDaemonPolicy {
        self.sandbox
            .as_ref()
            .map(|sandbox| JobDaemonPolicy::from_policy(&sandbox.policy()))
            .unwrap_or_default()
    }

    /// A daemon is only adopted when both its backend and its enforced policy
    /// match: the backend name is shared across modes on most platforms.
    fn daemon_matches(&self, daemon: &DaemonManifest) -> bool {
        daemon.sandbox == self.sandbox_name() && daemon.policy == self.daemon_policy()
    }

    fn active_daemon(&self, workspace: &Path) -> Option<DaemonManifest> {
        daemon_active(workspace).filter(|daemon| self.daemon_matches(daemon))
    }

    /// Hand a start to the live daemon. The request is durable before this
    /// returns; waiting for the manifest is only an acknowledgement, not a
    /// second ownership claim. A timeout leaves the request in place and says
    /// so, because deleting it could discard a job the daemon is about to run.
    fn daemon_start(
        &self,
        daemon: &DaemonManifest,
        command: &str,
        description: &str,
        timeout_ms: u64,
        rerun_of: Option<&str>,
        workspace: &Path,
    ) -> ToolResult {
        let id = next_job_id();
        let request = DaemonRequest {
            version: manifest_version(),
            action: "start".into(),
            id: id.clone(),
            command: command.to_string(),
            description: description.trim().to_string(),
            timeout_ms,
            requested_unix_ms: now_unix_ms(),
            target_pid: daemon.pid,
            target_started_unix_ms: daemon.started_unix_ms,
            rerun_of: rerun_of.map(str::to_string),
        };
        if let Err(err) = write_daemon_request(workspace, &request) {
            return ToolResult::error(
                "job_daemon_unavailable",
                format!("job: could not submit to the daemon: {err}; nothing was started"),
            );
        }
        let manifest = jobs_dir(workspace).join(format!("{id}.json"));
        let deadline = Instant::now() + DAEMON_ACK;
        loop {
            if let Ok(bytes) = fs::read(&manifest) {
                if let Ok(record) = serde_json::from_slice::<JobManifest>(&bytes) {
                    let status = record.status;
                    let mut out = ToolResult::ok(format!(
                        "job submitted to the daemon: {id}\ncommand: {command}\nlog: .h-agent/jobs/{id}.log\nstatus: {status}\n{JOB_SCOPE_NOTE}\nuse action=status or action=output with id={id}"
                    ));
                    out.meta.insert("action".into(), json!("start"));
                    out.meta.insert("id".into(), json!(id));
                    out.meta.insert("command".into(), json!(command));
                    out.meta.insert(
                        "log".into(),
                        json!(format!("{}/jobs/{id}.log", crate::state::DIR)),
                    );
                    out.meta.insert("status".into(), json!(status));
                    out.meta.insert("daemon".into(), json!(true));
                    if let Some(source) = rerun_of {
                        out.meta.insert("rerunOf".into(), json!(source));
                    }
                    return out;
                }
            }
            if Instant::now() >= deadline {
                return ToolResult::error(
                    "job_daemon_unacknowledged",
                    format!(
                        "job: wrote the daemon request for {id}, but no manifest appeared within {}s; \
                         the request is still in .h-agent/jobs/requests and may yet run. Check action=status before retrying, \
                         or remove the request if the daemon is gone",
                        DAEMON_ACK.as_secs()
                    ),
                );
            }
            thread::sleep(DAEMON_POLL);
        }
    }

    fn daemon_kill(&self, daemon: &DaemonManifest, id: &str, workspace: &Path) -> ToolResult {
        let request = DaemonRequest {
            version: manifest_version(),
            action: "kill".into(),
            id: id.to_string(),
            command: String::new(),
            description: String::new(),
            timeout_ms: 0,
            requested_unix_ms: now_unix_ms(),
            target_pid: daemon.pid,
            target_started_unix_ms: daemon.started_unix_ms,
            rerun_of: None,
        };
        match write_daemon_request(workspace, &request) {
            Ok(()) => ToolResult::ok(format!(
                "job {id}: kill requested through the daemon; the daemon stops the child on its next poll\n{JOB_SCOPE_NOTE}\n"
            ))
            .with_meta("id", json!(id))
            .with_meta("status", json!("killing"))
            .with_meta("daemon", json!(true)),
            Err(err) => ToolResult::error(
                "job_daemon_unavailable",
                format!("job: could not ask the daemon to kill {id}: {err}"),
            ),
        }
    }

    /// Write the durable manifest beside the log. A failure is reported in the
    /// tool answer, but never turns a running job into a failed one.
    fn persist(job: &JobRecord) -> Option<String> {
        let manifest = JobManifest {
            version: manifest_version(),
            id: job.id.clone(),
            command: job.command.clone(),
            description: job.description.clone(),
            started_unix_ms: job.started_unix_ms,
            finished_unix_ms: job.finished_unix_ms,
            status: job.status.as_str().to_string(),
            exit_code: job.exit_code,
            error: job.error.clone(),
            timeout_ms: job.timeout_ms,
            rerun_of: job.rerun_of.clone(),
        };
        let path = job.log.with_extension("json");
        let mut problems = Vec::new();
        match serde_json::to_vec_pretty(&manifest) {
            Ok(body) => {
                if let Err(err) = fs::write(&path, body) {
                    problems.push(format!("could not write {:?}: {err}", path));
                }
            }
            Err(err) => problems.push(format!("could not encode {:?}: {err}", path)),
        }
        if let Some(workspace) = workspace_from_log(&job.log) {
            if let Some(problem) = sync_run_record(workspace, job) {
                problems.push(problem);
            }
        } else {
            problems.push(format!(
                "could not locate workspace for run record from {:?}",
                job.log
            ));
        }
        if problems.is_empty() {
            None
        } else {
            Some(problems.join("; "))
        }
    }

    /// Recover manifests for this workspace. Only entries this process does not
    /// already own are inserted. A manifest that still says `running` is
    /// downgraded to `orphaned` unless a fresh run record proves a live owner
    /// (owner pid alive and lease unexpired) holds the handle: a new process has
    /// no handle, and a live daemon for the workspace may not own this older
    /// manifest, so claiming a live status would be the exact lie this registry
    /// exists to prevent.
    fn discover(&self, workspace: &Path) {
        let dir = jobs_dir(workspace);
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) => return,
        };
        let mut found = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            if path.file_name().and_then(|name| name.to_str()) == Some("daemon.json") {
                continue;
            }
            let bytes = match fs::read(&path) {
                Ok(bytes) => bytes,
                Err(_) => continue,
            };
            let manifest: JobManifest = match serde_json::from_slice::<JobManifest>(&bytes) {
                Ok(manifest) if !manifest.id.trim().is_empty() => manifest,
                _ => continue,
            };
            found.push(manifest);
        }
        let mut jobs = match self.jobs.lock() {
            Ok(jobs) => jobs,
            Err(_) => return,
        };
        for manifest in found {
            let log = dir.join(format!("{}.log", manifest.id));
            // A log left by this writer holds at most the cap, and the cap keeps the
            // newest bytes. A larger file comes from an older writer that kept the
            // head; rotate it once so the ring invariant — "the file is the tail of
            // the stream" — is true for everything this process reports. What falls
            // off is counted, never silently dropped.
            let mut bytes = fs::metadata(&log).map(|m| m.len() as usize).unwrap_or(0);
            let mut dropped = 0usize;
            if bytes > MAX_LOG_BYTES {
                let rotated = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&log)
                    .and_then(|mut file| rotate_log(&mut file, MAX_LOG_BYTES));
                if let Ok(kept) = rotated {
                    dropped = bytes.saturating_sub(kept);
                    bytes = kept;
                }
            }
            let mut status = JobStatus::from_manifest(&manifest.status);
            if status == JobStatus::Orphaned && live_owner_record(workspace, &manifest.id) {
                status = JobStatus::Running;
            }
            if let Some(existing) = jobs.get_mut(&manifest.id) {
                if existing.owned {
                    continue;
                }
                // A recovered record is a cache of the manifest, not a second
                // opinion. Refresh it so a daemon transition (running -> killed)
                // becomes visible without a restart.
                existing.status = status;
                existing.rerun_of = manifest.rerun_of.clone();
                existing.finished_unix_ms = manifest.finished_unix_ms;
                existing.exit_code = manifest.exit_code;
                existing.error = manifest.error.or_else(|| {
                    if status == JobStatus::Orphaned {
                        Some(
                            "recovered manifest: its owner is not this process and no live daemon claims it"
                                .into(),
                        )
                    } else {
                        None
                    }
                });
                existing.log_bytes.store(bytes, Ordering::Relaxed);
                // `discover` runs on every call, and once the file has been rotated it
                // is back under the cap — so a recomputed count would read zero and
                // quietly un-report bytes that are gone for good. What fell off stays
                // counted; only a rotation seen here can raise it.
                if dropped > 0 {
                    existing.log_truncated.store(true, Ordering::Relaxed);
                    existing.log_dropped.store(dropped, Ordering::Relaxed);
                }
                if let Some(job) = jobs.get(&manifest.id) {
                    let _ = sync_run_record(workspace, job);
                }
                continue;
            }
            let recovered_id = manifest.id.clone();
            jobs.insert(
                manifest.id.clone(),
                JobRecord {
                    id: manifest.id,
                    command: manifest.command,
                    description: manifest.description,
                    started_unix_ms: manifest.started_unix_ms,
                    finished_unix_ms: manifest.finished_unix_ms,
                    status,
                    exit_code: manifest.exit_code,
                    error: manifest.error.or_else(|| {
                        if status == JobStatus::Orphaned {
                            Some(
                                "recovered manifest: its owner is not this process and no live daemon claims it"
                                    .into(),
                            )
                        } else {
                            None
                        }
                    }),
                    log,
                    log_bytes: Arc::new(AtomicUsize::new(bytes)),
                    log_truncated: Arc::new(AtomicBool::new(dropped > 0)),
                    log_dropped: Arc::new(AtomicUsize::new(dropped)),
                    cancelled: Arc::new(AtomicBool::new(false)),
                    timeout_ms: manifest.timeout_ms,
                    owned: false,
                    rerun_of: manifest.rerun_of,
                },
            );
            if let Some(job) = jobs.get(&recovered_id) {
                let _ = sync_run_record(workspace, job);
            }
        }
    }

    fn start(
        self: &Arc<Self>,
        command: &str,
        description: &str,
        timeout_ms: u64,
        workspace: &Path,
    ) -> ToolResult {
        self.start_with_origin(command, description, timeout_ms, None, workspace)
    }

    fn start_with_origin(
        self: &Arc<Self>,
        command: &str,
        description: &str,
        timeout_ms: u64,
        rerun_of: Option<&str>,
        workspace: &Path,
    ) -> ToolResult {
        let command = command.trim();
        if command.is_empty() {
            return ToolResult::error(
                ERR_BAD_ARGS,
                "job: command is empty; pass the command line to run in \"command\"",
            );
        }
        if let Some(reason) = dangerous(command) {
            return ToolResult::error(
                SHELL_CODE_BLOCKED,
                format!("job: blocked: {reason}; nothing was started"),
            );
        }
        if let Some(daemon) = self.active_daemon(workspace) {
            return self.daemon_start(
                &daemon,
                command,
                description,
                timeout_ms,
                rerun_of,
                workspace,
            );
        }
        self.start_with_id(
            command,
            description,
            timeout_ms,
            workspace,
            next_job_id(),
            rerun_of,
        )
    }

    fn rerun(self: &Arc<Self>, id: &str, workspace: &Path) -> ToolResult {
        self.discover(workspace);
        let source = {
            let jobs = match self.jobs.lock() {
                Ok(jobs) => jobs,
                Err(_) => {
                    return ToolResult::error(
                        "job_table_poisoned",
                        "job: the job table is unavailable; nothing was started",
                    )
                }
            };
            let Some(job) = jobs.get(id) else {
                return ToolResult::error(
                    "job_not_found",
                    format!("job: no job {id:?} is known in this workspace; nothing was started"),
                );
            };
            if job.status == JobStatus::Running {
                return ToolResult::error(
                    "job_running",
                    format!(
                        "job {id} is still running; kill it and wait for a terminal state before rerunning it. Nothing was started"
                    ),
                );
            }
            (job.command.clone(), job.description.clone(), job.timeout_ms)
        };
        let mut result =
            self.start_with_origin(&source.0, &source.1, source.2, Some(id), workspace);
        if !result.is_error {
            result.output = format!(
                "job rerun of {id} as a new job; the old manifest and log are kept\n{}",
                result.output
            );
            result.meta.insert("rerunOf".into(), json!(id));
        }
        result
    }

    fn start_with_id(
        self: &Arc<Self>,
        command: &str,
        description: &str,
        timeout_ms: u64,
        workspace: &Path,
        id: String,
        rerun_of: Option<&str>,
    ) -> ToolResult {
        let command = command.trim();
        if command.is_empty() {
            return ToolResult::error(
                ERR_BAD_ARGS,
                "job: command is empty; pass the command line to run in \"command\"",
            );
        }
        if let Some(reason) = dangerous(command) {
            return ToolResult::error(
                SHELL_CODE_BLOCKED,
                format!("job: blocked: {reason}; nothing was started"),
            );
        }
        let limit = MAX_JOBS;
        {
            let mut jobs = match self.jobs.lock() {
                Ok(jobs) => jobs,
                Err(_) => {
                    return ToolResult::error(
                        "job_table_poisoned",
                        "job: the job table is unavailable; nothing was started",
                    )
                }
            };
            if jobs.len() >= limit {
                // Finished jobs are history, not capacity. A table that fills
                // with old exits would make the next start fail forever.
                jobs.retain(|_, job| job.status == JobStatus::Running);
            }
            if jobs.len() >= limit {
                return ToolResult::error(
                    "too_many_jobs",
                    format!(
                        "job: {limit} jobs are still running; stop one with action=kill before starting another"
                    ),
                );
            }
        }

        let dir = jobs_dir(workspace);
        if let Err(err) = fs::create_dir_all(&dir) {
            return ToolResult::error(
                CODE_IO_ERROR,
                format!(
                    "job: could not create {:?}: {err}; nothing was started",
                    dir
                ),
            );
        }
        let log = dir.join(format!("{id}.log"));
        let file = match OpenOptions::new()
            // Read as well as write: the log is a ring, and rotating it down to the
            // cap means reading the tail back before the file is cut.
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&log)
        {
            Ok(file) => file,
            Err(err) => {
                return ToolResult::error(
                    CODE_IO_ERROR,
                    format!(
                        "job: could not create {:?}: {err}; nothing was started",
                        log
                    ),
                )
            }
        };

        let (path, argv, cmd_line) = shell_invocation(command);
        let mut exec = Command::new(path)
            .args(argv)
            .dir(workspace.to_string_lossy().into_owned())
            .max_output_bytes(MAX_LOG_BYTES);
        if let Some(line) = cmd_line {
            exec = exec.cmd_line(line);
        }
        if timeout_ms > 0 {
            exec = exec.timeout(Duration::from_millis(timeout_ms));
        }
        if let Some(sandbox) = &self.sandbox {
            exec = exec.sandbox(Arc::clone(sandbox));
        }

        let log_bytes = Arc::new(AtomicUsize::new(0));
        let log_truncated = Arc::new(AtomicBool::new(false));
        let log_dropped = Arc::new(AtomicUsize::new(0));
        let log_file = Arc::new(Mutex::new(file));
        let observer_log = Arc::clone(&log_file);
        let observer_bytes = Arc::clone(&log_bytes);
        let observer_truncated = Arc::clone(&log_truncated);
        let observer_dropped = Arc::clone(&log_dropped);
        let observer: h_agent_exec::Observer = Arc::new(move |stream, bytes| {
            // There is no second capture: the log *is* the job's output. A
            // command that writes forever must not grow the log forever, and what
            // a reader of a long job wants is the *newest* output — the part that
            // says why it is still running — not the first megabyte.
            let _ = stream;
            if bytes.is_empty() {
                return;
            }
            let Ok(mut file) = observer_log.lock() else {
                return;
            };
            if file.write_all(bytes).is_err() {
                // The job's own output is not a reason to fail the job; the reader
                // learns the log is short from `logTruncated` and the byte counts.
                observer_truncated.store(true, Ordering::Relaxed);
                return;
            }
            let len = file.metadata().map(|meta| meta.len() as usize).unwrap_or(0);
            if len <= LOG_ROTATE_AT {
                observer_bytes.store(len, Ordering::Release);
                return;
            }
            match rotate_log(&mut file, MAX_LOG_BYTES) {
                Ok(kept) => {
                    // What fell off the front is counted, not guessed: the reader
                    // needs to know how far back the log no longer reaches.
                    observer_dropped.fetch_add(len.saturating_sub(kept), Ordering::AcqRel);
                    observer_truncated.store(true, Ordering::Relaxed);
                    observer_bytes.store(kept, Ordering::Release);
                }
                Err(_) => {
                    // Rotation failed, so the file keeps what it has. It is over the
                    // cap; say that rather than claiming the cap held.
                    observer_truncated.store(true, Ordering::Relaxed);
                    observer_bytes.store(len, Ordering::Release);
                }
            }
        });
        exec = exec.observe(observer);

        let cancelled = Arc::new(AtomicBool::new(false));
        let record = JobRecord {
            id: id.clone(),
            command: command.to_string(),
            description: description.trim().to_string(),
            started_unix_ms: now_unix_ms(),
            finished_unix_ms: None,
            status: JobStatus::Running,
            exit_code: None,
            error: None,
            log: log.clone(),
            log_bytes: Arc::clone(&log_bytes),
            log_truncated: Arc::clone(&log_truncated),
            log_dropped: Arc::clone(&log_dropped),
            cancelled: Arc::clone(&cancelled),
            timeout_ms,
            owned: true,
            rerun_of: rerun_of.map(str::to_string),
        };
        let mut persist_warning = None;
        if let Ok(mut jobs) = self.jobs.lock() {
            jobs.insert(id.clone(), record);
            if let Some(job) = jobs.get(&id) {
                persist_warning = JobManager::persist(job);
            }
        } else {
            return ToolResult::error(
                "job_table_poisoned",
                "job: the job table became unavailable; nothing was started",
            );
        }

        let manager = Arc::clone(self);
        let thread_id = id.clone();
        let thread_cancel = Arc::clone(&cancelled);
        if let Err(err) = thread::Builder::new()
            .name(format!("agent-job-{id}"))
            .spawn(move || {
                let run = Pipe.run_with_cancel_capture(exec, &thread_cancel);
                let mut jobs = match manager.jobs.lock() {
                    Ok(jobs) => jobs,
                    Err(_) => return,
                };
                let Some(job) = jobs.get_mut(&thread_id) else {
                    return;
                };
                job.finished_unix_ms = Some(now_unix_ms());
                match run {
                    Ok(result) => {
                        job.exit_code = Some(result.exit_code);
                        if result.cancelled {
                            job.status = JobStatus::Killed;
                            job.error = Some("killed by the operator".into());
                        } else {
                            job.status = JobStatus::Exited;
                        }
                    }
                    Err(err) => {
                        if thread_cancel.load(Ordering::Relaxed) {
                            job.status = JobStatus::Killed;
                            job.error = Some("killed by the operator".into());
                        } else if err.message().starts_with(h_agent_exec::ERR_TIMEOUT) {
                            job.status = JobStatus::Timeout;
                            job.error = Some(err.message().to_string());
                        } else {
                            job.status = JobStatus::Failed;
                            job.error = Some(err.message().to_string());
                        }
                    }
                }
                // The terminal state must reach disk before the thread exits;
                // otherwise a restart would report a finished job as orphaned.
                let _ = JobManager::persist(job);
            })
        {
            if let Ok(mut jobs) = self.jobs.lock() {
                if let Some(job) = jobs.get_mut(&id) {
                    job.status = JobStatus::Failed;
                    job.finished_unix_ms = Some(now_unix_ms());
                    job.error = Some(format!("could not start the job thread: {err}"));
                    let _ = JobManager::persist(job);
                }
                jobs.remove(&id);
            }
            return ToolResult::error(
                "job_thread_failed",
                format!("job: could not start a background thread: {err}; nothing was started"),
            );
        }
        // Watch the shared run record for a durable cancellation request from
        // another process while this process owns the child. Heartbeats extend
        // the lease; a terminal record or a cancelled request ends the watch.
        let monitor_store = run_store(workspace);
        let monitor_id = id.clone();
        let monitor_cancel = Arc::clone(&cancelled);
        let _ = thread::Builder::new()
            .name(format!("agent-job-cancel-{id}"))
            .spawn(move || loop {
                match monitor_store.heartbeat(&monitor_id, h_agent_run::DEFAULT_LEASE_MS) {
                    Ok(Some(record)) if record.status == RunStatus::Running => {
                        if record.cancel_requested {
                            monitor_cancel.store(true, Ordering::Relaxed);
                            break;
                        }
                    }
                    _ => break,
                }
                thread::sleep(Duration::from_millis(200));
            });

        let relative = format!("{}/jobs/{id}.log", crate::state::DIR);
        let mut output = format!(
            "job started: {id}\ncommand: {command}\nlog: {relative}\n{JOB_SCOPE_NOTE}\nuse action=status or action=output with id={id}"
        );
        if let Some(source) = rerun_of {
            output = format!("rerun of: {source}\n{output}");
        }
        if let Some(warning) = &persist_warning {
            output.push_str(&format!(
                "\nwarning: the durable job manifest was not written: {warning}; after a restart this job may be invisible"
            ));
        }
        let mut result = ToolResult::ok(output)
            .with_meta("action", json!("start"))
            .with_meta("id", json!(id))
            .with_meta("command", json!(command))
            .with_meta("log", json!(relative))
            .with_meta("status", json!("running"))
            .with_meta("persisted", json!(persist_warning.is_none()));
        if let Some(source) = rerun_of {
            result.meta.insert("rerunOf".into(), json!(source));
        }
        result
    }

    fn list(&self, workspace: &Path) -> ToolResult {
        self.discover(workspace);
        let jobs = match self.jobs.lock() {
            Ok(jobs) => jobs,
            Err(_) => {
                return ToolResult::error("job_table_poisoned", "job: the job table is unavailable")
            }
        };
        if jobs.is_empty() {
            return ToolResult::ok(format!(
                "job: no background jobs are tracked in this process\n{JOB_SCOPE_NOTE}\n"
            ))
            .with_meta("count", json!(0));
        }
        let mut output = format!("job: {} tracked\n{JOB_SCOPE_NOTE}\n", jobs.len());
        let rows: Vec<Value> = jobs.values().map(|job| job_row(job, workspace)).collect();
        for row in &rows {
            if let Ok(text) = serde_json::to_string(row) {
                output.push_str(&text);
                output.push('\n');
            }
        }
        ToolResult::ok(output)
            .with_meta("count", json!(rows.len()))
            .with_meta("jobs", json!(rows))
    }

    fn runs(&self, workspace: &Path, kind: &str, status: &str) -> ToolResult {
        self.discover(workspace);
        let mut records = match run_store(workspace).list() {
            Ok(records) => records,
            Err(err) => {
                return ToolResult::error(
                    "runs_unavailable",
                    format!("job: could not read run records: {}", err.message()),
                )
            }
        };
        if !kind.trim().is_empty() {
            records.retain(|record| record.kind == kind.trim());
        }
        if !status.trim().is_empty() {
            records.retain(|record| record.status.as_str() == status.trim());
        }
        records.sort_by(|a, b| {
            b.started_at
                .cmp(&a.started_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        let rows: Vec<Value> = records
            .iter()
            .filter_map(|record| serde_json::to_value(record).ok())
            .collect();
        let mut output = format!("runs: {} record(s)\n", rows.len());
        for row in &rows {
            if let Ok(text) = serde_json::to_string(row) {
                output.push_str(&text);
                output.push('\n');
            }
        }
        ToolResult::ok(output)
            .with_meta("count", json!(rows.len()))
            .with_meta("runs", json!(rows))
    }

    fn status(&self, id: &str, workspace: &Path) -> ToolResult {
        self.discover(workspace);
        let jobs = match self.jobs.lock() {
            Ok(jobs) => jobs,
            Err(_) => {
                return ToolResult::error("job_table_poisoned", "job: the job table is unavailable")
            }
        };
        let Some(job) = jobs.get(id) else {
            return ToolResult::error(
                "job_not_found",
                format!(
                    "job: no job {id:?} in this process; jobs are process-local and finished entries are dropped when the table is full"
                ),
            );
        };
        let row = job_row(job, workspace);
        let dropped = job.log_dropped.load(Ordering::Relaxed);
        ToolResult::ok(format!(
            "job {id}: {} (exit {})\ncommand: {}\nlog bytes: {}{}\n{JOB_SCOPE_NOTE}\n",
            job.status.as_str(),
            job.exit_code
                .map(|code| code.to_string())
                .unwrap_or_else(|| "-".into()),
            job.command,
            job.log_bytes.load(Ordering::Relaxed),
            if job.log_truncated.load(Ordering::Relaxed) {
                // The count, not a flag: "capped" alone does not tell a reader
                // whether 3 bytes or 3 GB are out of reach.
                format!(" ({dropped} byte(s) fell off the front; the log keeps the newest output)")
            } else {
                String::new()
            }
        ))
        .with_meta("job", json!(row))
    }

    fn output(
        &self,
        id: &str,
        from: u64,
        max_bytes: u64,
        limits: Limits,
        workspace: &Path,
    ) -> ToolResult {
        self.discover(workspace);
        let jobs = match self.jobs.lock() {
            Ok(jobs) => jobs,
            Err(_) => {
                return ToolResult::error("job_table_poisoned", "job: the job table is unavailable")
            }
        };
        let Some(job) = jobs.get(id) else {
            return ToolResult::error(
                "job_not_found",
                format!(
                    "job: no job {id:?} in this process; jobs are process-local and finished entries are dropped when the table is full"
                ),
            );
        };
        let path = job.log.clone();
        let status = job.status.as_str().to_string();
        let running = job.status == JobStatus::Running;
        let truncated_log = job.log_truncated.load(Ordering::Relaxed);
        let dropped_log = job.log_dropped.load(Ordering::Relaxed);
        drop(jobs);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == ErrorKind::NotFound => Vec::new(),
            Err(err) => {
                return ToolResult::error(
                    CODE_IO_ERROR,
                    format!("job: could not read {:?}: {err}", path),
                );
            }
        };
        let file_len = bytes.len() as u64;
        // The log is a ring: the file holds the newest bytes, and `dropped` is how
        // many of the oldest are gone. Offsets a caller already has from `next` are
        // in that same space — they never shift when the log rotates — so a reader
        // that kept a cursor is not silently given different bytes later.
        let dropped = dropped_log as u64;
        let end = dropped.saturating_add(file_len);
        let asked = from;
        let from = from.max(dropped).min(end);
        let start = (from - dropped) as usize;
        let mut cap = if max_bytes == 0 {
            DEFAULT_OUTPUT_BYTES
        } else {
            (max_bytes as usize).min(MAX_OUTPUT_BYTES)
        };
        let limits = effective_limits(limits);
        if limits.max_bytes > 0 {
            cap = cap.min(limits.max_bytes as usize);
        }
        let window_end = bytes.len().min(start.saturating_add(cap));
        let raw = &bytes[start..window_end];
        let (text, used, line_cut) = window_head_bytes(raw, limits.max_lines);
        let more = start + used < bytes.len();
        let cut = line_cut || more;
        let next = from + used as u64;
        let mut output = format!(
            "job {id}: {status}; log bytes {from}..{} of {end}; next offset {next}{}\n{JOB_SCOPE_NOTE}\n",
            from + used as u64,
            if dropped == 0 {
                String::new()
            } else {
                // Never silent: a window that starts after the beginning says why.
                format!(" (the first {dropped} byte(s) fell off the front; this window starts at {from})")
            }
        );
        if asked < dropped {
            output.push_str(&format!(
                "[note] you asked for offset {asked}; the oldest {dropped} byte(s) are gone. Ask again with from={from} or later.\n"
            ));
        }
        output.push_str(&text);
        if cut {
            output.push_str("\n[output truncated by the tool limit; ask again with from=next]\n");
        }
        let mut meta = Meta::new();
        meta.insert("id".into(), json!(id));
        meta.insert("from".into(), json!(from));
        meta.insert("next".into(), json!(next));
        // `bytes` is the end of the readable window, not the size of a file: an
        // offset from `next` is only meaningful in the same space, and that space
        // is the log's whole life, not the part still on disk.
        meta.insert("bytes".into(), json!(end));
        meta.insert("kept".into(), json!(file_len));
        meta.insert("dropped".into(), json!(dropped));
        meta.insert("status".into(), json!(status));
        meta.insert("logTruncated".into(), json!(truncated_log || dropped > 0));
        meta.insert("logDropped".into(), json!(dropped_log));
        meta.insert("running".into(), json!(running));
        ToolResult {
            output,
            truncated: cut,
            is_error: false,
            code: String::new(),
            meta,
            parts: Vec::new(),
        }
    }

    fn cancel_all(&self) {
        if let Ok(jobs) = self.jobs.lock() {
            for job in jobs.values().filter(|job| job.owned) {
                job.cancelled.store(true, Ordering::Relaxed);
            }
        }
    }

    fn kill(&self, id: &str, workspace: &Path) -> ToolResult {
        let daemon = self.active_daemon(workspace);
        // A job owned by this tool instance is cancelled in memory.
        {
            let mut jobs = match self.jobs.lock() {
                Ok(jobs) => jobs,
                Err(_) => {
                    return ToolResult::error(
                        "job_table_poisoned",
                        "job: the job table is unavailable",
                    )
                }
            };
            if let Some(job) = jobs.get_mut(id) {
                if job.owned {
                    if job.status != JobStatus::Running {
                        return ToolResult::ok(format!(
                            "job {id}: already {}\n{JOB_SCOPE_NOTE}\n",
                            job.status.as_str()
                        ))
                        .with_meta("id", json!(id))
                        .with_meta("status", json!(job.status.as_str()));
                    }
                    job.cancelled.store(true, Ordering::Relaxed);
                    return ToolResult::ok(format!(
                        "job {id}: kill requested; the runner stops the child and its tree on its next poll\n{JOB_SCOPE_NOTE}\n"
                    ))
                    .with_meta("id", json!(id))
                    .with_meta("status", json!("killing"));
                }
            }
        }
        // Without a daemon, a running job may still be owned by another live
        // process. Ask through the shared run record; its monitor thread
        // observes the request and cancels the child in that process.
        if daemon.is_none() {
            let store = run_store(workspace);
            if let Ok(Some(record)) = store.load(id) {
                if record.status == RunStatus::Running
                    && record.owner_pid.is_some_and(h_agent_exec::process_alive)
                {
                    match store.request_cancel(id) {
                        Ok(Some(updated)) if updated.status == RunStatus::Running => {
                            return ToolResult::ok(format!(
                                "job {id}: cancellation requested; the owner process observes it on its next run-record poll\n{JOB_SCOPE_NOTE}\n"
                            ))
                            .with_meta("id", json!(id))
                            .with_meta("status", json!("killing"));
                        }
                        Ok(_) => {}
                        Err(err) => {
                            return ToolResult::error(
                                "job_cancel_unavailable",
                                format!("job: could not persist cancellation for {id}: {err}"),
                            )
                        }
                    }
                }
            }
        }
        self.discover(workspace);
        {
            let jobs = match self.jobs.lock() {
                Ok(jobs) => jobs,
                Err(_) => {
                    return ToolResult::error(
                        "job_table_poisoned",
                        "job: the job table is unavailable",
                    )
                }
            };
            if let Some(job) = jobs.get(id) {
                if job.status != JobStatus::Running {
                    return ToolResult::ok(format!(
                        "job {id}: already {}\n{JOB_SCOPE_NOTE}\n",
                        job.status.as_str()
                    ))
                    .with_meta("id", json!(id))
                    .with_meta("status", json!(job.status.as_str()));
                }
            }
        }
        if let Some(daemon) = daemon.as_ref() {
            return self.daemon_kill(daemon, id, workspace);
        }
        ToolResult::error(
            "job_owner_unreachable",
            format!(
                "job: {id:?} is not owned by this process and no live daemon for this workspace and sandbox can stop it; \
                 the child may still be running. Do not claim it was killed"
            ),
        )
    }
}

/// Cut a log window at a complete line, and report how many raw bytes the
/// returned text consumed. `next` must count bytes of the log, not bytes of a
/// lossy UTF-8 rendering: a replacement character would otherwise make the
/// offset skip or repeat data.
fn window_head_bytes(text: &[u8], max_lines: i64) -> (String, usize, bool) {
    if max_lines <= 0 {
        return (
            String::from_utf8_lossy(text).into_owned(),
            text.len(),
            false,
        );
    }
    let limit = max_lines as usize;
    let mut seen = 0usize;
    for (index, byte) in text.iter().enumerate() {
        if *byte != b'\n' {
            continue;
        }
        seen += 1;
        if seen == limit && index + 1 < text.len() {
            return (
                String::from_utf8_lossy(&text[..=index]).into_owned(),
                index + 1,
                true,
            );
        }
    }
    (
        String::from_utf8_lossy(text).into_owned(),
        text.len(),
        false,
    )
}

fn job_row(job: &JobRecord, _workspace: &Path) -> Value {
    json!({
        "id": job.id,
        "command": job.command,
        "description": job.description,
        "rerunOf": job.rerun_of,
        "status": job.status.as_str(),
        "exitCode": job.exit_code,
        "error": job.error,
        "daemon": !job.owned,
        "log": format!("{}/jobs/{}.log", crate::state::DIR, job.id),
        "logBytes": job.log_bytes.load(Ordering::Relaxed),
        "logTruncated": job.log_truncated.load(Ordering::Relaxed),
        "logDropped": job.log_dropped.load(Ordering::Relaxed),
        "timeoutMs": job.timeout_ms,
        "durationMs": job
            .finished_unix_ms
            .unwrap_or_else(now_unix_ms)
            .saturating_sub(job.started_unix_ms),
    })
}

impl Drop for JobManager {
    fn drop(&mut self) {
        self.cancel_all();
    }
}

impl JobTool {
    pub fn new(limits: Limits, sandbox: Option<Arc<dyn h_agent_exec::Sandbox>>) -> Self {
        Self {
            limits: effective_limits(limits),
            manager: Arc::new(JobManager::new(sandbox)),
            receipts: None,
        }
    }

    /// Record keyed `start` calls under `<root>/<session-hash>/<workspace-hash>/`.
    ///
    /// The session keeps one conversation's keys from replaying another's. A
    /// turn with no session log gets no receipt store: a key that cannot be
    /// scoped must not silently become a workspace-wide one.
    pub fn with_receipts(mut self, root: PathBuf, session: &str) -> Self {
        self.receipts = Some(Receipts::for_session(root, session));
        self
    }

    fn finish_start(&self, claim: Claim, result: ToolResult) -> ToolResult {
        claim.finish_tool(
            result,
            "the start returned",
            "Check action=list, then use a new key only if you intend another job.",
        )
    }
}

impl Tool for JobTool {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> h_agent_llm::ToolSpec {
        let idempotency_line = if self.receipts.is_some() {
            "\n\nIdempotency: for a start whose crash-retry must not launch a second process, pass a stable \"idempotencyKey\". The first start records its result under that key; a later start with the same key, command and scope returns the recorded result instead of starting again. If a previous start claimed the key but recorded no result, the tool refuses with `idempotency_ambiguous` — check action=list and the manifests before using a new key. Do not reuse a key for a different command. Only start accepts this argument."
        } else {
            ""
        };
        let mut schema = json!({
            "type":"object",
            "properties":{
                "action":{"type":"string","enum":["start","list","status","output","kill","runs","rerun"],"description":"What to do."},
                "id":{"type":"string","description":"From start; required by status, output, kill and rerun."},
                "command":{"type":"string","description":"Command line for start."},
                "description":{"type":"string","description":"Short label for start."},
                "timeout_ms":{"type":"integer","description":"Deadline for start, ms; 0 means none."},
                "kind":{"type":"string","description":"For runs: optional kind filter, e.g. process or workflow."},
                "status":{"type":"string","description":"For runs: optional status filter."},
                "from":{"type":"integer","description":"Byte offset for output. Default 0."},
                "max_bytes":{"type":"integer","description":"Output cap. Default 65536, max 524288."}
            },
            "required":["action"],
            "additionalProperties":false
        });
        if self.receipts.is_some() {
            if let Some(properties) = schema["properties"].as_object_mut() {
                properties.insert(
                    "idempotencyKey".into(),
                    json!({"type":"string","description":"Stable token for a crash-retried start. Reusing it returns the recorded start, or refuses when the outcome is unknown. 1-128 letters, digits, '.', '_', ':' or '-'."}),
                );
            }
        }
        h_agent_llm::ToolSpec {
            name: "job".into(),
            description: format!("Start and observe a background command.\n\nUse this for a long build, test suite, server or watcher that must keep running while the turn continues; use shell when you need the result before the next step.\n\nActions: start (command, optional description, timeout_ms), list, status (id), output (id, optional from byte offset and max_bytes), kill (id), rerun (id: start a new job with that job's command; not a resume, keeps old files).\n\nA start writes a manifest and log under .h-agent/jobs. Without a daemon, a harness restart recovers the manifest as orphaned (never running or exited) and the log stays readable. With `h-agent job daemon` live for this workspace and sandbox, starts, reruns and kills go to it, so a later harness sees the daemon's real running/killed state. A kill is observed on the runner's next poll; do not call a job gone until status says killed or exited. Output is a byte-addressed log capped at 8 MiB; page it with from=next.{idempotency_line}"),
            schema,
        }
    }

    fn call(&self, call: Call) -> ToolResult {
        let args: JobArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        let workspace = if call.workspace.is_empty() {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
        } else {
            PathBuf::from(&call.workspace)
        };
        let idempotency_key = args.idempotency_key.trim().to_string();
        if !idempotency_key.is_empty() {
            if args.action != "start" {
                return ToolResult::error(
                    ERR_BAD_ARGS,
                    "job: idempotencyKey is accepted only by action=start",
                );
            }
            if self.receipts.is_none() {
                return ToolResult::error(
                    receipt::CODE_UNAVAILABLE,
                    "job: idempotencyKey is not available in this turn: no receipt store is configured. Run without a key, or use a turn that has a data directory and session log.",
                );
            }
            if !receipt::valid_key(&idempotency_key) {
                return ToolResult::error(
                    ERR_BAD_ARGS,
                    "job: idempotencyKey must be 1-128 characters from letters, digits, '.', '_', ':' or '-'.",
                );
            }
        }
        match args.action.as_str() {
            "start" if !idempotency_key.is_empty() => {
                let scope = format!("job:{}:{}", self.manager.sandbox_name(), args.timeout_ms);
                let workspace_text = workspace.to_string_lossy().into_owned();
                let receipts = self
                    .receipts
                    .as_ref()
                    .expect("the key was rejected before this when receipts are absent");
                match receipts.begin(
                    &workspace_text,
                    &idempotency_key,
                    &scope,
                    args.command.trim(),
                ) {
                    Ok(Lookup::Fresh(claim)) => {
                        let result = self.manager.start(
                            &args.command,
                            &args.description,
                            args.timeout_ms,
                            &workspace,
                        );
                        self.finish_start(claim, result)
                    }
                    Ok(Lookup::Finished(mut result)) => {
                        result.meta.insert("idempotentReplay".into(), json!(true));
                        result
                    }
                    Ok(Lookup::Ambiguous) => ToolResult::error(
                        receipt::CODE_AMBIGUOUS,
                        "job: this idempotencyKey was claimed but no result was recorded; a job may have started. Check action=list and the .h-agent/jobs manifests before doing anything else. Nothing started now. Use a new key only if you intend to start another job.",
                    ),
                    Ok(Lookup::Conflict) => ToolResult::error(
                        receipt::CODE_CONFLICT,
                        "job: this idempotencyKey was already used for a different command or execution scope. Nothing started. Use a different key for this job.",
                    ),
                    Ok(Lookup::Unreadable(reason)) => ToolResult::error(
                        receipt::CODE_AMBIGUOUS,
                        format!(
                            "job: the idempotency receipt cannot be trusted ({reason}); a job may have started. Nothing started now. Check action=list before using a new key."
                        ),
                    ),
                    Err(err) => ToolResult::error(
                        receipt::CODE_FAILED,
                        format!(
                            "job: could not claim idempotencyKey before starting: {err}; nothing was started"
                        ),
                    ),
                }
            }
            "start" => self.manager.start(
                &args.command,
                &args.description,
                args.timeout_ms,
                &workspace,
            ),
            "list" => self.manager.list(&workspace),
            "runs" => self.manager.runs(&workspace, &args.kind, &args.status),
            "status" => {
                if args.id.trim().is_empty() {
                    return ToolResult::error(ERR_BAD_ARGS, "job: action=status requires id");
                }
                self.manager.status(args.id.trim(), &workspace)
            }
            "output" => {
                if args.id.trim().is_empty() {
                    return ToolResult::error(ERR_BAD_ARGS, "job: action=output requires id");
                }
                self.manager.output(
                    args.id.trim(),
                    args.from,
                    args.max_bytes,
                    self.limits,
                    &workspace,
                )
            }
            "kill" => {
                if args.id.trim().is_empty() {
                    return ToolResult::error(ERR_BAD_ARGS, "job: action=kill requires id");
                }
                self.manager.kill(args.id.trim(), &workspace)
            }
            "rerun" => {
                if args.id.trim().is_empty() {
                    return ToolResult::error(ERR_BAD_ARGS, "job: action=rerun requires id");
                }
                self.manager.rerun(args.id.trim(), &workspace)
            }
            other => ToolResult::error(
                ERR_BAD_ARGS,
                format!("job: unknown action {other:?}; use start, list, status, output, kill, runs or rerun"),
            ),
        }
    }

    fn parallel_safe(&self) -> bool {
        false
    }
}

impl Drop for JobTool {
    fn drop(&mut self) {
        // A job outliving the tool that started it is a process nobody can see
        // or stop from the next turn. The runner still owns the kill; this only
        // makes the request, and the job's own status tells the truth later.
        self.manager.cancel_all();
    }
}

/// Run the workspace-scoped job daemon until `stop` is set. It owns the child
/// processes it starts, writes their manifests and logs, and answers request
/// files from any harness process. The sandbox is the same kind the caller
/// built; a daemon for a different sandbox is never adopted by a tool.
pub fn serve_daemon(
    workspace: &Path,
    sandbox: Option<Arc<dyn h_agent_exec::Sandbox>>,
    stop: Arc<AtomicBool>,
    log: &mut dyn Write,
) -> std::result::Result<(), String> {
    let workspace = canonical_workspace(workspace);
    let name = sandbox
        .as_ref()
        .map(|sandbox| sandbox.name())
        .unwrap_or("none")
        .to_string();
    let policy = sandbox
        .as_ref()
        .map(|sandbox| JobDaemonPolicy::from_policy(&sandbox.policy()))
        .unwrap_or_default();
    match read_daemon_manifest(&workspace) {
        Ok(Some(existing)) if existing.pid != 0 && h_agent_exec::process_alive(existing.pid) => {
            let age = now_unix_ms().saturating_sub(existing.heartbeat_unix_ms);
            if age <= DAEMON_STALE.as_millis() as u64 {
                return Err(format!(
                    "a job daemon is already running for {} as pid {} (sandbox {})",
                    workspace.display(),
                    existing.pid,
                    existing.sandbox
                ));
            }
            return Err(format!(
                "a job daemon for {} (pid {}, sandbox {}) is still alive but its heartbeat is stale ({} ms old); refusing to start a second daemon. Run `h-agent job stop` first, or wait for it to recover",
                workspace.display(),
                existing.pid,
                existing.sandbox,
                age
            ));
        }
        Err(detail) => {
            return Err(format!(
                "{detail}; refusing to start a second daemon. Move the unreadable manifest aside only after confirming no daemon is running"
            ));
        }
        _ => {}
    }
    let directory = requests_dir(&workspace);
    fs::create_dir_all(&directory)
        .map_err(|err| format!("could not create {}: {err}", directory.display()))?;
    let started = now_unix_ms();
    write_daemon_manifest(&workspace, std::process::id(), &name, &policy, started)?;
    let manager = Arc::new(JobManager::new(sandbox));
    let _ = writeln!(
        log,
        "h-agent job daemon: workspace {} sandbox {} pid {}",
        workspace.display(),
        name,
        std::process::id()
    );
    let _ = log.flush();
    let mut last_beat = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        if process_daemon_requests(&manager, &workspace, started, log) {
            break;
        }
        if last_beat.elapsed() >= DAEMON_HEARTBEAT {
            if let Err(err) =
                write_daemon_manifest(&workspace, std::process::id(), &name, &policy, started)
            {
                let _ = writeln!(log, "h-agent job daemon: heartbeat failed: {err}");
            }
            last_beat = Instant::now();
        }
        thread::sleep(DAEMON_POLL);
    }
    manager.cancel_all();
    // Give owned runners a short window to observe cancellation; do not claim
    // the children are gone just because this loop is leaving.
    for _ in 0..20 {
        let running = manager
            .jobs
            .lock()
            .map(|jobs| {
                jobs.values()
                    .any(|job| job.owned && job.status == JobStatus::Running)
            })
            .unwrap_or(false);
        if !running {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    let _ = fs::remove_file(daemon_manifest_path(&workspace));
    let _ = writeln!(log, "h-agent job daemon: stopped");
    let _ = log.flush();
    Ok(())
}

/// Ask the daemon for one workspace to stop, and wait until its manifest is
/// removed (normally because its pid exited).
///
/// The request is a file, so it works even when the heartbeat is stale: a
/// daemon whose clock jumped is still the right process to stop. Success means
/// the daemon published that it stopped; a timeout leaves the request in
/// `requests/` and says so rather than pretending the daemon stopped.
pub fn stop_daemon(workspace: &Path, timeout: Duration) -> Result<(), String> {
    let workspace = canonical_workspace(workspace);
    let bytes = fs::read(daemon_manifest_path(&workspace))
        .map_err(|err| format!("no job daemon for {}: {err}", workspace.display()))?;
    let manifest: DaemonManifest = serde_json::from_slice(&bytes)
        .map_err(|err| format!("unreadable daemon manifest: {err}"))?;
    if manifest.pid == 0 || !h_agent_exec::process_alive(manifest.pid) {
        return Err(format!(
            "the job daemon manifest names pid {}, which is not alive",
            manifest.pid
        ));
    }
    let request = DaemonRequest {
        version: manifest_version(),
        action: "stop".into(),
        id: String::new(),
        command: String::new(),
        description: String::new(),
        timeout_ms: 0,
        requested_unix_ms: now_unix_ms(),
        target_pid: manifest.pid,
        target_started_unix_ms: manifest.started_unix_ms,
        rerun_of: None,
    };
    write_daemon_request(&workspace, &request)?;
    let deadline = Instant::now() + timeout;
    loop {
        // The manifest is removed only after the loop stops accepting requests
        // and has cancelled its owned jobs. Checking it as well as the pid lets
        // an in-process host (tests, embedders) report a clean stop; the CLI's
        // daemon is a separate process, so normally the pid also exits.
        if !h_agent_exec::process_alive(manifest.pid) || !daemon_manifest_path(&workspace).exists()
        {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "the daemon (pid {}) did not stop within {}s; the request is still in {} and the daemon may act on it later",
                manifest.pid,
                timeout.as_secs(),
                requests_dir(&workspace).display()
            ));
        }
        thread::sleep(DAEMON_POLL);
    }
}

/// Result of `prune_jobs`. `pruned` names job records whose manifest, log and
/// terminal run record were removed; live or unreadable entries are reported
/// separately so a caller can tell cleanup from a skipped or failed attempt.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PruneReport {
    pub pruned: Vec<String>,
    pub skipped_live: Vec<String>,
    pub skipped_unreadable: Vec<String>,
    pub requests_removed: usize,
    pub run_records_removed: usize,
}

/// Remove terminal and orphaned job manifests, their logs, and stale daemon
/// request files. Never kills a process: a job with a live owner record (or a
/// live daemon for the workspace) is kept and reported, not guessed at.
pub fn prune_jobs(workspace: &Path) -> Result<PruneReport, String> {
    let workspace = canonical_workspace(workspace);
    if let Ok(bytes) = fs::read(daemon_manifest_path(&workspace)) {
        if let Ok(manifest) = serde_json::from_slice::<DaemonManifest>(&bytes) {
            if manifest.pid != 0 && h_agent_exec::process_alive(manifest.pid) {
                return Err(format!(
                    "the job daemon for {} is still alive (pid {}); stop it with `h-agent job stop` before pruning",
                    workspace.display(),
                    manifest.pid
                ));
            }
        }
    }
    let mut report = PruneReport::default();
    let dir = jobs_dir(&workspace);
    match fs::read_dir(&dir) {
        Ok(entries) => {
            let mut manifests: Vec<PathBuf> = entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| {
                    path.is_file()
                        && path.extension().and_then(|ext| ext.to_str()) == Some("json")
                        && path.file_name().and_then(|name| name.to_str()) != Some("daemon.json")
                })
                .collect();
            manifests.sort();
            let store = run_store(&workspace);
            for path in manifests {
                let stem = path
                    .file_stem()
                    .and_then(|name| name.to_str())
                    .unwrap_or("")
                    .to_string();
                let bytes = match fs::read(&path) {
                    Ok(bytes) => bytes,
                    Err(_) => {
                        report.skipped_unreadable.push(stem);
                        continue;
                    }
                };
                let manifest: JobManifest = match serde_json::from_slice(&bytes) {
                    Ok(manifest) => manifest,
                    Err(_) => {
                        report.skipped_unreadable.push(stem);
                        continue;
                    }
                };
                if manifest.id != stem || !h_agent_run::valid_name(&stem) {
                    report.skipped_unreadable.push(stem);
                    continue;
                }
                if live_owner_record(&workspace, &stem) {
                    report.skipped_live.push(stem);
                    continue;
                }
                fs::remove_file(&path)
                    .map_err(|err| format!("could not remove {}: {err}", path.display()))?;
                let log = dir.join(format!("{stem}.log"));
                match fs::remove_file(&log) {
                    Ok(()) => {}
                    Err(err) if err.kind() == ErrorKind::NotFound => {}
                    Err(err) => {
                        return Err(format!("could not remove {}: {err}", log.display()));
                    }
                }
                if store
                    .remove_terminal(&stem)
                    .map_err(|err| format!("could not remove run record for {stem}: {err}"))?
                {
                    report.run_records_removed += 1;
                }
                report.pruned.push(stem);
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => {
            return Err(format!(
                "could not read jobs directory {}: {err}",
                dir.display()
            ));
        }
    }
    if let Ok(entries) = fs::read_dir(requests_dir(&workspace)) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            if !matches!(
                path.extension().and_then(|ext| ext.to_str()),
                Some("json" | "tmp")
            ) {
                continue;
            }
            match fs::remove_file(&path) {
                Ok(()) => report.requests_removed += 1,
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                Err(err) => {
                    return Err(format!(
                        "could not remove request {}: {err}",
                        path.display()
                    ));
                }
            }
        }
    }
    Ok(report)
}

fn process_daemon_requests(
    manager: &Arc<JobManager>,
    workspace: &Path,
    started_unix_ms: u64,
    log: &mut dyn Write,
) -> bool {
    let entries = match fs::read_dir(requests_dir(workspace)) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return false,
        Err(err) => {
            let _ = writeln!(
                log,
                "h-agent job daemon: could not read requests in {}: {err}",
                requests_dir(workspace).display()
            );
            return false;
        }
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("json"))
        .collect();
    paths.sort();
    for path in paths {
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) => {
                let _ = writeln!(
                    log,
                    "h-agent job daemon: could not read {}: {err}",
                    path.display()
                );
                continue;
            }
        };
        let request: DaemonRequest = match serde_json::from_slice(&bytes) {
            Ok(request) => request,
            Err(err) => {
                let _ = writeln!(
                    log,
                    "h-agent job daemon: discarding unreadable request {}: {err}",
                    path.display()
                );
                let _ = fs::remove_file(&path);
                continue;
            }
        };
        if request.target_pid != std::process::id()
            || request.target_started_unix_ms != started_unix_ms
        {
            let _ = writeln!(
                log,
                "h-agent job daemon: discarding request {} for daemon pid {} (started {}); this daemon is pid {} (started {})",
                path.display(),
                request.target_pid,
                request.target_started_unix_ms,
                std::process::id(),
                started_unix_ms
            );
            let _ = fs::remove_file(&path);
            continue;
        }
        if request.action == "stop" {
            let _ = writeln!(log, "h-agent job daemon: stop requested");
            let _ = fs::remove_file(&path);
            return true;
        }
        handle_daemon_request(manager, workspace, &request, log);
        if let Err(err) = fs::remove_file(&path) {
            let _ = writeln!(
                log,
                "h-agent job daemon: could not delete handled request {}: {err}",
                path.display()
            );
        }
    }
    false
}

fn handle_daemon_request(
    manager: &Arc<JobManager>,
    workspace: &Path,
    request: &DaemonRequest,
    log: &mut dyn Write,
) {
    let result = match request.action.as_str() {
        "start" => {
            if request.id.trim().is_empty() {
                let _ = writeln!(log, "h-agent job daemon: start request without an id");
                return;
            }
            manager.start_with_id(
                &request.command,
                &request.description,
                request.timeout_ms,
                workspace,
                request.id.clone(),
                request.rerun_of.as_deref(),
            )
        }
        "kill" => manager.kill(&request.id, workspace),
        other => {
            let _ = writeln!(log, "h-agent job daemon: unknown action {other:?}");
            return;
        }
    };
    let _ = writeln!(log, "h-agent job daemon: {} {}", request.action, request.id);
    if !result.output.is_empty() {
        let _ = writeln!(log, "{}", result.output.trim_end());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::Call;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("agent-job-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    fn call(workspace: &Path, args: Value) -> Call {
        Call {
            id: "job-1".into(),
            name: "job".into(),
            args,
            workspace: workspace.to_string_lossy().into_owned(),
            approved_escalation: false,
            deadline: None,
        }
    }

    fn wait_for(tool: &JobTool, workspace: &Path, id: &str) -> String {
        // A loaded CI box can take more than two seconds to start and reap a
        // child. Five seconds is still bounded, but it does not turn scheduling
        // delay into a fake job failure.
        for _ in 0..250 {
            let result = tool.call(call(workspace, json!({"action":"status","id":id})));
            if result.is_error {
                panic!("{}", result.output);
            }
            if result.output.contains(": exited") || result.output.contains(": failed") {
                return result.output;
            }
            thread::sleep(Duration::from_millis(20));
        }
        panic!(
            "job did not finish: {}",
            tool.call(call(workspace, json!({"action":"status","id":id})))
                .output
        );
    }

    #[test]
    fn output_paging_does_not_skip_a_cut_line() {
        let (text, used, cut) = window_head_bytes(b"a\nb\nc\n", 2);
        assert!(cut);
        assert_eq!(text, "a\nb\n");
        assert_eq!(used, 4);
        assert_eq!(&b"a\nb\nc\n"[used..], b"c\n");
        let (text, used, cut) = window_head_bytes(b"a\nb\n", 2);
        assert!(!cut);
        assert_eq!(text, "a\nb\n");
        assert_eq!(used, 4);
    }

    #[test]
    fn output_paging_counts_raw_bytes_for_invalid_utf8() {
        let raw = b"\xff\nb\n";
        let (text, used, cut) = window_head_bytes(raw, 1);
        assert!(cut);
        assert_eq!(used, 2);
        assert_eq!(&raw[used..], b"b\n");
        // The rendering may contain a replacement character; the offset still
        // names the raw byte after the line, so the next page starts at `b`.
        assert!(text.contains('\u{fffd}'));
    }

    #[test]
    fn a_job_runs_under_the_same_enforcer_as_shell() {
        struct Counting(Arc<AtomicUsize>);
        impl h_agent_exec::Sandbox for Counting {
            fn name(&self) -> &str {
                "counting"
            }
            fn apply(&self, _command: &mut std::process::Command) -> h_agent_core::Result<()> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        }

        let dir = scratch("sandbox");
        let applies = Arc::new(AtomicUsize::new(0));
        let sandbox: Arc<dyn h_agent_exec::Sandbox> = Arc::new(Counting(Arc::clone(&applies)));
        let tool = JobTool::new(Limits::default(), Some(sandbox));
        let started = tool.call(call(
            &dir,
            json!({"action":"start","command":"echo sandboxed"}),
        ));
        assert!(!started.is_error, "{}", started.output);
        let id = started
            .meta
            .get("id")
            .and_then(Value::as_str)
            .expect("id")
            .to_string();
        wait_for(&tool, &dir, &id);
        assert_eq!(
            applies.load(Ordering::SeqCst),
            1,
            "the job child must be submitted to the enforcer exactly once"
        );
    }

    #[test]
    fn starts_observes_and_reports_a_job() {
        let dir = scratch("run");
        let tool = JobTool::new(Limits::default(), None);
        let started = tool.call(call(
            &dir,
            json!({"action":"start","command":"echo agent-job-ok","description":"echo"}),
        ));
        assert!(!started.is_error, "{}", started.output);
        let id = started
            .meta
            .get("id")
            .and_then(Value::as_str)
            .expect("id")
            .to_string();
        wait_for(&tool, &dir, &id);
        let output = tool.call(call(&dir, json!({"action":"output","id":id})));
        assert!(!output.is_error, "{}", output.output);
        assert!(output.output.contains("agent-job-ok"), "{}", output.output);
        let listed = tool.call(call(&dir, json!({"action":"list"})));
        assert!(!listed.is_error);
        assert!(listed.output.contains(&id), "{}", listed.output);
        let record = run_store(&dir)
            .load(&id)
            .expect("load run record")
            .expect("process job has a unified run record");
        assert_eq!(record.kind, "process");
        assert_eq!(record.status, RunStatus::Completed);
        assert_eq!(record.result.expect("result")["jobStatus"], json!("exited"));
    }

    #[test]
    fn a_dead_daemon_does_not_keep_a_running_manifest_alive() {
        let dir = scratch("dead-daemon");
        let jobs = jobs_dir(&dir);
        fs::create_dir_all(&jobs).expect("jobs dir");
        let id = "j-dead-owner";
        let manifest = JobManifest {
            version: manifest_version(),
            id: id.into(),
            command: "echo ghost".into(),
            description: String::new(),
            started_unix_ms: now_unix_ms(),
            finished_unix_ms: None,
            status: "running".into(),
            exit_code: None,
            error: None,
            timeout_ms: 0,
            rerun_of: None,
        };
        fs::write(
            jobs.join(format!("{id}.json")),
            serde_json::to_vec(&manifest).expect("manifest"),
        )
        .expect("write manifest");
        let daemon = DaemonManifest {
            version: manifest_version(),
            pid: u32::MAX,
            workspace: canonical_workspace(&dir).to_string_lossy().into_owned(),
            sandbox: "none".into(),
            policy: JobDaemonPolicy::default(),
            started_unix_ms: now_unix_ms(),
            heartbeat_unix_ms: now_unix_ms(),
        };
        fs::write(
            daemon_manifest_path(&dir),
            serde_json::to_vec(&daemon).expect("daemon"),
        )
        .expect("write daemon");

        let tool = JobTool::new(Limits::default(), None);
        let listed = tool.call(call(&dir, json!({"action":"list"})));
        assert!(!listed.is_error, "{}", listed.output);
        assert!(
            listed.output.contains("orphaned"),
            "a dead pid must not keep running: {}",
            listed.output
        );
        let record = run_store(&dir)
            .load(id)
            .expect("load run record")
            .expect("discovered job is mirrored into the run store");
        assert_eq!(record.status, RunStatus::Orphaned);
    }

    #[test]
    fn daemon_status_distinguishes_missing_dead_stale_and_active() {
        let dir = scratch("daemon-status");
        assert_eq!(job_daemon_status(&dir).state, "missing");
        let jobs = jobs_dir(&dir);
        fs::create_dir_all(&jobs).expect("jobs dir");
        let pid = std::process::id();
        let write = |pid: u32, heartbeat: u64, sandbox: &str| {
            let manifest = DaemonManifest {
                version: manifest_version(),
                pid,
                workspace: canonical_workspace(&dir).to_string_lossy().into_owned(),
                sandbox: sandbox.into(),
                policy: JobDaemonPolicy {
                    mode: sandbox.into(),
                    ..JobDaemonPolicy::default()
                },
                started_unix_ms: heartbeat,
                heartbeat_unix_ms: heartbeat,
            };
            fs::write(
                daemon_manifest_path(&dir),
                serde_json::to_vec(&manifest).expect("manifest"),
            )
            .expect("write manifest");
        };
        write(pid, now_unix_ms().saturating_sub(60_000), "workspace-write");
        let stale = job_daemon_status(&dir);
        assert_eq!(stale.state, "stale");
        assert_eq!(stale.pid, Some(pid));
        assert_eq!(stale.sandbox.as_deref(), Some("workspace-write"));

        write(u32::MAX, now_unix_ms(), "workspace-write");
        assert_eq!(job_daemon_status(&dir).state, "dead");

        write(pid, now_unix_ms(), "read-only");
        assert_eq!(job_daemon_status(&dir).state, "active");

        fs::write(daemon_manifest_path(&dir), b"{not json").expect("broken manifest");
        let unreadable = job_daemon_status(&dir);
        assert_eq!(unreadable.state, "unreadable");
        assert!(unreadable
            .detail
            .as_deref()
            .is_some_and(|detail| detail.contains("unreadable daemon manifest")));

        write_daemon_manifest(
            &dir,
            pid,
            "windows-job-object+appcontainer",
            &JobDaemonPolicy {
                mode: "workspace-write".into(),
                ..JobDaemonPolicy::default()
            },
            now_unix_ms(),
        )
        .expect("atomic manifest write");
        let active = job_daemon_status(&dir);
        assert_eq!(active.state, "active");
        assert_eq!(
            active.sandbox.as_deref(),
            Some("windows-job-object+appcontainer")
        );
        assert_eq!(
            active.policy.as_ref().map(|policy| policy.mode.as_str()),
            Some("workspace-write")
        );
        let leftovers: Vec<_> = fs::read_dir(&jobs)
            .expect("jobs dir")
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(
            leftovers.is_empty(),
            "atomic manifest writes must not leave temporary files"
        );
    }

    #[test]
    fn adoption_requires_the_same_backend_and_enforced_policy() {
        struct PolicySandbox {
            mode: &'static str,
            extra_write: Vec<String>,
        }
        impl h_agent_exec::Sandbox for PolicySandbox {
            fn name(&self) -> &str {
                "same-backend"
            }
            fn policy(&self) -> h_agent_exec::SandboxPolicy {
                h_agent_exec::SandboxPolicy {
                    mode: self.mode.into(),
                    workspace: String::new(),
                    extra_write: self.extra_write.clone(),
                    allow_net: false,
                }
            }
            fn apply(&self, _command: &mut std::process::Command) -> h_agent_core::Result<()> {
                Ok(())
            }
        }

        let dir = scratch("policy-match");
        fs::create_dir_all(jobs_dir(&dir)).expect("jobs dir");
        let now = now_unix_ms();
        let manifest = DaemonManifest {
            version: manifest_version(),
            pid: std::process::id(),
            workspace: canonical_workspace(&dir).to_string_lossy().into_owned(),
            sandbox: "same-backend".into(),
            policy: JobDaemonPolicy {
                mode: "workspace-write".into(),
                extra_write: Vec::new(),
                allow_net: false,
            },
            started_unix_ms: now,
            heartbeat_unix_ms: now,
        };
        fs::write(
            daemon_manifest_path(&dir),
            serde_json::to_vec(&manifest).expect("manifest"),
        )
        .expect("write manifest");

        let tool = |mode: &'static str, extra_write: Vec<String>| {
            JobTool::new(
                Limits::default(),
                Some(Arc::new(PolicySandbox { mode, extra_write })),
            )
        };
        assert!(
            tool("read-only", Vec::new())
                .manager
                .active_daemon(&dir)
                .is_none(),
            "a read-only tool set must not adopt a workspace-write daemon"
        );
        assert!(
            tool("workspace-write", vec!["/tmp/extra".into()])
                .manager
                .active_daemon(&dir)
                .is_none(),
            "different writable grants must not be adopted"
        );
        assert!(
            tool("workspace-write", Vec::new())
                .manager
                .active_daemon(&dir)
                .is_some(),
            "a matching backend and policy is adopted"
        );
    }

    #[test]
    fn a_second_daemon_refuses_while_the_pid_is_alive_even_with_a_stale_heartbeat() {
        let dir = scratch("stale-refuse");
        fs::create_dir_all(jobs_dir(&dir)).expect("jobs dir");
        let heartbeat = now_unix_ms().saturating_sub(60_000);
        let manifest = DaemonManifest {
            version: manifest_version(),
            pid: std::process::id(),
            workspace: canonical_workspace(&dir).to_string_lossy().into_owned(),
            sandbox: "none".into(),
            policy: JobDaemonPolicy::default(),
            started_unix_ms: heartbeat,
            heartbeat_unix_ms: heartbeat,
        };
        fs::write(
            daemon_manifest_path(&dir),
            serde_json::to_vec(&manifest).expect("manifest"),
        )
        .expect("write manifest");
        let mut log = Vec::new();
        let err = serve_daemon(&dir, None, Arc::new(AtomicBool::new(false)), &mut log)
            .expect_err("a live pid must not be duplicated");
        assert!(err.contains("heartbeat is stale"), "{err}");
        assert!(err.contains("refusing to start a second daemon"), "{err}");
        assert_eq!(job_daemon_status(&dir).state, "stale");

        fs::write(daemon_manifest_path(&dir), b"{not json").expect("broken manifest");
        let err = serve_daemon(&dir, None, Arc::new(AtomicBool::new(false)), &mut log)
            .expect_err("an unreadable manifest must fail closed");
        assert!(err.contains("refusing to start a second daemon"), "{err}");
    }

    #[test]
    fn stop_asks_the_daemon_and_waits_for_it_to_publish_the_stop() {
        let dir = scratch("daemon-stop");
        let stop = Arc::new(AtomicBool::new(false));
        let daemon_stop = Arc::clone(&stop);
        let daemon_dir = dir.clone();
        let daemon = thread::spawn(move || {
            let mut log = Vec::new();
            let result = serve_daemon(&daemon_dir, None, daemon_stop, &mut log);
            (result, log)
        });
        for _ in 0..50 {
            if daemon_active(&dir).is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(daemon_active(&dir).is_some(), "daemon did not start");

        let outcome = stop_daemon(&dir, Duration::from_secs(3));
        assert!(outcome.is_ok(), "{outcome:?}");
        assert!(
            !daemon_manifest_path(&dir).exists(),
            "a stopped daemon must remove its manifest"
        );
        let (result, log) = daemon.join().expect("daemon thread");
        assert!(result.is_ok(), "{result:?}");
        let text = String::from_utf8_lossy(&log);
        assert!(text.contains("stop requested"), "{text}");
        assert!(text.contains("h-agent job daemon: stopped"), "{text}");
    }

    #[test]
    fn a_new_daemon_discards_requests_targeted_at_an_earlier_instance() {
        let dir = scratch("daemon-stale-request");
        let requests = requests_dir(&dir);
        fs::create_dir_all(&requests).expect("requests dir");
        // Same pid on purpose (an in-process host or a reused pid): the start
        // timestamp is what proves this request belongs to another instance.
        write_daemon_request(
            &dir,
            &DaemonRequest {
                version: manifest_version(),
                action: "start".into(),
                id: "jstale".into(),
                command: "echo stale".into(),
                description: "must not run".into(),
                timeout_ms: 0,
                requested_unix_ms: 1,
                target_pid: std::process::id(),
                target_started_unix_ms: 1,
                rerun_of: None,
            },
        )
        .expect("stale start request");
        write_daemon_request(
            &dir,
            &DaemonRequest {
                version: manifest_version(),
                action: "stop".into(),
                id: String::new(),
                command: String::new(),
                description: String::new(),
                timeout_ms: 0,
                requested_unix_ms: 1,
                target_pid: std::process::id(),
                target_started_unix_ms: 1,
                rerun_of: None,
            },
        )
        .expect("stale stop request");
        // Pre-binding requests without target fields must also fail closed.
        fs::write(
            requests.join("req-legacy.json"),
            r#"{"version":1,"action":"stop","id":"","command":"","description":"","timeoutMs":0,"requestedUnixMs":1}"#,
        )
        .expect("legacy stop request");

        let stop = Arc::new(AtomicBool::new(false));
        let daemon_stop = Arc::clone(&stop);
        let daemon_dir = dir.clone();
        let daemon = thread::spawn(move || {
            let mut log = Vec::new();
            let result = serve_daemon(&daemon_dir, None, daemon_stop, &mut log);
            (result, log)
        });
        for _ in 0..100 {
            if daemon_active(&dir).is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(daemon_active(&dir).is_some(), "daemon did not start");

        let mut emptied = false;
        for _ in 0..150 {
            let remaining = fs::read_dir(&requests)
                .map(|entries| entries.flatten().count())
                .unwrap_or(0);
            if remaining == 0 {
                emptied = true;
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(emptied, "stale requests were not removed");
        assert!(
            daemon_active(&dir).is_some(),
            "a stop request for an earlier daemon must not stop this one"
        );
        assert!(
            !jobs_dir(&dir).join("jstale.json").exists(),
            "a start request for an earlier daemon must not create a job"
        );

        let outcome = stop_daemon(&dir, Duration::from_secs(3));
        assert!(outcome.is_ok(), "{outcome:?}");
        let (result, log) = daemon.join().expect("daemon thread");
        assert!(result.is_ok(), "{result:?}");
        let text = String::from_utf8_lossy(&log);
        assert_eq!(
            text.matches("discarding request").count(),
            3,
            "three stale requests should be discarded: {text}"
        );
    }

    #[test]
    fn a_daemon_owned_job_survives_the_tool_that_started_it() {
        let dir = scratch("daemon");
        let stop = Arc::new(AtomicBool::new(false));
        let daemon_stop = Arc::clone(&stop);
        let daemon_dir = dir.clone();
        let daemon = thread::spawn(move || {
            let mut log = Vec::new();
            let result = serve_daemon(&daemon_dir, None, daemon_stop, &mut log);
            (result, log)
        });
        for _ in 0..50 {
            if daemon_active(&dir).is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(daemon_active(&dir).is_some(), "daemon did not start");

        let first = JobTool::new(Limits::default(), None);
        let started = first.call(call(
            &dir,
            json!({"action":"start","command":"echo daemon-owned"}),
        ));
        assert!(!started.is_error, "{}", started.output);
        assert_eq!(
            started.meta.get("daemon").and_then(Value::as_bool),
            Some(true),
            "{}",
            started.output
        );
        let id = started
            .meta
            .get("id")
            .and_then(Value::as_str)
            .expect("id")
            .to_string();
        drop(first);

        // A fresh tool is a new "harness process" for this purpose: it has no
        // handle, but the daemon's manifest is still live, so status is not
        // downgraded to orphaned.
        let second = JobTool::new(Limits::default(), None);
        let mut saw_exit = false;
        // The daemon is a real process; under a loaded `cargo test --workspace`
        // two seconds is not always enough for it to publish the exit. Keep the
        // wait bounded, but leave room for the machine to be busy.
        for _ in 0..250 {
            let status = second.call(call(&dir, json!({"action":"status","id":id})));
            assert!(!status.is_error, "{}", status.output);
            if status.output.contains(": exited") {
                saw_exit = true;
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(saw_exit, "daemon job did not report an exit");
        assert!(
            second
                .call(call(&dir, json!({"action":"list"})))
                .output
                .contains("daemon-owned"),
            "the log is still readable through a later tool"
        );

        stop.store(true, Ordering::Relaxed);
        let (result, log) = daemon.join().expect("daemon thread");
        assert!(result.is_ok(), "{result:?}");
        assert!(
            String::from_utf8_lossy(&log).contains("h-agent job daemon: stopped"),
            "{}",
            String::from_utf8_lossy(&log)
        );
    }

    #[test]
    fn a_live_daemon_does_not_turn_an_older_running_manifest_into_its_own_job() {
        let dir = scratch("daemon-stale-manifest");
        let jobs = jobs_dir(&dir);
        fs::create_dir_all(&jobs).expect("jobs dir");
        // A manifest left by a dead owner that still says `running`. The new
        // daemon has no handle for it, so treating it as running would make
        // `kill` ask the daemon to kill a job it does not own.
        let manifest = json!({
            "id": "stale-job",
            "command": "echo stale",
            "startedUnixMs": 1,
            "status": "running",
            "timeoutMs": 0,
        });
        fs::write(
            jobs.join("stale-job.json"),
            serde_json::to_vec(&manifest).expect("encode manifest"),
        )
        .expect("write manifest");
        fs::write(jobs.join("stale-job.log"), "old output\n").expect("write log");

        let stop = Arc::new(AtomicBool::new(false));
        let daemon_stop = Arc::clone(&stop);
        let daemon_dir = dir.clone();
        let daemon = thread::spawn(move || {
            let mut log = Vec::new();
            let result = serve_daemon(&daemon_dir, None, daemon_stop, &mut log);
            (result, log)
        });
        for _ in 0..50 {
            if daemon_active(&dir).is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(daemon_active(&dir).is_some(), "daemon did not start");

        let tool = JobTool::new(Limits::default(), None);
        let status = tool.call(call(&dir, json!({"action":"status","id":"stale-job"})));
        assert!(!status.is_error, "{}", status.output);
        assert!(
            status.output.contains(": orphaned"),
            "a running manifest with no live owner must stay orphaned even when a daemon exists: {}",
            status.output
        );
        let killed = tool.call(call(&dir, json!({"action":"kill","id":"stale-job"})));
        assert!(!killed.is_error, "{}", killed.output);
        assert!(
            killed.output.contains("already orphaned"),
            "{}",
            killed.output
        );
        thread::sleep(Duration::from_millis(300));
        assert!(
            fs::read_dir(requests_dir(&dir))
                .map(|entries| entries.flatten().count())
                .unwrap_or(0)
                == 0,
            "an orphaned job must not submit a kill request to the daemon"
        );

        // Rerunning the orphaned manifest through a live daemon creates a new
        // daemon-owned job and carries the lineage through the request file.
        let rerun = tool.call(call(&dir, json!({"action":"rerun","id":"stale-job"})));
        assert!(!rerun.is_error, "{}", rerun.output);
        assert_eq!(
            rerun.meta.get("rerunOf").and_then(Value::as_str),
            Some("stale-job"),
            "{}",
            rerun.output
        );
        let new_id = rerun
            .meta
            .get("id")
            .and_then(Value::as_str)
            .expect("rerun id")
            .to_string();
        assert_ne!(new_id, "stale-job");
        wait_for(&tool, &dir, &new_id);
        let new_manifest: Value = serde_json::from_slice(
            &fs::read(jobs.join(format!("{new_id}.json"))).expect("new manifest"),
        )
        .expect("decode new manifest");
        assert_eq!(new_manifest["rerunOf"], "stale-job");
        assert_eq!(new_manifest["status"], "exited");

        stop.store(true, Ordering::Relaxed);
        let (result, log) = daemon.join().expect("daemon thread");
        assert!(result.is_ok(), "{result:?}");
        assert!(
            String::from_utf8_lossy(&log).contains("h-agent job daemon: stopped"),
            "{}",
            String::from_utf8_lossy(&log)
        );
    }

    #[test]
    fn an_orphaned_job_can_be_rerun_as_a_new_job_without_rewriting_the_old_one() {
        let dir = scratch("rerun");
        let jobs = jobs_dir(&dir);
        fs::create_dir_all(&jobs).expect("jobs dir");
        let old_manifest = json!({
            "id": "first",
            "command": "echo rerun-ok",
            "description": "retry",
            "startedUnixMs": 1,
            "status": "running",
            "timeoutMs": 0,
        });
        let old_bytes = serde_json::to_vec(&old_manifest).expect("encode manifest");
        fs::write(jobs.join("first.json"), &old_bytes).expect("write manifest");
        fs::write(jobs.join("first.log"), "old output\n").expect("write log");

        let tool = JobTool::new(Limits::default(), None);
        let rerun = tool.call(call(&dir, json!({"action":"rerun","id":"first"})));
        assert!(!rerun.is_error, "{}", rerun.output);
        assert_eq!(
            rerun.meta.get("rerunOf").and_then(Value::as_str),
            Some("first"),
            "{}",
            rerun.output
        );
        assert!(
            rerun.output.contains("old manifest and log are kept"),
            "{}",
            rerun.output
        );
        let new_id = rerun
            .meta
            .get("id")
            .and_then(Value::as_str)
            .expect("new id")
            .to_string();
        assert_ne!(
            new_id, "first",
            "a rerun is a new job, not an in-place resume"
        );
        wait_for(&tool, &dir, &new_id);
        let output = tool.call(call(&dir, json!({"action":"output","id":new_id})));
        assert!(output.output.contains("rerun-ok"), "{}", output.output);

        // The source manifest and log are history and must not be rewritten by
        // a rerun.
        assert_eq!(
            fs::read(jobs.join("first.json")).expect("old manifest"),
            old_bytes
        );
        assert_eq!(
            fs::read_to_string(jobs.join("first.log")).expect("old log"),
            "old output\n"
        );
        let old_status = tool.call(call(&dir, json!({"action":"status","id":"first"})));
        assert!(
            old_status.output.contains(": orphaned"),
            "{}",
            old_status.output
        );

        let new_manifest: Value = serde_json::from_slice(
            &fs::read(jobs.join(format!("{new_id}.json"))).expect("new manifest"),
        )
        .expect("decode new manifest");
        assert_eq!(new_manifest["rerunOf"], "first");
    }

    #[test]
    fn a_running_job_cannot_be_rerun_until_it_is_stopped() {
        let dir = scratch("rerun-running");
        let tool = JobTool::new(Limits::default(), None);
        let command = if cfg!(windows) {
            "powershell -NoProfile -Command \"Start-Sleep -Seconds 30\""
        } else {
            "sleep 30"
        };
        let started = tool.call(call(
            &dir,
            json!({"action":"start","command":command,"timeout_ms":60000}),
        ));
        assert!(!started.is_error, "{}", started.output);
        let id = started
            .meta
            .get("id")
            .and_then(Value::as_str)
            .expect("id")
            .to_string();
        let rerun = tool.call(call(&dir, json!({"action":"rerun","id":id})));
        assert!(rerun.is_error, "{}", rerun.output);
        assert!(rerun.output.contains("still running"), "{}", rerun.output);
        let killed = tool.call(call(&dir, json!({"action":"kill","id":id})));
        assert!(!killed.is_error, "{}", killed.output);
        let mut stopped = false;
        for _ in 0..250 {
            let status = tool.call(call(&dir, json!({"action":"status","id":id})));
            if status.output.contains(": killed") {
                stopped = true;
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(stopped, "the running test job did not stop");
    }

    #[test]
    fn a_later_process_can_ask_the_daemon_to_kill_a_job() {
        let dir = scratch("daemon-kill");
        let stop = Arc::new(AtomicBool::new(false));
        let daemon_stop = Arc::clone(&stop);
        let daemon_dir = dir.clone();
        let daemon = thread::spawn(move || {
            let mut log = Vec::new();
            let result = serve_daemon(&daemon_dir, None, daemon_stop, &mut log);
            (result, log)
        });
        for _ in 0..50 {
            if daemon_active(&dir).is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(daemon_active(&dir).is_some(), "daemon did not start");

        // Use the shell already on PATH; `ping` lives in System32 and this
        // harness may run with a PATH that intentionally omits it. The point
        // is a child that stays alive long enough to be killed.
        let command = if cfg!(windows) {
            "pwsh -NoProfile -Command \"Start-Sleep -Seconds 30\""
        } else {
            "sleep 30"
        };
        let first = JobTool::new(Limits::default(), None);
        let started = first.call(call(
            &dir,
            json!({"action":"start","command":command,"timeout_ms":60000}),
        ));
        assert!(!started.is_error, "{}", started.output);
        let id = started
            .meta
            .get("id")
            .and_then(Value::as_str)
            .expect("id")
            .to_string();
        drop(first);

        let second = JobTool::new(Limits::default(), None);
        let killed = second.call(call(&dir, json!({"action":"kill","id":id})));
        assert!(!killed.is_error, "{}", killed.output);
        assert_eq!(
            killed.meta.get("daemon").and_then(Value::as_bool),
            Some(true)
        );
        let mut saw_kill = false;
        // The daemon polls, then asks the runner to stop a real `ping`/`sleep`
        // child. On a loaded machine the publish can outlast three seconds, so
        // wait up to ten before calling it missing.
        for _ in 0..500 {
            let status = second.call(call(&dir, json!({"action":"status","id":id})));
            assert!(!status.is_error, "{}", status.output);
            if status.output.contains(": killed") {
                saw_kill = true;
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(saw_kill, "daemon did not record the kill");

        stop.store(true, Ordering::Relaxed);
        let (result, _) = daemon.join().expect("daemon thread");
        assert!(result.is_ok(), "{result:?}");
    }

    #[test]
    fn kill_is_observable_and_does_not_claim_instant_death() {
        let dir = scratch("kill");
        let tool = JobTool::new(Limits::default(), None);
        let started = tool.call(call(
            &dir,
            json!({"action":"start","command":"echo start","description":"echo"}),
        ));
        let id = started
            .meta
            .get("id")
            .and_then(Value::as_str)
            .expect("id")
            .to_string();
        // The echo may already be done; killing a finished job reports that
        // rather than inventing a running process.
        let killed = tool.call(call(&dir, json!({"action":"kill","id":id})));
        assert!(!killed.is_error, "{}", killed.output);
        assert!(killed.output.contains("kill requested") || killed.output.contains("already"));
    }

    #[test]
    fn another_instance_cancels_a_running_job_through_the_run_record() {
        let dir = scratch("cross-cancel");
        let command = if cfg!(windows) {
            "pwsh -NoProfile -Command \"Start-Sleep -Seconds 30\""
        } else {
            "sleep 30"
        };
        let first = JobTool::new(Limits::default(), None);
        let started = first.call(call(
            &dir,
            json!({"action":"start","command":command,"timeout_ms":60000}),
        ));
        assert!(!started.is_error, "{}", started.output);
        let id = started
            .meta
            .get("id")
            .and_then(Value::as_str)
            .expect("id")
            .to_string();

        let second = JobTool::new(Limits::default(), None);
        let observed = second.call(call(&dir, json!({"action":"status","id":id})));
        assert!(!observed.is_error, "{}", observed.output);
        assert!(observed.output.contains(": running"), "{}", observed.output);
        let live = run_store(&dir).load(&id).expect("load").expect("record");
        assert_eq!(live.status, RunStatus::Running);
        assert_eq!(live.owner_pid, Some(std::process::id()));

        let killed = second.call(call(&dir, json!({"action":"kill","id":id})));
        assert!(!killed.is_error, "{}", killed.output);
        assert_eq!(
            killed.meta.get("status").and_then(Value::as_str),
            Some("killing")
        );

        let mut saw_kill = false;
        for _ in 0..500 {
            let status = first.call(call(&dir, json!({"action":"status","id":id})));
            assert!(!status.is_error, "{}", status.output);
            if status.output.contains(": killed") {
                saw_kill = true;
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(
            saw_kill,
            "owner process did not observe the cancellation request"
        );
        let record = run_store(&dir).load(&id).expect("load").expect("record");
        assert_eq!(record.status, RunStatus::Cancelled);
    }

    #[test]
    fn runs_lists_process_and_workflow_records_with_filters() {
        let dir = scratch("runs");
        let tool = JobTool::new(Limits::default(), None);
        let started = tool.call(call(
            &dir,
            json!({"action":"start","command":"echo done","description":"echo"}),
        ));
        assert!(!started.is_error, "{}", started.output);
        let mut workflow = RunRecord::new("wf-test", "workflow", "audit");
        workflow.status = RunStatus::Completed;
        workflow.finished_at = Some(h_agent_core::now_millis());
        run_store(&dir).save(&workflow).expect("save workflow run");

        let all = tool.call(call(&dir, json!({"action":"runs"})));
        assert!(!all.is_error, "{}", all.output);
        assert_eq!(all.meta.get("count").and_then(Value::as_u64), Some(2));
        let workflows = tool.call(call(
            &dir,
            json!({"action":"runs","kind":"workflow","status":"completed"}),
        ));
        assert!(!workflows.is_error, "{}", workflows.output);
        assert_eq!(workflows.meta.get("count").and_then(Value::as_u64), Some(1));
        assert!(workflows.output.contains("wf-test"), "{}", workflows.output);
        let missing = tool.call(call(&dir, json!({"action":"runs","kind":"ghost"})));
        assert_eq!(missing.meta.get("count").and_then(Value::as_u64), Some(0));
    }

    #[test]
    fn empty_command_is_refused_before_anything_starts() {
        let dir = scratch("args");
        let tool = JobTool::new(Limits::default(), None);
        let started = tool.call(call(&dir, json!({"action":"start","command":"   "})));
        assert!(started.is_error);
        assert_eq!(started.code, ERR_BAD_ARGS);
    }

    #[test]
    fn a_log_past_the_cap_keeps_the_newest_bytes_and_counts_the_rest() {
        let dir = scratch("dropped");
        let jobs = dir.join(".h-agent").join("jobs");
        fs::create_dir_all(&jobs).expect("jobs dir");
        let extra = 4321usize;
        // The head and the tail are distinguishable, so "kept the newest" is a
        // claim the test can check instead of a comment.
        let mut body = vec![b'h'; MAX_LOG_BYTES];
        body.extend(vec![b't'; extra]);
        let log = jobs.join("jbig.log");
        fs::write(&log, &body).expect("log");
        fs::write(
            jobs.join("jbig.json"),
            serde_json::to_vec(&json!({
                "version": 1,
                "id": "jbig",
                "command": "yes",
                "description": "writes forever",
                "startedUnixMs": 1,
                "status": "exited",
                "timeoutMs": 0
            }))
            .expect("manifest json"),
        )
        .expect("manifest");

        let tool = JobTool::new(Limits::default(), None);
        let shown = tool.call(call(&dir, json!({"action":"output","id":"jbig"})));
        assert!(!shown.is_error, "{}", shown.output);
        assert!(
            shown
                .output
                .contains("the first 4321 byte(s) fell off the front"),
            "a window that starts late has to say why: {}",
            shown.output
        );
        // An offset below the front is clamped, and the caller is told so rather
        // than being handed a silently different window.
        assert_eq!(
            shown.meta.get("from").and_then(Value::as_u64),
            Some(extra as u64)
        );
        assert_eq!(
            shown.meta.get("dropped").and_then(Value::as_u64),
            Some(extra as u64)
        );
        assert_eq!(
            shown.meta.get("kept").and_then(Value::as_u64),
            Some(MAX_LOG_BYTES as u64)
        );
        let kept = fs::read(&log).expect("rotated log");
        assert_eq!(
            kept.len(),
            MAX_LOG_BYTES,
            "the file is the tail, not the head"
        );
        assert!(
            kept[kept.len() - extra..].iter().all(|byte| *byte == b't'),
            "the newest bytes are the ones that survive"
        );
        assert_eq!(
            shown.meta.get("logDropped").and_then(Value::as_u64),
            Some(extra as u64)
        );
        let status = tool.call(call(&dir, json!({"action":"status","id":"jbig"})));
        assert!(!status.is_error, "{}", status.output);
        assert!(
            status.output.contains("4321 byte(s) fell off the front"),
            "{}",
            status.output
        );
    }

    #[test]
    fn rotating_a_log_under_the_cap_changes_nothing() {
        let dir = scratch("rotate");
        let path = dir.join("small.log");
        fs::write(&path, b"hello").expect("log");
        let mut file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .expect("open");
        assert_eq!(rotate_log(&mut file, 8).expect("rotate"), 5);
        assert_eq!(fs::read(&path).expect("read"), b"hello");
    }

    #[test]
    fn a_manifest_from_an_earlier_process_is_orphaned_not_running() {
        let dir = scratch("recover");
        let jobs = dir.join(".h-agent").join("jobs");
        fs::create_dir_all(&jobs).expect("jobs dir");
        fs::write(jobs.join("jold.log"), b"old output\n").expect("log");
        fs::write(
            jobs.join("jold.json"),
            serde_json::to_vec(&json!({
                "version": 1,
                "id": "jold",
                "command": "sleep 100",
                "description": "old",
                "startedUnixMs": 1,
                "status": "running",
                "timeoutMs": 0
            }))
            .expect("manifest json"),
        )
        .expect("manifest");

        let tool = JobTool::new(Limits::default(), None);
        let listed = tool.call(call(&dir, json!({"action":"list"})));
        assert!(!listed.is_error, "{}", listed.output);
        assert!(listed.output.contains("orphaned"), "{}", listed.output);
        assert!(
            !listed.output.contains("\"status\":\"running\""),
            "{}",
            listed.output
        );

        let output = tool.call(call(&dir, json!({"action":"output","id":"jold"})));
        assert!(!output.is_error, "{}", output.output);
        assert!(output.output.contains("old output"), "{}", output.output);
        assert!(output.output.contains("orphaned"), "{}", output.output);
    }

    #[test]
    fn a_keyed_start_replays_its_job_instead_of_starting_another() {
        let dir = scratch("receipt-replay");
        let tool = JobTool::new(Limits::default(), None)
            .with_receipts(dir.join("receipts"), "test-session");
        let args = json!({
            "action":"start",
            "command":"echo one",
            "idempotencyKey":"start-once"
        });
        let first = tool.call(call(&dir, args.clone()));
        assert!(!first.is_error, "{}", first.output);
        let first_id = first
            .meta
            .get("id")
            .and_then(Value::as_str)
            .unwrap()
            .to_string();
        assert_eq!(first.meta.get("idempotentReplay"), Some(&json!(false)));

        let replay = tool.call(call(&dir, args));
        assert!(!replay.is_error, "{}", replay.output);
        assert_eq!(
            replay.meta.get("id").and_then(Value::as_str),
            Some(first_id.as_str())
        );
        assert_eq!(replay.meta.get("idempotentReplay"), Some(&json!(true)));

        let manifests = fs::read_dir(dir.join(".h-agent").join("jobs"))
            .expect("jobs dir")
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.path().extension().and_then(|ext| ext.to_str()) == Some("json"))
            .count();
        assert_eq!(manifests, 1, "a replay must not write a second manifest");
    }

    #[test]
    fn a_started_job_receipt_refuses_to_start_again() {
        let dir = scratch("receipt-started");
        let receipts = Receipts::for_session(dir.join("receipts"), "test-session");
        let claim = receipts
            .begin(
                &dir.to_string_lossy(),
                "start-once",
                "job:none:0",
                "echo one",
            )
            .expect("claim");
        assert!(matches!(claim, Lookup::Fresh(_)));
        // Dropping the claim leaves `started` on disk, as a crash would.

        let tool = JobTool::new(Limits::default(), None)
            .with_receipts(dir.join("receipts"), "test-session");
        let refused = tool.call(call(
            &dir,
            json!({
                "action":"start",
                "command":"echo one",
                "idempotencyKey":"start-once"
            }),
        ));
        assert!(refused.is_error, "{}", refused.output);
        assert_eq!(refused.code, receipt::CODE_AMBIGUOUS);
        assert!(
            !dir.join(".h-agent").join("jobs").exists(),
            "nothing may start under an ambiguous key"
        );
    }

    #[test]
    fn a_key_reused_for_another_job_is_a_conflict() {
        let dir = scratch("receipt-conflict");
        let tool = JobTool::new(Limits::default(), None)
            .with_receipts(dir.join("receipts"), "test-session");
        let first = tool.call(call(
            &dir,
            json!({
                "action":"start",
                "command":"echo one",
                "idempotencyKey":"same-key"
            }),
        ));
        assert!(!first.is_error, "{}", first.output);
        let second = tool.call(call(
            &dir,
            json!({
                "action":"start",
                "command":"echo two",
                "idempotencyKey":"same-key"
            }),
        ));
        assert!(second.is_error, "{}", second.output);
        assert_eq!(second.code, receipt::CODE_CONFLICT);
        let manifests = fs::read_dir(dir.join(".h-agent").join("jobs"))
            .expect("jobs dir")
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.path().extension().and_then(|ext| ext.to_str()) == Some("json"))
            .count();
        assert_eq!(manifests, 1, "the conflict must not start a second job");
    }

    #[test]
    fn a_job_key_without_a_receipt_store_is_refused() {
        let dir = scratch("receipt-missing");
        let tool = JobTool::new(Limits::default(), None);
        let refused = tool.call(call(
            &dir,
            json!({
                "action":"start",
                "command":"echo one",
                "idempotencyKey":"start-once"
            }),
        ));
        assert!(refused.is_error, "{}", refused.output);
        assert_eq!(refused.code, receipt::CODE_UNAVAILABLE);
        assert!(!dir.join(".h-agent").join("jobs").exists());
    }

    #[test]
    fn the_job_key_is_advertised_only_with_receipts() {
        let dir = scratch("receipt-spec");
        let bare = JobTool::new(Limits::default(), None);
        assert!(bare.spec().schema["properties"]["idempotencyKey"].is_null());
        assert!(!bare.spec().description.contains("Idempotency:"));

        let keyed = JobTool::new(Limits::default(), None)
            .with_receipts(dir.join("receipts"), "test-session");
        assert!(keyed.spec().schema["properties"]["idempotencyKey"].is_object());
        assert!(keyed.spec().description.contains("Idempotency:"));
    }

    #[test]
    fn a_job_key_on_another_action_is_refused() {
        let dir = scratch("receipt-action");
        let tool = JobTool::new(Limits::default(), None)
            .with_receipts(dir.join("receipts"), "test-session");
        let refused = tool.call(call(
            &dir,
            json!({"action":"list","idempotencyKey":"start-once"}),
        ));
        assert!(refused.is_error, "{}", refused.output);
        assert_eq!(refused.code, ERR_BAD_ARGS);
    }

    fn write_test_manifest(dir: &Path, id: &str, status: &str) {
        let manifest = JobManifest {
            version: manifest_version(),
            id: id.to_string(),
            command: format!("echo {id}"),
            description: String::new(),
            started_unix_ms: 1,
            finished_unix_ms: (status != "running").then_some(2),
            status: status.to_string(),
            exit_code: None,
            error: None,
            timeout_ms: 0,
            rerun_of: None,
        };
        fs::write(
            dir.join(format!("{id}.json")),
            serde_json::to_vec_pretty(&manifest).expect("encode manifest"),
        )
        .expect("write manifest");
        fs::write(dir.join(format!("{id}.log")), format!("{id} output\n")).expect("write log");
    }

    #[test]
    fn prune_reaps_terminal_and_orphaned_jobs_but_keeps_live_owners() {
        let workspace = scratch("prune-jobs");
        let jobs = jobs_dir(&workspace);
        let requests = requests_dir(&workspace);
        fs::create_dir_all(&requests).expect("requests dir");
        write_test_manifest(&jobs, "done", "exited");
        write_test_manifest(&jobs, "orphan", "running");
        write_test_manifest(&jobs, "live", "running");
        fs::write(jobs.join("bad.json"), b"not json").expect("bad manifest");
        fs::write(requests.join("req-1.json"), b"{}").expect("request");
        fs::write(requests.join("req-2.tmp"), b"{}").expect("request temp");
        fs::write(requests.join("keep.txt"), b"note").expect("unrelated file");

        let store = run_store(&workspace);
        let mut done = RunRecord::new("done", "process", "done");
        done.settle(RunStatus::Completed, None, None);
        store.save(&done).expect("save terminal run");
        let mut live = RunRecord::new("live", "process", "live");
        live.owner_pid = Some(std::process::id());
        live.renew_lease(h_agent_run::DEFAULT_LEASE_MS);
        store.save(&live).expect("save live run");

        let report = prune_jobs(&workspace).expect("prune");
        assert_eq!(report.pruned, vec!["done", "orphan"]);
        assert_eq!(report.skipped_live, vec!["live"]);
        assert_eq!(report.skipped_unreadable, vec!["bad"]);
        assert_eq!(report.requests_removed, 2);
        assert_eq!(report.run_records_removed, 1);
        for id in ["done", "orphan"] {
            assert!(!jobs.join(format!("{id}.json")).exists());
            assert!(!jobs.join(format!("{id}.log")).exists());
        }
        assert!(jobs.join("live.json").is_file());
        assert!(jobs.join("live.log").is_file());
        assert!(jobs.join("bad.json").is_file());
        assert!(requests.join("keep.txt").is_file());
        assert!(store.load("done").unwrap().is_none());
        assert_eq!(
            store.load("live").unwrap().unwrap().status,
            RunStatus::Running
        );
        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn prune_refuses_while_a_daemon_pid_is_alive() {
        let workspace = scratch("prune-daemon");
        fs::create_dir_all(jobs_dir(&workspace)).expect("jobs dir");
        write_daemon_manifest(
            &workspace,
            std::process::id(),
            "none",
            &JobDaemonPolicy::default(),
            now_unix_ms(),
        )
        .expect("daemon manifest");
        write_test_manifest(&jobs_dir(&workspace), "done", "exited");
        let error = prune_jobs(&workspace).expect_err("daemon must block prune");
        assert!(error.contains("still alive"), "{error}");
        assert!(jobs_dir(&workspace).join("done.json").is_file());
        let _ = fs::remove_dir_all(&workspace);
    }
}
