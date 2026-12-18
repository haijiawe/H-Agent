//! Five filesystem builtins, ported from `forge-go/internal/tool/builtin/fs.go`.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use regex::Regex;
use serde::Deserialize;
use serde_json::json;

use crate::builtin::checkpoint;
use crate::builtin::lines;
use crate::contract::{
    decode_args, Call, Result, CODE_DENIED, CODE_IO_ERROR, CODE_NOT_FOUND, CODE_OUTSIDE_WORKSPACE,
    CODE_TIMEOUT, ERR_BAD_ARGS,
};
use crate::observation::ObservedFiles;
use crate::receipt::{self, Lookup, Receipts};
use crate::truncate::{truncate, DefaultLimits};
use crate::Tool;

pub const CODE_BINARY: &str = "binary";
pub const CODE_AMBIGUOUS: &str = "ambiguous";
pub const CODE_ESCALATION: &str = "escalation_requires_approval";

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Write a sibling temporary file, flush it, then rename it over `path`.
///
/// `fs::write` truncates the destination first, so a crash or a full disk can
/// leave the user's file as a prefix of the new text. The temporary file makes
/// the visible path either wholly old or wholly new. Windows refuses a rename
/// over an existing file; the fallback removes the destination first, which is
/// the same small recovery window the CLI's report writer accepts.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("file");
    let temporary = parent.join(format!(
        ".{name}.agent-{}-{}.tmp",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));

    let result = (|| -> io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            match fs::metadata(path) {
                Ok(metadata) => {
                    fs::set_permissions(
                        &temporary,
                        fs::Permissions::from_mode(metadata.permissions().mode()),
                    )?;
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                // The target exists but its mode cannot be read. Continuing
                // would publish the temp file's umask-derived mode, which may
                // be wider than the file it replaces.
                Err(error) => return Err(error),
            }
        }
        match fs::rename(&temporary, path) {
            Ok(()) => Ok(()),
            Err(first) => match fs::remove_file(path) {
                Ok(()) => fs::rename(&temporary, path),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    fs::rename(&temporary, path)
                }
                Err(_) => Err(first),
            },
        }
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

const BINARY_SNIFF_BYTES: usize = 8 << 10;
const GLOB_MAX_RESULTS: usize = 500;
const GREP_DEFAULT_MAX: usize = 100;
const GREP_MAX_FILE_BYTES: u64 = 2 << 20;

/// How long one search may take before it stops and says so.
///
/// Searching a big tree is the one read that can quietly keep going for
/// minutes. It can stop between files, so it declares a budget and looks at the
/// deadline the executor stamped. Stopping is safe here for the same reason the
/// tool is parallel-safe: a search writes nothing.
const GREP_BUDGET: Duration = Duration::from_secs(30);

/// The same reasoning for a glob: walking a tree is unbounded work.
const GLOB_BUDGET: Duration = Duration::from_secs(20);
const OUTPUT_RESERVE: usize = 256;
const SKIP_DIRS: [&str; 7] = [
    ".git",
    ".gocache",
    ".gopath",
    ".gotmp",
    ".cache",
    "node_modules",
    "bin",
];

pub struct FsRead {
    observation: Option<Arc<ObservedFiles>>,
}
pub struct FsWrite {
    receipts: Option<Receipts>,
    observation: Option<Arc<ObservedFiles>>,
}
pub struct FsEdit {
    receipts: Option<Receipts>,
    observation: Option<Arc<ObservedFiles>>,
}

impl FsRead {
    pub fn new() -> Self {
        Self { observation: None }
    }

    pub fn with_observation(mut self, observation: Arc<ObservedFiles>) -> Self {
        self.observation = Some(observation);
        self
    }
}

impl Default for FsRead {
    fn default() -> Self {
        Self::new()
    }
}

impl FsWrite {
    pub fn new() -> Self {
        Self {
            receipts: None,
            observation: None,
        }
    }

    /// Record each keyed write so a process that dies after the bytes land but
    /// before the tool result can be replayed instead of rewriting the file.
    pub fn with_receipts(mut self, root: PathBuf, session: &str) -> Self {
        self.receipts = Some(Receipts::for_session(root, session));
        self
    }

    pub fn with_observation(mut self, observation: Arc<ObservedFiles>) -> Self {
        self.observation = Some(observation);
        self
    }
}

impl Default for FsWrite {
    fn default() -> Self {
        Self::new()
    }
}
pub struct FsGlob;
pub struct FsGrep;

impl FsEdit {
    pub fn new() -> Self {
        Self {
            receipts: None,
            observation: None,
        }
    }

    /// Record each keyed edit so a process that dies after the write but before
    /// the tool result can be replayed instead of applied a second time.
    pub fn with_receipts(mut self, root: PathBuf, session: &str) -> Self {
        self.receipts = Some(Receipts::for_session(root, session));
        self
    }

    pub fn with_observation(mut self, observation: Arc<ObservedFiles>) -> Self {
        self.observation = Some(observation);
        self
    }
}

impl Default for FsEdit {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Deserialize)]
struct ReadArgs {
    path: String,
    #[serde(default)]
    offset: i64,
    #[serde(default)]
    limit: i64,
}

#[derive(Deserialize)]
struct WriteArgs {
    path: String,
    content: String,
    #[serde(default, rename = "idempotencyKey")]
    idempotency_key: String,
}

#[derive(Deserialize)]
struct EditArgs {
    path: String,
    old: String,
    new: String,
    #[serde(default)]
    replace_all: bool,
    #[serde(default, rename = "idempotencyKey")]
    idempotency_key: String,
}

#[derive(Deserialize)]
struct GlobArgs {
    pattern: String,
    #[serde(default)]
    path: String,
}

#[derive(Deserialize)]
struct GrepArgs {
    pattern: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    include: String,
    #[serde(default)]
    max_results: i64,
}

impl Tool for FsRead {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    /// Observing only: two of these may run at once without either seeing the
    /// other's half-finished work.
    fn parallel_safe(&self) -> bool {
        true
    }

    fn spec(&self) -> h_agent_llm::ToolSpec {
        h_agent_llm::ToolSpec {
            name: "fs_read".into(),
            description: "Read a text file from the workspace and return its raw contents. offset and limit are 1-based inclusive line numbers. Binary files are refused. Example: {\"path\":\"src/main.rs\",\"offset\":200,\"limit\":60}".into(),
            schema: json!({
                "type":"object",
                "properties":{
                    "path":{"type":"string","description":"File path relative to the workspace root."},
                    "offset":{"type":"integer","minimum":1,"description":"First line, 1-based. Default 1."},
                    "limit":{"type":"integer","minimum":1,"description":"Number of lines. Default: all remaining."},
                    "escalate":{"type":"boolean","description":"Set true only when this exact path is outside the workspace and must be read anyway. The operator is asked once; if approved, this one call may read outside. A refusal means nothing is read."}
                },
                "required":["path"],
                "additionalProperties":false
            }),
        }
    }

    fn call(&self, call: Call) -> Result {
        let args: ReadArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        if args.path.is_empty() {
            return Result::error(
                ERR_BAD_ARGS,
                "fs_read: path is required (a path relative to the workspace root)",
            );
        }
        if args.offset < 0 || args.limit < 0 {
            return Result::error(
                ERR_BAD_ARGS,
                format!("fs_read: offset and limit are 1-based positive line numbers (got offset={} limit={})", args.offset, args.limit),
            );
        }

        let absolute = match resolve_path(&call, &args.path) {
            Ok(path) => path,
            Err(result) => return result,
        };
        let rel = display_path(&call, &absolute);
        if let Some(observation) = &self.observation {
            // A missing path records an authoritative absence; a present file
            // records the hash of what the model just saw.
            let _ = observation.record_read(&absolute);
        }
        let metadata = match fs::metadata(&absolute) {
            Ok(meta) => meta,
            Err(err) => return path_error("fs_read", &rel, err),
        };
        if metadata.is_dir() {
            return Result::error(
                CODE_NOT_FOUND,
                format!(
                    "fs_read: {rel:?} is a directory, not a file; use fs_glob to list a directory"
                ),
            );
        }
        let (size, binary) = match sniff_binary(&absolute) {
            Ok(value) => value,
            Err(err) => return path_error("fs_read", &rel, err),
        };
        if binary {
            return Result::error(
                CODE_BINARY,
                format!("fs_read: {rel:?} is a binary file ({size} bytes) with a NUL byte in its first {BINARY_SNIFF_BYTES} bytes; refusing to dump binary data into the context. Use the shell tool to inspect it."),
            )
            .with_meta("bytes", json!(size));
        }

        let first = if args.offset == 0 {
            1
        } else {
            args.offset as usize
        };
        let last = if args.limit > 0 {
            first.saturating_add(args.limit as usize).saturating_sub(1)
        } else {
            usize::MAX
        };
        let budget = (DefaultLimits.max_bytes as usize).saturating_sub(OUTPUT_RESERVE);
        let (text, total, cut, cut_at) = match read_range(&absolute, first, last, budget) {
            Ok(value) => value,
            Err(err) => return path_error("fs_read", &rel, err),
        };

        let mut output = if text.is_empty() {
            if total == 0 {
                format!("({rel} is empty: 0 lines)")
            } else if first > total {
                format!("(offset {first} is past the end of {rel}, which has {total} lines)")
            } else {
                format!("(no lines selected: {rel} has {total} lines)")
            }
        } else {
            text
        };
        if cut {
            output.push_str(&format!("\n\n[truncated: {budget}-byte output budget reached at line {cut_at}; read a narrower range with offset/limit]"));
        }
        let (output, truncated) = truncate(&output, DefaultLimits);
        Result::ok(output)
            .with_meta("totalLines", json!(total))
            .with_meta("bytes", json!(size))
            .with_meta("startLine", json!(first))
            .with_truncated(cut || truncated)
    }
}

impl Tool for FsWrite {
    fn spec(&self) -> h_agent_llm::ToolSpec {
        let idempotency_line = if self.receipts.is_some() {
            "\n\nIdempotency: for a write whose crash-retry must not run twice, pass a stable \"idempotencyKey\". The first call records its result under that key; a later call with the same key, path and content returns the recorded result instead of writing again. If a previous call claimed the key but recorded no result, the tool refuses with `idempotency_ambiguous` — read the file before using a new key. Do not reuse a key for different content."
        } else {
            ""
        };
        let description = format!(
            "Create or overwrite a file with exactly this content; parents are created and identical bytes are a no-op.{idempotency_line}"
        );
        let mut schema = json!({
            "type":"object",
            "properties":{
                "path":{"type":"string"},
                "content":{"type":"string"},
                "escalate":{"type":"boolean","description":"Set true only when this exact path is outside the workspace and must be written anyway. The operator is asked once; if approved, this one call may write outside. A refusal means nothing is written."}
            },
            "required":["path","content"],
            "additionalProperties":false
        });
        if self.receipts.is_some() {
            if let Some(properties) = schema["properties"].as_object_mut() {
                properties.insert(
                    "idempotencyKey".into(),
                    json!({"type":"string","description":"Stable token for a crash-retried write. Reusing it returns the recorded result, or refuses when the outcome is unknown. 1-128 letters, digits, '.', '_', ':' or '-'."}),
                );
            }
        }
        h_agent_llm::ToolSpec {
            name: "fs_write".into(),
            description,
            schema,
        }
    }

    fn call(&self, call: Call) -> Result {
        let args: WriteArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        let idempotency_key = args.idempotency_key.trim().to_string();
        if idempotency_key.is_empty() {
            return self.run(&call, args);
        }
        let receipts = match &self.receipts {
            Some(receipts) => receipts,
            None => {
                return Result::error(
                    receipt::CODE_UNAVAILABLE,
                    "fs_write: idempotencyKey is not available in this turn: no receipt store is configured. Run without a key, or use a turn that has a data directory.",
                )
            }
        };
        if !receipt::valid_key(&idempotency_key) {
            return Result::error(
                ERR_BAD_ARGS,
                "fs_write: idempotencyKey must be 1-128 characters from letters, digits, '.', '_', ':' or '-'.",
            );
        }
        if args.path.is_empty() {
            return Result::error(
                ERR_BAD_ARGS,
                "fs_write: path is required (a path relative to the workspace root)",
            );
        }
        let workspace = if call.workspace.is_empty() {
            ".".to_string()
        } else {
            call.workspace.clone()
        };
        let scope = format!("fs_write:local:{}", call.approved_escalation);
        // The content is the command: a replay under the same key but different
        // bytes is a conflict, not the same write.
        let command = json!({"path": &args.path, "content": &args.content}).to_string();
        match receipts.begin(&workspace, &idempotency_key, &scope, &command) {
            Ok(Lookup::Fresh(claim)) => {
                let result = self.run(&call, args);
                receipt::Claim::finish_tool(
                    claim,
                    result,
                    "the write finished",
                    "Read the file and use a new key only if you intend to write it again.",
                )
            }
            Ok(Lookup::Finished(mut result)) => {
                result.meta.insert("idempotentReplay".into(), json!(true));
                result
            }
            Ok(Lookup::Ambiguous) => Result::error(
                receipt::CODE_AMBIGUOUS,
                "fs_write: this idempotencyKey was claimed but no result was recorded; the write may have happened. Read the file before doing anything else. Nothing was written now. Use a new key only if you intend to write it again.",
            ),
            Ok(Lookup::Conflict) => Result::error(
                receipt::CODE_CONFLICT,
                "fs_write: this idempotencyKey was already used for a different path or content. Nothing was written. Use a different key for this operation.",
            ),
            Ok(Lookup::Unreadable(reason)) => Result::error(
                receipt::CODE_AMBIGUOUS,
                format!(
                    "fs_write: the receipt for this idempotencyKey cannot be read ({reason}); the previous outcome is unknown and nothing was written now. Read the file instead of guessing."
                ),
            ),
            Err(err) => Result::error(
                receipt::CODE_AMBIGUOUS,
                format!("fs_write: could not claim idempotencyKey: {err}. Nothing was written."),
            ),
        }
    }
}

impl FsWrite {
    fn run(&self, call: &Call, args: WriteArgs) -> Result {
        if args.path.is_empty() {
            return Result::error(
                ERR_BAD_ARGS,
                "fs_write: path is required (a path relative to the workspace root)",
            );
        }
        let absolute = match resolve_path(call, &args.path) {
            Ok(path) => path,
            Err(result) => return result,
        };
        let rel = display_path(call, &absolute);
        if let Ok(meta) = fs::metadata(&absolute) {
            if meta.is_dir() {
                return Result::error(
                    CODE_IO_ERROR,
                    format!("fs_write: {rel:?} is a directory; pass a file path"),
                );
            }
        }
        if let Some(observation) = &self.observation {
            if let Err(error) = observation.check_write(&absolute, &rel) {
                return Result::error(error.code, error.message);
            }
        }
        let bytes = args.content.as_bytes();
        // A retry after a crash may re-issue the same write. If the bytes on disk
        // already equal the request, the side effect happened: do not write again,
        // do not create a second checkpoint, and say plainly that nothing changed.
        // This is what makes fs_write replay-safe without guessing at the model's
        // intent.
        if let Ok(existing) = fs::read(&absolute) {
            if existing == bytes {
                if let Some(observation) = &self.observation {
                    observation.record_written(&absolute, bytes);
                }
                return Result::ok(format!(
                    "{} already has the requested content ({} bytes); nothing was written",
                    rel,
                    bytes.len()
                ))
                .with_meta("bytes", json!(bytes.len()))
                .with_meta("path", json!(rel))
                .with_meta("unchanged", json!(true));
            }
        }
        let checkpoint = if crate::path::rel(&call.workspace, &absolute).is_some() {
            match checkpoint::before_write(
                &call.workspace,
                std::slice::from_ref(&rel),
                "fs_write",
            ) {
                Ok(checkpoint) => Some(checkpoint),
                Err(error) => {
                    return Result::error(
                        error.code(),
                        format!(
                            "fs_write: could not create a checkpoint before writing {rel:?}: {error}; nothing was written"
                        ),
                    )
                }
            }
        } else {
            // An approved escalation may name a path outside the workspace. The
            // checkpoint store is workspace-scoped by design, so that write is
            // explicit and un-undoable rather than silently pretending to be
            // covered. The approval is the authorization; the lack of a
            // checkpoint is reported below in the result.
            None
        };
        if let Some(parent) = absolute.parent() {
            if let Err(err) = fs::create_dir_all(parent) {
                return path_error("fs_write", &rel, err);
            }
        }
        // Read what is there before replacing it: this call is the only place
        // that ever holds both texts, so it is the only place that can say
        // which lines the write touched. A file that exists but cannot be read
        // as text gets no answer rather than a wrong one — "all lines are new"
        // about a file that was already there would be a claim nobody made.
        let existed = fs::metadata(&absolute).is_ok();
        let before = fs::read(&absolute)
            .ok()
            .and_then(|raw| String::from_utf8(raw).ok());
        if existed && before.is_none() {
            // Keep going: the write itself is still the caller's intent. Only
            // the line report is withheld.
        }
        let previous = before.as_deref().unwrap_or_default();
        let readable = !existed || before.is_some();

        if let Err(err) = write_atomic(&absolute, bytes) {
            return path_error("fs_write", &rel, err);
        }
        if let Some(observation) = &self.observation {
            observation.record_written(&absolute, bytes);
        }
        let mut result = Result::ok(format!("wrote {} bytes to {rel}", bytes.len()))
            .with_meta("bytes", json!(bytes.len()))
            .with_meta("path", json!(rel));
        if let Some(checkpoint) = checkpoint {
            result = result.with_meta("checkpoint", json!(checkpoint.id));
        } else {
            result = result.with_meta("checkpointSkipped", json!("outside_workspace"));
        }
        if readable {
            if let Some(change) = lines::changed(previous, &args.content) {
                result = result.with_meta("lines", change.to_json());
            }
        }
        result
    }
}

impl Tool for FsEdit {
    fn spec(&self) -> h_agent_llm::ToolSpec {
        let idempotency_line = if self.receipts.is_some() {
            "\n\nIdempotency: for an edit whose crash-retry must not apply twice, pass a stable \"idempotencyKey\". The first call records its result under that key; a later call with the same key, path and texts returns the recorded result instead of editing again. If a previous call claimed the key but recorded no result, the tool refuses with `idempotency_ambiguous` — read the file before using a new key. Do not reuse a key for a different edit."
        } else {
            ""
        };
        let description = format!(
            "Replace exact text inside an existing file. old is byte-for-byte; pass replaceAll:true when it occurs more than once. Example: {{\"path\":\"src/main.rs\",\"old\":\"return nil\",\"new\":\"return Ok(())\"}}{idempotency_line}"
        );
        let mut schema = json!({
            "type":"object",
            "properties":{
                "path":{"type":"string"},
                "old":{"type":"string"},
                "new":{"type":"string"},
                "replaceAll":{"type":"boolean"},
                "escalate":{"type":"boolean","description":"Set true only when this exact path is outside the workspace and must be edited anyway. The operator is asked once; if approved, this one call may write outside. A refusal means nothing is changed."}
            },
            "required":["path","old","new"],
            "additionalProperties":false
        });
        if self.receipts.is_some() {
            if let Some(properties) = schema["properties"].as_object_mut() {
                properties.insert(
                    "idempotencyKey".into(),
                    json!({"type":"string","description":"Stable token for a crash-retried edit. Reusing it returns the recorded result, or refuses when the outcome is unknown. 1-128 letters, digits, '.', '_', ':' or '-'."}),
                );
            }
        }
        h_agent_llm::ToolSpec {
            name: "fs_edit".into(),
            description,
            schema,
        }
    }

    fn call(&self, call: Call) -> Result {
        let args: EditArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        let idempotency_key = args.idempotency_key.trim().to_string();
        if idempotency_key.is_empty() {
            return self.run(&call, args);
        }
        let receipts = match &self.receipts {
            Some(receipts) => receipts,
            None => {
                return Result::error(
                    receipt::CODE_UNAVAILABLE,
                    "fs_edit: idempotencyKey is not available in this turn: no receipt store is configured. Run without a key, or use a turn that has a data directory.",
                )
            }
        };
        if !receipt::valid_key(&idempotency_key) {
            return Result::error(
                ERR_BAD_ARGS,
                "fs_edit: idempotencyKey must be 1-128 characters from letters, digits, '.', '_', ':' or '-'.",
            );
        }
        if args.path.is_empty() {
            return Result::error(
                ERR_BAD_ARGS,
                "fs_edit: path is required (a path relative to the workspace root)",
            );
        }
        if args.old.is_empty() {
            return Result::error(
                ERR_BAD_ARGS,
                "fs_edit: old is empty; nothing to match. Use fs_write to create or replace a whole file.",
            );
        }
        let workspace = if call.workspace.is_empty() {
            ".".to_string()
        } else {
            call.workspace.clone()
        };
        let scope = format!("fs_edit:local:{}", call.approved_escalation);
        let command = json!({
            "path": &args.path,
            "old": &args.old,
            "new": &args.new,
            "replaceAll": args.replace_all,
        })
        .to_string();
        match receipts.begin(&workspace, &idempotency_key, &scope, &command) {
            Ok(Lookup::Fresh(claim)) => {
                let result = self.run(&call, args);
                receipt::Claim::finish_tool(
                    claim,
                    result,
                    "the edit finished",
                    "Read the file and use a new key only if you intend to edit it again.",
                )
            }
            Ok(Lookup::Finished(mut result)) => {
                result.meta.insert("idempotentReplay".into(), json!(true));
                result
            }
            Ok(Lookup::Ambiguous) => Result::error(
                receipt::CODE_AMBIGUOUS,
                "fs_edit: this idempotencyKey was claimed but no result was recorded; the edit may have happened. Read the file before doing anything else. Nothing was edited now. Use a new key only if you intend to edit it again.",
            ),
            Ok(Lookup::Conflict) => Result::error(
                receipt::CODE_CONFLICT,
                "fs_edit: this idempotencyKey was already used for a different path or edit. Nothing was changed. Use a different key for this operation.",
            ),
            Ok(Lookup::Unreadable(reason)) => Result::error(
                receipt::CODE_AMBIGUOUS,
                format!(
                    "fs_edit: the receipt for this idempotencyKey cannot be read ({reason}); the previous outcome is unknown and nothing was changed now. Read the file instead of guessing."
                ),
            ),
            Err(err) => Result::error(
                receipt::CODE_AMBIGUOUS,
                format!("fs_edit: could not claim idempotencyKey: {err}. Nothing was changed."),
            ),
        }
    }
}

impl FsEdit {
    fn run(&self, call: &Call, args: EditArgs) -> Result {
        if args.path.is_empty() {
            return Result::error(
                ERR_BAD_ARGS,
                "fs_edit: path is required (a path relative to the workspace root)",
            );
        }
        if args.old.is_empty() {
            return Result::error(ERR_BAD_ARGS, "fs_edit: old is empty; nothing to match. Use fs_write to create or replace a whole file.");
        }
        let absolute = match resolve_path(call, &args.path) {
            Ok(path) => path,
            Err(result) => return result,
        };
        let rel = display_path(call, &absolute);
        if let Some(observation) = &self.observation {
            if let Err(error) = observation.check_present(&absolute, &rel, "fs_edit") {
                return Result::error(error.code, error.message);
            }
        }
        let metadata = match fs::metadata(&absolute) {
            Ok(meta) => meta,
            Err(err) => return path_error("fs_edit", &rel, err),
        };
        if metadata.is_dir() {
            return Result::error(
                CODE_NOT_FOUND,
                format!("fs_edit: {rel:?} is a directory, not a file"),
            );
        }
        let raw = match fs::read(&absolute) {
            Ok(raw) => raw,
            Err(err) => return path_error("fs_edit", &rel, err),
        };
        let content = String::from_utf8_lossy(&raw).into_owned();
        let count = content.matches(&args.old).count();
        if count == 0 {
            return edit_not_found(&rel, &content, &args.old);
        }
        if count > 1 && !args.replace_all {
            let (lines, total) = occurrences(&content, &args.old, 20);
            return Result::error(
                CODE_AMBIGUOUS,
                format!("fs_edit: old text occurs {total} times in {rel} (at lines {}); pass replaceAll:true to replace every occurrence, or include more surrounding lines so old is unique", format_lines(&lines, total)),
            );
        }
        let updated = if args.replace_all {
            content.replace(&args.old, &args.new)
        } else {
            content.replacen(&args.old, &args.new, 1)
        };
        let replacements = if args.replace_all { count } else { 1 };
        let checkpoint = if crate::path::rel(&call.workspace, &absolute).is_some() {
            match checkpoint::before_write(
                &call.workspace,
                std::slice::from_ref(&rel),
                "fs_edit",
            ) {
                Ok(checkpoint) => Some(checkpoint),
                Err(error) => {
                    return Result::error(
                        error.code(),
                        format!(
                            "fs_edit: could not create a checkpoint before editing {rel:?}: {error}; nothing was written"
                        ),
                    )
                }
            }
        } else {
            None
        };
        if let Err(err) = write_atomic(&absolute, updated.as_bytes()) {
            return path_error("fs_edit", &rel, err);
        }
        if let Some(observation) = &self.observation {
            observation.record_written(&absolute, updated.as_bytes());
        }
        let mut result = Result::ok(format!("replaced {replacements} occurrence(s) in {rel}"))
            .with_meta("replacements", json!(replacements))
            .with_meta("path", json!(rel));
        if let Some(checkpoint) = checkpoint {
            result = result.with_meta("checkpoint", json!(checkpoint.id));
        } else {
            result = result.with_meta("checkpointSkipped", json!("outside_workspace"));
        }
        // Both texts are in hand right here; the caller downstream will only
        // ever see the second one.
        if let Some(change) = lines::changed(&content, &updated) {
            result = result.with_meta("lines", change.to_json());
        }
        result
    }
}

impl Tool for FsGlob {
    /// Walking a tree can outlast any conversation; the loop below checks the
    /// deadline the executor stamped and stops between files.
    fn timeout(&self) -> Option<Duration> {
        Some(GLOB_BUDGET)
    }

    /// Observing only: two of these may run at once without either seeing the
    /// other's half-finished work.
    fn parallel_safe(&self) -> bool {
        true
    }

    fn spec(&self) -> h_agent_llm::ToolSpec {
        h_agent_llm::ToolSpec {
            name: "fs_glob".into(),
            description: "Find files by name or path pattern. A pattern with no slash matches base names at any depth; ** crosses directories. Sorted, at most 500 matches. Example: {\"pattern\":\"**/*_test.go\",\"path\":\"src\"}".into(),
            schema: json!({
                "type":"object",
                "properties":{
                    "pattern":{"type":"string"},
                    "path":{"type":"string"},
                    "escalate":{"type":"boolean","description":"Set true only when this exact search root is outside the workspace and must be searched anyway. The operator is asked once; if approved, this one call may read outside. A refusal means nothing is read."}
                },
                "required":["pattern"],
                "additionalProperties":false
            }),
        }
    }

    fn call(&self, call: Call) -> Result {
        let args: GlobArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        let pattern = normalize_pattern(&args.pattern);
        if pattern.is_empty() {
            return Result::error(
                ERR_BAD_ARGS,
                "fs_glob: pattern is required, e.g. \"**/*.go\"",
            );
        }
        if let Err(err) = validate_glob(&pattern) {
            return Result::error(
                ERR_BAD_ARGS,
                format!("fs_glob: invalid pattern {:?}: {err}", args.pattern),
            );
        }
        let root = match resolve_path(&call, &args.path) {
            Ok(path) => path,
            Err(result) => return result,
        };
        let root_rel = display_path(&call, &root);
        let metadata = match fs::metadata(&root) {
            Ok(meta) => meta,
            Err(err) => return path_error("fs_glob", &root_rel, err),
        };
        let mut matches = Vec::new();
        if metadata.is_dir() {
            let mut files = Vec::new();
            if let Err(err) = collect_files(&root, &mut files) {
                return path_error("fs_glob", &root_rel, err);
            }
            for file in files {
                if call.remaining().is_some_and(|left| left.is_zero()) {
                    return Result::error(
                        CODE_TIMEOUT,
                        format!(
                            "fs_glob: stopped after its {}s budget; {} matches were collected so far, which may be incomplete. Narrow the pattern or the path",
                            GLOB_BUDGET.as_secs(),
                            matches.len()
                        ),
                    );
                }
                let rel = file
                    .strip_prefix(&root)
                    .map(|path| path.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_default();
                if glob_match(&pattern, &rel) {
                    matches.push(display_path(&call, &file));
                }
            }
        } else if glob_match(&pattern, &root_rel) {
            matches.push(root_rel.clone());
        }
        matches.sort();
        matches.dedup();
        let truncated = matches.len() > GLOB_MAX_RESULTS;
        matches.truncate(GLOB_MAX_RESULTS);
        if matches.is_empty() {
            return Result::ok(format!(
                "no files matched {:?} under {}",
                args.pattern, root_rel
            ))
            .with_meta("matches", json!(0));
        }
        let mut output = matches.join("\n");
        if truncated {
            output.push_str(&format!("\n[truncated: showing the first {GLOB_MAX_RESULTS} matches; narrow the pattern or path]"));
        }
        let (output, cut) = truncate(&output, DefaultLimits);
        Result::ok(output)
            .with_truncated(truncated || cut)
            .with_meta("matches", json!(matches.len()))
    }
}

impl Tool for FsGrep {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    /// A search can walk a large tree; the loop below checks the deadline between
    /// files and hands back what it found instead of pretending it finished.
    fn timeout(&self) -> Option<Duration> {
        Some(GREP_BUDGET)
    }

    /// Observing only: two of these may run at once without either seeing the
    /// other's half-finished work.
    fn parallel_safe(&self) -> bool {
        true
    }

    fn spec(&self) -> h_agent_llm::ToolSpec {
        h_agent_llm::ToolSpec {
            name: "fs_grep".into(),
            description: "Search file contents line by line and return matches as path:line: text. RE2 syntax is supported (no lookaround or backreferences). Binary files and files over 2 MB are skipped. Example: {\"pattern\":\"func Test\",\"include\":\"*_test.go\"}".into(),
            schema: json!({
                "type":"object",
                "properties":{
                    "pattern":{"type":"string"},
                    "path":{"type":"string"},
                    "include":{"type":"string"},
                    "maxResults":{"type":"integer","minimum":1},
                    "escalate":{"type":"boolean","description":"Set true only when this exact search root is outside the workspace and must be searched anyway. The operator is asked once; if approved, this one call may read outside. A refusal means nothing is read."}
                },
                "required":["pattern"],
                "additionalProperties":false
            }),
        }
    }

    fn call(&self, call: Call) -> Result {
        let args: GrepArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        if args.pattern.is_empty() {
            return Result::error(
                ERR_BAD_ARGS,
                "fs_grep: pattern is required (a Go/RE2 regular expression)",
            );
        }
        let regex = match Regex::new(&args.pattern) {
            Ok(regex) => regex,
            Err(err) => return Result::error(ERR_BAD_ARGS, format!("fs_grep: invalid regexp {:?}: {err} (Go uses RE2 syntax: lookahead/lookbehind and backreferences are not supported)", args.pattern)),
        };
        if args.max_results < 0 {
            return Result::error(
                ERR_BAD_ARGS,
                format!(
                    "fs_grep: maxResults must be positive, got {}",
                    args.max_results
                ),
            );
        }
        let max_results = if args.max_results == 0 {
            GREP_DEFAULT_MAX
        } else {
            args.max_results as usize
        };
        if !args.include.is_empty() {
            let include = normalize_pattern(&args.include);
            if let Err(err) = validate_glob(&include) {
                return Result::error(
                    ERR_BAD_ARGS,
                    format!("fs_grep: invalid include {:?}: {err}", args.include),
                );
            }
        }

        let root = match resolve_path(&call, &args.path) {
            Ok(path) => path,
            Err(result) => return result,
        };
        let root_rel = display_path(&call, &root);
        let metadata = match fs::metadata(&root) {
            Ok(meta) => meta,
            Err(err) => return path_error("fs_grep", &root_rel, err),
        };
        let budget = (DefaultLimits.max_bytes as usize).saturating_sub(OUTPUT_RESERVE);
        let mut files = Vec::new();
        if metadata.is_dir() {
            if let Err(err) = collect_files(&root, &mut files) {
                return path_error("fs_grep", &root_rel, err);
            }
        } else {
            files.push(root.clone());
        }

        let mut output = String::new();
        let mut count = 0usize;
        let mut cap_reason = String::new();
        'files: for file in files {
            if call.remaining().is_some_and(|left| left.is_zero()) {
                let partial = if output.is_empty() {
                    "no matches were found before it ran out".to_string()
                } else {
                    format!("what it found so far, which may be incomplete:\n{output}")
                };
                return Result::error(
                    CODE_TIMEOUT,
                    format!(
                        "fs_grep: stopped after its {}s budget. Here is {partial}",
                        GREP_BUDGET.as_secs()
                    ),
                );
            }
            let rel_to_root = file
                .strip_prefix(&root)
                .map(|path| path.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| ".".to_string());
            if !args.include.is_empty()
                && !glob_match(&normalize_pattern(&args.include), &rel_to_root)
            {
                continue;
            }
            let size = match fs::metadata(&file) {
                Ok(meta) if meta.len() <= GREP_MAX_FILE_BYTES => meta.len(),
                Ok(_) => continue,
                Err(_) => continue,
            };
            let text = match read_text_file(&file, size) {
                Some(text) => text,
                None => continue,
            };
            for (index, line) in text.split('\n').enumerate() {
                if !regex.is_match(line.trim_end_matches('\r')) {
                    continue;
                }
                output.push_str(&format!(
                    "{}:{}: {}\n",
                    display_path(&call, &file),
                    index + 1,
                    line
                ));
                count += 1;
                if count >= max_results {
                    cap_reason = format!("maxResults={max_results}");
                    break 'files;
                }
                if output.len() >= budget {
                    cap_reason = "output byte budget".to_string();
                    break 'files;
                }
            }
        }

        if count == 0 {
            return Result::ok(format!(
                "no matches for {:?} under {}",
                args.pattern, root_rel
            ))
            .with_meta("matches", json!(0))
            .with_meta("maxResults", json!(max_results));
        }
        if !cap_reason.is_empty() {
            output.push_str(&format!(
                "[truncated: stopped at {cap_reason}; raise maxResults or narrow path/include]\n"
            ));
        }
        let (output, cut) = truncate(&output, DefaultLimits);
        Result::ok(output)
            .with_truncated(!cap_reason.is_empty() || cut)
            .with_meta("matches", json!(count))
            .with_meta("maxResults", json!(max_results))
    }
}

trait WithTruncated {
    fn with_truncated(self, truncated: bool) -> Self;
}

impl WithTruncated for Result {
    fn with_truncated(mut self, truncated: bool) -> Self {
        self.truncated = truncated;
        self
    }
}

pub(crate) fn resolve_path(call: &Call, raw: &str) -> std::result::Result<PathBuf, Result> {
    let resolved = if call.approved_escalation {
        crate::path::resolve_unconfined(&call.workspace, raw)
    } else {
        crate::path::resolve(&call.workspace, raw)
    };
    match resolved {
        Ok(path) => Ok(path),
        Err(err) if crate::path::is_outside(&err) => {
            if call.requests_escalation() {
                Err(Result::error(
                    CODE_ESCALATION,
                    format!(
                        "{}: path {raw:?} is outside the workspace {}; escalation requested but not approved. The operator must approve this one call; without that proof the path is not opened",
                        call.name, call.workspace
                    ),
                ))
            } else {
                Err(Result::error(
                    CODE_OUTSIDE_WORKSPACE,
                    format!("{}: path {raw:?} is outside the workspace; use a path relative to the workspace root ({})", call.name, call.workspace),
                ))
            }
        }
        Err(err) => Err(Result::error(
            CODE_IO_ERROR,
            format!("{}: path {raw:?}: {err}", call.name),
        )),
    }
}

pub(crate) fn display_path(call: &Call, path: &Path) -> String {
    crate::path::rel(&call.workspace, path).unwrap_or_else(|| crate::path::absolute_display(path))
}

fn path_error(op: &str, path: &str, err: io::Error) -> Result {
    match err.kind() {
        io::ErrorKind::NotFound => {
            Result::error(CODE_NOT_FOUND, format!("{op}: {path:?} not found"))
        }
        io::ErrorKind::PermissionDenied => {
            Result::error(CODE_DENIED, format!("{op}: {path:?}: permission denied"))
        }
        _ => Result::error(CODE_IO_ERROR, format!("{op}: {path:?}: {err}")),
    }
}

fn sniff_binary(path: &Path) -> io::Result<(u64, bool)> {
    let size = fs::metadata(path)?.len();
    let mut file = File::open(path)?;
    let mut buffer = [0u8; BINARY_SNIFF_BYTES];
    let read = file.read(&mut buffer)?;
    Ok((size, buffer[..read].contains(&0)))
}

fn read_range(
    path: &Path,
    first: usize,
    last: usize,
    budget: usize,
) -> io::Result<(String, usize, bool, usize)> {
    let file = File::open(path)?;
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    let mut out = String::new();
    let mut total = 0usize;
    let mut cut = false;
    let mut cut_at = 0usize;
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        total += 1;
        if total < first || total > last {
            continue;
        }
        let room = budget.saturating_sub(out.len());
        if room == 0 {
            if !cut {
                cut = true;
                cut_at = total;
            }
            continue;
        }
        if line.len() > room {
            let mut size = room;
            while size > 0 && std::str::from_utf8(&line[..size]).is_err() {
                size -= 1;
            }
            out.push_str(std::str::from_utf8(&line[..size]).unwrap_or(""));
            if !cut {
                cut = true;
                cut_at = total;
            }
            continue;
        }
        out.push_str(&String::from_utf8_lossy(&line));
    }
    Ok((out, total, cut, cut_at))
}

fn read_text_file(path: &Path, _size: u64) -> Option<String> {
    let raw = fs::read(path).ok()?;
    if raw.iter().take(BINARY_SNIFF_BYTES).any(|byte| *byte == 0) {
        return None;
    }
    Some(String::from_utf8_lossy(&raw).into_owned())
}

fn edit_not_found(rel: &str, content: &str, old: &str) -> Result {
    if content.contains("\r\n") {
        let normalized = content.replace("\r\n", "\n");
        let old_normalized = old.replace("\r\n", "\n");
        let (lines, total) = occurrences(&normalized, &old_normalized, 20);
        if total > 0 {
            return Result::error(
                CODE_NOT_FOUND,
                format!("fs_edit: old text not found byte-for-byte in {rel}: the file uses CRLF (\\r\\n) line endings and old does not match them. With CRLF normalised the text appears at lines {}. Re-issue the edit with \\r\\n line endings in old, or rewrite the file with fs_write.", format_lines(&lines, total)),
            );
        }
    }
    let (lines, total) = trimmed_occurrences(content, old, 20);
    if total > 0 {
        return Result::error(
            CODE_NOT_FOUND,
            format!("fs_edit: old text not found byte-for-byte in {rel}, but a whitespace-insensitive match was found at lines {} — check indentation (spaces vs tabs) and trailing whitespace. Re-read the file with fs_read and copy the exact bytes.", format_lines(&lines, total)),
        );
    }
    Result::error(CODE_NOT_FOUND, format!("fs_edit: old text not found in {rel}. Read the file with fs_read first and copy the exact bytes (including indentation and line endings), or use fs_write to replace the whole file."))
}

fn occurrences(content: &str, needle: &str, max: usize) -> (Vec<usize>, usize) {
    if needle.is_empty() {
        return (Vec::new(), 0);
    }
    let mut lines = Vec::new();
    let mut total = 0usize;
    for (index, _) in content.match_indices(needle) {
        total += 1;
        if lines.len() < max {
            lines.push(1 + content[..index].matches('\n').count());
        }
    }
    (lines, total)
}

fn trimmed_occurrences(content: &str, old: &str, max: usize) -> (Vec<usize>, usize) {
    let normalized_file = content.replace("\r\n", "\n");
    let file_lines: Vec<&str> = normalized_file.split('\n').collect();
    let normalized_old = old.replace("\r\n", "\n");
    let old_lines: Vec<&str> = normalized_old.split('\n').collect();
    let old_lines: Vec<&str> = old_lines
        .into_iter()
        .take_while(|line| !line.trim().is_empty())
        .collect();
    if old_lines.is_empty() {
        return (Vec::new(), 0);
    }
    let mut starts = Vec::new();
    let mut total = 0usize;
    for start in 0..=file_lines.len().saturating_sub(old_lines.len()) {
        let matched = old_lines
            .iter()
            .enumerate()
            .all(|(index, old_line)| file_lines[start + index].trim() == old_line.trim());
        if matched {
            total += 1;
            if starts.len() < max {
                starts.push(start + 1);
            }
        }
    }
    (starts, total)
}

fn format_lines(lines: &[usize], total: usize) -> String {
    let mut text = lines
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    if total > lines.len() {
        text.push_str(&format!(" (and {} more)", total - lines.len()));
    }
    text
}

pub(crate) fn normalize_pattern(pattern: &str) -> String {
    let mut text = pattern.trim().replace('\\', "/");
    while let Some(rest) = text.strip_prefix("./") {
        text = rest.to_string();
    }
    while let Some(rest) = text.strip_prefix('/') {
        text = rest.to_string();
    }
    text
}

pub(crate) fn validate_glob(pattern: &str) -> std::result::Result<(), String> {
    for segment in pattern.split('/') {
        if segment.is_empty() || segment == "**" {
            continue;
        }
        let mut chars = segment.chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                '\\' if chars.peek().is_none() => return Err("syntax error in pattern".into()),
                '[' => {
                    let mut closed = false;
                    for inner in chars.by_ref() {
                        if inner == ']' {
                            closed = true;
                            break;
                        }
                    }
                    if !closed {
                        return Err("syntax error in pattern".into());
                    }
                }
                _ => {}
            }
        }
    }
    Ok(())
}

pub(crate) fn glob_match(pattern: &str, relative: &str) -> bool {
    if pattern.is_empty() || relative.is_empty() {
        return false;
    }
    if !pattern.contains('/') {
        let base = relative.rsplit('/').next().unwrap_or(relative);
        return match_segment(pattern, base);
    }
    let pattern_parts: Vec<&str> = pattern.split('/').collect();
    let name_parts: Vec<&str> = relative.split('/').collect();
    match_segments(&pattern_parts, &name_parts)
}

fn match_segments(pattern: &[&str], name: &[&str]) -> bool {
    if pattern.is_empty() {
        return name.is_empty();
    }
    if pattern[0] == "**" {
        return (0..=name.len()).any(|index| match_segments(&pattern[1..], &name[index..]));
    }
    if name.is_empty() {
        return false;
    }
    match_segment(pattern[0], name[0]) && match_segments(&pattern[1..], &name[1..])
}

fn match_segment(pattern: &str, name: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let name: Vec<char> = name.chars().collect();
    match_chars(&pattern, &name)
}

fn match_chars(pattern: &[char], name: &[char]) -> bool {
    if pattern.is_empty() {
        return name.is_empty();
    }
    match pattern[0] {
        '*' => (0..=name.len()).any(|index| match_chars(&pattern[1..], &name[index..])),
        '?' => !name.is_empty() && match_chars(&pattern[1..], &name[1..]),
        '[' => {
            if name.is_empty() {
                return false;
            }
            let end = match pattern.iter().position(|ch| *ch == ']') {
                Some(end) if end > 1 => end,
                _ => return false,
            };
            let class = &pattern[1..end];
            let negated = class.first() == Some(&'!') || class.first() == Some(&'^');
            let body = if negated { &class[1..] } else { class };
            let matched = class_matches(body, name[0]);
            matched != negated && match_chars(&pattern[end + 1..], &name[1..])
        }
        '\\' => {
            pattern.len() >= 2
                && !name.is_empty()
                && pattern[1] == name[0]
                && match_chars(&pattern[2..], &name[1..])
        }
        literal => !name.is_empty() && literal == name[0] && match_chars(&pattern[1..], &name[1..]),
    }
}

fn class_matches(class: &[char], ch: char) -> bool {
    let mut index = 0;
    while index < class.len() {
        if index + 2 < class.len() && class[index + 1] == '-' {
            if class[index] <= ch && ch <= class[index + 2] {
                return true;
            }
            index += 3;
        } else {
            if class[index] == ch {
                return true;
            }
            index += 1;
        }
    }
    false
}

fn collect_files(root: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    let mut entries = fs::read_dir(root)?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if SKIP_DIRS.contains(&name.as_ref()) {
                continue;
            }
            collect_files(&path, out)?;
        } else if kind.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_five_path_tools_advertise_escalation() {
        let edit = FsEdit::new();
        let write = FsWrite::new();
        let tools: [&dyn Tool; 5] = [&FsRead::new(), &write, &edit, &FsGlob, &FsGrep];
        for tool in tools {
            let spec = tool.spec();
            assert_eq!(
                spec.schema["properties"]["escalate"]["type"], "boolean",
                "{} must advertise the one-call outside-path request",
                spec.name
            );
        }
    }

    #[test]
    fn regex_supports_anchors_and_quantifiers() {
        let re = Regex::new("^foo.*bar$").expect("valid regex");
        assert!(re.is_match("foo xyz bar"));
        assert!(!re.is_match("xfoo bar"));

        let re = Regex::new("colou?r").expect("valid regex");
        assert!(re.is_match("color"));
        assert!(re.is_match("colour"));
    }

    #[test]
    fn regex_supports_classes() {
        let re = Regex::new(r"^[a-z]+_[0-9]+$").expect("valid regex");
        assert!(re.is_match("alpha_123"));
        assert!(!re.is_match("Alpha_123"));
    }

    #[test]
    fn regex_supports_alternation() {
        let re = Regex::new("foo|bar").expect("valid regex");
        assert!(re.is_match("a foo here"));
        assert!(re.is_match("a bar here"));
        assert!(!re.is_match("baz"));
    }

    #[test]
    fn regex_supports_case_insensitive_flag() {
        let re = Regex::new("(?i)secret").expect("valid regex");
        assert!(re.is_match("SECRET here"));
    }

    #[test]
    fn regex_rejects_lookahead_with_re2_error_text() {
        let opener = "(";
        let marker = "?=";
        let pattern = format!("foo{opener}{marker}bar)");
        let err = Regex::new(&pattern).expect_err("lookahead is not RE2");
        let text = err.to_string();
        assert!(
            text.contains("look-around") || text.contains("lookahead"),
            "{text}"
        );
    }

    /// A scratch workspace, removed by the caller when it is done.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("agent-fs-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    #[cfg(unix)]
    #[test]
    fn atomic_write_keeps_the_existing_mode() {
        use std::os::unix::fs::PermissionsExt;

        let dir = scratch("write-mode");
        let target = dir.join("secret.txt");
        fs::write(&target, "old").expect("seed");
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).expect("mode");

        write_atomic(&target, b"new").expect("atomic write");

        let mode = fs::metadata(&target)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "the replacement kept the old file's mode");
        let _ = fs::remove_dir_all(&dir);
    }

    fn write_call(dir: &Path, args: serde_json::Value) -> Call {
        Call {
            id: "call-1".into(),
            name: "fs_write".into(),
            args,
            workspace: dir.to_string_lossy().into_owned(),
            approved_escalation: false,
            deadline: None,
        }
    }

    #[test]
    fn fs_write_says_which_lines_it_touched() {
        let dir = scratch("write-lines");
        fs::write(dir.join("a.txt"), "one\ntwo\nthree\n").expect("seed");
        let result = FsWrite::new().call(write_call(
            &dir,
            json!({"path": "a.txt", "content": "one\nTWO\nthree\n"}),
        ));
        assert!(!result.is_error, "{}", result.output);
        let meta = &result.meta;
        assert_eq!(meta["path"], "a.txt");
        assert_eq!(meta["lines"]["added"], 1);
        assert_eq!(meta["lines"]["removed"], 1);
        assert_eq!(meta["lines"]["ranges"][0]["from"], 2);
        assert_eq!(meta["lines"]["ranges"][0]["to"], 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fs_write_with_approved_escalation_writes_the_outside_path() {
        let dir = scratch("write-escalate");
        let outside = scratch("write-escalate-outside");
        let target = outside.join("approved.txt");
        let mut call = write_call(
            &dir,
            json!({
                "path": format!("../{}/approved.txt", outside.file_name().unwrap().to_string_lossy()),
                "content": "approved\n",
                "escalate": true
            }),
        );
        call.approved_escalation = true;
        let result = FsWrite::new().call(call);
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(fs::read_to_string(&target).expect("written"), "approved\n");
        assert!(
            result.meta["path"]
                .as_str()
                .is_some_and(|path| path.contains("approved.txt")),
            "outside path must be reported as written: {:?}",
            result.meta
        );
        assert!(
            !result.meta["path"]
                .as_str()
                .is_some_and(|path| path.starts_with("//?/")),
            "the verbatim prefix must not reach the transcript: {:?}",
            result.meta
        );
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn fs_write_without_approval_never_writes_outside() {
        let dir = scratch("write-no-escalate");
        let outside = scratch("write-no-escalate-outside");
        let mut call = write_call(
            &dir,
            json!({
                "path": format!("../{}/approved.txt", outside.file_name().unwrap().to_string_lossy()),
                "content": "must not exist\n",
                "escalate": true
            }),
        );
        call.approved_escalation = false;
        let result = FsWrite::new().call(call);
        assert!(result.is_error, "{}", result.output);
        assert_eq!(result.code, CODE_ESCALATION);
        assert!(!outside.exists() || fs::read_dir(&outside).unwrap().count() == 0);
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn fs_write_keeps_the_case_of_a_new_file_name() {
        // Windows compares paths case-insensitively, so the old relative-path
        // formatter lowercased the whole answer: a write to `NOTES.md` came back
        // as `notes.md` in both the text and the meta field.
        let dir = scratch("write-case");
        let result = FsWrite::new().call(write_call(
            &dir,
            json!({"path": "NOTES.md", "content": "# Notes\n"}),
        ));
        assert!(!result.is_error, "{}", result.output);
        assert!(result.output.contains("NOTES.md"), "{}", result.output);
        assert_eq!(result.meta["path"], "NOTES.md");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fs_write_of_a_new_file_says_every_line_is_new() {
        let dir = scratch("write-new");
        let result = FsWrite::new().call(write_call(
            &dir,
            json!({"path": "fresh.txt", "content": "a\nb\n"}),
        ));
        assert!(!result.is_error, "{}", result.output);
        let meta = &result.meta;
        assert_eq!(meta["lines"]["added"], 2);
        assert_eq!(meta["lines"]["removed"], 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fs_write_of_identical_bytes_reports_no_line_claim() {
        // Same content: there is nothing to point at, and "+0 −0" with no range
        // would be a row a reader cannot use.
        let dir = scratch("write-same");
        fs::write(dir.join("a.txt"), "same\n").expect("seed");
        let result = FsWrite::new().call(write_call(
            &dir,
            json!({"path": "a.txt", "content": "same\n"}),
        ));
        assert!(!result.is_error, "{}", result.output);
        let meta = &result.meta;
        assert!(meta.get("lines").is_none(), "{meta:?}");
        assert_eq!(meta["unchanged"], true, "{meta:?}");
        assert!(
            meta.get("checkpoint").is_none(),
            "a no-op write must not create a checkpoint: {meta:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fs_write_checkpoints_before_overwriting_and_restores_exactly() {
        let dir = scratch("write-checkpoint");
        fs::write(dir.join("a.txt"), "before\n").expect("seed");
        let result = FsWrite::new().call(write_call(
            &dir,
            json!({"path": "a.txt", "content": "after\n"}),
        ));
        assert!(!result.is_error, "{}", result.output);
        let id = result.meta["checkpoint"]
            .as_str()
            .expect("checkpoint id")
            .to_string();
        assert_eq!(
            fs::read_to_string(dir.join("a.txt")).expect("written"),
            "after\n"
        );

        let restore = checkpoint::CheckpointTool.call(Call {
            id: "restore-1".into(),
            name: "checkpoint".into(),
            args: json!({"action": "restore", "id": id}),
            workspace: dir.to_string_lossy().into_owned(),
            approved_escalation: false,
            deadline: None,
        });
        assert!(!restore.is_error, "{}", restore.output);
        assert_eq!(
            fs::read_to_string(dir.join("a.txt")).expect("restored"),
            "before\n"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn restoring_a_checkpoint_deletes_a_file_that_did_not_exist_before() {
        let dir = scratch("write-checkpoint-new");
        let result = FsWrite::new().call(write_call(
            &dir,
            json!({"path": "fresh.txt", "content": "created\n"}),
        ));
        assert!(!result.is_error, "{}", result.output);
        let id = result.meta["checkpoint"]
            .as_str()
            .expect("checkpoint id")
            .to_string();
        assert!(dir.join("fresh.txt").exists());

        let restore = checkpoint::CheckpointTool.call(Call {
            id: "restore-2".into(),
            name: "checkpoint".into(),
            args: json!({"action": "restore", "id": id}),
            workspace: dir.to_string_lossy().into_owned(),
            approved_escalation: false,
            deadline: None,
        });
        assert!(!restore.is_error, "{}", restore.output);
        assert!(!dir.join("fresh.txt").exists(), "a new file must disappear");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fs_edit_checkpoints_before_replacing_and_restores_exactly() {
        let dir = scratch("edit-checkpoint");
        fs::write(dir.join("a.txt"), "old\n").expect("seed");
        let call = Call {
            id: "edit-1".into(),
            name: "fs_edit".into(),
            args: json!({"path": "a.txt", "old": "old", "new": "new"}),
            workspace: dir.to_string_lossy().into_owned(),
            approved_escalation: false,
            deadline: None,
        };
        let result = FsEdit::new().call(call);
        assert!(!result.is_error, "{}", result.output);
        let id = result.meta["checkpoint"]
            .as_str()
            .expect("checkpoint id")
            .to_string();
        assert_eq!(
            fs::read_to_string(dir.join("a.txt")).expect("edited"),
            "new\n"
        );

        let restore = checkpoint::CheckpointTool.call(Call {
            id: "restore-3".into(),
            name: "checkpoint".into(),
            args: json!({"action": "restore", "id": id}),
            workspace: dir.to_string_lossy().into_owned(),
            approved_escalation: false,
            deadline: None,
        });
        assert!(!restore.is_error, "{}", restore.output);
        assert_eq!(
            fs::read_to_string(dir.join("a.txt")).expect("restored"),
            "old\n"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fs_edit_says_which_lines_it_touched() {
        let dir = scratch("edit-lines");
        fs::write(dir.join("a.txt"), "1\n2\n3\n4\n").expect("seed");
        let call = Call {
            id: "call-2".into(),
            name: "fs_edit".into(),
            args: json!({"path": "a.txt", "old": "4", "new": "four\nfive"}),
            workspace: dir.to_string_lossy().into_owned(),
            approved_escalation: false,
            deadline: None,
        };
        let result = FsEdit::new().call(call);
        assert!(!result.is_error, "{}", result.output);
        let meta = &result.meta;
        assert_eq!(meta["path"], "a.txt");
        assert_eq!(meta["lines"]["added"], 2);
        assert_eq!(meta["lines"]["removed"], 1);
        assert_eq!(meta["lines"]["ranges"][0]["from"], 4);
        assert_eq!(meta["lines"]["ranges"][0]["to"], 5);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_keyed_edit_replays_instead_of_editing_twice() {
        let dir = scratch("edit-receipt-replay");
        fs::write(dir.join("a.txt"), "old\n").expect("seed");
        let tool = FsEdit::new().with_receipts(dir.join("data").join("receipts"), "s1");
        let call = || Call {
            id: "edit-1".into(),
            name: "fs_edit".into(),
            args: json!({
                "path": "a.txt",
                "old": "old",
                "new": "new",
                "idempotencyKey": "edit-once",
            }),
            workspace: dir.to_string_lossy().into_owned(),
            approved_escalation: false,
            deadline: None,
        };
        let first = tool.call(call());
        assert!(!first.is_error, "{}", first.output);
        assert_eq!(first.meta["idempotentReplay"], false);
        assert_eq!(
            fs::read_to_string(dir.join("a.txt")).expect("edited"),
            "new\n"
        );

        // Running the edit again would fail with "old text not found". A replay
        // is the only way this can still be a success with one replacement.
        let second = tool.call(call());
        assert!(!second.is_error, "{}", second.output);
        assert_eq!(second.meta["idempotentReplay"], true);
        assert_eq!(second.meta["replacements"], 1);
        assert_eq!(
            fs::read_to_string(dir.join("a.txt")).expect("still edited once"),
            "new\n"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_keyed_edit_reused_for_another_edit_is_a_conflict() {
        let dir = scratch("edit-receipt-conflict");
        fs::write(dir.join("a.txt"), "old\n").expect("seed");
        let tool = FsEdit::new().with_receipts(dir.join("data").join("receipts"), "s1");
        let call = |new: &str| Call {
            id: "edit-1".into(),
            name: "fs_edit".into(),
            args: json!({
                "path": "a.txt",
                "old": "old",
                "new": new,
                "idempotencyKey": "same-key",
            }),
            workspace: dir.to_string_lossy().into_owned(),
            approved_escalation: false,
            deadline: None,
        };
        let first = tool.call(call("new"));
        assert!(!first.is_error, "{}", first.output);
        let second = tool.call(call("other"));
        assert!(second.is_error, "{}", second.output);
        assert_eq!(second.code, receipt::CODE_CONFLICT);
        assert_eq!(
            fs::read_to_string(dir.join("a.txt")).expect("unchanged"),
            "new\n"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_keyed_edit_without_a_receipt_store_is_refused() {
        let dir = scratch("edit-receipt-unavailable");
        fs::write(dir.join("a.txt"), "old\n").expect("seed");
        let call = Call {
            id: "edit-1".into(),
            name: "fs_edit".into(),
            args: json!({
                "path": "a.txt",
                "old": "old",
                "new": "new",
                "idempotencyKey": "no-store",
            }),
            workspace: dir.to_string_lossy().into_owned(),
            approved_escalation: false,
            deadline: None,
        };
        let result = FsEdit::new().call(call);
        assert!(result.is_error, "{}", result.output);
        assert_eq!(result.code, receipt::CODE_UNAVAILABLE);
        assert_eq!(
            fs::read_to_string(dir.join("a.txt")).expect("untouched"),
            "old\n"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fs_edit_advertises_the_key_only_with_receipts() {
        let bare = FsEdit::new();
        assert!(bare.spec().schema["properties"]["idempotencyKey"].is_null());
        assert!(!bare.spec().description.contains("Idempotency:"));

        let dir = scratch("edit-receipt-spec");
        let keyed = FsEdit::new().with_receipts(dir.join("receipts"), "s1");
        assert!(keyed.spec().schema["properties"]["idempotencyKey"].is_object());
        assert!(keyed.spec().description.contains("Idempotency:"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_keyed_write_replays_without_touching_the_file_again() {
        let dir = scratch("write-receipt-replay");
        let tool = FsWrite::new().with_receipts(dir.join("data").join("receipts"), "s1");
        let call = Call {
            id: "write-1".into(),
            name: "fs_write".into(),
            args: json!({
                "path": "a.txt",
                "content": "first\n",
                "idempotencyKey": "write-key",
            }),
            workspace: dir.to_string_lossy().into_owned(),
            approved_escalation: false,
            deadline: None,
        };
        let first = tool.call(call.clone());
        assert!(!first.is_error, "{}", first.output);
        assert_eq!(first.meta["idempotentReplay"], false, "{:?}", first.meta);
        assert_eq!(
            fs::read_to_string(dir.join("a.txt")).expect("written"),
            "first\n"
        );

        // Change the file behind the receipt. A replay must return the recorded
        // result and must not put the first content back.
        fs::write(dir.join("a.txt"), "changed outside\n").expect("outside change");
        let second = tool.call(call);
        assert!(!second.is_error, "{}", second.output);
        assert_eq!(second.meta["idempotentReplay"], true, "{:?}", second.meta);
        assert_eq!(
            fs::read_to_string(dir.join("a.txt")).expect("not rewritten"),
            "changed outside\n"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_keyed_write_reused_for_other_content_is_a_conflict() {
        let dir = scratch("write-receipt-conflict");
        let tool = FsWrite::new().with_receipts(dir.join("data").join("receipts"), "s1");
        let call = |content: &str| Call {
            id: "write-1".into(),
            name: "fs_write".into(),
            args: json!({
                "path": "a.txt",
                "content": content,
                "idempotencyKey": "same-key",
            }),
            workspace: dir.to_string_lossy().into_owned(),
            approved_escalation: false,
            deadline: None,
        };
        let first = tool.call(call("one\n"));
        assert!(!first.is_error, "{}", first.output);
        let second = tool.call(call("two\n"));
        assert!(second.is_error, "{}", second.output);
        assert_eq!(second.code, receipt::CODE_CONFLICT);
        assert_eq!(
            fs::read_to_string(dir.join("a.txt")).expect("unchanged"),
            "one\n"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_keyed_write_without_a_receipt_store_is_refused() {
        let dir = scratch("write-receipt-unavailable");
        let call = Call {
            id: "write-1".into(),
            name: "fs_write".into(),
            args: json!({
                "path": "a.txt",
                "content": "one\n",
                "idempotencyKey": "no-store",
            }),
            workspace: dir.to_string_lossy().into_owned(),
            approved_escalation: false,
            deadline: None,
        };
        let result = FsWrite::new().call(call);
        assert!(result.is_error, "{}", result.output);
        assert_eq!(result.code, receipt::CODE_UNAVAILABLE);
        assert!(!dir.join("a.txt").exists(), "nothing may be written");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fs_write_advertises_the_key_only_with_receipts() {
        let bare = FsWrite::new();
        assert!(bare.spec().schema["properties"]["idempotencyKey"].is_null());
        assert!(!bare.spec().description.contains("Idempotency:"));

        let dir = scratch("write-receipt-spec");
        let keyed = FsWrite::new().with_receipts(dir.join("receipts"), "s1");
        assert!(keyed.spec().schema["properties"]["idempotencyKey"].is_object());
        assert!(keyed.spec().description.contains("Idempotency:"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fs_grep_reports_invalid_pattern_with_re2_note() {
        let call = Call {
            id: "1".into(),
            name: "fs_grep".into(),
            args: json!({"pattern": "foo(?=bar)"}),
            workspace: ".".into(),
            approved_escalation: false,
            deadline: None,
        };
        let result = FsGrep.call(call);
        assert_eq!(result.code, ERR_BAD_ARGS);
        assert!(result.output.contains("invalid regexp"));
        assert!(result
            .output
            .contains("lookahead/lookbehind and backreferences are not supported"));
    }
    /// A budget of zero is the deterministic version of "the budget ran out":
    /// the loop must stop and say so rather than report a short search as whole.
    #[test]
    fn a_search_that_runs_out_of_budget_hands_back_what_it_had() {
        let dir = scratch("grep-budget");
        fs::write(dir.join("a.txt"), "needle\n").expect("write");
        let call = Call {
            id: "c1".into(),
            name: "fs_grep".into(),
            args: json!({"pattern": "needle"}),
            workspace: dir.to_string_lossy().into_owned(),
            approved_escalation: false,
            deadline: Some(std::time::Instant::now()),
        };
        let result = FsGrep.call(call);
        assert!(result.is_error, "{}", result.output);
        assert_eq!(result.code, CODE_TIMEOUT);
        assert!(
            result
                .output
                .contains("fs_grep: stopped after its 30s budget"),
            "{}",
            result.output
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_glob_that_runs_out_of_budget_says_how_many_it_had() {
        let dir = scratch("glob-budget");
        fs::write(dir.join("a.txt"), "x").expect("write");
        fs::write(dir.join("b.txt"), "x").expect("write");
        let call = Call {
            id: "c1".into(),
            name: "fs_glob".into(),
            args: json!({"pattern": "**/*.txt"}),
            workspace: dir.to_string_lossy().into_owned(),
            approved_escalation: false,
            deadline: Some(std::time::Instant::now()),
        };
        let result = FsGlob.call(call);
        assert!(result.is_error, "{}", result.output);
        assert_eq!(result.code, CODE_TIMEOUT);
        assert!(
            result
                .output
                .contains("fs_glob: stopped after its 20s budget"),
            "{}",
            result.output
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
