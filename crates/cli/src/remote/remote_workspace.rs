//! The browser's file routes, backed by the SSH filesystem.
//!
//! `haijiawe web --ssh-fs` does not start a second, web-only notion of "remote":
//! it hands the server a `WorkspaceBackend` implemented here, on top of the
//! same [`RemoteFs`] the model's `fs_*` tools use. The tree in the file panel,
//! the buffer in the editor, the diff the reviewer reads and the lines the
//! search box finds are therefore the same remote files the agent edits.
//!
//! The server stays process-free: it asks this backend for data, and this
//! backend is the only place that knows an SSH host exists. A server without
//! the backend keeps its local checkout, which is what ADR-0006 describes.

use std::collections::BTreeMap;
use std::sync::Arc;

use haijiawe_core::sha256_hex;
use haijiawe_server::workspace_route::{
    components, Change, DiffBody, Entry, FileBody, Found, Hit, Listing, Problem, SharedBackend,
    WorkspaceBackend, Written, MAX_MATCHES, MAX_TEXT_BYTES, MAX_WRITE_BYTES,
};
use haijiawe_tool::builtin::remote_fs::{RemoteFs, RemoteFsError, RemoteKind};

pub fn remote_backend(shell: haijiawe_tool::RemoteShell) -> SharedBackend {
    Arc::new(RemoteWorkspace::new(RemoteFs::new(shell)))
}

pub struct RemoteWorkspace {
    fs: RemoteFs,
}

impl RemoteWorkspace {
    pub fn new(fs: RemoteFs) -> Self {
        Self { fs }
    }

    fn failure(error: RemoteFsError) -> Problem {
        match error {
            RemoteFsError::Invalid(_) | RemoteFsError::Outside(_) => Problem::BadPath,
            RemoteFsError::NotFound(_) => Problem::NotFound,
            RemoteFsError::NotAFile(_) => Problem::NotAFile,
            RemoteFsError::Denied(_)
            | RemoteFsError::Unsupported(_)
            | RemoteFsError::Connection(_)
            | RemoteFsError::Io(_) => Problem::Remote(error.to_string()),
        }
    }

    fn checked(relative: &str) -> Result<(String, Vec<String>), Problem> {
        let parts = components(relative)?;
        let clean = parts.join("/");
        Ok((clean, parts))
    }

    fn remote(clean: &str) -> &str {
        if clean.is_empty() {
            "."
        } else {
            clean
        }
    }

    fn read_git(&self, args: &[&str]) -> Option<String> {
        let result = self.fs.git(args).ok()?;
        if result.exit_code != 0 {
            return None;
        }
        Some(String::from_utf8_lossy(&result.stdout).into_owned())
    }

    fn git_checked(&self, args: &[&str]) -> Result<String, String> {
        let result = self
            .fs
            .git(args)
            .map_err(|error| format!("the remote git could not run: {error}"))?;
        if result.exit_code != 0 {
            let detail = if result.stderr.trim().is_empty() {
                format!("git exited {}", result.exit_code)
            } else {
                result.stderr.trim().to_string()
            };
            return Err(detail);
        }
        Ok(String::from_utf8_lossy(&result.stdout).into_owned())
    }
}

impl WorkspaceBackend for RemoteWorkspace {
    fn list(&self, _workspace: &str, relative: &str) -> Result<Listing, Problem> {
        let (clean, _) = Self::checked(relative)?;
        let entries = self.fs.list(Self::remote(&clean)).map_err(Self::failure)?;
        let entries = entries
            .into_iter()
            .map(|entry| Entry {
                name: entry.name,
                kind: match entry.kind {
                    RemoteKind::Dir => "dir",
                    RemoteKind::File => "file",
                },
                size: entry.size,
            })
            .collect();
        Ok(Listing {
            path: clean,
            entries,
        })
    }

    fn read(&self, _workspace: &str, relative: &str) -> Result<FileBody, Problem> {
        let (clean, _) = Self::checked(relative)?;
        let remote = Self::remote(&clean);
        let stat = self.fs.stat(remote).map_err(Self::failure)?;
        if stat.kind == RemoteKind::Dir {
            return Err(Problem::NotAFile);
        }
        let (bytes, size, truncated) = self
            .fs
            .read_capped(remote, MAX_TEXT_BYTES as usize)
            .map_err(Self::failure)?;
        let binary = bytes.contains(&0) || std::str::from_utf8(&bytes).is_err();
        let sha256 = if truncated || binary {
            String::new()
        } else {
            sha256_hex(&bytes)
        };
        let text = if binary {
            String::new()
        } else {
            String::from_utf8(bytes).unwrap_or_default()
        };
        Ok(FileBody {
            path: clean,
            size,
            text,
            truncated,
            binary,
            sha256,
        })
    }

    fn write(
        &self,
        _workspace: &str,
        relative: &str,
        text: &str,
        expected: Option<&str>,
    ) -> Result<Written, Problem> {
        let (clean, parts) = Self::checked(relative)?;
        if parts.is_empty() {
            return Err(Problem::NotAFile);
        }
        if text.len() > MAX_WRITE_BYTES {
            return Err(Problem::TooLarge);
        }
        let remote = Self::remote(&clean);
        let parent = if parts.len() == 1 {
            ".".to_string()
        } else {
            parts[..parts.len() - 1].join("/")
        };
        match self.fs.stat(Self::remote(&parent)) {
            Ok(stat) if stat.kind == RemoteKind::Dir => {}
            Ok(_) => return Err(Problem::NotADirectory),
            Err(RemoteFsError::NotFound(_)) => return Err(Problem::NotFound),
            Err(error) => return Err(Self::failure(error)),
        }

        let wanted = expected.filter(|digest| !digest.is_empty());
        match self.fs.stat(remote) {
            Ok(stat) => {
                if stat.kind == RemoteKind::Dir {
                    return Err(Problem::NotAFile);
                }
                if stat.size.unwrap_or(0) > MAX_TEXT_BYTES {
                    return Err(Problem::TooLarge);
                }
                let (bytes, _, _) = self
                    .fs
                    .read_capped(remote, MAX_TEXT_BYTES as usize)
                    .map_err(Self::failure)?;
                if bytes.contains(&0) {
                    return Err(Problem::Binary);
                }
                if let Some(wanted) = wanted {
                    if sha256_hex(&bytes) != wanted {
                        return Err(Problem::Conflict);
                    }
                }
            }
            Err(RemoteFsError::NotFound(_)) => {
                if wanted.is_some() {
                    return Err(Problem::Conflict);
                }
            }
            Err(error) => return Err(Self::failure(error)),
        }

        self.fs
            .write_atomic(remote, text.as_bytes())
            .map_err(Self::failure)?;
        Ok(Written {
            path: clean,
            bytes: text.len() as u64,
            sha256: sha256_hex(text.as_bytes()),
        })
    }

    fn revert(&self, _workspace: &str, relative: &str) -> Result<Written, Problem> {
        let (clean, parts) = Self::checked(relative)?;
        if parts.is_empty() {
            return Err(Problem::NotAFile);
        }
        let remote = Self::remote(&clean);
        let Some(status) = self.read_git(&["status", "--porcelain", "--", &clean]) else {
            return Err(Problem::NoRepository);
        };
        let status = status
            .lines()
            .next()
            .map(|line| status_word(&line[..2.min(line.len())]))
            .unwrap_or("unchanged");
        if status == "untracked" {
            return Err(Problem::NotTracked);
        }

        let prefix = self
            .read_git(&["rev-parse", "--show-prefix"])
            .unwrap_or_default()
            .trim()
            .to_string();
        let object = format!("HEAD:{prefix}{clean}");
        let present = self
            .fs
            .git(&["cat-file", "-e", &object])
            .map_err(Self::failure)?;
        if present.exit_code != 0 {
            return Err(Problem::NotTracked);
        }
        self.git_checked(&["checkout", "HEAD", "--", &clean])
            .map_err(Problem::Revert)?;
        let (size, digest) = self.fs.sha256(remote).map_err(Self::failure)?;
        Ok(Written {
            path: clean,
            bytes: size,
            sha256: digest,
        })
    }

    fn changes(&self, _workspace: &str) -> Result<Vec<Change>, Problem> {
        let prefix = self
            .read_git(&["rev-parse", "--show-prefix"])
            .map(|value| value.trim().to_string())
            .unwrap_or_default();
        let Some(status) = self.read_git(&["status", "--porcelain", "-uall", "--", "."]) else {
            return Ok(Vec::new());
        };

        let mut counted = BTreeMap::new();
        for args in [
            vec!["diff", "--numstat", "HEAD", "--", "."],
            vec!["diff", "--numstat", "--", "."],
            vec!["diff", "--numstat", "--cached", "--", "."],
        ] {
            if let Some(numstat) = self.read_git(&args) {
                for line in numstat.lines() {
                    let mut fields = line.split('\t');
                    let Some(additions) = fields.next() else {
                        continue;
                    };
                    let Some(deletions) = fields.next() else {
                        continue;
                    };
                    let Some(path) = fields.next() else {
                        continue;
                    };
                    let Some(relative) = workspace_relative(path, &prefix) else {
                        continue;
                    };
                    let entry = counted.entry(relative).or_insert((0u64, 0u64));
                    entry.0 = entry.0.max(additions.parse().unwrap_or(0));
                    entry.1 = entry.1.max(deletions.parse().unwrap_or(0));
                }
            }
        }

        let mut out = Vec::new();
        for line in status.lines() {
            if line.len() < 4 {
                continue;
            }
            let code = &line[..2];
            let mut path = line[3..].trim().to_string();
            if let Some((_, renamed)) = path.rsplit_once(" -> ") {
                path = renamed.to_string();
            }
            let Some(path) = workspace_relative(&path, &prefix) else {
                continue;
            };
            if path.is_empty() {
                continue;
            }
            let (additions, deletions) = counted.get(&path).copied().unwrap_or((0, 0));
            out.push(Change {
                path,
                status: status_word(code),
                additions,
                deletions,
            });
        }
        out.sort_by(|left, right| left.path.cmp(&right.path));
        Ok(out)
    }

    fn diff(&self, _workspace: &str, relative: &str) -> Result<DiffBody, Problem> {
        let (clean, parts) = Self::checked(relative)?;
        if parts.is_empty() {
            return Err(Problem::NotAFile);
        }
        let status = match self.read_git(&["status", "--porcelain", "--", &clean]) {
            Some(status) => status
                .lines()
                .next()
                .map(|line| status_word(&line[..2.min(line.len())]))
                .unwrap_or("unchanged"),
            None => "unchanged",
        };

        if status == "untracked" {
            let body = self.read("", &clean)?;
            let mut text = String::new();
            text.push_str(&format!("--- /dev/null\n+++ b/{clean}\n"));
            if body.binary {
                text.push_str(&format!(
                    "Binary file {clean} ({} bytes); open it to read the bytes.\n",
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
                path: clean,
                status,
                text,
                truncated,
            });
        }

        let diff = self
            .read_git(&[
                "diff",
                "--no-color",
                "--no-ext-diff",
                "-U3",
                "HEAD",
                "--",
                &clean,
            ])
            .or_else(|| {
                self.read_git(&[
                    "diff",
                    "--no-color",
                    "--no-ext-diff",
                    "-U3",
                    "--cached",
                    "--",
                    &clean,
                ])
            })
            .unwrap_or_default();
        let (text, truncated) = cut(diff, false);
        Ok(DiffBody {
            path: clean,
            status,
            text,
            truncated,
        })
    }

    fn search(&self, _workspace: &str, query: &str, limit: usize) -> Result<Found, Problem> {
        let needle = query.trim();
        if needle.is_empty() {
            return Err(Problem::EmptyQuery);
        }
        let limit = limit.clamp(1, MAX_MATCHES);
        let founded = self
            .fs
            .search_substring(needle, limit)
            .map_err(Self::failure)?;
        Ok(Found {
            query: needle.to_string(),
            files: founded.files,
            truncated: founded.truncated,
            hits: founded
                .hits
                .into_iter()
                .map(|hit| Hit {
                    path: hit.path,
                    line: hit.line,
                    column: hit.column,
                    text: hit.text,
                })
                .collect(),
        })
    }
}

fn workspace_relative(path: &str, prefix: &str) -> Option<String> {
    let path = path.trim();
    if prefix.is_empty() {
        return Some(path.to_string());
    }
    path.strip_prefix(prefix)
        .map(|rest| rest.trim_start_matches('/').to_string())
}

fn status_word(code: &str) -> &'static str {
    let index = code.chars().next().unwrap_or(' ');
    let worktree = code.chars().nth(1).unwrap_or(' ');
    if index == '?' || worktree == '?' {
        return "untracked";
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

fn cut(text: String, already: bool) -> (String, bool) {
    if already || text.len() as u64 > MAX_TEXT_BYTES {
        let end = haijiawe_core::text::truncate_utf8(&text, MAX_TEXT_BYTES as usize).len();
        return (text[..end].to_string(), true);
    }
    (text, false)
}
