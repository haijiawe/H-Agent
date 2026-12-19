//! Durable background jobs for `run_script`.
//!
//! A background run is owned by the job, not by the tool step that started it:
//! the script executes on its own thread with an isolated cancellation token,
//! writes a `RunRecord` under `<workspace>/.h-agent/runs/<id>`, and heartbeats
//! its lease until it settles. `cancel` (or `job kill` on the same record)
//! flips the token on the owner's next heartbeat. Polling reads the record, so
//! a later turn or a later harness process sees the same settlement instead of
//! a second copy of the work.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use h_agent_run::{RunRecord, RunStatus, RunStore, DEFAULT_LEASE_MS};
use serde_json::{json, Value};

use crate::contract::{Result, CODE_CANCELLED, CODE_IO_ERROR, ERR_BAD_ARGS};

pub const CODE_JOB_NOT_FOUND: &str = "job_not_found";
const HEARTBEAT_POLL: Duration = Duration::from_millis(200);
const HEARTBEAT_EVERY_TICKS: u32 = 5;
static NEXT_JOB: AtomicU64 = AtomicU64::new(1);

type ActiveRuns = Mutex<HashMap<PathBuf, HashMap<String, Arc<AtomicBool>>>>;

fn active_runs() -> &'static ActiveRuns {
    static ACTIVE: OnceLock<ActiveRuns> = OnceLock::new();
    ACTIVE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn root_key(root: &Path) -> PathBuf {
    std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf())
}

fn register_active(root: &Path, id: &str) -> Arc<AtomicBool> {
    let token = Arc::new(AtomicBool::new(false));
    let mut roots = active_runs()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    roots
        .entry(root_key(root))
        .or_default()
        .insert(id.to_string(), Arc::clone(&token));
    token
}

fn active_token(root: &Path, id: &str) -> Option<Arc<AtomicBool>> {
    let roots = active_runs()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    roots
        .get(&root_key(root))
        .and_then(|jobs| jobs.get(id))
        .cloned()
}

fn clear_active(root: &Path, id: &str) {
    let mut roots = active_runs()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let key = root_key(root);
    if let Some(jobs) = roots.get_mut(&key) {
        jobs.remove(id);
        if jobs.is_empty() {
            roots.remove(&key);
        }
    }
}

/// `.h-agent/runs` in the call's workspace: the same store `job action=runs`
/// and `job kill` read, so a script job is visible to the generic job tool.
pub(crate) fn run_store(workspace: &str) -> RunStore {
    let base = if workspace.trim().is_empty() {
        Path::new(".")
    } else {
        Path::new(workspace)
    };
    RunStore::new(crate::state::dir(base).join("runs"))
}

/// A job id that is valid for `RunStore` (ASCII letters, digits, `.`, `_`,
/// `-`, at most 64 chars) and does not collide with an existing record.
fn job_id(store: &RunStore, call_id: &str) -> String {
    let raw = call_id.trim();
    let mut cleaned: String = raw
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    while cleaned.starts_with('.') || cleaned.ends_with('.') {
        if cleaned.starts_with('.') {
            cleaned.remove(0);
        }
        if cleaned.ends_with('.') {
            cleaned.pop();
        }
    }
    cleaned.truncate(48);
    if cleaned.is_empty() || !h_agent_run::valid_name(&cleaned) {
        let sequence = NEXT_JOB.fetch_add(1, Ordering::Relaxed);
        cleaned = format!("ptc-{}-{sequence}", std::process::id());
    }
    if !matches!(store.load(&cleaned), Ok(Some(_))) {
        return cleaned;
    }
    for attempt in 1..10_000u32 {
        let candidate = format!("{cleaned}-{attempt}");
        if !matches!(store.load(&candidate), Ok(Some(_))) {
            return candidate;
        }
    }
    format!("ptc-{}", NEXT_JOB.fetch_add(1, Ordering::Relaxed))
}

fn settled_status(result: &Result, cancelled: bool) -> RunStatus {
    if cancelled || result.code == CODE_CANCELLED {
        RunStatus::Cancelled
    } else if result.is_error {
        RunStatus::Failed
    } else {
        RunStatus::Completed
    }
}

fn result_payload(result: &Result) -> Value {
    json!({
        "output": result.output,
        "isError": result.is_error,
        "code": result.code,
        "truncated": result.truncated,
        "meta": result.meta,
    })
}

/// Start one background script run and return immediately.
///
/// `runner` receives a cancellation probe wired to this job's own token; it
/// does not inherit the foreground turn's token, because the model detached
/// the work on purpose. A synchronous failure to create the record or thread
/// is reported here; a script that fails after starting settles the record.
pub(crate) fn start(
    workspace: &str,
    call_id: &str,
    name: String,
    runner: impl FnOnce(Option<crate::ptc::CancelProbe>) -> Result + Send + 'static,
) -> Result {
    let store = run_store(workspace);
    let root = store.root().to_path_buf();
    let id = job_id(&store, call_id);
    let mut record = RunRecord::new(id.clone(), "ptc", name);
    record.owner_pid = Some(std::process::id());
    record.renew_lease(DEFAULT_LEASE_MS);
    if let Err(err) = store.save(&record) {
        return Result::error(
            CODE_IO_ERROR,
            format!("run_script: write run record for {id}: {}", err.message()),
        );
    }
    let token = register_active(&root, &id);
    let worker_record = record.clone();
    let worker_store = store.clone();
    let worker_root = root.clone();
    let worker_id = id.clone();
    let worker_token = Arc::clone(&token);
    let spawned = std::thread::Builder::new()
        .name(format!("ptc-{id}"))
        .spawn(move || {
            let stop_heartbeat = Arc::new(AtomicBool::new(false));
            let heartbeat = {
                let stop = Arc::clone(&stop_heartbeat);
                let store = worker_store.clone();
                let id = worker_id.clone();
                let cancel = Arc::clone(&worker_token);
                std::thread::Builder::new()
                    .name(format!("ptc-heartbeat-{id}"))
                    .spawn(move || {
                        let mut ticks = 0u32;
                        while !stop.load(Ordering::Relaxed) {
                            if ticks.is_multiple_of(HEARTBEAT_EVERY_TICKS) {
                                match store.heartbeat(&id, DEFAULT_LEASE_MS) {
                                    Ok(Some(observed)) => {
                                        if observed.cancel_requested {
                                            cancel.store(true, Ordering::SeqCst);
                                        }
                                    }
                                    Ok(None) => break,
                                    Err(_) => {}
                                }
                            }
                            ticks = ticks.wrapping_add(1);
                            std::thread::sleep(HEARTBEAT_POLL);
                        }
                    })
                    .ok()
            };
            let probe_token = Arc::clone(&worker_token);
            let probe: Option<crate::ptc::CancelProbe> =
                Some(Arc::new(move || probe_token.load(Ordering::SeqCst)));
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| runner(probe)));
            stop_heartbeat.store(true, Ordering::Relaxed);
            if let Some(handle) = heartbeat {
                let _ = handle.join();
            }
            let mut finished = worker_record;
            match outcome {
                Ok(result) => {
                    let cancelled = result.code == CODE_CANCELLED;
                    let status = settled_status(&result, cancelled);
                    let error = if status == RunStatus::Failed {
                        Some(result.output.clone())
                    } else if status == RunStatus::Cancelled {
                        Some("script cancelled".to_string())
                    } else {
                        None
                    };
                    finished.settle(status, Some(result_payload(&result)), error);
                }
                Err(_) => {
                    finished.settle(
                        RunStatus::Failed,
                        None,
                        Some("script worker panicked before settling".to_string()),
                    );
                }
            };
            let _ = worker_store.save(&finished);
            clear_active(&worker_root, &worker_id);
        });
    if let Err(err) = spawned {
        clear_active(&root, &id);
        record.settle(
            RunStatus::Failed,
            None,
            Some(format!("spawn run_script job: {err}")),
        );
        let _ = store.save(&record);
        return Result::error(CODE_IO_ERROR, format!("run_script: spawn job {id}: {err}"));
    }
    let mut out = Result::ok(format!(
        "run_script started in background as job {id}; poll with {{\"{}\": {{\"job\": \"{id}\"}}}}",
        crate::ptc::SCRIPT_TOOL
    ));
    out.meta.insert("jobId".into(), json!(id));
    out.meta.insert("status".into(), json!("running"));
    out.meta.insert("background".into(), json!(true));
    out.meta.insert("scriptJob".into(), json!(true));
    out
}

fn refresh(store: &RunStore, mut record: RunRecord) -> RunRecord {
    if record.status == RunStatus::Running {
        let owner_dead = record
            .owner_pid
            .is_some_and(|pid| !h_agent_exec::process_alive(pid));
        if owner_dead || record.lease_expired_now() {
            if let Ok(Some(orphaned)) =
                store.orphan(&record.id, "owner process stopped heartbeating")
            {
                record = orphaned;
            }
        }
    }
    record
}

fn result_object(record: &RunRecord) -> Option<&serde_json::Map<String, Value>> {
    record.result.as_ref()?.as_object()
}

/// Read one job record and render its current settlement.
pub(crate) fn poll(workspace: &str, id: &str) -> Result {
    let id = id.trim();
    if id.is_empty() {
        return Result::error(ERR_BAD_ARGS, "run_script: job id is empty");
    }
    let store = run_store(workspace);
    let record = match store.load(id) {
        Ok(Some(record)) => refresh(&store, record),
        Ok(None) => {
            return Result::error(
                CODE_JOB_NOT_FOUND,
                format!("run_script: no background job {id:?} under this workspace"),
            )
        }
        Err(err) => {
            return Result::error(
                CODE_IO_ERROR,
                format!("run_script: read job {id}: {}", err.message()),
            )
        }
    };
    let status = record.status;
    let mut meta = serde_json::Map::new();
    meta.insert("jobId".into(), json!(record.id));
    meta.insert("id".into(), json!(record.id));
    meta.insert("status".into(), json!(status.as_str()));
    meta.insert("runStatus".into(), json!(status.as_str()));
    meta.insert("startedAt".into(), json!(record.started_at));
    if let Some(finished) = record.finished_at {
        meta.insert("finishedAt".into(), json!(finished));
    }
    if let Some(error) = &record.error {
        meta.insert("error".into(), json!(error));
    }
    let mut out = if status == RunStatus::Running {
        format!(
            "run_script job {}: running (owner pid {})\nuse {{\"{}\": {{\"job\": \"{}\"}}}} to poll, or {{\"{}\": {{\"cancel\": \"{}\"}}}} to stop it\n",
            record.id,
            record
                .owner_pid
                .map(|pid| pid.to_string())
                .unwrap_or_else(|| "-".into()),
            crate::ptc::SCRIPT_TOOL,
            record.id,
            crate::ptc::SCRIPT_TOOL,
            record.id,
        )
    } else {
        let mut text = format!("run_script job {}: {}\n", record.id, status.as_str());
        if let Some(object) = result_object(&record) {
            if let Some(stored_meta) = object.get("meta").and_then(Value::as_object) {
                if let Some(run) = stored_meta.get(crate::ptc::SCRIPT_RUN_META) {
                    meta.insert(crate::ptc::SCRIPT_RUN_META.into(), run.clone());
                    if let Some(reason) = run.get("stopReason") {
                        meta.insert("stopReason".into(), reason.clone());
                    }
                }
                if let Some(count) = stored_meta.get("scriptCallCount") {
                    meta.insert("scriptCallCount".into(), count.clone());
                }
                if let Some(bytes) = stored_meta.get("scriptBytes") {
                    meta.insert("scriptBytes".into(), bytes.clone());
                }
                if let Some(wall) = stored_meta.get("scriptWallMs") {
                    meta.insert("scriptWallMs".into(), wall.clone());
                }
            }
            if let Some(output) = object.get("output").and_then(Value::as_str) {
                text.push_str(output);
                if !output.ends_with('\n') {
                    text.push('\n');
                }
            }
            if let Some(code) = object.get("code").and_then(Value::as_str) {
                if !code.is_empty() {
                    meta.insert("code".into(), json!(code));
                }
            }
            if object.get("isError").and_then(Value::as_bool) == Some(true) {
                meta.insert("isError".into(), json!(true));
            }
        } else if let Some(error) = &record.error {
            text.push_str(error);
            text.push('\n');
        }
        text
    };
    if status == RunStatus::Orphaned {
        out.push_str(
            "the owning process is gone; the run did not settle, so no result is invented\n",
        );
    }
    Result {
        output: out,
        is_error: false,
        code: String::new(),
        truncated: false,
        meta,
        parts: Vec::new(),
    }
}

/// Persist a cancellation request and flip the in-process token when this
/// process owns the job. The heartbeat observes the record on its next tick.
pub(crate) fn cancel(workspace: &str, id: &str) -> Result {
    let id = id.trim();
    if id.is_empty() {
        return Result::error(ERR_BAD_ARGS, "run_script: cancel job id is empty");
    }
    let store = run_store(workspace);
    let record = match store.load(id) {
        Ok(Some(record)) => record,
        Ok(None) => {
            return Result::error(
                CODE_JOB_NOT_FOUND,
                format!("run_script: no background job {id:?} under this workspace"),
            )
        }
        Err(err) => {
            return Result::error(
                CODE_IO_ERROR,
                format!("run_script: read job {id}: {}", err.message()),
            )
        }
    };
    if record.kind != "ptc" {
        return Result::error(
            ERR_BAD_ARGS,
            format!(
                "run_script: job {id:?} is kind {:?}, not a script job",
                record.kind
            ),
        );
    }
    if record.status.is_terminal() {
        return Result::ok(format!(
            "run_script job {id}: already {}; nothing to cancel\n",
            record.status.as_str()
        ))
        .with_job_meta(id, record.status.as_str(), "already_terminal");
    }
    if let Some(token) = active_token(store.root(), id) {
        token.store(true, Ordering::SeqCst);
    }
    match store.request_cancel(id) {
        Ok(Some(updated)) if updated.status == RunStatus::Running => {
            let mut out = Result::ok(format!(
                "run_script job {id}: cancellation requested; poll with {{\"{}\": {{\"job\": \"{id}\"}}}} until it settles\n",
                crate::ptc::SCRIPT_TOOL
            ));
            out.meta.insert("jobId".into(), json!(id));
            out.meta.insert("status".into(), json!("cancelling"));
            out
        }
        Ok(updated) => {
            let status = updated
                .map(|record| record.status)
                .unwrap_or(RunStatus::Cancelled);
            Result::ok(format!(
                "run_script job {id}: already {}\n",
                status.as_str()
            ))
            .with_job_meta(id, status.as_str(), "already_terminal")
        }
        Err(err) => Result::error(
            CODE_IO_ERROR,
            format!(
                "run_script: persist cancellation for {id}: {}",
                err.message()
            ),
        ),
    }
}

/// List script jobs recorded under this workspace, newest first.
pub(crate) fn list(workspace: &str) -> Result {
    let store = run_store(workspace);
    let mut records = match store.list() {
        Ok(records) => records,
        Err(err) => {
            return Result::error(
                CODE_IO_ERROR,
                format!("run_script: could not read run records: {}", err.message()),
            )
        }
    };
    records.retain(|record| record.kind == "ptc");
    records.sort_by(|a, b| {
        b.started_at
            .cmp(&a.started_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    let rows: Vec<Value> = records
        .iter()
        .map(|record| {
            json!({
                "id": record.id,
                "status": record.status.as_str(),
                "startedAt": record.started_at,
                "finishedAt": record.finished_at,
                "ownerPid": record.owner_pid,
                "name": record.name,
            })
        })
        .collect();
    let mut out = format!("run_script jobs: {} record(s)\n", rows.len());
    for row in &rows {
        if let Ok(text) = serde_json::to_string(row) {
            out.push_str(&text);
            out.push('\n');
        }
    }
    let mut result = Result::ok(out);
    result.meta.insert("count".into(), json!(rows.len()));
    result.meta.insert("jobs".into(), Value::Array(rows));
    result
}

trait JobMeta {
    fn with_job_meta(self, id: &str, status: &str, note: &str) -> Self;
}

impl JobMeta for Result {
    fn with_job_meta(mut self, id: &str, status: &str, note: &str) -> Self {
        self.meta.insert("jobId".into(), json!(id));
        self.meta.insert("status".into(), json!(status));
        self.meta.insert("note".into(), json!(note));
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "h-agent-ptc-bg-{name}-{}-{}",
            std::process::id(),
            h_agent_core::now_millis()
        ));
        std::fs::create_dir_all(&dir).expect("scratch");
        dir
    }

    fn wait_terminal(workspace: &str, id: &str) -> RunRecord {
        let store = run_store(workspace);
        for _ in 0..400 {
            if let Ok(Some(record)) = store.load(id) {
                if record.status.is_terminal() {
                    return record;
                }
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("job {id} never settled");
    }

    #[test]
    fn a_background_run_settles_completed_with_its_result_and_output() {
        let dir = scratch("complete");
        let workspace = dir.to_string_lossy().to_string();
        let started = start(&workspace, "call-1", "script".into(), |probe| {
            assert!(!probe.expect("probe")());
            Result::ok("finished-value")
        });
        assert!(!started.is_error, "{}", started.output);
        let id = started.meta.get("jobId").and_then(Value::as_str).unwrap();
        let record = wait_terminal(&workspace, id);
        assert_eq!(record.status, RunStatus::Completed);
        assert_eq!(record.kind, "ptc");
        assert_eq!(record.result.as_ref().unwrap()["output"], "finished-value");
        let polled = poll(&workspace, id);
        assert!(!polled.is_error, "{}", polled.output);
        assert!(
            polled.output.contains("finished-value"),
            "{}",
            polled.output
        );
        assert_eq!(polled.meta.get("status"), Some(&json!("completed")));
        let listed = list(&workspace);
        assert_eq!(listed.meta.get("count"), Some(&json!(1)));
    }

    #[test]
    fn cancel_flips_the_owned_token_and_settles_cancelled() {
        let dir = scratch("cancel");
        let workspace = dir.to_string_lossy().to_string();
        let started = start(&workspace, "call-2", "script".into(), |probe| {
            let probe = probe.expect("probe");
            let mut ticks = 0u32;
            while ticks < 200 {
                if probe() {
                    return Result::error(CODE_CANCELLED, "cancelled by test");
                }
                ticks += 1;
                std::thread::sleep(Duration::from_millis(10));
            }
            Result::ok("too late")
        });
        let id = started.meta.get("jobId").and_then(Value::as_str).unwrap();
        let cancelled = cancel(&workspace, id);
        assert!(!cancelled.is_error, "{}", cancelled.output);
        let record = wait_terminal(&workspace, id);
        assert_eq!(record.status, RunStatus::Cancelled);
        let polled = poll(&workspace, id);
        assert_eq!(polled.meta.get("status"), Some(&json!("cancelled")));
        let again = cancel(&workspace, id);
        assert!(
            again.output.contains("already cancelled"),
            "{}",
            again.output
        );
    }

    #[test]
    fn missing_jobs_and_non_script_kinds_are_refused() {
        let dir = scratch("missing");
        let workspace = dir.to_string_lossy().to_string();
        let missing = poll(&workspace, "nope");
        assert_eq!(missing.code, CODE_JOB_NOT_FOUND);
        let store = run_store(&workspace);
        let mut foreign = RunRecord::new("wf1", "workflow", "flows/review.json");
        foreign.settle(RunStatus::Completed, None, None);
        store.save(&foreign).unwrap();
        let refused = cancel(&workspace, "wf1");
        assert!(refused.is_error);
        assert!(
            refused.output.contains("not a script job"),
            "{}",
            refused.output
        );
        assert_eq!(list(&workspace).meta.get("count"), Some(&json!(0)));
    }

    #[test]
    fn a_crashed_owner_lease_is_reported_orphaned_not_running() {
        let dir = scratch("orphan");
        let workspace = dir.to_string_lossy().to_string();
        let store = run_store(&workspace);
        let mut record = RunRecord::new("stale", "ptc", "script");
        record.owner_pid = Some(u32::MAX - 7);
        record.lease_until = Some(1);
        store.save(&record).unwrap();
        let polled = poll(&workspace, "stale");
        assert_eq!(polled.meta.get("status"), Some(&json!("orphaned")));
        assert!(
            polled.output.contains("did not settle"),
            "{}",
            polled.output
        );
    }
}
