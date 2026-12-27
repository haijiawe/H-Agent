//! `GET /api/sessions/{id}/usage` and `GET /api/usage`: token and context
//! totals read off session logs.
//!
//! There is no price table in this build, so this module never invents money.
//! It reports what the provider actually wrote into `assistant/message` rows:
//! input, output, cache-read and cache-write tokens, the last message's context
//! footprint, and how many compactions the log recorded. A provider that does
//! not report usage leaves the totals at zero and `reportedMessages == 0`, which
//! the panel must show as "not reported", not as "free".
//!
//! A missing log is `NotFound`; an unreadable one is `Unreadable`. The route
//! never opens a store that would create the file it cannot find.
//!
//! The cross-session overview folds the newest [`SCAN_CAP`] logs the same way
//! and is bounded on purpose: a directory with more logs reports `truncated`
//! rather than walking an unbounded number of files inside one request.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;
use std::time::SystemTime;

use serde::Serialize;
use serde_json::Value;

use crate::server::valid_session_id;

/// One session's usage, as the log can prove it.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    pub session: String,
    /// `session/start.model`; empty when an imported log never wrote one.
    pub model: String,
    /// `turn/start` rows.
    pub turns: u64,
    /// `assistant/message` rows that carried a `usage` object.
    pub reported_messages: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    /// `input + output` of the most recent reported message: the context the
    /// next request would carry, not the sum of every turn.
    pub context_tokens: u64,
    /// `compaction/end` rows.
    pub compactions: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unreadable(pub String);

impl Unreadable {
    pub fn message(&self) -> &str {
        &self.0
    }
}

/// Read one session's usage. `NotFound` when `<dataDir>/sessions/<id>.jsonl`
/// is absent, because a caller asking about a session that does not exist must
/// not receive an all-zero report that looks like a real but idle session.
pub fn summarize(data_dir: &Path, session: &str) -> Result<Usage, SummaryError> {
    if !valid_session_id(session) {
        return Err(SummaryError::NotFound);
    }
    let path = data_dir.join("sessions").join(format!("{session}.jsonl"));
    match fs::metadata(&path) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => return Err(SummaryError::NotFound),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(SummaryError::NotFound)
        }
        Err(error) => {
            return Err(SummaryError::Unreadable(Unreadable(format!(
                "session log {}: {error}",
                path.display()
            ))))
        }
    }
    let store = h_agent_session::Store::open(&path, h_agent_session::store::configured())
        .map_err(|error| SummaryError::Unreadable(Unreadable(error.message().to_string())))?;
    let mut usage = Usage {
        session: session.to_string(),
        ..Usage::default()
    };
    store
        .read_from(0, |event| {
            match event.typ.as_str() {
                "session/start" => {
                    if let Some(model) = event.payload.as_ref().and_then(|p| p.get("model")) {
                        if let Some(text) = model.as_str() {
                            usage.model = text.to_string();
                        }
                    }
                }
                "turn/start" => usage.turns += 1,
                "assistant/message" => {
                    if let Some(payload) = event.payload.as_ref() {
                        if let Some(row) = payload.get("usage").and_then(Value::as_object) {
                            usage.reported_messages += 1;
                            let input = number(row.get("inputTokens"));
                            let output = number(row.get("outputTokens"));
                            usage.input_tokens += input;
                            usage.output_tokens += output;
                            usage.cache_read_tokens += number(row.get("cacheReadTokens"));
                            usage.cache_write_tokens += number(row.get("cacheWriteTokens"));
                            usage.context_tokens = input + output;
                        }
                    }
                }
                "compaction/end" => usage.compactions += 1,
                _ => {}
            }
            Ok(())
        })
        .map_err(|error| SummaryError::Unreadable(Unreadable(error.message().to_string())))?;
    Ok(usage)
}

fn number(value: Option<&Value>) -> u64 {
    value.and_then(Value::as_u64).unwrap_or(0)
}

/// A session id is one path segment: the same rule the server applies before
/// it opens `<dataDir>/sessions/<id>.jsonl`.
// The session-id rule is shared with the HTTP routes; see `server.rs`.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SummaryError {
    NotFound,
    Unreadable(Unreadable),
}

/// How many logs one overview reads at most. The newest-modified logs are
/// scanned first; when a directory holds more, the older ones are left out and
/// `truncated` says so instead of reporting a quietly smaller total.
pub const SCAN_CAP: usize = 200;

/// Rows a caller gets by default, and the most `?limit=` may ask for.
pub const DEFAULT_LIMIT: usize = 20;
pub const MAX_LIMIT: usize = 200;

/// Totals over every scanned log. `contextTokens` is per session (the last
/// reported message's footprint), so it is not added up here.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UsageTotals {
    pub turns: u64,
    pub reported_messages: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub compactions: u64,
}

/// One model's share of the scanned logs. The model name is the
/// `session/start.model` string as written; a log without one groups under "".
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ModelUsage {
    pub model: String,
    pub sessions: u64,
    pub turns: u64,
    pub reported_messages: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
}

/// `GET /api/usage`: every scanned session's tokens folded into totals,
/// per-model rows and the busiest sessions. No price table exists in this
/// build, so there is no money field here either.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageOverview {
    /// Logs that were read and are included in `totals` and `models`.
    pub sessions: u64,
    /// Session ids whose log exists but could not be read as a log this build
    /// understands; they are left out of the totals and named so a caller can
    /// tell "not reported" from "not counted".
    pub unreadable: Vec<String>,
    /// The directory held more valid logs than the scan cap: only the newest
    /// ones were read.
    pub truncated: bool,
    /// Scanned sessions not listed in `rows` because the row cap was reached.
    pub omitted: u64,
    pub limit: u64,
    pub totals: UsageTotals,
    pub models: Vec<ModelUsage>,
    /// Sessions with the largest `input + output`, highest first, at most `limit`.
    pub rows: Vec<Usage>,
}

impl UsageOverview {
    fn empty(limit: usize) -> Self {
        Self {
            sessions: 0,
            unreadable: Vec::new(),
            truncated: false,
            omitted: 0,
            limit: limit as u64,
            totals: UsageTotals::default(),
            models: Vec::new(),
            rows: Vec::new(),
        }
    }
}

/// Read the newest [`SCAN_CAP`] logs under `<dataDir>/sessions` and fold them.
/// A missing directory is an empty overview (nothing to count is a fact, not
/// an error); a directory that exists but cannot be listed is an error.
pub fn overview(data_dir: &Path, limit: usize) -> Result<UsageOverview, Unreadable> {
    overview_with_cap(data_dir, limit, SCAN_CAP)
}

fn overview_with_cap(
    data_dir: &Path,
    limit: usize,
    cap: usize,
) -> Result<UsageOverview, Unreadable> {
    let dir = data_dir.join("sessions");
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(UsageOverview::empty(limit))
        }
        Err(error) => {
            return Err(Unreadable(format!(
                "session directory {}: {error}",
                dir.display()
            )))
        }
    };
    let mut logs: Vec<(SystemTime, String)> = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else { continue };
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        let Some(stem) = name.strip_suffix(".jsonl") else {
            continue;
        };
        if !valid_session_id(stem) {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        logs.push((modified, stem.to_string()));
    }
    logs.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let truncated = logs.len() > cap;
    logs.truncate(cap);

    let mut out = UsageOverview::empty(limit);
    let mut models: BTreeMap<String, ModelUsage> = BTreeMap::new();
    let mut rows: Vec<Usage> = Vec::new();
    for (_, session) in logs {
        match summarize(data_dir, &session) {
            Ok(usage) => {
                out.totals.turns += usage.turns;
                out.totals.reported_messages += usage.reported_messages;
                out.totals.input_tokens += usage.input_tokens;
                out.totals.output_tokens += usage.output_tokens;
                out.totals.cache_read_tokens += usage.cache_read_tokens;
                out.totals.cache_write_tokens += usage.cache_write_tokens;
                out.totals.compactions += usage.compactions;
                let group = models
                    .entry(usage.model.clone())
                    .or_insert_with(|| ModelUsage {
                        model: usage.model.clone(),
                        ..ModelUsage::default()
                    });
                group.sessions += 1;
                group.turns += usage.turns;
                group.reported_messages += usage.reported_messages;
                group.input_tokens += usage.input_tokens;
                group.output_tokens += usage.output_tokens;
                group.cache_read_tokens += usage.cache_read_tokens;
                group.cache_write_tokens += usage.cache_write_tokens;
                rows.push(usage);
            }
            // The file vanished between listing and reading: nothing to count.
            Err(SummaryError::NotFound) => {}
            Err(SummaryError::Unreadable(_)) => out.unreadable.push(session),
        }
    }
    out.truncated = truncated;
    out.unreadable.sort();
    out.sessions = rows.len() as u64;

    let mut models: Vec<ModelUsage> = models.into_values().collect();
    models.sort_by(|a, b| {
        (b.input_tokens + b.output_tokens)
            .cmp(&(a.input_tokens + a.output_tokens))
            .then_with(|| a.model.cmp(&b.model))
    });
    out.models = models;

    rows.sort_by(|a, b| {
        (b.input_tokens + b.output_tokens)
            .cmp(&(a.input_tokens + a.output_tokens))
            .then_with(|| a.session.cmp(&b.session))
    });
    out.omitted = rows.len().saturating_sub(limit) as u64;
    rows.truncate(limit);
    out.rows = rows;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use h_agent_core::EventType;
    use serde_json::json;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "agent-usage-{name}-{}-{}",
            std::process::id(),
            h_agent_core::new_id().unwrap_or_default()
        ));
        std::fs::create_dir_all(dir.join("sessions")).expect("create");
        dir
    }

    fn append(store: &h_agent_session::Store, session: &str, typ: EventType, payload: Value) {
        let event = h_agent_core::Event::new(session, typ, Some(payload));
        store.append(&event).expect("append");
    }

    #[test]
    fn totals_are_read_from_assistant_rows_and_never_invented() {
        let dir = scratch("totals");
        let path = dir.join("sessions").join("s1.jsonl");
        let store = h_agent_session::Store::open(&path, h_agent_session::store::configured())
            .expect("open");
        append(
            &store,
            "s1",
            EventType::SESSION_START,
            json!({"model": "m"}),
        );
        append(&store, "s1", EventType::TURN_START, json!({"number": 1}));
        append(
            &store,
            "s1",
            EventType::ASSISTANT_MESSAGE,
            json!({"text": "a", "usage": {"inputTokens": 10, "outputTokens": 3}}),
        );
        append(&store, "s1", EventType::TURN_START, json!({"number": 2}));
        append(
            &store,
            "s1",
            EventType::ASSISTANT_MESSAGE,
            json!({"text": "b", "usage": {"inputTokens": 20, "outputTokens": 4, "cacheReadTokens": 5}}),
        );
        append(&store, "s1", EventType::COMPACTION_END, json!({}));
        let usage = summarize(&dir, "s1").expect("summarize");
        assert_eq!(usage.model, "m");
        assert_eq!(usage.turns, 2);
        assert_eq!(usage.reported_messages, 2);
        assert_eq!(usage.input_tokens, 30);
        assert_eq!(usage.output_tokens, 7);
        assert_eq!(usage.cache_read_tokens, 5);
        assert_eq!(usage.context_tokens, 24);
        assert_eq!(usage.compactions, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_session_is_not_an_empty_report() {
        let dir = scratch("missing");
        assert_eq!(summarize(&dir, "nope"), Err(SummaryError::NotFound));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn write_session(dir: &Path, session: &str, model: &str, input: u64, output: u64) {
        let path = dir.join("sessions").join(format!("{session}.jsonl"));
        let store = h_agent_session::Store::open(&path, h_agent_session::store::configured())
            .expect("open");
        append(
            &store,
            session,
            EventType::SESSION_START,
            json!({"model": model}),
        );
        append(&store, session, EventType::TURN_START, json!({"number": 1}));
        append(
            &store,
            session,
            EventType::ASSISTANT_MESSAGE,
            json!({"text": "a", "usage": {"inputTokens": input, "outputTokens": output}}),
        );
    }

    #[test]
    fn overview_folds_totals_models_and_rows_and_names_unreadable_logs() {
        let dir = scratch("overview");
        write_session(&dir, "s1", "m1", 30, 7);
        write_session(&dir, "s2", "m1", 10, 3);
        write_session(&dir, "s3", "m2", 100, 1);
        // Not a session log: ignored without a word.
        std::fs::write(dir.join("sessions").join("notes.txt"), "hi").expect("write");
        // Not a legal session id: never opened.
        std::fs::write(dir.join("sessions").join("bad id.jsonl"), "{}").expect("write");
        // A record version this build refuses: counted as unreadable, not as zero.
        std::fs::write(
            dir.join("sessions").join("future.jsonl"),
            "{\"v\":2,\"seq\":1,\"session\":\"future\",\"type\":\"turn/start\",\"payload\":{}}\n",
        )
        .expect("write");

        let report = overview(&dir, 2).expect("overview");
        assert_eq!(report.sessions, 3);
        assert_eq!(report.unreadable, vec!["future".to_string()]);
        assert!(!report.truncated);
        assert_eq!(report.limit, 2);
        assert_eq!(
            report.totals,
            UsageTotals {
                turns: 3,
                reported_messages: 3,
                input_tokens: 140,
                output_tokens: 11,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                compactions: 0,
            }
        );
        let names: Vec<&str> = report.models.iter().map(|m| m.model.as_str()).collect();
        assert_eq!(names, vec!["m2", "m1"]);
        assert_eq!(report.models[0].sessions, 1);
        assert_eq!(report.models[0].input_tokens, 100);
        assert_eq!(report.models[1].sessions, 2);
        assert_eq!(report.models[1].input_tokens, 40);
        assert_eq!(report.models[1].output_tokens, 10);
        let listed: Vec<&str> = report.rows.iter().map(|r| r.session.as_str()).collect();
        assert_eq!(listed, vec!["s3", "s1"]);
        assert_eq!(report.omitted, 1);

        let all = overview(&dir, 20).expect("overview");
        assert_eq!(all.rows.len(), 3);
        assert_eq!(all.omitted, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn overview_scans_the_newest_logs_first_and_reports_truncation() {
        use std::time::Duration;
        let dir = scratch("cap");
        write_session(&dir, "old", "m", 1, 1);
        write_session(&dir, "mid", "m", 2, 2);
        write_session(&dir, "new", "m", 3, 3);
        for (session, secs) in [("old", 1000u64), ("mid", 2000), ("new", 3000)] {
            let path = dir.join("sessions").join(format!("{session}.jsonl"));
            let file = std::fs::File::options()
                .write(true)
                .open(&path)
                .expect("open for mtime");
            file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
                .expect("set mtime");
        }

        let report = overview_with_cap(&dir, 10, 2).expect("overview");
        assert!(report.truncated);
        assert_eq!(report.sessions, 2);
        let listed: Vec<&str> = report.rows.iter().map(|r| r.session.as_str()).collect();
        assert_eq!(listed, vec!["new", "mid"]);
        assert_eq!(report.totals.input_tokens, 5);
        assert_eq!(report.totals.output_tokens, 5);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn overview_of_a_missing_directory_is_empty_not_an_error() {
        let dir = std::env::temp_dir().join(format!(
            "agent-usage-absent-{}-{}",
            std::process::id(),
            h_agent_core::new_id().unwrap_or_default()
        ));
        let report = overview(&dir, 20).expect("overview");
        assert_eq!(report.sessions, 0);
        assert_eq!(report.totals, UsageTotals::default());
        assert!(report.models.is_empty());
        assert!(report.rows.is_empty());
        assert!(report.unreadable.is_empty());
        assert!(!report.truncated);
        assert_eq!(report.omitted, 0);
        assert_eq!(report.limit, 20);
    }
}
