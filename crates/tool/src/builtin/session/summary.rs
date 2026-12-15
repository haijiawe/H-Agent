//! `session_summary`: the numbers `session_trace` makes you page for.
//!
//! `session_trace` returns rows. A question like "how many times did `shell`
//! run, and did it fail" then costs as many calls as the log has pages, and the
//! answer is only as good as the paging. This tool folds the same log once and
//! answers with counts: events by type, tool calls by name with their failures
//! and output bytes, and the usage the assistant messages reported.
//!
//! It reads the same fixed log as `session_trace` (the turn's own), stops on an
//! unsupported event version before interpreting anything, and treats an
//! unrecognized type as data — an aggregate that silently dropped the types it
//! did not know would be a confident wrong answer.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;

use agent_evolution_core::Event;
use serde::Deserialize;
use serde_json::json;

use crate::contract::{
    decode_args, Call, Meta, Result as ToolResult, CODE_IO_ERROR, CODE_NOT_FOUND,
};
use crate::truncate::{truncate, Limits};
use crate::Tool;

const DEFAULT_TOP: u64 = 10;
const MAX_TOP: u64 = 50;

pub struct SessionSummary {
    log: PathBuf,
    limits: Limits,
}

#[derive(Deserialize)]
struct SummaryArgs {
    #[serde(default)]
    since: u64,
    #[serde(default)]
    top: u64,
}

/// One tool's share of the log.
#[derive(Default)]
struct ToolCount {
    calls: usize,
    failed: usize,
    output_bytes: usize,
    codes: BTreeMap<String, usize>,
}

impl SessionSummary {
    pub fn new(limits: Limits, log: PathBuf) -> Self {
        Self { log, limits }
    }

    fn effective_limits(&self) -> Limits {
        if self.limits.max_bytes <= 0 && self.limits.max_lines <= 0 {
            Limits::default()
        } else {
            self.limits
        }
    }

    fn display_log(&self) -> String {
        self.log
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "<session log>".to_string())
    }
}

impl Tool for SessionSummary {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> agent_evolution_llm::ToolSpec {
        agent_evolution_llm::ToolSpec {
            name: "session_summary".into(),
            description: "Fold the current session's append-only event log once and answer with counts: events by type, tool calls by name (failures, codes, output bytes), turns, steps, and the usage the assistant messages reported. Use it instead of paging with session_trace when the question is \"how many\", \"which tool failed\", or \"what did this session cost\". It is read-only, reads the same fixed log as session_trace, and refuses a log from an unsupported version rather than summarizing part of it. Unknown event types are counted under their own name, not dropped.\n\nExample: {\"since\":120,\"top\":5}".into(),
            schema: json!({
                "type":"object",
                "properties":{
                    "since":{"type":"integer","description":"Only count events at or after this sequence number. Defaults to 1."},
                    "top":{"type":"integer","description":"Rows per section (types, tools, turns), 1-50. Defaults to 10; the answer says how many rows were left out."}
                },
                "additionalProperties":false
            }),
        }
    }

    fn call(&self, call: Call) -> ToolResult {
        let args: SummaryArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        let since = args.since.max(1);
        let top = if args.top == 0 {
            DEFAULT_TOP
        } else {
            args.top.min(MAX_TOP)
        } as usize;

        let file = match File::open(&self.log) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return ToolResult::error(
                    CODE_NOT_FOUND,
                    format!(
                        "session_summary: the session log {:?} does not exist yet; there is nothing to summarize",
                        self.display_log()
                    ),
                )
            }
            Err(err) => {
                return ToolResult::error(
                    CODE_IO_ERROR,
                    format!(
                        "session_summary: could not open {:?}: {err}",
                        self.display_log()
                    ),
                )
            }
        };

        let mut events = 0usize;
        let mut first_seq = 0u64;
        let mut last_seq = 0u64;
        let mut unknown_types = 0usize;
        let mut types: BTreeMap<String, usize> = BTreeMap::new();
        let mut tools: BTreeMap<String, ToolCount> = BTreeMap::new();
        let mut turns: BTreeMap<u32, usize> = BTreeMap::new();
        let mut steps = 0usize;
        let mut input_tokens = 0i64;
        let mut output_tokens = 0i64;
        let mut cache_read = 0i64;
        let mut cache_write = 0i64;
        let mut usage_messages = 0usize;

        let reader = BufReader::new(file);
        for (index, line) in reader.lines().enumerate() {
            let line = match line {
                Ok(line) => line,
                Err(err) => {
                    return ToolResult::error(
                        CODE_IO_ERROR,
                        format!(
                            "session_summary: could not read {:?} at line {}: {err}",
                            self.display_log(),
                            index + 1
                        ),
                    )
                }
            };
            if line.trim().is_empty() {
                continue;
            }
            let event = match Event::parse_line(&line) {
                Ok(event) => event,
                Err(err) => {
                    return ToolResult::error(
                        err.kind().as_str(),
                        format!(
                            "session_summary: {:?} is not a readable v1 log at line {}: {err}; stopped without returning partial counts",
                            self.display_log(),
                            index + 1
                        ),
                    )
                }
            };
            if event.seq < since {
                continue;
            }
            events += 1;
            if first_seq == 0 {
                first_seq = event.seq;
            }
            last_seq = last_seq.max(event.seq);
            if !event.known() {
                unknown_types += 1;
            }
            *types.entry(event.typ.clone()).or_insert(0) += 1;
            if event.turn > 0 {
                *turns.entry(event.turn).or_insert(0) += 1;
            }
            if event.step > 0 {
                steps = steps.max(event.step as usize);
            }
            let payload = event.payload.as_ref();

            if event.typ == "tool/result" {
                let name = payload
                    .and_then(|p| p.get("tool"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("<unnamed>")
                    .to_string();
                let row = tools.entry(name).or_default();
                row.calls += 1;
                let ok = payload
                    .and_then(|p| p.get("ok"))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                if !ok {
                    row.failed += 1;
                    if let Some(code) = payload.and_then(|p| p.get("code")).and_then(|v| v.as_str())
                    {
                        if !code.is_empty() {
                            *row.codes.entry(code.to_string()).or_insert(0) += 1;
                        }
                    }
                }
                if let Some(output) = payload
                    .and_then(|p| p.get("output"))
                    .and_then(|v| v.as_str())
                {
                    row.output_bytes += output.len();
                }
            }

            if event.typ == "assistant/message" {
                if let Some(usage) = payload.and_then(|p| p.get("usage")) {
                    let read = |key: &str| usage.get(key).and_then(|v| v.as_i64()).unwrap_or(0);
                    if usage.is_object() {
                        usage_messages += 1;
                        input_tokens += read("inputTokens");
                        output_tokens += read("outputTokens");
                        cache_read += read("cacheReadTokens");
                        cache_write += read("cacheWriteTokens");
                    }
                }
            }
        }

        if events == 0 {
            return ToolResult::ok(format!(
                "session_summary: no events at or after seq {since}; the log has nothing to count\n"
            ))
            .with_meta("events", json!(0))
            .with_meta("since", json!(since));
        }

        let total_calls: usize = tools.values().map(|row| row.calls).sum();
        let total_failed: usize = tools.values().map(|row| row.failed).sum();
        let mut output = format!(
            "session_summary: {events} event(s), seq {first_seq}..{last_seq}, {} turn(s), {steps} step(s), {total_calls} tool call(s) ({total_failed} failed)\n",
            turns.len()
        );

        let (rows, hidden) = top_rows(&types, top);
        output.push_str(&format!("types: {}\n", kv(&rows, hidden)));
        let mut tool_rows: Vec<(String, String)> = Vec::new();
        for (name, row) in rank_tools(&tools, top) {
            let mut detail = format!("{} call(s)", row.calls);
            if row.failed > 0 {
                detail.push_str(&format!(", {} failed", row.failed));
                if !row.codes.is_empty() {
                    let codes: Vec<String> = row
                        .codes
                        .iter()
                        .map(|(code, count)| format!("{code} x{count}"))
                        .collect();
                    detail.push_str(&format!(" [{}]", codes.join(", ")));
                }
            }
            detail.push_str(&format!(", {} output byte(s)", row.output_bytes));
            tool_rows.push((name, detail));
        }
        let more_tools = tools.len().saturating_sub(tool_rows.len());
        output.push_str(&format!("tools: {}\n", kv(&tool_rows, more_tools)));

        let turn_rows: Vec<(String, String)> = {
            let mut ranked: Vec<(&u32, &usize)> = turns.iter().collect();
            ranked.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
            ranked
                .into_iter()
                .take(top)
                .map(|(turn, count)| (format!("turn {turn}"), format!("{count} event(s)")))
                .collect()
        };
        let more_turns = turns.len().saturating_sub(turn_rows.len());
        output.push_str(&format!("turns: {}\n", kv(&turn_rows, more_turns)));

        if usage_messages > 0 {
            output.push_str(&format!(
                "usage: input {input_tokens} (cache read {cache_read}, cache write {cache_write}), output {output_tokens}, over {usage_messages} assistant message(s)\n"
            ));
        } else {
            output.push_str("usage: no assistant message reported usage; it is not measured, which is not zero\n");
        }
        if unknown_types > 0 {
            output.push_str(&format!(
                "[note] {unknown_types} event(s) have types this build does not recognize; counted under their own name, not interpreted\n"
            ));
        }

        let (text, cut) = truncate(&output, self.effective_limits());
        let mut meta = Meta::new();
        meta.insert("events".into(), json!(events));
        meta.insert("turns".into(), json!(turns.len()));
        meta.insert("toolCalls".into(), json!(total_calls));
        meta.insert("toolFailures".into(), json!(total_failed));
        meta.insert("since".into(), json!(since));
        meta.insert("from".into(), json!(first_seq));
        meta.insert("lastSeq".into(), json!(last_seq));
        meta.insert("unknownTypes".into(), json!(unknown_types));
        meta.insert(
            "byType".into(),
            json!(types
                .iter()
                .map(|(name, count)| (name.clone(), json!(count)))
                .collect::<serde_json::Map<String, serde_json::Value>>()),
        );
        meta.insert(
            "byTool".into(),
            json!(tools
                .iter()
                .map(|(name, row)| (
                    name.clone(),
                    json!({
                        "calls": row.calls,
                        "failed": row.failed,
                        "outputBytes": row.output_bytes,
                    })
                ))
                .collect::<serde_json::Map<String, serde_json::Value>>()),
        );
        if usage_messages > 0 {
            meta.insert("usageMessages".into(), json!(usage_messages));
            meta.insert("inputTokens".into(), json!(input_tokens));
            meta.insert("outputTokens".into(), json!(output_tokens));
            meta.insert("cacheReadTokens".into(), json!(cache_read));
            meta.insert("cacheWriteTokens".into(), json!(cache_write));
        }
        ToolResult {
            output: text,
            truncated: cut,
            is_error: false,
            code: String::new(),
            meta,
            parts: Vec::new(),
        }
    }

    fn parallel_safe(&self) -> bool {
        true
    }
}

fn top_rows(counts: &BTreeMap<String, usize>, top: usize) -> (Vec<(String, String)>, usize) {
    let mut ranked: Vec<(&String, &usize)> = counts.iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    let hidden = ranked.len().saturating_sub(top);
    let rows = ranked
        .into_iter()
        .take(top)
        .map(|(name, count)| (name.clone(), format!("{count}")))
        .collect();
    (rows, hidden)
}

fn rank_tools(tools: &BTreeMap<String, ToolCount>, top: usize) -> Vec<(String, &ToolCount)> {
    let mut ranked: Vec<(&String, &ToolCount)> = tools.iter().collect();
    ranked.sort_by(|a, b| b.1.calls.cmp(&a.1.calls).then(a.0.cmp(b.0)));
    ranked
        .into_iter()
        .take(top)
        .map(|(name, row)| (name.clone(), row))
        .collect()
}

/// `name count, name count` with an explicit tail when rows were left out, so a
/// clipped section never looks like the whole log.
fn kv(rows: &[(String, String)], hidden: usize) -> String {
    if rows.is_empty() {
        return "none".to_string();
    }
    let mut text = rows
        .iter()
        .map(|(name, detail)| format!("{name} {detail}"))
        .collect::<Vec<_>>()
        .join(", ");
    if hidden > 0 {
        text.push_str(&format!(" (+{hidden} more; raise `top`)"));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_evolution_core::{Event, EventType};
    use std::fs;
    use std::path::Path;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "agent-evolution-summary-{}-{name}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch dir");
        dir.join("s.jsonl")
    }

    fn write_log(path: &Path) -> Vec<Event> {
        let mut events: Vec<Event> = Vec::new();
        let mut add = |typ: EventType, turn: u32, payload: serde_json::Value| {
            let mut event = Event::new("s", typ, Some(payload));
            event.seq = events.len() as u64 + 1;
            event.id = format!("e{}", event.seq);
            event.turn = turn;
            event.step = if turn == 0 { 0 } else { 1 };
            event.ts = 1_700_000_000_000 + event.seq as i64;
            events.push(event);
        };
        add(EventType::SESSION_START, 0, json!({"workspace":"/w"}));
        add(EventType::USER_MESSAGE, 1, json!({"text":"hello"}));
        add(
            EventType::ASSISTANT_MESSAGE,
            1,
            json!({
                "text":"ok",
                "stopReason":"tool_use",
                "usage":{"inputTokens":100,"outputTokens":10,"cacheReadTokens":40,"cacheWriteTokens":5}
            }),
        );
        add(
            EventType::TOOL_RESULT,
            1,
            json!({"tool":"fs_read","ok":true,"output":"abcd"}),
        );
        add(
            EventType::TOOL_RESULT,
            1,
            json!({"tool":"shell","ok":false,"code":"exit_2","output":"bad"}),
        );
        add(EventType::USER_MESSAGE, 2, json!({"text":"again"}));
        add(
            EventType::TOOL_RESULT,
            2,
            json!({"tool":"shell","ok":true,"output":"fine"}),
        );
        let mut body = String::new();
        for event in &events {
            body.push_str(&serde_json::to_string(event).expect("json"));
            body.push('\n');
        }
        fs::write(path, body).expect("log");
        events
    }

    fn summary(path: &Path, args: serde_json::Value) -> ToolResult {
        let call = Call {
            id: "summary-1".into(),
            name: "session_summary".into(),
            args,
            workspace: "/w".into(),
            approved_escalation: false,
            deadline: None,
        };
        SessionSummary::new(Limits::default(), path.to_path_buf()).call(call)
    }

    #[test]
    fn counts_types_tools_failures_and_usage() {
        let path = scratch("counts");
        write_log(&path);
        let result = summary(&path, json!({}));
        assert!(!result.is_error, "{}", result.output);
        assert!(result.output.contains("7 event(s)"), "{}", result.output);
        assert!(result.output.contains("2 turn(s)"), "{}", result.output);
        assert!(
            result.output.contains("3 tool call(s) (1 failed)"),
            "{}",
            result.output
        );
        assert!(
            result
                .output
                .contains("shell 2 call(s), 1 failed [exit_2 x1]"),
            "{}",
            result.output
        );
        assert!(
            result
                .output
                .contains("fs_read 1 call(s), 4 output byte(s)"),
            "{}",
            result.output
        );
        assert!(
            result
                .output
                .contains("input 100 (cache read 40, cache write 5), output 10"),
            "{}",
            result.output
        );
        assert_eq!(result.meta.get("toolCalls"), Some(&json!(3)));
        assert_eq!(result.meta.get("toolFailures"), Some(&json!(1)));
        assert_eq!(result.meta.get("inputTokens"), Some(&json!(100)));
    }

    #[test]
    fn since_skips_earlier_events_and_top_says_what_it_hid() {
        let path = scratch("since");
        write_log(&path);
        let result = summary(&path, json!({"since":4,"top":1}));
        assert!(!result.is_error, "{}", result.output);
        assert!(
            result.output.contains("4 event(s), seq 4..7"),
            "{}",
            result.output
        );
        // Four of the seven events are tool results, so a `top` of 1 hides rows
        // and has to say so rather than look complete.
        assert!(result.output.contains("(+"), "{}", result.output);
        assert_eq!(result.meta.get("events"), Some(&json!(4)));
    }

    #[test]
    fn a_missing_log_is_not_found_and_a_bad_version_stops_the_fold() {
        let missing = scratch("missing");
        let result = summary(&missing, json!({}));
        assert!(result.is_error);
        assert_eq!(result.code, CODE_NOT_FOUND);

        let bad = scratch("version");
        fs::write(&bad, "{\"v\":2,\"seq\":1,\"id\":\"e1\",\"ts\":0,\"session\":\"s\",\"type\":\"session/start\"}\n")
            .expect("log");
        let result = summary(&bad, json!({}));
        assert!(result.is_error);
        assert_eq!(result.code, "unsupported_version");
        assert!(!result.output.contains("session_summary: 1 event"));
    }
}
