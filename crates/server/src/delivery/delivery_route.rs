//! The last verification and pull-request report for one session.
//!
//! `haijiawe verify --session` and `haijiawe pr` write a small wrapper under
//! `<dataDir>/reports/sessions/<id>/<kind>.json`. This module reads that
//! wrapper for the browser; it never runs a command, opens a session log for
//! writing, or talks to GitHub. The report is a cache of a CLI run, not a
//! second source of truth: deleting it only makes the panel say "not recorded".
//!
//! Three rules follow from that and are the whole point of the module:
//!
//! * A missing file is `None`, not an empty report. "I never ran it" and "it
//!   ran and produced nothing" are different answers.
//! * A file this build cannot read is an error, never an empty panel. The
//!   schema has a version; a newer one is refused rather than guessed at.
//! * A session id is one path segment. The caller checks it before this module
//!   builds a path, and this module checks it again so a future caller cannot
//!   forget.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;

use crate::server::valid_session_id;

/// The only wrapper version this build understands.
const VERSION: u64 = 1;
/// A report is a cache; one bigger than this is not a report worth reading.
const MAX_REPORT_BYTES: u64 = 4 << 20;
/// The directory under the data dir. Kept out of `sessions/` so a report can
/// never be mistaken for a log by a reader that walks that directory.
const REPORTS: &str = "reports";
const SESSIONS: &str = "sessions";
const VERIFY: &str = "verify.json";
const PR: &str = "pr.json";

/// `GET /api/sessions/{id}/delivery`.
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub session: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verify: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<Value>,
}

/// Why a report could not be read. Missing is not in this enum: a cache that
/// was never written is a normal `None`.
#[derive(Debug)]
pub struct Unreadable(pub String);

/// Read the recorded verify and pull-request reports for `session`.
pub fn read(data_dir: &Path, session: &str) -> Result<Report, Unreadable> {
    if !valid_session_id(session) {
        return Err(Unreadable("invalid session id".to_string()));
    }
    let dir = data_dir.join(REPORTS).join(SESSIONS).join(session);
    Ok(Report {
        session: session.to_string(),
        verify: read_one(&dir.join(VERIFY), "verify")?,
        pull_request: read_one(&dir.join(PR), "pull request")?,
    })
}

// A session id is one path segment: the same rule the server applies before
// it opens `<dataDir>/sessions/<id>.jsonl`. The implementation lives in
// `server.rs` so delivery, usage and the HTTP routes cannot drift apart.

fn read_one(path: &PathBuf, label: &str) -> Result<Option<Value>, Unreadable> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(Unreadable(format!(
                "{label} report {}: {error}",
                path.display()
            )))
        }
    };
    if !metadata.is_file() {
        return Err(Unreadable(format!(
            "{label} report {} is not a file",
            path.display()
        )));
    }
    if metadata.len() > MAX_REPORT_BYTES {
        return Err(Unreadable(format!(
            "{label} report {} is {} bytes; the limit is {MAX_REPORT_BYTES}",
            path.display(),
            metadata.len()
        )));
    }
    let text = fs::read_to_string(path)
        .map_err(|error| Unreadable(format!("{label} report {}: {error}", path.display())))?;
    let value: Value = serde_json::from_str(&text)
        .map_err(|error| Unreadable(format!("{label} report is not JSON: {error}")))?;
    let object = value
        .as_object()
        .ok_or_else(|| Unreadable(format!("{label} report is not a JSON object")))?;
    match object.get("version").and_then(Value::as_u64) {
        Some(VERSION) => {}
        Some(other) => {
            return Err(Unreadable(format!(
                "{label} report is v{other}; this build reads v{VERSION}"
            )))
        }
        None => {
            return Err(Unreadable(format!(
                "{label} report has no version; this build reads v{VERSION}"
            )))
        }
    }
    let recorded = object
        .get("recordedAt")
        .and_then(Value::as_i64)
        .filter(|value| *value > 0)
        .ok_or_else(|| Unreadable(format!("{label} report has no recordedAt")))?;
    let report = object
        .get("report")
        .and_then(Value::as_object)
        .ok_or_else(|| Unreadable(format!("{label} report has no report object")))?;
    let mut out = report.clone();
    out.insert("recordedAt".to_string(), Value::from(recorded));
    if label == "verify" {
        require_number(&out, "passed", "verify")?;
        require_number(&out, "total", "verify")?;
        require_array(&out, "commands", "verify")?;
    } else {
        require_string(&out, "title", "pull request")?;
        require_string(&out, "markdown", "pull request")?;
        if !out
            .get("git")
            .is_some_and(|value| value.is_object() || value.is_null())
        {
            return Err(Unreadable(
                "pull request report has no git object".to_string(),
            ));
        }
    }
    Ok(Some(Value::Object(out)))
}

fn require_number(
    object: &serde_json::Map<String, Value>,
    key: &str,
    label: &str,
) -> Result<(), Unreadable> {
    if object.get(key).is_some_and(Value::is_number) {
        Ok(())
    } else {
        Err(Unreadable(format!(
            "{label} report is missing the {key} field"
        )))
    }
}

fn require_string(
    object: &serde_json::Map<String, Value>,
    key: &str,
    label: &str,
) -> Result<(), Unreadable> {
    if object.get(key).is_some_and(Value::is_string) {
        Ok(())
    } else {
        Err(Unreadable(format!(
            "{label} report is missing the {key} field"
        )))
    }
}

fn require_array(
    object: &serde_json::Map<String, Value>,
    key: &str,
    label: &str,
) -> Result<(), Unreadable> {
    if object.get(key).is_some_and(Value::is_array) {
        Ok(())
    } else {
        Err(Unreadable(format!(
            "{label} report is missing the {key} array"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct Temp(PathBuf);

    impl Temp {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "haijiawe-delivery-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).expect("temp");
            Self(path)
        }
        fn write(&self, session: &str, file: &str, body: &str) {
            let dir = self.0.join(REPORTS).join(SESSIONS).join(session);
            fs::create_dir_all(&dir).expect("reports");
            fs::write(dir.join(file), body).expect("report");
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn verify_wrapper(body: &Value) -> String {
        serde_json::json!({"version":1,"recordedAt":1700000000000_i64,"report":body}).to_string()
    }

    #[test]
    fn a_missing_report_is_none_not_an_error() {
        let temp = Temp::new();
        let report = read(&temp.0, "sess").expect("read");
        assert!(report.verify.is_none());
        assert!(report.pull_request.is_none());
    }

    #[test]
    fn a_recorded_verify_report_is_unwrapped_and_stamped() {
        let temp = Temp::new();
        temp.write(
            "sess",
            VERIFY,
            &verify_wrapper(&serde_json::json!({
                "workspace": "/w",
                "passed": 2,
                "total": 3,
                "commands": [{"kind":"test","status":"pass"}]
            })),
        );
        let report = read(&temp.0, "sess").expect("read");
        let verify = report.verify.expect("verify");
        assert_eq!(verify["passed"], 2);
        assert_eq!(verify["recordedAt"], 1_700_000_000_000_i64);
    }

    #[test]
    fn a_newer_version_is_refused_instead_of_guessed() {
        let temp = Temp::new();
        temp.write(
            "sess",
            VERIFY,
            r#"{"version":2,"recordedAt":1,"report":{}}"#,
        );
        let error = read(&temp.0, "sess").expect_err("must refuse");
        assert!(error.0.contains("v2"), "{}", error.0);
    }

    #[test]
    fn a_malformed_report_is_an_error_not_an_empty_panel() {
        let temp = Temp::new();
        temp.write("sess", PR, r#"{"version":1,"recordedAt":1,"report":{}}"#);
        let error = read(&temp.0, "sess").expect_err("must refuse");
        assert!(error.0.contains("title"), "{}", error.0);
    }

    #[test]
    fn a_path_like_session_id_is_refused() {
        let temp = Temp::new();
        assert!(read(&temp.0, "../escape").is_err());
    }
}
