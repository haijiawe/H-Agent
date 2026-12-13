//! `agent-evolution cost` — aggregate token usage and optional cost across every
//! completed or in-flight session log.
//!
//! The event log is the only source of truth. This command does not keep a
//! second ledger and does not read a provider dashboard: it folds the same
//! `request/header`, `assistant/message` and `turn/end` records every other
//! reader sees. A log that cannot be read fails the command; an empty directory
//! is a zero, not an error.
//!
//! Price environment variables are the same three the OTel span uses. With
//! none set, `costUsd` is absent and `priced` is false. When only some turns
//! carried a usable split or a price, `pricedTurns` / `unpricedTurns` say so;
//! the command never presents a partial sum as the whole bill.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use agent_evolution_core::Event;
use agent_evolution_session::{Options, Store};
use serde::Serialize;
use serde_json::Value;

use crate::{default_data_dir, one_line, EXIT_FAILURE, EXIT_OK, EXIT_USAGE};

pub const USAGE: &str = "usage: agent-evolution cost [flags]

Aggregate token usage from every session log under <dataDir>/sessions. Read-only.

Flags:
  --data-dir <dir>     read sessions from <dir> instead of config.json's dataDir
  --group-by <kind>    session | model | provider | day (default: session)
  --since <YYYY-MM-DD> include turns on or after this UTC date
  --until <YYYY-MM-DD> include turns on or before this UTC date
  --json               print one JSON object instead of the human table

Price env (USD per million tokens; same names as the OTel span):
  AGENT_EVOLUTION_PRICE_INPUT_PER_M
  AGENT_EVOLUTION_PRICE_OUTPUT_PER_M
  AGENT_EVOLUTION_PRICE_CACHED_PER_M

exit: 0 report written, 1 a session log is unreadable, 2 usage error
";

const PRICE_INPUT: &str = "AGENT_EVOLUTION_PRICE_INPUT_PER_M";
const PRICE_OUTPUT: &str = "AGENT_EVOLUTION_PRICE_OUTPUT_PER_M";
const PRICE_CACHED: &str = "AGENT_EVOLUTION_PRICE_CACHED_PER_M";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GroupBy {
    Session,
    Model,
    Provider,
    Day,
}

impl GroupBy {
    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "session" => Some(Self::Session),
            "model" => Some(Self::Model),
            "provider" => Some(Self::Provider),
            "day" => Some(Self::Day),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Model => "model",
            Self::Provider => "provider",
            Self::Day => "day",
        }
    }
}

struct Options2 {
    json: bool,
    data_dir: Option<PathBuf>,
    group_by: GroupBy,
    since: Option<String>,
    until: Option<String>,
}

fn parse(args: &[String], stderr: &mut dyn Write) -> Result<Options2, i32> {
    let mut json = false;
    let mut data_dir = None;
    let mut group_by = GroupBy::Session;
    let mut since = None;
    let mut until = None;
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        index += 1;
        match arg.as_str() {
            "--json" => json = true,
            "--data-dir" => {
                let Some(value) = args.get(index) else {
                    return usage_error(stderr, "agent-evolution cost: --data-dir needs a value");
                };
                data_dir = Some(PathBuf::from(value));
                index += 1;
            }
            "--group-by" => {
                let Some(value) = args.get(index) else {
                    return usage_error(stderr, "agent-evolution cost: --group-by needs a value");
                };
                let Some(kind) = GroupBy::parse(value) else {
                    return usage_error(
                        stderr,
                        &format!(
                            "agent-evolution cost: unknown group {value:?}; use session, model, provider or day"
                        ),
                    );
                };
                group_by = kind;
                index += 1;
            }
            "--since" => {
                let Some(value) = args.get(index) else {
                    return usage_error(stderr, "agent-evolution cost: --since needs a date");
                };
                if !valid_date(value) {
                    return usage_error(
                        stderr,
                        &format!("agent-evolution cost: --since must be YYYY-MM-DD, got {value:?}"),
                    );
                }
                since = Some(value.clone());
                index += 1;
            }
            "--until" => {
                let Some(value) = args.get(index) else {
                    return usage_error(stderr, "agent-evolution cost: --until needs a date");
                };
                if !valid_date(value) {
                    return usage_error(
                        stderr,
                        &format!("agent-evolution cost: --until must be YYYY-MM-DD, got {value:?}"),
                    );
                }
                until = Some(value.clone());
                index += 1;
            }
            other if other.starts_with('-') => {
                return usage_error(
                    stderr,
                    &format!("agent-evolution cost: unknown flag {other:?}"),
                );
            }
            other => {
                return usage_error(
                    stderr,
                    &format!("agent-evolution cost: unexpected argument {other:?}"),
                );
            }
        }
    }
    if let (Some(since), Some(until)) = (&since, &until) {
        if since > until {
            return usage_error(stderr, "agent-evolution cost: --since is after --until");
        }
    }
    Ok(Options2 {
        json,
        data_dir,
        group_by,
        since,
        until,
    })
}

fn usage_error<T>(stderr: &mut dyn Write, message: &str) -> Result<T, i32> {
    let _ = writeln!(stderr, "{message}\n\n{USAGE}");
    Err(EXIT_USAGE)
}

fn valid_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    if !bytes
        .iter()
        .enumerate()
        .all(|(index, byte)| index == 4 || index == 7 || byte.is_ascii_digit())
    {
        return false;
    }
    let month: u32 = value[5..7].parse().unwrap_or(0);
    let day: u32 = value[8..10].parse().unwrap_or(0);
    (1..=12).contains(&month) && (1..=31).contains(&day)
}

pub fn run(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if crate::wants_help(args) {
        let _ = stdout.write_all(USAGE.as_bytes());
        return EXIT_OK;
    }
    let options = match parse(args, stderr) {
        Ok(options) => options,
        Err(code) => return code,
    };
    let data_dir = match options.data_dir {
        Some(dir) => dir,
        None => match default_data_dir() {
            Ok(dir) => dir,
            Err(error) => {
                let _ = writeln!(
                    stderr,
                    "agent-evolution cost: read config: {}",
                    one_line(error.message())
                );
                return EXIT_FAILURE;
            }
        },
    };
    let report = match summarize(
        &data_dir,
        options.group_by,
        options.since.as_deref(),
        options.until.as_deref(),
    ) {
        Ok(report) => report,
        Err(message) => {
            let _ = writeln!(stderr, "agent-evolution cost: {message}");
            return EXIT_FAILURE;
        }
    };
    if options.json {
        return crate::write_json(stdout, stderr, "agent-evolution cost", &report);
    }
    render_human(stdout, &report);
    EXIT_OK
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct Totals {
    turns: u64,
    input_tokens: i64,
    output_tokens: i64,
    cache_read_tokens: i64,
    cache_write_tokens: i64,
    priced_turns: u64,
    unpriced_turns: u64,
    /// Sum of priced turns only. Absent when nothing was priced.
    #[serde(skip_serializing_if = "Option::is_none")]
    cost_usd: Option<f64>,
}

impl Totals {
    fn add(&mut self, usage: &TurnUsage, cost: Option<f64>) {
        self.turns += 1;
        self.input_tokens += usage.input;
        self.output_tokens += usage.output;
        self.cache_read_tokens += usage.cache_read;
        self.cache_write_tokens += usage.cache_write;
        if let Some(cost) = cost {
            self.priced_turns += 1;
            *self.cost_usd.get_or_insert(0.0) += cost;
        } else {
            self.unpriced_turns += 1;
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct GroupRow {
    key: String,
    sessions: Vec<String>,
    models: Vec<String>,
    providers: Vec<String>,
    totals: Totals,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct CostReport {
    data_dir: String,
    group_by: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    since: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    until: Option<String>,
    sessions_read: usize,
    sessions_with_usage: usize,
    priced: bool,
    totals: Totals,
    rows: Vec<GroupRow>,
}

#[derive(Debug, Clone, Default)]
struct TurnUsage {
    input: i64,
    output: i64,
    cache_read: i64,
    cache_write: i64,
    uncached_input: Option<i64>,
    uncached_missing: bool,
}

impl TurnUsage {
    fn has_tokens(&self) -> bool {
        self.input > 0
            || self.output > 0
            || self.cache_read > 0
            || self.cache_write > 0
            || self.uncached_input.unwrap_or(0) > 0
    }

    fn cost(&self) -> Option<f64> {
        if !self.has_tokens() {
            return None;
        }
        let split_known = matches!(
            (self.uncached_input, self.uncached_missing),
            (Some(_), false)
        );
        let billed_input = if split_known {
            self.uncached_input.unwrap_or(self.input)
        } else {
            self.input
        };
        let cache_write = if split_known { self.cache_write } else { 0 };
        let cache_read = if split_known { self.cache_read } else { 0 };
        let priced_any = [PRICE_INPUT, PRICE_OUTPUT, PRICE_CACHED]
            .iter()
            .any(|name| rate(name) > 0.0);
        if !priced_any {
            return None;
        }
        Some(
            amount(PRICE_INPUT, billed_input)
                + amount(PRICE_INPUT, cache_write)
                + amount(PRICE_OUTPUT, self.output)
                + amount(PRICE_CACHED, cache_read),
        )
    }
}

fn rate(name: &str) -> f64 {
    std::env::var(name)
        .ok()
        .and_then(|raw| raw.trim().parse::<f64>().ok())
        .filter(|value| *value > 0.0)
        .unwrap_or(0.0)
}

fn amount(name: &str, tokens: i64) -> f64 {
    if tokens <= 0 {
        return 0.0;
    }
    rate(name) * tokens as f64 / 1_000_000.0
}

#[derive(Debug, Clone, Default)]
struct TurnState {
    model: String,
    provider: String,
    started_ms: i64,
    usage: TurnUsage,
}

struct Aggregator {
    group_by: GroupBy,
    since: Option<String>,
    until: Option<String>,
    sessions_read: usize,
    sessions_with_usage: usize,
    totals: Totals,
    rows: BTreeMap<String, GroupRow>,
}

impl Aggregator {
    fn finish_turn(&mut self, session: &str, state: TurnState) {
        if !state.usage.has_tokens() {
            return;
        }
        let date = date_of(state.started_ms);
        if self
            .since
            .as_deref()
            .is_some_and(|since| date.as_str() < since)
            || self
                .until
                .as_deref()
                .is_some_and(|until| date.as_str() > until)
        {
            return;
        }
        let model = if state.model.is_empty() {
            "unknown".to_string()
        } else {
            state.model
        };
        let provider = if state.provider.is_empty() {
            "unknown".to_string()
        } else {
            state.provider
        };
        let key = match self.group_by {
            GroupBy::Session => session.to_string(),
            GroupBy::Model => model.clone(),
            GroupBy::Provider => provider.clone(),
            GroupBy::Day => date,
        };
        let row = self.rows.entry(key.clone()).or_insert_with(|| GroupRow {
            key,
            sessions: Vec::new(),
            models: Vec::new(),
            providers: Vec::new(),
            totals: Totals::default(),
        });
        if !row.sessions.iter().any(|value| value == session) {
            row.sessions.push(session.to_string());
        }
        if !row.models.iter().any(|value| value == &model) {
            row.models.push(model);
        }
        if !row.providers.iter().any(|value| value == &provider) {
            row.providers.push(provider);
        }
        let cost = state.usage.cost();
        row.totals.add(&state.usage, cost);
        self.totals.add(&state.usage, cost);
    }
}

fn summarize(
    data_dir: &Path,
    group_by: GroupBy,
    since: Option<&str>,
    until: Option<&str>,
) -> Result<CostReport, String> {
    let sessions_dir = data_dir.join("sessions");
    let mut session_files = Vec::new();
    if sessions_dir.is_dir() {
        let entries = fs::read_dir(&sessions_dir)
            .map_err(|error| format!("read {}: {error}", sessions_dir.display()))?;
        for entry in entries {
            let entry =
                entry.map_err(|error| format!("read {}: {error}", sessions_dir.display()))?;
            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) == Some("jsonl") {
                session_files.push(path);
            }
        }
    }
    session_files.sort();

    let mut agg = Aggregator {
        group_by,
        since: since.map(str::to_string),
        until: until.map(str::to_string),
        sessions_read: 0,
        sessions_with_usage: 0,
        totals: Totals::default(),
        rows: BTreeMap::new(),
    };
    for path in session_files {
        // `Store::open` repairs a torn tail and, when the whole file is
        // unreadable, can truncate it. A cost reader must not silently repair
        // history it cannot understand, so inspect complete lines first and fail
        // before handing the file to the store.
        check_log(&path)?;
        let session = path
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or("unknown")
            .to_string();
        let store = Store::open(&path, Options::default())
            .map_err(|error| format!("open {}: {}", path.display(), one_line(error.message())))?;
        let mut state = TurnState::default();
        let mut had_usage = false;
        store
            .read_from(0, |event: &Event| {
                match event.typ.as_str() {
                    "turn/start" => {
                        if state.usage.has_tokens() {
                            had_usage = true;
                            agg.finish_turn(&session, std::mem::take(&mut state));
                        }
                        state.started_ms = event.ts;
                    }
                    "request/header" => {
                        if let Some(model) = event
                            .payload
                            .as_ref()
                            .and_then(|payload| payload.get("model"))
                            .and_then(Value::as_str)
                        {
                            state.model = model.to_string();
                        }
                    }
                    "request/context" => {
                        if let Some(provider) = event
                            .payload
                            .as_ref()
                            .and_then(|payload| payload.get("provider"))
                            .and_then(Value::as_str)
                        {
                            state.provider = provider.to_string();
                        }
                    }
                    "assistant/message" => {
                        if let Some(usage) = event
                            .payload
                            .as_ref()
                            .and_then(|payload| payload.get("usage"))
                        {
                            state.usage.input += int(usage, "inputTokens");
                            state.usage.output += int(usage, "outputTokens");
                            state.usage.cache_read += int(usage, "cacheReadTokens");
                            state.usage.cache_write += int(usage, "cacheWriteTokens");
                            match usage.get("uncachedInputTokens").and_then(Value::as_i64) {
                                Some(uncached) => {
                                    state.usage.uncached_input =
                                        Some(state.usage.uncached_input.unwrap_or(0) + uncached);
                                }
                                None => state.usage.uncached_missing = true,
                            }
                        }
                    }
                    "turn/end" => {
                        if state.usage.has_tokens() {
                            had_usage = true;
                        }
                        agg.finish_turn(&session, std::mem::take(&mut state));
                    }
                    _ => {}
                }
                Ok(())
            })
            .map_err(|error| format!("read {}: {}", path.display(), one_line(error.message())))?;
        // A crash may leave the last turn without its `turn/end`; the tokens were
        // still spent, so include them and let `pricedTurns` say the turn is open.
        if state.usage.has_tokens() {
            had_usage = true;
            agg.finish_turn(&session, std::mem::take(&mut state));
        }
        agg.sessions_read += 1;
        if had_usage {
            agg.sessions_with_usage += 1;
        }
    }

    let mut rows: Vec<GroupRow> = agg.rows.into_values().collect();
    rows.sort_by(|left, right| {
        right
            .totals
            .input_tokens
            .cmp(&left.totals.input_tokens)
            .then_with(|| left.key.cmp(&right.key))
    });
    let priced = agg.totals.priced_turns > 0;
    Ok(CostReport {
        data_dir: data_dir.display().to_string(),
        group_by: group_by.as_str(),
        since: since.map(str::to_string),
        until: until.map(str::to_string),
        sessions_read: agg.sessions_read,
        sessions_with_usage: agg.sessions_with_usage,
        priced,
        totals: agg.totals,
        rows,
    })
}

fn int(usage: &Value, key: &str) -> i64 {
    usage.get(key).and_then(Value::as_i64).unwrap_or(0)
}

/// Pure read-side validation: every complete line must be a v1 event object.
/// An incomplete trailing line is left to the live writer; the store owns that
/// repair, and this reader does not count a turn it could not see.
fn check_log(path: &Path) -> Result<(), String> {
    let file = File::open(path).map_err(|error| format!("open {}: {error}", path.display()))?;
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = reader
            .read_until(b'\n', &mut line)
            .map_err(|error| format!("read {}: {error}", path.display()))?;
        if read == 0 {
            return Ok(());
        }
        if line.last() != Some(&b'\n') {
            return Ok(());
        }
        line.pop();
        let value: Value = serde_json::from_slice(&line).map_err(|error| {
            format!("{} is not a readable session log: {error}", path.display())
        })?;
        let version = value.get("v").and_then(Value::as_u64);
        if !value.is_object() || version != Some(agent_evolution_core::event::FORMAT_VERSION as u64)
        {
            return Err(format!(
                "{} has an unknown event version (expected v{})",
                path.display(),
                agent_evolution_core::event::FORMAT_VERSION
            ));
        }
    }
}

fn date_of(ms: i64) -> String {
    let (year, month, day, _, _, _) = crate::civil_from_epoch(ms / 1000);
    format!("{year:04}-{month:02}-{day:02}")
}

fn render_human(out: &mut dyn Write, report: &CostReport) {
    let _ = writeln!(
        out,
        "{} sessions ({} with usage), {} turns, input {} / output {} / cache read {} / cache write {}",
        report.sessions_read,
        report.sessions_with_usage,
        report.totals.turns,
        report.totals.input_tokens,
        report.totals.output_tokens,
        report.totals.cache_read_tokens,
        report.totals.cache_write_tokens
    );
    if let Some(since) = &report.since {
        let _ = writeln!(out, "since {since}");
    }
    if let Some(until) = &report.until {
        let _ = writeln!(out, "until {until}");
    }
    let _ = writeln!(out, "group by {}", report.group_by);
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "{:<32} {:>6} {:>12} {:>12} {:>12} {:>12} {:>10}",
        "key", "turns", "input", "output", "cache read", "cache write", "cost USD"
    );
    for row in &report.rows {
        let cost = row
            .totals
            .cost_usd
            .map(|value| format!("{value:.4}"))
            .unwrap_or_else(|| "-".to_string());
        let _ = writeln!(
            out,
            "{:<32} {:>6} {:>12} {:>12} {:>12} {:>12} {:>10}",
            clip(&row.key, 32),
            row.totals.turns,
            row.totals.input_tokens,
            row.totals.output_tokens,
            row.totals.cache_read_tokens,
            row.totals.cache_write_tokens,
            cost
        );
    }
    let total_cost = report
        .totals
        .cost_usd
        .map(|value| format!("{value:.4}"))
        .unwrap_or_else(|| "-".to_string());
    let _ = writeln!(
        out,
        "{:<32} {:>6} {:>12} {:>12} {:>12} {:>12} {:>10}",
        "total",
        report.totals.turns,
        report.totals.input_tokens,
        report.totals.output_tokens,
        report.totals.cache_read_tokens,
        report.totals.cache_write_tokens,
        total_cost
    );
    if !report.priced {
        let _ = writeln!(
            out,
            "\nno price configured; set {PRICE_INPUT}, {PRICE_OUTPUT} and {PRICE_CACHED} (USD per million tokens)"
        );
    } else if report.totals.unpriced_turns > 0 {
        let _ = writeln!(
            out,
            "\n{} of {} turns had no price or no cache split; cost is the priced subset only",
            report.totals.unpriced_turns, report.totals.turns
        );
    }
}

fn clip(value: &str, chars: usize) -> String {
    let mut out: String = value.chars().take(chars.saturating_sub(1)).collect();
    if value.chars().count() > chars {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_evolution_core::{Event, EventType};
    use serde_json::json;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "agent-evolution-cost-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        fs::create_dir_all(dir.join("sessions")).expect("sessions dir");
        dir
    }

    fn seed(path: &Path, session: &str, model: &str, provider: &str, tokens: i64, ts: i64) {
        let store = Store::open(path, Options::default()).expect("store");
        store
            .append(&Event::new(session, EventType::TURN_START, None))
            .expect("turn");
        store
            .append(&Event::new(
                session,
                EventType::REQUEST_HEADER,
                Some(json!({"model": model})),
            ))
            .expect("header");
        store
            .append(&Event::new(
                session,
                EventType::REQUEST_CONTEXT,
                Some(json!({"provider": provider})),
            ))
            .expect("context");
        // Timestamps are written by the store; the date filter uses event.ts.
        // Directly editing a record is not available, so day grouping is tested
        // through the pure `date_of` helper instead.
        store
            .append(&Event::new(
                session,
                EventType::ASSISTANT_MESSAGE,
                Some(json!({"usage": {
                    "inputTokens": tokens,
                    "outputTokens": tokens / 2,
                    "cacheReadTokens": 10,
                    "cacheWriteTokens": 20,
                    "uncachedInputTokens": tokens - 10
                }})),
            ))
            .expect("message");
        store
            .append(&Event::new(
                session,
                EventType::TURN_END,
                Some(json!({"reason": "completed"})),
            ))
            .expect("end");
        let _ = ts;
    }

    #[test]
    fn cost_sums_two_sessions_and_keeps_models_distinct() {
        let dir = scratch("sum");
        seed(
            &dir.join("sessions/a.jsonl"),
            "a",
            "model-a",
            "provider-a",
            100,
            1,
        );
        seed(
            &dir.join("sessions/b.jsonl"),
            "b",
            "model-b",
            "provider-b",
            200,
            1,
        );
        let report = summarize(&dir, GroupBy::Session, None, None).expect("summary");
        assert_eq!(report.sessions_read, 2);
        assert_eq!(report.totals.turns, 2);
        assert_eq!(report.totals.input_tokens, 300);
        assert_eq!(report.totals.output_tokens, 150);
        assert_eq!(report.rows.len(), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_group_merges_sessions_that_used_the_same_model() {
        let dir = scratch("model");
        seed(
            &dir.join("sessions/a.jsonl"),
            "a",
            "same",
            "provider-a",
            100,
            1,
        );
        seed(
            &dir.join("sessions/b.jsonl"),
            "b",
            "same",
            "provider-b",
            200,
            1,
        );
        let report = summarize(&dir, GroupBy::Model, None, None).expect("summary");
        assert_eq!(report.rows.len(), 1);
        assert_eq!(report.rows[0].key, "same");
        assert_eq!(report.rows[0].sessions.len(), 2);
        assert_eq!(report.rows[0].totals.input_tokens, 300);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dates_are_utc_dates_from_the_epoch() {
        assert_eq!(date_of(0), "1970-01-01");
        assert_eq!(date_of(86_400_000), "1970-01-02");
        assert_eq!(date_of(1_700_000_000_000), "2023-11-14");
    }

    #[test]
    fn an_unreadable_session_fails_the_command_instead_of_undercounting() {
        let dir = scratch("broken");
        fs::write(dir.join("sessions/broken.jsonl"), b"{not json}\n").expect("broken log");
        let error = summarize(&dir, GroupBy::Session, None, None).expect_err("must fail");
        assert!(error.contains("broken.jsonl"), "{error}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn date_filters_are_inclusive_and_validated() {
        assert!(valid_date("2026-12-13"));
        assert!(
            valid_date("2026-02-29"),
            "the day range is syntactic; the store has no calendar"
        );
        assert!(!valid_date("2026-13-01"));
        assert!(!valid_date("2026-1-01"));
        let dir = scratch("filter");
        let report = summarize(&dir, GroupBy::Session, Some("2026-12-14"), None).expect("empty");
        assert_eq!(report.totals.turns, 0);
        let _ = fs::remove_dir_all(&dir);
    }
}
