//! Closing a turn whose writer died, or whose branch was cut mid-flight.
//!
//! A log is the only truth, so a repair does not pretend the missing records
//! happened. It writes what a reader needs to fold a complete turn — an answer
//! for every abandoned call, an end for every open step, and a `turn/end` — and
//! marks every one of them `synthetic:true`. The original rows stay untouched.
//!
//! `OpenTail` is also what a fork uses: the prefix being copied is scanned once,
//! and whatever it leaves open is closed in the child before the child is
//! handed to a reader.

use agent_evolution_core::{new_id, Event, EventType, Result};
use serde_json::Value;

use crate::log::store::Store;

/// What the model reads in place of a result that was never written. It says
/// the outcome is unknown rather than "it failed", because the call may have
/// run to completion after the log's last record — and it says what to do about
/// that, because a model that assumes failure will happily re-run a write.
pub const ABANDONED_OUTPUT: &str =
    "The tool call was recorded but no result was durably recorded. \
     Its outcome is unknown. Decide whether to retry from the tool's semantics: retry only if the \
     operation is read-only or idempotent; if it may have side effects, verify external state or \
     ask the operator first. Do not retry blindly.";

/// The last turn seen in a prefix, and what it left unfinished.
#[derive(Debug, Default)]
pub struct OpenTail {
    turn: u32,
    step_count: u32,
    open_steps: Vec<u32>,
    open_calls: Vec<OpenCall>,
}

#[derive(Debug)]
struct OpenCall {
    call_id: String,
    step: u32,
}

impl OpenTail {
    pub fn turn(&self) -> u32 {
        self.turn
    }

    pub fn is_empty(&self) -> bool {
        self.turn == 0 && self.open_steps.is_empty() && self.open_calls.is_empty()
    }

    /// Fold one record into the tail. A `turn/start` resets the tail, a
    /// `turn/end` clears it; calls are matched by id, not by order.
    pub fn observe(&mut self, event: &Event) {
        match event.typ.as_str() {
            "turn/start" => {
                *self = OpenTail {
                    turn: event.turn,
                    ..OpenTail::default()
                };
            }
            "step/start" => {
                self.step_count += 1;
                if !self.open_steps.contains(&event.step) {
                    self.open_steps.push(event.step);
                }
            }
            "step/end" => self.open_steps.retain(|step| *step != event.step),
            "tool/call" => {
                if let Some(call_id) = payload_id(event) {
                    if !self.open_calls.iter().any(|call| call.call_id == call_id) {
                        self.open_calls.push(OpenCall {
                            call_id: call_id.to_string(),
                            step: event.step,
                        });
                    }
                }
            }
            "tool/result" => {
                if let Some(call_id) = payload_id(event) {
                    self.open_calls.retain(|call| call.call_id != call_id);
                }
            }
            "turn/end" => *self = OpenTail::default(),
            _ => {}
        }
    }
}

/// Read the whole log and return its last unfinished turn, if any.
///
/// A closed log folds to an empty tail, so this is idempotent: calling it twice
/// after one repair returns nothing to do.
pub fn read_open_tail(store: &Store) -> Result<OpenTail> {
    let mut tail = OpenTail::default();
    store.read_from(0, |event| {
        tail.observe(event);
        Ok(())
    })?;
    Ok(tail)
}

fn payload_id(event: &Event) -> Option<&str> {
    let payload = event.payload.as_ref()?.as_object()?;
    ["callId", "call_id", "id"]
        .iter()
        .filter_map(|key| payload.get(*key))
        .find_map(Value::as_str)
        .filter(|id| !id.is_empty())
}

/// Build the repair records for `tail`, with ids and timestamps minted for the
/// target session. The caller assigns `seq` through its own writer.
pub fn close_open_tail(session: &str, now: i64, tail: &OpenTail) -> Result<Vec<Event>> {
    if tail.is_empty() {
        return Ok(Vec::new());
    }
    let mut events = Vec::new();
    let mut ordinal = 0i64;
    let mut stamp = |event: &mut Event| -> Result<()> {
        event.session = session.to_string();
        event.id = new_id()?;
        event.ts = now.saturating_add(ordinal);
        ordinal = ordinal.saturating_add(1);
        Ok(())
    };

    for call in &tail.open_calls {
        let mut event = Event::new(
            session.to_string(),
            EventType::TOOL_RESULT,
            Some(serde_json::json!({
                "callId": call.call_id,
                "ok": false,
                "output": ABANDONED_OUTPUT,
                "code": "abandoned",
                "synthetic": true,
            })),
        );
        event.turn = tail.turn;
        event.step = call.step;
        stamp(&mut event)?;
        events.push(event);
    }
    for step in &tail.open_steps {
        let mut event = Event::new(
            session.to_string(),
            EventType::STEP_END,
            Some(serde_json::json!({
                "index": step,
                "reason": "interrupted",
                "synthetic": true,
            })),
        );
        event.turn = tail.turn;
        event.step = *step;
        stamp(&mut event)?;
        events.push(event);
    }
    let mut end = Event::new(
        session.to_string(),
        EventType::TURN_END,
        Some(serde_json::json!({
            "reason": "interrupted",
            "steps": tail.step_count,
            "synthetic": true,
        })),
    );
    end.turn = tail.turn;
    stamp(&mut end)?;
    events.push(end);
    Ok(events)
}
