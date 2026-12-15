//! `session_find`: the text half of the log, so "where did that error come from"
//! is one call.
//!
//! `session_trace` pages rows and `session_summary` counts them; neither answers
//! "which step printed *this* string". Paging for it works only if you already
//! know the seq, which is the thing you are looking for. This tool greps the
//! payloads the log actually holds and returns the events that contain the text,
//! with the field it was found in and a short window around the match.
//!
//! It reads the raw payload, not a rendering. A reader that searched rendered
//! prose would answer about a formatting choice; this answers about the record.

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

const DEFAULT_LIMIT: u64 = 20;
const MAX_LIMIT: u64 = 100;
/// How much of the matched text travels with the row. Enough to recognise the
/// line, short enough that twenty of them are still readable.
const SNIPPET_CHARS: usize = 200;

pub struct SessionFind {
    log: PathBuf,
    limits: Limits,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FindArgs {
    query: String,
    #[serde(default, rename = "type")]
    event_type: String,
    #[serde(default)]
    turn: Option<u32>,
    #[serde(default)]
    from: u64,
    #[serde(default)]
    limit: u64,
    /// Off by default: the useful search here is case-insensitive, and a reader
    /// who needs exact case can ask for it.
    #[serde(default)]
    case_sensitive: bool,
}

impl SessionFind {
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

impl Tool for SessionFind {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> agent_evolution_llm::ToolSpec {
        agent_evolution_llm::ToolSpec {
            name: "session_find".into(),
            description: "Search the current session's append-only event log for a piece of text and return the events whose payload contains it, with the field it was found in and a short window around the match. Use this when you know what was said — an error message, a path, a command — but not when it happened; session_trace pages rows and session_summary counts them. Case-insensitive unless caseSensitive is true. Text is matched against the log's own payload, not against a rendering. It is read-only, reads the same fixed log as session_trace, and refuses a log from an unsupported version rather than searching part of it.\n\nExample: {\"query\":\"ENOENT\",\"type\":\"tool/result\",\"limit\":5}".into(),
            schema: json!({
                "type":"object",
                "properties":{
                    "query":{"type":"string","description":"Text to look for inside event payloads. Leading and trailing spaces are kept: they are part of what you are looking for."},
                    "type":{"type":"string","description":"Exact event type to search, for example tool/result or error."},
                    "turn":{"type":"integer","description":"Only events of this turn; 0 selects events recorded before any turn opened."},
                    "from":{"type":"integer","description":"Only events at or after this sequence number. Defaults to 1."},
                    "limit":{"type":"integer","description":"Maximum matches to return, 1-100. Defaults to 20; the answer says when the limit stopped the search and how many matched."},
                    "caseSensitive":{"type":"boolean","description":"Match case exactly. Defaults to false."}
                },
                "required":["query"],
                "additionalProperties":false
            }),
        }
    }

    fn call(&self, call: Call) -> ToolResult {
        let args: FindArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        if args.query.is_empty() {
            return ToolResult::error(
                "invalid_arguments",
                "session_find: query is empty; give the text you are looking for",
            );
        }
        let limit = if args.limit == 0 {
            DEFAULT_LIMIT
        } else {
            args.limit.min(MAX_LIMIT)
        } as usize;
        let from = args.from.max(1);
        let event_type = args.event_type.trim();
        let needle = if args.case_sensitive {
            args.query.clone()
        } else {
            args.query.to_lowercase()
        };

        let file = match File::open(&self.log) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return ToolResult::error(
                    CODE_NOT_FOUND,
                    format!(
                        "session_find: the session log {:?} does not exist yet; there is nothing to search",
                        self.display_log()
                    ),
                )
            }
            Err(err) => {
                return ToolResult::error(
                    CODE_IO_ERROR,
                    format!("session_find: could not open {:?}: {err}", self.display_log()),
                )
            }
        };

        let mut matched = 0usize;
        let mut rows: Vec<serde_json::Value> = Vec::new();
        let reader = BufReader::new(file);
        for (index, line) in reader.lines().enumerate() {
            let line = match line {
                Ok(line) => line,
                Err(err) => {
                    return ToolResult::error(
                        CODE_IO_ERROR,
                        format!(
                            "session_find: could not read {:?} at line {}: {err}",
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
                            "session_find: {:?} is not a readable v1 log at line {}: {err}; stopped without returning partial matches",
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
            let Some(payload) = event.payload.as_ref() else {
                continue;
            };
            let Some((field, snippet)) = find_text(payload, &needle, args.case_sensitive) else {
                continue;
            };
            matched += 1;
            if rows.len() < limit {
                rows.push(json!({
                    "seq": event.seq,
                    "turn": event.turn,
                    "step": event.step,
                    "type": &event.typ,
                    "known": event.known(),
                    "field": field,
                    "match": snippet,
                }));
            }
        }

        if rows.is_empty() {
            let mut filter = format!("seq >= {from}");
            if !event_type.is_empty() {
                filter.push_str(&format!(", type={event_type:?}"));
            }
            if let Some(turn) = args.turn {
                filter.push_str(&format!(", turn={turn}"));
            }
            return ToolResult::ok(format!(
                "session_find: no event payload contains {:?} ({filter}); matched=0\n",
                args.query
            ))
            .with_meta("matched", json!(0))
            .with_meta("returned", json!(0));
        }

        let mut output = format!(
            "session_find: {:?} matched {} event(s), returning {}{}\n",
            args.query,
            matched,
            rows.len(),
            if matched > rows.len() {
                " (stopped at the limit; raise `limit` or narrow with `type`/`from`)"
            } else {
                ""
            }
        );
        for row in &rows {
            output.push_str(&serde_json::to_string(row).unwrap_or_else(|_| "{}".into()));
            output.push('\n');
        }
        let (text, cut) = truncate(&output, self.effective_limits());
        let mut meta = Meta::new();
        meta.insert("matched".into(), json!(matched));
        meta.insert("returned".into(), json!(rows.len()));
        meta.insert(
            "lastSeq".into(),
            json!(rows
                .last()
                .and_then(|row| row.get("seq"))
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0)),
        );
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

/// The first string leaf in the payload that contains the needle, named by its
/// path (`args.command`, `output`) and shown as a window around the match.
///
/// Field order is the payload's, which is the log's: a reader can compare two
/// runs and see the same answer, instead of one that depends on map iteration.
fn find_text(
    payload: &serde_json::Value,
    needle: &str,
    case_sensitive: bool,
) -> Option<(String, String)> {
    let mut leaves: Vec<(String, String)> = Vec::new();
    collect_strings(payload, "", &mut leaves);
    for (field, text) in leaves {
        let haystack = if case_sensitive {
            text.clone()
        } else {
            text.to_lowercase()
        };
        let Some(at) = haystack.find(needle) else {
            continue;
        };
        return Some((field, snippet(&text, at, needle.chars().count())));
    }
    None
}

/// Every string in a JSON value, with the path that names it. Numbers and
/// booleans are skipped on purpose: searching for `200` should find the text
/// `200`, not every event that happens to report a status code.
fn collect_strings(value: &serde_json::Value, path: &str, out: &mut Vec<(String, String)>) {
    match value {
        serde_json::Value::String(text) => out.push((path.to_string(), text.clone())),
        serde_json::Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                collect_strings(item, &format!("{path}[{index}]"), out);
            }
        }
        serde_json::Value::Object(map) => {
            for (key, item) in map {
                let next = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                collect_strings(item, &next, out);
            }
        }
        _ => {}
    }
}

/// A character window around a byte offset, marked with `…` where text was cut.
///
/// The offset is a byte offset from `find`; the window is counted in characters
/// so a long CJK line does not return forty bytes of the middle of one glyph.
fn snippet(text: &str, at: usize, needle_chars: usize) -> String {
    let before = 60usize;
    let chars: Vec<char> = text.chars().collect();
    // Convert the byte offset to a character index: everything before `at` is
    // valid UTF-8 because `at` came from a `find` on this same string.
    let start_char = text[..at].chars().count();
    let end_char = (start_char + needle_chars + before).min(chars.len());
    let start = start_char.saturating_sub(before);
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    out.extend(&chars[start..end_char]);
    if end_char < chars.len() {
        out.push('…');
    }
    if out.chars().count() > SNIPPET_CHARS {
        let clipped: String = out.chars().take(SNIPPET_CHARS).collect();
        return format!("{clipped}…");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_evolution_core::{Event, EventType};
    use std::fs;
    use std::path::Path;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "agent-evolution-find-{}-{name}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch dir");
        dir.join("s.jsonl")
    }

    fn write_log(path: &Path) {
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
        add(
            EventType::USER_MESSAGE,
            1,
            json!({"text":"read a.txt please"}),
        );
        add(
            EventType::TOOL_RESULT,
            1,
            json!({"tool":"fs_read","ok":false,"code":"io_error","output":"open a.txt: No such file or directory (ENOENT)"}),
        );
        add(EventType::USER_MESSAGE, 2, json!({"text":"never mind"}));
        let mut body = String::new();
        for event in &events {
            body.push_str(&serde_json::to_string(event).expect("json"));
            body.push('\n');
        }
        fs::write(path, body).expect("log");
    }

    fn find(path: &Path, args: serde_json::Value) -> ToolResult {
        let call = Call {
            id: "find-1".into(),
            name: "session_find".into(),
            args,
            workspace: "/w".into(),
            approved_escalation: false,
            deadline: None,
        };
        SessionFind::new(Limits::default(), path.to_path_buf()).call(call)
    }

    #[test]
    fn a_match_names_the_field_and_the_window() {
        let path = scratch("match");
        write_log(&path);
        let result = find(&path, json!({"query":"enoent"}));
        assert!(!result.is_error, "{}", result.output);
        assert!(result.output.contains("\"seq\":3"), "{}", result.output);
        assert!(
            result.output.contains("\"field\":\"output\""),
            "{}",
            result.output
        );
        assert!(
            result.output.contains("No such file or directory"),
            "the window carries the text around the match: {}",
            result.output
        );
        assert_eq!(result.meta.get("matched"), Some(&json!(1)));
    }

    #[test]
    fn type_turn_and_case_narrow_the_search() {
        let path = scratch("narrow");
        write_log(&path);
        // Wrong type: the error text lives in a tool/result, not a user message.
        let filtered = find(&path, json!({"query":"enoent","type":"user/message"}));
        assert!(!filtered.is_error);
        assert!(filtered.output.contains("matched=0"), "{}", filtered.output);
        // Wrong case, case-sensitive: nothing matches, and that is an answer.
        let exact = find(&path, json!({"query":"enoent","caseSensitive":true}));
        assert!(exact.output.contains("matched=0"), "{}", exact.output);
        // Right turn plus right case.
        let turn = find(&path, json!({"query":"ENOENT","turn":1}));
        assert!(turn.output.contains("\"seq\":3"), "{}", turn.output);
        let other = find(&path, json!({"query":"ENOENT","turn":2}));
        assert!(other.output.contains("matched=0"), "{}", other.output);
    }

    #[test]
    fn the_limit_says_it_stopped_and_an_empty_query_is_refused() {
        let path = scratch("limit");
        write_log(&path);
        let limited = find(&path, json!({"query":"a.txt","limit":1}));
        assert!(!limited.is_error, "{}", limited.output);
        assert!(
            limited.output.contains("stopped at the limit"),
            "{}",
            limited.output
        );
        assert_eq!(limited.meta.get("matched"), Some(&json!(2)));
        assert_eq!(limited.meta.get("returned"), Some(&json!(1)));

        let empty = find(&path, json!({"query":""}));
        assert!(empty.is_error, "{}", empty.output);

        let missing = scratch("missing");
        let not_found = find(&missing, json!({"query":"x"}));
        assert!(not_found.is_error);
        assert_eq!(not_found.code, CODE_NOT_FOUND);
    }

    #[test]
    fn a_long_line_is_windowed_not_dumped() {
        let path = scratch("window");
        let long = "x".repeat(400) + "NEEDLE" + &"y".repeat(400);
        let mut event = Event::new("s", EventType::TOOL_RESULT, Some(json!({"output": long})));
        event.seq = 1;
        event.id = "e1".into();
        event.ts = 1;
        fs::write(
            &path,
            format!("{}\n", serde_json::to_string(&event).expect("json")),
        )
        .expect("log");
        let result = find(&path, json!({"query":"NEEDLE"}));
        assert!(!result.is_error, "{}", result.output);
        assert!(result.output.contains("NEEDLE"), "{}", result.output);
        assert!(
            result.output.chars().count() < 1000,
            "the snippet is a window, not the whole value: {}",
            result.output.len()
        );
    }
}
