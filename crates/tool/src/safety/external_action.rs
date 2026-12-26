//! Verified external actions: at-most-once intent execution for connectors
//! that can query whether an intent was accepted.
//!
//! Local file/shell receipts already cover side effects this process executes.
//! A remote connector adds one dangerous window the local receipt cannot see:
//! the request can be accepted by the service and the response lost. This
//! pilot therefore records an explicit `intentId` before calling the connector
//! and only moves to `confirmed` or `rejected` when evidence proves it. While
//! an intent is `pending` or `needs_verification`, retries and restarts call
//! `query(intentId)` and never `execute` again. A genuinely new action needs a
//! new intent id; reusing an intent with different arguments is a conflict.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use h_agent_core::sha256_hex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const VERSION: u32 = 1;

/// Stable state persisted for one external intent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionState {
    /// Claimed before calling the connector; no terminal evidence yet.
    Pending,
    /// The connector confirmed the action completed.
    Confirmed,
    /// The connector explicitly rejected the action.
    Rejected,
    /// The request may have reached the service but no terminal evidence was
    /// received. Only a query is allowed under this intent.
    NeedsVerification,
}

impl ActionState {
    pub fn as_str(self) -> &'static str {
        match self {
            ActionState::Pending => "pending",
            ActionState::Confirmed => "confirmed",
            ActionState::Rejected => "rejected",
            ActionState::NeedsVerification => "needs_verification",
        }
    }
}

/// What `execute` observed.
#[derive(Debug, Clone, PartialEq)]
pub enum ExecuteOutcome {
    /// The connector returned a terminal success.
    Completed(Value),
    /// The connector explicitly refused or failed before accepting the work.
    Rejected(String),
    /// The request may have been accepted, but the reply was lost or unclear.
    /// The orchestrator records `needs_verification` and never retries execute.
    OutcomeUnknown(String),
}

/// What a status query observed for a previously recorded intent.
#[derive(Debug, Clone, PartialEq)]
pub enum QueryOutcome {
    Completed(Value),
    Rejected(String),
    /// The service has not reached a terminal state yet.
    Pending,
    /// The service has no evidence of this intent. This is not proof that the
    /// action did not happen (queries can lag or be scoped differently), so the
    /// orchestrator keeps the intent pending instead of executing again.
    NotFound,
    /// The query itself failed or could not determine the outcome.
    Unknown(String),
}

/// A connector that can execute an intent and later report its status.
pub trait VerifiableConnector {
    fn execute(&self, intent_id: &str, operation: &str, arguments: &Value) -> ExecuteOutcome;
    fn query(&self, intent_id: &str) -> QueryOutcome;
}

/// User-visible result of one `perform` or `resume` call.
#[derive(Debug, Clone, PartialEq)]
pub struct ActionResult {
    pub status: ActionState,
    pub intent_id: String,
    /// True only when `execute` was actually invoked in this call. A query or
    /// receipt replay leaves this false.
    pub executed: bool,
    /// True when `query` was invoked in this call.
    pub queried: bool,
    pub output: Option<Value>,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ActionRecord {
    version: u32,
    intent_id: String,
    workspace: String,
    operation: String,
    arguments_sha256: String,
    state: ActionState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    output: Option<Value>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    detail: String,
}

impl ActionRecord {
    fn pending(intent_id: &str, workspace: &str, operation: &str, arguments_sha256: &str) -> Self {
        Self {
            version: VERSION,
            intent_id: intent_id.to_string(),
            workspace: workspace.to_string(),
            operation: operation.to_string(),
            arguments_sha256: arguments_sha256.to_string(),
            state: ActionState::Pending,
            output: None,
            detail: String::new(),
        }
    }
}

/// Durable store for external action intents.
pub struct ExternalActions {
    root: PathBuf,
}

impl ExternalActions {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// Scope the store to one session so an intent in one conversation cannot
    /// collide with another. The session name is hashed, never a path segment.
    pub fn for_session(root: PathBuf, session: &str) -> Self {
        Self::new(root.join(sha256_hex(session.as_bytes())))
    }

    fn path(&self, workspace: &str, intent_id: &str) -> PathBuf {
        self.root
            .join(sha256_hex(workspace.as_bytes()))
            .join(format!("{}.json", sha256_hex(intent_id.as_bytes())))
    }

    /// Execute a new intent, or safely replay/query an existing one.
    ///
    /// The intent id is the caller's stable identity for the action. Calling
    /// this twice with the same intent id and arguments never executes twice:
    /// a confirmed/rejected record is replayed, and a pending/needs_verification
    /// record is queried only.
    pub fn perform(
        &self,
        connector: &dyn VerifiableConnector,
        workspace: &str,
        intent_id: &str,
        operation: &str,
        arguments: &Value,
    ) -> std::result::Result<ActionResult, String> {
        validate_intent(workspace, intent_id, operation)?;
        let digest = arguments_digest(arguments)?;
        let path = self.path(workspace, intent_id);

        if let Some(record) = read_record(&path)? {
            return self.continue_record(connector, record, path, operation, &digest);
        }

        let pending = ActionRecord::pending(intent_id, workspace, operation, &digest);
        let directory = path
            .parent()
            .ok_or_else(|| format!("action receipt path has no parent: {}", path.display()))?;
        fs::create_dir_all(directory)
            .map_err(|err| format!("create {}: {err}", directory.display()))?;
        let encoded =
            serde_json::to_vec_pretty(&pending).map_err(|err| format!("encode action: {err}"))?;
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                if let Err(err) = file.write_all(&encoded).and_then(|_| file.sync_all()) {
                    drop(file);
                    let _ = fs::remove_file(&path);
                    return Err(format!("write {}: {err}", path.display()));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                // Another caller claimed this intent between our read and
                // create. Its record is authoritative; never execute twice.
                let record = read_record(&path)?.ok_or_else(|| {
                    format!(
                        "intent {intent_id:?} disappeared from {} while claiming it",
                        path.display()
                    )
                })?;
                return self.continue_record(connector, record, path, operation, &digest);
            }
            Err(err) => return Err(format!("claim {}: {err}", path.display())),
        }

        // The pending record is durable before the external effect starts.
        match connector.execute(intent_id, operation, arguments) {
            ExecuteOutcome::Completed(value) => {
                let mut done = pending.clone();
                done.state = ActionState::Confirmed;
                done.output = Some(value.clone());
                if let Err(err) = write_record(&path, &done) {
                    return Ok(ActionResult {
                        status: ActionState::NeedsVerification,
                        intent_id: intent_id.to_string(),
                        executed: true,
                        queried: false,
                        output: None,
                        detail: format!(
                            "connector confirmed the action, but its receipt could not be stored ({err}); reuse the same intent so recovery queries instead of executing again"
                        ),
                    });
                }
                Ok(ActionResult {
                    status: ActionState::Confirmed,
                    intent_id: intent_id.to_string(),
                    executed: true,
                    queried: false,
                    output: Some(value),
                    detail: "connector confirmed the action".to_string(),
                })
            }
            ExecuteOutcome::Rejected(reason) => {
                let mut rejected = pending.clone();
                rejected.state = ActionState::Rejected;
                rejected.detail = reason.clone();
                if let Err(err) = write_record(&path, &rejected) {
                    return Ok(ActionResult {
                        status: ActionState::NeedsVerification,
                        intent_id: intent_id.to_string(),
                        executed: true,
                        queried: false,
                        output: None,
                        detail: format!(
                            "connector rejected the action ({reason}), but its receipt could not be stored ({err}); reuse the same intent so recovery queries instead of executing again"
                        ),
                    });
                }
                Ok(ActionResult {
                    status: ActionState::Rejected,
                    intent_id: intent_id.to_string(),
                    executed: true,
                    queried: false,
                    output: None,
                    detail: reason,
                })
            }
            ExecuteOutcome::OutcomeUnknown(reason) => {
                let mut pending = pending;
                pending.state = ActionState::NeedsVerification;
                pending.detail = reason.clone();
                let save_error = write_record(&path, &pending).err();
                let detail = match save_error {
                    Some(err) => format!(
                        "{reason}; additionally the receipt update failed ({err}), but the original pending claim remains and recovery still queries only"
                    ),
                    None => format!(
                        "{reason}; outcome is unknown and will only be queried, never executed again under this intent"
                    ),
                };
                Ok(ActionResult {
                    status: ActionState::NeedsVerification,
                    intent_id: intent_id.to_string(),
                    executed: true,
                    queried: false,
                    output: None,
                    detail,
                })
            }
        }
    }

    /// Recover one recorded intent by querying only. Unrecorded intents are an
    /// error: recovery must not guess that an action never ran.
    pub fn resume(
        &self,
        connector: &dyn VerifiableConnector,
        workspace: &str,
        intent_id: &str,
    ) -> std::result::Result<ActionResult, String> {
        if workspace.trim().is_empty() || !valid_intent(intent_id) {
            return Err(
                "resume needs a non-empty workspace and a valid intent id (1-128 characters from letters, digits, '.', '_', ':' or '-')"
                    .to_string(),
            );
        }
        let path = self.path(workspace, intent_id);
        let record = read_record(&path)?.ok_or_else(|| {
            format!("no recorded intent {intent_id:?} for this workspace; nothing was queried or executed")
        })?;
        if record.workspace != workspace || record.intent_id != intent_id {
            return Err(format!(
                "action receipt identity mismatch at {}; refusing to query or execute",
                path.display()
            ));
        }
        match record.state {
            ActionState::Confirmed | ActionState::Rejected => Ok(replay(&record)),
            ActionState::Pending | ActionState::NeedsVerification => {
                self.query_and_update(connector, record, &path)
            }
        }
    }

    fn continue_record(
        &self,
        connector: &dyn VerifiableConnector,
        record: ActionRecord,
        path: PathBuf,
        operation: &str,
        arguments_sha256: &str,
    ) -> std::result::Result<ActionResult, String> {
        if record.operation != operation || record.arguments_sha256 != arguments_sha256 {
            return Err(format!(
                "intent {:?} was already used for a different operation or arguments; nothing was executed. Use a new intent id for a new action.",
                record.intent_id
            ));
        }
        match record.state {
            ActionState::Confirmed | ActionState::Rejected => Ok(replay(&record)),
            ActionState::Pending | ActionState::NeedsVerification => {
                self.query_and_update(connector, record, &path)
            }
        }
    }

    fn query_and_update(
        &self,
        connector: &dyn VerifiableConnector,
        mut record: ActionRecord,
        path: &Path,
    ) -> std::result::Result<ActionResult, String> {
        let intent_id = record.intent_id.clone();
        match connector.query(&intent_id) {
            QueryOutcome::Completed(value) => {
                record.state = ActionState::Confirmed;
                record.output = Some(value.clone());
                record.detail.clear();
                if let Err(err) = write_record(path, &record) {
                    return Ok(ActionResult {
                        status: ActionState::NeedsVerification,
                        intent_id,
                        executed: false,
                        queried: true,
                        output: None,
                        detail: format!(
                            "query confirmed the action, but its receipt could not be stored ({err}); resume again to query only"
                        ),
                    });
                }
                Ok(ActionResult {
                    status: ActionState::Confirmed,
                    intent_id,
                    executed: false,
                    queried: true,
                    output: Some(value),
                    detail: "query confirmed the action; execute was not called".to_string(),
                })
            }
            QueryOutcome::Rejected(reason) => {
                record.state = ActionState::Rejected;
                record.detail = reason.clone();
                if let Err(err) = write_record(path, &record) {
                    return Ok(ActionResult {
                        status: ActionState::NeedsVerification,
                        intent_id,
                        executed: false,
                        queried: true,
                        output: None,
                        detail: format!(
                            "query reported rejection ({reason}), but its receipt could not be stored ({err}); resume again to query only"
                        ),
                    });
                }
                Ok(ActionResult {
                    status: ActionState::Rejected,
                    intent_id,
                    executed: false,
                    queried: true,
                    output: None,
                    detail: reason,
                })
            }
            QueryOutcome::Pending => self.keep_unverified(
                record,
                path,
                "query reports the intent is still pending; it was not executed again",
            ),
            QueryOutcome::NotFound => self.keep_unverified(
                record,
                path,
                "query reports no evidence of the intent; this does not prove it did not happen, so it was not executed again. Use a new intent id only for a new action.",
            ),
            QueryOutcome::Unknown(reason) => self.keep_unverified(
                record,
                path,
                &format!(
                    "query could not determine the outcome ({reason}); it was not executed again"
                ),
            ),
        }
    }

    fn keep_unverified(
        &self,
        mut record: ActionRecord,
        path: &Path,
        detail: &str,
    ) -> std::result::Result<ActionResult, String> {
        let intent_id = record.intent_id.clone();
        record.state = ActionState::NeedsVerification;
        record.detail = detail.to_string();
        // A failed status update does not change the answer: the intent is
        // still unverified, and the original pending claim keeps it safe.
        let save_error = write_record(path, &record).err();
        let detail = match save_error {
            Some(err) => format!("{detail}; receipt update failed: {err}"),
            None => detail.to_string(),
        };
        Ok(ActionResult {
            status: ActionState::NeedsVerification,
            intent_id,
            executed: false,
            queried: true,
            output: None,
            detail,
        })
    }
}

fn replay(record: &ActionRecord) -> ActionResult {
    let detail = match record.state {
        ActionState::Confirmed => {
            "receipt already confirmed the action; replayed without executing or querying"
                .to_string()
        }
        ActionState::Rejected => {
            if record.detail.is_empty() {
                "receipt already recorded a rejection; replayed without executing".to_string()
            } else {
                format!(
                    "receipt already recorded a rejection ({}); replayed without executing",
                    record.detail
                )
            }
        }
        ActionState::Pending | ActionState::NeedsVerification => String::new(),
    };
    ActionResult {
        status: record.state,
        intent_id: record.intent_id.clone(),
        executed: false,
        queried: false,
        output: record.output.clone(),
        detail,
    }
}

fn read_record(path: &Path) -> std::result::Result<Option<ActionRecord>, String> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("read {}: {err}", path.display())),
    };
    let record: ActionRecord = serde_json::from_slice(&bytes).map_err(|err| {
        format!(
            "action receipt {} is unreadable ({err}); refusing to execute or guess",
            path.display()
        )
    })?;
    if record.version != VERSION {
        return Err(format!(
            "action receipt {} uses version {}, this build knows {VERSION}; refusing to execute or guess",
            path.display(),
            record.version
        ));
    }
    Ok(Some(record))
}

fn write_record(path: &Path, record: &ActionRecord) -> std::result::Result<(), String> {
    let body = serde_json::to_vec_pretty(record).map_err(|err| format!("encode action: {err}"))?;
    let temporary = path.with_extension("tmp");
    let mut file = fs::File::create(&temporary)
        .map_err(|err| format!("create {}: {err}", temporary.display()))?;
    if let Err(err) = file.write_all(&body).and_then(|_| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&temporary);
        return Err(format!("write {}: {err}", temporary.display()));
    }
    drop(file);
    if let Err(err) = fs::rename(&temporary, path) {
        let _ = fs::remove_file(&temporary);
        return Err(format!("publish {}: {err}", path.display()));
    }
    Ok(())
}

fn arguments_digest(arguments: &Value) -> std::result::Result<String, String> {
    let encoded = serde_json::to_vec(arguments)
        .map_err(|err| format!("encode arguments for intent receipt: {err}"))?;
    Ok(sha256_hex(&encoded))
}

fn validate_intent(
    workspace: &str,
    intent_id: &str,
    operation: &str,
) -> std::result::Result<(), String> {
    if workspace.trim().is_empty() {
        return Err("external action needs a non-empty workspace".to_string());
    }
    if !valid_intent(intent_id) {
        return Err(
            "intentId must be 1-128 characters from letters, digits, '.', '_', ':' or '-'."
                .to_string(),
        );
    }
    if operation.trim().is_empty() {
        return Err("external action needs a non-empty operation".to_string());
    }
    Ok(())
}

pub fn valid_intent(intent_id: &str) -> bool {
    !intent_id.is_empty()
        && intent_id.len() <= 128
        && intent_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'))
}

/// Group counts by state, used by callers that report pending work at startup.
pub fn summarize(results: &[ActionResult]) -> BTreeMap<&'static str, usize> {
    let mut counts = BTreeMap::new();
    for result in results {
        *counts.entry(result.status.as_str()).or_insert(0) += 1;
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Mutex;

    use serde_json::json;

    fn scratch(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "agent-external-action-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock after epoch")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    struct MockConnector {
        accepted: Mutex<BTreeMap<String, String>>,
        lost_next: AtomicBool,
        execute_calls: AtomicUsize,
        query_calls: AtomicUsize,
        query_mode: Mutex<String>,
    }

    impl MockConnector {
        fn new() -> Self {
            Self {
                accepted: Mutex::new(BTreeMap::new()),
                lost_next: AtomicBool::new(false),
                execute_calls: AtomicUsize::new(0),
                query_calls: AtomicUsize::new(0),
                query_mode: Mutex::new("normal".to_string()),
            }
        }
    }

    impl VerifiableConnector for MockConnector {
        fn execute(&self, intent_id: &str, operation: &str, arguments: &Value) -> ExecuteOutcome {
            self.execute_calls.fetch_add(1, Ordering::Relaxed);
            if operation == "reject" {
                return ExecuteOutcome::Rejected("policy rejected the action".to_string());
            }
            let value = json!({ "operation": operation, "arguments": arguments });
            self.accepted
                .lock()
                .expect("accepted")
                .insert(intent_id.to_string(), value.to_string());
            if self.lost_next.swap(false, Ordering::Relaxed) {
                ExecuteOutcome::OutcomeUnknown(
                    "the service accepted the request but the reply was lost".to_string(),
                )
            } else {
                ExecuteOutcome::Completed(value)
            }
        }

        fn query(&self, intent_id: &str) -> QueryOutcome {
            self.query_calls.fetch_add(1, Ordering::Relaxed);
            let mode = self.query_mode.lock().expect("query mode").clone();
            match mode.as_str() {
                "pending" => return QueryOutcome::Pending,
                "not-found" => return QueryOutcome::NotFound,
                "unknown" => return QueryOutcome::Unknown("connection refused".to_string()),
                _ => {}
            }
            match self.accepted.lock().expect("accepted").get(intent_id) {
                Some(value) => QueryOutcome::Completed(
                    serde_json::from_str(value).expect("stored mock value is valid JSON"),
                ),
                None => QueryOutcome::Pending,
            }
        }
    }

    #[test]
    fn accepted_with_lost_reply_is_only_queried_after_restart() {
        let dir = scratch("lost-reply");
        let actions = ExternalActions::new(dir.join("actions"));
        let connector = MockConnector::new();
        connector.lost_next.store(true, Ordering::Relaxed);
        let args = json!({"to": "a@example.test", "amount": 10});

        let first = actions
            .perform(&connector, "/w", "intent-1", "transfer", &args)
            .expect("perform");
        assert_eq!(first.status, ActionState::NeedsVerification);
        assert!(first.executed);
        assert!(!first.queried);
        assert_eq!(connector.execute_calls.load(Ordering::Relaxed), 1);
        assert_eq!(connector.query_calls.load(Ordering::Relaxed), 0);

        // Simulate a host restart: reopen the store before recovery.
        let reopened = ExternalActions::new(dir.join("actions"));
        let resumed = reopened
            .resume(&connector, "/w", "intent-1")
            .expect("resume queries");
        assert_eq!(resumed.status, ActionState::Confirmed);
        assert!(!resumed.executed);
        assert!(resumed.queried);
        assert_eq!(
            resumed.output,
            Some(json!({"operation": "transfer", "arguments": args.clone()}))
        );
        assert_eq!(connector.execute_calls.load(Ordering::Relaxed), 1);
        assert_eq!(connector.query_calls.load(Ordering::Relaxed), 1);

        // A repeated perform under the same intent replays confirmed evidence
        // without executing or querying again.
        let replay = reopened
            .perform(&connector, "/w", "intent-1", "transfer", &args)
            .expect("replay");
        assert_eq!(replay.status, ActionState::Confirmed);
        assert!(!replay.executed && !replay.queried);
        assert_eq!(connector.execute_calls.load(Ordering::Relaxed), 1);
        assert_eq!(connector.query_calls.load(Ordering::Relaxed), 1);

        // An explicit new intent is a new action and may execute again.
        let second = reopened
            .perform(&connector, "/w", "intent-2", "transfer", &args)
            .expect("new intent");
        assert_eq!(second.status, ActionState::Confirmed);
        assert!(second.executed);
        assert_eq!(connector.execute_calls.load(Ordering::Relaxed), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pending_or_unreadable_query_never_reexecutes_same_intent() {
        let dir = scratch("pending");
        let actions = ExternalActions::new(dir.join("actions"));
        let connector = MockConnector::new();
        connector.lost_next.store(true, Ordering::Relaxed);
        let args = json!({"op": "charge"});
        let first = actions
            .perform(&connector, "/w", "intent-p", "pay", &args)
            .expect("perform");
        assert_eq!(first.status, ActionState::NeedsVerification);

        for mode in ["pending", "not-found", "unknown"] {
            *connector.query_mode.lock().expect("mode") = mode.to_string();
            let result = actions
                .perform(&connector, "/w", "intent-p", "pay", &args)
                .expect("query only");
            assert_eq!(result.status, ActionState::NeedsVerification, "{mode}");
            assert!(!result.executed, "{mode}");
            assert!(result.queried, "{mode}");
            assert_eq!(
                connector.execute_calls.load(Ordering::Relaxed),
                1,
                "{mode}: never execute again"
            );
        }
        assert_eq!(connector.query_calls.load(Ordering::Relaxed), 3);

        *connector.query_mode.lock().expect("mode") = "normal".to_string();
        let recovered = actions
            .resume(&connector, "/w", "intent-p")
            .expect("resume");
        assert_eq!(recovered.status, ActionState::Confirmed);
        assert!(!recovered.executed);
        assert_eq!(connector.execute_calls.load(Ordering::Relaxed), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reusing_an_intent_with_different_arguments_is_refused_without_executing() {
        let dir = scratch("conflict");
        let actions = ExternalActions::new(dir.join("actions"));
        let connector = MockConnector::new();
        let first = actions
            .perform(&connector, "/w", "intent-c", "pay", &json!({"amount": 1}))
            .expect("first");
        assert_eq!(first.status, ActionState::Confirmed);

        let err = actions
            .perform(&connector, "/w", "intent-c", "pay", &json!({"amount": 2}))
            .expect_err("different arguments conflict");
        assert!(err.contains("new intent id"), "{err}");
        assert_eq!(connector.execute_calls.load(Ordering::Relaxed), 1);

        let err = actions
            .perform(
                &connector,
                "/w",
                "intent-c",
                "refund",
                &json!({"amount": 1}),
            )
            .expect_err("different operation conflicts");
        assert!(err.contains("different operation or arguments"), "{err}");
        assert_eq!(connector.execute_calls.load(Ordering::Relaxed), 1);

        let fresh = actions
            .perform(&connector, "/w", "intent-d", "pay", &json!({"amount": 2}))
            .expect("new intent executes");
        assert_eq!(fresh.status, ActionState::Confirmed);
        assert!(fresh.executed);
        assert_eq!(connector.execute_calls.load(Ordering::Relaxed), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn explicit_rejection_is_replayed_and_retry_needs_a_new_intent() {
        let dir = scratch("rejected");
        let actions = ExternalActions::new(dir.join("actions"));
        let connector = MockConnector::new();
        let rejected = actions
            .perform(&connector, "/w", "intent-r", "reject", &json!({}))
            .expect("perform");
        assert_eq!(rejected.status, ActionState::Rejected);
        assert!(rejected.executed);

        let replay = actions
            .perform(&connector, "/w", "intent-r", "reject", &json!({}))
            .expect("replay");
        assert_eq!(replay.status, ActionState::Rejected);
        assert!(!replay.executed && !replay.queried);
        assert_eq!(connector.execute_calls.load(Ordering::Relaxed), 1);

        let retry = actions
            .perform(&connector, "/w", "intent-r2", "pay", &json!({"amount": 3}))
            .expect("new intent");
        assert_eq!(retry.status, ActionState::Confirmed);
        assert_eq!(connector.execute_calls.load(Ordering::Relaxed), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_receipt_and_claim_failure_do_not_execute() {
        let dir = scratch("corrupt");
        let actions = ExternalActions::new(dir.join("actions"));
        let connector = MockConnector::new();
        let path = actions.path("/w", "intent-x");
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(&path, b"{not json").expect("write corrupt");
        let err = actions
            .perform(&connector, "/w", "intent-x", "pay", &json!({}))
            .expect_err("corrupt receipt refuses");
        assert!(err.contains("unreadable"), "{err}");
        assert_eq!(connector.execute_calls.load(Ordering::Relaxed), 0);
        let resume_err = actions
            .resume(&connector, "/w", "intent-x")
            .expect_err("resume refuses corrupt");
        assert!(resume_err.contains("unreadable"), "{resume_err}");
        assert_eq!(connector.query_calls.load(Ordering::Relaxed), 0);

        // A root that is a file cannot claim a new intent, so execute is not called.
        let blocked_root = dir.join("not-a-directory");
        fs::write(&blocked_root, b"occupied").expect("write blocker");
        let blocked = ExternalActions::new(blocked_root);
        let err = blocked
            .perform(&connector, "/w", "intent-y", "pay", &json!({}))
            .expect_err("claim path must fail");
        assert!(!err.is_empty());
        assert_eq!(connector.execute_calls.load(Ordering::Relaxed), 0);
        let _ = fs::remove_file(dir.join("not-a-directory"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_intent_and_unrecorded_resume_are_refused() {
        let dir = scratch("invalid");
        let actions = ExternalActions::new(dir.join("actions"));
        let connector = MockConnector::new();
        let err = actions
            .perform(&connector, "/w", "bad intent", "pay", &json!({}))
            .expect_err("invalid intent");
        assert!(err.contains("intentId"), "{err}");
        let err = actions
            .perform(&connector, "/w", "intent-ok", "", &json!({}))
            .expect_err("empty operation");
        assert!(err.contains("operation"), "{err}");
        let err = actions
            .resume(&connector, "/w", "never-recorded")
            .expect_err("resume unknown");
        assert!(err.contains("no recorded intent"), "{err}");
        assert_eq!(connector.execute_calls.load(Ordering::Relaxed), 0);
        assert_eq!(connector.query_calls.load(Ordering::Relaxed), 0);
        let _ = fs::remove_dir_all(&dir);
    }
}
