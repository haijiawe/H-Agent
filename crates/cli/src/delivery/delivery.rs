//! Recording the last verify and pull-request report for the browser.
//!
//! `haijiawe verify --session` and `haijiawe pr` call this after they have built a
//! report. The file is a cache, not a second truth: the command's stdout and
//! exit code remain authoritative, and a failed cache write is a warning rather
//! than a changed verdict.
//!
//! The layout is `<dataDir>/reports/sessions/<id>/<kind>.json`, deliberately
//! outside `sessions/` so no reader that walks logs can mistake a report for
//! one. The wrapper carries a version and a timestamp; the report keeps its own
//! shape under `report`.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

/// The only wrapper version this build writes.
const VERSION: u64 = 1;
/// A report is a cache; one bigger than this is not written.
const MAX_REPORT_BYTES: usize = 4 << 20;

/// Resolve the data directory the same way the rest of the CLI does: an
/// explicit flag wins, then `config.json`, then the h home.
pub fn data_dir(raw: &str, configured: &str) -> Result<PathBuf, String> {
    if !raw.trim().is_empty() {
        return Ok(PathBuf::from(raw.trim()));
    }
    if !configured.trim().is_empty() {
        return Ok(PathBuf::from(configured.trim()));
    }
    crate::default_data_dir().map_err(|error| error.message().to_string())
}

/// Write one report. `kind` is `verify` or `pr`; both are plain segments, never
/// caller text, so the only untrusted part of the path is `session`.
pub fn record(
    data_dir: &Path,
    session: &str,
    kind: &str,
    report: &impl Serialize,
) -> Result<PathBuf, String> {
    if !valid_session_id(session) {
        return Err(format!("invalid session id {session:?}"));
    }
    if kind != "verify" && kind != "pr" {
        return Err(format!("invalid report kind {kind:?}"));
    }
    let value = serde_json::json!({
        "version": VERSION,
        "recordedAt": now_millis(),
        "report": report,
    });
    let text = serde_json::to_string(&value)
        .map_err(|error| format!("report could not be encoded: {error}"))?;
    if text.len() > MAX_REPORT_BYTES {
        return Err(format!(
            "report is {} bytes; the limit is {MAX_REPORT_BYTES}",
            text.len()
        ));
    }
    let dir = data_dir.join("reports").join("sessions").join(session);
    fs::create_dir_all(&dir)
        .map_err(|error| format!("report directory {}: {error}", dir.display()))?;
    let target = dir.join(format!("{kind}.json"));
    let temp = dir.join(format!(".{kind}-{}.tmp", std::process::id()));
    fs::write(&temp, text).map_err(|error| format!("report {}: {error}", temp.display()))?;
    // Windows refuses a rename over an existing file. The gap between remove
    // and rename is why the reader treats a malformed report as an error rather
    // than an empty panel: a refresh is the cure, not a silent "not run".
    if let Err(error) = fs::rename(&temp, &target) {
        if error.kind() == std::io::ErrorKind::AlreadyExists {
            fs::remove_file(&target)
                .map_err(|error| format!("report {}: {error}", target.display()))?;
            fs::rename(&temp, &target)
                .map_err(|error| format!("report {}: {error}", target.display()))?;
        } else {
            let _ = fs::remove_file(&temp);
            return Err(format!("report {}: {error}", target.display()));
        }
    }
    Ok(target)
}

fn valid_session_id(id: &str) -> bool {
    if id.is_empty() || id.len() > 128 || id.starts_with('.') {
        return false;
    }
    if id.contains('/') || id.contains('\\') || id.contains(':') {
        return false;
    }
    id.chars()
        .all(|character| character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '.'))
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);

    struct Temp(PathBuf);

    impl Temp {
        fn new() -> Self {
            // Two tests in this module run in parallel; a millisecond stamp is
            // not unique enough and a shared directory made one Drop delete the
            // other test's live directory on Windows.
            let path = std::env::temp_dir().join(format!(
                "haijiawe-delivery-write-{}-{}",
                std::process::id(),
                NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).expect("temp");
            Self(path)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_report_is_wrapped_with_a_version_and_a_time() {
        let temp = Temp::new();
        let path =
            record(&temp.0, "sess", "verify", &serde_json::json!({"passed": 1})).expect("record");
        let value: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(path).expect("read")).expect("json");
        assert_eq!(value["version"], 1);
        assert!(value["recordedAt"].as_i64().unwrap_or(0) > 0);
        assert_eq!(value["report"]["passed"], 1);
    }

    #[test]
    fn a_second_write_replaces_the_first() {
        let temp = Temp::new();
        let first =
            record(&temp.0, "sess", "pr", &serde_json::json!({"title":"a"})).expect("first");
        let second =
            record(&temp.0, "sess", "pr", &serde_json::json!({"title":"b"})).expect("second");
        assert_eq!(first, second);
        let value: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(second).expect("read")).expect("json");
        assert_eq!(value["report"]["title"], "b");
    }

    #[test]
    fn a_path_like_session_id_is_refused() {
        let temp = Temp::new();
        assert!(record(&temp.0, "../escape", "verify", &serde_json::json!({})).is_err());
    }
}
