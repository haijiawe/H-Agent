//! The file tools, moved onto a remote workspace.
//!
//! This is a separate tool set rather than a flag inside `fs.rs`: the local
//! `fs_*` tools own a `std::path` resolved against the harness's workspace, and
//! quietly replacing its filesystem behind it would make every containment
//! check in this tree describe a tree nobody is touching. Here every call
//! starts with the remote workspace, resolves the path on that host, and
//! writes a tool result that says so. When this set is registered the local
//! file tools are absent, so the model cannot accidentally edit a stale local
//! checkout while believing it is on the remote host.
//!
//! The transport is the same OpenSSH command runner `shell` uses. A file
//! operation is a small `/bin/sh` script; the path is checked remotely
//! (`pwd -P` for the parent and `realpath` for an existing target) so a symlink
//! inside the workspace cannot point the operation out of it. That remote
//! check is the boundary; the harness's own path check is deliberately not
//! reused because the local path has no relation to the remote one.
//!
//! What this deliberately does not do:
//!
//! * `read_image` and `worktree` are absent in this set. An image part is
//!   re-read from the local workspace on later turns, and a remote path would
//!   silently poison the history; worktree manages a local git checkout.
//!   `shell` remains available for both jobs on the remote host.
//! * There is no `escalate`: a remote path outside the remote workspace is
//!   refused, not offered to an operator whose local approval prompt has no
//!   authority there.
//! * A regular expression is sent to the remote `grep -E`. That engine is POSIX
//!   ERE, not RE2; the local tool validates the expression with Rust's `regex`
//!   crate before sending it, so unsupported syntax fails here rather than
//!   producing a different answer over there.

use std::io::{BufRead, BufReader, Cursor};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use regex::Regex;
use serde::Deserialize;
use serde_json::json;

use agent_evolution_exec::{Pipe, Result as ExecResult, Runner};

use crate::builtin::fs::{
    glob_match, normalize_pattern, validate_glob, CODE_AMBIGUOUS, CODE_BINARY,
};
use crate::builtin::image::{sniff_media_type_bytes, ALLOWED_MEDIA_TYPES, MAX_IMAGE_BYTES};
use crate::builtin::lines;
use crate::contract::{
    decode_args, Call, Result, CODE_DENIED, CODE_IO_ERROR, CODE_NOT_FOUND, CODE_OUTSIDE_WORKSPACE,
    ERR_BAD_ARGS,
};
use crate::receipt::{self, Lookup, Receipts};
use crate::remote::{shell_quote, RemoteShell};
use crate::truncate::{truncate, DefaultLimits};
use crate::Tool;

const BINARY_SNIFF_BYTES: usize = 8 << 10;
const REMOTE_READ_MAX: usize = 4 << 20;
const GLOB_MAX_RESULTS: usize = 500;
const GREP_DEFAULT_MAX: usize = 100;
const GREP_MAX_FILE_BYTES: u64 = 2 << 20;
const GLOB_BUDGET: Duration = Duration::from_secs(20);
const GREP_BUDGET: Duration = Duration::from_secs(30);
const GIT_BUDGET: Duration = Duration::from_secs(30);
const FS_PROBE_BUDGET: Duration = Duration::from_secs(15);
const OUTPUT_RESERVE: usize = 256;
const SEARCH_MAX_MATCHES: usize = 200;
const SEARCH_MAX_FILES: usize = 20_000;
const SEARCH_LINE_BYTES: usize = 400;

static NONCE: AtomicU64 = AtomicU64::new(0);

/// A workspace on an SSH host whose files are reached through small remote
/// scripts. Cloning it is cheap: the destination and flags are immutable.
#[derive(Clone)]
pub struct RemoteFs {
    shell: RemoteShell,
    runner: Arc<dyn Runner + Send + Sync>,
}

impl RemoteFs {
    pub fn new(shell: RemoteShell) -> Self {
        Self {
            shell,
            runner: Arc::new(Pipe),
        }
    }

    /// The seam tests use to observe commands without an SSH server.
    pub fn with_runner(mut self, runner: Arc<dyn Runner + Send + Sync>) -> Self {
        self.runner = runner;
        self
    }

    pub fn target(&self) -> &str {
        self.shell.target()
    }

    /// A clone of the transport, for tools that need both remote files and
    /// remote commands (`verify` reads a manifest and then runs its commands).
    pub fn shell(&self) -> RemoteShell {
        self.shell.clone()
    }

    pub fn workspace(&self) -> &str {
        self.shell.workspace()
    }

    fn run(
        &self,
        script: &str,
        stdin: Option<Vec<u8>>,
        timeout: Duration,
        max_output: usize,
    ) -> std::result::Result<ExecResult, RemoteFsError> {
        let mut command = self
            .shell
            .command(script, timeout)
            .max_output_bytes(max_output);
        if let Some(input) = stdin {
            command = command.stdin(input);
        }
        self.runner
            .run(command)
            .map_err(|error| RemoteFsError::Connection(error.message().to_string()))
    }

    /// Run one already-built remote shell script and return its result without
    /// turning a non-zero exit into an error.
    ///
    /// `browser_check` needs the helper's JSON even when the check failed (the
    /// report explains why), so this is deliberately the raw seam. File
    /// operations should keep using `execute`/their typed wrappers, which do
    /// classify non-zero exits.
    pub fn run_raw(
        &self,
        script: &str,
        stdin: Option<Vec<u8>>,
        timeout: Duration,
        max_output: usize,
    ) -> std::result::Result<ExecResult, RemoteFsError> {
        self.run(script, stdin, timeout, max_output)
    }

    /// The common preamble: resolve the workspace, resolve the requested path
    /// on the remote host, and prove the result is under the workspace before
    /// any operation touches it.
    fn prelude(&self, rel: &str) -> String {
        let workspace = shell_quote(self.shell.workspace());
        let rel = shell_quote(rel);
        format!(
            r#"root=$(CDPATH= cd {workspace} 2>/dev/null && pwd -P) || exit 2
rel={rel}
if [ "$rel" = "." ]; then
  target="$root"
else
  base="$root/$rel"
  if [ -e "$base" ] || [ -L "$base" ]; then
    command -v realpath >/dev/null 2>&1 || exit 5
    target=$(realpath "$base") || exit 4
  else
    parent=$(dirname "$base")
    name=$(basename "$base")
    parent=$(CDPATH= cd "$parent" 2>/dev/null && pwd -P) || exit 4
    target="$parent/$name"
  fi
fi
case "$target" in
  "$root"|"$root"/*) ;;
  *) exit 3 ;;
esac
"#
        )
    }

    fn marker() -> String {
        let n = NONCE.fetch_add(1, Ordering::Relaxed);
        format!("__AGENT_EVOLUTION_FS_{}_{}__", std::process::id(), n)
    }

    fn execute(
        &self,
        script: &str,
        stdin: Option<Vec<u8>>,
        timeout: Duration,
    ) -> std::result::Result<ExecResult, RemoteFsError> {
        let result = self.run(script, stdin, timeout, REMOTE_READ_MAX + 64 * 1024)?;
        if result.exit_code == 255 {
            return Err(RemoteFsError::Connection(stderr_text(&result)));
        }
        if result.exit_code != 0 {
            return Err(classify(result.exit_code, &result));
        }
        Ok(result)
    }

    /// The write preamble additionally creates missing parent directories,
    /// one component at a time, resolving every component that already exists
    /// before creating the next. `mkdir -p` alone would follow an existing
    /// symlink out of the workspace before this process had a chance to check
    /// it.
    fn write_prelude(&self, rel: &str) -> String {
        let workspace = shell_quote(self.shell.workspace());
        let rel = shell_quote(rel);
        format!(
            r#"root=$(CDPATH= cd {workspace} 2>/dev/null && pwd -P) || exit 2
rel={rel}
[ "$rel" = "." ] && exit 6
parent_rel=$(dirname "$rel")
name=$(basename "$rel")
cur="$root"
rest="$parent_rel"
while [ "$rest" != "." ] && [ "$rest" != "/" ]; do
  part=${{rest%%/*}}
  rest=${{rest#*/}}
  [ "$rest" = "$part" ] && rest=.
  candidate="$cur/$part"
  if [ -L "$candidate" ] || [ -e "$candidate" ]; then
    [ -d "$candidate" ] || exit 6
    command -v realpath >/dev/null 2>&1 || exit 5
    cur=$(realpath "$candidate") || exit 4
    case "$cur" in
      "$root"|"$root"/*) ;;
      *) exit 3 ;;
    esac
  else
    mkdir "$candidate" || exit 7
    cur="$candidate"
  fi
done
target="$cur/$name"
if [ -L "$target" ] || [ -e "$target" ]; then
  command -v realpath >/dev/null 2>&1 || exit 5
  target=$(realpath "$target") || exit 4
  case "$target" in
    "$root"|"$root"/*) ;;
    *) exit 3 ;;
  esac
fi
"#
        )
    }

    /// The size and kind of one path, without transferring its bytes.
    ///
    /// `install_remote_workspace` uses this to implement the same refusal order
    /// the local file route has: a directory is not a file, and a file larger
    /// than the editor cap is refused before any read starts.
    pub fn stat(&self, rel: &str) -> std::result::Result<RemoteStat, RemoteFsError> {
        let rel = normalize_relative(rel)?;
        let marker = Self::marker();
        let script = format!(
            "{}\nprintf '%s\\n' {}\nif [ ! -e \"$target\" ] && [ ! -L \"$target\" ]; then exit 4; fi\nif [ -d \"$target\" ]; then printf 'dir\\n'; elif [ -f \"$target\" ]; then size=$(wc -c < \"$target\") || exit 4; printf 'file\\t%s\\n' \"$size\"; else exit 6; fi\n",
            self.prelude(&rel),
            shell_quote(&marker)
        );
        let result = self.execute(&script, None, FS_PROBE_BUDGET)?;
        let body = strip_marker(&result.stdout, &marker)
            .ok_or_else(|| RemoteFsError::Io("remote stat returned no result marker".into()))?;
        let text = String::from_utf8_lossy(&body);
        let text = text.trim();
        if text == "dir" {
            return Ok(RemoteStat {
                kind: RemoteKind::Dir,
                size: None,
            });
        }
        let Some((kind, size)) = text.split_once('\t') else {
            return Err(RemoteFsError::NotAFile(rel));
        };
        if kind != "file" {
            return Err(RemoteFsError::NotAFile(rel));
        }
        let size = size
            .trim()
            .parse::<u64>()
            .map_err(|_| RemoteFsError::Io("remote stat returned a malformed size".into()))?;
        Ok(RemoteStat {
            kind: RemoteKind::File,
            size: Some(size),
        })
    }

    /// List one directory, returning names and kinds without following a
    /// symlink to a directory outside the workspace.
    ///
    /// This is the remote half of the browser file tree. It prunes the same
    /// three names the local route prunes (`.git`, `target`, `node_modules`),
    /// because a listing that includes a 4 GB build directory is not a tree a
    /// person can use.
    pub fn list(&self, rel: &str) -> std::result::Result<Vec<RemoteEntry>, RemoteFsError> {
        let rel = normalize_relative(rel)?;
        let marker = Self::marker();
        let script = format!(
            "{}\nprintf '%s\\n' {}\nif [ ! -e \"$target\" ] && [ ! -L \"$target\" ]; then exit 4; fi\n[ -d \"$target\" ] || exit 6\ncd \"$target\" || exit 4\nfor entry in * .[!.]*; do\n  [ -e \"$entry\" ] || [ -L \"$entry\" ] || continue\n  case \"$entry\" in .git|target|node_modules) continue;; esac\n  if [ -d \"$entry\" ]; then printf 'd\\t\\t%s\\n' \"$entry\"; elif [ -f \"$entry\" ]; then size=$(wc -c < \"$entry\" 2>/dev/null) || continue; printf 'f\\t%s\\t%s\\n' \"$size\" \"$entry\"; fi\ndone\n",
            self.prelude(&rel),
            shell_quote(&marker)
        );
        let result = self.execute(&script, None, FS_PROBE_BUDGET)?;
        if result.truncated {
            return Err(RemoteFsError::Io(
                "directory listing hit the transport cap; open a narrower directory".into(),
            ));
        }
        let body = strip_marker(&result.stdout, &marker)
            .ok_or_else(|| RemoteFsError::Io("remote listing returned no result marker".into()))?;
        let mut entries = Vec::new();
        for line in String::from_utf8_lossy(&body).lines() {
            let line = line.trim_end_matches('\r');
            let mut fields = line.splitn(3, '\t');
            let Some(kind) = fields.next() else {
                continue;
            };
            let Some(size) = fields.next() else {
                continue;
            };
            let Some(name) = fields.next() else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            match kind {
                "d" => entries.push(RemoteEntry {
                    name: name.to_string(),
                    kind: RemoteKind::Dir,
                    size: None,
                }),
                "f" => {
                    let Ok(size) = size.parse::<u64>() else {
                        continue;
                    };
                    entries.push(RemoteEntry {
                        name: name.to_string(),
                        kind: RemoteKind::File,
                        size: Some(size),
                    });
                }
                _ => continue,
            }
        }
        entries.sort_by(|left, right| {
            let by_kind = match (left.kind, right.kind) {
                (RemoteKind::Dir, RemoteKind::File) => std::cmp::Ordering::Less,
                (RemoteKind::File, RemoteKind::Dir) => std::cmp::Ordering::Greater,
                _ => std::cmp::Ordering::Equal,
            };
            by_kind.then_with(|| {
                left.name
                    .to_lowercase()
                    .cmp(&right.name.to_lowercase())
                    .then_with(|| left.name.cmp(&right.name))
            })
        });
        Ok(entries)
    }

    /// Read at most `max` bytes and say whether the file is larger.
    ///
    /// Unlike [`Self::read`], a too-large file is data rather than a refusal:
    /// the browser editor is designed to show a truncated prefix and tell the
    /// reader it did. The returned size is the whole file's size, so the panel
    /// can say how much it did not receive.
    pub fn read_capped(
        &self,
        rel: &str,
        max: usize,
    ) -> std::result::Result<(Vec<u8>, u64, bool), RemoteFsError> {
        self.read_capped_with_limit(rel, max, REMOTE_READ_MAX)
    }

    /// Read an image body. The text cap is deliberately smaller than the image
    /// cap, so this shares the transfer script but owns its own ceiling.
    pub fn read_image_bytes(
        &self,
        rel: &str,
        max: usize,
    ) -> std::result::Result<Vec<u8>, RemoteFsError> {
        let (data, size, truncated) =
            self.read_capped_with_limit(rel, max, MAX_IMAGE_BYTES as usize)?;
        if truncated || size > max as u64 {
            return Err(RemoteFsError::Io(format!(
                "image {rel:?} is {size} bytes, above the {} byte remote image cap",
                max
            )));
        }
        Ok(data)
    }

    /// Read a bounded whole file for a caller that owns its own media cap.
    /// `read_capped_with_limit` keeps the transfer bounded even when the remote
    /// file grows between `stat` and this read.
    pub fn read_bytes_capped(
        &self,
        rel: &str,
        max: usize,
        hard_limit: usize,
    ) -> std::result::Result<Vec<u8>, RemoteFsError> {
        let (data, size, truncated) = self.read_capped_with_limit(rel, max, hard_limit)?;
        if truncated || size > max as u64 {
            return Err(RemoteFsError::Io(format!(
                "file {rel:?} is {size} bytes, above the {max} byte remote cap"
            )));
        }
        Ok(data)
    }

    /// Read the first `head_len` and last `tail_len` bytes of one file, with a
    /// length-prefixed body so binary bytes cannot be mistaken for a separator.
    /// This is the remote counterpart of the local reader's two edge reads.
    pub fn read_media_edges(
        &self,
        rel: &str,
        head_len: usize,
        tail_len: usize,
    ) -> std::result::Result<(Vec<u8>, Vec<u8>), RemoteFsError> {
        let rel = normalize_relative(rel)?;
        let marker = Self::marker();
        let script = format!(
            "{}\nprintf '%s\\n' {}\nprintf '%s %s\\n' {} {}\nhead -c {} \"$target\" || exit 4\ntail -c {} \"$target\" || exit 4\n",
            self.prelude(&rel),
            shell_quote(&marker),
            head_len,
            tail_len,
            head_len,
            tail_len
        );
        let max = head_len.saturating_add(tail_len).saturating_add(64 * 1024);
        let result = self.run(&script, None, FS_PROBE_BUDGET, max)?;
        if result.exit_code == 255 {
            return Err(RemoteFsError::Connection(stderr_text(&result)));
        }
        if result.exit_code != 0 {
            return Err(classify(result.exit_code, &result));
        }
        if result.truncated {
            return Err(RemoteFsError::Io(
                "remote media edges filled the transport buffer".into(),
            ));
        }
        let body = strip_marker(&result.stdout, &marker)
            .ok_or_else(|| RemoteFsError::Io("remote media returned no data marker".into()))?;
        let Some(newline) = body.iter().position(|byte| *byte == b'\n') else {
            return Err(RemoteFsError::Io(
                "remote media returned no length line".into(),
            ));
        };
        let header = std::str::from_utf8(&body[..newline])
            .map_err(|_| RemoteFsError::Io("remote media returned a malformed length".into()))?;
        let mut lengths = header.split_whitespace();
        let seen_head = lengths.next().and_then(|value| value.parse::<usize>().ok());
        let seen_tail = lengths.next().and_then(|value| value.parse::<usize>().ok());
        if seen_head != Some(head_len) || seen_tail != Some(tail_len) {
            return Err(RemoteFsError::Io(
                "remote media returned lengths that do not match the request".into(),
            ));
        }
        let data = &body[newline + 1..];
        if data.len() != head_len.saturating_add(tail_len) {
            return Err(RemoteFsError::Io(format!(
                "remote media returned {} bytes, expected {}",
                data.len(),
                head_len.saturating_add(tail_len)
            )));
        }
        Ok((data[..head_len].to_vec(), data[head_len..].to_vec()))
    }

    fn read_capped_with_limit(
        &self,
        rel: &str,
        max: usize,
        hard_limit: usize,
    ) -> std::result::Result<(Vec<u8>, u64, bool), RemoteFsError> {
        let rel = normalize_relative(rel)?;
        let max = max.clamp(1, hard_limit);
        let marker = Self::marker();
        let script = format!(
            "{}\nprintf '%s\\n' {}\nsize=$(wc -c < \"$target\") || exit 4\nprintf '%s\\n' \"$size\"\ndd if=\"$target\" bs={} count=1 2>/dev/null || exit 4\n",
            self.prelude(&rel),
            shell_quote(&marker),
            max + 1
        );
        let result = self.run(
            &script,
            None,
            FS_PROBE_BUDGET,
            max.saturating_add(64 * 1024),
        )?;
        if result.exit_code == 255 {
            return Err(RemoteFsError::Connection(stderr_text(&result)));
        }
        if result.exit_code != 0 {
            return Err(classify(result.exit_code, &result));
        }
        if result.truncated {
            return Err(RemoteFsError::Io(
                "remote read filled the transport buffer before the file ended".into(),
            ));
        }
        let body = strip_marker(&result.stdout, &marker)
            .ok_or_else(|| RemoteFsError::Io("remote read returned no data marker".into()))?;
        let Some(newline) = body.iter().position(|byte| *byte == b'\n') else {
            return Err(RemoteFsError::Io(
                "remote read returned no size line".into(),
            ));
        };
        let size = std::str::from_utf8(&body[..newline])
            .ok()
            .and_then(|text| text.trim().parse::<u64>().ok())
            .ok_or_else(|| RemoteFsError::Io("remote read returned a malformed size".into()))?;
        let mut data = body[newline + 1..].to_vec();
        let truncated = size > max as u64;
        if data.len() > max {
            data.truncate(max);
        }
        Ok((data, size, truncated))
    }

    /// Replace one file by writing a sibling temporary file and renaming it.
    ///
    /// A visible half-written buffer is the one save failure a reader cannot
    /// recover from; `mv` over the target is atomic on the remote POSIX host.
    /// Parent directories are still created, because that is what the model's
    /// `fs_write` promises; the browser route checks the parent before calling
    /// this, so a typo there is a `404` rather than a new tree.
    pub fn write_atomic(
        &self,
        rel: &str,
        data: &[u8],
    ) -> std::result::Result<usize, RemoteFsError> {
        let rel = normalize_relative(rel)?;
        let marker = Self::marker();
        let n = NONCE.fetch_add(1, Ordering::Relaxed);
        let script = format!(
            "{}\ntmp=\"$target.agent-evolution-{}-{}.tmp\"\ncat > \"$tmp\" || {{ rm -f \"$tmp\"; exit 7; }}\nmv -f \"$tmp\" \"$target\" || {{ rm -f \"$tmp\"; exit 7; }}\nprintf '%s\\n' {}\n",
            self.write_prelude(&rel),
            std::process::id(),
            n,
            shell_quote(&marker)
        );
        let result = self.execute(&script, Some(data.to_vec()), FS_PROBE_BUDGET)?;
        if strip_marker(&result.stdout, &marker).is_none() {
            return Err(RemoteFsError::Io(
                "remote write returned no result marker".into(),
            ));
        }
        Ok(data.len())
    }

    /// Read one file. Refuses a directory and a body larger than the remote
    /// read cap rather than handing the model a silently shortened file.
    pub fn read(&self, rel: &str) -> std::result::Result<Vec<u8>, RemoteFsError> {
        let rel = normalize_relative(rel)?;
        let marker = Self::marker();
        let script = format!(
            "{}\nprintf '%s\\n' {}\ncat \"$target\" || exit 4\n",
            self.prelude(&rel),
            shell_quote(&marker)
        );
        let result = self.execute(&script, None, FS_PROBE_BUDGET)?;
        if result.truncated {
            return Err(RemoteFsError::Io(format!(
                "file {rel:?} is larger than the {} byte remote read cap",
                REMOTE_READ_MAX
            )));
        }
        let data = strip_marker(&result.stdout, &marker)
            .ok_or_else(|| RemoteFsError::Io("remote read returned no data marker".into()))?;
        Ok(data)
    }

    /// Prove that a later writer may create this path, without touching the
    /// current file.
    ///
    /// `write_atomic` would replace the target with the caller's bytes, which is
    /// wrong for a helper that writes only on success. This creates the missing
    /// parents, canonicalises every existing component and refuses a symlink
    /// that leaves the workspace; it deliberately writes no bytes.
    pub fn prepare_write(&self, rel: &str) -> std::result::Result<(), RemoteFsError> {
        let rel = normalize_relative(rel)?;
        let script = self.write_prelude(&rel);
        self.execute(&script, None, FS_PROBE_BUDGET)?;
        Ok(())
    }

    /// Replace one file with exactly these bytes. Parent directories are
    /// created, as the local tool's contract promises.
    pub fn write(&self, rel: &str, data: &[u8]) -> std::result::Result<usize, RemoteFsError> {
        self.write_atomic(rel, data)
    }

    pub fn kind(&self, rel: &str) -> std::result::Result<RemoteKind, RemoteFsError> {
        let rel = normalize_relative(rel)?;
        let marker = Self::marker();
        let script = format!(
            "{}\nprintf '%s\\n' {}\nif [ ! -e \"$target\" ] && [ ! -L \"$target\" ]; then exit 4; fi\nif [ -d \"$target\" ]; then printf 'dir\\n'; elif [ -f \"$target\" ]; then printf 'file\\n'; else exit 6; fi\n",
            self.prelude(&rel),
            shell_quote(&marker)
        );
        let result = self.execute(&script, None, FS_PROBE_BUDGET)?;
        let body = strip_marker(&result.stdout, &marker)
            .ok_or_else(|| RemoteFsError::Io("remote stat returned no result marker".into()))?;
        match std::str::from_utf8(&body).unwrap_or("").trim() {
            "dir" => Ok(RemoteKind::Dir),
            "file" => Ok(RemoteKind::File),
            _ => Err(RemoteFsError::NotAFile(rel)),
        }
    }

    /// Files under one directory, relative to the workspace. Directory walks
    /// use the same pruning list as the local tool so a model's `fs_glob`
    /// answer does not suddenly include `.git`.
    pub fn walk(&self, rel: &str) -> std::result::Result<(RemoteKind, Vec<String>), RemoteFsError> {
        let rel = normalize_relative(rel)?;
        let kind = self.kind(&rel)?;
        if kind == RemoteKind::File {
            return Ok((kind, vec![rel]));
        }
        let marker = Self::marker();
        let script = format!(
            "{}\nprintf '%s\\n' {}\ncd \"$target\" || exit 4\nfind . \\( -name .git -o -name .gocache -o -name .gopath -o -name .gotmp -o -name .cache -o -name node_modules -o -name bin \\) -prune -o -type f -print\n",
            self.prelude(&rel),
            shell_quote(&marker)
        );
        let result = self.execute(&script, None, GLOB_BUDGET)?;
        if result.truncated {
            return Err(RemoteFsError::Io(format!(
                "directory {rel:?} has more entries than one remote listing can carry"
            )));
        }
        let body = strip_marker(&result.stdout, &marker)
            .ok_or_else(|| RemoteFsError::Io("remote find returned no result marker".into()))?;
        let mut files = Vec::new();
        for line in String::from_utf8_lossy(&body).lines() {
            let line = line.trim_end_matches('\r');
            if line.is_empty() {
                continue;
            }
            let path = line.strip_prefix("./").unwrap_or(line);
            if path.is_empty() || path == "." {
                continue;
            }
            let full = if rel == "." {
                path.to_string()
            } else {
                format!("{rel}/{path}")
            };
            files.push(full);
        }
        files.sort();
        files.dedup();
        Ok((kind, files))
    }

    /// Search contents on the remote host. The command mirrors the local
    /// tool's shape (one file at a time, 2 MiB cap, binary skipped) but asks
    /// remote `grep` to do the reading.
    pub fn grep(
        &self,
        pattern: &str,
        root: &str,
        include: &str,
        max_results: usize,
    ) -> std::result::Result<(String, usize, bool), RemoteFsError> {
        let root = normalize_relative(root)?;
        let kind = self.kind(&root)?;
        let marker = Self::marker();
        let script = if kind == RemoteKind::Dir {
            format!(
                "{}\nprintf '%s\\n' {}\ncd \"$target\" || exit 4\nfind . \\( -name .git -o -name .gocache -o -name .gopath -o -name .gotmp -o -name .cache -o -name node_modules -o -name bin \\) -prune -o -type f -size -{}c -print | while IFS= read -r f; do\n  grep -H -n -I -E -e {} -- \"$f\" 2>/dev/null || true\ndone | head -n {}\n",
                self.prelude(&root),
                shell_quote(&marker),
                GREP_MAX_FILE_BYTES,
                shell_quote(pattern),
                max_results.saturating_mul(4).saturating_add(100),
            )
        } else {
            format!(
                "{}\nprintf '%s\\n' {}\ncd \"$(dirname \"$target\")\" || exit 4\ngrep -H -n -I -E -e {} -- \"$(basename \"$target\")\" 2>/dev/null || true\n",
                self.prelude(&root),
                shell_quote(&marker),
                shell_quote(pattern),
            )
        };
        let result = self.execute(&script, None, GREP_BUDGET)?;
        if result.truncated {
            return Err(RemoteFsError::Io(
                "remote grep output hit the transport cap; narrow the search".into(),
            ));
        }
        let body = strip_marker(&result.stdout, &marker)
            .ok_or_else(|| RemoteFsError::Io("remote grep returned no result marker".into()))?;
        let root_prefix = if root == "." {
            String::new()
        } else {
            format!("{root}/")
        };
        let mut out = String::new();
        let mut count = 0usize;
        let mut capped = false;
        for line in String::from_utf8_lossy(&body).lines() {
            let line = line.trim_end_matches('\r');
            let line = line.strip_prefix("./").unwrap_or(line);
            let (path, rest) = match line.split_once(':') {
                Some(pair) => pair,
                None => continue,
            };
            let (number, text) = match rest.split_once(':') {
                Some(pair) => pair,
                None => continue,
            };
            if !number.chars().all(|ch| ch.is_ascii_digit()) {
                continue;
            }
            let bare_root = root.trim_start_matches("./");
            let full = if kind == RemoteKind::File {
                root.clone()
            } else if root_prefix.is_empty() || path == bare_root {
                path.to_string()
            } else {
                format!("{root_prefix}{path}")
            };
            let rel_to_root = if root == "." {
                full.clone()
            } else {
                full.strip_prefix(&root_prefix)
                    .unwrap_or(full.as_str())
                    .to_string()
            };
            if !include.is_empty() && !glob_match(&normalize_pattern(include), &rel_to_root) {
                continue;
            }
            out.push_str(&format!("{full}:{number}: {text}\n"));
            count += 1;
            if count >= max_results {
                capped = true;
                break;
            }
            if out.len() >= (DefaultLimits.max_bytes as usize).saturating_sub(OUTPUT_RESERVE) {
                capped = true;
                break;
            }
        }
        Ok((out, count, capped))
    }

    /// Run one read-only git command in the remote workspace root.
    ///
    /// A non-zero exit is data: `git` uses 128 for "not a repository", and the
    /// browser route must distinguish that fact from "the SSH host is down".
    /// `RemoteGit` keeps the code, stdout and stderr so callers can apply the
    /// same rules the local route applies.
    pub fn git(&self, args: &[&str]) -> std::result::Result<RemoteGit, RemoteFsError> {
        let workspace = shell_quote(self.shell.workspace());
        let marker = Self::marker();
        let args = args
            .iter()
            .map(|arg| shell_quote(arg))
            .collect::<Vec<_>>()
            .join(" ");
        let script = format!(
            "root=$(CDPATH= cd {workspace} 2>/dev/null && pwd -P) || exit 2\ncd \"$root\" || exit 2\nprintf '%s\\n' {}\nGIT_OPTIONAL_LOCKS=0 GIT_TERMINAL_PROMPT=0 LC_ALL=C git --no-pager -c core.quotepath=false {args}\n",
            shell_quote(&marker)
        );
        let result = self.run(
            &script,
            None,
            GIT_BUDGET,
            REMOTE_READ_MAX.saturating_add(64 * 1024),
        )?;
        if result.exit_code == 255 {
            return Err(RemoteFsError::Connection(stderr_text(&result)));
        }
        let stdout = strip_marker(&result.stdout, &marker).unwrap_or_default();
        if result.exit_code != 0 && stdout.is_empty() && result.stderr.is_empty() {
            return Err(classify(result.exit_code, &result));
        }
        Ok(RemoteGit {
            exit_code: result.exit_code,
            stdout,
            stderr: String::from_utf8_lossy(&result.stderr).trim().to_string(),
        })
    }

    /// Hash one remote file with the first digest tool the host has.
    ///
    /// A revert must return a digest the editor can hand back on the next save,
    /// and the committed file may be larger than the browser read cap. Asking
    /// the host to hash it avoids either reading megabytes over the wire or
    /// pretending a shortened body has a digest.
    pub fn sha256(&self, rel: &str) -> std::result::Result<(u64, String), RemoteFsError> {
        let rel = normalize_relative(rel)?;
        let marker = Self::marker();
        let script = format!(
            "{}\nprintf '%s\\n' {}\n[ -f \"$target\" ] || exit 6\nsize=$(wc -c < \"$target\") || exit 4\nif command -v sha256sum >/dev/null 2>&1; then digest=$(sha256sum \"$target\" | cut -d' ' -f1) || exit 4\nelif command -v shasum >/dev/null 2>&1; then digest=$(shasum -a 256 \"$target\" | cut -d' ' -f1) || exit 4\nelif command -v openssl >/dev/null 2>&1; then digest=$(openssl dgst -sha256 \"$target\" | sed 's/.*= //') || exit 4\nelse exit 5; fi\nprintf '%s\\n%s\\n' \"$size\" \"$digest\"\n",
            self.prelude(&rel),
            shell_quote(&marker)
        );
        let result = self.execute(&script, None, FS_PROBE_BUDGET)?;
        let body = strip_marker(&result.stdout, &marker)
            .ok_or_else(|| RemoteFsError::Io("remote digest returned no result marker".into()))?;
        let text = String::from_utf8_lossy(&body);
        let mut lines = text.lines();
        let size = lines
            .next()
            .and_then(|line| line.trim().parse::<u64>().ok())
            .ok_or_else(|| RemoteFsError::Io("remote digest returned a malformed size".into()))?;
        let digest = lines.next().unwrap_or_default().trim().to_string();
        if digest.len() != 64 || !digest.chars().all(|ch| ch.is_ascii_hexdigit()) {
            return Err(RemoteFsError::Io(
                "remote host returned a malformed sha256 digest".into(),
            ));
        }
        Ok((size, digest))
    }

    /// Case-insensitive literal search across the remote workspace.
    ///
    /// The browser search box is not a regular expression editor: it wants the
    /// line a person half-remembers. `grep -F -i` is asked for that, and the
    /// result is turned into the same `{path,line,column,text}` shape the local
    /// route uses, including the same 400-byte line preview and the same file
    /// and match caps.
    pub fn search_substring(
        &self,
        needle: &str,
        max_results: usize,
    ) -> std::result::Result<RemoteSearch, RemoteFsError> {
        let needle = needle.trim();
        if needle.is_empty() {
            return Err(RemoteFsError::Invalid(
                "search query must not be empty".into(),
            ));
        }
        let max_results = max_results.clamp(1, SEARCH_MAX_MATCHES);
        let workspace = shell_quote(self.shell.workspace());
        let marker = Self::marker();
        let script = format!(
            "root=$(CDPATH= cd {workspace} 2>/dev/null && pwd -P) || exit 2\ncd \"$root\" || exit 2\nprintf '%s\\n' {}\ncandidates=$(find . \\( -name .git -o -name target -o -name node_modules \\) -prune -o -type f -size -{}c -print | head -n {})\ncount=$(printf '%s\\n' \"$candidates\" | sed '/^$/d' | wc -l)\nprintf 'FILES:%s\\n' \"$count\"\nprintf '%s\\n' \"$candidates\" | while IFS= read -r f; do\n  [ -n \"$f\" ] || continue\n  grep -H -n -I -i -F -e {} -- \"$f\" 2>/dev/null || true\ndone | head -n {}\n",
            shell_quote(&marker),
            1_048_577,
            SEARCH_MAX_FILES + 1,
            shell_quote(needle),
            max_results.saturating_add(100)
        );
        let result = self.run(
            &script,
            None,
            GREP_BUDGET,
            REMOTE_READ_MAX.saturating_add(64 * 1024),
        )?;
        if result.exit_code == 255 {
            return Err(RemoteFsError::Connection(stderr_text(&result)));
        }
        if result.exit_code != 0 {
            return Err(classify(result.exit_code, &result));
        }
        if result.truncated {
            return Err(RemoteFsError::Io(
                "remote search output hit the transport cap; narrow the query".into(),
            ));
        }
        let body = strip_marker(&result.stdout, &marker)
            .ok_or_else(|| RemoteFsError::Io("remote search returned no result marker".into()))?;
        let text = String::from_utf8_lossy(&body);
        let mut lines = text.lines();
        let files = lines
            .next()
            .and_then(|line| line.strip_prefix("FILES:"))
            .and_then(|count| count.trim().parse::<usize>().ok())
            .ok_or_else(|| RemoteFsError::Io("remote search returned no file count".into()))?;
        let mut hits = Vec::new();
        for line in lines {
            let line = line.trim_end_matches('\r');
            let line = line.strip_prefix("./").unwrap_or(line);
            let Some((path, rest)) = line.split_once(':') else {
                continue;
            };
            let Some((number, text)) = rest.split_once(':') else {
                continue;
            };
            let Ok(line_number) = number.parse::<u32>() else {
                continue;
            };
            let lowered = text.to_lowercase();
            let lowered_needle = needle.to_lowercase();
            let Some(offset) = lowered.find(&lowered_needle) else {
                continue;
            };
            let column = lowered[..offset].chars().count() as u32 + 1;
            hits.push(RemoteSearchHit {
                path: path.to_string(),
                line: line_number,
                column,
                text: preview_line(text),
            });
            if hits.len() >= max_results {
                break;
            }
        }
        hits.sort_by(|left, right| {
            left.path
                .cmp(&right.path)
                .then_with(|| left.line.cmp(&right.line))
        });
        let truncated = files > SEARCH_MAX_FILES || hits.len() >= max_results;
        Ok(RemoteSearch {
            files,
            truncated,
            hits,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteKind {
    File,
    Dir,
}

/// What [`RemoteFs::stat`] reports about one path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteStat {
    pub kind: RemoteKind,
    pub size: Option<u64>,
}

/// One entry in a remote directory listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteEntry {
    pub name: String,
    pub kind: RemoteKind,
    pub size: Option<u64>,
}

/// The outcome of one remote git read.
///
/// The exit code is kept because "not a repository" and "git is not installed"
/// both exit non-zero, and the browser route reports them differently from a
/// successful empty answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteGit {
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

/// One remote search hit, in the same shape the browser panel consumes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteSearchHit {
    pub path: String,
    pub line: u32,
    pub column: u32,
    pub text: String,
}

/// A bounded remote search answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteSearch {
    pub files: usize,
    pub truncated: bool,
    pub hits: Vec<RemoteSearchHit>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoteFsError {
    Invalid(String),
    Outside(String),
    NotFound(String),
    NotAFile(String),
    Denied(String),
    Unsupported(String),
    Connection(String),
    Io(String),
}

impl RemoteFsError {
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::Invalid(_) => ERR_BAD_ARGS,
            Self::Outside(_) => CODE_OUTSIDE_WORKSPACE,
            Self::NotFound(_) | Self::NotAFile(_) => CODE_NOT_FOUND,
            Self::Denied(_) => CODE_DENIED,
            Self::Unsupported(_) | Self::Connection(_) | Self::Io(_) => CODE_IO_ERROR,
        }
    }

    fn text(&self) -> &str {
        match self {
            Self::Invalid(text)
            | Self::Outside(text)
            | Self::NotFound(text)
            | Self::NotAFile(text)
            | Self::Denied(text)
            | Self::Unsupported(text)
            | Self::Connection(text)
            | Self::Io(text) => text,
        }
    }
}

impl std::fmt::Display for RemoteFsError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.text())
    }
}

impl std::error::Error for RemoteFsError {}

fn preview_line(line: &str) -> String {
    let trimmed = line.trim_end();
    if trimmed.len() <= SEARCH_LINE_BYTES {
        return trimmed.to_string();
    }
    format!(
        "{}…",
        agent_evolution_core::text::truncate_utf8(trimmed, SEARCH_LINE_BYTES)
    )
}

fn classify(exit_code: i32, result: &ExecResult) -> RemoteFsError {
    let stderr = stderr_text(result);
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("permission denied") {
        return RemoteFsError::Denied(stderr);
    }
    match exit_code {
        2 => RemoteFsError::NotFound("remote workspace is missing or unreadable".into()),
        3 => RemoteFsError::Outside("path is outside the remote workspace".into()),
        4 => RemoteFsError::NotFound("path not found on the remote host".into()),
        5 => RemoteFsError::Unsupported(
            "the remote host has no `realpath`; cannot prove a symlink stays in the workspace"
                .into(),
        ),
        6 => RemoteFsError::NotAFile("path is not a regular file or directory".into()),
        7 => RemoteFsError::Denied("remote workspace is not writable".into()),
        _ => RemoteFsError::Io(format!("remote command exited {exit_code}: {stderr}")),
    }
}

fn stderr_text(result: &ExecResult) -> String {
    let text = String::from_utf8_lossy(&result.stderr);
    let text = text.trim();
    if text.is_empty() {
        "no stderr".to_string()
    } else {
        text.lines().last().unwrap_or(text).to_string()
    }
}

fn strip_marker(output: &[u8], marker: &str) -> Option<Vec<u8>> {
    let needle = marker.as_bytes();
    let position = output
        .windows(needle.len())
        .position(|window| window == needle)?;
    let mut start = position + needle.len();
    if output.get(start) == Some(&b'\n') {
        start += 1;
    }
    Some(output[start..].to_vec())
}

pub(crate) fn normalize_relative(raw: &str) -> std::result::Result<String, RemoteFsError> {
    if raw.is_empty() || raw == "." {
        return Ok(".".to_string());
    }
    if raw.starts_with('/')
        || raw.contains('\\')
        || raw.contains('\0')
        || raw.contains('\n')
        || raw.contains('\r')
    {
        return Err(RemoteFsError::Invalid(
            "path must be a relative POSIX path without NUL, CR, LF or backslashes".into(),
        ));
    }
    let mut parts = Vec::new();
    for part in raw.split('/') {
        match part {
            "" | "." => {}
            ".." => return Err(RemoteFsError::Invalid("path must not contain `..`".into())),
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        Ok(".".to_string())
    } else {
        Ok(parts.join("/"))
    }
}

fn fail(op: &str, path: &str, error: RemoteFsError) -> Result {
    Result::error(error.code(), format!("{op}: {path:?}: {}", error.text()))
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
    #[serde(default, rename = "replaceAll")]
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

pub struct RemoteFsRead {
    fs: RemoteFs,
}

impl RemoteFsRead {
    pub fn new(fs: RemoteFs) -> Self {
        Self { fs }
    }
}

impl Tool for RemoteFsRead {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn parallel_safe(&self) -> bool {
        true
    }

    fn spec(&self) -> agent_evolution_llm::ToolSpec {
        agent_evolution_llm::ToolSpec {
            name: "fs_read".into(),
            description: "Read a text file from the REMOTE workspace (the SSH host, not the local checkout) and return its raw contents. offset and limit are 1-based inclusive line numbers. Binary files are refused. Example: {\"path\":\"src/main.rs\",\"offset\":200,\"limit\":60}".into(),
            schema: json!({
                "type":"object",
                "properties":{
                    "path":{"type":"string","description":"File path relative to the remote workspace root."},
                    "offset":{"type":"integer","minimum":1,"description":"First line, 1-based. Default 1."},
                    "limit":{"type":"integer","minimum":1,"description":"Number of lines. Default: all remaining."}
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
                "fs_read: path is required (a path relative to the remote workspace root)",
            );
        }
        if args.offset < 0 || args.limit < 0 {
            return Result::error(
                ERR_BAD_ARGS,
                format!("fs_read: offset and limit are 1-based positive line numbers (got offset={} limit={})", args.offset, args.limit),
            );
        }
        let rel = match normalize_relative(&args.path) {
            Ok(rel) => rel,
            Err(error) => return fail("fs_read", &args.path, error),
        };
        if let Err(error) = self.fs.kind(&rel) {
            return fail("fs_read", &rel, error);
        }
        let raw = match self.fs.read(&rel) {
            Ok(raw) => raw,
            Err(error) => return fail("fs_read", &rel, error),
        };
        if raw.iter().take(BINARY_SNIFF_BYTES).any(|byte| *byte == 0) {
            return Result::error(
                CODE_BINARY,
                format!("fs_read: {rel:?} is a binary file ({} bytes) with a NUL byte in its first {BINARY_SNIFF_BYTES} bytes; refusing to dump binary data into the context. Use the shell tool to inspect it.", raw.len()),
            )
            .with_meta("bytes", json!(raw.len()));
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
        let (text, total, cut, cut_at) = read_range_bytes(&raw, first, last, budget);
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
        let mut result = Result::ok(output)
            .with_meta("totalLines", json!(total))
            .with_meta("bytes", json!(raw.len()))
            .with_meta("startLine", json!(first));
        result.truncated = cut || truncated;
        result
    }
}

#[derive(Deserialize)]
struct ImageArgs {
    path: String,
}

/// The remote half of `read_image`: the bytes are fetched from the SSH host
/// and returned as image parts, never written into the log. The history hook
/// re-reads the same relative path through [`RemoteFs`] on later turns.
pub struct RemoteFsReadImage {
    fs: RemoteFs,
}

impl RemoteFsReadImage {
    pub fn new(fs: RemoteFs) -> Self {
        Self { fs }
    }
}

impl Tool for RemoteFsReadImage {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn parallel_safe(&self) -> bool {
        true
    }

    fn spec(&self) -> agent_evolution_llm::ToolSpec {
        agent_evolution_llm::ToolSpec {
            name: "read_image".into(),
            description: format!(
                "Read an image file from the REMOTE workspace (the SSH host, not the local checkout) so you can see it. \
                 Supports {} up to {} MiB. Paths are relative to the remote workspace root; a path outside it is refused. \
                 The bytes are shown to you once, and later turns re-read the same remote file. \
                 Example: {{\"path\":\"artifacts/screenshot.png\"}}",
                ALLOWED_MEDIA_TYPES.join(", "),
                MAX_IMAGE_BYTES / (1 << 20)
            ),
            schema: json!({
                "type":"object",
                "properties":{
                    "path":{"type":"string","description":"Image path relative to the remote workspace root."}
                },
                "required":["path"],
                "additionalProperties":false
            }),
        }
    }

    fn call(&self, call: Call) -> Result {
        let args: ImageArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        if args.path.trim().is_empty() {
            return Result::error(
                ERR_BAD_ARGS,
                "read_image: path is required (a path relative to the remote workspace root)",
            );
        }
        let rel = match normalize_relative(&args.path) {
            Ok(rel) => rel,
            Err(error) => return fail("read_image", &args.path, error),
        };
        let stat = match self.fs.stat(&rel) {
            Ok(stat) => stat,
            Err(RemoteFsError::NotFound(_)) => {
                return Result::error(
                    CODE_NOT_FOUND,
                    format!("read_image: {rel:?} not found on the remote host"),
                )
            }
            Err(error) => return fail("read_image", &rel, error),
        };
        if stat.kind == RemoteKind::Dir {
            return Result::error(
                CODE_BINARY,
                format!("read_image: {rel:?} is a directory on the remote host, not an image"),
            );
        }
        let size = stat.size.unwrap_or(0);
        if size > MAX_IMAGE_BYTES {
            return Result::error(
                ERR_BAD_ARGS,
                format!(
                    "read_image: {rel:?} is {size} bytes on the remote host, above the {MAX_IMAGE_BYTES} byte limit; downscale it first"
                ),
            );
        }
        let data = match self.fs.read_image_bytes(&rel, MAX_IMAGE_BYTES as usize) {
            Ok(data) => data,
            Err(error) => return fail("read_image", &rel, error),
        };
        let Some(media_type) = sniff_media_type_bytes(&data) else {
            return Result::error(
                CODE_BINARY,
                format!(
                    "read_image: {rel:?} does not look like an image on the remote host (want one of {}); use fs_read for text",
                    ALLOWED_MEDIA_TYPES.join(", ")
                ),
            );
        };
        Result::ok(format!(
            "read_image: {rel} ({media_type}, {} bytes, remote {})",
            data.len(),
            self.fs.target()
        ))
        .with_meta("imagePath", json!(rel))
        .with_meta("mediaType", json!(media_type))
        .with_meta("bytes", json!(data.len() as u64))
        .with_meta("remoteTarget", json!(self.fs.target()))
        .with_meta("remoteWorkspace", json!(self.fs.workspace()))
        .with_parts(vec![agent_evolution_llm::ContentPart::image(
            media_type, data,
        )])
    }
}

pub struct RemoteFsWrite {
    fs: RemoteFs,
    receipts: Option<Receipts>,
}

impl RemoteFsWrite {
    pub fn new(fs: RemoteFs) -> Self {
        Self { fs, receipts: None }
    }

    /// Record each keyed remote write so a crash after the bytes land can be
    /// replayed instead of writing the same file a second time.
    pub fn with_receipts(mut self, root: PathBuf, session: &str) -> Self {
        self.receipts = Some(Receipts::for_session(root, session));
        self
    }
}
impl Tool for RemoteFsWrite {
    fn spec(&self) -> agent_evolution_llm::ToolSpec {
        let idempotency_line = if self.receipts.is_some() {
            "\n\nIdempotency: for a write whose crash-retry must not run twice, pass a stable \"idempotencyKey\". The first call records its result under that key; a later call with the same key, path and content returns the recorded result instead of writing again. If a previous call claimed the key but recorded no result, the tool refuses with `idempotency_ambiguous` — read the file before using a new key. Do not reuse a key for different content."
        } else {
            ""
        };
        let description = format!(
            "Create or overwrite a file in the REMOTE workspace with exactly the content given. Parent directories are created. Use fs_edit for a small change. Example: {{\"path\":\"notes/todo.md\",\"content\":\"# TODO\\n\"}}{idempotency_line}"
        );
        let mut schema = json!({
            "type":"object",
            "properties":{
                "path":{"type":"string"},
                "content":{"type":"string"}
            },
            "required":["path","content"],
            "additionalProperties":false
        });
        if self.receipts.is_some() {
            if let Some(properties) = schema["properties"].as_object_mut() {
                properties.insert(
                    "idempotencyKey".into(),
                    json!({"type":"string","description":"Stable token for a crash-retried remote write. Reusing it returns the recorded result, or refuses when the outcome is unknown. 1-128 letters, digits, '.', '_', ':' or '-'."}),
                );
            }
        }
        agent_evolution_llm::ToolSpec {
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
                "fs_write: path is required (a path relative to the remote workspace root)",
            );
        }
        let scope = format!("fs_write:remote:{}", self.fs.target());
        let command = json!({
            "path": &args.path,
            "content": &args.content,
            "workspace": self.fs.workspace(),
        })
        .to_string();
        match receipts.begin(self.fs.workspace(), &idempotency_key, &scope, &command) {
            Ok(Lookup::Fresh(claim)) => {
                let mut result = self.run(&call, args);
                if let Err(err) = claim.finish(&result) {
                    result.output = format!(
                        "{}\n\n[idempotency] the remote write finished, but its receipt could not be recorded: {err}. Do not retry this key: the effect may have happened and the receipt cannot prove it. Read the file and use a new key only if you intend to write it again.",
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
            Ok(Lookup::Finished(mut result)) => {
                result.meta.insert("idempotentReplay".into(), json!(true));
                result
            }
            Ok(Lookup::Ambiguous) => Result::error(
                receipt::CODE_AMBIGUOUS,
                "fs_write: this idempotencyKey was claimed but no result was recorded; the remote write may have happened. Read the file before doing anything else. Nothing was written now. Use a new key only if you intend to write it again.",
            ),
            Ok(Lookup::Conflict) => Result::error(
                receipt::CODE_CONFLICT,
                "fs_write: this idempotencyKey was already used for a different remote path or content. Nothing was written. Use a different key for this operation.",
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

impl RemoteFsWrite {
    fn run(&self, _call: &Call, args: WriteArgs) -> Result {
        if args.path.is_empty() {
            return Result::error(
                ERR_BAD_ARGS,
                "fs_write: path is required (a path relative to the remote workspace root)",
            );
        }
        let rel = match normalize_relative(&args.path) {
            Ok(rel) => rel,
            Err(error) => return fail("fs_write", &args.path, error),
        };
        let kind = self.fs.kind(&rel);
        if let Ok(RemoteKind::Dir) = kind {
            return Result::error(
                CODE_IO_ERROR,
                format!("fs_write: {rel:?} is a directory; pass a file path"),
            );
        }
        let before = self.fs.read(&rel).ok();
        let readable = match &kind {
            Ok(RemoteKind::File) => before
                .as_ref()
                .is_some_and(|raw| !raw.iter().take(BINARY_SNIFF_BYTES).any(|byte| *byte == 0)),
            Ok(RemoteKind::Dir) => false,
            Err(RemoteFsError::NotFound(_)) => true,
            Err(_) => false,
        };
        let previous = before
            .as_deref()
            .map(|raw| String::from_utf8_lossy(raw).into_owned())
            .unwrap_or_default();
        let bytes = args.content.as_bytes();
        // The remote half of fs_write's replay contract: a retry that finds the
        // target already holding the requested bytes has nothing left to do.
        if before.as_deref() == Some(bytes) {
            return Result::ok(format!(
                "{} already has the requested content ({} bytes); nothing was written",
                rel,
                bytes.len()
            ))
            .with_meta("bytes", json!(bytes.len()))
            .with_meta("path", json!(rel))
            .with_meta("unchanged", json!(true));
        }
        if let Err(error) = self.fs.write(&rel, bytes) {
            return fail("fs_write", &rel, error);
        }
        let mut result = Result::ok(format!("wrote {} bytes to {rel}", bytes.len()))
            .with_meta("bytes", json!(bytes.len()))
            .with_meta("path", json!(rel));
        if readable {
            if let Some(change) = lines::changed(&previous, &args.content) {
                result = result.with_meta("lines", change.to_json());
            }
        }
        result
    }
}

pub struct RemoteFsEdit {
    fs: RemoteFs,
    receipts: Option<Receipts>,
}

impl RemoteFsEdit {
    pub fn new(fs: RemoteFs) -> Self {
        Self { fs, receipts: None }
    }

    /// Record each keyed edit so a crash after the remote write can be replayed
    /// instead of applying the same text twice.
    pub fn with_receipts(mut self, root: PathBuf, session: &str) -> Self {
        self.receipts = Some(Receipts::for_session(root, session));
        self
    }
}

impl Tool for RemoteFsEdit {
    fn spec(&self) -> agent_evolution_llm::ToolSpec {
        let idempotency_line = if self.receipts.is_some() {
            "\n\nIdempotency: for an edit whose crash-retry must not apply twice, pass a stable \"idempotencyKey\". The first call records its result under that key; a later call with the same key, path and texts returns the recorded result instead of editing again. If a previous call claimed the key but recorded no result, the tool refuses with `idempotency_ambiguous` — read the file before using a new key. Do not reuse a key for a different edit."
        } else {
            ""
        };
        let description = format!(
            "Replace exact text inside an existing file in the REMOTE workspace. old is byte-for-byte; pass replaceAll:true when it occurs more than once. Example: {{\"path\":\"src/main.rs\",\"old\":\"return nil\",\"new\":\"return Ok(())\"}}{idempotency_line}"
        );
        let mut schema = json!({
            "type":"object",
            "properties":{
                "path":{"type":"string"},
                "old":{"type":"string"},
                "new":{"type":"string"},
                "replaceAll":{"type":"boolean"}
            },
            "required":["path","old","new"],
            "additionalProperties":false
        });
        if self.receipts.is_some() {
            if let Some(properties) = schema["properties"].as_object_mut() {
                properties.insert(
                    "idempotencyKey".into(),
                    json!({"type":"string","description":"Stable token for a crash-retried remote edit. Reusing it returns the recorded result, or refuses when the outcome is unknown. 1-128 letters, digits, '.', '_', ':' or '-'."}),
                );
            }
        }
        agent_evolution_llm::ToolSpec {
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
                "fs_edit: path is required (a path relative to the remote workspace root)",
            );
        }
        if args.old.is_empty() {
            return Result::error(
                ERR_BAD_ARGS,
                "fs_edit: old is empty; nothing to match. Use fs_write to create or replace a whole file.",
            );
        }
        let target = self.fs.shell().target().to_string();
        let workspace = self.fs.workspace().to_string();
        let scope = format!("fs_edit:ssh:{target}:{workspace}");
        let command = json!({
            "path": &args.path,
            "old": &args.old,
            "new": &args.new,
            "replaceAll": args.replace_all,
        })
        .to_string();
        match receipts.begin(&workspace, &idempotency_key, &scope, &command) {
            Ok(Lookup::Fresh(claim)) => {
                let mut result = self.run(&call, args);
                if let Err(err) = claim.finish(&result) {
                    result.output = format!(
                        "{}\n\n[idempotency] the remote edit finished, but its receipt could not be recorded: {err}. Do not retry this key: the effect may have happened and the receipt cannot prove it. Read the file and use a new key only if you intend to edit it again.",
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
            Ok(Lookup::Finished(mut result)) => {
                result.meta.insert("idempotentReplay".into(), json!(true));
                result
            }
            Ok(Lookup::Ambiguous) => Result::error(
                receipt::CODE_AMBIGUOUS,
                "fs_edit: this idempotencyKey was claimed but no result was recorded; the remote edit may have happened. Read the file before doing anything else. Nothing was edited now. Use a new key only if you intend to edit it again.",
            ),
            Ok(Lookup::Conflict) => Result::error(
                receipt::CODE_CONFLICT,
                "fs_edit: this idempotencyKey was already used for a different remote path or edit. Nothing was changed. Use a different key for this operation.",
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

impl RemoteFsEdit {
    fn run(&self, _call: &Call, args: EditArgs) -> Result {
        if args.path.is_empty() {
            return Result::error(
                ERR_BAD_ARGS,
                "fs_edit: path is required (a path relative to the remote workspace root)",
            );
        }
        if args.old.is_empty() {
            return Result::error(
                ERR_BAD_ARGS,
                "fs_edit: old is empty; nothing to match. Use fs_write to create or replace a whole file.",
            );
        }
        let rel = match normalize_relative(&args.path) {
            Ok(rel) => rel,
            Err(error) => return fail("fs_edit", &args.path, error),
        };
        let raw = match self.fs.read(&rel) {
            Ok(raw) => raw,
            Err(error) => return fail("fs_edit", &rel, error),
        };
        let content = String::from_utf8_lossy(&raw).into_owned();
        let count = content.matches(&args.old).count();
        if count == 0 {
            return Result::error(
                CODE_NOT_FOUND,
                format!("fs_edit: old text not found in {rel}. Read the file with fs_read first and copy the exact bytes (including indentation and line endings), or use fs_write to replace the whole file."),
            );
        }
        if count > 1 && !args.replace_all {
            return Result::error(
                CODE_AMBIGUOUS,
                format!("fs_edit: old text occurs {count} times in {rel}; pass replaceAll:true to replace every occurrence, or include more surrounding lines so old is unique"),
            );
        }
        let updated = if args.replace_all {
            content.replace(&args.old, &args.new)
        } else {
            content.replacen(&args.old, &args.new, 1)
        };
        let replacements = if args.replace_all { count } else { 1 };
        if let Err(error) = self.fs.write(&rel, updated.as_bytes()) {
            return fail("fs_edit", &rel, error);
        }
        let mut result = Result::ok(format!("replaced {replacements} occurrence(s) in {rel}"))
            .with_meta("replacements", json!(replacements))
            .with_meta("path", json!(rel));
        if let Some(change) = lines::changed(&content, &updated) {
            result = result.with_meta("lines", change.to_json());
        }
        result
    }
}

pub struct RemoteFsGlob {
    fs: RemoteFs,
}

impl RemoteFsGlob {
    pub fn new(fs: RemoteFs) -> Self {
        Self { fs }
    }
}

impl Tool for RemoteFsGlob {
    fn timeout(&self) -> Option<Duration> {
        Some(GLOB_BUDGET)
    }

    fn parallel_safe(&self) -> bool {
        true
    }

    fn spec(&self) -> agent_evolution_llm::ToolSpec {
        agent_evolution_llm::ToolSpec {
            name: "fs_glob".into(),
            description: "Find files in the REMOTE workspace by name or path pattern. A pattern with no slash matches base names at any depth; ** crosses directories. Sorted, at most 500 matches. Example: {\"pattern\":\"**/*_test.go\",\"path\":\"src\"}".into(),
            schema: json!({
                "type":"object",
                "properties":{
                    "pattern":{"type":"string"},
                    "path":{"type":"string"}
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
        let root = match normalize_relative(&args.path) {
            Ok(root) => root,
            Err(error) => return fail("fs_glob", &args.path, error),
        };
        let (kind, files) = match self.fs.walk(&root) {
            Ok(value) => value,
            Err(error) => return fail("fs_glob", &root, error),
        };
        let mut matches = Vec::new();
        if kind == RemoteKind::File {
            if glob_match(&pattern, &root) {
                matches.push(root.clone());
            }
        } else {
            for file in files {
                let rel_to_root = if root == "." {
                    file.clone()
                } else {
                    file.strip_prefix(&format!("{root}/"))
                        .unwrap_or(file.as_str())
                        .to_string()
                };
                if glob_match(&pattern, &rel_to_root) {
                    matches.push(file);
                }
            }
        }
        matches.sort();
        matches.dedup();
        let truncated = matches.len() > GLOB_MAX_RESULTS;
        matches.truncate(GLOB_MAX_RESULTS);
        if matches.is_empty() {
            return Result::ok(format!(
                "no files matched {:?} under {}",
                args.pattern, root
            ))
            .with_meta("matches", json!(0));
        }
        let mut output = matches.join("\n");
        if truncated {
            output.push_str(&format!("\n[truncated: showing the first {GLOB_MAX_RESULTS} matches; narrow the pattern or path]"));
        }
        let (output, cut) = truncate(&output, DefaultLimits);
        let mut result = Result::ok(output).with_meta("matches", json!(matches.len()));
        result.truncated = truncated || cut;
        result
    }
}

pub struct RemoteFsGrep {
    fs: RemoteFs,
}

impl RemoteFsGrep {
    pub fn new(fs: RemoteFs) -> Self {
        Self { fs }
    }
}

impl Tool for RemoteFsGrep {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn timeout(&self) -> Option<Duration> {
        Some(GREP_BUDGET)
    }

    fn parallel_safe(&self) -> bool {
        true
    }

    fn spec(&self) -> agent_evolution_llm::ToolSpec {
        agent_evolution_llm::ToolSpec {
            name: "fs_grep".into(),
            description: "Search file contents in the REMOTE workspace line by line and return matches as path:line: text. The expression is first checked as RE2 and then sent to the remote POSIX `grep -E`; binary files and files over 2 MB are skipped. Example: {\"pattern\":\"func Test\",\"include\":\"*_test.go\"}".into(),
            schema: json!({
                "type":"object",
                "properties":{
                    "pattern":{"type":"string"},
                    "path":{"type":"string"},
                    "include":{"type":"string"},
                    "maxResults":{"type":"integer","minimum":1}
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
        let _ = regex;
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
        let root = match normalize_relative(&args.path) {
            Ok(root) => root,
            Err(error) => return fail("fs_grep", &args.path, error),
        };
        let (text, count, capped) =
            match self
                .fs
                .grep(&args.pattern, &root, &args.include, max_results)
            {
                Ok(value) => value,
                Err(error) => return fail("fs_grep", &root, error),
            };
        if count == 0 {
            return Result::ok(format!("no matches for {:?} under {}", args.pattern, root))
                .with_meta("matches", json!(0))
                .with_meta("maxResults", json!(max_results));
        }
        let mut output = text;
        if capped {
            output.push_str(&format!(
                "[truncated: stopped at maxResults={max_results} or the output byte budget; raise maxResults or narrow path/include]\n"
            ));
        }
        let (output, cut) = truncate(&output, DefaultLimits);
        let mut result = Result::ok(output)
            .with_meta("matches", json!(count))
            .with_meta("maxResults", json!(max_results));
        result.truncated = capped || cut;
        result
    }
}

fn read_range_bytes(
    raw: &[u8],
    first: usize,
    last: usize,
    budget: usize,
) -> (String, usize, bool, usize) {
    let mut reader = BufReader::new(Cursor::new(raw));
    let mut line = Vec::new();
    let mut out = String::new();
    let mut total = 0usize;
    let mut cut = false;
    let mut cut_at = 0usize;
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line).unwrap_or(0) == 0 {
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
    (out, total, cut, cut_at)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use agent_evolution_exec::{Command as ExecCommand, Result as ExecResult, Runner};

    /// Answers each SSH script with one queued body, keeping the generated
    /// nonce marker so `strip_marker` sees the same protocol a real host does.
    struct ScriptedRunner {
        bodies: Mutex<VecDeque<Vec<u8>>>,
    }

    impl ScriptedRunner {
        fn new(bodies: Vec<Vec<u8>>) -> Self {
            Self {
                bodies: Mutex::new(bodies.into()),
            }
        }
    }

    impl Runner for ScriptedRunner {
        fn run(&self, command: ExecCommand) -> agent_evolution_core::Result<ExecResult> {
            let joined = command.args.join(" ");
            let marker = Regex::new(r"__AGENT_EVOLUTION_FS_[0-9]+_[0-9]+__")
                .expect("marker regex")
                .find(&joined)
                .expect("script carries a marker")
                .as_str()
                .to_string();
            let body = self
                .bodies
                .lock()
                .expect("body queue")
                .pop_front()
                .expect("one scripted reply per remote call");
            let mut stdout = marker.into_bytes();
            stdout.push(b'\n');
            stdout.extend(body);
            Ok(ExecResult {
                exit_code: 0,
                stdout,
                stderr: Vec::new(),
                duration: Duration::ZERO,
                truncated: false,
                cancelled: false,
            })
        }
    }

    #[test]
    fn remote_media_edges_are_split_by_the_advertised_lengths() {
        let shell = RemoteShell::new("host", "/srv/repo").expect("shell");
        let mut body = b"4 4\n".to_vec();
        body.extend_from_slice(b"HEAD");
        body.extend_from_slice(b"TAIL");
        let runner = Arc::new(ScriptedRunner::new(vec![body]));
        let fs = RemoteFs::new(shell).with_runner(runner);
        let (head, tail) = fs.read_media_edges("media/clip.mp4", 4, 4).expect("edges");
        assert_eq!(head, b"HEAD");
        assert_eq!(tail, b"TAIL");
    }

    #[test]
    fn remote_read_image_returns_the_png_and_a_relative_path() {
        const PNG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        let shell = RemoteShell::new("host", "/srv/repo").expect("shell");
        let mut read_body = b"8\n".to_vec();
        read_body.extend_from_slice(&PNG);
        let runner = Arc::new(ScriptedRunner::new(vec![b"file\t8\n".to_vec(), read_body]));
        let tool = RemoteFsReadImage::new(RemoteFs::new(shell).with_runner(runner));
        let result = tool.call(Call::new(
            "c1",
            "read_image",
            json!({"path": "artifacts/shot.png"}),
            ".",
        ));
        assert!(!result.is_error, "{}", result.output);
        assert!(
            result.output.contains("artifacts/shot.png"),
            "{}",
            result.output
        );
        assert_eq!(
            result.meta.get("imagePath").unwrap(),
            &json!("artifacts/shot.png")
        );
        assert_eq!(result.parts.len(), 1);
        match &result.parts[0] {
            agent_evolution_llm::ContentPart::Image { media_type, data } => {
                assert_eq!(media_type, "image/png");
                assert_eq!(data.as_slice(), PNG);
            }
            other => panic!("expected an image part, got {other:?}"),
        }
    }

    #[test]
    fn a_remote_write_that_matches_the_target_bytes_is_a_noop() {
        let shell = RemoteShell::new("host", "/srv/repo").expect("shell");
        // kind, then read. A third script would mean the write ran; the queue
        // has only two bodies, so that would panic rather than pass quietly.
        let runner = Arc::new(ScriptedRunner::new(vec![
            b"file\n".to_vec(),
            b"hello".to_vec(),
        ]));
        let tool = RemoteFsWrite::new(RemoteFs::new(shell).with_runner(runner));
        let result = tool.call(Call::new(
            "c1",
            "fs_write",
            json!({"path": "notes/todo.md", "content": "hello"}),
            ".",
        ));
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(result.meta.get("unchanged"), Some(&json!(true)));
        assert!(
            result.output.contains("nothing was written"),
            "{}",
            result.output
        );
    }

    #[test]
    fn relative_paths_are_normalised_and_escapes_are_refused() {
        assert_eq!(
            normalize_relative("src/main.rs").expect("path"),
            "src/main.rs"
        );
        assert_eq!(
            normalize_relative("./src//main.rs").expect("path"),
            "src/main.rs"
        );
        assert_eq!(normalize_relative(".").expect("path"), ".");
        assert_eq!(normalize_relative("").expect("path"), ".");
        assert!(normalize_relative("../etc/passwd").is_err());
        assert!(normalize_relative("src/../../etc").is_err());
        assert!(normalize_relative("/etc/passwd").is_err());
        assert!(normalize_relative("src\\main.rs").is_err());
    }

    #[test]
    fn a_banner_before_the_marker_is_dropped_without_eating_the_body() {
        let body = strip_marker(b"login banner\n__MARK__\nhello\n", "__MARK__").expect("marker");
        assert_eq!(body, b"hello\n");
        assert!(strip_marker(b"login banner\nhello\n", "__MARK__").is_none());
    }

    #[test]
    fn remote_read_range_uses_the_local_line_contract() {
        let raw = b"one\ntwo\nthree\n";
        let (text, total, cut, cut_at) = read_range_bytes(raw, 2, 2, 1024);
        assert_eq!(text, "two\n");
        assert_eq!(total, 3);
        assert!(!cut);
        assert_eq!(cut_at, 0);
    }

    #[test]
    fn a_keyed_remote_edit_replays_without_touching_the_file_again() {
        let dir = std::env::temp_dir().join(format!(
            "agent-evolution-remote-edit-receipt-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        let shell = RemoteShell::new("host", "/srv/repo").expect("shell");
        // The first call reads "old\n" and writes the replacement. The second
        // call must not run any script; the queue is empty, so an extra read
        // or write would panic rather than pass quietly.
        let runner = Arc::new(ScriptedRunner::new(vec![b"old\n".to_vec(), Vec::new()]));
        let tool = RemoteFsEdit::new(RemoteFs::new(shell).with_runner(runner))
            .with_receipts(dir.join("receipts"), "sess-1");
        let call = Call::new(
            "c1",
            "fs_edit",
            json!({
                "path": "src/main.rs",
                "old": "old",
                "new": "new",
                "idempotencyKey": "edit-1"
            }),
            ".",
        );
        let first = tool.call(call.clone());
        assert!(!first.is_error, "{}", first.output);
        assert_eq!(first.meta.get("idempotentReplay"), Some(&json!(false)));
        let second = tool.call(call);
        assert!(!second.is_error, "{}", second.output);
        assert_eq!(second.meta.get("idempotentReplay"), Some(&json!(true)));
        assert_eq!(second.output, first.output);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_keyed_remote_write_replays_without_touching_the_file_again() {
        let dir = std::env::temp_dir().join(format!(
            "agent-evolution-remote-write-receipt-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        let shell = RemoteShell::new("host", "/srv/repo").expect("shell");
        // The first call checks the target kind and then writes. The second call
        // must not run any script; the queue is empty, so an extra read or write
        // would panic rather than pass quietly.
        let runner = Arc::new(ScriptedRunner::new(vec![
            b"file\n".to_vec(),
            b"old\n".to_vec(),
            Vec::new(),
        ]));
        let tool = RemoteFsWrite::new(RemoteFs::new(shell).with_runner(runner))
            .with_receipts(dir.join("receipts"), "sess-1");
        let call = Call::new(
            "c1",
            "fs_write",
            json!({
                "path": "notes/todo.md",
                "content": "hello",
                "idempotencyKey": "write-1"
            }),
            ".",
        );
        let first = tool.call(call.clone());
        assert!(!first.is_error, "{}", first.output);
        assert_eq!(first.meta.get("idempotentReplay"), Some(&json!(false)));
        let second = tool.call(call);
        assert!(!second.is_error, "{}", second.output);
        assert_eq!(second.meta.get("idempotentReplay"), Some(&json!(true)));
        assert_eq!(second.output, first.output);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_remote_write_only_advertises_idempotency_when_it_can_record_it() {
        let shell = RemoteShell::new("host", "/srv/repo").expect("shell");
        let without = RemoteFsWrite::new(RemoteFs::new(shell.clone())).spec();
        assert!(
            without.schema["properties"].get("idempotencyKey").is_none(),
            "{}",
            without.schema
        );
        let dir = std::env::temp_dir().join(format!(
            "agent-evolution-remote-write-spec-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let with = RemoteFsWrite::new(RemoteFs::new(shell))
            .with_receipts(dir.join("receipts"), "sess-1")
            .spec();
        assert!(with.schema["properties"]["idempotencyKey"].is_object());
        assert!(with.description.contains("Idempotency:"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_remote_edit_only_advertises_idempotency_when_it_can_record_it() {
        let shell = RemoteShell::new("host", "/srv/repo").expect("shell");
        let without = RemoteFsEdit::new(RemoteFs::new(shell.clone())).spec();
        assert!(
            without.schema["properties"].get("idempotencyKey").is_none(),
            "{}",
            without.schema
        );
        let dir = std::env::temp_dir().join(format!(
            "agent-evolution-remote-edit-spec-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        let with = RemoteFsEdit::new(RemoteFs::new(shell))
            .with_receipts(dir.join("receipts"), "sess-1")
            .spec();
        assert_eq!(
            with.schema["properties"]["idempotencyKey"]["type"],
            json!("string")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
