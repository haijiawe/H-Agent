//! Durable receipts for tool calls that a crash could otherwise repeat.
//!
//! A receipt is not the session log and does not replace it. It covers the one
//! window the log cannot: a process can die after a side effect happened but
//! before `tool/result` was appended. The receipt is written before the effect
//! starts and rewritten after it finishes.
//!
//! States are deliberately three, not two, because "started but no result" is
//! the one state where guessing is dangerous:
//!
//! - no file: nothing was claimed; the caller may run.
//! - `started`: a process claimed the key and may have run the effect. A retry
//!   must refuse, not run twice.
//! - `done`: the effect finished and its result is recorded; a retry returns
//!   that result instead of running again.
//!
//! The key is scoped by tool, workspace, command digest and execution scope, so
//! reusing a key for a different command is a conflict, never a replay.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use h_agent_core::sha256_hex;
use h_agent_llm::ToolSpec;
use serde::{Deserialize, Serialize};

use crate::contract::{Call, Result as ToolResult, Tool, ERR_BAD_ARGS};

const VERSION: u32 = 1;
/// A receipt older than this is not evidence a live retry can rely on. Keeping
/// it forever would make the store grow with every command a workspace ever ran.
const RETENTION: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// A per-session ceiling for callers that run thousands of keyed calls. Only
/// finished receipts are removed for this bound; a `started` claim is never
/// discarded just because the store is busy.
const MAX_PER_SESSION: usize = 2048;

/// A retry found a claim whose effect may or may not have happened.
pub const CODE_AMBIGUOUS: &str = "idempotency_ambiguous";
/// The same key was already used for a different command or scope.
pub const CODE_CONFLICT: &str = "idempotency_conflict";
/// The receipt could not be written; the effect is not known to be replay-safe.
pub const CODE_FAILED: &str = "idempotency_receipt_failed";
/// A key was supplied where this turn has no receipt store.
pub const CODE_UNAVAILABLE: &str = "idempotency_unavailable";

/// What the store found for one key.
pub enum Lookup {
    /// The caller now owns the key and must run the effect, then [`Claim::finish`].
    Fresh(Claim),
    /// The effect already finished; return this result instead of running again.
    Finished(ToolResult),
    /// A claim exists but no result was recorded. Nothing may run under this key.
    Ambiguous,
    /// The key belongs to a different command or execution scope.
    Conflict,
    /// The receipt is unreadable or from a version this build does not know.
    Unreadable(String),
}

/// A claimed key. Dropping it without finishing leaves `started` behind, which
/// is what a crash leaves too: the next call must treat the outcome as unknown.
pub struct Claim {
    path: PathBuf,
    workspace: String,
    scope: String,
    command: String,
}

#[derive(Serialize, Deserialize)]
struct ReceiptFile {
    version: u32,
    state: String,
    workspace: String,
    scope: String,
    command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    result: Option<ToolResult>,
}

/// The receipt directory for one tool. The caller chooses the root under the
/// data dir; every workspace and key becomes a hash, never a path segment.
#[derive(Clone)]
pub struct Receipts {
    root: PathBuf,
}

impl Receipts {
    pub fn new(root: PathBuf) -> Self {
        let receipts = Self { root };
        receipts.prune();
        receipts
    }

    /// Scope the store to one session so a key in one conversation cannot
    /// replay a result from another.
    pub fn for_session(root: PathBuf, session: &str) -> Self {
        Self::new(root.join(sha256_hex(session.as_bytes())))
    }

    /// Best-effort retention. This runs when a store is opened, not on every
    /// call, because the store is built once per session. A failure to delete
    /// is ignored: cleanup is a convenience, not a precondition for a tool.
    ///
    /// Unknown or unreadable files are never removed. Only a receipt this build
    /// can parse is ours to delete.
    fn prune(&self) {
        let Ok(workspaces) = fs::read_dir(&self.root) else {
            return;
        };
        let now = SystemTime::now();
        let mut files = Vec::new();
        for workspace in workspaces.flatten() {
            if !workspace
                .file_type()
                .map(|kind| kind.is_dir())
                .unwrap_or(false)
            {
                continue;
            }
            let Ok(entries) = fs::read_dir(workspace.path()) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                    continue;
                }
                let Ok(metadata) = entry.metadata() else {
                    continue;
                };
                if !metadata.is_file() {
                    continue;
                }
                let Ok(modified) = metadata.modified() else {
                    continue;
                };
                files.push((path, modified));
            }
        }
        files.sort_by_key(|(_, modified)| *modified);
        let mut kept = 0usize;
        for (path, modified) in files {
            let old = now
                .duration_since(modified)
                .map(|age| age > RETENTION)
                .unwrap_or(false);
            let over = kept >= MAX_PER_SESSION;
            if !old && !over {
                kept += 1;
                continue;
            }
            let Some(state) = receipt_state(&path) else {
                kept += 1;
                continue;
            };
            // A busy store may only evict finished work. `started` means an
            // effect may be in flight, so only age can retire it.
            if !old && state != "done" {
                kept += 1;
                continue;
            }
            if fs::remove_file(&path).is_err() {
                kept += 1;
            }
        }
    }

    /// Claim `key`, or report what a previous holder left behind.
    pub fn begin(
        &self,
        workspace: &str,
        key: &str,
        scope: &str,
        command: &str,
    ) -> std::result::Result<Lookup, String> {
        let command = sha256_hex(command.as_bytes());
        let path = self.path(workspace, key);
        let directory = path
            .parent()
            .ok_or_else(|| format!("receipt path has no parent: {}", path.display()))?;
        fs::create_dir_all(directory)
            .map_err(|err| format!("create {}: {err}", directory.display()))?;

        let claim = ReceiptFile {
            version: VERSION,
            state: "started".to_string(),
            workspace: workspace.to_string(),
            scope: scope.to_string(),
            command: command.clone(),
            result: None,
        };
        let body =
            serde_json::to_vec_pretty(&claim).map_err(|err| format!("encode receipt: {err}"))?;

        // Two attempts cover the one race this needs: another process may claim
        // between our failed `create_new` and the `read` that explains it.
        for _ in 0..2 {
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    if let Err(err) = file.write_all(&body).and_then(|_| file.sync_all()) {
                        drop(file);
                        let _ = fs::remove_file(&path);
                        return Err(format!("write {}: {err}", path.display()));
                    }
                    return Ok(Lookup::Fresh(Claim {
                        path,
                        workspace: workspace.to_string(),
                        scope: scope.to_string(),
                        command,
                    }));
                }
                Err(err) if err.kind() == ErrorKind::AlreadyExists => match fs::read(&path) {
                    Ok(bytes) => return Ok(classify(&bytes, workspace, scope, &command)),
                    Err(err) if err.kind() == ErrorKind::NotFound => continue,
                    Err(err) => return Err(format!("read {}: {err}", path.display())),
                },
                Err(err) => return Err(format!("claim {}: {err}", path.display())),
            }
        }
        Err(format!(
            "claim {}: the receipt appeared and disappeared twice",
            path.display()
        ))
    }

    fn path(&self, workspace: &str, key: &str) -> PathBuf {
        self.root
            .join(sha256_hex(workspace.as_bytes()))
            .join(format!("{}.json", sha256_hex(key.as_bytes())))
    }
}

impl Claim {
    /// Finish a receipt and fold the "could not record" consequence into the
    /// tool result in one place: mark the result failed, keep the existing
    /// output, and tell the caller not to retry the key.
    pub fn finish_tool(self, mut result: ToolResult, outcome: &str, remedy: &str) -> ToolResult {
        match self.finish(&result) {
            Ok(()) => {
                result
                    .meta
                    .insert("idempotentReplay".into(), serde_json::json!(false));
                result
            }
            Err(err) => {
                result.output = format!(
                    "{}\n\n[idempotency] {outcome}, but its receipt could not be recorded: {err}. Do not retry this key: the effect may have happened and the receipt cannot prove it. {remedy}",
                    result.output
                );
                result.is_error = true;
                result.code = CODE_FAILED.to_string();
                result
                    .meta
                    .insert("idempotencyReceiptFailed".into(), serde_json::json!(true));
                result
            }
        }
    }

    /// Record the result and make the key replayable. A failure here leaves the
    /// `started` claim in place on purpose: the caller must not pretend the
    /// effect is now safe to repeat.
    pub fn finish(self, result: &ToolResult) -> std::result::Result<(), String> {
        let done = ReceiptFile {
            version: VERSION,
            state: "done".to_string(),
            workspace: self.workspace,
            scope: self.scope,
            command: self.command,
            result: Some(result.clone()),
        };
        let body =
            serde_json::to_vec_pretty(&done).map_err(|err| format!("encode receipt: {err}"))?;
        let temporary = self.path.with_extension("tmp");
        let mut file = fs::File::create(&temporary)
            .map_err(|err| format!("create {}: {err}", temporary.display()))?;
        if let Err(err) = file.write_all(&body).and_then(|_| file.sync_all()) {
            drop(file);
            let _ = fs::remove_file(&temporary);
            return Err(format!("write {}: {err}", temporary.display()));
        }
        drop(file);
        if let Err(err) = fs::rename(&temporary, &self.path) {
            let _ = fs::remove_file(&temporary);
            return Err(format!("publish {}: {err}", self.path.display()));
        }
        Ok(())
    }
}

fn receipt_state(path: &Path) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    let file: ReceiptFile = serde_json::from_slice(&bytes).ok()?;
    if file.version != VERSION {
        return None;
    }
    matches!(file.state.as_str(), "started" | "done").then_some(file.state)
}

fn classify(bytes: &[u8], workspace: &str, scope: &str, command: &str) -> Lookup {
    let file: ReceiptFile = match serde_json::from_slice(bytes) {
        Ok(file) => file,
        Err(err) => return Lookup::Unreadable(format!("receipt is not valid JSON: {err}")),
    };
    if file.version != VERSION {
        return Lookup::Unreadable(format!(
            "receipt uses version {}, this build knows {VERSION}",
            file.version
        ));
    }
    if file.workspace != workspace || file.scope != scope || file.command != command {
        return Lookup::Conflict;
    }
    match file.state.as_str() {
        "started" => Lookup::Ambiguous,
        "done" => match file.result {
            Some(result) => Lookup::Finished(result),
            None => Lookup::Unreadable("a done receipt carries no result".to_string()),
        },
        other => Lookup::Unreadable(format!("unknown receipt state {other:?}")),
    }
}

/// Add the optional `idempotencyKey` property to a tool's JSON schema when
/// that tool has a receipt store in this turn. Without a store the property is
/// omitted so the model is not offered a key the call would reject.
pub fn with_key_property(mut schema: serde_json::Value, receipts: bool) -> serde_json::Value {
    if receipts {
        if let Some(properties) = schema
            .get_mut("properties")
            .and_then(|value| value.as_object_mut())
        {
            properties.insert(
                "idempotencyKey".into(),
                serde_json::json!({
                    "type": "string",
                    "description": "Optional call key: an identical retry replays the recorded result instead of running twice; reuse with a different request is refused."
                }),
            );
        }
    }
    schema
}

/// Wrap a tool whose calls leave this process or invoke an external provider
/// with the same idempotency contract used by built-in mutation tools.
///
/// The wrapper advertises `idempotencyKey` only when a receipt store exists,
/// validates and strips the key before delegating, replays finished receipts
/// with `meta.idempotentReplay = true`, and refuses an ambiguous or conflicting
/// key without running the inner tool.
pub struct IdempotentTool<T> {
    inner: T,
    receipts: Option<Receipts>,
    scope_prefix: String,
    remedy: String,
    name: String,
    spec: ToolSpec,
}

impl<T: Tool> IdempotentTool<T> {
    pub fn new(
        inner: T,
        receipts: Option<Receipts>,
        scope_prefix: impl Into<String>,
        remedy: impl Into<String>,
    ) -> Self {
        let mut spec = inner.spec();
        let name = spec.name.clone();
        if receipts.is_some() {
            if let Some(object) = spec.schema.as_object_mut() {
                object
                    .entry("properties")
                    .or_insert_with(|| serde_json::json!({}));
            }
            spec.schema = with_key_property(spec.schema, true);
        }
        Self {
            inner,
            receipts,
            scope_prefix: scope_prefix.into(),
            remedy: remedy.into(),
            name,
            spec,
        }
    }
}

impl<T: Tool> Tool for IdempotentTool<T> {
    fn spec(&self) -> ToolSpec {
        self.spec.clone()
    }

    fn call(&self, call: Call) -> ToolResult {
        let key = match call.args.get("idempotencyKey") {
            None => "",
            Some(serde_json::Value::String(value)) => value.trim(),
            Some(_) => {
                return ToolResult::error(
                    ERR_BAD_ARGS,
                    format!("{}: idempotencyKey must be a string.", self.name),
                );
            }
        };
        let mut inner_call = call.clone();
        if let Some(object) = inner_call.args.as_object_mut() {
            object.remove("idempotencyKey");
        }
        if key.is_empty() {
            return self.inner.call(inner_call);
        }
        let Some(receipts) = self.receipts.as_ref() else {
            return ToolResult::error(
                CODE_UNAVAILABLE,
                format!(
                    "{}: idempotencyKey is not available in this turn: no receipt store is configured. Run without a key, or use a turn that has a data directory.",
                    self.name
                ),
            );
        };
        if !valid_key(key) {
            return ToolResult::error(
                ERR_BAD_ARGS,
                format!(
                    "{}: idempotencyKey must be 1-128 characters from letters, digits, '.', '_', ':' or '-'.",
                    self.name
                ),
            );
        }
        let workspace_key = if call.workspace.trim().is_empty() {
            "."
        } else {
            call.workspace.as_str()
        };
        let command = inner_call.args.to_string();
        let scope = format!("{}:{}", self.scope_prefix, call.approved_escalation);
        match receipts.begin(workspace_key, key, &scope, &command) {
            Ok(Lookup::Fresh(claim)) => {
                let result = self.inner.call(inner_call);
                claim.finish_tool(result, &format!("{} finished", self.name), &self.remedy)
            }
            Ok(Lookup::Finished(mut result)) => {
                result
                    .meta
                    .insert("idempotentReplay".into(), serde_json::json!(true));
                result
            }
            Ok(Lookup::Ambiguous) => ToolResult::error(
                CODE_AMBIGUOUS,
                format!(
                    "{}: this idempotencyKey was claimed but no result was recorded; the effect may have happened. Inspect the external state before doing anything else. Nothing ran now. Use a new key only if you intend to repeat it.",
                    self.name
                ),
            ),
            Ok(Lookup::Conflict) => ToolResult::error(
                CODE_CONFLICT,
                format!(
                    "{}: this idempotencyKey was already used for a different request. Nothing ran now. Use a different key for this action.",
                    self.name
                ),
            ),
            Ok(Lookup::Unreadable(reason)) => ToolResult::error(
                CODE_AMBIGUOUS,
                format!(
                    "{}: the receipt for this idempotencyKey cannot be read ({reason}); the previous outcome is unknown and nothing ran now. Inspect the external state instead of guessing.",
                    self.name
                ),
            ),
            Err(err) => ToolResult::error(
                CODE_AMBIGUOUS,
                format!(
                    "{}: could not claim idempotencyKey: {err}. Nothing ran now.",
                    self.name
                ),
            ),
        }
    }

    fn parallel_safe(&self) -> bool {
        self.inner.parallel_safe()
    }

    fn untrusted(&self) -> bool {
        self.inner.untrusted()
    }

    fn timeout(&self) -> Option<Duration> {
        self.inner.timeout()
    }
}

/// A key is one path-safe token. The file name is a hash anyway; bounding the
/// syntax keeps error messages and logs from carrying newlines or huge values.
pub fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 128
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'))
}

/// Validate the shared idempotency preamble for fs write/edit tools and return
/// the receipt store that owns the key. `root` names the workspace in the
/// empty-path error; `old` is the edit match text (absent for writes).
pub(crate) fn validate_write_edit<'a>(
    tool: &str,
    idempotency_key: &str,
    receipts: Option<&'a Receipts>,
    path: &str,
    root: &str,
    old: Option<&str>,
) -> std::result::Result<&'a Receipts, ToolResult> {
    let Some(receipts) = receipts else {
        return Err(ToolResult::error(
            CODE_UNAVAILABLE,
            format!(
                "{tool}: idempotencyKey is not available in this turn: no receipt store is configured. Run without a key, or use a turn that has a data directory."
            ),
        ));
    };
    if !valid_key(idempotency_key) {
        return Err(ToolResult::error(
            crate::contract::ERR_BAD_ARGS,
            format!(
                "{tool}: idempotencyKey must be 1-128 characters from letters, digits, '.', '_', ':' or '-'."
            ),
        ));
    }
    if path.is_empty() {
        return Err(ToolResult::error(
            crate::contract::ERR_BAD_ARGS,
            format!("{tool}: path is required (a path relative to the {root})"),
        ));
    }
    if old == Some("") {
        return Err(ToolResult::error(
            crate::contract::ERR_BAD_ARGS,
            "fs_edit: old is empty; nothing to match. Use fs_write to create or replace a whole file.",
        ));
    }
    Ok(receipts)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "agent-receipt-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock after epoch")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn a_finished_receipt_replays_instead_of_running_again() {
        let dir = scratch("replay");
        let receipts = Receipts::new(dir.join("shell"));
        let first = receipts
            .begin(
                "/w",
                "build-1",
                "local:workspace-write:120000",
                "go build ./...",
            )
            .expect("begin");
        let claim = match first {
            Lookup::Fresh(claim) => claim,
            _ => panic!("a new key must be fresh"),
        };
        claim
            .finish(&ToolResult::ok("built\n"))
            .expect("finish receipt");

        let second = receipts
            .begin(
                "/w",
                "build-1",
                "local:workspace-write:120000",
                "go build ./...",
            )
            .expect("second begin");
        match second {
            Lookup::Finished(result) => {
                assert_eq!(result.output, "built\n");
                assert!(result.is_ok());
            }
            _ => panic!("a finished key must replay"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_started_receipt_without_a_result_is_ambiguous() {
        let dir = scratch("ambiguous");
        let receipts = Receipts::new(dir.join("shell"));
        assert!(matches!(
            receipts
                .begin("/w", "deploy-1", "local:full-access:120000", "deploy")
                .expect("begin"),
            Lookup::Fresh(_)
        ));
        // Dropping the claim is the crash shape: `started` remains on disk.
        assert!(matches!(
            receipts
                .begin("/w", "deploy-1", "local:full-access:120000", "deploy")
                .expect("second begin"),
            Lookup::Ambiguous
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_same_key_for_another_command_is_a_conflict() {
        let dir = scratch("conflict");
        let receipts = Receipts::new(dir.join("shell"));
        let _claim = match receipts
            .begin("/w", "once", "local:none:120000", "first")
            .expect("begin")
        {
            Lookup::Fresh(claim) => claim,
            _ => panic!("fresh"),
        };
        assert!(matches!(
            receipts
                .begin("/w", "once", "local:none:120000", "second")
                .expect("second begin"),
            Lookup::Conflict
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn different_workspaces_do_not_share_a_key() {
        let dir = scratch("workspace");
        let receipts = Receipts::new(dir.join("shell"));
        let claim = match receipts
            .begin("/a", "build", "local:none:120000", "make")
            .expect("begin")
        {
            Lookup::Fresh(claim) => claim,
            _ => panic!("fresh"),
        };
        claim.finish(&ToolResult::ok("a")).expect("finish");
        assert!(matches!(
            receipts
                .begin("/b", "build", "local:none:120000", "make")
                .expect("other workspace"),
            Lookup::Fresh(_)
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_corrupt_receipt_fails_closed() {
        let dir = scratch("corrupt");
        let receipts = Receipts::new(dir.join("shell"));
        let path = receipts.path("/w", "broken");
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        std::fs::write(&path, b"{not json").expect("write corrupt");
        assert!(matches!(
            receipts
                .begin("/w", "broken", "local:none:120000", "work")
                .expect("begin"),
            Lookup::Unreadable(_)
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keys_are_bounded_to_plain_ascii() {
        assert!(valid_key("build-1"));
        assert!(valid_key("a:b_c.d-1"));
        assert!(!valid_key(""));
        assert!(!valid_key("two words"));
        assert!(!valid_key("line\nbreak"));
        assert!(!valid_key(&"a".repeat(129)));
    }

    #[test]
    fn an_expired_receipt_is_removed_when_the_store_is_reopened() {
        let dir = scratch("prune-old");
        let root = dir.join("shell");
        let receipts = Receipts::new(root.clone());
        let claim = match receipts
            .begin("/w", "old-key", "local:none:120000", "make")
            .expect("begin")
        {
            Lookup::Fresh(claim) => claim,
            _ => panic!("fresh"),
        };
        claim.finish(&ToolResult::ok("built\n")).expect("finish");
        let path = receipts.path("/w", "old-key");
        assert!(path.exists());
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("open receipt");
        file.set_modified(SystemTime::now() - RETENTION - Duration::from_secs(60))
            .expect("age receipt");
        drop(file);

        let reopened = Receipts::new(root);
        assert!(!path.exists(), "an expired receipt must not survive");
        assert!(matches!(
            reopened
                .begin("/w", "old-key", "local:none:120000", "make")
                .expect("begin after prune"),
            Lookup::Fresh(_)
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_recent_receipt_survives_and_a_foreign_file_is_never_deleted() {
        let dir = scratch("prune-keep");
        let root = dir.join("shell");
        let receipts = Receipts::new(root.clone());
        let claim = match receipts
            .begin("/w", "recent", "local:none:120000", "make")
            .expect("begin")
        {
            Lookup::Fresh(claim) => claim,
            _ => panic!("fresh"),
        };
        claim.finish(&ToolResult::ok("built\n")).expect("finish");
        let recent = receipts.path("/w", "recent");

        let foreign = root.join("workspace").join("foreign.json");
        std::fs::create_dir_all(foreign.parent().expect("parent")).expect("dir");
        std::fs::write(&foreign, b"{not a receipt").expect("write foreign");

        let reopened = Receipts::new(root);
        assert!(recent.exists(), "a recent receipt must survive");
        assert!(foreign.exists(), "an unreadable file is not ours to delete");
        assert!(matches!(
            reopened
                .begin("/w", "recent", "local:none:120000", "make")
                .expect("replay"),
            Lookup::Finished(_)
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct CountingTool {
        runs: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        seen: std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
        spec: ToolSpec,
    }

    impl CountingTool {
        fn new(name: &str) -> (Self, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
            let runs = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            (
                Self {
                    runs: std::sync::Arc::clone(&runs),
                    seen: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
                    spec: ToolSpec {
                        name: name.to_string(),
                        description: "counts calls".into(),
                        schema: serde_json::json!({"type": "object", "properties": {}}),
                    },
                },
                runs,
            )
        }
    }

    impl Tool for CountingTool {
        fn spec(&self) -> ToolSpec {
            self.spec.clone()
        }

        fn call(&self, call: Call) -> ToolResult {
            self.runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.seen.lock().expect("seen").push(call.args.clone());
            ToolResult::ok(format!("ran with {}", call.args))
        }
    }

    #[test]
    fn idempotent_wrapper_offers_key_only_with_a_store_and_replays_finished_calls() {
        let dir = scratch("wrapper");
        let receipts = Receipts::new(dir.join("external"));
        let (inner, runs) = CountingTool::new("external_call");
        let tool = IdempotentTool::new(
            inner,
            Some(receipts),
            "external:local",
            "Inspect the provider before retrying.",
        );
        assert_eq!(
            tool.spec().schema["properties"]["idempotencyKey"]["type"],
            serde_json::json!("string")
        );

        let args = serde_json::json!({"op": "create", "value": 1, "idempotencyKey": "k-1"});
        let first = tool.call(Call::new("c1", "external_call", args.clone(), "/w"));
        assert!(!first.is_error, "{}", first.output);
        assert_eq!(
            first.meta.get("idempotentReplay"),
            Some(&serde_json::json!(false))
        );
        assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(
            !first.output.contains("idempotencyKey"),
            "the wrapper must strip the key before forwarding: {}",
            first.output
        );

        let replay = tool.call(Call::new("c2", "external_call", args, "/w"));
        assert!(!replay.is_error, "{}", replay.output);
        assert_eq!(replay.output, first.output);
        assert_eq!(
            replay.meta.get("idempotentReplay"),
            Some(&serde_json::json!(true))
        );
        assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1);

        let conflict = tool.call(Call::new(
            "c3",
            "external_call",
            serde_json::json!({"op": "create", "value": 2, "idempotencyKey": "k-1"}),
            "/w",
        ));
        assert!(conflict.is_error);
        assert_eq!(conflict.code, CODE_CONFLICT);
        assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn idempotent_wrapper_refuses_a_key_without_a_store_and_keeps_schema_clean() {
        let (inner, runs) = CountingTool::new("external_call");
        let tool = IdempotentTool::new(inner, None, "external:local", "Inspect external state.");
        assert!(tool.spec().schema["properties"]
            .get("idempotencyKey")
            .is_none());
        let result = tool.call(Call::new(
            "c1",
            "external_call",
            serde_json::json!({"op": "create", "idempotencyKey": "k-1"}),
            "/w",
        ));
        assert!(result.is_error);
        assert_eq!(result.code, CODE_UNAVAILABLE);
        assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[test]
    fn idempotent_wrapper_treats_an_unfinished_claim_as_ambiguous() {
        let dir = scratch("wrapper-ambiguous");
        let receipts = Receipts::new(dir.join("external"));
        let args = serde_json::json!({"op": "create"});
        let _claim = match receipts
            .begin("/w", "k-1", "external:local:false", &args.to_string())
            .expect("begin")
        {
            Lookup::Fresh(claim) => claim,
            _ => panic!("fresh"),
        };
        let (inner, runs) = CountingTool::new("external_call");
        let tool = IdempotentTool::new(
            inner,
            Some(receipts),
            "external:local",
            "Inspect external state.",
        );
        let mut keyed = args;
        keyed["idempotencyKey"] = serde_json::json!("k-1");
        let result = tool.call(Call::new("c1", "external_call", keyed, "/w"));
        assert!(result.is_error);
        assert_eq!(result.code, CODE_AMBIGUOUS);
        assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
