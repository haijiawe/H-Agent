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

use std::fs;
use std::io::Write;
use std::path::Path;

use haijiawe_core::event::FORMAT_VERSION;
use haijiawe_core::{Error, ErrorKind, Result};
use serde_json::Value;

use super::store::{Options, Store};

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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationReport {
    pub changed: bool,
    pub from: u64,
    pub to: u64,
    pub records: usize,
}

/// Rewrite a log file to the current envelope if every record is a known older
/// version. Nothing is modified when any record is newer or malformed; the
/// returned error is the same `UnsupportedVersion` the reader would produce.
pub fn migrate_file(path: impl AsRef<Path>) -> Result<MigrationReport> {
    let path = path.as_ref();
    let text = fs::read_to_string(path)?;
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

    if changed {
        let tmp = path.with_extension("jsonl.migrate.tmp");
        {
            let mut file = fs::File::create(&tmp)?;
            file.write_all(out.as_bytes())?;
            file.sync_all()?;
        }
        fs::rename(&tmp, path)?;
    }

    Ok(MigrationReport {
        changed,
        from: min_version,
        to: if changed {
            FORMAT_VERSION as u64
        } else {
            max_version
        },
        records,
    })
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
        let dir =
            std::env::temp_dir().join(format!("haijiawe-migrate-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch");
        dir
    }

    #[test]
    fn v0_records_are_rewritten_to_current_and_open() {
        let dir = scratch("v0");
        let path = dir.join("session.jsonl");
        fs::write(
            &path,
            concat!(
                r#"{"v":0,"seq":1,"id":"e1","ts":1,"session":"s","type":"session/start","payload":{"workspace":"/w","model":"m"}}"#,
                "\n",
                r#"{"v":0,"seq":2,"id":"e2","ts":2,"session":"s","type":"turn/start","payload":{"turn":1}}"#,
                "\n",
            ),
        )
        .expect("write v0");

        let report = migrate_file(&path).expect("migrate");
        assert!(report.changed);
        assert_eq!(report.from, 0);
        assert_eq!(report.to, 1);
        assert_eq!(report.records, 2);
        let store = Store::open(&path, Options::default()).expect("open migrated");
        assert_eq!(store.last_seq(), 2);
        let values = super::super::store::read_values_after(&path, 0, 10).expect("read");
        assert_eq!(values.len(), 2);

        // Second call is a no-op.
        let again = migrate_file(&path).expect("second migrate");
        assert!(!again.changed);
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
