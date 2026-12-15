//! `session_trace`: read the current session's append-only event log.
//!
//! This is the read-only view of the log the harness itself writes. It has no
//! path argument: the caller supplies the one log this turn belongs to, and the
//! tool refuses to invent a second address. Unknown event *types* are data and
//! are returned with `known: false`; an unknown event *version* is an error and
//! stops the read before any event is interpreted, per the log contract.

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

const DEFAULT_LIMIT: u64 = 30;
const MAX_LIMIT: u64 = 200;

pub struct SessionTrace {
    log: PathBuf,
    limits: Limits,
}

#[derive(Deserialize)]
struct TraceArgs {
    #[serde(default)]
    from: u64,
    #[serde(default)]
    limit: u64,
    #[serde(default, rename = "type")]
    event_type: String,
    #[serde(default)]
    turn: Option<u32>,
    #[serde(default = "default_include_payload")]
    include_payload: bool,
}

fn default_include_payload() -> bool {
    true
}

impl SessionTrace {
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
}

impl Tool for SessionTrace {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> agent_evolution_llm::ToolSpec {
        agent_evolution_llm::ToolSpec {
            name: "session_trace".into(),
            description: "Read the current session's append-only event log. Use this to answer what happened in an earlier turn or step, which tool ran, and what its result and metadata were. It is read-only and cannot edit or compact the log. Unknown event types are returned as data with known:false; a log from an unsupported version is refused rather than partially interpreted. The log path is fixed by the turn, so there is no path argument.\n\nExample: {\"from\":1,\"limit\":20,\"type\":\"tool/result\",\"turn\":3}".into(),
            schema: json!({
                "type":"object",
                "properties":{
                    "from":{"type":"integer","description":"First sequence number to return, inclusive. Defaults to 1. Sequence numbers are dense and start at 1."},
                    "limit":{"type":"integer","description":"Maximum number of events to return, 1-200. Defaults to 30. The answer says when the limit stopped the read."},
                    "type":{"type":"string","description":"Exact event type to keep, for example session/start, llm/call, tool/result, assistant/message."},
                    "turn":{"type":"integer","description":"Only events of this turn; 0 selects events recorded before any turn opened."},
                    "include_payload":{"type":"boolean","description":"Include each event's payload. Defaults to true; set false for a compact sequence/type view."}
                },
                "additionalProperties":false
            }),
        }
    }

    fn call(&self, call: Call) -> ToolResult {
        let args: TraceArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        let from = args.from.max(1);
        let limit = if args.limit == 0 {
            DEFAULT_LIMIT
        } else {
            args.limit.min(MAX_LIMIT)
        };
        let event_type = args.event_type.trim();
        let file = match File::open(&self.log) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return ToolResult::error(
                    CODE_NOT_FOUND,
                    format!(
                        "session_trace: the session log {:?} does not exist yet; there is nothing to trace",
                        self.display_log()
                    ),
                )
            }
            Err(err) => {
                return ToolResult::error(
                    CODE_IO_ERROR,
                    format!(
                        "session_trace: could not open {:?}: {err}",
                        self.display_log()
                    ),
                )
            }
        };
        let reader = BufReader::new(file);
        let mut selected = Vec::new();
        let mut matched = 0usize;
        let mut unknown = 0usize;
        for (index, line) in reader.lines().enumerate() {
            let line = match line {
                Ok(line) => line,
                Err(err) => {
                    return ToolResult::error(
                        CODE_IO_ERROR,
                        format!(
                            "session_trace: could not read {:?} at line {}: {err}",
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
                            "session_trace: {:?} is not a readable v1 log at line {}: {err}; stopped without returning a partial trace",
                            self.display_log(),
                            index + 1
                        ),
                    )
                }
            };
            if event.seq < from {
                continue;
            }
            if !event_type.is_empty() && event.typ != event_type {
                continue;
            }
            if let Some(turn) = args.turn {
                if event.turn != turn {
                    continue;
                }
            }
            matched += 1;
            if !event.known() {
                unknown += 1;
            }
            if selected.len() < limit as usize {
                selected.push(event);
            }
        }

        if selected.is_empty() {
            let mut filter = format!("from seq {from}");
            if !event_type.is_empty() {
                filter.push_str(&format!(", type={event_type:?}"));
            }
            if let Some(turn) = args.turn {
                filter.push_str(&format!(", turn={turn}"));
            }
            return ToolResult::ok(format!(
                "session_trace: no events match ({filter}); matched={matched}\n"
            ))
            .with_meta("matched", json!(matched))
            .with_meta("returned", json!(0));
        }

        let mut output = format!(
            "session_trace: {} event(s), seq {}..{}, matched {}, limit {}{}\n",
            selected.len(),
            selected.first().map(|event| event.seq).unwrap_or(0),
            selected.last().map(|event| event.seq).unwrap_or(0),
            matched,
            limit,
            if matched > selected.len() {
                ", stopped at the limit"
            } else {
                ""
            }
        );
        for event in &selected {
            let mut row = json!({
                "seq": event.seq,
                "ts": event.ts,
                "turn": event.turn,
                "step": event.step,
                "type": &event.typ,
                "known": event.known(),
            });
            if args.include_payload {
                row["payload"] = event.payload.clone().unwrap_or(serde_json::Value::Null);
            }
            output.push_str(&serde_json::to_string(&row).unwrap_or_else(|_| "{}".into()));
            output.push('\n');
        }
        if unknown > 0 {
            output.push_str(&format!(
                "[note] {unknown} event(s) have types this build does not recognize; returned as data, not interpreted\n"
            ));
        }
        let (text, cut) = truncate(&output, self.effective_limits());
        let first = selected.first().map(|event| event.seq).unwrap_or(0);
        let last = selected.last().map(|event| event.seq).unwrap_or(0);
        let mut meta = Meta::new();
        meta.insert("matched".into(), json!(matched));
        meta.insert("returned".into(), json!(selected.len()));
        meta.insert("from".into(), json!(first));
        meta.insert("to".into(), json!(last));
        meta.insert("lastSeq".into(), json!(last));
        meta.insert("unknownTypes".into(), json!(unknown));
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

impl SessionTrace {
    fn display_log(&self) -> String {
        self.log
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "<session log>".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_evolution_core::{Event, EventType};
    use std::fs;
    use std::path::Path;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "agent-evolution-trace-{}-{name}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch dir");
        dir.join("s.jsonl")
    }

    fn write_log(path: &Path) -> Vec<Event> {
        let mut events = Vec::new();
        let mut body = String::new();
        let mut add = |typ: EventType, turn: u32, payload: serde_json::Value| {
            let mut event = Event::new("s", typ, Some(payload));
            event.seq = events.len() as u64 + 1;
            event.id = format!("e{}", event.seq);
            event.turn = turn;
            event.step = if turn == 0 { 0 } else { 1 };
            event.ts = 1_700_000_000_000 + event.seq as i64;
            body.push_str(&serde_json::to_string(&event).expect("json"));
            body.push('\n');
            events.push(event);
        };
        add(EventType::SESSION_START, 0, json!({"workspace":"/w"}));
        add(EventType::USER_MESSAGE, 1, json!({"text":"hello"}));
        add(
            EventType::TOOL_RESULT,
            1,
            json!({"name":"fs_read","output":"ok"}),
        );
        add(EventType::USER_MESSAGE, 2, json!({"text":"again"}));
        fs::write(path, body).expect("log");
        events
    }

    fn trace(path: &Path, args: serde_json::Value) -> ToolResult {
        let call = Call {
            id: "trace-1".into(),
            name: "session_trace".into(),
            args,
            workspace: "/w".into(),
            approved_escalation: false,
            deadline: None,
        };
        SessionTrace::new(Limits::default(), path.to_path_buf()).call(call)
    }

    #[test]
    fn filters_type_turn_and_range() {
        let path = scratch("filter");
        write_log(&path);
        let result = trace(
            &path,
            json!({"from":2, "limit":1, "type":"user/message", "turn":1}),
        );
        assert!(!result.is_error);
        assert!(result.output.contains("\"seq\":2"));
        assert!(!result.output.contains("\"seq\":3"));
    }

    #[test]
    fn unknown_event_type_is_data_not_an_error() {
        let path = scratch("unknown");
        let mut event = Event::new("s", EventType::SESSION_START, None);
        event.seq = 1;
        event.id = "e1".into();
        event.ts = 1_700_000_000_000;
        event.typ = "future/thing".into();
        fs::write(
            &path,
            format!("{}\n", serde_json::to_string(&event).expect("json")),
        )
        .expect("log");
        let result = trace(&path, json!({}));
        assert!(!result.is_error);
        assert!(result.output.contains("\"known\":false"));
        assert!(result.output.contains("does not recognize"));
    }

    #[test]
    fn an_unknown_version_refuses_without_a_partial_trace() {
        let path = scratch("version");
        fs::write(&path, "{\"v\":2,\"seq\":1,\"id\":\"e1\",\"ts\":0,\"session\":\"s\",\"type\":\"session/start\"}\n")
            .expect("log");
        let result = trace(&path, json!({}));
        assert!(result.is_error);
        assert_eq!(result.code, "unsupported_version");
        assert!(!result.output.contains("session/start"));
    }

    #[test]
    fn a_missing_log_is_not_found() {
        let path = scratch("missing");
        let result = trace(&path, json!({}));
        assert!(result.is_error);
        assert_eq!(result.code, CODE_NOT_FOUND);
    }
}
