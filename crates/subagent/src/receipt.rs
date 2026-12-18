//! The receipt a child hands back to whoever delegated the work.
//!
//! A child normally answers in free text, and the caller has to read the whole
//! child log to find out what it learned. A receipt is the same answer in a
//! fixed shape: what was concluded, the evidence behind it, what was tried and
//! failed, what is still open, and what should happen next. The parent can act on
//! that without re-reading the transcript, which is the point of the handoff
//! loop: brief down, receipt up, next step decided by the parent.
//!
//! Two rules keep this honest:
//!
//! 1. **The receipt is not a second event.** It IS the `structured_output`
//!    submission the child already writes to its own log (`tool/call.args`).
//!    Nothing here appends anything; [`of_child`] is a read, and a log that
//!    never submitted simply has no receipt.
//! 2. **Only an accepted submission counts.** A rejected call (bad arguments)
//!    leaves a `tool/call` too, so the accepted call ids are collected from
//!    `tool/result` first and the arguments are matched against them — the same
//!    rule the runner uses when it reports `structured`.

use std::collections::HashMap;
use std::path::Path;

use h_agent_core::{Event, EventType};
use serde_json::{json, Value};

use crate::child::{child_log_path, is_child_id};
use crate::list;
use crate::structured::STRUCTURED_OUTPUT_TOOL;

/// Version of the default receipt shape. Bumped when the fields change, so a
/// reader can tell an old receipt from a new one.
pub const RECEIPT_VERSION: u32 = 1;

/// A receipt larger than this is not a summary; keep the log's bytes out of the
/// wire answer rather than shipping an essay the parent will never read.
const MAX_RECEIPT_BYTES: usize = 16 * 1024;

/// The default receipt schema handed to `structured_output`.
///
/// Only `answer` is required: a child that found nothing still owes a truthful
/// "nothing found", while forcing empty arrays would invite invented evidence.
pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "answer": {
                "type": "string",
                "description": "The conclusion in one or two sentences. What the caller should act on."
            },
            "evidence": {
                "type": "array",
                "description": "Where each claim comes from: file and line, or the command that showed it.",
                "items": {
                    "type": "object",
                    "properties": {
                        "file": { "type": "string" },
                        "line": { "type": "integer" },
                        "note": { "type": "string" }
                    },
                    "required": ["file"]
                }
            },
            "tried": {
                "type": "array",
                "description": "What was attempted and did not work, so the caller does not repeat it.",
                "items": { "type": "string" }
            },
            "open": {
                "type": "array",
                "description": "Questions this child could not settle.",
                "items": { "type": "string" }
            },
            "next": {
                "type": "string",
                "description": "The single next step the caller should take, if there is one."
            }
        },
        "required": ["answer"]
    })
}

/// The last accepted receipt in one child's log, or `None`.
///
/// Reads the log the same way `subagent timing` does — `scan_log`, never
/// `Store::open`, because opening repairs a torn tail and a read may not write.
pub fn of_child(data_dir: &Path, child_id: &str) -> Option<Value> {
    if !is_child_id(child_id) {
        return None;
    }
    let path = child_log_path(data_dir, child_id);
    let mut fold = ReceiptFold::default();
    match list::scan_log(&path, |event| fold.push(event)) {
        Ok(true) => fold.finish(),
        // A missing or unreadable log is "no receipt", not an error: the caller
        // is reading a tree and a child without a receipt is a normal child.
        _ => None,
    }
}

/// The last accepted receipt among already-read events.
pub fn of_events(events: &[Event]) -> Option<Value> {
    let mut fold = ReceiptFold::default();
    for event in events {
        fold.push(event);
    }
    fold.finish()
}

#[derive(Default)]
struct ReceiptFold {
    /// Arguments of every `structured_output` call, by call id. A call whose
    /// result was rejected stays here but is never selected.
    calls: HashMap<String, Value>,
    /// Accepted call ids, in the order their results arrived.
    accepted: Vec<String>,
}

impl ReceiptFold {
    fn push(&mut self, event: &Event) {
        let Some(payload) = &event.payload else {
            return;
        };
        if payload.get("tool").and_then(Value::as_str) != Some(STRUCTURED_OUTPUT_TOOL) {
            return;
        }
        let Some(call_id) = payload.get("callId").and_then(Value::as_str) else {
            return;
        };
        if event.typ.as_str() == EventType::TOOL_CALL.as_str() {
            if let Some(args) = payload.get("args") {
                if serde_json::to_vec(args).map(|raw| raw.len()).unwrap_or(0) <= MAX_RECEIPT_BYTES {
                    self.calls.insert(call_id.to_string(), args.clone());
                }
            }
        } else if event.typ.as_str() == EventType::TOOL_RESULT.as_str() {
            let ok = payload.get("ok").and_then(Value::as_bool) == Some(true);
            if ok {
                self.accepted.push(call_id.to_string());
            }
        }
    }

    fn finish(&self) -> Option<Value> {
        self.accepted
            .iter()
            .rev()
            .find_map(|call_id| self.calls.get(call_id).cloned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structured::validate;

    fn event(seq: u64, typ: EventType, payload: Value) -> Event {
        let mut event = Event::new("child", typ, Some(payload));
        event.seq = seq;
        event
    }

    fn call(seq: u64, call_id: &str, args: Value) -> Event {
        event(
            seq,
            EventType::TOOL_CALL,
            json!({ "tool": STRUCTURED_OUTPUT_TOOL, "callId": call_id, "args": args }),
        )
    }

    fn result(seq: u64, call_id: &str, ok: bool) -> Event {
        event(
            seq,
            EventType::TOOL_RESULT,
            json!({ "tool": STRUCTURED_OUTPUT_TOOL, "callId": call_id, "ok": ok }),
        )
    }

    #[test]
    fn the_default_schema_accepts_a_real_receipt() {
        let receipt = json!({
            "answer": "The upload route writes two events; the second one is the bug.",
            "evidence": [{ "file": "crates/server/src/http/server/uploads.rs", "line": 214 }],
            "tried": ["grep for 'write'"],
            "open": ["no test covers the 413 path"],
            "next": "add a regression test for the 413 branch"
        });
        assert!(validate(&schema(), &receipt).is_ok());
    }

    #[test]
    fn the_default_schema_requires_an_answer() {
        assert!(validate(&schema(), &json!({ "evidence": [] })).is_err());
        // Everything except `answer` is optional, so a bare conclusion is valid.
        assert!(validate(&schema(), &json!({ "answer": "nothing found" })).is_ok());
    }

    #[test]
    fn only_an_accepted_submission_becomes_the_receipt() {
        let events = vec![
            call(1, "c1", json!({ "answer": "rejected" })),
            result(2, "c1", false),
            call(3, "c2", json!({ "answer": "accepted" })),
            result(4, "c2", true),
        ];
        assert_eq!(of_events(&events), Some(json!({ "answer": "accepted" })));
    }

    #[test]
    fn the_latest_receipt_wins_on_a_continuable_child() {
        let events = vec![
            call(1, "c1", json!({ "answer": "first turn" })),
            result(2, "c1", true),
            call(3, "c2", json!({ "answer": "second turn" })),
            result(4, "c2", true),
        ];
        assert_eq!(of_events(&events), Some(json!({ "answer": "second turn" })));
    }

    #[test]
    fn no_submission_is_no_receipt() {
        let events = vec![event(
            1,
            EventType::TURN_END,
            json!({ "reason": "completed" }),
        )];
        assert_eq!(of_events(&events), None);
    }

    #[test]
    fn an_oversized_submission_is_not_shipped_as_a_receipt() {
        let big = json!({ "answer": "x".repeat(MAX_RECEIPT_BYTES) });
        let events = vec![call(1, "c1", big), result(2, "c1", true)];
        assert_eq!(of_events(&events), None);
    }
}
