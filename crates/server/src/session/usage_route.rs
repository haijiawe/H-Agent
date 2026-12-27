//! `GET /api/sessions/{id}/usage` and `GET /api/usage`: token, context and
//! optional cost totals read off session logs.
//!
//! It reports what the provider actually wrote into `assistant/message` rows:
//! input, output, cache-read and cache-write tokens, the last message's context
//! footprint, and how many compactions the log recorded. A provider that does
//! not report usage leaves the totals at zero and `reportedMessages == 0`, which
//! the panel must show as "not reported", not as "free".
//!
//! Cost is opt-in and uses the same three `H_AGENT_PRICE_*_PER_M` environment
//! variables as `h-agent cost`: USD per million tokens. With none set, no
//! `costUsd` field is emitted and `priced` is false. When prices exist, messages
//! without a cache split bill input tokens at the input rate and leave cache
//! read/write out, matching the CLI; `pricedMessages` / `unpricedMessages` keep
//! a partial sum explainable.
//!
//! A missing log is `NotFound`; an unreadable one is `Unreadable`. The route
//! never opens a store that would create the file it cannot find.
//!
//! The cross-session overview folds the newest [`SCAN_CAP`] logs the same way
//! and is bounded on purpose: a directory with more logs reports `truncated`
//! rather than walking an unbounded number of files inside one request.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io;
use std::path::Path;
use std::time::SystemTime;

use serde::Serialize;
use serde_json::{Map, Value};

use crate::server::valid_session_id;

const PRICE_INPUT: &str = "H_AGENT_PRICE_INPUT_PER_M";
const PRICE_OUTPUT: &str = "H_AGENT_PRICE_OUTPUT_PER_M";
const PRICE_CACHED: &str = "H_AGENT_PRICE_CACHED_PER_M";

fn rate(name: &str) -> f64 {
    std::env::var(name)
        .ok()
        .and_then(|raw| raw.trim().parse::<f64>().ok())
        .filter(|value| *value > 0.0)
        .unwrap_or(0.0)
}

fn amount(per_million: f64, tokens: u64) -> f64 {
    if tokens == 0 {
        return 0.0;
    }
    per_million * tokens as f64 / 1_000_000.0
}

/// USD prices per million tokens, read once per request. Same names and
/// fallback rule as `h-agent cost` and the OTel span.
#[derive(Debug, Clone, Copy, Default)]
struct Pricing {
    input: f64,
    output: f64,
    cached: f64,
}

impl Pricing {
    fn from_env() -> Self {
        Self {
            input: rate(PRICE_INPUT),
            output: rate(PRICE_OUTPUT),
            cached: rate(PRICE_CACHED),
        }
    }

    fn enabled(self) -> bool {
        self.input > 0.0 || self.output > 0.0 || self.cached > 0.0
    }

    /// Price one `assistant/message.usage` object, or `None` when no price is
    /// configured. Callers only call this for messages that carry tokens.
    fn message_cost(self, usage: &UsageNumbers) -> Option<f64> {
        if !self.enabled() {
            return None;
        }
        let split_known = usage.uncached_input.is_some();
        let billed_input = if split_known {
            usage.uncached_input.unwrap_or(usage.input)
        } else {
            usage.input
        };
        let billed_cache_write = if split_known { usage.cache_write } else { 0 };
        let billed_cache_read = if split_known { usage.cache_read } else { 0 };
        Some(
            amount(self.input, billed_input)
                + amount(self.input, billed_cache_write)
                + amount(self.output, usage.output)
                + amount(self.cached, billed_cache_read),
        )
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct UsageNumbers {
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
    uncached_input: Option<u64>,
}

impl UsageNumbers {
    fn from_row(row: &Map<String, Value>) -> Self {
        Self {
            input: number(row.get("inputTokens")),
            output: number(row.get("outputTokens")),
            cache_read: number(row.get("cacheReadTokens")),
            cache_write: number(row.get("cacheWriteTokens")),
            uncached_input: row.get("uncachedInputTokens").and_then(Value::as_u64),
        }
    }

    fn has_tokens(self) -> bool {
        self.input > 0
            || self.output > 0
            || self.cache_read > 0
            || self.cache_write > 0
            || self.uncached_input.unwrap_or(0) > 0
    }
}

/// Optional cost fields flattened into session, provider and total rows.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CostFields {
    /// Messages with tokens that could be priced (only when a price is set).
    pub priced_messages: u64,
    /// Messages with tokens that had no price configured.
    pub unpriced_messages: u64,
    /// Sum over priced messages only; absent when nothing was priced.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
}

impl CostFields {
    fn add(&mut self, cost: Option<f64>) {
        if let Some(value) = cost {
            self.priced_messages += 1;
            *self.cost_usd.get_or_insert(0.0) += value;
        } else {
            self.unpriced_messages += 1;
        }
    }

    fn merge(&mut self, other: &Self) {
        self.priced_messages += other.priced_messages;
        self.unpriced_messages += other.unpriced_messages;
        if let Some(value) = other.cost_usd {
            *self.cost_usd.get_or_insert(0.0) += value;
        }
    }
}

/// One session's usage, as the log can prove it.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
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
    #[serde(flatten)]
    pub cost: CostFields,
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
    fold_session(data_dir, session, Pricing::from_env()).map(|fold| fold.usage)
}

/// One log's usage plus the per-provider and per-tool breakdown the overview
/// folds into global rows. Provider names come from `request/context.provider`;
/// a log that never recorded one groups under "". Tool rows count `tool/call`
/// rows and `tool/result` rows with `ok: false`; tokens stay per session,
/// model and provider because an assistant message can call several tools.
#[derive(Debug, Clone, Default)]
struct SessionFold {
    usage: Usage,
    providers: BTreeMap<String, ProviderUsage>,
    tools: BTreeMap<String, ToolUsage>,
}

fn fold_session(
    data_dir: &Path,
    session: &str,
    pricing: Pricing,
) -> Result<SessionFold, SummaryError> {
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
    let mut fold = SessionFold {
        usage: Usage {
            session: session.to_string(),
            ..Usage::default()
        },
        ..SessionFold::default()
    };
    let mut provider = String::new();
    let mut provider_turns: HashSet<(String, u32)> = HashSet::new();
    store
        .read_from(0, |event| {
            match event.typ.as_str() {
                "session/start" => {
                    if let Some(model) = event.payload.as_ref().and_then(|p| p.get("model")) {
                        if let Some(text) = model.as_str() {
                            fold.usage.model = text.to_string();
                        }
                    }
                }
                "request/context" => {
                    if let Some(name) = event
                        .payload
                        .as_ref()
                        .and_then(|p| p.get("provider"))
                        .and_then(Value::as_str)
                    {
                        provider = name.to_string();
                    }
                }
                "turn/start" => fold.usage.turns += 1,
                "assistant/message" => {
                    if let Some(payload) = event.payload.as_ref() {
                        if let Some(row) = payload.get("usage").and_then(Value::as_object) {
                            let numbers = UsageNumbers::from_row(row);
                            let cost = if numbers.has_tokens() {
                                pricing.message_cost(&numbers)
                            } else {
                                None
                            };
                            fold.usage.reported_messages += 1;
                            fold.usage.input_tokens += numbers.input;
                            fold.usage.output_tokens += numbers.output;
                            fold.usage.cache_read_tokens += numbers.cache_read;
                            fold.usage.cache_write_tokens += numbers.cache_write;
                            fold.usage.context_tokens = numbers.input + numbers.output;
                            if numbers.has_tokens() {
                                fold.usage.cost.add(cost);
                            }
                            let group =
                                fold.providers.entry(provider.clone()).or_insert_with(|| {
                                    ProviderUsage {
                                        provider: provider.clone(),
                                        ..ProviderUsage::default()
                                    }
                                });
                            group.reported_messages += 1;
                            group.input_tokens += numbers.input;
                            group.output_tokens += numbers.output;
                            group.cache_read_tokens += numbers.cache_read;
                            group.cache_write_tokens += numbers.cache_write;
                            if numbers.has_tokens() {
                                group.cost.add(cost);
                            }
                            if event.turn > 0
                                && provider_turns.insert((provider.clone(), event.turn))
                            {
                                group.turns += 1;
                            }
                        }
                    }
                }
                "compaction/end" => fold.usage.compactions += 1,
                "tool/call" => {
                    if let Some(tool) = event
                        .payload
                        .as_ref()
                        .and_then(|p| p.get("tool"))
                        .and_then(Value::as_str)
                    {
                        fold.tools
                            .entry(tool.to_string())
                            .or_insert_with(|| ToolUsage {
                                tool: tool.to_string(),
                                ..ToolUsage::default()
                            })
                            .calls += 1;
                    }
                }
                "tool/result" => {
                    if let Some(payload) = event.payload.as_ref() {
                        if payload.get("ok").and_then(Value::as_bool) == Some(false) {
                            if let Some(tool) = payload.get("tool").and_then(Value::as_str) {
                                fold.tools
                                    .entry(tool.to_string())
                                    .or_insert_with(|| ToolUsage {
                                        tool: tool.to_string(),
                                        ..ToolUsage::default()
                                    })
                                    .failed += 1;
                            }
                        }
                    }
                }
                _ => {}
            }
            Ok(())
        })
        .map_err(|error| SummaryError::Unreadable(Unreadable(error.message().to_string())))?;
    Ok(fold)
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
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UsageTotals {
    pub turns: u64,
    pub reported_messages: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub compactions: u64,
    #[serde(flatten)]
    pub cost: CostFields,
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

/// One provider line's share of the scanned logs. The name is the last
/// `request/context.provider` seen before each `assistant/message`; a log that
/// never recorded one groups under "". `turns` counts distinct turns that
/// carried reported usage for this provider.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProviderUsage {
    pub provider: String,
    pub sessions: u64,
    pub turns: u64,
    pub reported_messages: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    #[serde(flatten)]
    pub cost: CostFields,
}

/// One tool's share of the scanned logs: `calls` counts `tool/call` rows and
/// `failed` counts `tool/result` rows whose `ok` is false.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ToolUsage {
    pub tool: String,
    pub sessions: u64,
    pub calls: u64,
    pub failed: u64,
}

/// `GET /api/usage`: every scanned session's tokens folded into totals,
/// per-model, per-provider and per-tool rows and the busiest sessions.
/// `priced` says whether the three `H_AGENT_PRICE_*_PER_M` prices were set;
/// when false, no `costUsd` field is emitted anywhere.
#[derive(Debug, Clone, PartialEq, Serialize)]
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
    /// True when at least one `H_AGENT_PRICE_*_PER_M` rate is configured.
    pub priced: bool,
    pub totals: UsageTotals,
    pub models: Vec<ModelUsage>,
    pub providers: Vec<ProviderUsage>,
    pub tools: Vec<ToolUsage>,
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
            priced: false,
            totals: UsageTotals::default(),
            models: Vec::new(),
            providers: Vec::new(),
            tools: Vec::new(),
            rows: Vec::new(),
        }
    }
}

/// Read the newest [`SCAN_CAP`] logs under `<dataDir>/sessions` and fold them.
/// A missing directory is an empty overview (nothing to count is a fact, not
/// an error); a directory that exists but cannot be listed is an error.
pub fn overview(data_dir: &Path, limit: usize) -> Result<UsageOverview, Unreadable> {
    overview_with_cap(data_dir, limit, SCAN_CAP, Pricing::from_env())
}

fn overview_with_cap(
    data_dir: &Path,
    limit: usize,
    cap: usize,
    pricing: Pricing,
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
    out.priced = pricing.enabled();
    let mut models: BTreeMap<String, ModelUsage> = BTreeMap::new();
    let mut providers: BTreeMap<String, ProviderUsage> = BTreeMap::new();
    let mut tools: BTreeMap<String, ToolUsage> = BTreeMap::new();
    let mut rows: Vec<Usage> = Vec::new();
    for (_, session) in logs {
        match fold_session(data_dir, &session, pricing) {
            Ok(fold) => {
                let usage = fold.usage;
                out.totals.turns += usage.turns;
                out.totals.reported_messages += usage.reported_messages;
                out.totals.input_tokens += usage.input_tokens;
                out.totals.output_tokens += usage.output_tokens;
                out.totals.cache_read_tokens += usage.cache_read_tokens;
                out.totals.cache_write_tokens += usage.cache_write_tokens;
                out.totals.compactions += usage.compactions;
                out.totals.cost.merge(&usage.cost);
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
                for (key, row) in fold.providers {
                    let group = providers
                        .entry(key.clone())
                        .or_insert_with(|| ProviderUsage {
                            provider: key,
                            ..ProviderUsage::default()
                        });
                    group.sessions += 1;
                    group.turns += row.turns;
                    group.reported_messages += row.reported_messages;
                    group.input_tokens += row.input_tokens;
                    group.output_tokens += row.output_tokens;
                    group.cache_read_tokens += row.cache_read_tokens;
                    group.cache_write_tokens += row.cache_write_tokens;
                    group.cost.merge(&row.cost);
                }
                for (key, row) in fold.tools {
                    let group = tools.entry(key.clone()).or_insert_with(|| ToolUsage {
                        tool: key,
                        ..ToolUsage::default()
                    });
                    group.sessions += 1;
                    group.calls += row.calls;
                    group.failed += row.failed;
                }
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

    let mut providers: Vec<ProviderUsage> = providers.into_values().collect();
    providers.sort_by(|a, b| {
        (b.input_tokens + b.output_tokens)
            .cmp(&(a.input_tokens + a.output_tokens))
            .then_with(|| a.provider.cmp(&b.provider))
    });
    out.providers = providers;

    let mut tools: Vec<ToolUsage> = tools.into_values().collect();
    tools.sort_by(|a, b| {
        b.calls
            .cmp(&a.calls)
            .then_with(|| b.failed.cmp(&a.failed))
            .then_with(|| a.tool.cmp(&b.tool))
    });
    out.tools = tools;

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

    fn plain_overview(dir: &Path, limit: usize) -> UsageOverview {
        overview_with_cap(dir, limit, SCAN_CAP, Pricing::default()).expect("overview")
    }

    fn append(store: &h_agent_session::Store, session: &str, typ: EventType, payload: Value) {
        append_turn(store, session, 0, typ, payload);
    }

    fn append_turn(
        store: &h_agent_session::Store,
        session: &str,
        turn: u32,
        typ: EventType,
        payload: Value,
    ) {
        let mut event = h_agent_core::Event::new(session, typ, Some(payload));
        event.turn = turn;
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

        let report = plain_overview(&dir, 2);
        assert_eq!(report.sessions, 3);
        assert_eq!(report.unreadable, vec!["future".to_string()]);
        assert!(!report.truncated);
        assert_eq!(report.limit, 2);
        assert!(!report.priced);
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
                cost: CostFields {
                    priced_messages: 0,
                    unpriced_messages: 3,
                    cost_usd: None,
                },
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

        let all = plain_overview(&dir, 20);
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

        let report = overview_with_cap(&dir, 10, 2, Pricing::default()).expect("overview");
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
        let report = plain_overview(&dir, 20);
        assert_eq!(report.sessions, 0);
        assert_eq!(report.totals, UsageTotals::default());
        assert!(!report.priced);
        assert!(report.models.is_empty());
        assert!(report.providers.is_empty());
        assert!(report.tools.is_empty());
        assert!(report.rows.is_empty());
        assert!(report.unreadable.is_empty());
        assert!(!report.truncated);
        assert_eq!(report.omitted, 0);
        assert_eq!(report.limit, 20);
    }

    #[test]
    fn overview_folds_providers_by_request_context_and_tools_by_name() {
        let dir = scratch("providers-tools");
        let s1 = h_agent_session::Store::open(
            dir.join("sessions").join("s1.jsonl"),
            h_agent_session::store::configured(),
        )
        .expect("open");
        append(&s1, "s1", EventType::SESSION_START, json!({"model": "m1"}));
        append_turn(&s1, "s1", 1, EventType::TURN_START, json!({"number": 1}));
        append_turn(
            &s1,
            "s1",
            1,
            EventType::REQUEST_CONTEXT,
            json!({"provider": "alpha"}),
        );
        for (input, output) in [(10, 2), (5, 1)] {
            append_turn(
                &s1,
                "s1",
                1,
                EventType::ASSISTANT_MESSAGE,
                json!({"usage": {"inputTokens": input, "outputTokens": output}}),
            );
        }
        append_turn(
            &s1,
            "s1",
            2,
            EventType::REQUEST_CONTEXT,
            json!({"provider": "beta"}),
        );
        append_turn(
            &s1,
            "s1",
            2,
            EventType::ASSISTANT_MESSAGE,
            json!({"usage": {"inputTokens": 20, "outputTokens": 3}}),
        );
        append_turn(
            &s1,
            "s1",
            2,
            EventType::TOOL_CALL,
            json!({"callId": "c1", "tool": "read_file"}),
        );
        append_turn(
            &s1,
            "s1",
            2,
            EventType::TOOL_RESULT,
            json!({"callId": "c1", "tool": "read_file", "ok": true}),
        );
        append_turn(
            &s1,
            "s1",
            2,
            EventType::TOOL_CALL,
            json!({"callId": "c2", "tool": "shell"}),
        );
        append_turn(
            &s1,
            "s1",
            2,
            EventType::TOOL_RESULT,
            json!({"callId": "c2", "tool": "shell", "ok": false}),
        );

        let s2 = h_agent_session::Store::open(
            dir.join("sessions").join("s2.jsonl"),
            h_agent_session::store::configured(),
        )
        .expect("open");
        append(&s2, "s2", EventType::SESSION_START, json!({"model": "m2"}));
        append_turn(&s2, "s2", 1, EventType::TURN_START, json!({"number": 1}));
        append_turn(
            &s2,
            "s2",
            1,
            EventType::ASSISTANT_MESSAGE,
            json!({"usage": {"inputTokens": 4, "outputTokens": 1}}),
        );
        append_turn(
            &s2,
            "s2",
            1,
            EventType::TOOL_CALL,
            json!({"callId": "c3", "tool": "read_file"}),
        );
        append_turn(
            &s2,
            "s2",
            1,
            EventType::TOOL_RESULT,
            json!({"callId": "c3", "tool": "read_file", "ok": true}),
        );

        let report = plain_overview(&dir, 20);
        let providers: Vec<&str> = report
            .providers
            .iter()
            .map(|p| p.provider.as_str())
            .collect();
        assert_eq!(providers, vec!["beta", "alpha", ""]);
        assert_eq!(report.providers[0].sessions, 1);
        assert_eq!(report.providers[0].turns, 1);
        assert_eq!(report.providers[0].reported_messages, 1);
        assert_eq!(report.providers[0].input_tokens, 20);
        assert_eq!(report.providers[1].reported_messages, 2);
        assert_eq!(report.providers[1].turns, 1);
        assert_eq!(report.providers[1].input_tokens, 15);
        assert_eq!(report.providers[1].output_tokens, 3);
        assert_eq!(report.providers[2].input_tokens, 4);

        let tools: Vec<&str> = report.tools.iter().map(|t| t.tool.as_str()).collect();
        assert_eq!(tools, vec!["read_file", "shell"]);
        assert_eq!(report.tools[0].sessions, 2);
        assert_eq!(report.tools[0].calls, 2);
        assert_eq!(report.tools[0].failed, 0);
        assert_eq!(report.tools[1].sessions, 1);
        assert_eq!(report.tools[1].calls, 1);
        assert_eq!(report.tools[1].failed, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn overview_prices_messages_with_the_same_fallback_as_cost_command() {
        let dir = scratch("pricing");
        let store = h_agent_session::Store::open(
            dir.join("sessions").join("s1.jsonl"),
            h_agent_session::store::configured(),
        )
        .expect("open");
        append(
            &store,
            "s1",
            EventType::SESSION_START,
            json!({"model": "m"}),
        );
        append_turn(&store, "s1", 1, EventType::TURN_START, json!({"number": 1}));
        append_turn(
            &store,
            "s1",
            1,
            EventType::REQUEST_CONTEXT,
            json!({"provider": "alpha"}),
        );
        append_turn(
            &store,
            "s1",
            1,
            EventType::ASSISTANT_MESSAGE,
            json!({"usage": {
                "inputTokens": 1_000_000,
                "outputTokens": 500_000,
                "cacheReadTokens": 200_000,
                "cacheWriteTokens": 100_000,
                "uncachedInputTokens": 800_000
            }}),
        );
        append_turn(
            &store,
            "s1",
            1,
            EventType::ASSISTANT_MESSAGE,
            json!({"usage": {
                "inputTokens": 1_000_000,
                "outputTokens": 0,
                "cacheReadTokens": 500_000,
                "cacheWriteTokens": 100_000
            }}),
        );
        let pricing = Pricing {
            input: 2.0,
            output: 10.0,
            cached: 1.0,
        };
        let report = overview_with_cap(&dir, 20, SCAN_CAP, pricing).expect("overview");
        assert!(report.priced);
        assert_eq!(report.totals.cost.priced_messages, 2);
        assert_eq!(report.totals.cost.unpriced_messages, 0);
        let total = report.totals.cost.cost_usd.expect("cost");
        assert!((total - 9.0).abs() < 1e-9, "{total}");
        let provider = &report.providers[0];
        assert_eq!(provider.cost.priced_messages, 2);
        assert!((provider.cost.cost_usd.expect("provider cost") - 9.0).abs() < 1e-9);
        let row = &report.rows[0];
        assert_eq!(row.cost.priced_messages, 2);
        assert!((row.cost.cost_usd.expect("row cost") - 9.0).abs() < 1e-9);
        let fold = fold_session(&dir, "s1", pricing).expect("fold");
        assert_eq!(fold.usage.cost.priced_messages, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
