//! Shared `config.json` writer for the market commands.
//!
//! The settings page edits skills and MCP entries in the same file, so both
//! commands must take the same lock, preserve keys they do not understand, and
//! validate the candidate with the loader the next process will use. Keeping
//! this here avoids a second implementation that drifts from `mcpcmd`.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

pub fn config_path() -> std::result::Result<PathBuf, String> {
    h_agent_config::default_path().map_err(|error| error.message().to_string())
}

/// Read, edit, validate and atomically replace `config.json`.
pub fn patch_root(
    edit: impl FnOnce(&mut Value) -> std::result::Result<(), String>,
) -> std::result::Result<(), String> {
    let path = config_path()?;
    patch_root_at(&path, edit)
}

/// Same guarded edit against an explicit path. The web host already knows the
/// config file it loaded at start-up, and tests need to write a temp file
/// without changing the process environment.
pub fn patch_root_at(
    path: &Path,
    edit: impl FnOnce(&mut Value) -> std::result::Result<(), String>,
) -> std::result::Result<(), String> {
    let _lock = lock_config(path)?;
    let raw = match std::fs::read(path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == io::ErrorKind::NotFound => b"{}".to_vec(),
        Err(error) => return Err(format!("read {}: {error}", path.display())),
    };
    let mut root: Value = serde_json::from_slice(&raw)
        .map_err(|error| format!("parse {}: {error}", path.display()))?;
    edit(&mut root)?;
    write_root(path, &root)
}

/// Serialize a complete candidate, validate it through the typed config, then
/// rename it over the real file. The old file is backed up first.
fn write_root(path: &Path, root: &Value) -> std::result::Result<(), String> {
    let encoded = serde_json::to_vec_pretty(root).map_err(|error| error.to_string())?;
    // A per-call suffix keeps a stale temp file from a crashed earlier write
    // from making every later write fail with `create_new`.
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    let temp = path.with_extension(format!("json.{}.{stamp}.tmp", std::process::id()));
    {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|error| format!("create {}: {error}", temp.display()))?;
        file.write_all(&encoded)
            .map_err(|error| format!("write {}: {error}", temp.display()))?;
        file.sync_all()
            .map_err(|error| format!("sync {}: {error}", temp.display()))?;
    }
    let loaded = match h_agent_config::Config::load(&temp) {
        Ok(loaded) => loaded,
        Err(error) => {
            let _ = std::fs::remove_file(&temp);
            return Err(format!("validate {}: {}", temp.display(), error.message()));
        }
    };
    if let Err(error) = loaded.validate() {
        let _ = std::fs::remove_file(&temp);
        return Err(format!("validate {}: {}", temp.display(), error.message()));
    }
    if path.exists() {
        let backup = path.with_extension("json.bak");
        let _ = std::fs::copy(path, &backup);
    }
    std::fs::rename(&temp, path).map_err(|error| format!("replace {}: {error}", path.display()))
}

fn lock_config(path: &Path) -> std::result::Result<std::fs::File, String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("create {}: {error}", parent.display()))?;
    }
    let lock_path = path.with_extension("json.lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .map_err(|error| format!("open {}: {error}", lock_path.display()))?;
    file.lock()
        .map_err(|error| format!("lock {}: {error}", lock_path.display()))?;
    Ok(file)
}
