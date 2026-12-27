//! `h-agent trace` — a read-only summary and timeline of one session log.
//!
//! The event log is already the trace; this command makes it legible without
//! pretending to be a second source of truth. It reads the records in order,
//! counts what is there and what is missing, and prints a deterministic report.
//! Unknown event types are data (counted, never interpreted); an unknown format
//! version is an error (the log is not ours to read).

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use h_agent_core::event::FORMAT_VERSION;
use h_agent_core::Event;
use serde::Serialize;
use serde_json::Value;

use crate::{default_data_dir, one_line, EXIT_FAILURE, EXIT_OK, EXIT_USAGE};

pub const USAGE: &str = "usage: h-agent trace <sessionId> [flags]

Print a summary and timeline of one session log. Read-only for the session log:
the command never appends a record.

Flags:
  --json              print one JSON object instead of the human report
  --summary           omit the event timeline (and its JSON rows)
  --data-dir <dir>    read sessions from <dir> instead of config.json's dataDir
  --data-log <file>   export data_inspect/data_query calls and results as JSONL
  --force             overwrite an existing --data-log file

exit: 0 report written, 1 session log missing or unreadable, 2 usage error
";

struct Options {
    session: String,
    json: bool,
    summary_only: bool,
    data_dir: Option<PathBuf>,
    data_log: Option<PathBuf>,
    force: bool,
}

fn parse(args: &[String], stderr: &mut dyn Write) -> Result<Options, i32> {
    let mut session: Option<String> = None;
    let mut json = false;
    let mut summary_only = false;
    let mut data_dir: Option<PathBuf> = None;
    let mut data_log: Option<PathBuf> = None;
    let mut force = false;
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        index += 1;
        match arg.as_str() {
            "--json" => json = true,
            "--summary" => summary_only = true,
            "--force" => force = true,
            "--data-dir" => {
                let Some(value) = args.get(index) else {
                    let _ = writeln!(stderr, "h-agent trace: --data-dir needs a value\n\n{USAGE}");
                    return Err(EXIT_USAGE);
                };
                data_dir = Some(PathBuf::from(value));
                index += 1;
            }
            "--data-log" => {
                let Some(value) = args.get(index) else {
                    let _ = writeln!(stderr, "h-agent trace: --data-log needs a value\n\n{USAGE}");
                    return Err(EXIT_USAGE);
                };
                data_log = Some(PathBuf::from(value));
                index += 1;
            }
            other if other.starts_with('-') => {
                let _ = writeln!(stderr, "h-agent trace: unknown flag {other:?}\n\n{USAGE}");
                return Err(EXIT_USAGE);
            }
            other => {
                if session.is_some() {
                    let _ = writeln!(
                        stderr,
                        "h-agent trace: expected exactly one session id\n\n{USAGE}"
                    );
                    return Err(EXIT_USAGE);
                }
                session = Some(other.to_string());
            }
        }
    }
    let Some(session) = session else {
        let _ = writeln!(stderr, "h-agent trace: a session id is required\n\n{USAGE}");
        return Err(EXIT_USAGE);
    };
    if session.is_empty() || session == ".." || session.contains('/') || session.contains('\\') {
        let _ = writeln!(
            stderr,
            "h-agent trace: invalid session id {session:?}\n\n{USAGE}"
        );
        return Err(EXIT_USAGE);
    }
    if force && data_log.is_none() {
        let _ = writeln!(stderr, "h-agent trace: --force needs --data-log\n\n{USAGE}");
        return Err(EXIT_USAGE);
    }
    if data_log
        .as_deref()
        .is_some_and(|path| path.as_os_str().is_empty())
    {
        let _ = writeln!(stderr, "h-agent trace: --data-log path is empty\n\n{USAGE}");
        return Err(EXIT_USAGE);
    }
    Ok(Options {
        session,
        json,
        summary_only,
        data_dir,
        data_log,
        force,
    })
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
            Err(err) => {
                let _ = writeln!(
                    stderr,
                    "h-agent trace: read config: {}",
                    one_line(err.message())
                );
                return EXIT_FAILURE;
            }
        },
    };
    let path = data_dir
        .join("sessions")
        .join(format!("{}.jsonl", options.session));
    if !path.is_file() {
        let _ = writeln!(
            stderr,
            "h-agent trace: no such session log: {}",
            path.display()
        );
        return EXIT_FAILURE;
    }
    let collect_timeline = !options.summary_only;
    let collect_events = options.data_log.is_some() || (options.json && collect_timeline);
    let data = match read_trace(&path, &options.session, collect_timeline, collect_events) {
        Ok(data) => data,
        Err(message) => {
            let _ = writeln!(stderr, "h-agent trace: {message}");
            return EXIT_FAILURE;
        }
    };
    let mut exported: Option<DataLogInfo> = None;
    if let Some(target) = options.data_log.as_deref() {
        if target.exists() && !options.force {
            let _ = writeln!(
                stderr,
                "h-agent trace: data log already exists: {} (pass --force to overwrite)",
                target.display()
            );
            return EXIT_FAILURE;
        }
        let records = extract_data_log(&options.session, &data.events);
        if let Err(message) = write_data_log(target, &records) {
            let _ = writeln!(stderr, "h-agent trace: {message}");
            return EXIT_FAILURE;
        }
        exported = Some(DataLogInfo {
            path: target.to_string_lossy().into_owned(),
            records: records.len(),
        });
    }
    if options.json {
        let doc = JsonTrace {
            session: data.session,
            path: path.to_string_lossy().into_owned(),
            summary: data.summary,
            timeline: collect_timeline.then_some(data.timeline),
            events: collect_events.then_some(data.events),
            data_log: exported.clone(),
        };
        return crate::write_json(stdout, stderr, "h-agent trace", &doc);
    }
    render_human(stdout, &data, &path, options.summary_only);
    if let Some(info) = exported {
        let _ = writeln!(
            stdout,
            "data log: {} record(s) -> {}",
            info.records, info.path
        );
    }
    EXIT_OK
}

const DATA_TOOLS: [&str; 2] = ["data_inspect", "data_query"];

/// One call/result pair exported for the data tools. The pair is joined by
/// `callId`; a call with no result keeps `resultSeq`/`ok`/`output` absent so
/// an interrupted run stays visible instead of being dropped.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DataLogRecord {
    v: u8,
    session: String,
    call_id: String,
    tool: String,
    turn: u32,
    step: u32,
    call_seq: u64,
    args: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    result_seq: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ok: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    meta: Option<Value>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DataLogInfo {
    path: String,
    records: usize,
}

fn extract_data_log(session: &str, events: &[Event]) -> Vec<DataLogRecord> {
    let mut records: Vec<DataLogRecord> = Vec::new();
    let mut index: BTreeMap<String, usize> = BTreeMap::new();
    for event in events {
        let Some(payload) = event.payload.as_ref() else {
            continue;
        };
        if event.typ == "tool/call" {
            let tool = payload.get("tool").and_then(Value::as_str).unwrap_or("");
            if !DATA_TOOLS.contains(&tool) {
                continue;
            }
            let call_id = payload
                .get("callId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let position = records.len();
            if !call_id.is_empty() {
                index.entry(call_id.clone()).or_insert(position);
            }
            records.push(DataLogRecord {
                v: 1,
                session: session.to_string(),
                call_id,
                tool: tool.to_string(),
                turn: event.turn,
                step: event.step,
                call_seq: event.seq,
                args: payload.get("args").cloned().unwrap_or(Value::Null),
                result_seq: None,
                ok: None,
                code: None,
                output: None,
                meta: None,
            });
        } else if event.typ == "tool/result" {
            let call_id = payload
                .get("callId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let tool = payload.get("tool").and_then(Value::as_str).unwrap_or("");
            let position = index.get(&call_id).copied().or_else(|| {
                if !DATA_TOOLS.contains(&tool) {
                    return None;
                }
                let position = records.len();
                if !call_id.is_empty() {
                    index.insert(call_id.clone(), position);
                }
                records.push(DataLogRecord {
                    v: 1,
                    session: session.to_string(),
                    call_id: call_id.clone(),
                    tool: tool.to_string(),
                    turn: event.turn,
                    step: event.step,
                    call_seq: 0,
                    args: Value::Null,
                    result_seq: None,
                    ok: None,
                    code: None,
                    output: None,
                    meta: None,
                });
                Some(position)
            });
            if let Some(position) = position {
                let record = &mut records[position];
                record.result_seq = Some(event.seq);
                record.ok = payload.get("ok").and_then(Value::as_bool);
                record.code = payload
                    .get("code")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                record.output = payload
                    .get("output")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                record.meta = payload
                    .get("meta")
                    .filter(|value| value.is_object())
                    .cloned();
            }
        }
    }
    records
}

fn write_data_log(path: &Path, records: &[DataLogRecord]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            fs::create_dir_all(parent).map_err(|error| {
                format!(
                    "cannot create data log directory {}: {error}",
                    parent.display()
                )
            })?;
        }
    }
    let mut body = String::new();
    for record in records {
        body.push_str(
            &serde_json::to_string(record)
                .map_err(|error| format!("cannot encode data log record: {error}"))?,
        );
        body.push('\n');
    }
    fs::write(path, body)
        .map_err(|error| format!("cannot write data log {}: {error}", path.display()))
}

/// The report for one log. Kept separate from `run` so tests can feed a file
/// without setting a process-global data directory.
#[derive(Debug, Clone)]
struct TraceData {
    session: String,
    summary: Summary,
    timeline: Vec<TimelineRow>,
    events: Vec<Event>,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct Summary {
    events: usize,
    first_seq: Option<u64>,
    last_seq: Option<u64>,
    turns: usize,
    steps: usize,
    tool_calls: usize,
    tool_errors: usize,
    errors: usize,
    failed_turns: usize,
    cancelled_turns: usize,
    approvals: usize,
    hook_rewrites: usize,
    unknown_types: usize,
    seq_gaps: usize,
    partial_tail: bool,
    tokens: Tokens,
    prefix: Prefix,
    prune: Prune,
    /// The authority the session's requests went to, when the log names one.
    /// Not an id: `request/context` records the same label the agent prints.
    #[serde(skip_serializing_if = "Option::is_none")]
    provider: Option<String>,
    /// The policy the requests were actually built under, as `request/context`
    /// recorded it. Absent in logs written before these members existed, which
    /// is why rendering falls back to the built-in table for those.
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_scope: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_rewrite: Option<bool>,
    tools: Vec<ToolStat>,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct Tokens {
    input: i64,
    output: i64,
    cache_read: i64,
    cache_write: i64,
    uncached_input: i64,
    /// Whether any usage report carried `uncachedInputTokens` at all.
    ///
    /// A zero that was reported and a zero that was absent are different
    /// facts, and the difference decides whether [`Tokens::hit`] may be shown.
    #[serde(skip)]
    uncached_seen: bool,
    /// `cacheRead / (cacheRead + uncachedInput)`, absent when no report carried
    /// the split.
    ///
    /// Never falls back to `inputTokens` as a denominator: the two major APIs
    /// disagree about whether it includes the cached part, so the ratio would
    /// drift with a field that has nothing to do with caching.
    #[serde(skip_serializing_if = "Option::is_none")]
    hit: Option<f64>,
}

/// Prompt-prefix drift, as the log itself records it.
///
/// The inputs are the ones the loop already writes every step: the system
/// fingerprint from `request/context`, and the tool names plus message count
/// from `llm/call`. This struct only compares consecutive requests — it adds no
/// new event and no new field to the writer.
#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct Prefix {
    /// Requests that were actually sent (`llm/call` rows). Zero means nothing
    /// was compared — not that nothing drifted.
    requests: usize,
    /// Requests whose prefix differed from the one before.
    breaks: usize,
    /// Requests whose history got *shorter*: a compaction or a hidden range.
    compaction: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    first: Option<Break>,
}

/// What the request-level tool-result trim did across the session.
///
/// This is the transient trim (`request/context.pruned`), not a compaction:
/// compaction is a durable `context/compressed` block and is already counted in
/// [`Prefix::compaction`]. Counting both here would conflate "the log got
/// shorter" with "this request carried less".
#[derive(Debug, Clone, Copy, Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct Prune {
    /// Requests that carried a trimmed history.
    requests: usize,
    results: usize,
    bytes_saved: usize,
    /// Requests where a trim was configured but the cache policy refused it.
    blocked_requests: usize,
}

/// The first break, so a reader knows where to look.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Break {
    turn: u32,
    step: u32,
    /// `system`, `tools 24→25`, or both joined with `+`.
    reason: String,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct ToolStat {
    name: String,
    calls: usize,
    errors: usize,
    duration_ms: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct TimelineRow {
    seq: u64,
    turn: u32,
    step: u32,
    #[serde(rename = "type")]
    typ: String,
    summary: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct JsonTrace {
    session: String,
    path: String,
    summary: Summary,
    #[serde(skip_serializing_if = "Option::is_none")]
    timeline: Option<Vec<TimelineRow>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    events: Option<Vec<Event>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    data_log: Option<DataLogInfo>,
}

fn read_trace(
    path: &Path,
    expected_session: &str,
    collect_timeline: bool,
    collect_events: bool,
) -> Result<TraceData, String> {
    let mut stream = RecordStream::open(path, expected_session)?;
    let mut data = build_trace_from(
        expected_session.to_string(),
        || stream.next(),
        false,
        collect_timeline,
        collect_events,
    )?;
    data.summary.partial_tail = stream.partial_tail();
    Ok(data)
}

/// A log read one record at a time. Shared by `h-agent trace` and `h-agent pr`:
/// both need the same strict version/session check, both must treat an
/// incomplete final line as data to report rather than bytes to repair, and
/// neither should have to hold the whole file before folding it.
pub(crate) struct RecordStream {
    path: PathBuf,
    expected_session: String,
    reader: BufReader<File>,
    line: Vec<u8>,
    line_no: usize,
    partial_tail: bool,
    done: bool,
}

impl RecordStream {
    pub(crate) fn open(path: &Path, expected_session: &str) -> Result<Self, String> {
        let file =
            File::open(path).map_err(|err| format!("{path}: {err}", path = path.display()))?;
        Ok(Self {
            path: path.to_path_buf(),
            expected_session: expected_session.to_string(),
            reader: BufReader::new(file),
            line: Vec::new(),
            line_no: 0,
            partial_tail: false,
            done: false,
        })
    }

    pub(crate) fn next(&mut self) -> Result<Option<Event>, String> {
        if self.done {
            return Ok(None);
        }
        loop {
            self.line.clear();
            self.line_no += 1;
            let read = self
                .reader
                .read_until(b'\n', &mut self.line)
                .map_err(|err| format!("{}: {err}", self.path.display()))?;
            if read == 0 {
                self.done = true;
                return Ok(None);
            }
            let has_newline = self.line.last() == Some(&b'\n');
            let raw = if has_newline {
                &self.line[..self.line.len() - 1]
            } else {
                &self.line[..]
            };
            let text = std::str::from_utf8(raw).map_err(|err| {
                format!(
                    "{path}: line {line}: {err}",
                    path = self.path.display(),
                    line = self.line_no
                )
            })?;
            let line = text.trim();
            if line.is_empty() {
                continue;
            }
            if !has_newline {
                // A live writer can be between `write` and the newline. Do not
                // interpret a record that is not complete, and say so.
                self.partial_tail = true;
                self.done = true;
                return Ok(None);
            }
            let event: Event = serde_json::from_str(line).map_err(|err| {
                format!(
                    "{path}: line {line}: {err}",
                    path = self.path.display(),
                    line = self.line_no
                )
            })?;
            if event.v != FORMAT_VERSION {
                return Err(format!(
                    "{path}: line {line}: format version {} is not {FORMAT_VERSION}",
                    event.v,
                    path = self.path.display(),
                    line = self.line_no
                ));
            }
            if event.session != self.expected_session {
                return Err(format!(
                    "{path}: line {line}: session {:?} is not {:?}",
                    event.session,
                    self.expected_session,
                    path = self.path.display(),
                    line = self.line_no
                ));
            }
            return Ok(Some(event));
        }
    }

    pub(crate) fn partial_tail(&self) -> bool {
        self.partial_tail
    }
}

/// One request as the wire saw it: the system fingerprint from
/// `request/context`, and the tool names plus message count from `llm/call`.
/// `messages` is here to tell an append from a rewrite, not to be compared for
/// equality.
struct LastRequest {
    fingerprint: Option<String>,
    /// Digest of the whole tool table, when the writer recorded one. `None` on
    /// logs from before the member existed, which is why absence never counts
    /// as "edited" or as "unchanged".
    tools_fingerprint: Option<String>,
    tools: Vec<String>,
    messages: i64,
}

/// How the tool table moved between two requests, as a phrase a reader can act
/// on: `tools +present -shell`, or `tools reordered`.
///
/// The names matter, not the count: replacing one tool with another leaves the
/// count where it was and still rewrites the prefix.
fn tools_change(previous: &[String], current: &[String]) -> Option<String> {
    if previous == current {
        return None;
    }
    let added: Vec<&str> = current
        .iter()
        .filter(|name| !previous.contains(name))
        .map(String::as_str)
        .collect();
    let removed: Vec<&str> = previous
        .iter()
        .filter(|name| !current.contains(name))
        .map(String::as_str)
        .collect();
    if added.is_empty() && removed.is_empty() {
        return Some("tools reordered".to_string());
    }
    let mut parts: Vec<String> = Vec::new();
    for name in added.iter().take(3) {
        parts.push(format!("+{name}"));
    }
    if added.len() > 3 {
        parts.push(format!("+{} more", added.len() - 3));
    }
    for name in removed.iter().take(3) {
        parts.push(format!("-{name}"));
    }
    if removed.len() > 3 {
        parts.push(format!("-{} more", removed.len() - 3));
    }
    Some(format!("tools {}", parts.join(" ")))
}

fn build_trace_from<F>(
    session: String,
    mut next: F,
    partial_tail: bool,
    collect_timeline: bool,
    collect_events: bool,
) -> Result<TraceData, String>
where
    F: FnMut() -> Result<Option<Event>, String>,
{
    let mut summary = Summary {
        partial_tail,
        ..Summary::default()
    };
    let mut tools: BTreeMap<String, ToolStat> = BTreeMap::new();
    let mut call_names: BTreeMap<String, String> = BTreeMap::new();
    let mut previous_seq: Option<u64> = None;
    let mut last_request: Option<LastRequest> = None;
    let mut pending_fingerprint: Option<String> = None;
    let mut pending_tools_fingerprint: Option<String> = None;
    let mut timeline = Vec::new();
    let mut events = Vec::new();
    while let Some(event) = next()? {
        summary.events += 1;
        summary.first_seq.get_or_insert(event.seq);
        summary.last_seq = Some(event.seq);
        if let Some(previous) = previous_seq {
            if event.seq != previous.saturating_add(1) {
                summary.seq_gaps += 1;
            }
        }
        previous_seq = Some(event.seq);
        if !event.known() {
            summary.unknown_types += 1;
        }
        if event.typ == "turn/start" {
            summary.turns += 1;
        }
        if event.typ == "step/start" {
            summary.steps += 1;
        }
        if event.typ == "error" {
            summary.errors += 1;
        }
        if event.typ == "approval/request" {
            summary.approvals += 1;
        }
        if event.typ == "hook/rewrite" {
            summary.hook_rewrites += 1;
        }
        if event.typ == "turn/end" {
            match event.payload.as_ref().and_then(|p| p.get("reason")) {
                Some(reason) if reason.as_str() == Some("error") => summary.failed_turns += 1,
                Some(reason) if reason.as_str() == Some("cancelled") => {
                    summary.cancelled_turns += 1
                }
                _ => {}
            }
        }
        if event.typ == "assistant/message" {
            if let Some(usage) = event.payload.as_ref().and_then(|p| p.get("usage")) {
                summary.tokens.input += number(usage.get("inputTokens"));
                summary.tokens.output += number(usage.get("outputTokens"));
                summary.tokens.cache_read += number(usage.get("cacheReadTokens"));
                summary.tokens.cache_write += number(usage.get("cacheWriteTokens"));
                summary.tokens.uncached_input += number(usage.get("uncachedInputTokens"));
                // Presence, not magnitude: a reported zero and an absent field
                // are different facts, and only one of them supports a ratio.
                if usage.get("uncachedInputTokens").is_some() {
                    summary.tokens.uncached_seen = true;
                }
            }
        }
        if event.typ == "request/context" {
            let payload = event.payload.as_ref();
            if summary.provider.is_none() {
                let provider = payload
                    .and_then(|p| p.get("provider"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !provider.is_empty() {
                    summary.provider = Some(provider.to_string());
                }
            }
            // Held until the matching `llm/call`, so one request is compared
            // once, with both halves of its prefix known.
            pending_fingerprint = Some(
                payload
                    .and_then(|p| p.get("systemFingerprint"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            );
            pending_tools_fingerprint = payload
                .and_then(|p| p.get("toolsFingerprint"))
                .and_then(Value::as_str)
                .filter(|digest| !digest.is_empty())
                .map(str::to_string);
            if let Some(p) = payload {
                summary.cache_mode = p
                    .get("cacheMode")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or(summary.cache_mode.take());
                summary.cache_scope = p
                    .get("cacheScope")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or(summary.cache_scope.take());
                summary.cache_rewrite = p
                    .get("cacheRewrite")
                    .and_then(Value::as_bool)
                    .or(summary.cache_rewrite);
                if p.get("pruned").is_some() {
                    summary.prune.requests += 1;
                }
                summary.prune.results += number(p.get("pruned")) as usize;
                summary.prune.bytes_saved += number(p.get("prunedBytes")) as usize;
                if p.get("pruneBlocked").and_then(Value::as_bool) == Some(true) {
                    summary.prune.blocked_requests += 1;
                }
            }
        }
        if event.typ == "llm/call" {
            let payload = event.payload.as_ref();
            let tools: Vec<String> = payload
                .and_then(|p| p.get("tools"))
                .and_then(Value::as_array)
                .map(|names| {
                    names
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let messages = number(payload.and_then(|p| p.get("messages")));
            summary.prefix.requests += 1;
            if let Some(previous) = &last_request {
                // The system prompt and the tool table sit *above* the first
                // message on the wire, so a change in either rewrites the whole
                // prefix. A longer history does not: it only appends.
                let mut reasons: Vec<String> = Vec::new();
                if let (Some(before), Some(now)) = (
                    previous.fingerprint.as_deref(),
                    pending_fingerprint.as_deref(),
                ) {
                    if before != now {
                        reasons.push("system".to_string());
                    }
                }
                match tools_change(&previous.tools, &tools) {
                    Some(change) => reasons.push(change),
                    // Same names, different table: someone edited a description
                    // or a schema. Only claimed when both rows carried a digest,
                    // because absence on one side is "not recorded", not "same".
                    None => {
                        if let (Some(before), Some(now)) = (
                            previous.tools_fingerprint.as_deref(),
                            pending_tools_fingerprint.as_deref(),
                        ) {
                            if before != now {
                                reasons.push("tools edited".to_string());
                            }
                        }
                    }
                }
                if !reasons.is_empty() {
                    summary.prefix.breaks += 1;
                    if summary.prefix.first.is_none() {
                        summary.prefix.first = Some(Break {
                            turn: event.turn,
                            step: event.step,
                            reason: reasons.join("+"),
                        });
                    }
                } else if messages < previous.messages {
                    // History shrank: a compaction or a hidden range. It is a
                    // rewrite by design, so it is counted apart from drift.
                    summary.prefix.compaction += 1;
                }
            }
            last_request = Some(LastRequest {
                fingerprint: pending_fingerprint.take(),
                tools_fingerprint: pending_tools_fingerprint.take(),
                tools,
                messages,
            });
        }
        if event.typ == "tool/call" {
            summary.tool_calls += 1;
            if let Some(payload) = &event.payload {
                let name = payload
                    .get("tool")
                    .and_then(Value::as_str)
                    .unwrap_or("?")
                    .to_string();
                if let Some(call_id) = payload.get("callId").and_then(Value::as_str) {
                    call_names.insert(call_id.to_string(), name.clone());
                }
                tools
                    .entry(name.clone())
                    .or_insert_with(|| ToolStat {
                        name,
                        ..ToolStat::default()
                    })
                    .calls += 1;
            }
        }
        if event.typ == "tool/result" {
            let payload = event.payload.as_ref();
            let name = payload
                .and_then(|p| p.get("tool"))
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| {
                    payload
                        .and_then(|p| p.get("callId"))
                        .and_then(Value::as_str)
                        .and_then(|id| call_names.get(id).cloned())
                })
                .unwrap_or_else(|| "?".to_string());
            let ok = payload
                .and_then(|p| p.get("ok"))
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let duration = payload
                .and_then(|p| p.get("meta"))
                .and_then(|m| m.get("durationMs"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let stat = tools.entry(name.clone()).or_insert_with(|| ToolStat {
                name,
                ..ToolStat::default()
            });
            if !ok {
                stat.errors += 1;
                summary.tool_errors += 1;
            }
            stat.duration_ms += duration;
        }
        if collect_timeline {
            timeline.push(TimelineRow {
                seq: event.seq,
                turn: event.turn,
                step: event.step,
                typ: event.typ.clone(),
                summary: summarize(&event),
            });
        }
        if collect_events {
            events.push(event);
        }
    }
    summary.tools = tools.into_values().collect();
    summary
        .tools
        .sort_by(|a, b| b.calls.cmp(&a.calls).then_with(|| a.name.cmp(&b.name)));
    // The ratio is computed once, here, from the summed counters. Doing it per
    // report and averaging would weight a one-line report like a 200k-token one.
    if summary.tokens.uncached_seen {
        let denominator = summary.tokens.cache_read + summary.tokens.uncached_input;
        if denominator > 0 {
            summary.tokens.hit = Some(summary.tokens.cache_read as f64 / denominator as f64);
        }
    }
    Ok(TraceData {
        session,
        summary,
        timeline,
        events,
    })
}

#[cfg(test)]
fn build_trace(session: String, events: Vec<Event>, partial_tail: bool) -> TraceData {
    let mut iter = events.into_iter();
    build_trace_from(session, || Ok(iter.next()), partial_tail, true, true)
        .expect("an in-memory trace cannot fail")
}

fn number(value: Option<&Value>) -> i64 {
    value.and_then(Value::as_i64).unwrap_or(0)
}

fn summarize(event: &Event) -> String {
    let payload = event.payload.as_ref();
    match event.typ.as_str() {
        "session/start" => format!(
            "workspace={} model={}",
            field(payload, "workspace"),
            field(payload, "model")
        ),
        "session/end" => format!("reason={}", field(payload, "reason")),
        "session/system" => format!(
            "system {} bytes",
            number(payload.and_then(|p| p.get("bytes"))),
        ),
        "turn/start" => "turn start".to_string(),
        "turn/end" => format!(
            "reason={} steps={}",
            field(payload, "reason"),
            field(payload, "steps")
        ),
        "step/start" => format!("model={}", field(payload, "model")),
        "step/end" => format!("reason={}", field(payload, "reason")),
        "request/header" => format!(
            "reason={} model={}",
            field(payload, "reason"),
            field(payload, "model")
        ),
        "request/context" => format!(
            "model={} maxTokens={} systemBytes={}",
            field(payload, "model"),
            field(payload, "maxTokens"),
            field(payload, "systemBytes")
        ),
        "llm/call" => format!(
            "model={} messages={} tools={}",
            field(payload, "model"),
            field(payload, "messages"),
            clip(payload, "tools")
        ),
        "user/message" => format!("text={}", clip(payload, "text")),
        "assistant/message" => format!(
            "text={} stop={}",
            clip(payload, "text"),
            field(payload, "stopReason")
        ),
        "tool/call" => format!(
            "tool={} args={}",
            field(payload, "tool"),
            clip(payload, "args")
        ),
        "tool/result" => {
            let ok = payload.and_then(|p| p.get("ok")).and_then(Value::as_bool);
            let code = payload
                .and_then(|p| p.get("code"))
                .and_then(Value::as_str)
                .map(|c| format!(" code={c}"))
                .unwrap_or_default();
            let duration = payload
                .and_then(|p| p.get("meta"))
                .and_then(|m| m.get("durationMs"))
                .and_then(Value::as_i64)
                .map(|d| format!(" {d}ms"))
                .unwrap_or_default();
            format!(
                "tool={} ok={}{code}{duration}",
                field(payload, "tool"),
                ok.map(|b| b.to_string()).unwrap_or_else(|| "?".into())
            )
        }
        "approval/request" => format!(
            "tool={} reason={}",
            field(payload, "tool"),
            clip(payload, "reason")
        ),
        "approval/decision" => format!(
            "decision={} by={} note={}",
            field(payload, "decision"),
            field(payload, "decidedBy"),
            clip(payload, "note")
        ),
        "error" => format!(
            "code={} message={}",
            field(payload, "code"),
            clip(payload, "message")
        ),
        "hook/rewrite" => format!(
            "phase={} hook={} changed={} call={}",
            field(payload, "phase"),
            field(payload, "hook"),
            field(payload, "changed"),
            field(payload, "callId")
        ),
        "context/compressed" => format!(
            "from={} to={} summary={}",
            field(payload, "from"),
            field(payload, "to"),
            clip(payload, "summary")
        ),
        "subagent/catalog" => format!(
            "child={} name={}",
            field(payload, "childId"),
            field(payload, "name")
        ),
        other if !event.known() => format!("unknown event type {other}"),
        other => other.to_string(),
    }
}

fn field(payload: Option<&Value>, key: &str) -> String {
    payload
        .and_then(|p| p.get(key))
        .map(|value| match value {
            Value::String(text) => one_line(text),
            other => one_line(&other.to_string()),
        })
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "-".to_string())
}

fn clip(payload: Option<&Value>, key: &str) -> String {
    let text = field(payload, key);
    if text.chars().count() <= 80 {
        text
    } else {
        let mut clipped: String = text.chars().take(77).collect();
        clipped.push_str("...");
        clipped
    }
}

fn render_human(stdout: &mut dyn Write, data: &TraceData, path: &Path, summary_only: bool) {
    let summary = &data.summary;
    let _ = writeln!(stdout, "session {}", data.session);
    let _ = writeln!(stdout, "log {}", path.display());
    let _ = writeln!(
        stdout,
        "events {}  seq {}..{}  turns {}  steps {}",
        summary.events,
        summary
            .first_seq
            .map(|s| s.to_string())
            .unwrap_or_else(|| "-".into()),
        summary
            .last_seq
            .map(|s| s.to_string())
            .unwrap_or_else(|| "-".into()),
        summary.turns,
        summary.steps
    );
    let _ = writeln!(
        stdout,
        "tools {} calls ({} errors)  approvals {}  hook/rewrite {}",
        summary.tool_calls, summary.tool_errors, summary.approvals, summary.hook_rewrites
    );
    let _ = writeln!(
        stdout,
        "errors {}  failed turns {}  cancelled turns {}",
        summary.errors, summary.failed_turns, summary.cancelled_turns
    );
    let hit = match summary.tokens.hit {
        Some(hit) => format!("{hit:.2}"),
        None => "unknown".to_string(),
    };
    let _ = writeln!(
        stdout,
        "tokens input={} output={} cacheRead={} cacheWrite={} uncachedInput={} hit={}",
        summary.tokens.input,
        summary.tokens.output,
        summary.tokens.cache_read,
        summary.tokens.cache_write,
        summary.tokens.uncached_input,
        hit
    );
    if let Some(provider) = &summary.provider {
        // Prefer what the log recorded. The declaration lives in `config.json`,
        // and a log has to keep its meaning on a machine that never saw that
        // file; re-deriving the policy here would let the same bytes read as
        // `automatic` on one host and `unknown` on the next. Logs written before
        // these members existed fall back to the built-in table, which is the
        // only thing they could have been written under.
        let (mode, scope, rewrite) = match (&summary.cache_mode, &summary.cache_scope) {
            (Some(mode), Some(scope)) => (
                mode.clone(),
                scope.clone(),
                summary.cache_rewrite.unwrap_or(false),
            ),
            _ => {
                let policy = h_agent_llm::policy_for(provider);
                (
                    policy.mode.label().to_string(),
                    policy.scope.label().to_string(),
                    policy.allows_history_rewrite,
                )
            }
        };
        let rewrite = if rewrite { "allowed" } else { "not allowed" };
        let _ = writeln!(
            stdout,
            "cache policy {mode}/{scope} ({provider}); history rewrite {rewrite}"
        );
    }
    if summary.prefix.requests == 0 {
        // Say what was not measured instead of printing three honest zeros that
        // read like "no drift".
        let _ = writeln!(
            stdout,
            "prefix unknown (no llm/call records; drift not measured)"
        );
    } else {
        let first = match &summary.prefix.first {
            Some(b) => format!(" (first turn {} step {}: {})", b.turn, b.step, b.reason),
            None => String::new(),
        };
        let _ = writeln!(
            stdout,
            "prefix {} breaks{}  compaction {}  requests {}",
            summary.prefix.breaks, first, summary.prefix.compaction, summary.prefix.requests
        );
    }
    // Absent unless the log has something to say: a session that never trimmed
    // should not get a line of zeros that reads like a measurement.
    if summary.prune.requests > 0 {
        let _ = writeln!(
            stdout,
            "prune {} requests trimmed {} results -{} bytes",
            summary.prune.requests, summary.prune.results, summary.prune.bytes_saved
        );
    }
    if summary.prune.blocked_requests > 0 {
        let _ = writeln!(
            stdout,
            "prune blocked on {} requests (policy forbids history rewrite)",
            summary.prune.blocked_requests
        );
    }
    let _ = writeln!(
        stdout,
        "unknown types {}  seq gaps {}  partial tail {}",
        summary.unknown_types, summary.seq_gaps, summary.partial_tail
    );
    if !summary.tools.is_empty() {
        let _ = writeln!(stdout, "\ntools:");
        for tool in &summary.tools {
            let _ = writeln!(
                stdout,
                "  {:<20} {:>5} calls  {:>4} errors  {:>6} ms",
                tool.name, tool.calls, tool.errors, tool.duration_ms
            );
        }
    }
    if summary_only {
        return;
    }
    let _ = writeln!(stdout, "\ntimeline:");
    for row in &data.timeline {
        let _ = writeln!(
            stdout,
            "  #{:<4} turn {:<3} step {:<3} {:<22} {}",
            row.seq, row.turn, row.step, row.typ, row.summary
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use h_agent_core::{Event, EventType};
    use serde_json::json;

    fn event(seq: u64, typ: EventType, turn: u32, step: u32, payload: Value) -> Event {
        let mut event = Event::new("s_trace", typ, Some(payload));
        event.seq = seq;
        event.turn = turn;
        event.step = step;
        event
    }

    #[test]
    fn a_trace_counts_tools_errors_and_usage() {
        let events = vec![
            event(
                1,
                EventType::SESSION_START,
                0,
                0,
                json!({"workspace": "/work", "model": "m"}),
            ),
            event(2, EventType::TURN_START, 1, 0, json!({})),
            event(
                3,
                EventType::TOOL_CALL,
                1,
                1,
                json!({"callId": "c1", "tool": "shell", "args": {}}),
            ),
            event(
                4,
                EventType::TOOL_RESULT,
                1,
                1,
                json!({"callId": "c1", "tool": "shell", "ok": false, "code": "exit_1", "meta": {"durationMs": 12}}),
            ),
            event(
                5,
                EventType::ASSISTANT_MESSAGE,
                1,
                1,
                json!({"text": "done", "usage": {"inputTokens": 11, "outputTokens": 3}}),
            ),
            event(
                6,
                EventType::TURN_END,
                1,
                1,
                json!({"reason": "completed", "steps": 1}),
            ),
        ];
        let trace = build_trace("s_trace".into(), events, false);
        assert_eq!(trace.summary.events, 6);
        assert_eq!(trace.summary.turns, 1);
        assert_eq!(trace.summary.tool_calls, 1);
        assert_eq!(trace.summary.tool_errors, 1);
        assert_eq!(trace.summary.tokens.input, 11);
        assert_eq!(trace.summary.tools[0].calls, 1);
        assert_eq!(trace.summary.tools[0].errors, 1);
        assert_eq!(trace.summary.tools[0].duration_ms, 12);
        assert_eq!(trace.summary.seq_gaps, 0);
    }

    #[test]
    fn unknown_types_are_counted_and_gaps_are_reported() {
        let events = vec![
            event(1, EventType::SESSION_START, 0, 0, json!({})),
            event(3, EventType("future/thing"), 1, 0, json!({})),
            event(5, EventType::TURN_END, 1, 0, json!({"reason": "completed"})),
        ];
        let trace = build_trace("s_trace".into(), events, true);
        assert_eq!(trace.summary.unknown_types, 1);
        assert_eq!(trace.summary.seq_gaps, 2);
        assert!(trace.summary.partial_tail);
        assert_eq!(trace.summary.errors, 0);
    }

    #[test]
    fn a_foreign_session_or_version_is_refused() {
        let dir = std::env::temp_dir().join(format!("agent-trace-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("s.jsonl");
        let wrong_session = r#"{"v":1,"seq":1,"id":"e1","ts":1,"session":"other","type":"session/start","payload":{}}"#;
        std::fs::write(&path, format!("{wrong_session}\n")).expect("write");
        let error = read_trace(&path, "s_trace", true, true).expect_err("wrong session");
        assert!(error.contains("is not"), "{error}");

        let wrong_version = r#"{"v":2,"seq":1,"id":"e1","ts":1,"session":"s_trace","type":"session/start","payload":{}}"#;
        std::fs::write(&path, format!("{wrong_version}\n")).expect("write");
        let error = read_trace(&path, "s_trace", true, true).expect_err("wrong version");
        assert!(error.contains("format version"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_partial_last_line_is_not_interpreted() {
        let dir = std::env::temp_dir().join(format!("agent-trace-tail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("s.jsonl");
        std::fs::write(
            &path,
            "{\"v\":1,\"seq\":1,\"id\":\"e1\",\"ts\":1,\"session\":\"s_trace\",\"type\":\"session/start\",\"payload\":{}}\n{\"v\":1,\"seq\":2",
        )
        .expect("write");
        let trace = read_trace(&path, "s_trace", true, true).expect("read");
        assert_eq!(trace.events.len(), 1);
        assert!(trace.summary.partial_tail);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_summary_trace_does_not_keep_the_records_it_counted() {
        let dir = std::env::temp_dir().join(format!("agent-trace-summary-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("s.jsonl");
        std::fs::write(
            &path,
            "{\"v\":1,\"seq\":1,\"id\":\"e1\",\"ts\":1,\"session\":\"s_trace\",\"type\":\"session/start\",\"payload\":{}}\n",
        )
        .expect("write");
        let trace = read_trace(&path, "s_trace", false, false).expect("read");
        assert_eq!(trace.summary.events, 1);
        assert!(trace.timeline.is_empty());
        assert!(trace.events.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn flags_may_appear_before_or_after_the_session() {
        let mut err = Vec::new();
        let options = parse(
            &[
                "--json".into(),
                "s1".into(),
                "--data-dir".into(),
                "D:/data".into(),
            ],
            &mut err,
        )
        .expect("parse");
        assert_eq!(options.session, "s1");
        assert!(options.json);
        assert_eq!(options.data_dir, Some(PathBuf::from("D:/data")));
    }

    #[test]
    fn exports_data_tool_pairs_as_recomputable_jsonl() {
        let events = vec![
            event(
                3,
                EventType::TOOL_CALL,
                1,
                1,
                json!({"callId": "q1", "tool": "data_query", "args": {"path": "shop.sqlite", "sql": "SELECT COUNT(*) AS n FROM orders"}}),
            ),
            event(
                4,
                EventType::TOOL_RESULT,
                1,
                1,
                json!({"callId": "q1", "tool": "data_query", "ok": true, "output": "{\"n\":2}", "meta": {"rowsMatched": 1, "sql": "SELECT COUNT(*) AS n FROM orders"}}),
            ),
            event(
                5,
                EventType::TOOL_CALL,
                1,
                1,
                json!({"callId": "i1", "tool": "data_inspect", "args": {"path": "orders.csv"}}),
            ),
            event(
                6,
                EventType::TOOL_CALL,
                1,
                1,
                json!({"callId": "s1", "tool": "shell", "args": {"command": "git status"}}),
            ),
        ];
        let records = extract_data_log("s_trace", &events);
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].tool, "data_query");
        assert_eq!(records[0].call_seq, 3);
        assert_eq!(records[0].result_seq, Some(4));
        assert_eq!(records[0].ok, Some(true));
        assert_eq!(records[0].args["sql"], "SELECT COUNT(*) AS n FROM orders");
        assert_eq!(
            records[0].meta.as_ref().unwrap()["sql"],
            "SELECT COUNT(*) AS n FROM orders"
        );
        assert_eq!(records[1].tool, "data_inspect");
        assert_eq!(records[1].result_seq, None);
        assert_eq!(records[1].ok, None);

        let dir = std::env::temp_dir().join(format!("agent-trace-data-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let target = dir.join("nested").join("data.jsonl");
        write_data_log(&target, &records).expect("write data log");
        let body = std::fs::read_to_string(&target).expect("read data log");
        let lines: Vec<&str> = body.lines().collect();
        assert_eq!(lines.len(), 2);
        let first: Value = serde_json::from_str(lines[0]).expect("json line");
        assert_eq!(first["v"], 1);
        assert_eq!(first["session"], "s_trace");
        assert_eq!(first["callId"], "q1");
        assert_eq!(first["resultSeq"], 4);
        assert!(first.get("output").is_some());
        let second: Value = serde_json::from_str(lines[1]).expect("json line");
        assert!(second.get("resultSeq").is_none());
        assert!(second.get("ok").is_none());
        let _ = std::fs::remove_dir_all(&dir);

        let mut err = Vec::new();
        assert_eq!(
            parse(&["s1".into(), "--force".into()], &mut err).err(),
            Some(EXIT_USAGE)
        );
        let options = parse(
            &[
                "s1".into(),
                "--data-log".into(),
                "E:/tmp/data.jsonl".into(),
                "--force".into(),
            ],
            &mut err,
        )
        .expect("parse data log");
        assert_eq!(options.data_log, Some(PathBuf::from("E:/tmp/data.jsonl")));
        assert!(options.force);
    }
}
