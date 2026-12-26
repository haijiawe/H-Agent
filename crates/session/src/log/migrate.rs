//! Explicit upgrade chain for session logs.
//!
//! The reader rule is still fail-closed: an unknown future version is never
//! interpreted. An older **known** version is upgraded by rewriting the file
//! atomically to the current envelope before [`Store::open`] reads it; the
//! ordinary `Store::open` path stays strict, so a caller that did not ask for a
//! migration still gets `UnsupportedVersion` for anything but the current
//! format.
//!
//! There is one legacy step today: `v0` is the unversioned prototype envelope,
//! structurally identical to v1 except for the `v` member. Keeping the step in
//! this table means a future v2 adds one entry (`v1 -> v2`) and one test rather
//! than branching inside the reader.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use h_agent_core::event::FORMAT_VERSION;
use h_agent_core::{Error, ErrorKind, Result};
use serde_json::Value;

use super::store::{self, Options, Store};

/// One forward-only migration step.
pub struct Migration {
    pub from: u64,
    pub to: u64,
    pub apply: fn(&mut Value) -> Result<()>,
}

const fn step() -> Migration {
    Migration {
        from: 0,
        to: 1,
        apply: v0_to_v1,
    }
}

fn v0_to_v1(value: &mut Value) -> Result<()> {
    let Some(object) = value.as_object_mut() else {
        return Err(Error::new(
            ErrorKind::Invalid,
            "migrate: a session record must be a JSON object",
        ));
    };
    // v0 used the same envelope; only the version marker changed. The record is
    // validated by the normal reader after this rewrite, so a malformed v0 row
    // still fails instead of being silently repaired.
    object.insert("v".to_string(), Value::from(FORMAT_VERSION));
    Ok(())
}

pub const MIGRATIONS: &[Migration] = &[step()];

/// Upgrade one decoded record to the current version. Unknown future versions
/// and records without a version are refused.
pub fn migrate_value(mut value: Value) -> Result<Value> {
    let version = value.get("v").and_then(Value::as_u64).ok_or_else(|| {
        Error::new(
            ErrorKind::UnsupportedVersion,
            "migrate: record has no `v` version marker",
        )
    })?;
    if version > FORMAT_VERSION as u64 {
        return Err(Error::new(
            ErrorKind::UnsupportedVersion,
            format!(
                "migrate: record is v{version}, newer than this build's v{FORMAT_VERSION}; refusing to touch it"
            ),
        ));
    }
    loop {
        let current = value.get("v").and_then(Value::as_u64).unwrap_or(version);
        if current == FORMAT_VERSION as u64 {
            break;
        }
        if current > FORMAT_VERSION as u64 {
            return Err(Error::new(
                ErrorKind::UnsupportedVersion,
                format!("migrate: no migration step from v{current}"),
            ));
        }
        let Some(step) = MIGRATIONS
            .iter()
            .find(|step| step.from == current && step.to > step.from)
        else {
            return Err(Error::new(
                ErrorKind::UnsupportedVersion,
                format!("migrate: no migration step from v{current}"),
            ));
        };
        (step.apply)(&mut value)?;
    }
    Ok(value)
}

/// What one [`migrate_file`] call did.
///
/// `backup` is the byte-for-byte copy of the pre-migration file saved beside it
/// (for example `session.jsonl.v0.bak`) when the file was rewritten. A no-op
/// call leaves `backup` as `None` and does not create a copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationReport {
    pub changed: bool,
    pub from: u64,
    pub to: u64,
    pub records: usize,
    pub backup: Option<PathBuf>,
}

struct Plan {
    out: String,
    changed: bool,
    from: u64,
    to: u64,
    records: usize,
    min_version: u64,
}

/// Rewrite a log file to the current envelope if every record is a known older
/// version.
///
/// Safety contract:
///
/// - The whole output is built and validated in memory first; malformed or
///   newer records return an error before anything is written.
/// - The migration takes the same exclusive sidecar lock as a live [`Store`]
///   and refuses with `Conflict` while a writer holds it.
/// - The rewritten bytes are written to a sibling temporary file, synced, read
///   back, compared byte for byte and validated as a current-version log before
///   anything is switched.
/// - The untouched original is preserved as a sibling `*.v<from>.bak` copy
///   (with a numeric suffix if an earlier backup already holds different
///   bytes). Existing backups are never overwritten.
/// - Immediately before the atomic rename, the source file is re-read and
///   compared with the bytes the plan was built from. If it changed, the
///   migration refuses with `Conflict` instead of overwriting newer writes.
pub fn migrate_file(path: impl AsRef<Path>) -> Result<MigrationReport> {
    migrate_file_with_hook(path.as_ref(), |_| {})
}

fn migrate_file_with_hook(
    path: &Path,
    before_switch: impl FnOnce(&Path),
) -> Result<MigrationReport> {
    let initial_bytes = fs::read(path)?;
    let initial_text = decode(path, &initial_bytes)?;
    let initial = plan(path, initial_text)?;
    if !initial.changed {
        return Ok(initial.into_report(None));
    }

    let _lock = store::try_lock_migration(path)?;

    // Re-read under the lock: the unlocked probe above may be stale, and
    // another migrator may have already finished the rewrite.
    let locked_bytes = fs::read(path)?;
    let locked_text = decode(path, &locked_bytes)?;
    let plan = plan(path, locked_text)?;
    if !plan.changed {
        return Ok(plan.into_report(None));
    }

    let tmp = sibling(path, ".migrate.tmp")?;
    if let Err(error) = write_migrated_copy(path, &tmp, &plan) {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }

    let backup = match save_backup(path, plan.min_version, &locked_bytes) {
        Ok(backup) => backup,
        Err(error) => {
            let _ = fs::remove_file(&tmp);
            return Err(error);
        }
    };

    before_switch(path);

    let current = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            let _ = fs::remove_file(&tmp);
            return Err(error.into());
        }
    };
    if current != locked_bytes {
        let _ = fs::remove_file(&tmp);
        return Err(Error::new(
            ErrorKind::Conflict,
            format!(
                "migrate: {} changed on disk while the migration was preparing; refusing to overwrite the newer contents",
                path.display()
            ),
        ));
    }

    if let Err(error) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(error.into());
    }
    sync_parent(path);
    Ok(plan.into_report(Some(backup)))
}

impl Plan {
    fn into_report(self, backup: Option<PathBuf>) -> MigrationReport {
        MigrationReport {
            changed: self.changed,
            from: self.from,
            to: self.to,
            records: self.records,
            backup,
        }
    }
}

fn plan(path: &Path, text: &str) -> Result<Plan> {
    let mut out = String::with_capacity(text.len() + text.len() / 16);
    let mut changed = false;
    let mut min_version = FORMAT_VERSION as u64;
    let mut max_version = 0u64;
    let mut records = 0usize;

    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut value: Value = serde_json::from_str(trimmed).map_err(|e| {
            Error::new(
                ErrorKind::Json,
                format!(
                    "migrate: {}:{}: invalid JSON: {e}",
                    path.display(),
                    index + 1
                ),
            )
        })?;
        let version = value.get("v").and_then(Value::as_u64).ok_or_else(|| {
            Error::new(
                ErrorKind::UnsupportedVersion,
                format!(
                    "migrate: {}:{}: record without a version; this build reads v{FORMAT_VERSION}",
                    path.display(),
                    index + 1
                ),
            )
        })?;
        min_version = min_version.min(version);
        max_version = max_version.max(version);
        records += 1;
        if version != FORMAT_VERSION as u64 {
            value = migrate_value(value)?;
            changed = true;
        }
        let encoded = serde_json::to_string(&value)?;
        out.push_str(&encoded);
        out.push('\n');
    }

    Ok(Plan {
        out,
        changed,
        from: min_version,
        to: if changed {
            FORMAT_VERSION as u64
        } else {
            max_version
        },
        records,
        min_version,
    })
}

fn decode<'a>(path: &Path, bytes: &'a [u8]) -> Result<&'a str> {
    std::str::from_utf8(bytes).map_err(|e| {
        Error::new(
            ErrorKind::Invalid,
            format!("migrate: {} is not valid UTF-8: {e}", path.display()),
        )
    })
}

fn write_migrated_copy(path: &Path, tmp: &Path, plan: &Plan) -> Result<()> {
    let mut file = fs::File::create(tmp)?;
    restrict_to_owner(&file);
    file.write_all(plan.out.as_bytes())?;
    file.sync_all()?;
    drop(file);

    let copied = fs::read(tmp)?;
    if copied != plan.out.as_bytes() {
        return Err(Error::new(
            ErrorKind::Io,
            format!(
                "migrate: temporary copy {} does not match the prepared bytes",
                tmp.display()
            ),
        ));
    }
    validate_migrated(path, &copied, plan.records)
}

/// Verify the rewritten bytes stand on their own as a current-version log: every
/// line parses as the current envelope and the whole log passes the same dense
/// sequence / unique id checks the strict reader uses.
fn validate_migrated(path: &Path, bytes: &[u8], records: usize) -> Result<()> {
    let text = decode(path, bytes)?;
    let events = h_agent_core::event::parse_log(text).map_err(|e| {
        Error::new(
            e.kind(),
            format!(
                "migrate: {}: rewritten log failed validation: {e}",
                path.display()
            ),
        )
    })?;
    if events.len() != records {
        return Err(Error::new(
            ErrorKind::Invalid,
            format!(
                "migrate: {}: rewritten log has {} records, expected {records}",
                path.display(),
                events.len()
            ),
        ));
    }
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let value: Value = serde_json::from_str(trimmed).map_err(|e| {
            Error::new(
                ErrorKind::Json,
                format!(
                    "migrate: {}:{}: rewritten line is not JSON: {e}",
                    path.display(),
                    index + 1
                ),
            )
        })?;
        if value.get("v").and_then(Value::as_u64) != Some(FORMAT_VERSION as u64) {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!(
                    "migrate: {}:{}: rewritten record is not v{FORMAT_VERSION}",
                    path.display(),
                    index + 1
                ),
            ));
        }
    }
    Ok(())
}

/// Keep a byte-for-byte copy of the original beside the log. An existing copy
/// with identical bytes is reused; one with different bytes is left alone and
/// the next numeric suffix is used, so earlier originals are never overwritten.
fn save_backup(path: &Path, from: u64, original: &[u8]) -> Result<PathBuf> {
    for index in 0..1000u32 {
        let suffix = if index == 0 {
            format!(".v{from}.bak")
        } else {
            format!(".v{from}.{index}.bak")
        };
        let backup = sibling(path, &suffix)?;
        match fs::read(&backup) {
            Ok(existing) if existing == original => return Ok(backup),
            Ok(_) => continue,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let mut file = match OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&backup)
                {
                    Ok(file) => file,
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(error) => return Err(error.into()),
                };
                restrict_to_owner(&file);
                if let Err(error) = file.write_all(original).and_then(|_| file.sync_all()) {
                    drop(file);
                    let _ = fs::remove_file(&backup);
                    return Err(error.into());
                }
                sync_parent(&backup);
                return Ok(backup);
            }
            Err(error) => return Err(error.into()),
        }
    }
    Err(Error::new(
        ErrorKind::Conflict,
        format!(
            "migrate: {} already has 1000 pre-migration backups; refusing to create another",
            path.display()
        ),
    ))
}

fn sibling(path: &Path, suffix: &str) -> Result<PathBuf> {
    let name = path.file_name().ok_or_else(|| {
        Error::new(
            ErrorKind::Invalid,
            format!("migrate: {} has no file name", path.display()),
        )
    })?;
    let mut name = name.to_os_string();
    name.push(suffix);
    Ok(path.with_file_name(name))
}

fn restrict_to_owner(file: &fs::File) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = file.set_permissions(fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    {
        let _ = file;
    }
}

fn sync_parent(path: &Path) {
    #[cfg(unix)]
    {
        if let Some(parent) = path.parent() {
            if let Ok(dir) = fs::File::open(parent) {
                let _ = dir.sync_all();
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

/// Migrate `path` if needed, then open it through the strict reader.
pub fn open_migrated(path: impl AsRef<Path>, options: Options) -> Result<Store> {
    let _ = migrate_file(path.as_ref())?;
    Store::open(path, options)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("agent-migrate-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch");
        dir
    }

    #[test]
    fn v0_records_are_rewritten_to_current_and_open() {
        let dir = scratch("v0");
        let path = dir.join("session.jsonl");
        let original = concat!(
            r#"{"v":0,"seq":1,"id":"e1","ts":1,"session":"s","type":"session/start","payload":{"workspace":"/w","model":"m"}}"#,
            "\n",
            r#"{"v":0,"seq":2,"id":"e2","ts":2,"session":"s","type":"turn/start","payload":{"turn":1}}"#,
            "\n",
        );
        fs::write(&path, original).expect("write v0");

        let report = migrate_file(&path).expect("migrate");
        assert!(report.changed);
        assert_eq!(report.from, 0);
        assert_eq!(report.to, 1);
        assert_eq!(report.records, 2);
        let backup = report.backup.clone().expect("original backup");
        assert_eq!(backup, dir.join("session.jsonl.v0.bak"));
        assert_eq!(fs::read_to_string(&backup).expect("read backup"), original);
        assert!(!dir.join("session.jsonl.migrate.tmp").exists());
        let store = Store::open(&path, Options::default()).expect("open migrated");
        assert_eq!(store.last_seq(), 2);
        let values = super::super::store::read_values_after(&path, 0, 10).expect("read");
        assert_eq!(values.len(), 2);

        // Second call is a no-op and leaves the backup alone.
        let again = migrate_file(&path).expect("second migrate");
        assert!(!again.changed);
        assert_eq!(again.backup, None);
        assert_eq!(fs::read_to_string(&backup).expect("read backup"), original);
    }

    #[test]
    fn a_live_writer_blocks_migration_without_writing() {
        let dir = scratch("live-writer");
        let path = dir.join("session.jsonl");
        let original = concat!(
            r#"{"v":0,"seq":1,"id":"e1","ts":1,"session":"s","type":"session/start","payload":{}}"#,
            "\n",
        );
        fs::write(&path, original).expect("write");

        let guard = store::open_sidecar(&path).expect("sidecar");
        guard.try_lock().expect("hold writer lock");
        let error = migrate_file(&path).expect_err("must refuse while locked");
        assert_eq!(error.kind(), ErrorKind::Conflict);
        assert!(
            error.to_string().contains("live writer"),
            "unexpected error: {error}"
        );
        assert_eq!(fs::read_to_string(&path).expect("read"), original);
        assert!(!dir.join("session.jsonl.v0.bak").exists());
        assert!(!path.with_file_name("session.jsonl.migrate.tmp").exists());

        guard.unlock().expect("release");
        drop(guard);
        let report = migrate_file(&path).expect("migrate after unlock");
        assert!(report.changed);
        assert_eq!(report.to, 1);
    }

    #[test]
    fn migration_rechecks_the_source_before_switching() {
        let dir = scratch("recheck");
        let path = dir.join("session.jsonl");
        let original = concat!(
            r#"{"v":0,"seq":1,"id":"e1","ts":1,"session":"s","type":"session/start","payload":{"workspace":"/w","model":"m"}}"#,
            "\n",
        );
        fs::write(&path, original).expect("write");
        let newer = format!(
            "{original}{}\n",
            r#"{"v":1,"seq":2,"id":"e2","ts":2,"session":"s","type":"turn/start","payload":{"turn":1}}"#
        );

        let error = migrate_file_with_hook(&path, |target| {
            fs::write(target, &newer).expect("simulate a concurrent append");
        })
        .expect_err("must not overwrite newer bytes");
        assert_eq!(error.kind(), ErrorKind::Conflict);
        assert!(
            error.to_string().contains("changed on disk"),
            "unexpected error: {error}"
        );
        assert_eq!(fs::read_to_string(&path).expect("read"), newer);
        assert_eq!(
            fs::read_to_string(dir.join("session.jsonl.v0.bak")).expect("original backup"),
            original
        );
        assert!(!path.with_file_name("session.jsonl.migrate.tmp").exists());

        // Restarting the migration sees the newer file, preserves it in a
        // second backup instead of overwriting the first, and finishes cleanly.
        let report = migrate_file(&path).expect("retry");
        assert!(report.changed);
        assert_eq!(
            report.backup.as_deref(),
            Some(dir.join("session.jsonl.v0.1.bak").as_path())
        );
        assert_eq!(
            fs::read_to_string(dir.join("session.jsonl.v0.bak")).expect("first backup"),
            original
        );
        assert_eq!(
            fs::read_to_string(dir.join("session.jsonl.v0.1.bak")).expect("second backup"),
            newer
        );
        let store = Store::open(&path, Options::default()).expect("open migrated");
        assert_eq!(store.last_seq(), 2);
    }

    #[test]
    fn invalid_old_records_are_not_rewritten() {
        let dir = scratch("invalid");
        let path = dir.join("session.jsonl");
        let original = concat!(
            r#"{"v":0,"seq":1,"id":"e1","ts":1,"session":"s","type":"session/start","payload":{}}"#,
            "\n",
            r#"{"v":0,"seq":3,"id":"e2","ts":2,"session":"s","type":"turn/start","payload":{"turn":1}}"#,
            "\n",
        );
        fs::write(&path, original).expect("write");
        let error = migrate_file(&path).expect_err("gap must be refused");
        assert_eq!(error.kind(), ErrorKind::NotDense);
        assert!(
            error.to_string().contains("failed validation"),
            "unexpected error: {error}"
        );
        assert_eq!(fs::read_to_string(&path).expect("read"), original);
        assert!(!dir.join("session.jsonl.v0.bak").exists());
        assert!(!path.with_file_name("session.jsonl.migrate.tmp").exists());
    }

    #[test]
    fn a_future_version_is_refused_and_the_file_is_untouched() {
        let dir = scratch("future");
        let path = dir.join("session.jsonl");
        let original = concat!(
            r#"{"v":1,"seq":1,"id":"e1","ts":1,"session":"s","type":"session/start","payload":{}}"#,
            "\n",
            r#"{"v":2,"seq":2,"id":"e2","ts":2,"session":"s","type":"turn/start","payload":{"turn":1}}"#,
            "\n",
        );
        fs::write(&path, original).expect("write");
        let error = migrate_file(&path).expect_err("v2 must fail");
        assert_eq!(error.kind(), ErrorKind::UnsupportedVersion);
        assert_eq!(fs::read_to_string(&path).expect("read"), original);
    }

    #[test]
    fn missing_version_is_not_guessed() {
        let error = migrate_value(serde_json::json!({"seq": 1})).expect_err("no version");
        assert_eq!(error.kind(), ErrorKind::UnsupportedVersion);
    }

    #[test]
    fn open_migrated_runs_the_chain_before_the_strict_reader() {
        let dir = scratch("open");
        let path = dir.join("session.jsonl");
        fs::write(
            &path,
            r#"{"v":0,"seq":1,"id":"e1","ts":1,"session":"s","type":"session/start","payload":{}}"#,
        )
        .expect("write");
        let store = open_migrated(&path, Options::default()).expect("open migrated");
        assert_eq!(store.last_seq(), 1);
    }
}
