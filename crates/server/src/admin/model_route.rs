//! `GET /api/providers/models`: the models this workspace has actually seen.
//!
//! This is deliberately not a "models the upstream offers" endpoint. Nothing in
//! this build can list an arbitrary provider's catalogue without a network call
//! and a credential, and a hard-coded list would go stale silently. What the
//! logs can prove is which model ids ran here, so that is what this answers.
//! The settings panel renders the live upstream catalogue instead; this route
//! remains for clients that only need the local session history.

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;

/// How many session files one scan will open. A workspace with more than this
/// still answers, and says so, rather than reading for minutes.
const MAX_SESSIONS: usize = 500;
/// The head of a log is enough: `session/start` is the first record.
const MAX_HEAD_LINES: usize = 20;

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ModelUse {
    pub model: String,
    /// How many session logs named this model in `session/start`.
    pub sessions: u64,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ModelsReport {
    /// The model the running process was configured with, when the caller knows.
    pub configured: String,
    /// Most-used first, then byte order.
    pub models: Vec<ModelUse>,
    /// Session logs opened.
    pub scanned: u64,
    /// Logs whose head could not be read; they are not "no model".
    pub unreadable: u64,
    /// True when the scan stopped at the cap.
    pub truncated: bool,
    pub note: String,
}

/// Read `session/start.model` from the head of every session log.
pub fn observed(data_dir: &Path, configured: &str) -> ModelsReport {
    let dir = data_dir.join("sessions");
    let mut files: Vec<PathBuf> = match fs::read_dir(&dir) {
        Ok(entries) => entries
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
            .collect(),
        Err(_) => {
            return ModelsReport {
                configured: configured.to_string(),
                note: "没有会话目录，工作区还没有跑过模型。".to_string(),
                ..ModelsReport::default()
            }
        }
    };
    files.sort();
    let total = files.len();
    let truncated = total > MAX_SESSIONS;
    if truncated {
        files.truncate(MAX_SESSIONS);
    }
    let mut counts: std::collections::BTreeMap<String, u64> = std::collections::BTreeMap::new();
    let mut scanned = 0u64;
    let mut unreadable = 0u64;
    for path in files {
        scanned += 1;
        match model_in_head(&path) {
            Ok(Some(model)) if !model.trim().is_empty() => {
                *counts.entry(model).or_insert(0) += 1;
            }
            Ok(_) => {}
            Err(_) => unreadable += 1,
        }
    }
    let mut models: Vec<ModelUse> = counts
        .into_iter()
        .map(|(model, sessions)| ModelUse { model, sessions })
        .collect();
    models.sort_by(|left, right| {
        right
            .sessions
            .cmp(&left.sessions)
            .then_with(|| left.model.cmp(&right.model))
    });
    ModelsReport {
        configured: configured.to_string(),
        models,
        scanned,
        unreadable,
        truncated,
        note: "这些是会话日志里出现过的模型 id，不是上游目录；未联网查询供应商可用模型。"
            .to_string(),
    }
}

fn model_in_head(path: &Path) -> Result<Option<String>, std::io::Error> {
    let file = fs::File::open(path)?;
    let reader = BufReader::new(file);
    for line in reader.lines().take(MAX_HEAD_LINES) {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let event: Value = match serde_json::from_str(&line) {
            Ok(value) => value,
            // A torn first line is the store's repair problem, not this report's;
            // the next file can still answer.
            Err(_) => continue,
        };
        if event.get("type").and_then(Value::as_str) == Some("session/start") {
            return Ok(event
                .get("payload")
                .and_then(|payload| payload.get("model"))
                .and_then(Value::as_str)
                .map(str::to_string));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "haijiawe-models-{name}-{}-{}",
            std::process::id(),
            haijiawe_core::new_id().unwrap_or_default()
        ));
        fs::create_dir_all(dir.join("sessions")).expect("create");
        dir
    }

    #[test]
    fn counts_models_from_session_heads_and_skips_noise() {
        let dir = scratch("counts");
        fs::write(
            dir.join("sessions").join("a.jsonl"),
            "{\"type\":\"session/start\",\"payload\":{\"model\":\"m1\"}}\n",
        )
        .expect("write");
        fs::write(
            dir.join("sessions").join("b.jsonl"),
            "{\"type\":\"session/start\",\"payload\":{\"model\":\"m1\"}}\n",
        )
        .expect("write");
        fs::write(dir.join("sessions").join("c.jsonl"), "not json\n").expect("write");
        let report = observed(&dir, "current");
        assert_eq!(report.configured, "current");
        assert_eq!(report.scanned, 3);
        assert_eq!(
            report.unreadable, 0,
            "unparseable head is skipped, not unreadable"
        );
        assert_eq!(
            report.models,
            vec![ModelUse {
                model: "m1".to_string(),
                sessions: 2
            }]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_sessions_is_an_empty_report_not_an_error() {
        let dir = scratch("empty");
        let report = observed(&dir, "");
        assert!(report.models.is_empty());
        assert_eq!(report.scanned, 0);
        let _ = fs::remove_dir_all(&dir);
    }
}
