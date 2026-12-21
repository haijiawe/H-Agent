//! File-change fingerprint for `h-agent plugin dev`.
//!
//! The dev command keeps a plugin's child process alive and restarts it when
//! the plugin directory changes. Editors, build tools and Node/Python caches
//! write in bursts, so the fingerprint is metadata-only and skips dependency
//! caches; the command debounces repeated changes before reloading.

use std::path::Path;

const IGNORED_DIRS: &[&str] = &[
    "node_modules",
    ".git",
    "__pycache__",
    ".venv",
    "target",
    ".mypy_cache",
    ".pytest_cache",
];
const MAX_ENTRIES: usize = 20_000;

/// Fingerprint every file under `root` by relative path, length and mtime.
///
/// Returns `"missing"` when the directory does not exist so deleting a plugin
/// directory still counts as a change; a missing directory is not an error.
pub fn directory_fingerprint(root: &Path) -> String {
    if !root.is_dir() {
        return "missing".to_string();
    }
    let mut rows: Vec<String> = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    let mut visited = 0usize;
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(metadata) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if metadata.is_dir() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if IGNORED_DIRS.contains(&name.as_ref()) {
                    continue;
                }
                stack.push(path);
                continue;
            }
            if !metadata.is_file() {
                continue;
            }
            visited += 1;
            if visited > MAX_ENTRIES {
                rows.push("…truncated".to_string());
                stack.clear();
                break;
            }
            let relative = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            let modified = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            rows.push(format!("{relative}|{}|{modified}", metadata.len()));
        }
    }
    rows.sort();
    let joined = rows.join("\n");
    h_agent_core::fingerprint(joined.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(label: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "agent-plugin-dev-{}-{label}-{}",
            std::process::id(),
            h_agent_core::new_id().unwrap_or_else(|_| "test".into())
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn fingerprint_changes_when_a_file_changes_or_appears() {
        let root = scratch("change");
        std::fs::write(root.join("plugin.json"), r#"{"name":"demo"}"#).expect("manifest");
        std::fs::write(root.join("index.js"), "// one").expect("entry");
        let before = directory_fingerprint(&root);
        assert_ne!(before, "missing");
        assert_eq!(before, directory_fingerprint(&root));

        std::fs::write(root.join("index.js"), "// a longer entry body").expect("edit");
        let edited = directory_fingerprint(&root);
        assert_ne!(before, edited);

        std::fs::create_dir_all(root.join("ui")).expect("ui dir");
        std::fs::write(root.join("ui/index.html"), "<h1>panel</h1>").expect("ui");
        assert_ne!(edited, directory_fingerprint(&root));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn fingerprint_ignores_dependency_caches_and_reports_a_missing_root() {
        let root = scratch("ignore");
        std::fs::write(root.join("plugin.json"), "{}").expect("manifest");
        let before = directory_fingerprint(&root);
        std::fs::create_dir_all(root.join("node_modules/pkg")).expect("cache dir");
        std::fs::write(root.join("node_modules/pkg/index.js"), "noise").expect("cache file");
        assert_eq!(before, directory_fingerprint(&root));

        let missing = root.join("does-not-exist");
        assert_eq!(directory_fingerprint(&missing), "missing");
        let _ = std::fs::remove_dir_all(&root);
    }
}
