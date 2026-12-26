//! Durable cross-directory transaction journal for `plugin import`.
//!
//! The importer touches the plugin root, global skills, experts and
//! `config.json`. In-process rollback alone loses its list of moved paths when
//! the process is killed, so the commit writes a journal before the first
//! rename. The next real import recovers it under the import lock:
//!
//! * `prepared` — the commit did not finish; roll every entry and the MCP
//!   config patch back, preserving any file or config value a user changed
//!   after the interruption and reporting those conflicts instead of
//!   overwriting them.
//! * `committed` — the new state is durable; only remove backups and staging.
//!
//! Recovery is idempotent, so a second interruption while recovering resumes
//! from the filesystem state instead of applying a rename twice.

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use ring::digest;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::util::{move_path, servers_array};
use crate::configio;

/// One active transaction per data dir; the import lock serializes writers.
pub(super) const TRANSACTION_FILE: &str = ".plugin-import-txn.json";
const TRANSACTION_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum TransactionPhase {
    Prepared,
    Committed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum AssetKind {
    Dir,
    File,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct TransactionEntry {
    pub kind: AssetKind,
    pub final_path: PathBuf,
    pub staged_path: Option<PathBuf>,
    pub backup_path: PathBuf,
    pub had_backup: bool,
    pub old_fingerprint: Option<String>,
    pub new_fingerprint: Option<String>,
}

impl TransactionEntry {
    pub(super) fn new(
        kind: AssetKind,
        final_path: PathBuf,
        staged_path: Option<PathBuf>,
        backup_path: PathBuf,
        old_fingerprint: Option<String>,
        new_fingerprint: Option<String>,
    ) -> Self {
        Self {
            kind,
            final_path: absolute_path(&final_path),
            staged_path: staged_path.as_deref().map(absolute_path),
            backup_path: absolute_path(&backup_path),
            had_backup: old_fingerprint.is_some(),
            old_fingerprint,
            new_fingerprint,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct McpChange {
    pub name: String,
    pub before: Vec<Value>,
    pub before_index: Option<usize>,
    pub after: Vec<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct TransactionConfig {
    pub path: PathBuf,
    pub servers: Vec<McpChange>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct ImportTransaction {
    pub version: u32,
    pub stamp: String,
    pub plugin: String,
    pub phase: TransactionPhase,
    pub entries: Vec<TransactionEntry>,
    pub config: Option<TransactionConfig>,
}

impl ImportTransaction {
    pub(super) fn prepared(
        stamp: String,
        plugin: String,
        entries: Vec<TransactionEntry>,
        config: Option<TransactionConfig>,
    ) -> Self {
        Self {
            version: TRANSACTION_VERSION,
            stamp,
            plugin,
            phase: TransactionPhase::Prepared,
            entries,
            config,
        }
    }
}

/// Absolute paths keep the journal valid even if recovery runs from another
/// working directory.
pub(super) fn absolute_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

pub(super) fn transaction_path(data_dir: &Path) -> PathBuf {
    data_dir.join(TRANSACTION_FILE)
}

/// Content fingerprint of a file, directory tree or symlink. `Ok(None)` means
/// the path does not exist. Hashing content (not mtimes) makes recovery
/// independent of filesystem timestamp resolution and platform copy behavior.
pub(super) fn fingerprint_path(path: &Path) -> Result<Option<String>, String> {
    match fs::symlink_metadata(path) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("inspect {}: {error}", path.display())),
    }
    let mut context = digest::Context::new(&digest::SHA256);
    hash_node(path, "", &mut context)?;
    Ok(Some(format!(
        "sha256:{}",
        hex_encode(context.finish().as_ref())
    )))
}

fn hash_node(path: &Path, relative: &str, context: &mut digest::Context) -> Result<(), String> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| format!("inspect {}: {error}", path.display()))?;
    if metadata.file_type().is_symlink() {
        context.update(b"l");
        hash_field(context, relative);
        let target = fs::read_link(path)
            .map_err(|error| format!("read link {}: {error}", path.display()))?;
        hash_field(context, &target.to_string_lossy());
        return Ok(());
    }
    if metadata.is_dir() {
        context.update(b"d");
        hash_field(context, relative);
        let mut entries = fs::read_dir(path)
            .map_err(|error| format!("read {}: {error}", path.display()))?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|error| format!("read {}: {error}", path.display()))?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            let child = if relative.is_empty() {
                name
            } else {
                format!("{relative}/{name}")
            };
            hash_node(&entry.path(), &child, context)?;
        }
        return Ok(());
    }
    if metadata.is_file() {
        context.update(b"f");
        hash_field(context, relative);
        let mut file =
            fs::File::open(path).map_err(|error| format!("read {}: {error}", path.display()))?;
        let mut buffer = [0u8; 64 * 1024];
        loop {
            let read = file
                .read(&mut buffer)
                .map_err(|error| format!("read {}: {error}", path.display()))?;
            if read == 0 {
                break;
            }
            context.update(&buffer[..read]);
        }
        return Ok(());
    }
    context.update(b"o");
    hash_field(context, relative);
    Ok(())
}

fn hash_field(context: &mut digest::Context, value: &str) {
    context.update(&(value.len() as u64).to_le_bytes());
    context.update(value.as_bytes());
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

pub(super) fn write_transaction(
    data_dir: &Path,
    transaction: &ImportTransaction,
) -> Result<(), String> {
    fs::create_dir_all(data_dir)
        .map_err(|error| format!("create {}: {error}", data_dir.display()))?;
    let path = transaction_path(data_dir);
    let encoded = serde_json::to_vec_pretty(transaction)
        .map_err(|error| format!("serialize import transaction: {error}"))?;
    let temp = data_dir.join(format!(
        ".plugin-import-txn-{}-{}.tmp",
        std::process::id(),
        nanos()
    ));
    let written = (|| -> Result<(), String> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|error| format!("create {}: {error}", temp.display()))?;
        file.write_all(&encoded)
            .map_err(|error| format!("write {}: {error}", temp.display()))?;
        file.sync_all()
            .map_err(|error| format!("sync {}: {error}", temp.display()))?;
        fs::rename(&temp, &path).map_err(|error| format!("replace {}: {error}", path.display()))
    })();
    if let Err(error) = written {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    Ok(())
}

pub(super) fn mark_transaction_committed(
    data_dir: &Path,
    transaction: &mut ImportTransaction,
) -> Result<(), String> {
    transaction.phase = TransactionPhase::Committed;
    write_transaction(data_dir, transaction)
}

/// Apply every staged move in journal order. On error the journal remains
/// `prepared`, so the caller's recovery restores whatever moved.
pub(super) fn commit_entries(entries: &[TransactionEntry]) -> Result<(), String> {
    for entry in entries {
        let final_path = &entry.final_path;
        if entry.had_backup {
            if !path_present(final_path)? {
                return Err(format!(
                    "{} disappeared after preflight; refusing to install over it",
                    final_path.display()
                ));
            }
            move_path(final_path, &entry.backup_path)?;
        } else if path_present(final_path)? {
            return Err(format!(
                "{} appeared after preflight; refusing to overwrite it",
                final_path.display()
            ));
        }
        if let Some(staged) = &entry.staged_path {
            if !path_present(staged)? {
                return Err(format!(
                    "staged asset {} is missing at commit time",
                    staged.display()
                ));
            }
            move_path(staged, final_path)?;
        }
    }
    Ok(())
}

/// Collect the MCP `before`/`after` values for every server name this commit
/// can touch. Unrelated servers are not recorded and are never overwritten by
/// rollback.
pub(super) fn prepare_mcp_changes(
    root: &Value,
    names: &BTreeSet<String>,
    after_servers: &[Value],
) -> Vec<McpChange> {
    let mut changes = Vec::new();
    for name in names {
        let current = mcp_name_values(Some(root), name);
        let after: Vec<Value> = after_servers
            .iter()
            .filter(|server| server_name(server) == name)
            .cloned()
            .collect();
        if current.is_empty() && after.is_empty() {
            continue;
        }
        let before_index = root
            .get("mcp")
            .and_then(|mcp| mcp.get("servers"))
            .and_then(Value::as_array)
            .and_then(|servers| {
                servers
                    .iter()
                    .position(|server| server_name(server) == name)
            });
        changes.push(McpChange {
            name: name.clone(),
            before: current,
            before_index,
            after,
        });
    }
    changes
}

pub(super) fn mcp_name_values(root: Option<&Value>, name: &str) -> Vec<Value> {
    root.and_then(|root| root.get("mcp"))
        .and_then(|mcp| mcp.get("servers"))
        .and_then(Value::as_array)
        .map(|servers| {
            servers
                .iter()
                .filter(|server| server_name(server) == name)
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

fn server_name(server: &Value) -> &str {
    server.get("name").and_then(Value::as_str).unwrap_or("")
}

/// Recover an unfinished import before planning the next one. Called under the
/// import lock. A clean result removes the journal; conflicts or I/O failures
/// keep the journal and fail with the preserved paths.
pub(super) fn recover_pending_import(data_dir: &Path) -> Result<(), String> {
    let path = transaction_path(data_dir);
    let raw = match fs::read(&path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("read {}: {error}", path.display())),
    };
    let transaction: ImportTransaction = serde_json::from_slice(&raw).map_err(|error| {
        format!(
            "parse {}: {error}; refusing to modify import files until the transaction journal is repaired or removed",
            path.display()
        )
    })?;
    if transaction.version != TRANSACTION_VERSION {
        return Err(format!(
            "{} has unsupported import transaction version {}; refusing to recover it automatically",
            path.display(),
            transaction.version
        ));
    }
    let errors = match transaction.phase {
        TransactionPhase::Prepared => rollback_prepared(&transaction),
        TransactionPhase::Committed => cleanup_committed(&transaction),
    };
    if errors.is_empty() {
        remove_journal(&path)?;
        return Ok(());
    }
    Err(format!(
        "recovery of interrupted plugin import {:?} is incomplete (journal kept at {}): {}",
        transaction.plugin,
        path.display(),
        errors.join("; ")
    ))
}

fn remove_journal(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("remove {}: {error}", path.display())),
    }
}

fn cleanup_committed(transaction: &ImportTransaction) -> Vec<String> {
    let mut errors = Vec::new();
    for entry in &transaction.entries {
        for (label, path) in [
            ("backup", Some(&entry.backup_path)),
            ("staged", entry.staged_path.as_ref()),
        ] {
            let Some(path) = path else { continue };
            if let Err(error) = remove_any(path) {
                errors.push(format!("remove {label} {}: {error}", path.display()));
            }
        }
    }
    errors
}

fn rollback_prepared(transaction: &ImportTransaction) -> Vec<String> {
    let mut errors = Vec::new();
    for entry in transaction.entries.iter().rev() {
        match rollback_entry(entry) {
            Ok(conflicts) => errors.extend(conflicts),
            Err(error) => errors.push(error),
        }
    }
    if let Some(config) = &transaction.config {
        errors.extend(rollback_config(config));
    }
    errors
}

fn rollback_entry(entry: &TransactionEntry) -> Result<Vec<String>, String> {
    let mut conflicts = Vec::new();
    let final_fp = fingerprint_path(&entry.final_path)?;
    let backup_exists = path_present(&entry.backup_path)?;

    if entry.had_backup {
        if backup_exists {
            if entry.old_fingerprint.is_some() && final_fp == entry.old_fingerprint {
                // The old asset is already back in place; a duplicate backup
                // may remain if an earlier recovery stopped after restoring.
                remove_any(&entry.backup_path).map_err(|error| {
                    format!(
                        "remove duplicate backup {}: {error}",
                        entry.backup_path.display()
                    )
                })?;
            } else if final_fp.is_some() && final_fp == entry.new_fingerprint {
                remove_any(&entry.final_path)
                    .map_err(|error| format!("remove {}: {error}", entry.final_path.display()))?;
                move_path(&entry.backup_path, &entry.final_path)?;
            } else if final_fp.is_none() {
                move_path(&entry.backup_path, &entry.final_path)?;
            } else {
                conflicts.push(format!(
                    "preserved user-modified {}; the previous version remains at {}",
                    entry.final_path.display(),
                    entry.backup_path.display()
                ));
            }
        } else {
            match final_fp.as_deref() {
                Some(fp) if entry.old_fingerprint.as_deref() == Some(fp) => {}
                Some(fp) if entry.new_fingerprint.as_deref() == Some(fp) => {
                    conflicts.push(format!(
                        "cannot restore previous version of {}: backup {} is missing; left the new version in place",
                        entry.final_path.display(),
                        entry.backup_path.display()
                    ));
                }
                Some(_) => {
                    // The old asset was never moved or the user changed it
                    // after the interruption; keep that user state.
                }
                None => conflicts.push(format!(
                    "cannot restore {}: both the target and its backup {} are missing",
                    entry.final_path.display(),
                    entry.backup_path.display()
                )),
            }
        }
    } else if let Some(fp) = final_fp.as_deref() {
        if entry.new_fingerprint.as_deref() == Some(fp) {
            remove_any(&entry.final_path)
                .map_err(|error| format!("remove {}: {error}", entry.final_path.display()))?;
        }
        // Otherwise a user created or changed this path while the import was
        // interrupted; preserve it instead of deleting user data.
    }

    if let Some(staged) = &entry.staged_path {
        remove_any(staged)
            .map_err(|error| format!("remove staged {}: {error}", staged.display()))?;
    }
    Ok(conflicts)
}

fn rollback_config(config: &TransactionConfig) -> Vec<String> {
    let mut errors = Vec::new();
    let mut locked = match configio::lock_root_at(&config.path) {
        Ok(locked) => locked,
        Err(error) => {
            return vec![format!(
                "lock {} for rollback: {error}",
                config.path.display()
            )]
        }
    };
    let mut changed = false;
    {
        let servers = match servers_array(locked.root_mut()) {
            Ok(servers) => servers,
            Err(error) => {
                return vec![format!(
                    "cannot rollback MCP servers in {}: {error}",
                    config.path.display()
                )];
            }
        };
        for change in &config.servers {
            let current: Vec<Value> = servers
                .iter()
                .filter(|server| server_name(server) == change.name)
                .cloned()
                .collect();
            if current == change.before {
                continue;
            }
            if current == change.after {
                servers.retain(|server| server_name(server) != change.name);
                if !change.before.is_empty() {
                    let start = change
                        .before_index
                        .unwrap_or(servers.len())
                        .min(servers.len());
                    for (offset, value) in change.before.iter().enumerate() {
                        servers.insert(start + offset, value.clone());
                    }
                }
                changed = true;
            } else {
                errors.push(format!(
                    "MCP server {:?} in {} was modified after the interrupted import; kept the newer value",
                    change.name,
                    config.path.display()
                ));
            }
        }
    }
    if changed {
        if let Err(error) = locked.commit() {
            errors.push(format!(
                "write {} while rolling back MCP servers: {error}",
                config.path.display()
            ));
        }
    }
    errors
}

fn path_present(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("inspect {}: {error}", path.display())),
    }
}

fn remove_any(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.is_dir() {
                fs::remove_dir_all(path)
            } else {
                fs::remove_file(path)
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0)
}
