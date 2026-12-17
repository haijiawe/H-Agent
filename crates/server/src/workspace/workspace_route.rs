//! The workspace as a reader and as a writer see it: list a directory, read a
//! file, list the changes git knows about, and save an edited buffer.
//!
//! The UI needs the tree the agent is working in. Until these routes existed the
//! only way to read a file from a browser was to ask the *model* to read it and
//! parse the tool result — which costs a turn, records a tool call in the log,
//! and answers a question the UI was already able to ask.
//!
//! Three decisions worth stating:
//!
//! * **The workspace comes from the session's own log**, not from the process
//!   or the request. `session/start.workspace` is what the agent was told it may
//!   touch; reading anything else here would give the UI a wider reach than the
//!   tools it is drawing.
//! * **Saving is a person's act, not the model's**, so it is not a `tool/call`.
//!   The policy and the approval prompt exist to constrain what the *model* may
//!   do without being watched; a person at a keyboard is not that. What a save
//!   needs is to be *reviewable*, and that is what the `file/write` event buys:
//!   a record of which bytes replaced which, so a later disagreement between
//!   "what the agent read" and "what is on disk" has an explanation.
//! * **A refused save records nothing.** A read-only session, an escaping path
//!   and a stale `expectedSha256` all fail before anything is written, and a
//!   line describing something that did not happen is worse than no line.
//!
//! Path checks are the ones a containment boundary needs: no absolute paths, no
//! `..`, no drive letters or UNC prefixes, and — after the path exists — a
//! canonicalised prefix check, because a symlink inside the workspace can point
//! outside it.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use h_agent_core::{ErrorKind, Event};
use serde_json::{json, Value};

/// How much of a file the UI is handed in one response.
///
/// A megabyte is a few hundred pages of source; anything larger is a data file
/// whose bytes an editor would not render anyway, and the response stays small
/// enough that a phone browser can open it.
pub const MAX_TEXT_BYTES: u64 = 1 << 20;

/// The largest buffer a save may carry.
///
/// The same megabyte as the read cap, for the same reason: the editor can only
/// have shown what a read handed it, so accepting more than it can display would
/// be accepting a body nobody reviewed.
pub const MAX_WRITE_BYTES: usize = MAX_TEXT_BYTES as usize;

/// How much of an existing file is inspected before it is overwritten.
///
/// A NUL byte anywhere in the first block means the file is not text, and a
/// buffer the editor never rendered should not be replaced by one it did.
const SNIFF_BYTES: usize = 8 << 10;

/// A counter for temporary file names, so two saves in one process cannot
/// collide even when they land in the same directory within the same second.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// What went wrong, in the shape the route layer turns into a status code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// The session log is not there.
    NoSession,
    /// The log is there but its bytes did not come back.
    Read,
    /// The log is readable but declares a version this build does not know.
    /// Unlike a torn or foreign line, this refuses the whole file.
    BadLog,
    /// The path itself is not acceptable (absolute, `..`, a drive letter).
    BadPath,
    /// The path is acceptable but names nothing.
    NotFound,
    /// The path is acceptable but is not a file/directory as asked.
    NotAFile,
    NotADirectory,
    /// A save carried more bytes than a request may.
    TooLarge,
    /// A save would have replaced a file the editor never rendered as text.
    Binary,
    /// The file changed since the reader was given its digest.
    Conflict,
    /// The bytes did not land.
    Write,
    /// A revert was asked for a path git does not have a committed version of.
    ///
    /// An untracked file is the case this exists for: throwing it away is
    /// deletion, and deletion is not a revert — the operator asked to go back to
    /// a version, and there is no version to go back to.
    NotTracked,
    /// The workspace is not inside a git repository (or git could not run).
    NoRepository,
    /// git refused to restore the file, carrying its own explanation.
    Revert(String),
    /// The path was acceptable but the remote workspace refused the operation.
    /// The detail is the remote side's own sentence; it is not a local `Read`
    /// failure and must not be reported as one.
    Remote(String),
    /// A search with no needle in it. An empty query matches every line, which is
    /// never what someone typing into a search box meant.
    EmptyQuery,
}

/// One entry in a directory listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub kind: &'static str,
    pub size: Option<u64>,
}

/// What `GET /files` answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub path: String,
    pub entries: Vec<Entry>,
}

/// One path an `@` menu can offer: a file or a directory, never a guess.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathHit {
    pub path: String,
    pub name: String,
    pub kind: &'static str,
}

/// What `GET /files?q=` answers. `truncated` is a fact: the walk hit a cap,
/// so "no more matches" and "we stopped looking" do not wear the same sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathSearch {
    pub query: String,
    pub hits: Vec<PathHit>,
    pub visited: usize,
    pub truncated: bool,
}

/// Bounds for the `@` path index. The menu is a picker, not an export: a
/// workspace with fifty thousand files must still answer before a keystroke
/// feels late.
pub const SEARCH_PATH_MAX_DEPTH: usize = 8;
pub const SEARCH_PATH_MAX_VISITED: usize = 4_000;
pub const SEARCH_PATH_LIMIT_DEFAULT: usize = 20;
pub const SEARCH_PATH_LIMIT_MAX: usize = 50;

/// What `GET /file` answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileBody {
    pub path: String,
    pub size: u64,
    pub text: String,
    pub truncated: bool,
    pub binary: bool,
    /// The digest of the bytes the reader now holds, or empty when the answer is
    /// not the whole file.
    ///
    /// An editor hands this back on save so a write cannot land on top of bytes
    /// nobody saw. It is empty — rather than the digest of a prefix — when the
    /// body was truncated or binary, because a token that describes only the
    /// first megabyte would let a save replace the rest of a file unseen.
    pub sha256: String,
}

/// What a successful save reports back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
}

/// One row of `GET /diff`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub path: String,
    pub status: &'static str,
    pub additions: u64,
    pub deletions: u64,
}

/// What `GET /diff?path=` answers: one file's unified diff.
///
/// The list route says *which* files changed and by how much; a reviewer needs
/// the lines. Sending the unified diff rather than a parsed hunk structure is a
/// deliberate choice: `git` already writes that format, every diff reader in the
/// world parses it, and a server-side parser would be a second implementation of
/// a format whose edge cases (no newline at end of file, binary markers, rename
/// headers) are the interesting part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffBody {
    pub path: String,
    /// The same words `Change.status` uses, plus `unchanged` for a file whose
    /// bytes match what is committed.
    pub status: &'static str,
    pub text: String,
    pub truncated: bool,
}

/// The filesystem behind the browser's file routes.
///
/// The server does not own a process runner and must not learn how to speak
/// SSH. `h-agent web --ssh-fs` supplies an implementation in `crates/cli`; a
/// server started without one keeps [`LocalBackend`], which is the shared-tree
/// behaviour ADR-0006 describes. Every method receives the session's workspace
/// because a backend may be shared by every session in one process even when
/// their workspaces differ.
pub trait WorkspaceBackend: Send + Sync {
    fn list(&self, workspace: &str, relative: &str) -> Result<Listing, Problem>;
    fn read(&self, workspace: &str, relative: &str) -> Result<FileBody, Problem>;
    fn write(
        &self,
        workspace: &str,
        relative: &str,
        text: &str,
        expected: Option<&str>,
    ) -> Result<Written, Problem>;
    fn revert(&self, workspace: &str, relative: &str) -> Result<Written, Problem>;
    fn changes(&self, workspace: &str) -> Result<Vec<Change>, Problem>;
    fn diff(&self, workspace: &str, relative: &str) -> Result<DiffBody, Problem>;
    fn search(&self, workspace: &str, query: &str, limit: usize) -> Result<Found, Problem>;
}

/// The local checkout the session was started in.
pub struct LocalBackend;

impl WorkspaceBackend for LocalBackend {
    fn list(&self, workspace: &str, relative: &str) -> Result<Listing, Problem> {
        list_dir(workspace, relative)
    }

    fn read(&self, workspace: &str, relative: &str) -> Result<FileBody, Problem> {
        read_file(workspace, relative)
    }

    fn write(
        &self,
        workspace: &str,
        relative: &str,
        text: &str,
        expected: Option<&str>,
    ) -> Result<Written, Problem> {
        write_file(workspace, relative, text, expected)
    }

    fn revert(&self, workspace: &str, relative: &str) -> Result<Written, Problem> {
        revert_file(workspace, relative)
    }

    fn changes(&self, workspace: &str) -> Result<Vec<Change>, Problem> {
        list_diff(workspace)
    }

    fn diff(&self, workspace: &str, relative: &str) -> Result<DiffBody, Problem> {
        diff_for(workspace, relative)
    }

    fn search(&self, workspace: &str, query: &str, limit: usize) -> Result<Found, Problem> {
        search(workspace, query, limit)
    }
}

/// A shared handle for `api::Options`.
pub type SharedBackend = Arc<dyn WorkspaceBackend>;

/// The workspace a session was started in, read from its own log.
///
/// Read-only in the strict sense: the file is opened for reading and nothing is
/// created, because a GET must not manufacture a session (this is the same
/// reason `goal_route` exists instead of using `Store::open`).
pub fn workspace_of(log_path: &Path) -> Result<String, Problem> {
    let file = match fs::File::open(log_path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(Problem::NoSession)
        }
        Err(_) => return Err(Problem::Read),
    };
    for line in BufReader::new(file).lines() {
        let line = match line {
            Ok(line) => line,
            Err(_) => return Err(Problem::Read),
        };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let event = match Event::parse_line(line) {
            Ok(event) => event,
            // A future version is not a torn line: this build cannot know what
            // the rest of the file means. Refuse the whole read instead of
            // skipping it and reporting a workspace from an older record.
            Err(error) if error.kind() == ErrorKind::UnsupportedVersion => {
                return Err(Problem::BadLog)
            }
            // A torn last line is not this route's business; a session whose
            // start record is unreadable simply has no workspace to report.
            Err(_) => continue,
        };
        if event.typ.as_str() != "session/start" {
            continue;
        }
        let Some(payload) = event.payload.as_ref() else {
            continue;
        };
        for key in ["workspace", "cwd"] {
            if let Some(value) = payload.get(key).and_then(Value::as_str) {
                if !value.trim().is_empty() {
                    return Ok(value.to_string());
                }
            }
        }
    }
    // A log with no start record is a shape the writer never produces; saying
    // "no session" is more honest than inventing a workspace from the process.
    Err(Problem::NoSession)
}

/// Split a request path into components, refusing anything that could climb.
///
/// The rules are deliberately absolute rather than clever: no leading `/`, no
/// `\`, no `:`, and no component that is `..`. A caller that wants a file one
/// level up has misunderstood what a workspace is, and guessing which escape was
/// meant is how a containment check becomes decoration.
pub fn components(relative: &str) -> Result<Vec<String>, Problem> {
    let trimmed = relative.trim();
    if trimmed.is_empty() || trimmed == "." {
        return Ok(Vec::new());
    }
    if trimmed.starts_with('/') || trimmed.starts_with('\\') || trimmed.starts_with("//") {
        return Err(Problem::BadPath);
    }
    if trimmed.contains(':') {
        // `C:` and `file:` both arrive as a colon; neither is a workspace path.
        return Err(Problem::BadPath);
    }
    let mut out = Vec::new();
    for part in trimmed.split(['/', '\\']) {
        match part {
            "" | "." => continue,
            ".." => return Err(Problem::BadPath),
            other => out.push(other.to_string()),
        }
    }
    Ok(out)
}

/// Join a checked relative path onto a workspace and prove the result is inside.
///
/// The lexical check above already refuses `..`; this exists for the case that
/// check cannot see: a symlink *inside* the workspace that points out of it.
/// Canonicalising both sides answers that, and it also normalises the case
/// differences Windows hands back.
pub fn resolve(workspace: &str, relative: &str) -> Result<(String, PathBuf), Problem> {
    let parts = components(relative)?;
    let clean = parts.join("/");
    let root = fs::canonicalize(workspace).map_err(|_| Problem::NotFound)?;
    let mut path = PathBuf::from(workspace);
    for part in &parts {
        path.push(part);
        match fs::symlink_metadata(&path) {
            Ok(meta) => {
                // A symlink or Windows junction inside the workspace is not a
                // path this route will follow. Checking only `canonicalize` on
                // the final target misses the new-file case: a missing leaf
                // under an existing junction has no target to canonicalize.
                if meta.file_type().is_symlink() {
                    return Err(Problem::BadPath);
                }
                let canonical = fs::canonicalize(&path).map_err(|_| Problem::BadPath)?;
                if !canonical.starts_with(&root) {
                    return Err(Problem::BadPath);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                // The deepest existing ancestor is what a write will actually
                // traverse. Canonicalise that ancestor, not just the lexical
                // path, so a junction cannot redirect the missing tail.
                let parent = path.parent().unwrap_or(&root);
                let canonical_parent = fs::canonicalize(parent).map_err(|_| Problem::BadPath)?;
                if !canonical_parent.starts_with(&root) {
                    return Err(Problem::BadPath);
                }
                return Ok((clean, path));
            }
            Err(_) => return Err(Problem::Read),
        }
    }
    let target = fs::canonicalize(&path).map_err(|_| Problem::NotFound)?;
    if !target.starts_with(&root) {
        return Err(Problem::BadPath);
    }
    Ok((clean, target))
}

/// List one directory of the workspace.
pub fn list_dir(workspace: &str, relative: &str) -> Result<Listing, Problem> {
    let (clean, path) = resolve(workspace, relative)?;
    let readable = match fs::metadata(&path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(Problem::NotFound)
        }
        Err(_) => return Err(Problem::Read),
    };
    if !readable.is_dir() {
        return Err(Problem::NotADirectory);
    }
    let entries = match fs::read_dir(&path) {
        Ok(entries) => entries,
        Err(_) => return Err(Problem::Read),
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_noise(&name) {
            continue;
        }
        let meta = match entry.metadata() {
            Ok(meta) => meta,
            Err(_) => continue,
        };
        let (kind, size) = if meta.is_dir() {
            ("dir", None)
        } else if meta.is_file() {
            ("file", Some(meta.len()))
        } else {
            // Sockets, pipes and device nodes are not editable; showing them as
            // files would offer a click that cannot work.
            continue;
        };
        out.push(Entry { name, kind, size });
    }
    // Directories first, then by name, case-insensitively: the order a file
    // explorer uses, and the order a reader can predict.
    out.sort_by(|left, right| {
        // "dir" sorts before "file", so the plain ascending kind comparison is
        // exactly "directories first".
        let by_kind = left.kind.cmp(right.kind);
        by_kind.then_with(|| {
            left.name
                .to_lowercase()
                .cmp(&right.name.to_lowercase())
                .then_with(|| left.name.cmp(&right.name))
        })
    });
    Ok(Listing {
        path: clean,
        entries: out,
    })
}

/// Search the workspace tree by path, for the composer's `@` menu.
///
/// This is deliberately a path search, not a content search: typing `@comp`
/// should offer `src/components/Composer.tsx` before it offers every file that
/// happens to mention the word. The walk is breadth-first so a shallow match
/// beats a deep one, and it never follows a symlink: a reference must name a
/// path inside the workspace the session was started in.
pub fn search_paths(workspace: &str, query: &str, limit: usize) -> Result<PathSearch, Problem> {
    let needle = query.trim();
    if needle.is_empty() {
        return Err(Problem::EmptyQuery);
    }
    let root = fs::canonicalize(workspace).map_err(|_| Problem::NotFound)?;
    let limit = limit.clamp(1, SEARCH_PATH_LIMIT_MAX);
    let lower = needle.to_lowercase();

    let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::from([(root.clone(), 0)]);
    let mut candidates: Vec<(u8, usize, PathHit)> = Vec::new();
    let mut visited = 0usize;
    let mut truncated = false;

    while let Some((dir, depth)) = queue.pop_front() {
        if depth > SEARCH_PATH_MAX_DEPTH {
            truncated = true;
            continue;
        }
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            // A directory we cannot read is not a failed search; it is one
            // branch the index could not see. The caller gets the rest.
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            if visited >= SEARCH_PATH_MAX_VISITED {
                truncated = true;
                break;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if search_skips(&name) {
                continue;
            }
            let file_type = match entry.file_type() {
                Ok(file_type) => file_type,
                Err(_) => continue,
            };
            // Do not follow links. A link may point outside the canonical
            // root, and a picker that offers it would widen the session.
            if file_type.is_symlink() {
                continue;
            }
            let kind = if file_type.is_dir() {
                "dir"
            } else if file_type.is_file() {
                "file"
            } else {
                continue;
            };
            visited += 1;
            let path = entry.path();
            let relative = path
                .strip_prefix(&root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if relative.is_empty() {
                continue;
            }
            let name_lower = name.to_lowercase();
            let path_lower = relative.to_lowercase();
            if let Some(rank) = path_match_rank(&lower, &name_lower, &path_lower) {
                candidates.push((
                    rank,
                    relative.len(),
                    PathHit {
                        path: relative,
                        name,
                        kind,
                    },
                ));
            }
            if kind == "dir" && depth < SEARCH_PATH_MAX_DEPTH {
                queue.push_back((path, depth + 1));
            }
        }
        if truncated && visited >= SEARCH_PATH_MAX_VISITED {
            break;
        }
    }

    // Exact name, prefix, then shallow path; the same path sorts the same way
    // on every keystroke so the highlighted row does not jump around.
    candidates.sort_by(|left, right| {
        left.0
            .cmp(&right.0)
            .then_with(|| left.1.cmp(&right.1))
            .then_with(|| left.2.path.cmp(&right.2.path))
    });
    let total = candidates.len();
    let hits: Vec<PathHit> = candidates
        .into_iter()
        .take(limit)
        .map(|(_, _, hit)| hit)
        .collect();
    Ok(PathSearch {
        query: needle.to_string(),
        hits,
        visited,
        truncated: truncated || total > limit,
    })
}

/// Rank one candidate against a lowercased query. `None` means no match.
fn path_match_rank(query: &str, name: &str, path: &str) -> Option<u8> {
    if name == query {
        Some(0)
    } else if name.starts_with(query) {
        Some(1)
    } else if path.starts_with(query) {
        Some(2)
    } else if name.contains(query) {
        Some(3)
    } else if path.contains(query) {
        Some(4)
    } else {
        None
    }
}

/// Names the path index never walks. This is broader than `is_noise` because a
/// picker wants source, not build output; the editor still lists these folders
/// if a person explicitly opens them.
fn search_skips(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        name,
        ".git"
            | ".hg"
            | ".svn"
            | "target"
            | "node_modules"
            | "dist"
            | "build"
            | "coverage"
            | ".next"
            | ".turbo"
            | ".cache"
            | "vendor"
    ) || lower.starts_with("dist-")
        || lower.starts_with("dist.")
        || lower.starts_with("build-")
        || lower.starts_with("target-")
        || lower.starts_with("target.")
}

impl PathSearch {
    pub fn to_json(&self) -> Value {
        json!({
            "query": self.query,
            "visited": self.visited,
            "truncated": self.truncated,
            "entries": self.hits.iter().map(|hit| json!({
                "path": hit.path,
                "name": hit.name,
                "kind": hit.kind,
            })).collect::<Vec<_>>(),
        })
    }
}

/// Read one file of the workspace as text.
///
/// A file that is not UTF-8 is reported as `binary` with empty text rather than
/// as an error: the file is there, and the UI's job is to say so instead of
/// pretending the path was wrong.
pub fn read_file(workspace: &str, relative: &str) -> Result<FileBody, Problem> {
    let (clean, path) = resolve(workspace, relative)?;
    let meta = match fs::metadata(&path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(Problem::NotFound)
        }
        Err(_) => return Err(Problem::Read),
    };
    if meta.is_dir() {
        return Err(Problem::NotAFile);
    }
    let mut handle = match fs::File::open(&path) {
        Ok(handle) => handle,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(Problem::NotFound)
        }
        Err(_) => return Err(Problem::Read),
    };
    let mut bytes = Vec::new();
    let read = std::io::Read::by_ref(&mut handle)
        .take(MAX_TEXT_BYTES + 1)
        .read_to_end(&mut bytes);
    if read.is_err() {
        return Err(Problem::Read);
    }
    let truncated = bytes.len() as u64 > MAX_TEXT_BYTES;
    if truncated {
        bytes.truncate(MAX_TEXT_BYTES as usize);
    }
    let binary = bytes.contains(&0) || std::str::from_utf8(&bytes).is_err();
    // A digest is only a token the editor can hand back if it describes the
    // whole file; a truncated or binary body has no such token.
    let sha256 = if truncated || binary {
        String::new()
    } else {
        h_agent_core::sha256_hex(&bytes)
    };
    let text = if binary {
        String::new()
    } else {
        // Safe by the check above; a lossy conversion would be the alternative
        // and it would change bytes the reader then believes it has.
        String::from_utf8(bytes).unwrap_or_default()
    };
    Ok(FileBody {
        path: clean,
        size: meta.len(),
        text,
        truncated,
        binary,
        sha256,
    })
}

/// Serialize saves to one resolved path within this process.
///
/// The digest check and the rename must be one critical section; otherwise two
/// saves holding the same token can both pass the check and the later rename
/// silently discards the first one. Weak entries keep the map from growing with
/// every distinct path ever edited.
fn write_lock_for(path: &Path) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Weak<Mutex<()>>>>> = OnceLock::new();
    let table = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let key = if cfg!(windows) {
        PathBuf::from(path.to_string_lossy().to_lowercase())
    } else {
        path.to_path_buf()
    };
    let mut map = table
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    map.retain(|_, weak| weak.strong_count() > 0);
    if let Some(lock) = map.get(&key).and_then(Weak::upgrade) {
        return lock;
    }
    let lock = Arc::new(Mutex::new(()));
    map.insert(key, Arc::downgrade(&lock));
    lock
}

/// Save an edited buffer back into the workspace.
///
/// `expected` is the digest the reader was given when it opened the file. When
/// it is present the file must still hash to it: an editor that opened a file
/// ten minutes ago must not silently undo an agent that rewrote it since. When
/// it is present and the file is gone, that is a conflict too — the reader is
/// describing a file that no longer exists.
pub fn write_file(
    workspace: &str,
    relative: &str,
    text: &str,
    expected: Option<&str>,
) -> Result<Written, Problem> {
    let parts = components(relative)?;
    let (leaf, parent_parts) = match parts.split_last() {
        Some((leaf, parent)) => (leaf, parent),
        None => {
            // The workspace root is a directory, and no buffer replaces one.
            return Err(Problem::NotAFile);
        }
    };
    if text.len() > MAX_WRITE_BYTES {
        return Err(Problem::TooLarge);
    }

    // Take the per-path lock before `resolve` touches the target: on Windows a
    // concurrent rename over `note.txt` can otherwise make canonicalize or the
    // rename itself transiently fail while another writer holds the lock,
    // turning what should be a Conflict into Read/BadPath/Write.
    let mut lexical_parent = PathBuf::from(workspace);
    for part in parent_parts {
        lexical_parent.push(part);
    }
    let lock_parent = fs::canonicalize(&lexical_parent).unwrap_or_else(|_| lexical_parent.clone());
    let lock = write_lock_for(&lock_parent.join(leaf));
    let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

    let (clean, path) = resolve(workspace, relative)?;
    let parent = match path.parent() {
        Some(parent) => parent.to_path_buf(),
        None => return Err(Problem::BadPath),
    };
    // Saving a new file into a directory that is not there is almost always a
    // typo in the path rather than a request to build a tree; say so.
    match fs::metadata(&parent) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Err(Problem::NotADirectory),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(Problem::NotFound)
        }
        Err(_) => return Err(Problem::Read),
    }
    let wanted = expected.filter(|text| !text.is_empty());
    match fs::metadata(&path) {
        Ok(meta) => {
            if meta.is_dir() {
                return Err(Problem::NotAFile);
            }
            if meta.len() > MAX_TEXT_BYTES {
                // The reader was handed a prefix, so it has no authority over
                // the rest of the file.
                return Err(Problem::TooLarge);
            }
            if smells_binary(&path)? {
                return Err(Problem::Binary);
            }
            if let Some(wanted) = wanted {
                let actual = digest_file(&path)?;
                if actual != wanted {
                    return Err(Problem::Conflict);
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if wanted.is_some() {
                // The buffer claims to be editing a file that is no longer
                // there; writing it would be a create nobody asked for.
                return Err(Problem::Conflict);
            }
        }
        Err(_) => return Err(Problem::Read),
    }

    write_atomically(&parent, &path, text.as_bytes())?;
    Ok(Written {
        path: clean,
        bytes: text.len() as u64,
        sha256: h_agent_core::sha256_hex(text.as_bytes()),
    })
}

/// Put a file back to the bytes git has committed for it.
///
/// A revert is not a save. A save writes what a person typed; a revert throws the
/// working-tree change away and asks git for the committed version. Three
/// consequences follow, and all three are failures rather than quiet fallbacks:
///
/// - An untracked file is refused (`NotTracked`) instead of deleted. Removing a
///   file somebody created is not "going back", it is data loss with a
///   reassuring name.
/// - A workspace with no repository is refused (`NoRepository`): there is no
///   committed version anywhere, so there is nothing this route could mean.
/// - `git` refusing is reported with git's own words (`Revert`), because the
///   reason it gives ("local changes would be overwritten") is the only useful
///   thing to tell the operator.
pub fn revert_file(workspace: &str, relative: &str) -> Result<Written, Problem> {
    let parts = components(relative)?;
    if parts.is_empty() {
        // The workspace root is a directory, and git cannot revert one.
        return Err(Problem::NotAFile);
    }
    let (clean, path) = resolve(workspace, relative)?;
    if path.is_dir() {
        return Err(Problem::NotAFile);
    }
    let look = parts.join("/");

    let status =
        git(workspace, &["status", "--porcelain", "--", &look]).ok_or(Problem::NoRepository)?;
    let status = status
        .lines()
        .next()
        .map(|line| status_word(&line[..2.min(line.len())]))
        .unwrap_or("unchanged");
    if status == "untracked" {
        return Err(Problem::NotTracked);
    }

    // `HEAD:<path>` is resolved from the repository root, while this route's
    // paths are relative to the workspace, and the workspace may be a
    // subdirectory. `--show-prefix` is how git itself spells that difference.
    let prefix = git(workspace, &["rev-parse", "--show-prefix"]).unwrap_or_default();
    let at_head = format!("HEAD:{}{look}", prefix.trim());
    if git(workspace, &["cat-file", "-e", &at_head]).is_none() {
        // Tracked, but no committed version: a file added to the index and never
        // committed. There is still nothing to go back to.
        return Err(Problem::NotTracked);
    }

    // `checkout HEAD -- <path>` restores both the index and the working tree, so
    // a staged edit is discarded too. Doing it by half would leave a state where
    // the diff list and the disk disagree.
    if let Err(detail) = git_checked(workspace, &["checkout", "HEAD", "--", &look]) {
        return Err(Problem::Revert(detail));
    }

    let bytes = fs::metadata(&path).map_err(|_| Problem::Read)?.len();
    let sha256 = digest_file(&path)?;
    Ok(Written {
        path: clean,
        bytes,
        sha256,
    })
}

/// Does the first block of this file look like something an editor cannot show?
///
/// Only the first block is inspected: a NUL byte anywhere in it settles the
/// question, and reading a large file to answer "is this text" would charge the
/// whole file for a decision the editor already made on the read side.
fn smells_binary(path: &Path) -> Result<bool, Problem> {
    let mut handle = fs::File::open(path).map_err(|_| Problem::Read)?;
    // Empty, not a pre-sized buffer: `read_to_end` appends, so a zero-filled
    // buffer would put its own zeros in front of the file and every text file
    // would then look binary.
    let mut head = Vec::new();
    std::io::Read::by_ref(&mut handle)
        .take(SNIFF_BYTES as u64)
        .read_to_end(&mut head)
        .map_err(|_| Problem::Read)?;
    Ok(head.contains(&0))
}

/// The digest of a whole file, read in blocks so a large one need not be held.
fn digest_file(path: &Path) -> Result<String, Problem> {
    let mut handle = fs::File::open(path).map_err(|_| Problem::Read)?;
    let mut context = h_agent_core::Sha256::new();
    let mut chunk = vec![0u8; SNIFF_BYTES];
    loop {
        let read = std::io::Read::read(&mut handle, &mut chunk).map_err(|_| Problem::Read)?;
        if read == 0 {
            break;
        }
        context.update(&chunk[..read]);
    }
    Ok(context.finish())
}

/// Write bytes by way of a temporary file in the same directory, then rename.
///
/// A partial write that is visible under the target name is the one failure
/// mode an editor cannot recover from: the reader would see a file that is
/// half old and half new with no way to tell. `rename` over an existing file is
/// atomic on both platforms this runs on.
fn write_atomically(parent: &Path, path: &Path, bytes: &[u8]) -> Result<(), Problem> {
    let name = match path.file_name() {
        Some(name) => name.to_string_lossy().into_owned(),
        None => return Err(Problem::BadPath),
    };
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = parent.join(format!(
        ".{name}.agent-{}-{counter}.tmp",
        std::process::id()
    ));
    let written = (|| -> std::io::Result<()> {
        // `create_new` refuses a pre-existing path. Without it a predictable
        // temp name next to a symlink would let the write land somewhere other
        // than the directory `resolve` approved.
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(bytes)?;
        // The rename is the commit point; without this the name can point at
        // bytes the filesystem has not been told about.
        file.sync_all()?;
        Ok(())
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temp);
        return Err(Problem::Write);
    }
    if fs::rename(&temp, path).is_err() {
        let _ = fs::remove_file(&temp);
        return Err(Problem::Write);
    }
    Ok(())
}

/// The changes git knows about in the workspace.
///
/// `git` is the only honest source: it already knows the ignore rules, the index
/// and the branch. A workspace that is not a repository answers with an empty
/// list, because "not versioned" is a fact and not an error.
pub fn list_diff(workspace: &str) -> Result<Vec<Change>, Problem> {
    // Git resolves paths against the repository root, which is not necessarily
    // the session workspace: a workspace nested inside a repository would
    // otherwise list every dirty file in the enclosing project. `--show-prefix`
    // is the workspace's own path inside that root, and pathspec `.` confines
    // the status and numstat reads to the workspace.
    let prefix = git(workspace, &["rev-parse", "--show-prefix"])
        .map(|value| value.trim().to_string())
        .unwrap_or_default();
    let Some(status) = git_bytes(
        workspace,
        &["status", "--porcelain=v1", "-z", "-uall", "--", "."],
    ) else {
        return Ok(Vec::new());
    };
    // Counts come from the diff against HEAD when there is one, and from the
    // worktree when there is not (a repository with no commit yet).
    let mut counted = std::collections::BTreeMap::new();
    for args in [
        vec!["diff", "--numstat", "-z", "HEAD", "--", "."],
        vec!["diff", "--numstat", "-z", "--", "."],
        vec!["diff", "--numstat", "-z", "--cached", "--", "."],
    ] {
        if let Some(numstat) = git_bytes(workspace, &args) {
            let mut records = numstat.split(|byte| *byte == 0).filter(|r| !r.is_empty());
            while let Some(record) = records.next() {
                let mut fields = record.splitn(3, |byte| *byte == b'\t');
                let Some(additions) = fields.next() else {
                    continue;
                };
                let Some(deletions) = fields.next() else {
                    continue;
                };
                let Some(path_bytes) = fields.next() else {
                    continue;
                };
                // With `-z`, a rename/copy entry leaves the path field empty
                // and follows it with NUL-separated `old` then `new` paths.
                // The destination (the path that exists now) is what the list
                // shows.
                let path_bytes = if path_bytes.is_empty() {
                    let old = records.next();
                    match records.next() {
                        Some(new) => new,
                        None => old.unwrap_or_default(),
                    }
                } else {
                    path_bytes
                };
                let path = String::from_utf8_lossy(path_bytes);
                let Some(relative) = workspace_relative(&path, &prefix) else {
                    continue;
                };
                let entry = counted.entry(relative).or_insert((0u64, 0u64));
                entry.0 = entry.0.max(
                    std::str::from_utf8(additions)
                        .ok()
                        .and_then(|text| text.parse().ok())
                        .unwrap_or(0),
                );
                entry.1 = entry.1.max(
                    std::str::from_utf8(deletions)
                        .ok()
                        .and_then(|text| text.parse().ok())
                        .unwrap_or(0),
                );
            }
        }
    }
    let mut out = Vec::new();
    let mut records = status.split(|byte| *byte == 0).filter(|r| !r.is_empty());
    while let Some(record) = records.next() {
        // `git status --porcelain=v1 -z` is `XY <path>`; a rename/copy is
        // followed by a second NUL-terminated record holding the origin path.
        if record.len() < 4 || record[2] != b' ' {
            continue;
        }
        let rename_or_copy = matches!(
            (record[0], record[1]),
            (b'R', _) | (b'C', _) | (_, b'R') | (_, b'C')
        );
        let path_bytes = &record[3..];
        if rename_or_copy {
            let _ = records.next();
        }
        let path = String::from_utf8_lossy(path_bytes);
        let Some(path) = workspace_relative(&path, &prefix) else {
            continue;
        };
        if path.is_empty() {
            continue;
        }
        let code = std::str::from_utf8(&record[..2]).unwrap_or("");
        let status = status_word(code);
        let (additions, deletions) = counted.get(&path).copied().unwrap_or((0, 0));
        out.push(Change {
            path,
            status,
            additions,
            deletions,
        });
    }
    out.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(out)
}

/// Translate a git-root-relative path into the session workspace's spelling.
///
/// A workspace at the repository root has an empty prefix and passes through.
/// A nested workspace drops the prefix; an entry outside it is not this
/// workspace's change and is skipped.
fn workspace_relative(path: &str, prefix: &str) -> Option<String> {
    if prefix.is_empty() {
        return Some(path.to_string());
    }
    path.strip_prefix(prefix)
        .map(|rest| rest.trim_start_matches('/').to_string())
}

/// One file's unified diff, for a reviewer who needs the lines.
///
/// `git` writes the format and the frontend reads it; this function only decides
/// *which* diff is the right one to show. That question has three answers:
///
/// * an untracked file has no diff — `git diff` prints nothing for it — so the
///   answer is synthesised from the file's own bytes with every line added. This
///   is what a reviewer of a new file actually wants to see.
/// * a tracked file is compared against `HEAD`, which covers staged and unstaged
///   changes in one answer. Without a commit to compare against (a repository
///   with no history) the comparison falls back to the index.
/// * a binary file is named rather than rendered: a diff of a PNG is a diff of
///   noise, and `git` itself says `Binary files differ`.
pub fn diff_for(workspace: &str, relative: &str) -> Result<DiffBody, Problem> {
    let parts = components(relative)?;
    if parts.is_empty() {
        return Err(Problem::NotAFile);
    }
    let path = parts.join("/");

    let status = match git(workspace, &["status", "--porcelain", "--", &path]) {
        Some(status) => status
            .lines()
            .next()
            .map(|line| status_word(&line[..2.min(line.len())]))
            .unwrap_or("unchanged"),
        // No repository, or git could not answer: the file is not something this
        // route can describe as a change.
        None => "unchanged",
    };

    if status == "untracked" {
        let body = read_file(workspace, &path)?;
        let mut text = String::new();
        text.push_str(&format!("--- /dev/null\n+++ b/{path}\n"));
        if body.binary {
            text.push_str(&format!(
                "Binary file {path} ({} bytes); open it to read the bytes.\n",
                body.size
            ));
        } else {
            for line in body.text.split_inclusive('\n') {
                text.push('+');
                text.push_str(line);
            }
            if !body.text.is_empty() && !body.text.ends_with('\n') {
                text.push_str("\n\\ No newline at end of file\n");
            }
        }
        let (text, truncated) = cut(text, body.truncated);
        return Ok(DiffBody {
            path,
            status,
            text,
            truncated,
        });
    }

    let diff = git(
        workspace,
        &[
            "diff",
            "--no-color",
            "--no-ext-diff",
            "-U3",
            "HEAD",
            "--",
            &path,
        ],
    )
    .or_else(|| {
        git(
            workspace,
            &[
                "diff",
                "--no-color",
                "--no-ext-diff",
                "-U3",
                "--cached",
                "--",
                &path,
            ],
        )
    })
    .unwrap_or_default();

    // `git` prints the path relative to the repository root, which may sit above
    // the workspace; leaving its headers alone keeps the output a valid diff.
    let (text, truncated) = cut(diff, false);
    Ok(DiffBody {
        path,
        status,
        text,
        truncated,
    })
}

/// 一次搜索最多返回多少条命中。
pub const MAX_MATCHES: usize = 200;

/// 一次搜索最多读多少个文件。
///
/// 没有上限的搜索在 4 GB 的 `target` 旁边就是一次挂起。到了上限就明说结果不
/// 完整，而不是让面板一直转圈——一个转圈的搜索和一个没找到的搜索，看起来一样。
pub const MAX_SEARCH_FILES: usize = 20_000;

/// 一行预览最多保留多少字节。
const MAX_LINE_BYTES: usize = 400;

/// 一条命中。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    /// 相对工作区的路径，与文件树用的是同一种写法。
    pub path: String,
    /// 行号，从 1 起——编辑器与编译器的约定。
    pub line: u32,
    /// 列号，从 1 起，按**字符**计数（读者数的是字符，不是字节）。
    pub column: u32,
    /// 那一行的内容，尾部空白去掉，长行截断。
    pub text: String,
}

/// 一次搜索的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub query: String,
    /// 读过多少个文件：让「没找到」能区分成「扫过了但没有」与「根本没扫到」。
    pub files: usize,
    /// 命中或文件数触到了上限，结果不完整。
    pub truncated: bool,
    pub hits: Vec<Hit>,
}

impl Hit {
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "path": self.path,
            "line": self.line,
            "column": self.column,
            "text": self.text,
        })
    }
}

impl Found {
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "query": self.query,
            "files": self.files,
            "truncated": self.truncated,
            "hits": self.hits.iter().map(Hit::to_json).collect::<Vec<_>>(),
        })
    }
}

/// 在整棵工作区里按子串搜文本。
///
/// 三条刻意的选择：
///
/// - **不跟符号链接**。一次搜索顺手走到工作区外面，是最容易发生、最难发现的
///   越界；要找外面的东西，那是另一个请求。
/// - **只读看起来是文本的文件**。含 NUL 字节或不是 UTF-8 的文件跳过而不是报错：
///   它们的命中会在面板里渲染成乱码，等于用噪声换掉了下一行真正有用的话。
/// - **大小写不敏感，但按原文返回那一行**。搜索框里的输入是「我记得大概是这样」，
///   不是「我知道它一定这么写」。
pub fn search(workspace: &str, query: &str, limit: usize) -> Result<Found, Problem> {
    let needle = query.trim();
    if needle.is_empty() {
        return Err(Problem::EmptyQuery);
    }
    let root = match fs::canonicalize(workspace) {
        Ok(root) => root,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(Problem::NotFound)
        }
        Err(_) => return Err(Problem::Read),
    };
    let limit = limit.clamp(1, MAX_MATCHES);
    let lowered = needle.to_lowercase();

    let mut hits = Vec::new();
    let mut files = 0usize;
    let mut truncated = false;
    let mut stack: Vec<(PathBuf, String)> = vec![(root, String::new())];

    while let Some((dir, prefix)) = stack.pop() {
        if truncated {
            break;
        }
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            // 一个读不了子目录不该让整次搜索失败：报告里已经有 `files` 与
            // `truncated` 两个字段说明这次扫得有多全。
            Err(_) => continue,
        };
        let mut children: Vec<(String, PathBuf, bool)> = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if is_noise(&name) {
                continue;
            }
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(_) => continue,
            };
            if kind.is_symlink() {
                continue;
            }
            if !kind.is_dir() && !kind.is_file() {
                continue;
            }
            let size = if kind.is_file() {
                match entry.metadata() {
                    Ok(meta) => meta.len(),
                    Err(_) => continue,
                }
            } else {
                0
            };
            // 超过读上限的文件不是「找不到」，是读不了：如实跳过。
            if kind.is_file() && size > MAX_TEXT_BYTES {
                continue;
            }
            children.push((name, entry.path(), kind.is_dir()));
        }
        // 目录先压栈、后遍历，但结果最后统一排序，所以这里只需要一个稳定顺序。
        children.sort_by(|left, right| left.0.cmp(&right.0));
        for (name, path, is_dir) in children {
            let relative = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            if is_dir {
                stack.push((path, relative));
                continue;
            }
            if files >= MAX_SEARCH_FILES {
                truncated = true;
                break;
            }
            files += 1;
            let bytes = match fs::read(&path) {
                Ok(bytes) => bytes,
                Err(_) => continue,
            };
            if bytes.contains(&0) {
                continue;
            }
            let text = match String::from_utf8(bytes) {
                Ok(text) => text,
                Err(_) => continue,
            };
            for (index, line) in text.lines().enumerate() {
                let lowered_line = line.to_lowercase();
                if let Some(offset) = lowered_line.find(&lowered) {
                    let column = lowered_line[..offset].chars().count() as u32 + 1;
                    hits.push(Hit {
                        path: relative.clone(),
                        line: index as u32 + 1,
                        column,
                        text: preview(line),
                    });
                    if hits.len() >= limit {
                        truncated = true;
                        break;
                    }
                }
            }
            if truncated {
                break;
            }
        }
    }

    // 结果按路径、行号排序：遍历顺序是实现细节，读者按下一次搜索时该看到同样的
    // 顺序，否则「刚才那一条在第几行」只能靠记。
    hits.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then_with(|| left.line.cmp(&right.line))
    });

    Ok(Found {
        query: needle.to_string(),
        files,
        truncated,
        hits,
    })
}

/// 目录遍历里一律跳过的名字。
///
/// `.git` 是版本库的元数据，不是源码；`target` 与 `node_modules` 是构建与依赖
/// 产物——这棵树自己的 `target` 有 4 GB，列一次、搜一次都要读几万个条目。
fn is_noise(name: &str) -> bool {
    name == ".git" || name == "target" || name == "node_modules"
}

/// 一行预览：去掉行尾空白，过长时按字符边界截断并留一个省略号。
fn preview(line: &str) -> String {
    let trimmed = line.trim_end();
    if trimmed.len() <= MAX_LINE_BYTES {
        return trimmed.to_string();
    }
    format!(
        "{}…",
        h_agent_core::text::truncate_utf8(trimmed, MAX_LINE_BYTES)
    )
}

/// Cut a body at the read cap, reporting whether anything was dropped.
fn cut(text: String, already: bool) -> (String, bool) {
    if already || text.len() as u64 > MAX_TEXT_BYTES {
        let end = h_agent_core::text::truncate_utf8(&text, MAX_TEXT_BYTES as usize).len();
        return (text[..end].to_string(), true);
    }
    (text, false)
}

fn status_word(code: &str) -> &'static str {
    let mut chars = code.chars();
    let index = chars.next().unwrap_or(' ');
    let worktree = chars.next().unwrap_or(' ');
    if index == '?' || worktree == '?' {
        return "untracked";
    }
    if index == 'R' || worktree == 'R' {
        return "renamed";
    }
    if index == 'A' || worktree == 'A' {
        return "added";
    }
    if index == 'D' || worktree == 'D' {
        return "deleted";
    }
    if index == 'U' || worktree == 'U' {
        return "conflicted";
    }
    "modified"
}

/// Run one read-only git command in `workspace`; `None` when it cannot run.
fn git(workspace: &str, args: &[&str]) -> Option<String> {
    git_bytes(workspace, args).map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

/// Raw stdout of a read-only git command. Machine-read output (status and
/// numstat) uses this so NUL-delimited records survive non-ASCII paths.
fn git_bytes(workspace: &str, args: &[&str]) -> Option<Vec<u8>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(workspace)
        .arg("--no-pager")
        // Paths are data, not a display format: without this git quotes
        // non-ASCII names and octal-escapes their bytes.
        .arg("-c")
        .arg("core.quotepath=false")
        .args(args)
        // Never prompt, never take a lock for a read, never page.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(output.stdout)
}

/// Run a git command that changes the tree, keeping its own explanation on
/// failure.
///
/// The read helper above answers `None` because a read that cannot run and a read
/// that found nothing are the same fact. A write is different: git's stderr is
/// the only thing that says *why* it refused, and a route that threw that away
/// would leave the operator with "it did not work".
fn git_checked(workspace: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(workspace)
        .arg("--no-pager")
        .arg("-c")
        .arg("core.quotepath=false")
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if detail.is_empty() {
            format!("git exited with {}", output.status)
        } else {
            detail
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

impl Listing {
    pub fn to_json(&self) -> Value {
        let entries: Vec<Value> = self
            .entries
            .iter()
            .map(|entry| {
                let mut row = json!({"name": entry.name, "kind": entry.kind});
                if let Some(size) = entry.size {
                    row["size"] = json!(size);
                }
                row
            })
            .collect();
        json!({"path": self.path, "entries": entries})
    }
}

impl FileBody {
    pub fn to_json(&self) -> Value {
        json!({
            "path": self.path,
            "size": self.size,
            "text": self.text,
            "truncated": self.truncated,
            "binary": self.binary,
            "sha256": self.sha256,
        })
    }
}

impl Written {
    pub fn to_json(&self) -> Value {
        json!({
            "path": self.path,
            "bytes": self.bytes,
            "sha256": self.sha256,
        })
    }
}

impl Change {
    pub fn to_json(&self) -> Value {
        json!({
            "path": self.path,
            "status": self.status,
            "additions": self.additions,
            "deletions": self.deletions,
        })
    }
}

impl DiffBody {
    pub fn to_json(&self) -> Value {
        json!({
            "path": self.path,
            "status": self.status,
            "text": self.text,
            "truncated": self.truncated,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let path = std::env::temp_dir()
            .join("agent-workspace-route")
            .join(name);
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("scratch");
        path
    }

    #[test]
    fn workspace_of_reads_the_start_record_from_the_log() {
        let root = scratch("workspace-of");
        let log = root.join("s1.jsonl");
        let mut event = Event::new(
            "s1",
            h_agent_core::EventType("session/start"),
            Some(serde_json::json!({"workspace": "E:/ws"})),
        );
        // `Event::new` leaves the envelope for the store to stamp; this test
        // writes the line itself, so stamp the fields `parse_line` validates.
        event.seq = 1;
        event.id = "e1".to_string();
        event.ts = 1;
        fs::write(&log, format!("{}\n", event.canonical().expect("event"))).expect("log");

        assert_eq!(workspace_of(&log).expect("workspace"), "E:/ws");
        assert_eq!(
            workspace_of(&root.join("missing.jsonl")),
            Err(Problem::NoSession)
        );
    }

    #[test]
    fn a_future_version_log_is_refused_instead_of_skipped() {
        let root = scratch("workspace-of-v2");
        let log = root.join("s2.jsonl");
        fs::write(&log, "{\"v\":2}\n").expect("future log");
        assert_eq!(workspace_of(&log), Err(Problem::BadLog));
    }

    #[test]
    fn a_relative_path_is_split_and_a_climb_is_refused() {
        assert_eq!(components("").expect("empty"), Vec::<String>::new());
        assert_eq!(components(".").expect("dot"), Vec::<String>::new());
        assert_eq!(
            components("src/main.rs").expect("plain"),
            vec!["src".to_string(), "main.rs".to_string()]
        );
        assert_eq!(
            components("./src//main.rs").expect("noise"),
            vec!["src".to_string(), "main.rs".to_string()]
        );
        assert_eq!(components("/etc/passwd"), Err(Problem::BadPath));
        assert_eq!(components("C:/Windows"), Err(Problem::BadPath));
        assert_eq!(components("..\\..\\secret"), Err(Problem::BadPath));
        assert_eq!(components("src/../../secret"), Err(Problem::BadPath));
    }

    #[test]
    fn a_listing_sorts_directories_first_and_hides_the_repository_metadata() {
        let root = scratch("listing");
        fs::create_dir_all(root.join("zeta")).expect("dir");
        fs::create_dir_all(root.join(".git")).expect("git dir");
        // 构建产物也是垃圾，而且是大垃圾：列它一次要读几万个条目，而它从来不是源码。
        fs::create_dir_all(root.join("target").join("debug")).expect("target dir");
        fs::create_dir_all(root.join("node_modules").join("left-pad")).expect("modules dir");
        fs::write(root.join("Beta.txt"), "b").expect("file");
        fs::write(root.join("alpha.txt"), "a").expect("file");
        let listing = list_dir(root.to_str().expect("utf8"), "").expect("listing");
        let names: Vec<&str> = listing.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["zeta", "alpha.txt", "Beta.txt"]);
        assert_eq!(listing.entries[0].kind, "dir");
        assert_eq!(listing.entries[1].size, Some(1));
        assert_eq!(listing.path, "");
    }

    #[test]
    fn a_path_through_a_symlink_out_of_the_workspace_is_refused() {
        let root = scratch("symlink");
        fs::create_dir_all(root.join("ws")).expect("ws");
        fs::write(root.join("outside.txt"), "secret").expect("outside");
        let link = root.join("ws").join("escape");
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(root.join("outside.txt"), &link);
        #[cfg(not(windows))]
        let made = std::os::unix::fs::symlink(root.join("outside.txt"), &link);
        if made.is_err() {
            // Creating a symlink can need a privilege this account lacks; the
            // lexical check is still covered above.
            return;
        }
        let workspace = root.join("ws");
        let refused = read_file(workspace.to_str().expect("utf8"), "escape");
        assert_eq!(refused, Err(Problem::BadPath));
    }

    #[test]
    fn a_new_file_below_a_directory_junction_is_refused() {
        let root = scratch("junction-new-file");
        let workspace = root.join("ws");
        let outside = root.join("outside");
        fs::create_dir_all(&workspace).expect("workspace");
        fs::create_dir_all(&outside).expect("outside");
        let link = workspace.join("link");

        #[cfg(windows)]
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&outside)
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false);
        #[cfg(not(windows))]
        let made = std::os::unix::fs::symlink(&outside, &link).is_ok();
        assert!(
            made,
            "could not create the junction/symlink needed to exercise the escape"
        );

        let refused = write_file(
            workspace.to_str().expect("utf8"),
            "link/new.txt",
            "escaped",
            None,
        );
        assert_eq!(refused, Err(Problem::BadPath));
        assert!(
            !outside.join("new.txt").exists(),
            "a new file crossed the directory junction"
        );
    }

    #[test]
    fn a_file_is_read_and_a_binary_one_is_named_rather_than_guessed() {
        let root = scratch("read");
        fs::write(root.join("note.txt"), "hello\n").expect("file");
        fs::write(root.join("blob.bin"), [0u8, 1, 2, 3]).expect("file");
        let workspace = root.to_str().expect("utf8");
        let text = read_file(workspace, "note.txt").expect("text");
        assert_eq!(text.text, "hello\n");
        assert_eq!(text.size, 6);
        assert!(!text.truncated);
        assert!(!text.binary);

        let blob = read_file(workspace, "blob.bin").expect("blob");
        assert!(blob.binary);
        assert_eq!(blob.text, "");

        assert_eq!(read_file(workspace, "nope.txt"), Err(Problem::NotFound));
        assert_eq!(read_file(workspace, ".."), Err(Problem::BadPath));
    }

    #[test]
    fn a_large_file_is_cut_at_the_cap_and_says_so() {
        let root = scratch("large");
        let body = "x".repeat((MAX_TEXT_BYTES + 32) as usize);
        fs::write(root.join("big.txt"), &body).expect("file");
        let read = read_file(root.to_str().expect("utf8"), "big.txt").expect("read");
        assert!(read.truncated);
        assert_eq!(read.text.len() as u64, MAX_TEXT_BYTES);
        assert_eq!(read.size, MAX_TEXT_BYTES + 32);
    }

    #[test]
    fn a_directory_is_not_a_file_and_a_file_is_not_a_directory() {
        let root = scratch("kinds");
        fs::create_dir_all(root.join("dir")).expect("dir");
        fs::write(root.join("file.txt"), "x").expect("file");
        let workspace = root.to_str().expect("utf8");
        assert_eq!(read_file(workspace, "dir"), Err(Problem::NotAFile));
        assert_eq!(list_dir(workspace, "file.txt"), Err(Problem::NotADirectory));
    }

    #[test]
    fn a_directory_with_no_git_repository_reports_no_changes() {
        let root = scratch("nogit");
        assert_eq!(list_diff(root.to_str().expect("utf8")), Ok(Vec::new()));
    }

    #[test]
    fn a_nested_workspace_lists_only_its_own_changes() {
        let Some(root) = repo("diff-nested") else {
            return;
        };
        let nested = root.join("sub");
        fs::create_dir_all(&nested).expect("sub");
        fs::write(root.join("outside.txt"), "outside\n").expect("outside");
        fs::write(nested.join("inside.txt"), "inside\n").expect("inside");
        let changes = list_diff(nested.to_str().expect("utf8")).expect("changes");
        // Git resolves from the enclosing repository root. Without the prefix
        // filter this would report every dirty file in the parent project.
        assert_eq!(
            changes
                .iter()
                .map(|change| change.path.as_str())
                .collect::<Vec<_>>(),
            vec!["inside.txt"],
        );
    }

    #[test]
    fn non_ascii_paths_are_listed_and_diffable_inside_a_nested_workspace() {
        let Some(root) = repo("diff-unicode") else {
            return;
        };
        let nested = root.join("资料");
        fs::create_dir_all(&nested).expect("nested dir");
        fs::write(nested.join("中文 文件.txt"), "一\n二\n").expect("file");
        let workspace = nested.to_str().expect("utf8");
        let changes = list_diff(workspace).expect("changes");
        assert_eq!(
            changes
                .iter()
                .map(|change| change.path.as_str())
                .collect::<Vec<_>>(),
            vec!["中文 文件.txt"],
        );
        let diff = diff_for(workspace, "中文 文件.txt").expect("diff");
        assert_eq!(diff.status, "untracked");
        assert!(diff.text.contains("+一"), "text was {:?}", diff.text);
    }

    #[test]
    fn a_renamed_non_ascii_file_uses_its_destination_path() {
        let Some(root) = repo("diff-rename") else {
            return;
        };
        let run = |args: &[&str]| {
            assert!(Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(args)
                .output()
                .expect("git")
                .status
                .success());
        };
        fs::write(root.join("旧名.txt"), "same\n").expect("file");
        run(&["add", "--", "旧名.txt"]);
        run(&["commit", "--quiet", "-m", "first"]);
        run(&["mv", "--", "旧名.txt", "新名.txt"]);
        let workspace = root.to_str().expect("utf8");
        let changes = list_diff(workspace).expect("changes");
        assert_eq!(
            changes
                .iter()
                .map(|change| (change.path.as_str(), change.status))
                .collect::<Vec<_>>(),
            vec![("新名.txt", "renamed")],
        );
        let diff = diff_for(workspace, "新名.txt").expect("diff");
        assert_ne!(diff.status, "unchanged");
        assert!(!diff.text.is_empty(), "diff for the destination was empty");
    }

    /// A real repository, or `None` when `git` cannot run here.
    ///
    /// Returning `None` rather than panicking keeps the suites below honest on a
    /// machine without git: they report a skip instead of a failure that names
    /// the wrong thing.
    fn repo(name: &str) -> Option<PathBuf> {
        fn run(dir: &Path, args: &[&str]) -> bool {
            Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(args)
                .env("GIT_OPTIONAL_LOCKS", "0")
                .env("GIT_TERMINAL_PROMPT", "0")
                .output()
                .map(|out| out.status.success())
                .unwrap_or(false)
        }
        let root = scratch(name);
        if !run(&root, &["init", "--quiet"]) {
            return None;
        }
        Some(root)
    }

    #[test]
    fn a_tracked_change_is_shown_as_the_lines_that_moved() {
        let Some(root) = repo("diff-tracked") else {
            return;
        };
        fs::write(root.join("a.txt"), "one\n").expect("file");
        // Committed, not merely staged: a staged-but-uncommitted file reads as
        // "added", and the point of this test is a *modification*.
        assert!(Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(["add", "a.txt"])
            .output()
            .expect("add")
            .status
            .success());
        assert!(Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(["commit", "--quiet", "-m", "first"])
            .output()
            .expect("commit")
            .status
            .success());
        fs::write(root.join("a.txt"), "one\ntwo\n").expect("file");
        let workspace = root.to_str().expect("utf8");
        let diff = diff_for(workspace, "a.txt").expect("diff");
        assert_eq!(diff.path, "a.txt");
        assert_eq!(diff.status, "modified");
        assert!(diff.text.contains("+two"), "text was {:?}", diff.text);
        assert!(!diff.truncated);
    }

    #[test]
    fn an_untracked_file_is_shown_as_every_line_added() {
        let Some(root) = repo("diff-untracked") else {
            return;
        };
        fs::write(root.join("new.txt"), "alpha\nbeta\n").expect("file");
        let workspace = root.to_str().expect("utf8");
        let diff = diff_for(workspace, "new.txt").expect("diff");
        assert_eq!(diff.status, "untracked");
        // `git diff` prints nothing for an untracked path, so the answer is
        // synthesised: without this a reviewer of a brand-new file sees an empty
        // panel and concludes nothing changed.
        assert!(
            diff.text.contains("+++ b/new.txt"),
            "text was {:?}",
            diff.text
        );
        assert!(diff.text.contains("+alpha"));
        assert!(diff.text.contains("+beta"));
    }

    #[test]
    fn a_file_whose_bytes_are_committed_has_no_lines_to_show() {
        let Some(root) = repo("diff-clean") else {
            return;
        };
        fs::write(root.join("same.txt"), "steady\n").expect("file");
        let workspace = root.to_str().expect("utf8");
        let diff = diff_for(workspace, "same.txt").expect("diff");
        assert_eq!(diff.status, "untracked");
        // Once it is committed there is nothing to review, and the empty text is
        // the honest answer rather than a synthesised "everything is new".
        assert!(Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(["add", "same.txt"])
            .output()
            .expect("add")
            .status
            .success());
        assert!(Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(["commit", "--quiet", "-m", "first"])
            .output()
            .expect("commit")
            .status
            .success());
        let diff = diff_for(workspace, "same.txt").expect("diff");
        assert_eq!(diff.status, "unchanged");
        assert_eq!(diff.text, "");
    }

    #[test]
    fn a_diff_may_not_climb_out_of_the_workspace() {
        let Some(root) = repo("diff-climb") else {
            return;
        };
        let workspace = root.to_str().expect("utf8");
        assert_eq!(diff_for(workspace, "../outside.txt"), Err(Problem::BadPath));
        assert_eq!(diff_for(workspace, ""), Err(Problem::NotAFile));
    }

    #[test]
    fn a_save_replaces_the_bytes_and_reports_the_new_digest() {
        let root = scratch("write");
        fs::write(root.join("note.txt"), "before\n").expect("file");
        let workspace = root.to_str().expect("utf8");
        let opened = read_file(workspace, "note.txt").expect("read");
        let saved =
            write_file(workspace, "note.txt", "after\n", Some(&opened.sha256)).expect("save");
        assert_eq!(saved.path, "note.txt");
        assert_eq!(saved.bytes, 6);
        assert_eq!(
            fs::read_to_string(root.join("note.txt")).expect("disk"),
            "after\n"
        );
        assert_eq!(saved.sha256, h_agent_core::sha256_hex(b"after\n"));
        // The digest the save reported is the one a later read will hand back,
        // which is what makes it usable as a token.
        assert_eq!(
            read_file(workspace, "note.txt").expect("read").sha256,
            saved.sha256
        );
    }

    #[test]
    fn concurrent_saves_with_one_token_have_exactly_one_winner() {
        use std::sync::{Arc, Barrier};

        let root = scratch("concurrent-save");
        fs::write(root.join("note.txt"), "before\n").expect("file");
        let workspace = root.to_str().expect("utf8").to_string();
        let opened = read_file(&workspace, "note.txt").expect("read");
        let gate = Arc::new(Barrier::new(16));
        let mut handles = Vec::new();
        for index in 0..16 {
            let workspace = workspace.clone();
            let expected = opened.sha256.clone();
            let gate = Arc::clone(&gate);
            handles.push(std::thread::spawn(move || {
                let text = format!("writer-{index}\n");
                gate.wait();
                (
                    text.clone(),
                    write_file(&workspace, "note.txt", &text, Some(&expected)),
                )
            }));
        }
        let results: Vec<_> = handles
            .into_iter()
            .map(|handle| handle.join().expect("join save"))
            .collect();
        let winners: Vec<_> = results
            .iter()
            .filter_map(|(text, result)| result.as_ref().ok().map(|_| text.clone()))
            .collect();
        assert_eq!(winners.len(), 1, "only one save may consume the token");
        assert_eq!(
            results
                .iter()
                .filter(|(_, result)| *result == Err(Problem::Conflict))
                .count(),
            15,
            "every later save must see a conflict"
        );
        assert_eq!(
            fs::read_to_string(root.join("note.txt")).expect("disk"),
            winners[0],
            "the winning save must be the bytes on disk"
        );
    }

    #[test]
    fn a_save_creates_a_file_that_is_not_there_yet() {
        let root = scratch("create");
        let workspace = root.to_str().expect("utf8");
        let saved = write_file(workspace, "fresh.txt", "hello", None).expect("save");
        assert_eq!(saved.bytes, 5);
        assert_eq!(
            fs::read_to_string(root.join("fresh.txt")).expect("disk"),
            "hello"
        );
    }

    #[test]
    fn a_stale_digest_is_a_conflict_and_the_file_is_left_alone() {
        let root = scratch("conflict");
        fs::write(root.join("note.txt"), "original\n").expect("file");
        let workspace = root.to_str().expect("utf8");
        let stale = h_agent_core::sha256_hex(b"something else");
        assert_eq!(
            write_file(workspace, "note.txt", "mine\n", Some(&stale)),
            Err(Problem::Conflict)
        );
        assert_eq!(
            fs::read_to_string(root.join("note.txt")).expect("disk"),
            "original\n"
        );
        // A digest for a file that is gone is the same disagreement.
        assert_eq!(
            write_file(workspace, "gone.txt", "x", Some(&stale)),
            Err(Problem::Conflict)
        );
        assert!(!root.join("gone.txt").exists());
    }

    #[test]
    fn a_save_may_not_climb_out_of_the_workspace_nor_replace_a_directory() {
        let root = scratch("write-bounds");
        fs::create_dir_all(root.join("ws")).expect("ws");
        fs::create_dir_all(root.join("ws").join("dir")).expect("dir");
        fs::write(root.join("inside.txt"), "a").expect("file");
        let workspace = root.join("ws");
        let workspace = workspace.to_str().expect("utf8");
        assert_eq!(
            write_file(workspace, "../inside.txt", "x", None),
            Err(Problem::BadPath)
        );
        assert_eq!(
            write_file(workspace, "C:/Windows/win.ini", "x", None),
            Err(Problem::BadPath)
        );
        assert_eq!(write_file(workspace, "", "x", None), Err(Problem::NotAFile));
        assert_eq!(
            write_file(workspace, "dir", "x", None),
            Err(Problem::NotAFile)
        );
        // The file outside the workspace must still hold its original bytes.
        assert_eq!(
            fs::read_to_string(root.join("inside.txt")).expect("disk"),
            "a"
        );
    }

    #[test]
    fn a_save_refuses_to_overwrite_a_binary_or_oversized_file() {
        let root = scratch("write-guards");
        fs::write(root.join("blob.bin"), [0u8, 1, 2, 3]).expect("file");
        let big = vec![b'x'; (MAX_TEXT_BYTES + 8) as usize];
        fs::write(root.join("big.txt"), &big).expect("file");
        let workspace = root.to_str().expect("utf8");
        assert_eq!(
            write_file(workspace, "blob.bin", "text", None),
            Err(Problem::Binary)
        );
        assert_eq!(
            write_file(workspace, "big.txt", "text", None),
            Err(Problem::TooLarge)
        );
        let oversized = "x".repeat(MAX_WRITE_BYTES + 1);
        assert_eq!(
            write_file(workspace, "note.txt", &oversized, None),
            Err(Problem::TooLarge)
        );
    }

    #[test]
    fn a_save_leaves_no_temporary_file_behind() {
        let root = scratch("write-temp");
        fs::write(root.join("note.txt"), "before").expect("file");
        let workspace = root.to_str().expect("utf8");
        write_file(workspace, "note.txt", "after", None).expect("save");
        let names: Vec<String> = fs::read_dir(&root)
            .expect("dir")
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["note.txt".to_string()]);
    }

    #[test]
    fn a_read_of_a_file_that_is_too_large_to_hold_carries_no_digest() {
        let root = scratch("write-token");
        let big = vec![b'x'; (MAX_TEXT_BYTES + 8) as usize];
        fs::write(root.join("big.txt"), &big).expect("file");
        let read = read_file(root.to_str().expect("utf8"), "big.txt").expect("read");
        assert!(read.truncated);
        // Empty, not the digest of the prefix: a token describing the first
        // megabyte would authorise replacing the rest unseen.
        assert_eq!(read.sha256, "");
    }

    /// Write a file and commit it, so later steps have a committed version.
    fn commit(root: &Path, name: &str, text: &str) {
        fs::write(root.join(name), text).expect("file");
        for args in [vec!["add", name], vec!["commit", "--quiet", "-m", "c"]] {
            let done = Command::new("git")
                .arg("-C")
                .arg(root)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(&args)
                .output()
                .expect("git");
            assert!(done.status.success(), "git {args:?} failed");
        }
    }

    #[test]
    fn a_revert_puts_the_committed_bytes_back_and_reports_them() {
        let Some(root) = repo("revert-basic") else {
            return;
        };
        commit(&root, "a.txt", "committed\n");
        fs::write(root.join("a.txt"), "scribbled over\n").expect("file");
        let workspace = root.to_str().expect("utf8");

        let written = revert_file(workspace, "a.txt").expect("revert");
        assert_eq!(written.path, "a.txt");
        // Compare against what landed, not against the literal: `git checkout`
        // rewrites line endings when the repository asks for it (autocrlf on
        // Windows), so the committed blob "committed\n" arrives as
        // "committed\r\n" and the digest describes those bytes. Asserting the
        // literal would make this test a statement about the developer's git
        // configuration.
        let bytes = fs::read(root.join("a.txt")).expect("read");
        assert_eq!(written.bytes, bytes.len() as u64);
        assert_eq!(written.sha256, h_agent_core::sha256_hex(&bytes));
        assert_eq!(
            String::from_utf8(bytes).expect("utf8").trim_end(),
            "committed"
        );
        assert_eq!(
            fs::read_to_string(root.join("a.txt"))
                .expect("read")
                .trim_end(),
            "committed"
        );
    }

    #[test]
    fn a_revert_brings_back_a_file_that_was_deleted() {
        let Some(root) = repo("revert-deleted") else {
            return;
        };
        commit(&root, "a.txt", "committed\n");
        fs::remove_file(root.join("a.txt")).expect("remove");
        let workspace = root.to_str().expect("utf8");

        revert_file(workspace, "a.txt").expect("revert");
        assert_eq!(
            fs::read_to_string(root.join("a.txt"))
                .expect("read")
                .trim_end(),
            "committed"
        );
    }

    #[test]
    fn a_revert_refuses_an_untracked_file_instead_of_deleting_it() {
        let Some(root) = repo("revert-untracked") else {
            return;
        };
        fs::write(root.join("draft.txt"), "mine\n").expect("file");
        let workspace = root.to_str().expect("utf8");
        assert_eq!(
            revert_file(workspace, "draft.txt"),
            Err(Problem::NotTracked)
        );
        // Refused means untouched: a revert is not a delete.
        assert_eq!(
            fs::read_to_string(root.join("draft.txt")).expect("read"),
            "mine\n"
        );
    }

    #[test]
    fn a_revert_refuses_a_file_that_was_never_committed() {
        let Some(root) = repo("revert-staged") else {
            return;
        };
        // Staged but never committed: tracked, and still nothing to go back to.
        fs::write(root.join("staged.txt"), "new\n").expect("file");
        assert!(Command::new("git")
            .arg("-C")
            .arg(&root)
            .arg("add")
            .arg("staged.txt")
            .output()
            .expect("add")
            .status
            .success());
        let workspace = root.to_str().expect("utf8");
        assert_eq!(
            revert_file(workspace, "staged.txt"),
            Err(Problem::NotTracked)
        );
    }

    #[test]
    fn a_revert_in_a_directory_with_no_repository_says_so() {
        let root = scratch("revert-norepo");
        fs::write(root.join("a.txt"), "text\n").expect("file");
        assert_eq!(
            revert_file(root.to_str().expect("utf8"), "a.txt"),
            Err(Problem::NoRepository)
        );
    }

    #[test]
    fn a_revert_may_not_climb_out_of_the_workspace() {
        let Some(root) = repo("revert-climb") else {
            return;
        };
        assert_eq!(
            revert_file(root.to_str().expect("utf8"), "../outside.txt"),
            Err(Problem::BadPath)
        );
    }

    #[test]
    fn a_search_finds_a_line_in_a_nested_file_and_skips_the_noise() {
        let root = scratch("search-basic");
        fs::create_dir_all(root.join("src/deep")).expect("dirs");
        fs::create_dir_all(root.join("node_modules/left-pad")).expect("dirs");
        fs::create_dir_all(root.join("target/debug")).expect("dirs");
        fs::write(
            root.join("src/deep/thing.rs"),
            "fn main() {\n    let 名字 = 1;\n}\n",
        )
        .expect("file");
        fs::write(root.join("README.md"), "nothing to see\n").expect("file");
        // 噪声目录里放一个一定命中的词：它出现在结果里，就说明跳过名单坏了。
        fs::write(root.join("node_modules/left-pad/index.js"), "NEEDLE\n").expect("file");
        fs::write(root.join("target/debug/out.txt"), "NEEDLE\n").expect("file");

        let found = search(root.to_str().expect("utf8"), "名字", MAX_MATCHES).expect("search");
        assert_eq!(found.hits.len(), 1, "{:?}", found.hits);
        assert_eq!(found.hits[0].path, "src/deep/thing.rs");
        assert_eq!(found.hits[0].line, 2);
        assert_eq!(found.hits[0].column, 9);
        assert_eq!(found.hits[0].text, "    let 名字 = 1;");
        assert_eq!(found.files, 2, "只有源码与 README 该被读");
        assert!(!found.truncated);

        let noise = search(root.to_str().expect("utf8"), "NEEDLE", MAX_MATCHES).expect("search");
        assert!(noise.hits.is_empty(), "{:?}", noise.hits);
    }

    #[test]
    fn a_search_is_case_insensitive_and_reports_the_line_as_written() {
        let root = scratch("search-case");
        fs::write(root.join("a.txt"), "Alpha\nbeta\nALPHA again\n").expect("file");
        let found = search(root.to_str().expect("utf8"), "alpha", MAX_MATCHES).expect("search");
        assert_eq!(found.hits.len(), 2, "{:?}", found.hits);
        assert_eq!(found.hits[0].text, "Alpha");
        assert_eq!(found.hits[1].text, "ALPHA again");
        assert_eq!(found.hits[1].line, 3);
    }

    #[test]
    fn a_search_with_no_needle_is_refused_rather_than_matching_everything() {
        let root = scratch("search-empty");
        fs::write(root.join("a.txt"), "x\n").expect("file");
        assert_eq!(
            search(root.to_str().expect("utf8"), "   ", MAX_MATCHES),
            Err(Problem::EmptyQuery)
        );
    }

    #[test]
    fn a_search_skips_bytes_it_could_not_render_as_text() {
        let root = scratch("search-binary");
        fs::write(root.join("blob.bin"), [0u8, 1, 2, b'N', b'E', b'E', b'D']).expect("file");
        fs::write(root.join("text.txt"), "NEEDLE\n").expect("file");
        let found = search(root.to_str().expect("utf8"), "NEEDLE", MAX_MATCHES).expect("search");
        assert_eq!(found.hits.len(), 1, "{:?}", found.hits);
        assert_eq!(found.hits[0].path, "text.txt");
    }

    #[test]
    fn a_search_stops_at_the_limit_and_says_the_answer_is_incomplete() {
        let root = scratch("search-limit");
        let body: String = (0..20).map(|_| "hit\n").collect();
        fs::write(root.join("many.txt"), body).expect("file");
        let found = search(root.to_str().expect("utf8"), "hit", 3).expect("search");
        assert_eq!(found.hits.len(), 3);
        assert!(found.truncated, "截断必须说出来，否则读者以为只有三条");
    }

    #[test]
    fn a_search_does_not_follow_a_symlink_out_of_the_workspace() {
        let root = scratch("search-link");
        let outside = scratch("search-link-outside");
        fs::write(outside.join("secret.txt"), "NEEDLE\n").expect("file");
        fs::write(root.join("inside.txt"), "nothing\n").expect("file");
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(&outside, root.join("link")).is_ok();
        #[cfg(not(windows))]
        let linked = std::os::unix::fs::symlink(&outside, root.join("link")).is_ok();
        if !linked {
            // 没有建符号链接的权限（Windows 上非管理员常见）：跳过，而不是假装通过。
            return;
        }
        let found = search(root.to_str().expect("utf8"), "NEEDLE", MAX_MATCHES).expect("search");
        assert!(found.hits.is_empty(), "{:?}", found.hits);
    }

    #[test]
    fn a_path_search_ranks_an_exact_name_before_a_longer_path() {
        let root = scratch("path-search-rank");
        fs::create_dir_all(root.join("web/src/morrow")).expect("dirs");
        fs::write(root.join("web/src/morrow/MorrowComposer.tsx"), "x").expect("file");
        fs::write(root.join("MorrowComposer.tsx"), "x").expect("file");
        let found = search_paths(root.to_str().expect("utf8"), "MorrowComposer.tsx", 20)
            .expect("path search");
        assert_eq!(found.hits[0].path, "MorrowComposer.tsx");
        assert!(found
            .hits
            .iter()
            .all(|hit| hit.path.contains("MorrowComposer")));
    }

    #[test]
    fn a_path_search_skips_build_output_and_says_when_it_stopped() {
        let root = scratch("path-search-noise");
        fs::create_dir_all(root.join("target/debug")).expect("dirs");
        fs::create_dir_all(root.join("dist-old-1")).expect("dirs");
        fs::write(root.join("target/debug/Needle.rs"), "x").expect("file");
        fs::write(root.join("dist-old-1/Needle.rs"), "x").expect("file");
        fs::write(root.join("Needle.rs"), "x").expect("file");
        fs::write(root.join("Needle.bak.rs"), "x").expect("file");
        let found = search_paths(root.to_str().expect("utf8"), "Needle", 1).expect("path search");
        assert_eq!(found.hits.len(), 1);
        assert_eq!(found.hits[0].path, "Needle.rs");
        assert!(
            found.truncated,
            "more matches than the limit must be stated"
        );
    }

    #[test]
    fn an_empty_path_search_is_refused() {
        let root = scratch("path-search-empty");
        assert_eq!(
            search_paths(root.to_str().expect("utf8"), "  ", 20),
            Err(Problem::EmptyQuery)
        );
    }
}
