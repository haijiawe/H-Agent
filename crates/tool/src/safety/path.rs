//! Workspace-relative path resolution, ported from `forge-go/internal/tool/path.go`.
//!
//! An explicit workspace is the only source of truth. Missing children are
//! reattached to the deepest existing ancestor after symlink resolution so a
//! symlinked parent cannot smuggle a path outside the workspace.

use std::borrow::Cow;
use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::{Component, Path, PathBuf};

#[derive(Debug)]
pub enum PathError {
    EmptyWorkspace,
    Outside {
        workspace: PathBuf,
        candidate: PathBuf,
    },
    Io(io::Error),
}

impl fmt::Display for PathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyWorkspace => f.write_str("workspace is empty"),
            Self::Outside {
                workspace,
                candidate,
            } => write!(
                f,
                "path {} is outside workspace {}",
                candidate.display(),
                workspace.display()
            ),
            Self::Io(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for PathError {}

impl From<io::Error> for PathError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

pub fn is_outside(err: &PathError) -> bool {
    matches!(err, PathError::Outside { .. })
}

/// Windows tools and Git Bash spell a drive path as `/C:/dir`. Rust sees that
/// as a rooted path without a drive prefix, so joining it under a workspace or
/// stripping the workspace from it both fail. The spelling is unambiguous on
/// Windows (`C:/dir`), and treating it as such is what both the policy and the
/// resolver need. Other platforms keep the leading slash: there it is a real
/// absolute path.
fn normalize_rooted_drive(path: &Path) -> Cow<'_, Path> {
    #[cfg(windows)]
    {
        let text = path.to_string_lossy();
        let bytes = text.as_bytes();
        if bytes.len() >= 4
            && bytes[0] == b'/'
            && bytes[1].is_ascii_alphabetic()
            && bytes[2] == b':'
            && (bytes[3] == b'/' || bytes[3] == b'\\')
        {
            return Cow::Owned(PathBuf::from(&text[1..]));
        }
    }
    Cow::Borrowed(path)
}

/// Resolve `p` under `workspace` after symlink expansion and containment checks.
pub fn resolve(
    workspace: impl AsRef<Path>,
    p: impl AsRef<Path>,
) -> std::result::Result<PathBuf, PathError> {
    let ws_raw = workspace.as_ref();
    if ws_raw.as_os_str().is_empty() {
        return Err(PathError::EmptyWorkspace);
    }

    let ws_abs = absolute(ws_raw)?;
    let ws_real = real_workspace(&ws_abs)?;

    let raw = normalize_rooted_drive(p.as_ref());
    let raw = if raw.as_os_str().is_empty() {
        Path::new(".")
    } else {
        raw.as_ref()
    };
    let candidate = if raw.is_absolute() {
        clean(raw)
    } else {
        clean(&ws_abs.join(raw))
    };
    let resolved = resolve_existing(&candidate)?;

    if !contained(&ws_real, &resolved) {
        return Err(PathError::Outside {
            workspace: ws_real,
            candidate: resolved,
        });
    }
    Ok(resolved)
}

/// Resolve an absolute path without the workspace containment check.
///
/// Only a tool holding [`crate::Call::approved_escalation`] may call this: the
/// proof exists only after an approver answered yes to this exact call. The
/// path is still cleaned and any existing symlink is followed, so the caller
/// writes to the file it named rather than to an unresolved spelling of it.
pub fn resolve_unconfined(
    workspace: impl AsRef<Path>,
    p: impl AsRef<Path>,
) -> std::result::Result<PathBuf, PathError> {
    let workspace = workspace.as_ref();
    if workspace.as_os_str().is_empty() {
        return Err(PathError::EmptyWorkspace);
    }
    let raw = normalize_rooted_drive(p.as_ref());
    let candidate = if raw.is_absolute() {
        clean(raw.as_ref())
    } else {
        clean(&workspace.join(raw.as_ref()))
    };
    resolve_existing(&candidate)
}

/// A slash-rendered workspace-relative path, or `None` when outside.
///
/// The returned tail keeps the case of the path on disk (or of the caller's
/// spelling when it does not exist yet). Containment is still decided
/// case-insensitively on Windows; only the comparison is folded, never the
/// answer. A write to `NOTES.md` must not come back as `notes.md`.
pub fn rel(workspace: impl AsRef<Path>, abs: impl AsRef<Path>) -> Option<String> {
    let ws = canonical_text(workspace.as_ref())?;
    let candidate = canonical_text(abs.as_ref())?;
    strip_prefix(&ws, &candidate)
}

/// An absolute path as display text, without the Windows verbatim prefix.
pub fn absolute_display(path: impl AsRef<Path>) -> String {
    canonical_text(path.as_ref())
        .unwrap_or_else(|| path.as_ref().to_string_lossy().replace('\\', "/"))
}

fn absolute(path: &Path) -> std::result::Result<PathBuf, PathError> {
    if path.is_absolute() {
        return Ok(clean(path));
    }
    let cwd = std::env::current_dir()?;
    Ok(clean(&cwd.join(path)))
}

fn real_workspace(abs: &Path) -> std::result::Result<PathBuf, PathError> {
    match resolve_existing(abs) {
        Ok(path) => Ok(path),
        Err(PathError::Io(err)) if err.kind() == io::ErrorKind::NotFound => Ok(abs.to_path_buf()),
        Err(err) => Err(err),
    }
}

fn resolve_existing(path: &Path) -> std::result::Result<PathBuf, PathError> {
    let mut cursor = path;
    let mut suffix: Vec<OsString> = Vec::new();
    loop {
        match std::fs::symlink_metadata(cursor) {
            Ok(_) => {
                let mut resolved = std::fs::canonicalize(cursor)?;
                for part in suffix.iter().rev() {
                    resolved.push(part);
                }
                return Ok(resolved);
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                let Some(name) = cursor.file_name() else {
                    return Err(PathError::Io(err));
                };
                suffix.push(name.to_os_string());
                match cursor.parent() {
                    Some(parent) if !parent.as_os_str().is_empty() => cursor = parent,
                    _ => return Err(PathError::Io(err)),
                }
            }
            Err(err) => return Err(PathError::Io(err)),
        }
    }
}

fn clean(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(std::path::MAIN_SEPARATOR_STR),
            Component::CurDir => {}
            Component::ParentDir => {
                let last_is_parent = out
                    .file_name()
                    .map(|name| name == std::ffi::OsStr::new(".."))
                    .unwrap_or(false);
                if last_is_parent || !out.pop() {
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

/// The path as text with forward slashes and no trailing slash.
///
/// Name and case are preserved: this is what a reader sees. Comparison uses
/// [`component_eq`] instead of folding the whole string, so two spellings that
/// Windows treats as the same file still compare equal without rewriting the
/// one that is reported.
fn canonical_text(path: &Path) -> Option<String> {
    let absolute_path = absolute(path).ok()?;
    let resolved = match std::fs::canonicalize(&absolute_path) {
        Ok(path) => path,
        // A path that does not exist yet still has to be compared against a
        // workspace that may be reached through an 8.3 short name. Resolve the
        // longest existing ancestor and append the caller's spelling, instead
        // of comparing a canonical workspace with a raw candidate.
        Err(_) => resolve_existing(&absolute_path).unwrap_or(absolute_path),
    };
    let mut text = resolved.to_string_lossy().replace('\\', "/");
    // `canonicalize` may hand back a verbatim path (`//?/C:/...`) while a path
    // that does not exist yet has none. Strip that spelling so both sides of a
    // containment check are comparing the same path, not two prefixes.
    #[cfg(windows)]
    {
        if let Some(rest) = text.strip_prefix("//?/UNC/") {
            text = format!("//{rest}");
        } else if let Some(rest) = text.strip_prefix("//?/") {
            text = rest.to_string();
        }
    }
    while text.len() > 1 && text.ends_with('/') {
        text.pop();
    }
    Some(text)
}

fn components(text: &str) -> impl Iterator<Item = &str> {
    text.split('/').filter(|part| !part.is_empty())
}

fn component_eq(left: &str, right: &str) -> bool {
    if cfg!(windows) {
        left.eq_ignore_ascii_case(right)
    } else {
        left == right
    }
}

/// `candidate` relative to `workspace`, or `None` when it is not below it.
fn strip_prefix(workspace: &str, candidate: &str) -> Option<String> {
    let ws: Vec<&str> = components(workspace).collect();
    let path: Vec<&str> = components(candidate).collect();
    if path.len() < ws.len() {
        return None;
    }
    for (left, right) in ws.iter().zip(path.iter()) {
        if !component_eq(left, right) {
            return None;
        }
    }
    let tail = path[ws.len()..].join("/");
    if tail.is_empty() {
        Some(".".to_string())
    } else {
        Some(tail)
    }
}

fn contained(workspace: &Path, candidate: &Path) -> bool {
    let (Some(ws), Some(path)) = (canonical_text(workspace), canonical_text(candidate)) else {
        return false;
    };
    strip_prefix(&ws, &path).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_parent_escape() {
        let err = resolve(".", "../outside").unwrap_err();
        assert!(is_outside(&err), "{err}");
    }

    #[test]
    fn allows_missing_child_inside_workspace() {
        let path = resolve(".", "a/b/c.txt").unwrap();
        assert!(path.ends_with("a/b/c.txt") || path.ends_with("a\\b\\c.txt"));
    }

    #[cfg(windows)]
    #[test]
    fn accepts_a_git_bash_drive_spelling_of_an_inside_path() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("haijiawe-path-msys-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("notes.md");
        std::fs::write(&file, "x").unwrap();

        let spelled = format!("/{}", file.to_string_lossy().replace('\\', "/"));
        let resolved = resolve(&dir, &spelled).expect("/C:/... must resolve inside C:/...");
        assert_eq!(resolved, std::fs::canonicalize(&file).unwrap());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn rel_keeps_the_case_of_the_path_it_reports() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("haijiawe-path-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Notes.md"), "x").unwrap();

        assert_eq!(rel(&dir, dir.join("Notes.md")).as_deref(), Some("Notes.md"));
        assert_eq!(
            rel(&dir, dir.join("Missing.md")).as_deref(),
            Some("Missing.md"),
            "a file that does not exist yet must keep the caller's spelling"
        );
        assert!(contained(&dir, &dir.join("Notes.md")));
        assert!(!contained(&dir, &dir.join("..").join("outside.md")));

        #[cfg(windows)]
        {
            // Windows treats the two spellings as the same workspace; the
            // comparison must still find the candidate inside it.
            let upper = std::path::PathBuf::from(dir.to_string_lossy().to_uppercase());
            assert_eq!(rel(&upper, dir.join("CASE.md")).as_deref(), Some("CASE.md"));
            assert!(contained(&upper, &dir.join("Notes.md")));
        }

        std::fs::remove_dir_all(&dir).ok();
    }
}
