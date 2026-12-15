//! `GET /api/sessions/{id}/usage`: token and context totals read off one log.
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

use std::fs;
use std::io;
use std::path::Path;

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
    let store = haijiawe_session::Store::open(&path, haijiawe_session::store::configured())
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

#[cfg(test)]
mod tests {
    use super::*;
    use haijiawe_core::EventType;
    use serde_json::json;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "haijiawe-usage-{name}-{}-{}",
            std::process::id(),
            haijiawe_core::new_id().unwrap_or_default()
        ));
        std::fs::create_dir_all(dir.join("sessions")).expect("create");
        dir
    }

    fn append(store: &haijiawe_session::Store, session: &str, typ: EventType, payload: Value) {
        let event = haijiawe_core::Event::new(session, typ, Some(payload));
        store.append(&event).expect("append");
    }

    #[test]
    fn totals_are_read_from_assistant_rows_and_never_invented() {
        let dir = scratch("totals");
        let path = dir.join("sessions").join("s1.jsonl");
        let store = haijiawe_session::Store::open(&path, haijiawe_session::store::configured())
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
}
