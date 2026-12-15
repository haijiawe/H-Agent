//! `present`: hand the operator a file that already exists.
//!
//! Presenting is a handoff, not a transfer. The tool resolves the path inside the
//! workspace the turn was given, proves it is a regular file of a sensible size,
//! and appends one line to `<data_dir>/presented.jsonl`, which is what the user
//! interface watches to offer the file for opening. The file itself is never
//! copied and its bytes never enter the conversation: a binary or a large report
//! would destroy the transcript that is supposed to stay readable.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use agent_evolution_llm::ToolSpec;
use serde::Deserialize;
use serde_json::json;

use crate::builtin::remote_fs::{normalize_relative, RemoteFs, RemoteFsError, RemoteKind};
use crate::contract::{
    decode_args, Call, Result, CODE_DENIED, CODE_IO_ERROR, CODE_NOT_FOUND, CODE_OUTSIDE_WORKSPACE,
    ERR_BAD_ARGS,
};
use crate::receipt::{self, Claim, Lookup, Receipts};
use crate::truncate::{effective_limits, truncate, Limits};
use crate::Tool;

/// Code for a path that is not inside the workspace the turn was given.
pub const PRESENT_CODE_OUTSIDE_WORKSPACE: &str = "outside_workspace";
/// Code for a path that resolves but is not a regular file: a directory, a
/// device, a pipe.
pub const PRESENT_CODE_NOT_A_FILE: &str = "not_a_file";
/// Code for a regular file above the handoff cap.
pub const PRESENT_CODE_TOO_LARGE: &str = "too_large";

/// A handoff is a pointer, not an upload. 8 MiB covers reports, screenshots and
/// small archives; anything larger the operator should open in place anyway.
const MAX_PRESENT_BYTES: u64 = 8 << 20;
/// The manifest the user interface reads. One JSON object per line, appended.
const MANIFEST_NAME: &str = "presented.jsonl";
/// Where the manifest goes when no data directory was configured.
const FALLBACK_MANIFEST_DIR: &str = crate::state::DIR;
/// The description is one line by contract. Cap it so a runaway model cannot
/// write a multi-megabyte line into the manifest.
const MAX_DESCRIPTION_CHARS: usize = 500;

#[derive(Deserialize)]
struct Args {
    path: String,
    #[serde(default)]
    description: String,
    #[serde(default, rename = "idempotencyKey")]
    idempotency_key: String,
}

/// The `present` tool.
pub struct PresentTool {
    limits: Limits,
    data_dir: PathBuf,
    receipts: Option<Receipts>,
}

impl PresentTool {
    pub fn new(limits: Limits, data_dir: PathBuf) -> Self {
        Self {
            limits,
            data_dir,
            receipts: None,
        }
    }

    /// Record keyed handoffs under `<root>/<session-hash>/<workspace-hash>/`.
    ///
    /// A key without a session has no scope that would not leak across
    /// conversations, so the caller leaves the store absent.
    pub fn with_receipts(mut self, root: PathBuf, session: &str) -> Self {
        self.receipts = Some(Receipts::for_session(root, session));
        self
    }

    /// Wire the store when the host has a session to scope it to.
    pub fn with_receipts_option(self, session: Option<&str>, data_dir: &Path) -> Self {
        match session {
            Some(session) => self.with_receipts(data_dir.join("receipts").join("present"), session),
            None => self,
        }
    }

    /// The manifest for calls made in `workspace`, plus whether the fallback
    /// location was used because no data directory was configured.
    fn manifest_path(&self, workspace: &Path) -> (PathBuf, bool) {
        if self.data_dir.as_os_str().is_empty() {
            (
                workspace.join(FALLBACK_MANIFEST_DIR).join(MANIFEST_NAME),
                true,
            )
        } else {
            (self.data_dir.join(MANIFEST_NAME), false)
        }
    }
}

impl Tool for PresentTool {
    fn spec(&self) -> ToolSpec {
        let idempotency_line = if self.receipts.is_some() {
            "\n\nIdempotency: for a handoff whose crash-retry must not append a second manifest line, pass a stable \"idempotencyKey\". The first call records its result under that key; a later call with the same key, workspace and path returns the recorded result instead of appending again. If a previous call claimed the key but recorded no result, the tool refuses with `idempotency_ambiguous` — check the presented list before using a new key. Do not reuse a key for a different file."
        } else {
            ""
        };
        let description = format!("Hand the operator a file that already exists on disk so they can open it. A handoff, not a transfer: the file is not copied, its contents are not read, and only the path and size enter the conversation.\n\n\
             When to use: you produced a report, an image, a document, an archive or a log meant to be opened or downloaded, and the command or fs_write that created it succeeded.\n\n\
             When not to use: short text, a code snippet or a diff belongs in your reply; this returns no contents, so it cannot read a file back; a file outside the workspace is refused rather than copied in.\n\n\
             The path may be relative to the workspace root or absolute, but it must resolve inside the workspace — symlinks and `..` included — and be a regular file of at most 8 MiB. A refusal records nothing and says why, so read the error instead of retrying the same arguments.{idempotency_line}");
        let mut schema = json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Path to an existing regular file, relative to the workspace root or absolute. Must resolve inside the workspace. `../` escapes and directories are rejected."
                },
                "description": {
                    "type": "string",
                    "description": "One line saying what the file is, shown next to it in the operator's list. Optional; keep it short and concrete."
                }
            },
            "required": ["path"],
            "additionalProperties": false
        });
        if self.receipts.is_some() {
            if let Some(properties) = schema["properties"].as_object_mut() {
                properties.insert(
                    "idempotencyKey".into(),
                    json!({"type":"string","description":"Stable token for a crash-retried handoff. Reusing it returns the recorded handoff, or refuses when the outcome is unknown. 1-128 letters, digits, '.', '_', ':' or '-'."}),
                );
            }
        }
        agent_evolution_llm::ToolSpec {
            name: "present".to_string(),
            description,
            schema,
        }
    }

    fn call(&self, call: Call) -> Result {
        let args: Args = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };

        let raw = args.path.trim();
        if raw.is_empty() {
            return Result::error(
                ERR_BAD_ARGS,
                format!(
                    "{}: path is empty; pass the file to hand to the operator, for example {{\"path\":\"reports/q3.md\"}}",
                    call.name
                ),
            );
        }
        let idempotency_key = args.idempotency_key.trim().to_string();
        if !idempotency_key.is_empty() {
            if self.receipts.is_none() {
                return Result::error(
                    receipt::CODE_UNAVAILABLE,
                    "present: idempotencyKey is not available in this turn: no receipt store is configured. Call without a key, or use a turn that has a data directory and session log.",
                );
            }
            if !receipt::valid_key(&idempotency_key) {
                return Result::error(
                    ERR_BAD_ARGS,
                    "present: idempotencyKey must be 1-128 characters from letters, digits, '.', '_', ':' or '-'.",
                );
            }
        }

        let workspace = match workspace_root(&call) {
            Ok(path) => path,
            Err(result) => return result,
        };
        let target = match resolve_in_workspace(&call, &workspace, raw) {
            Ok(path) => path,
            Err(result) => return result,
        };
        let metadata = match fs::metadata(&target) {
            Ok(metadata) => metadata,
            Err(err) => return metadata_error(&call, raw, err),
        };

        let file_type = metadata.file_type();
        let displayed = shown(&target);
        if !file_type.is_file() {
            if file_type.is_dir() {
                let example = shown(&target.join("report.md"));
                return Result::error(
                    PRESENT_CODE_NOT_A_FILE,
                    format!(
                        "{}: {displayed:?} is a directory, not a file; present hands over exactly one file, so pass a file inside it (for example {example:?}) or create the artifact first",
                        call.name
                    ),
                );
            }
            return Result::error(
                PRESENT_CODE_NOT_A_FILE,
                format!(
                    "{}: {displayed:?} is not a regular file (it is a device, a pipe or another special file); present only registers regular files the operator can open in an editor or viewer",
                    call.name
                ),
            );
        }

        let size = metadata.len();
        if size > MAX_PRESENT_BYTES {
            return Result::error(
                PRESENT_CODE_TOO_LARGE,
                format!(
                    "{}: {displayed:?} is {size} bytes ({}), above the {MAX_PRESENT_BYTES}-byte (8 MiB) handoff cap; present registers a path and does not upload or copy, so point the operator at a smaller artifact, split the file, or mention its path in the reply instead",
                    call.name,
                    human_size(size)
                ),
            )
            .with_meta("size", json!(size))
            .with_meta("maxSize", json!(MAX_PRESENT_BYTES));
        }

        let mut description = args.description.trim().replace(['\r', '\n'], " ");
        let mut description_cut = false;
        if description.chars().count() > MAX_DESCRIPTION_CHARS {
            description = description.chars().take(MAX_DESCRIPTION_CHARS).collect();
            description.push('…');
            description_cut = true;
        }

        let (manifest, fell_back) = self.manifest_path(&workspace);
        let mut claim = None;
        if !idempotency_key.is_empty() {
            let receipts = self
                .receipts
                .as_ref()
                .expect("the key was rejected before this when receipts are absent");
            let identity = target.to_string_lossy();
            match receipts.begin(
                &workspace.to_string_lossy(),
                &idempotency_key,
                "present:local",
                &identity,
            ) {
                Ok(Lookup::Fresh(claimed)) => claim = Some(claimed),
                Ok(Lookup::Finished(mut result)) => {
                    result.meta.insert("idempotentReplay".into(), json!(true));
                    return result;
                }
                Ok(Lookup::Ambiguous) => {
                    return Result::error(
                        receipt::CODE_AMBIGUOUS,
                        "present: this idempotencyKey was claimed but no result was recorded; a handoff may already have been appended. Check the presented list before doing anything else. Nothing was appended now. Use a new key only if you intend to present the file again.",
                    )
                }
                Ok(Lookup::Conflict) => {
                    return Result::error(
                        receipt::CODE_CONFLICT,
                        "present: this idempotencyKey was already used for a different file or workspace. Nothing was appended. Use a different key for this handoff.",
                    )
                }
                Ok(Lookup::Unreadable(reason)) => {
                    return Result::error(
                        receipt::CODE_AMBIGUOUS,
                        format!(
                            "present: the idempotency receipt cannot be trusted ({reason}); a handoff may already have been appended. Nothing was appended now. Check the presented list before using a new key."
                        ),
                    )
                }
                Err(err) => {
                    return Result::error(
                        receipt::CODE_FAILED,
                        format!(
                            "present: could not claim idempotencyKey before appending: {err}; nothing was appended"
                        ),
                    )
                }
            }
        }
        let record = json!({
            "ts": unix_millis(),
            "path": displayed,
            "size": size,
            "description": description,
        });
        if let Err(err) = append_manifest(&manifest, &record) {
            let result = Result::error(
                CODE_IO_ERROR,
                format!(
                    "{}: the manifest {:?} could not be appended: {err}; the file was not registered, so the operator was not told about {displayed:?}. Check that the directory exists and is writable, then call present again",
                    call.name,
                    shown(&manifest)
                ),
            );
            return match claim {
                Some(claim) => finish_present(claim, result),
                None => result,
            };
        }

        let mut text = String::new();
        text.push_str(&format!("presented: {displayed}\n"));
        if !description.is_empty() {
            text.push_str(&format!("description: {description}\n"));
        }
        text.push_str(&format!("size: {} ({size} bytes)\n", human_size(size)));
        text.push_str(&format!(
            "registered: one JSON line appended to {:?}; the operator can open the file itself, and nothing was copied or read into the conversation\n",
            shown(&manifest)
        ));
        if size == 0 {
            text.push_str(
                "[note] the file is empty (0 bytes); it was registered anyway, but an empty report, image or document usually means the step that wrote it failed — check the file before telling the user it is ready\n",
            );
        }
        if fell_back {
            text.push_str(&format!(
                "[note] no data directory is configured, so the manifest fell back to {:?}; an interface that watches the configured data directory will not see this entry\n",
                shown(&manifest)
            ));
        }
        if description_cut {
            text.push_str(&format!(
                "[note] description was longer than {MAX_DESCRIPTION_CHARS} characters and was truncated in the manifest\n"
            ));
        }

        let (output, truncated) = truncate(&text, effective_limits(self.limits));
        let mut result = Result::ok(output)
            .with_meta("path", json!(displayed))
            .with_meta("size", json!(size))
            .with_meta("manifest", json!(shown(&manifest)));
        result.truncated = truncated;
        if fell_back {
            result = result.with_meta("fallbackToWorkspace", json!(true));
        }
        if size == 0 {
            result = result.with_meta("empty", json!(true));
        }
        if !description.is_empty() {
            result = result.with_meta("description", json!(description));
        }
        match claim {
            Some(claim) => finish_present(claim, result),
            None => result,
        }
    }
}

fn finish_present(claim: Claim, mut result: Result) -> Result {
    if let Err(err) = claim.finish(&result) {
        result.output = format!(
            "{}\n\n[idempotency] the handoff returned, but its receipt could not be recorded: {err}. Do not retry this key: a manifest line may already exist and the receipt cannot prove it. Check the presented list, then use a new key only if you intend to present the file again.",
            result.output
        );
        result.is_error = true;
        result.code = receipt::CODE_FAILED.to_string();
        result
            .meta
            .insert("idempotencyReceiptFailed".into(), json!(true));
    } else {
        result.meta.insert("idempotentReplay".into(), json!(false));
    }
    result
}

/// The remote half of `present`: the handoff is still a pointer, but the
/// pointer names a file on the SSH host. The manifest stays in the local data
/// directory the user interface already watches; a refused or missing remote
/// file never writes a line.
pub struct RemotePresentTool {
    limits: Limits,
    data_dir: PathBuf,
    fs: RemoteFs,
    receipts: Option<Receipts>,
}

impl RemotePresentTool {
    pub fn new(limits: Limits, data_dir: PathBuf, fs: RemoteFs) -> Self {
        Self {
            limits,
            data_dir,
            fs,
            receipts: None,
        }
    }

    pub fn with_receipts(mut self, root: PathBuf, session: &str) -> Self {
        self.receipts = Some(Receipts::for_session(root, session));
        self
    }

    /// Wire the store when the host has a session to scope it to.
    pub fn with_receipts_option(self, session: Option<&str>, data_dir: &Path) -> Self {
        match session {
            Some(session) => self.with_receipts(data_dir.join("receipts").join("present"), session),
            None => self,
        }
    }

    fn manifest_path(&self, workspace: &Path) -> (PathBuf, bool) {
        if self.data_dir.as_os_str().is_empty() {
            (
                workspace.join(FALLBACK_MANIFEST_DIR).join(MANIFEST_NAME),
                true,
            )
        } else {
            (self.data_dir.join(MANIFEST_NAME), false)
        }
    }
}

impl Tool for RemotePresentTool {
    fn spec(&self) -> ToolSpec {
        let idempotency_line = if self.receipts.is_some() {
            "\n\nIdempotency: for a remote handoff whose crash-retry must not append a second manifest line, pass a stable \"idempotencyKey\". The first call records its result under that key; a later call with the same key, remote host, remote workspace and path returns the recorded result instead of appending again. A key left in `started` returns `idempotency_ambiguous`; check the presented list before using a new key. Do not reuse a key for a different file."
        } else {
            ""
        };
        let description = format!("Hand the operator a file that already exists in the REMOTE workspace (the SSH host), so they can open it themselves. \
                 Presenting is a handoff, not a transfer: the file is not copied, its contents are not read, and nothing is added to the conversation except the path and the size. \
                 The manifest is appended locally so the interface can show the handoff; the path names the remote host and is not a local path.\n\n\
                 When to use: you produced a report, an image, a document, an archive, a spreadsheet, a log or any other artifact in the remote workspace and the user should see it or download it. \
                 When not to use: short text, code snippets, diffs, explanations, or a file outside the remote workspace. \
                 Checks the file first: a missing path, a directory, a special file, or more than 8 MiB is refused and records nothing.\n\n\
                 Example arguments:\n\
                 {{\"path\":\"reports/q3-summary.md\",\"description\":\"Q3 summary report with the revenue table\"}}{idempotency_line}");
        let mut schema = json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Path to an existing regular file relative to the remote workspace root. `../` escapes, absolute paths and directories are rejected."
                },
                "description": {
                    "type": "string",
                    "description": "One line saying what the file is, shown next to it in the operator's list. Optional; keep it short and concrete."
                }
            },
            "required": ["path"],
            "additionalProperties": false
        });
        if self.receipts.is_some() {
            if let Some(properties) = schema["properties"].as_object_mut() {
                properties.insert(
                    "idempotencyKey".into(),
                    json!({"type":"string","description":"Stable token for a crash-retried remote handoff. Reusing it returns the recorded handoff, or refuses when the outcome is unknown. 1-128 letters, digits, '.', '_', ':' or '-'."}),
                );
            }
        }
        ToolSpec {
            name: "present".into(),
            description,
            schema,
        }
    }

    fn call(&self, call: Call) -> Result {
        let args: Args = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };

        let raw = args.path.trim();
        if raw.is_empty() {
            return Result::error(
                ERR_BAD_ARGS,
                format!(
                    "{}: path is empty; pass the remote file to hand to the operator, for example {{\"path\":\"reports/q3.md\"}}",
                    call.name
                ),
            );
        }
        let idempotency_key = args.idempotency_key.trim().to_string();
        if !idempotency_key.is_empty() {
            if self.receipts.is_none() {
                return Result::error(
                    receipt::CODE_UNAVAILABLE,
                    "present: idempotencyKey is not available in this turn: no receipt store is configured. Call without a key, or use a turn that has a data directory and session log.",
                );
            }
            if !receipt::valid_key(&idempotency_key) {
                return Result::error(
                    ERR_BAD_ARGS,
                    "present: idempotencyKey must be 1-128 characters from letters, digits, '.', '_', ':' or '-'.",
                );
            }
        }
        let rel = match normalize_relative(raw) {
            Ok(rel) => rel,
            Err(error) => {
                return Result::error(
                    remote_present_code(&error),
                    format!("{}: {raw:?}: {}", call.name, error),
                )
            }
        };
        let stat = match self.fs.stat(&rel) {
            Ok(stat) => stat,
            Err(RemoteFsError::NotFound(_)) => {
                return Result::error(
                    CODE_NOT_FOUND,
                    format!("{}: {rel:?} not found on the remote host", call.name),
                )
            }
            Err(error) => {
                return Result::error(
                    remote_present_code(&error),
                    format!("{}: {rel:?}: {}", call.name, error),
                )
            }
        };
        if stat.kind == RemoteKind::Dir {
            return Result::error(
                PRESENT_CODE_NOT_A_FILE,
                format!(
                    "{}: {rel:?} is a directory on the remote host, not a file; present hands over exactly one file",
                    call.name
                ),
            );
        }
        let size = stat.size.unwrap_or(0);
        if size > MAX_PRESENT_BYTES {
            return Result::error(
                PRESENT_CODE_TOO_LARGE,
                format!(
                    "{}: {rel:?} is {size} bytes ({}) on the remote host, above the {MAX_PRESENT_BYTES}-byte (8 MiB) handoff cap; present registers a path and does not upload or copy, so point the operator at a smaller artifact or split the file",
                    call.name,
                    human_size(size)
                ),
            )
            .with_meta("size", json!(size))
            .with_meta("maxSize", json!(MAX_PRESENT_BYTES));
        }

        let mut description = args.description.trim().replace(['\r', '\n'], " ");
        let mut description_cut = false;
        if description.chars().count() > MAX_DESCRIPTION_CHARS {
            description = description.chars().take(MAX_DESCRIPTION_CHARS).collect();
            description.push('…');
            description_cut = true;
        }

        let workspace = match workspace_root(&call) {
            Ok(path) => path,
            Err(result) => return result,
        };
        let (manifest, fell_back) = self.manifest_path(&workspace);
        let displayed = remote_display(&self.fs, &rel);
        let mut claim = None;
        if !idempotency_key.is_empty() {
            let receipts = self
                .receipts
                .as_ref()
                .expect("the key was rejected before this when receipts are absent");
            let scope = format!("present:ssh:{}:{}", self.fs.target(), self.fs.workspace());
            match receipts.begin(self.fs.workspace(), &idempotency_key, &scope, &rel) {
                Ok(Lookup::Fresh(claimed)) => claim = Some(claimed),
                Ok(Lookup::Finished(mut result)) => {
                    result.meta.insert("idempotentReplay".into(), json!(true));
                    return result;
                }
                Ok(Lookup::Ambiguous) => {
                    return Result::error(
                        receipt::CODE_AMBIGUOUS,
                        "present: this idempotencyKey was claimed but no result was recorded; a remote handoff may already have been appended. Check the presented list before doing anything else. Nothing was appended now. Use a new key only if you intend to present the file again.",
                    )
                }
                Ok(Lookup::Conflict) => {
                    return Result::error(
                        receipt::CODE_CONFLICT,
                        "present: this idempotencyKey was already used for a different file, host or remote workspace. Nothing was appended. Use a different key for this handoff.",
                    )
                }
                Ok(Lookup::Unreadable(reason)) => {
                    return Result::error(
                        receipt::CODE_AMBIGUOUS,
                        format!(
                            "present: the idempotency receipt cannot be trusted ({reason}); a remote handoff may already have been appended. Nothing was appended now. Check the presented list before using a new key."
                        ),
                    )
                }
                Err(err) => {
                    return Result::error(
                        receipt::CODE_FAILED,
                        format!(
                            "present: could not claim idempotencyKey before appending: {err}; nothing was appended"
                        ),
                    )
                }
            }
        }
        let record = json!({
            "ts": unix_millis(),
            "path": displayed,
            "size": size,
            "description": description,
            "remote": json!({
                "target": self.fs.target(),
                "workspace": self.fs.workspace(),
            }),
        });
        if let Err(err) = append_manifest(&manifest, &record) {
            let result = Result::error(
                CODE_IO_ERROR,
                format!(
                    "{}: the manifest {:?} could not be appended: {err}; the remote file was not registered, so the operator was not told about {displayed:?}",
                    call.name,
                    shown(&manifest)
                ),
            );
            return match claim {
                Some(claim) => finish_present(claim, result),
                None => result,
            };
        }

        let mut text = String::new();
        text.push_str(&format!("presented: {displayed}\n"));
        if !description.is_empty() {
            text.push_str(&format!("description: {description}\n"));
        }
        text.push_str(&format!("size: {} ({size} bytes)\n", human_size(size)));
        text.push_str(&format!(
            "registered: one JSON line appended to {:?}; the operator can open the remote file itself, and nothing was copied or read into the conversation\n",
            shown(&manifest)
        ));
        if size == 0 {
            text.push_str(
                "[note] the file is empty (0 bytes); it was registered anyway, but an empty report, image or document usually means the step that wrote it failed — check the file before telling the user it is ready\n",
            );
        }
        if fell_back {
            text.push_str(&format!(
                "[note] no data directory is configured, so the manifest fell back to {:?}; an interface that watches the configured data directory will not see this entry\n",
                shown(&manifest)
            ));
        }
        if description_cut {
            text.push_str(&format!(
                "[note] description was longer than {MAX_DESCRIPTION_CHARS} characters and was truncated in the manifest\n"
            ));
        }

        let (output, truncated) = truncate(&text, effective_limits(self.limits));
        let mut result = Result::ok(output)
            .with_meta("path", json!(displayed))
            .with_meta("size", json!(size))
            .with_meta("manifest", json!(shown(&manifest)))
            .with_meta("remoteTarget", json!(self.fs.target()))
            .with_meta("remoteWorkspace", json!(self.fs.workspace()));
        result.truncated = truncated;
        if fell_back {
            result = result.with_meta("fallbackToWorkspace", json!(true));
        }
        if size == 0 {
            result = result.with_meta("empty", json!(true));
        }
        if !description.is_empty() {
            result = result.with_meta("description", json!(description));
        }
        match claim {
            Some(claim) => finish_present(claim, result),
            None => result,
        }
    }
}

fn remote_display(fs: &RemoteFs, rel: &str) -> String {
    let root = fs.workspace().trim_end_matches('/');
    if rel == "." {
        format!("{}:{root}", fs.target())
    } else {
        format!("{}:{root}/{rel}", fs.target())
    }
}

fn remote_present_code(error: &RemoteFsError) -> &'static str {
    match error {
        RemoteFsError::Outside(_) => CODE_OUTSIDE_WORKSPACE,
        RemoteFsError::NotAFile(_) => PRESENT_CODE_NOT_A_FILE,
        RemoteFsError::NotFound(_) => CODE_NOT_FOUND,
        RemoteFsError::Denied(_) => CODE_DENIED,
        RemoteFsError::Invalid(_) => ERR_BAD_ARGS,
        RemoteFsError::Unsupported(_) | RemoteFsError::Connection(_) | RemoteFsError::Io(_) => {
            CODE_IO_ERROR
        }
    }
}

/// The workspace as an absolute, canonical path.
///
/// `Call.workspace` is absolute by contract, but a relative value (or an empty
/// one) is accepted against the current directory instead of panicking: a tool
/// call is data and must not take the process down.
fn workspace_root(call: &Call) -> std::result::Result<PathBuf, Result> {
    // Only a whitespace-only workspace means "not configured"; spaces inside a
    // real path are left alone.
    let configured = call.workspace.as_str();
    let raw = if configured.trim().is_empty() {
        ""
    } else {
        configured
    };
    let absolute = if raw.is_empty() {
        current_dir(&call.name)?
    } else {
        let path = PathBuf::from(raw);
        if path.is_absolute() {
            normalize(&path)
        } else {
            normalize(&current_dir(&call.name)?.join(path))
        }
    };
    match fs::canonicalize(&absolute) {
        Ok(real) => Ok(real),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Err(Result::error(
            CODE_NOT_FOUND,
            format!(
                "{}: workspace {:?} does not exist, so no file inside it can be presented",
                call.name,
                shown(&absolute)
            ),
        )),
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => Err(Result::error(
            CODE_DENIED,
            format!(
                "{}: workspace {:?} cannot be resolved: permission denied",
                call.name,
                shown(&absolute)
            ),
        )),
        Err(err) => Err(Result::error(
            CODE_IO_ERROR,
            format!(
                "{}: workspace {:?} cannot be resolved: {err}",
                call.name,
                shown(&absolute)
            ),
        )),
    }
}

fn current_dir(tool: &str) -> std::result::Result<PathBuf, Result> {
    std::env::current_dir().map_err(|err| {
        Result::error(
            CODE_IO_ERROR,
            format!(
                "{tool}: the call has no workspace and the current directory is unavailable: {err}"
            ),
        )
    })
}

/// Resolve `raw` inside `workspace` and prove it did not escape.
///
/// Containment is decided twice. Lexically first, on the component-normalised
/// path, so `..` is settled without touching the filesystem and an escape that
/// points at a missing file still says `outside_workspace` rather than a
/// misleading `not_found`. Then again on the canonical path, which is the only
/// thing that sees through a symlink.
fn resolve_in_workspace(
    call: &Call,
    workspace: &Path,
    raw: &str,
) -> std::result::Result<PathBuf, Result> {
    let requested = Path::new(raw);
    let candidate = if requested.is_absolute() {
        normalize(requested)
    } else {
        normalize(&workspace.join(requested))
    };

    if !requested.is_absolute() && !contained(workspace, &candidate) {
        return Err(outside_error(call, raw, workspace));
    }

    match fs::canonicalize(&candidate) {
        Ok(real) => {
            if !contained(workspace, &real) {
                return Err(outside_error(call, raw, workspace));
            }
            Ok(real)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            // The file is missing. When the nearest existing ancestor is
            // already outside the workspace the intent was an escape, so say
            // that instead of blaming a missing file.
            let Some(ancestor) = deepest_existing(&candidate) else {
                return Err(missing_error(call, raw, workspace));
            };
            match fs::canonicalize(&ancestor) {
                Ok(real_ancestor) => {
                    if contained(workspace, &real_ancestor) {
                        Err(missing_error(call, raw, workspace))
                    } else {
                        Err(outside_error(call, raw, workspace))
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    Err(missing_error(call, raw, workspace))
                }
                // Containment cannot be proven, so nothing is handed over.
                Err(err) => Err(Result::error(
                    CODE_IO_ERROR,
                    format!(
                        "{}: cannot tell whether {raw:?} is inside the workspace because {:?} cannot be resolved: {err}",
                        call.name,
                        shown(&ancestor)
                    ),
                )),
            }
        }
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => Err(Result::error(
            CODE_DENIED,
            format!(
                "{}: {raw:?} cannot be resolved: permission denied on the path or one of its parent directories",
                call.name
            ),
        )),
        Err(err) => Err(Result::error(
            CODE_IO_ERROR,
            format!("{}: {raw:?} cannot be resolved: {err}", call.name),
        )),
    }
}

fn outside_error(call: &Call, raw: &str, workspace: &Path) -> Result {
    let root = shown(workspace);
    Result::error(
        PRESENT_CODE_OUTSIDE_WORKSPACE,
        format!(
            "{}: path {raw:?} is outside the workspace {root:?}; present only hands over files that already exist inside the workspace the turn was given, and it does not copy files in. Move the file under {root:?} and pass a path relative to it",
            call.name
        ),
    )
}

fn missing_error(call: &Call, raw: &str, workspace: &Path) -> Result {
    Result::error(
        CODE_NOT_FOUND,
        format!(
            "{}: {raw:?} does not exist under the workspace {:?}; present only hands over a file that is already on disk. Write or generate it first (fs_write, or the command that produces it), then call present with the path that now exists",
            call.name,
            shown(workspace)
        ),
    )
}

/// A metadata error after resolution, which is rare: the file was canonicalized
/// a moment ago and has since been removed, or cannot be stat()ed.
fn metadata_error(call: &Call, raw: &str, err: io::Error) -> Result {
    match err.kind() {
        io::ErrorKind::NotFound => Result::error(
            CODE_NOT_FOUND,
            format!(
                "{}: {raw:?} disappeared after it was resolved; create the file, then call present again",
                call.name
            ),
        ),
        io::ErrorKind::PermissionDenied => Result::error(
            CODE_DENIED,
            format!("{}: {raw:?} cannot be inspected: permission denied", call.name),
        ),
        _ => Result::error(
            CODE_IO_ERROR,
            format!("{}: {raw:?} cannot be inspected: {err}", call.name),
        ),
    }
}

/// Append one JSON object as one line. The manifest is appended, never
/// rewritten: it is a log, and a concurrent reader must see whole lines.
fn append_manifest(manifest: &Path, record: &serde_json::Value) -> io::Result<()> {
    if let Some(parent) = manifest.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let mut line = serde_json::to_string(record)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    line.push('\n');
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(manifest)?;
    file.write_all(line.as_bytes())?;
    file.flush()
}

fn unix_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

/// Walk up to the deepest path that exists, so a missing file's intended
/// location can still be checked for containment.
fn deepest_existing(path: &Path) -> Option<PathBuf> {
    let mut cursor = Some(path);
    while let Some(current) = cursor {
        if fs::symlink_metadata(current).is_ok() {
            return Some(current.to_path_buf());
        }
        cursor = current
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty());
    }
    None
}

/// Path component normalisation: drop `.`, fold `..` into the preceding
/// component, and keep a root root. No filesystem access, so this is safe on a
/// path that does not exist.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(std::path::MAIN_SEPARATOR_STR),
            Component::CurDir => {}
            Component::ParentDir => {
                // `pop` refuses to remove a root or a drive prefix, so `/..`
                // stays `/` and never becomes a relative `..`.
                if !out.pop() {
                    out.push("..");
                }
            }
            Component::Normal(part) => out.push(part),
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}

/// Is `candidate` the workspace root or something below it?
///
/// Both sides are compared as whole components: the separator is added to the
/// workspace before the prefix test, so `C:\work2` is never inside `C:\work`,
/// and Windows paths are folded to lower case, because the filesystem does not
/// distinguish `C:\Work` from `C:\work`.
fn contained(workspace: &Path, candidate: &Path) -> bool {
    let ws = comparison_key(workspace);
    let path = comparison_key(candidate);
    if ws.is_empty() || path.is_empty() {
        return false;
    }
    if ws == "/" {
        return path.starts_with('/');
    }
    path == ws || path.starts_with(&format!("{ws}/"))
}

fn comparison_key(path: &Path) -> String {
    let mut text = shown(path).replace('\\', "/");
    while text.len() > 1 && text.ends_with('/') {
        text.pop();
    }
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

/// A path with the Windows verbatim prefix removed, for messages and the
/// manifest: `\\?\C:\work\a.md` reads `C:\work\a.md`.
fn shown(path: &Path) -> String {
    strip_verbatim(&path.to_string_lossy())
}

fn strip_verbatim(text: &str) -> String {
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    match text.strip_prefix(r"\\?\") {
        Some(rest) => rest.to_string(),
        None => text.to_string(),
    }
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::RemoteShell;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// A unique directory under the system temp dir, removed when the test ends.
    struct TempTree {
        path: PathBuf,
    }

    impl TempTree {
        fn new(tag: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0);
            let unique = format!(
                "agent-evolution-present-{tag}-{}-{nanos}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::SeqCst)
            );
            let path = std::env::temp_dir().join(unique);
            fs::create_dir_all(&path).expect("create temp tree");
            Self { path }
        }

        fn dir(&self, name: &str) -> PathBuf {
            let path = self.path.join(name);
            fs::create_dir_all(&path).expect("create temp dir");
            path
        }
    }

    impl Drop for TempTree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn call_in(workspace: &Path, args: serde_json::Value) -> Call {
        Call {
            id: "c1".into(),
            name: "present".into(),
            args,
            workspace: workspace.to_string_lossy().into_owned(),
            approved_escalation: false,
            deadline: None,
        }
    }

    fn manifest_records(manifest: &Path) -> Vec<serde_json::Value> {
        let text = fs::read_to_string(manifest).expect("manifest is readable");
        assert!(
            text.ends_with('\n'),
            "every manifest line ends with a newline: {text:?}"
        );
        text.lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).expect("manifest line is JSON"))
            .collect()
    }

    #[test]
    fn presents_an_existing_file_and_appends_one_valid_json_line() {
        let tree = TempTree::new("ok");
        let workspace = tree.dir("ws");
        let data = tree.dir("data");
        let content = b"# Quarterly report\nrevenue: 42\n";
        let file = workspace.join("report.md");
        fs::write(&file, content).expect("write file");

        let tool = PresentTool::new(Limits::default(), data.clone());
        let result = tool.call(call_in(
            &workspace,
            json!({"path": "report.md", "description": "quarterly report"}),
        ));

        assert!(result.is_ok(), "{}", result.output);
        assert!(!result.is_error);
        assert_eq!(result.code, "");
        assert!(!result.truncated);
        assert!(result.output.contains("report.md"), "{}", result.output);
        assert!(
            result.output.contains(&format!("{} bytes", content.len())),
            "{}",
            result.output
        );
        assert!(
            result.output.to_lowercase().contains("registered"),
            "{}",
            result.output
        );
        assert_eq!(result.meta.get("size"), Some(&json!(content.len())));

        let records = manifest_records(&data.join("presented.jsonl"));
        assert_eq!(records.len(), 1, "exactly one line per call: {records:?}");
        let record = &records[0];
        assert!(
            record["ts"].as_i64().unwrap_or_default() > 0,
            "ts is unix millis: {record}"
        );
        let recorded_path = record["path"].as_str().expect("path is a string");
        assert!(
            Path::new(recorded_path).is_absolute(),
            "the manifest records an absolute path: {recorded_path}"
        );
        assert!(
            Path::new(recorded_path).ends_with("report.md"),
            "path is absolute and ends at the file: {recorded_path}"
        );
        assert!(
            !recorded_path.contains("\\\\?\\"),
            "the verbatim prefix is stripped: {recorded_path}"
        );
        assert_eq!(record["size"], json!(content.len()));
        assert_eq!(record["description"], json!("quarterly report"));
        assert_eq!(
            record.as_object().expect("record is an object").len(),
            4,
            "the line carries exactly ts, path, size and description: {record}"
        );
    }

    #[test]
    fn second_call_appends_instead_of_rewriting() {
        let tree = TempTree::new("append");
        let workspace = tree.dir("ws");
        let data = tree.dir("data");
        fs::write(workspace.join("a.txt"), b"a").expect("write a");
        fs::write(workspace.join("b.txt"), b"b").expect("write b");
        let tool = PresentTool::new(Limits::default(), data.clone());

        assert!(tool
            .call(call_in(&workspace, json!({"path": "a.txt"})))
            .is_ok());
        assert!(tool
            .call(call_in(&workspace, json!({"path": "b.txt"})))
            .is_ok());

        let records = manifest_records(&data.join("presented.jsonl"));
        assert_eq!(records.len(), 2);
        assert_eq!(records[0]["description"], json!(""));
        assert!(records[0]["path"].as_str().unwrap_or("").ends_with("a.txt"));
        assert!(records[1]["path"].as_str().unwrap_or("").ends_with("b.txt"));
    }

    #[test]
    fn directory_is_refused_with_its_own_code() {
        let tree = TempTree::new("dir");
        let workspace = tree.dir("ws");
        let data = tree.dir("data");
        let folder = workspace.join("out");
        fs::create_dir_all(&folder).expect("create out");

        let tool = PresentTool::new(Limits::default(), data.clone());
        let result = tool.call(call_in(&workspace, json!({"path": "out"})));

        assert!(result.is_error);
        assert_eq!(result.code, PRESENT_CODE_NOT_A_FILE);
        assert!(result.output.contains("directory"), "{}", result.output);
        assert!(
            result.output.contains("out"),
            "the message names the offending path: {}",
            result.output
        );
        assert!(!data.join("presented.jsonl").exists(), "nothing registered");
    }

    #[test]
    fn parent_escape_is_refused_even_when_the_file_exists() {
        let tree = TempTree::new("escape");
        let workspace = tree.dir("ws");
        let data = tree.dir("data");
        let outside = tree.path.join("escape.txt");
        fs::write(&outside, b"secret").expect("write outside");

        let tool = PresentTool::new(Limits::default(), data.clone());
        let result = tool.call(call_in(&workspace, json!({"path": "../escape.txt"})));

        assert!(result.is_error);
        assert_eq!(result.code, PRESENT_CODE_OUTSIDE_WORKSPACE);
        assert_eq!(result.code, "outside_workspace");
        assert!(!data.join("presented.jsonl").exists(), "nothing registered");

        // A missing file outside the workspace is still an escape, not a
        // not_found: the intent is what the caller must fix.
        let missing = tool.call(call_in(&workspace, json!({"path": "../not-there.txt"})));
        assert_eq!(missing.code, PRESENT_CODE_OUTSIDE_WORKSPACE);
    }

    #[test]
    fn parent_dir_that_stays_inside_is_allowed() {
        let tree = TempTree::new("inside-dotdot");
        let workspace = tree.dir("ws");
        let data = tree.dir("data");
        let sub = workspace.join("sub");
        fs::create_dir_all(&sub).expect("create sub");
        fs::write(workspace.join("report.md"), b"ok").expect("write report");

        let tool = PresentTool::new(Limits::default(), data.clone());
        let result = tool.call(call_in(&workspace, json!({"path": "sub/../report.md"})));

        assert!(result.is_ok(), "{}", result.output);
        assert_eq!(manifest_records(&data.join("presented.jsonl")).len(), 1);
    }

    #[test]
    fn missing_file_is_not_found() {
        let tree = TempTree::new("missing");
        let workspace = tree.dir("ws");
        let data = tree.dir("data");

        let tool = PresentTool::new(Limits::default(), data.clone());
        let result = tool.call(call_in(&workspace, json!({"path": "nope.txt"})));

        assert!(result.is_error);
        assert_eq!(result.code, CODE_NOT_FOUND);
        assert!(result.output.contains("nope.txt"), "{}", result.output);
        assert!(!data.join("presented.jsonl").exists());
    }

    #[test]
    fn oversize_file_is_refused_before_anything_is_registered() {
        let tree = TempTree::new("big");
        let workspace = tree.dir("ws");
        let data = tree.dir("data");
        let file = workspace.join("big.bin");
        // Sparse on purpose: set_len reserves no data blocks.
        let handle = fs::File::create(&file).expect("create big file");
        handle
            .set_len(MAX_PRESENT_BYTES + 1)
            .expect("set sparse length");
        drop(handle);

        let tool = PresentTool::new(Limits::default(), data.clone());
        let result = tool.call(call_in(&workspace, json!({"path": "big.bin"})));

        assert!(result.is_error);
        assert_eq!(result.code, PRESENT_CODE_TOO_LARGE);
        assert!(
            result.output.contains(&(MAX_PRESENT_BYTES + 1).to_string()),
            "the message gives the actual size: {}",
            result.output
        );
        assert!(
            result.output.contains(&MAX_PRESENT_BYTES.to_string()),
            "the message gives the cap: {}",
            result.output
        );
        assert!(result.output.contains("8 MiB"), "{}", result.output);
        assert_eq!(result.meta.get("maxSize"), Some(&json!(MAX_PRESENT_BYTES)));
        assert!(!data.join("presented.jsonl").exists());
    }

    #[test]
    fn empty_file_is_presented_with_a_note() {
        let tree = TempTree::new("empty");
        let workspace = tree.dir("ws");
        let data = tree.dir("data");
        fs::write(workspace.join("empty.md"), b"").expect("write empty");

        let tool = PresentTool::new(Limits::default(), data.clone());
        let result = tool.call(call_in(&workspace, json!({"path": "empty.md"})));

        assert!(result.is_ok(), "{}", result.output);
        assert!(result.output.contains("empty"), "{}", result.output);
        assert!(result.output.contains("0 bytes"), "{}", result.output);
        assert_eq!(result.meta.get("empty"), Some(&json!(true)));
        assert_eq!(manifest_records(&data.join("presented.jsonl")).len(), 1);
    }

    #[test]
    fn a_keyed_present_replays_without_a_second_manifest_line() {
        let tree = TempTree::new("receipt-replay");
        let workspace = tree.dir("ws");
        let data = tree.dir("data");
        fs::write(workspace.join("report.md"), b"report\n").expect("write report");
        let tool = PresentTool::new(Limits::default(), data.clone())
            .with_receipts(data.join("receipts"), "test-session");
        let args =
            json!({"path": "report.md", "description": "report", "idempotencyKey": "present-once"});

        let first = tool.call(call_in(&workspace, args.clone()));
        assert!(!first.is_error, "{}", first.output);
        assert_eq!(first.meta.get("idempotentReplay"), Some(&json!(false)));
        assert_eq!(manifest_records(&data.join("presented.jsonl")).len(), 1);

        let replay = tool.call(call_in(&workspace, args));
        assert!(!replay.is_error, "{}", replay.output);
        assert_eq!(replay.meta.get("idempotentReplay"), Some(&json!(true)));
        assert_eq!(
            manifest_records(&data.join("presented.jsonl")).len(),
            1,
            "a replay must not append a second manifest line"
        );
    }

    #[test]
    fn a_started_present_receipt_refuses_to_append() {
        let tree = TempTree::new("receipt-started");
        let workspace = tree.dir("ws");
        let data = tree.dir("data");
        let file = workspace.join("report.md");
        fs::write(&file, b"report\n").expect("write report");
        let target = fs::canonicalize(&file).expect("canonical file");
        let resolved_workspace = fs::canonicalize(&workspace).expect("canonical workspace");
        let receipts = Receipts::for_session(data.join("receipts"), "test-session");
        let claim = receipts
            .begin(
                &resolved_workspace.to_string_lossy(),
                "present-once",
                "present:local",
                &target.to_string_lossy(),
            )
            .expect("claim");
        assert!(matches!(claim, Lookup::Fresh(_)));
        // Dropping the claim leaves `started` on disk, as a crash would.

        let tool = PresentTool::new(Limits::default(), data.clone())
            .with_receipts(data.join("receipts"), "test-session");
        let refused = tool.call(call_in(
            &workspace,
            json!({"path": "report.md", "idempotencyKey": "present-once"}),
        ));
        assert!(refused.is_error, "{}", refused.output);
        assert_eq!(refused.code, receipt::CODE_AMBIGUOUS);
        assert!(
            !data.join("presented.jsonl").exists(),
            "nothing may be appended under an ambiguous key"
        );
    }

    #[test]
    fn a_present_key_reused_for_another_file_is_a_conflict() {
        let tree = TempTree::new("receipt-conflict");
        let workspace = tree.dir("ws");
        let data = tree.dir("data");
        fs::write(workspace.join("a.md"), b"a").expect("write a");
        fs::write(workspace.join("b.md"), b"b").expect("write b");
        let tool = PresentTool::new(Limits::default(), data.clone())
            .with_receipts(data.join("receipts"), "test-session");

        let first = tool.call(call_in(
            &workspace,
            json!({"path": "a.md", "idempotencyKey": "same-key"}),
        ));
        assert!(!first.is_error, "{}", first.output);
        let second = tool.call(call_in(
            &workspace,
            json!({"path": "b.md", "idempotencyKey": "same-key"}),
        ));
        assert!(second.is_error, "{}", second.output);
        assert_eq!(second.code, receipt::CODE_CONFLICT);
        assert_eq!(manifest_records(&data.join("presented.jsonl")).len(), 1);
    }

    #[test]
    fn a_present_key_without_a_receipt_store_is_refused() {
        let tree = TempTree::new("receipt-missing");
        let workspace = tree.dir("ws");
        let data = tree.dir("data");
        fs::write(workspace.join("report.md"), b"report\n").expect("write report");
        let tool = PresentTool::new(Limits::default(), data.clone());
        let refused = tool.call(call_in(
            &workspace,
            json!({"path": "report.md", "idempotencyKey": "present-once"}),
        ));
        assert!(refused.is_error, "{}", refused.output);
        assert_eq!(refused.code, receipt::CODE_UNAVAILABLE);
        assert!(!data.join("presented.jsonl").exists());
    }

    #[test]
    fn the_present_key_is_advertised_only_with_receipts() {
        let tree = TempTree::new("receipt-spec");
        let data = tree.dir("data");
        let bare = PresentTool::new(Limits::default(), data.clone());
        assert!(bare.spec().schema["properties"]["idempotencyKey"].is_null());
        assert!(!bare.spec().description.contains("Idempotency:"));

        let keyed = PresentTool::new(Limits::default(), data.clone())
            .with_receipts(data.join("receipts"), "test-session");
        assert!(keyed.spec().schema["properties"]["idempotencyKey"].is_object());
        assert!(keyed.spec().description.contains("Idempotency:"));
    }

    #[test]
    fn the_remote_present_key_is_advertised_only_with_receipts() {
        let tree = TempTree::new("receipt-remote-spec");
        let data = tree.dir("data");
        let shell = RemoteShell::new("host", "/srv/repo").expect("shell");
        let bare = RemotePresentTool::new(
            Limits::default(),
            data.clone(),
            RemoteFs::new(shell.clone()),
        );
        assert!(bare.spec().schema["properties"]["idempotencyKey"].is_null());
        assert!(!bare.spec().description.contains("Idempotency:"));

        let keyed = RemotePresentTool::new(Limits::default(), data.clone(), RemoteFs::new(shell))
            .with_receipts(data.join("receipts"), "test-session");
        assert!(keyed.spec().schema["properties"]["idempotencyKey"].is_object());
        assert!(keyed.spec().description.contains("Idempotency:"));
    }

    #[test]
    fn empty_data_dir_falls_back_to_the_workspace_and_says_so() {
        let tree = TempTree::new("fallback");
        let workspace = tree.dir("ws");
        fs::write(workspace.join("report.md"), b"hello").expect("write report");

        let tool = PresentTool::new(Limits::default(), PathBuf::new());
        let result = tool.call(call_in(&workspace, json!({"path": "report.md"})));

        assert!(result.is_ok(), "{}", result.output);
        assert!(
            result.output.contains(".agent-evolution"),
            "the fallback location is named: {}",
            result.output
        );
        assert!(
            result.output.contains("fell back"),
            "the degradation is stated: {}",
            result.output
        );
        assert_eq!(result.meta.get("fallbackToWorkspace"), Some(&json!(true)));
        let manifest = workspace.join(".agent-evolution").join("presented.jsonl");
        assert!(manifest.is_file(), "manifest at {}", manifest.display());
        assert_eq!(manifest_records(&manifest).len(), 1);
    }

    #[test]
    fn empty_path_is_bad_args() {
        let tree = TempTree::new("empty-path");
        let workspace = tree.dir("ws");
        let data = tree.dir("data");
        let tool = PresentTool::new(Limits::default(), data.clone());

        for path in ["", "   "] {
            let result = tool.call(call_in(&workspace, json!({"path": path})));
            assert!(result.is_error);
            assert_eq!(result.code, ERR_BAD_ARGS);
            assert!(result.output.contains("path"), "{}", result.output);
        }
        assert!(!data.join("presented.jsonl").exists());
    }

    #[test]
    fn absolute_path_inside_the_workspace_is_accepted() {
        let tree = TempTree::new("absolute");
        let workspace = tree.dir("ws");
        let data = tree.dir("data");
        let file = workspace.join("report.md");
        fs::write(&file, b"hello").expect("write report");

        let tool = PresentTool::new(Limits::default(), data.clone());
        let result = tool.call(call_in(&workspace, json!({"path": file.to_string_lossy()})));

        assert!(result.is_ok(), "{}", result.output);
        assert_eq!(manifest_records(&data.join("presented.jsonl")).len(), 1);
    }

    #[test]
    fn spec_requires_a_path_and_describes_the_handoff() {
        let tool = PresentTool::new(Limits::default(), PathBuf::from("."));
        let spec = tool.spec();

        assert_eq!(spec.name, "present");
        let required = spec.schema["required"]
            .as_array()
            .expect("required is an array");
        assert!(required.contains(&json!("path")), "{required:?}");
        assert!(spec.schema["properties"]["path"].is_object());
        assert!(spec.schema["properties"]["description"].is_object());
        assert_eq!(spec.schema["additionalProperties"], json!(false));

        let description = spec.description.to_lowercase();
        assert!(description.contains("operator"), "{}", spec.description);
        assert!(description.contains("not copied"), "{}", spec.description);
        assert!(
            description.contains("when not to use"),
            "{}",
            spec.description
        );
        // The budget diet removed the worked example from the description, so
        // what a caller can still learn from the spec is the refusal rules. They
        // are the part a model gets wrong: retrying a path that was never going
        // to be accepted.
        assert!(
            description.contains("8 mib"),
            "the size limit is stated where a caller reads it: {}",
            spec.description
        );
        assert!(
            description.contains("inside the workspace"),
            "containment is stated: {}",
            spec.description
        );
    }

    #[test]
    fn missing_data_dir_is_created() {
        let tree = TempTree::new("mkdir");
        let workspace = tree.dir("ws");
        let data = tree.path.join("nested").join("data");
        assert!(!data.exists());
        fs::write(workspace.join("report.md"), b"hi").expect("write report");

        let tool = PresentTool::new(Limits::default(), data.clone());
        let result = tool.call(call_in(&workspace, json!({"path": "report.md"})));

        assert!(result.is_ok(), "{}", result.output);
        assert!(data.is_dir(), "the data directory was created");
        assert_eq!(manifest_records(&data.join("presented.jsonl")).len(), 1);
    }

    #[test]
    fn symlink_that_leaves_the_workspace_is_refused() {
        let tree = TempTree::new("symlink");
        let workspace = tree.dir("ws");
        let data = tree.dir("data");
        let outside = tree.dir("outside");
        fs::write(outside.join("secret.txt"), b"secret").expect("write secret");
        let link = workspace.join("link");
        if !make_dir_link(&outside, &link) {
            // Unprivileged Windows cannot create symlinks; the canonical-path
            // check is exercised on hosts that can, and the lexical check
            // covers `..` everywhere.
            eprintln!("[skip] this host does not allow creating a directory symlink");
            return;
        }

        let tool = PresentTool::new(Limits::default(), data.clone());
        let result = tool.call(call_in(&workspace, json!({"path": "link/secret.txt"})));

        assert!(result.is_error, "{}", result.output);
        assert_eq!(result.code, PRESENT_CODE_OUTSIDE_WORKSPACE);
        assert!(!data.join("presented.jsonl").exists());
    }

    #[cfg(windows)]
    #[test]
    fn windows_paths_compare_case_insensitively() {
        let tree = TempTree::new("case");
        let workspace = tree.dir("ws");
        let data = tree.dir("data");
        fs::write(workspace.join("Report.md"), b"hello").expect("write report");
        let shouty = workspace.to_string_lossy().to_ascii_uppercase();
        let path = format!("{shouty}\\REPORT.MD");

        let tool = PresentTool::new(Limits::default(), data.clone());
        let result = tool.call(call_in(&workspace, json!({"path": path})));

        assert!(result.is_ok(), "{}", result.output);
        assert_eq!(manifest_records(&data.join("presented.jsonl")).len(), 1);
    }

    #[test]
    fn description_newlines_are_folded_into_one_line() {
        let tree = TempTree::new("description");
        let workspace = tree.dir("ws");
        let data = tree.dir("data");
        fs::write(workspace.join("report.md"), b"hi").expect("write report");

        let tool = PresentTool::new(Limits::default(), data.clone());
        let result = tool.call(call_in(
            &workspace,
            json!({"path": "report.md", "description": "first\nsecond\r\nthird"}),
        ));

        assert!(result.is_ok(), "{}", result.output);
        let records = manifest_records(&data.join("presented.jsonl"));
        assert_eq!(records.len(), 1);
        assert_eq!(records[0]["description"], json!("first second  third"));
    }

    fn make_dir_link(target: &Path, link: &Path) -> bool {
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_dir(target, link).is_ok()
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(not(any(windows, unix)))]
        {
            let _ = (target, link);
            false
        }
    }

    #[test]
    fn human_size_reads_like_a_person_wrote_it() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(9), "9 B");
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(1024), "1.0 KiB");
        assert_eq!(human_size(1536), "1.5 KiB");
        assert_eq!(human_size(MAX_PRESENT_BYTES), "8.0 MiB");
    }

    #[test]
    fn verbatim_prefix_is_stripped_for_display() {
        assert_eq!(strip_verbatim(r"\\?\C:\work\a.md"), r"C:\work\a.md");
        assert_eq!(
            strip_verbatim(r"\\?\UNC\server\share\a.md"),
            r"\\server\share\a.md"
        );
        assert_eq!(strip_verbatim(r"C:\work\a.md"), r"C:\work\a.md");
    }

    #[test]
    fn workspace_sibling_with_a_shared_prefix_is_not_inside() {
        let tree = TempTree::new("sibling");
        let workspace = tree.dir("work");
        let sibling = tree.dir("work2");
        let file = sibling.join("a.txt");
        fs::write(&file, b"x").expect("write");

        // Same guard the real containment check uses, exercised without a
        // symbolic link: "work2" must not count as a child of "work".
        assert!(contained(&workspace, &workspace.join("a.txt")));
        assert!(contained(&workspace, &workspace));
        assert!(!contained(&workspace, &file));
        assert!(!contained(&workspace, &sibling));
    }
}
