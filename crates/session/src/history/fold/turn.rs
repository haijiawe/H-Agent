//! Turn projections.
//!
//! Three readers need three different slices of turn state:
//! - [`TurnState`] is the small host state machine (open turn, running number,
//!   current step count, latest retry descriptor);
//! - [`TurnHistory`] keeps every turn boundary/status for the full snapshot;
//! - [`TurnPreviews`] folds prompt/response previews and the assistant draft.
//!
//! They share the event vocabulary and numbering rule but keep separate state,
//! so a reader only retains the part it actually serves.

use std::collections::{HashMap, HashSet};

use h_agent_core::Event;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::decode::{is_zero_u32, is_zero_u64, turn_end, turn_start};

pub const TURN_RUNNING: &str = "running";
pub const TURN_COMPLETE: &str = "complete";
pub const TURN_ABORTED: &str = "aborted";

/// Characters a turn's prompt preview may spend. One rail line at the sizes the
/// client uses; the ASCII worst case is included.
pub const PROMPT_PREVIEW_CHARS: usize = 50;

/// Characters a turn's response preview may spend: three rail lines.
pub const RESPONSE_PREVIEW_CHARS: usize = 120;

/// Resolve a `turn/start` number: zero means "the next one"; an explicit
/// number is kept as written even when sparse.
pub fn resolve_turn_number(turn_count: usize, last_number: u32, number: u32) -> u32 {
    if number == 0 {
        let next = turn_count as u32 + 1;
        next.max(last_number.saturating_add(1))
    } else {
        number
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Turn {
    pub number: u32,
    pub status: String,
    pub steps: usize,
    pub start_seq: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub end_seq: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub end_reason: String,
    /// The retry attempt this turn records. Zero means the log did not name
    /// one, which is every first attempt and every turn written before retries
    /// existed; readers treat zero as the first attempt.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub attempt: u32,
    /// The earlier turn this one retries, from `turn/start.retryOf`. Zero means
    /// this turn is not a retry.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub retry_of: u32,
    /// The first thing the person asked in this turn, folded to one line.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prompt: String,
    /// What the turn answered, folded to a few lines.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub response: String,
    /// Full first prompt, kept off the snapshot wire for the host retry path.
    #[serde(skip)]
    pub raw_prompt: String,
    #[serde(skip)]
    pub attachments: Vec<Value>,
    #[serde(skip)]
    pub plan: bool,
    /// Closed by `turn/end` or a session end even when status was not rewritten.
    #[serde(skip)]
    pub open: bool,
}

/// What retrying the newest turn needs: its prompt, attempt and completion.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RetryTurn {
    pub number: u32,
    pub attempt: u32,
    /// Empty while the turn is open, and for a row that recorded no reason.
    pub end_reason: String,
    /// The first user message of the turn. Steering rows also carry this type
    /// and must not replace the question the turn was opened with.
    pub text: String,
    /// Attachment references copied from that row.
    pub attachments: Vec<Value>,
    /// `user/message.plan`: a retry of a read-only turn must stay read-only.
    pub plan: bool,
    pub open: bool,
}

/// One line of preview: text blocks space-joined, runs of whitespace collapsed,
/// clipped on a character boundary with `…` when it did not fit.
pub fn preview(text: &str, limit: usize) -> String {
    if limit == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut truncated = false;
    for word in text.split_whitespace() {
        let used = out.chars().count();
        let gap = usize::from(!out.is_empty());
        if used + gap >= limit {
            truncated = true;
            break;
        }
        let room = limit - used - gap;
        if gap == 1 {
            out.push(' ');
        }
        let mut chars = word.chars();
        for ch in chars.by_ref().take(room) {
            out.push(ch);
        }
        if chars.next().is_some() {
            truncated = true;
            break;
        }
    }
    if truncated {
        let keep: String = out.chars().take(limit.saturating_sub(1)).collect();
        return format!("{}…", keep.trim_end());
    }
    out
}

/// Reasons that mean the turn did not finish normally.
pub fn is_abort_reason(reason: &str) -> bool {
    matches!(
        reason.trim().to_ascii_lowercase().as_str(),
        "abort"
            | "aborted"
            | "cancel"
            | "cancelled"
            | "canceled"
            | "error"
            | "failed"
            | "timeout"
            | "interrupt"
            | "interrupted"
    )
}

/// O(1) host turn state: lifecycle plus the newest retry descriptor.
///
/// The runtime read model and `turn_facts` hold this instead of the full turn
/// list; it keeps only turn numbers and the latest turn's prompt, never the
/// transcript or per-turn previews.
#[derive(Debug, Clone, Default)]
pub struct TurnState {
    pub turn_open: bool,
    pub running: u32,
    pub turn_steps: u32,
    seen: HashSet<u32>,
    last_number: u32,
    max_seen: u32,
    last: Option<RetryTurn>,
}

impl TurnState {
    pub fn turn_count(&self) -> u32 {
        self.seen.len() as u32
    }

    pub fn max_turn(&self) -> u32 {
        self.max_seen
    }

    pub fn last_turn(&self) -> Option<RetryTurn> {
        self.last.clone()
    }

    /// Apply one turn lifecycle row lossily, for readers that never fail on a
    /// malformed payload. `user/message` rows are applied by the host through
    /// [`TurnState::user_message`] when it needs retry data.
    pub fn observe_turn(&mut self, event: &Event) {
        match event.typ.as_str() {
            "session/end" => self.close_open(),
            "turn/start" => {
                let fields = turn_start(event);
                self.start_turn(event, fields.number, fields.attempt, fields.retry_of());
            }
            "turn/end" => self.end_turn(event, &turn_end(event).reason),
            "step/start" => self.step_start(event),
            _ => {}
        }
    }

    pub fn start_turn(&mut self, event: &Event, number: u32, attempt: u32, _retry_of: u32) {
        let number = resolve_turn_number(self.seen.len(), self.last_number, number);
        if self.seen.insert(number) {
            self.last_number = number;
            self.max_seen = self.max_seen.max(number);
            self.last = Some(RetryTurn {
                number,
                attempt,
                end_reason: String::new(),
                text: String::new(),
                attachments: Vec::new(),
                plan: false,
                open: true,
            });
        } else if let Some(last) = self.last.as_mut().filter(|last| last.number == number) {
            if last.attempt == 0 {
                last.attempt = attempt;
            }
            last.open = true;
        }
        self.turn_open = true;
        self.running = number;
        self.turn_steps = 0;
        let _ = event;
    }

    pub fn step_start(&mut self, event: &Event) {
        if event.turn != 0 && event.turn == self.running {
            self.turn_steps = self.turn_steps.saturating_add(1);
        }
    }

    pub fn end_turn(&mut self, event: &Event, reason: &str) {
        if event.turn != 0 && self.seen.contains(&event.turn) {
            if let Some(last) = self.last.as_mut().filter(|last| last.number == event.turn) {
                last.end_reason = reason.to_string();
                last.open = false;
            }
        } else if self.running != 0 {
            let target = self.running;
            if let Some(last) = self.last.as_mut().filter(|last| last.number == target) {
                last.end_reason = reason.to_string();
                last.open = false;
            }
        } else {
            self.start_turn(event, event.turn, 0, 0);
            if let Some(last) = self.last.as_mut() {
                last.end_reason = reason.to_string();
                last.open = false;
            }
        }
        if event.turn == self.running || self.running == 0 {
            self.turn_open = false;
            self.running = 0;
            self.turn_steps = 0;
        }
    }

    pub fn close_open(&mut self) {
        self.turn_open = false;
        if let Some(last) = self.last.as_mut() {
            last.open = false;
        }
    }

    pub fn user_message(
        &mut self,
        event: &Event,
        text: &str,
        steering: bool,
        plan: bool,
        attachments: Vec<Value>,
    ) {
        let Some(last) = self.last.as_mut().filter(|last| last.number == event.turn) else {
            return;
        };
        if !steering && last.text.is_empty() {
            last.text = text.to_string();
            last.attachments = attachments;
            last.plan = plan;
        }
    }
}

/// Every turn boundary and status, in log order, for the full snapshot.
#[derive(Debug, Clone, Default)]
pub struct TurnHistory {
    turns: Vec<Turn>,
    turn_index: HashMap<u32, usize>,
}

impl TurnHistory {
    pub fn turn_count(&self) -> usize {
        self.turns.len()
    }

    pub fn start_turn(&mut self, event: &Event, number: u32, attempt: u32, retry_of: u32) {
        // A missing turn number means "the next one". Raise it above the last
        // explicit number as well: payload numbers may be sparse, and reusing a
        // number would merge two turns into one in `turn_index`.
        let number = resolve_turn_number(
            self.turns.len(),
            self.turns.last().map(|turn| turn.number).unwrap_or(0),
            number,
        );
        if let Some(&index) = self.turn_index.get(&number) {
            // A repeated turn/start is not a second turn: fill in a missing
            // start seq but keep the first one authoritative.
            if self.turns[index].start_seq == 0 {
                self.turns[index].start_seq = event.seq;
            }
            if self.turns[index].attempt == 0 {
                self.turns[index].attempt = attempt;
            }
            if self.turns[index].retry_of == 0 {
                self.turns[index].retry_of = retry_of;
            }
            self.turns[index].open = true;
        } else {
            let index = self.turns.len();
            self.turns.push(Turn {
                number,
                status: TURN_RUNNING.to_string(),
                steps: 0,
                start_seq: event.seq,
                attempt,
                retry_of,
                open: true,
                ..Turn::default()
            });
            self.turn_index.insert(number, index);
        }
    }

    pub fn end_turn(&mut self, event: &Event, reason: &str) {
        let status = if is_abort_reason(reason) {
            TURN_ABORTED
        } else {
            TURN_COMPLETE
        };
        let index = self.turn_index.get(&event.turn).copied().or_else(|| {
            self.turns
                .iter()
                .rposition(|turn| turn.status == TURN_RUNNING)
        });
        let index = match index {
            Some(index) => index,
            None => {
                // A turn/end without turn/start is repaired rather than
                // dropped.
                self.start_turn(event, event.turn, 0, 0);
                self.turns.len() - 1
            }
        };
        let turn = &mut self.turns[index];
        turn.status = status.to_string();
        turn.end_seq = event.seq;
        turn.end_reason = reason.to_string();
        turn.open = false;
    }

    pub fn assistant_message(&mut self, event: &Event) {
        if let Some(&index) = self.turn_index.get(&event.turn) {
            self.turns[index].steps += 1;
        }
    }

    pub fn close_open(&mut self) {
        if let Some(turn) = self.turns.last_mut() {
            turn.open = false;
        }
    }

    pub fn into_turns(mut self, previews: &TurnPreviews) -> Vec<Turn> {
        previews.apply_to(&mut self.turns);
        self.turns
    }
}

#[derive(Debug, Clone, Default)]
struct PreviewEntry {
    prompt: String,
    response: String,
    /// Mirrors `Turn.status == running`: a repeated `turn/start` does not
    /// rewrite the status of a turn that already ended.
    running: bool,
}

/// Prompt/response previews per turn, plus the newest assistant draft.
#[derive(Debug, Clone, Default)]
pub struct TurnPreviews {
    entries: Vec<PreviewEntry>,
    index: HashMap<u32, usize>,
    draft: String,
    last_number: u32,
}

impl TurnPreviews {
    pub fn start_turn(&mut self, _event: &Event, number: u32) {
        let number = resolve_turn_number(self.entries.len(), self.last_number, number);
        if self.index.contains_key(&number) {
            return;
        }
        let index = self.entries.len();
        self.entries.push(PreviewEntry {
            prompt: String::new(),
            response: String::new(),
            running: true,
        });
        self.index.insert(number, index);
        self.last_number = number;
        self.draft.clear();
    }

    pub fn user_message(&mut self, event: &Event, text: &str, steering: bool) {
        let Some(&index) = self.index.get(&event.turn) else {
            return;
        };
        let entry = &mut self.entries[index];
        if entry.prompt.is_empty() && !steering {
            let line = preview(text, PROMPT_PREVIEW_CHARS);
            if !line.is_empty() {
                entry.prompt = line;
            }
        }
    }

    pub fn assistant_message(&mut self, _event: &Event, text: &str) {
        let line = preview(text, RESPONSE_PREVIEW_CHARS);
        if !line.is_empty() {
            self.draft = line;
        }
    }

    pub fn end_turn(&mut self, event: &Event) {
        let index = self
            .index
            .get(&event.turn)
            .copied()
            .or_else(|| self.entries.iter().rposition(|entry| entry.running));
        if let Some(index) = index {
            let entry = &mut self.entries[index];
            entry.running = false;
            if !self.draft.is_empty() && entry.response.is_empty() {
                entry.response = std::mem::take(&mut self.draft);
            }
        }
        self.draft.clear();
    }

    fn apply_to(&self, turns: &mut [Turn]) {
        for turn in turns {
            if let Some(&index) = self.index.get(&turn.number) {
                let entry = &self.entries[index];
                turn.prompt = entry.prompt.clone();
                turn.response = entry.response.clone();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::decode::user_message;
    use super::*;
    use h_agent_core::EventType;
    use serde_json::json;

    fn event(seq: u64, typ: EventType, turn: u32, payload: Value) -> Event {
        let mut event = Event::new("s1", typ, Some(payload));
        event.seq = seq;
        event.turn = turn;
        event
    }

    fn apply_all(events: &[Event]) -> (TurnState, TurnHistory, TurnPreviews) {
        let mut state = TurnState::default();
        let mut history = TurnHistory::default();
        let mut previews = TurnPreviews::default();
        for event in events {
            match event.typ.as_str() {
                "turn/start" => {
                    let fields = turn_start(event);
                    state.start_turn(event, fields.number, fields.attempt, fields.retry_of());
                    history.start_turn(event, fields.number, fields.attempt, fields.retry_of());
                    previews.start_turn(event, fields.number);
                }
                "turn/end" => {
                    let reason = turn_end(event).reason;
                    state.end_turn(event, &reason);
                    history.end_turn(event, &reason);
                    previews.end_turn(event);
                }
                "step/start" => state.step_start(event),
                "user/message" => {
                    let message = user_message(event);
                    let text = message.text();
                    state.user_message(
                        event,
                        &text,
                        message.steering,
                        message.plan,
                        message.attachments,
                    );
                    previews.user_message(event, &text, message.steering);
                }
                "assistant/message" => {
                    let message = user_message(event);
                    history.assistant_message(event);
                    previews.assistant_message(event, &message.text());
                }
                _ => {}
            }
        }
        (state, history, previews)
    }

    #[test]
    fn units_fold_the_same_turn_boundaries() {
        let events = [
            event(
                1,
                EventType::TURN_START,
                1,
                json!({"number": 1, "attempt": 2}),
            ),
            event(
                2,
                EventType::USER_MESSAGE,
                1,
                json!({"text": " first  question "}),
            ),
            event(
                3,
                EventType::ASSISTANT_MESSAGE,
                1,
                json!({"text": "answer", "usage": {"inputTokens": 4, "outputTokens": 2}}),
            ),
            event(4, EventType::STEP_START, 1, json!({})),
            event(5, EventType::TURN_END, 1, json!({"reason": "complete"})),
        ];
        let (state, history, previews) = apply_all(&events);
        assert_eq!(state.turn_count(), 1);
        assert_eq!(state.max_turn(), 1);
        assert!(!state.turn_open);
        let retry = state.last_turn().expect("retry turn");
        assert_eq!(retry.number, 1);
        assert_eq!(retry.attempt, 2);
        assert_eq!(retry.text, " first  question ");
        assert!(!retry.open);

        let turns = history.into_turns(&previews);
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].prompt, "first question");
        assert_eq!(turns[0].response, "answer");
        assert_eq!(turns[0].attempt, 2);
        assert_eq!(turns[0].steps, 1);
        assert_eq!(turns[0].status, TURN_COMPLETE);
    }

    #[test]
    fn steering_does_not_replace_retry_prompt_or_preview() {
        let events = [
            event(1, EventType::TURN_START, 1, json!({"number": 1})),
            event(2, EventType::USER_MESSAGE, 1, json!({"text": "question"})),
            event(
                3,
                EventType::USER_MESSAGE,
                1,
                json!({"text": "steer", "steering": true}),
            ),
            event(4, EventType::TURN_END, 1, json!({"reason": "complete"})),
        ];
        let (state, history, previews) = apply_all(&events);
        assert_eq!(state.last_turn().expect("last").text, "question");
        let turns = history.into_turns(&previews);
        assert_eq!(turns[0].prompt, "question");
    }
}
