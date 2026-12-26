//! Confined file access, record/JSON readers, copying and time helpers.

use super::*;

pub(super) fn read_json_file(path: &Path) -> Result<Option<Value>, String> {
    match fs::read(path) {
        Ok(bytes) => {
            if bytes.iter().all(|byte| byte.is_ascii_whitespace()) {
                return Ok(None);
            }
            serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|err| format!("{} is not valid JSON: {err}", path.display()))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("read {}: {err}", path.display())),
    }
}

pub(super) fn read_jsonc_file(path: &Path) -> Result<Option<Value>, String> {
    match fs::read(path) {
        Ok(bytes) => {
            if bytes.iter().all(|byte| byte.is_ascii_whitespace()) {
                return Ok(None);
            }
            let text = String::from_utf8_lossy(&bytes);
            let stripped = strip_jsonc(&text);
            serde_json::from_str(&stripped)
                .map(Some)
                .map_err(|err| format!("{} is not valid JSON/JSONC: {err}", path.display()))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("read {}: {err}", path.display())),
    }
}

/// Remove JSONC comments and trailing commas outside of string literals.
pub(super) fn strip_jsonc(input: &str) -> String {
    let mut without_comments = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    let mut in_string = false;
    let mut escaped = false;
    while let Some(ch) = chars.next() {
        if in_string {
            without_comments.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        if ch == '"' {
            in_string = true;
            without_comments.push(ch);
            continue;
        }
        if ch == '/' && chars.peek() == Some(&'/') {
            for next in chars.by_ref() {
                if next == '\n' {
                    without_comments.push('\n');
                    break;
                }
            }
            continue;
        }
        if ch == '/' && chars.peek() == Some(&'*') {
            chars.next();
            let mut previous = '\0';
            for next in chars.by_ref() {
                if previous == '*' && next == '/' {
                    break;
                }
                previous = next;
            }
            continue;
        }
        without_comments.push(ch);
    }
    let mut output = String::with_capacity(without_comments.len());
    let mut chars = without_comments.chars().peekable();
    let mut in_string = false;
    let mut escaped = false;
    while let Some(ch) = chars.next() {
        if in_string {
            output.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        if ch == '"' {
            in_string = true;
            output.push(ch);
            continue;
        }
        if ch == ',' {
            let lookahead = chars.clone();
            let mut trailing = false;
            for next in lookahead {
                if next.is_whitespace() {
                    continue;
                }
                trailing = next == '}' || next == ']';
                break;
            }
            if !trailing {
                output.push(ch);
            }
            continue;
        }
        output.push(ch);
    }
    output
}

pub(super) fn confined_relative(root: &Path, path: &Path) -> Result<PathBuf, ()> {
    let relative = if let Ok(relative) = path.strip_prefix(root) {
        relative.to_path_buf()
    } else {
        path.to_path_buf()
    };
    if relative.is_absolute() {
        return Err(());
    }
    let mut clean = PathBuf::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return Err(()),
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(());
    }
    Ok(clean)
}

#[derive(Default)]
pub(super) struct CopyStats {
    files: usize,
    bytes: u64,
}

pub(super) fn copy_tree(
    source: &Path,
    target: &Path,
    stats: &mut CopyStats,
    skip_git: bool,
) -> Result<(), String> {
    fs::create_dir_all(target).map_err(|err| format!("create {}: {err}", target.display()))?;
    let entries =
        fs::read_dir(source).map_err(|err| format!("read {}: {err}", source.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("read {}: {err}", source.display()))?;
        let name = entry.file_name();
        if skip_git && name == ".git" {
            continue;
        }
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|err| format!("inspect {}: {err}", path.display()))?;
        if file_type.is_symlink() {
            return Err(format!(
                "{} is a symbolic link; the importer copies only regular files and directories",
                path.display()
            ));
        }
        let destination = target.join(&name);
        if file_type.is_dir() {
            copy_tree(&path, &destination, stats, skip_git)?;
        } else if file_type.is_file() {
            stats.files += 1;
            let size = entry.metadata().map(|meta| meta.len()).unwrap_or(0);
            stats.bytes += size;
            if stats.files > MAX_SOURCE_FILES {
                return Err(format!(
                    "plugin has more than {MAX_SOURCE_FILES} files; the importer refuses to copy an unbounded tree"
                ));
            }
            if stats.bytes > MAX_SOURCE_BYTES {
                return Err(format!(
                    "plugin is larger than {} MiB; the importer refuses to copy an unbounded tree",
                    MAX_SOURCE_BYTES / (1024 * 1024)
                ));
            }
            fs::copy(&path, &destination).map_err(|err| {
                format!(
                    "copy {} -> {}: {err}",
                    path.display(),
                    destination.display()
                )
            })?;
        }
    }
    Ok(())
}

pub(super) fn walk_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) -> Result<(), String> {
    if depth > MAX_SCAN_DEPTH {
        return Ok(());
    }
    let entries = fs::read_dir(dir).map_err(|err| format!("read {}: {err}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("read {}: {err}", dir.display()))?;
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|err| format!("inspect {}: {err}", path.display()))?;
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            walk_files(&path, depth + 1, out)?;
        } else if file_type.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

pub(super) fn move_path(from: &Path, to: &Path) -> Result<(), String> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
    }
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(err) => Err(format!(
            "move {} -> {}: {err}",
            from.display(),
            to.display()
        )),
    }
}

pub(super) fn servers_array(root: &mut Value) -> Result<&mut Vec<Value>, String> {
    let object = root
        .as_object_mut()
        .ok_or_else(|| "config.json is not an object".to_string())?;
    let mcp = object.entry("mcp".to_string()).or_insert_with(|| json!({}));
    let Some(mcp) = mcp.as_object_mut() else {
        return Err("config.json: mcp is not an object".to_string());
    };
    let servers = mcp
        .entry("servers".to_string())
        .or_insert_with(|| json!([]));
    servers
        .as_array_mut()
        .ok_or_else(|| "config.json: mcp.servers is not an array".to_string())
}

pub(super) fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub(super) fn nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}
