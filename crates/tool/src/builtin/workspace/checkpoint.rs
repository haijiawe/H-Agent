//! Pre-edit checkpoints: a recovery point for the file tools.
//!
//! The event log already records *that* a tool wrote a path, but it does not
//! carry the bytes that were there before. `fs_write`/`fs_edit`/`fs_apply_patch`
//! call this module before their first write; if a snapshot cannot be made the
//! write is refused rather than becoming an un-undoable change.
//!
//! A snapshot is a directory under `.haijiawe/checkpoints/<id>` with a manifest
//! and one content file per path. It is deliberately outside the event log:
//! bodies can be large, and the log is not a file store. The tool call/result
//! around the snapshot names the id, so a reader can still find it.
//!
//! Limits are deliberate. A snapshot that silently skipped a path would claim
//! more coverage than it has; over-limit input is refused instead.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use haijiawe_core::{new_id, sha256_hex};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::contract::{decode_args, Call as ToolCall, Result as ToolResult, ERR_BAD_ARGS};
use crate::path;
use crate::Tool;

pub const CHECKPOINT_DIR: &str = ".haijiawe/checkpoints";
pub const MAX_FILES: usize = 64;
pub const MAX_FILE_BYTES: u64 = 32 << 20;
pub const MAX_TOTAL_BYTES: u64 = 128 << 20;
pub const KEEP: usize = 64;
pub const MANIFEST_VERSION: u8 = 1;

pub const CHECKPOINT_FAILED: &str = "checkpoint_failed";
pub const CHECKPOINT_TOO_LARGE: &str = "checkpoint_too_large";
pub const CHECKPOINT_DUPLICATE: &str = "checkpoint_duplicate";
pub const CHECKPOINT_OUTSIDE: &str = "checkpoint_outside";
pub const CHECKPOINT_NOT_FOUND: &str = "checkpoint_not_found";
pub const CHECKPOINT_BAD_ID: &str = "checkpoint_bad_id";
pub const CHECKPOINT_BAD_MANIFEST: &str = "checkpoint_bad_manifest";
pub const CHECKPOINT_CORRUPT: &str = "checkpoint_corrupt";
pub const CHECKPOINT_PARTIAL: &str = "checkpoint_partial";

#[derive(Debug, Clone)]
pub struct CheckpointError {
    code: &'static str,
    message: String,
}

impl CheckpointError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    fn io(code: &'static str, context: &str, error: io::Error) -> Self {
        Self::new(code, format!("{context}: {error}"))
    }

    pub fn code(&self) -> &'static str {
        self.code
    }
}

impl std::fmt::Display for CheckpointError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CheckpointError {}

pub type CheckpointResult<T> = std::result::Result<T, CheckpointError>;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointSummary {
    pub id: String,
    pub created_at: i64,
    pub reason: String,
    pub source: String,
    pub files: usize,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    version: u8,
    id: String,
    created_at: i64,
    reason: String,
    source: String,
    files: Vec<FileEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileEntry {
    path: String,
    existed: bool,
    bytes: u64,
    sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mode: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreReport {
    pub restored: Vec<String>,
    pub removed: Vec<String>,
    pub failed: Option<String>,
}

impl RestoreReport {
    fn ok() -> Self {
        Self {
            restored: Vec::new(),
            removed: Vec::new(),
            failed: None,
        }
    }

    pub fn is_partial(&self) -> bool {
        self.failed.is_some()
    }
}

/// A stable, non-empty id for a checkpoint. The id becomes a directory name, so
/// it is checked before every join; a caller cannot pass `..` to `restore`.
pub fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn root(workspace: &str) -> CheckpointResult<PathBuf> {
    if workspace.is_empty() {
        return Err(CheckpointError::new(
            CHECKPOINT_FAILED,
            "workspace is empty; cannot choose a checkpoint directory",
        ));
    }
    path::resolve(workspace, CHECKPOINT_DIR).map_err(|error| {
        if path::is_outside(&error) {
            CheckpointError::new(
                CHECKPOINT_OUTSIDE,
                format!("checkpoint directory is outside the workspace: {error}"),
            )
        } else {
            CheckpointError::new(CHECKPOINT_FAILED, format!("checkpoint directory: {error}"))
        }
    })
}

fn checkpoint_dir(workspace: &str, id: &str) -> CheckpointResult<PathBuf> {
    if !valid_id(id) {
        return Err(CheckpointError::new(
            CHECKPOINT_BAD_ID,
            format!("checkpoint id {id:?} is not 32 hex characters"),
        ));
    }
    Ok(root(workspace)?.join(id))
}

fn manifest_path(dir: &Path) -> PathBuf {
    dir.join("manifest.json")
}

fn read_manifest(dir: &Path) -> CheckpointResult<Manifest> {
    let raw = fs::read_to_string(manifest_path(dir))
        .map_err(|error| CheckpointError::io(CHECKPOINT_BAD_MANIFEST, "read manifest", error))?;
    let manifest: Manifest = serde_json::from_str(&raw).map_err(|error| {
        CheckpointError::new(CHECKPOINT_BAD_MANIFEST, format!("manifest JSON: {error}"))
    })?;
    if manifest.version != MANIFEST_VERSION {
        return Err(CheckpointError::new(
            CHECKPOINT_BAD_MANIFEST,
            format!(
                "unsupported checkpoint manifest version {} (this build reads {MANIFEST_VERSION})",
                manifest.version
            ),
        ));
    }
    let folder = dir
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    if manifest.id != folder {
        return Err(CheckpointError::new(
            CHECKPOINT_BAD_MANIFEST,
            "manifest id does not match its directory",
        ));
    }
    Ok(manifest)
}

fn summary(manifest: &Manifest) -> CheckpointSummary {
    CheckpointSummary {
        id: manifest.id.clone(),
        created_at: manifest.created_at,
        reason: manifest.reason.clone(),
        source: manifest.source.clone(),
        files: manifest.files.len(),
        bytes: manifest.files.iter().map(|file| file.bytes).sum(),
    }
}

fn mode_of(metadata: &fs::Metadata) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Some(metadata.permissions().mode())
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        None
    }
}

/// Capture `paths` as they are now and return the new checkpoint.
///
/// Every path is resolved through the workspace boundary before any directory
/// is created. A missing path is recorded as `existed: false`; restoring it
/// removes a file that was created after this point.
pub fn create(
    workspace: &str,
    paths: &[String],
    reason: &str,
    source: &str,
) -> CheckpointResult<CheckpointSummary> {
    if paths.is_empty() {
        return Err(CheckpointError::new(
            CHECKPOINT_FAILED,
            "a checkpoint needs at least one path",
        ));
    }
    if paths.len() > MAX_FILES {
        return Err(CheckpointError::new(
            CHECKPOINT_TOO_LARGE,
            format!("at most {MAX_FILES} paths may be captured in one checkpoint"),
        ));
    }

    let workspace_path = Path::new(workspace);
    let mut seen = BTreeSet::new();
    let mut entries = Vec::with_capacity(paths.len());
    let mut payloads = Vec::with_capacity(paths.len());
    let mut total = 0u64;

    for raw in paths {
        let absolute = path::resolve(workspace_path, raw).map_err(|error| {
            if path::is_outside(&error) {
                CheckpointError::new(
                    CHECKPOINT_OUTSIDE,
                    format!("path {raw:?} is outside the workspace: {error}"),
                )
            } else {
                CheckpointError::new(CHECKPOINT_FAILED, format!("path {raw:?}: {error}"))
            }
        })?;
        let relative = path::rel(workspace_path, &absolute).ok_or_else(|| {
            CheckpointError::new(
                CHECKPOINT_OUTSIDE,
                format!("path {raw:?} is outside the workspace"),
            )
        })?;
        let key = if cfg!(windows) {
            relative.to_lowercase()
        } else {
            relative.clone()
        };
        if !seen.insert(key) {
            return Err(CheckpointError::new(
                CHECKPOINT_DUPLICATE,
                format!("path {relative:?} appears more than once"),
            ));
        }

        let metadata = match fs::symlink_metadata(&absolute) {
            Ok(metadata) => Some(metadata),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => {
                return Err(CheckpointError::io(
                    CHECKPOINT_FAILED,
                    &format!("stat {relative:?}"),
                    error,
                ))
            }
        };
        if let Some(metadata) = &metadata {
            if metadata.is_dir() {
                return Err(CheckpointError::new(
                    CHECKPOINT_FAILED,
                    format!("{relative:?} is a directory; checkpoints cover files only"),
                ));
            }
            if !metadata.is_file() {
                return Err(CheckpointError::new(
                    CHECKPOINT_FAILED,
                    format!("{relative:?} is not a regular file"),
                ));
            }
            if metadata.len() > MAX_FILE_BYTES {
                return Err(CheckpointError::new(
                    CHECKPOINT_TOO_LARGE,
                    format!(
                        "{relative:?} is {} bytes, above the {} byte checkpoint limit",
                        metadata.len(),
                        MAX_FILE_BYTES
                    ),
                ));
            }
        }

        let (bytes, sha256, payload) = match metadata {
            Some(_) => {
                let payload = fs::read(&absolute).map_err(|error| {
                    CheckpointError::io(
                        CHECKPOINT_FAILED,
                        &format!("read {relative:?} for checkpoint"),
                        error,
                    )
                })?;
                let digest = sha256_hex(&payload);
                (
                    u64::try_from(payload.len()).unwrap_or(u64::MAX),
                    digest,
                    payload,
                )
            }
            None => (0, String::new(), Vec::new()),
        };
        total = total.saturating_add(bytes);
        if total > MAX_TOTAL_BYTES {
            return Err(CheckpointError::new(
                CHECKPOINT_TOO_LARGE,
                format!(
                    "checkpoint would hold {total} bytes, above the {MAX_TOTAL_BYTES} byte limit"
                ),
            ));
        }

        entries.push(FileEntry {
            path: relative,
            existed: metadata.is_some(),
            bytes,
            sha256,
            mode: metadata.as_ref().and_then(mode_of),
        });
        payloads.push(payload);
    }

    let root = root(workspace)?;
    fs::create_dir_all(&root).map_err(|error| {
        CheckpointError::io(CHECKPOINT_FAILED, "create checkpoint directory", error)
    })?;
    let id = new_id().map_err(|error| {
        CheckpointError::new(CHECKPOINT_FAILED, format!("checkpoint id: {error}"))
    })?;
    let temporary = root.join(format!(".tmp-{id}"));
    fs::create_dir(&temporary).map_err(|error| {
        CheckpointError::io(CHECKPOINT_FAILED, "create temporary checkpoint", error)
    })?;

    let result = (|| -> CheckpointResult<()> {
        for (index, bytes) in payloads.iter().enumerate() {
            if entries[index].existed {
                fs::write(temporary.join(format!("{index}.bin")), bytes).map_err(|error| {
                    CheckpointError::io(
                        CHECKPOINT_FAILED,
                        &format!("write snapshot body {index}"),
                        error,
                    )
                })?;
            }
        }
        let manifest = Manifest {
            version: MANIFEST_VERSION,
            id: id.clone(),
            created_at: now_ms(),
            reason: reason.to_string(),
            source: source.to_string(),
            files: entries,
        };
        let json = serde_json::to_vec(&manifest).map_err(|error| {
            CheckpointError::new(CHECKPOINT_FAILED, format!("encode manifest: {error}"))
        })?;
        fs::write(manifest_path(&temporary), json).map_err(|error| {
            CheckpointError::io(CHECKPOINT_FAILED, "write checkpoint manifest", error)
        })?;
        let final_dir = root.join(&id);
        fs::rename(&temporary, &final_dir)
            .map_err(|error| CheckpointError::io(CHECKPOINT_FAILED, "publish checkpoint", error))?;
        Ok(())
    })();

    if let Err(error) = result {
        let _ = fs::remove_dir_all(&temporary);
        return Err(error);
    }

    let manifest = read_manifest(&root.join(&id))?;
    // Retention is best-effort: a snapshot that exists is more useful than a
    // failed write because an old one could not be removed. The new snapshot
    // is already published before this runs.
    let _ = prune(&root, KEEP);
    Ok(summary(&manifest))
}

fn ids_in(root: &Path) -> Vec<String> {
    let mut ids = Vec::new();
    let Ok(entries) = fs::read_dir(root) else {
        return ids;
    };
    for entry in entries.flatten() {
        if !entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if valid_id(&name) && manifest_path(&entry.path()).is_file() {
            ids.push(name);
        }
    }
    ids
}

fn prune(root: &Path, keep: usize) -> io::Result<()> {
    let mut snapshots = Vec::new();
    for id in ids_in(root) {
        let dir = root.join(&id);
        let manifest = match read_manifest(&dir) {
            Ok(manifest) => manifest,
            Err(_) => continue,
        };
        snapshots.push((manifest.created_at, id));
    }
    snapshots.sort_by_key(|(created_at, _)| *created_at);
    while snapshots.len() > keep {
        let (_, id) = snapshots.remove(0);
        let _ = fs::remove_dir_all(root.join(id));
    }
    Ok(())
}

/// The snapshots a tool can list. Invalid or half-written directories are
/// skipped: a reader that has no version cannot safely present them as valid.
pub fn list(workspace: &str) -> CheckpointResult<Vec<CheckpointSummary>> {
    let root = root(workspace)?;
    let mut summaries = Vec::new();
    for id in ids_in(&root) {
        let dir = root.join(&id);
        match read_manifest(&dir) {
            Ok(manifest) => summaries.push(summary(&manifest)),
            Err(_) => continue,
        }
    }
    summaries.sort_by_key(|left| std::cmp::Reverse(left.created_at));
    Ok(summaries)
}

/// Restore all files from a checkpoint.
///
/// Every manifest path and blob is validated before the first write. The write
/// phase is sequential; a later I/O failure returns a report with the files
/// already restored rather than claiming the whole checkpoint is back.
pub fn restore(workspace: &str, id: &str) -> CheckpointResult<RestoreReport> {
    let dir = checkpoint_dir(workspace, id)?;
    if !dir.is_dir() {
        return Err(CheckpointError::new(
            CHECKPOINT_NOT_FOUND,
            format!("no checkpoint {id:?} in this workspace"),
        ));
    }
    let manifest = read_manifest(&dir)?;
    if manifest.files.len() > MAX_FILES {
        return Err(CheckpointError::new(
            CHECKPOINT_BAD_MANIFEST,
            format!(
                "checkpoint lists {} files, above {MAX_FILES}",
                manifest.files.len()
            ),
        ));
    }

    let workspace_path = Path::new(workspace);
    let mut validated = Vec::with_capacity(manifest.files.len());
    for (index, file) in manifest.files.iter().enumerate() {
        if Path::new(&file.path).is_absolute() {
            return Err(CheckpointError::new(
                CHECKPOINT_BAD_MANIFEST,
                format!("checkpoint path {:?} is absolute", file.path),
            ));
        }
        let absolute = path::resolve(workspace_path, &file.path).map_err(|error| {
            if path::is_outside(&error) {
                CheckpointError::new(
                    CHECKPOINT_OUTSIDE,
                    format!("checkpoint path {:?} escapes the workspace", file.path),
                )
            } else {
                CheckpointError::new(
                    CHECKPOINT_BAD_MANIFEST,
                    format!("checkpoint path {:?}: {error}", file.path),
                )
            }
        })?;
        if file.existed {
            let body = fs::read(dir.join(format!("{index}.bin"))).map_err(|error| {
                CheckpointError::io(
                    CHECKPOINT_CORRUPT,
                    &format!("read snapshot body {index} for {:?}", file.path),
                    error,
                )
            })?;
            if u64::try_from(body.len()).unwrap_or(u64::MAX) != file.bytes {
                return Err(CheckpointError::new(
                    CHECKPOINT_CORRUPT,
                    format!(
                        "snapshot {:?} length does not match its manifest",
                        file.path
                    ),
                ));
            }
            if sha256_hex(&body) != file.sha256 {
                return Err(CheckpointError::new(
                    CHECKPOINT_CORRUPT,
                    format!(
                        "snapshot {:?} digest does not match its manifest",
                        file.path
                    ),
                ));
            }
            validated.push((file.path.clone(), absolute, Some(body), file.mode));
        } else {
            if file.bytes != 0 || !file.sha256.is_empty() {
                return Err(CheckpointError::new(
                    CHECKPOINT_BAD_MANIFEST,
                    format!("absent path {:?} carries a body", file.path),
                ));
            }
            validated.push((file.path.clone(), absolute, None, None));
        }
    }

    let mut report = RestoreReport::ok();
    for (relative, absolute, body, mode) in validated {
        match body {
            Some(bytes) => {
                if let Some(parent) = absolute.parent() {
                    if let Err(error) = fs::create_dir_all(parent) {
                        report.failed =
                            Some(format!("could not create parent of {relative:?}: {error}"));
                        break;
                    }
                }
                if let Err(error) = fs::write(&absolute, bytes) {
                    report.failed = Some(format!("could not restore {relative:?}: {error}"));
                    break;
                }
                #[cfg(unix)]
                if let Some(mode) = mode {
                    use std::os::unix::fs::PermissionsExt;
                    if let Err(error) =
                        fs::set_permissions(&absolute, fs::Permissions::from_mode(mode))
                    {
                        report.failed = Some(format!(
                            "could not restore permissions on {relative:?}: {error}"
                        ));
                        break;
                    }
                }
                #[cfg(not(unix))]
                let _ = mode;
                report.restored.push(relative);
            }
            None => match fs::symlink_metadata(&absolute) {
                Ok(metadata) if metadata.is_file() || metadata.file_type().is_symlink() => {
                    if let Err(error) = fs::remove_file(&absolute) {
                        report.failed = Some(format!("could not remove {relative:?}: {error}"));
                        break;
                    }
                    report.removed.push(relative);
                }
                Ok(_) => {
                    report.failed = Some(format!(
                        "could not remove {relative:?}: it is not a regular file"
                    ));
                    break;
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => {
                    report.failed = Some(format!("could not inspect {relative:?}: {error}"));
                    break;
                }
            },
        }
    }
    Ok(report)
}

pub fn discard(workspace: &str, id: &str) -> CheckpointResult<()> {
    let dir = checkpoint_dir(workspace, id)?;
    if !dir.is_dir() {
        return Err(CheckpointError::new(
            CHECKPOINT_NOT_FOUND,
            format!("no checkpoint {id:?} in this workspace"),
        ));
    }
    fs::remove_dir_all(&dir).map_err(|error| {
        CheckpointError::io(
            CHECKPOINT_FAILED,
            &format!("remove checkpoint {id:?}"),
            error,
        )
    })
}

/// Snapshot immediately before a file tool changes a path.
///
/// This is intentionally a thin alias over [`create`] so the automatic call and
/// the manual tool share every limit and validation.
pub fn before_write(
    workspace: &str,
    paths: &[String],
    source: &str,
) -> CheckpointResult<CheckpointSummary> {
    create(
        workspace,
        paths,
        &format!("automatic before {source}"),
        source,
    )
}

pub struct CheckpointTool;

#[derive(Debug, Deserialize)]
struct Args {
    action: String,
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default)]
    reason: String,
    #[serde(default)]
    id: String,
}

impl CheckpointTool {
    pub fn new() -> Self {
        Self
    }
}

impl Default for CheckpointTool {
    fn default() -> Self {
        Self::new()
    }
}

fn failure(prefix: &str, error: CheckpointError) -> ToolResult {
    ToolResult::error(error.code, format!("{prefix}: {}", error.message))
}

impl Tool for CheckpointTool {
    fn spec(&self) -> haijiawe_llm::ToolSpec {
        haijiawe_llm::ToolSpec {
            name: "checkpoint".into(),
            description: "Create, list, restore, or discard a pre-edit checkpoint in the workspace. Every fs_write, fs_edit, and fs_apply_patch call creates one automatically. A checkpoint stores the bytes that were on disk before the write, so checkpoint restore {id} puts them back; a path that did not exist is removed on restore. Covers file tools, not arbitrary shell commands. Example: {\"action\":\"list\"} or {\"action\":\"restore\",\"id\":\"...\"}.".into(),
            schema: json!({
                "type":"object",
                "properties":{
                    "action":{"type":"string","enum":["create","list","restore","discard"],"description":"What to do with the checkpoint store."},
                    "paths":{"type":"array","items":{"type":"string"},"maxItems":64,"description":"For create: workspace-relative files to snapshot. At most 64."},
                    "reason":{"type":"string","description":"For create: why this recovery point exists."},
                    "id":{"type":"string","description":"For restore/discard: the 32-hex checkpoint id."}
                },
                "required":["action"],
                "additionalProperties":false
            }),
        }
    }

    fn call(&self, call: ToolCall) -> ToolResult {
        let args: Args = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        match args.action.as_str() {
            "create" => {
                if args.paths.is_empty() {
                    return ToolResult::error(
                        ERR_BAD_ARGS,
                        "checkpoint: create needs a non-empty paths array",
                    );
                }
                let summary = match create(
                    &call.workspace,
                    &args.paths,
                    if args.reason.trim().is_empty() {
                        "manual checkpoint"
                    } else {
                        args.reason.trim()
                    },
                    "manual",
                ) {
                    Ok(summary) => summary,
                    Err(error) => return failure("checkpoint", error),
                };
                ToolResult::ok(format!(
                    "checkpoint {} created: {} file(s), {} byte(s); restore with action=restore",
                    summary.id, summary.files, summary.bytes
                ))
                .with_meta("checkpoint", json!(summary.id))
                .with_meta("files", json!(summary.files))
                .with_meta("bytes", json!(summary.bytes))
            }
            "list" => {
                let summaries = match list(&call.workspace) {
                    Ok(list) => list,
                    Err(error) => return failure("checkpoint", error),
                };
                if summaries.is_empty() {
                    return ToolResult::ok("no checkpoints in this workspace");
                }
                let mut output = format!("{} checkpoint(s):\n", summaries.len());
                for summary in &summaries {
                    output.push_str(&format!(
                        "- {}  {} file(s), {} byte(s), source={}  {}\n",
                        summary.id, summary.files, summary.bytes, summary.source, summary.reason
                    ));
                }
                ToolResult::ok(output).with_meta("count", json!(summaries.len()))
            }
            "restore" => {
                if args.id.trim().is_empty() {
                    return ToolResult::error(ERR_BAD_ARGS, "checkpoint: restore needs an id");
                }
                let report = match restore(&call.workspace, args.id.trim()) {
                    Ok(report) => report,
                    Err(error) => return failure("checkpoint", error),
                };
                if let Some(failure) = &report.failed {
                    return ToolResult::error(
                        CHECKPOINT_PARTIAL,
                        format!(
                            "checkpoint: restore is partial: {failure}; restored {} file(s), removed {} file(s)",
                            report.restored.len(),
                            report.removed.len()
                        ),
                    )
                    .with_meta("restored", json!(report.restored))
                    .with_meta("removed", json!(report.removed))
                    .with_meta("partial", json!(true));
                }
                ToolResult::ok(format!(
                    "checkpoint restored: {} file(s) written, {} absent file(s) removed",
                    report.restored.len(),
                    report.removed.len()
                ))
                .with_meta("restored", json!(report.restored))
                .with_meta("removed", json!(report.removed))
            }
            "discard" => {
                if args.id.trim().is_empty() {
                    return ToolResult::error(ERR_BAD_ARGS, "checkpoint: discard needs an id");
                }
                match discard(&call.workspace, args.id.trim()) {
                    Ok(()) => ToolResult::ok(format!("checkpoint {} discarded", args.id.trim())),
                    Err(error) => failure("checkpoint", error),
                }
            }
            other => ToolResult::error(
                ERR_BAD_ARGS,
                format!(
                    "checkpoint: unknown action {other:?}; use create, list, restore, or discard"
                ),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    fn scratch(name: &str) -> PathBuf {
        let path = std::env::temp_dir()
            .join("haijiawe-checkpoint-test")
            .join(format!(
                "{name}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("scratch");
        path
    }

    fn workspace(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn snapshot_round_trips_and_absent_path_is_removed() {
        let root = scratch("round-trip");
        let ws = workspace(&root);
        fs::write(root.join("existing.txt"), b"before").expect("write");
        let summary = create(
            &ws,
            &["existing.txt".to_string(), "new.txt".to_string()],
            "test",
            "manual",
        )
        .expect("checkpoint");
        assert_eq!(summary.files, 2);
        fs::write(root.join("existing.txt"), b"after").expect("write");
        fs::write(root.join("new.txt"), b"created later").expect("write");
        let report = restore(&ws, &summary.id).expect("restore");
        assert!(report.failed.is_none());
        assert_eq!(
            fs::read(root.join("existing.txt")).expect("read"),
            b"before"
        );
        assert!(!root.join("new.txt").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn corrupt_body_is_refused_before_any_restore_write() {
        let root = scratch("corrupt");
        let ws = workspace(&root);
        fs::write(root.join("a.txt"), b"one").expect("write");
        let summary = create(&ws, &["a.txt".to_string()], "test", "manual").expect("checkpoint");
        fs::write(root.join("a.txt"), b"two").expect("write");
        let body = checkpoint_dir(&ws, &summary.id).expect("dir").join("0.bin");
        fs::write(&body, b"tampered").expect("tamper");
        let error = restore(&ws, &summary.id).expect_err("must refuse");
        assert_eq!(error.code, CHECKPOINT_CORRUPT);
        assert_eq!(fs::read(root.join("a.txt")).expect("read"), b"two");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn manifest_path_escape_is_refused() {
        let root = scratch("escape");
        let ws = workspace(&root);
        fs::write(root.join("a.txt"), b"one").expect("write");
        let summary = create(&ws, &["a.txt".to_string()], "test", "manual").expect("checkpoint");
        let dir = checkpoint_dir(&ws, &summary.id).expect("dir");
        let raw = fs::read_to_string(manifest_path(&dir)).expect("manifest");
        let mut manifest: Manifest = serde_json::from_str(&raw).expect("parse");
        manifest.files[0].path = "../outside.txt".to_string();
        fs::write(
            manifest_path(&dir),
            serde_json::to_vec(&manifest).expect("encode"),
        )
        .expect("write manifest");
        let error = restore(&ws, &summary.id).expect_err("must refuse");
        assert!(matches!(
            error.code,
            CHECKPOINT_OUTSIDE | CHECKPOINT_BAD_MANIFEST
        ));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn too_many_paths_is_refused_before_creating_a_directory() {
        let root = scratch("too-many");
        let ws = workspace(&root);
        let paths: Vec<String> = (0..MAX_FILES + 1)
            .map(|index| format!("f{index}.txt"))
            .collect();
        let error = create(&ws, &paths, "test", "manual").expect_err("must refuse");
        assert_eq!(error.code, CHECKPOINT_TOO_LARGE);
        assert!(!root.join(CHECKPOINT_DIR).exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn list_and_discard_round_trip() {
        let root = scratch("list");
        let ws = workspace(&root);
        fs::write(root.join("a.txt"), b"one").expect("write");
        let summary = create(&ws, &["a.txt".to_string()], "test", "manual").expect("checkpoint");
        let listed = list(&ws).expect("list");
        assert_eq!(listed[0].id, summary.id);
        discard(&ws, &summary.id).expect("discard");
        assert!(list(&ws).expect("list").is_empty());
        let _ = fs::remove_dir_all(&root);
    }
}
