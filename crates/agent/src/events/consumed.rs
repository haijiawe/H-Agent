//! Fold what a session actually consumed: finished turns versus canceled input.
//!
//! Readers (subagent lifecycle, `agent kick`, hosts summarizing a child) used
//! to re-derive the same answers from raw rows: a turn with no model steps is an
//! empty completion, and an inbox input removed with `outcome:"canceled"` was
//! never run. This projection keeps those rules in one place and reuses the
//! inbox fold for every queue change.

use h_agent_core::Event;

use crate::inbox::{self, Inbox, Msg};
use crate::payload::TURN_COMPLETED;

/// What one turn amounted to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnWork {
    /// The turn entered at least one model step or claimed inbox input.
    Consumed,
    /// The turn finished normally without a step or a claimed input.
    Empty,
    /// The turn has not ended, or ended for a reason other than completion,
    /// without consuming work.
    Unfinished,
}

/// One turn's consumed-work summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnConsumption {
    pub turn: u32,
    pub status: TurnWork,
    /// Model steps opened (`step/start`), or the total reported by `turn/end`
    /// when that is larger (older logs carry only the ending count).
    pub steps: usize,
    /// Inbox messages announced as claimed for this turn.
    pub claimed_inputs: usize,
    pub finished: bool,
    pub end_reason: Option<String>,
}

impl TurnConsumption {
    fn new(turn: u32) -> Self {
        Self {
            turn,
            status: TurnWork::Unfinished,
            steps: 0,
            claimed_inputs: 0,
            finished: false,
            end_reason: None,
        }
    }

    fn refresh(&mut self) {
        if self.steps > 0 || self.claimed_inputs > 0 {
            self.status = TurnWork::Consumed;
        } else if self.finished && self.end_reason.as_deref() == Some(TURN_COMPLETED) {
            self.status = TurnWork::Empty;
        } else {
            self.status = TurnWork::Unfinished;
        }
    }
}

/// The folded consumed-work view of one log prefix.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConsumedWork {
    pub turns: Vec<TurnConsumption>,
    /// Final inbox queues and claim ledgers, folded by [`inbox::apply_change`].
    pub inbox: Inbox,
    /// Inbox inputs removed with `outcome:"canceled"` and not reinserted.
    pub canceled_inputs: Vec<Msg>,
    /// Highest sequence observed by this fold; repeated rows are skipped.
    pub last_seq: u64,
}

impl ConsumedWork {
    pub fn fold(events: &[Event]) -> Self {
        let mut work = Self::default();
        for event in events {
            work.apply(event);
        }
        work
    }

    pub fn apply(&mut self, event: &Event) {
        // Replaying the same row must not double-count steps, claims or
        // cancellations.
        if event.seq != 0 && event.seq <= self.last_seq {
            return;
        }
        if event.seq != 0 {
            self.last_seq = event.seq;
        }

        if event.typ == "agent/inbox" {
            let change = inbox::apply_change(&mut self.inbox, event);
            // A steer/add row can put an id back after an earlier cancel row;
            // the input is still in the queue, not canceled.
            if !change.inserted.is_empty() {
                self.canceled_inputs.retain(|canceled| {
                    !change
                        .inserted
                        .iter()
                        .any(|inserted| inserted.id == canceled.id)
                });
            }
            self.canceled_inputs.extend(change.canceled_unrun());
        } else {
            inbox::apply(&mut self.inbox, event);
        }

        match event.typ.as_str() {
            "turn/start" => {
                let turn = turn_number(event).or_else(|| {
                    payload_u32(event, "number").or_else(|| payload_u32(event, "turn"))
                });
                if let Some(turn) = turn {
                    let entry = self.entry(turn);
                    entry.finished = false;
                    entry.end_reason = None;
                    entry.refresh();
                }
            }
            "step/start" => {
                if let Some(turn) = turn_number(event) {
                    let entry = self.entry(turn);
                    entry.steps = entry.steps.saturating_add(1);
                    entry.refresh();
                }
            }
            "agent/inbox/claimed" => {
                let turn = turn_number(event).or_else(|| payload_u32(event, "turn"));
                if let Some(turn) = turn {
                    let entry = self.entry(turn);
                    entry.claimed_inputs = entry.claimed_inputs.saturating_add(1);
                    entry.refresh();
                }
            }
            "turn/end" => {
                if let Some(turn) = turn_number(event) {
                    let reason = event
                        .payload
                        .as_ref()
                        .and_then(|payload| payload.get("reason"))
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let reported_steps = payload_u32(event, "steps").map(|v| v as usize);
                    let entry = self.entry(turn);
                    if let Some(steps) = reported_steps {
                        entry.steps = entry.steps.max(steps);
                    }
                    entry.finished = true;
                    entry.end_reason = Some(reason);
                    entry.refresh();
                }
            }
            _ => {}
        }
    }

    pub fn turn(&self, turn: u32) -> Option<&TurnConsumption> {
        self.turns.iter().find(|entry| entry.turn == turn)
    }

    pub fn last_turn(&self) -> Option<&TurnConsumption> {
        self.turns.last()
    }

    /// True when the turn ended `completed` with no step and no claimed input.
    pub fn is_empty_completion(&self, turn: u32) -> bool {
        self.turn(turn)
            .map(|entry| entry.status == TurnWork::Empty)
            .unwrap_or(false)
    }

    fn entry(&mut self, turn: u32) -> &mut TurnConsumption {
        if let Some(index) = self.turns.iter().position(|entry| entry.turn == turn) {
            return &mut self.turns[index];
        }
        let index = self.turns.len();
        self.turns.push(TurnConsumption::new(turn));
        &mut self.turns[index]
    }
}

/// The single empty-turn rule used by `Agent::kick` and by readers.
pub fn is_empty_completion(steps: usize, reason: &str) -> bool {
    steps == 0 && reason == TURN_COMPLETED
}

/// Fold a log slice into its consumed-work projection.
pub fn fold_consumed_work(events: &[Event]) -> ConsumedWork {
    ConsumedWork::fold(events)
}

fn turn_number(event: &Event) -> Option<u32> {
    (event.turn != 0).then_some(event.turn)
}

fn payload_u32(event: &Event, key: &str) -> Option<u32> {
    event
        .payload
        .as_ref()
        .and_then(|payload| payload.get(key))
        .and_then(serde_json::Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::payload::TURN_INTERRUPTED;
    use h_agent_core::EventType;
    use serde_json::json;

    fn event(seq: u64, typ: &str, turn: u32, payload: serde_json::Value) -> Event {
        let mut event = Event::new("s1", EventType::SESSION_START, Some(payload));
        event.seq = seq;
        event.typ = typ.to_string();
        event.turn = turn;
        event
    }

    #[test]
    fn a_turn_with_a_step_is_consumed() {
        let work = ConsumedWork::fold(&[
            event(1, "turn/start", 1, json!({"number": 1})),
            event(2, "step/start", 1, json!({"step": 0})),
            event(3, "turn/end", 1, json!({"reason": "completed", "steps": 1})),
        ]);
        let turn = work.turn(1).expect("turn");
        assert_eq!(turn.status, TurnWork::Consumed);
        assert_eq!(turn.steps, 1);
        assert!(turn.finished);
        assert!(!work.is_empty_completion(1));
    }

    #[test]
    fn a_turn_without_steps_or_claims_is_an_empty_completion() {
        let work = ConsumedWork::fold(&[
            event(1, "turn/start", 1, json!({"number": 1})),
            event(2, "turn/end", 1, json!({"reason": "completed", "steps": 0})),
        ]);
        let turn = work.turn(1).expect("turn");
        assert_eq!(turn.status, TurnWork::Empty);
        assert!(work.is_empty_completion(1));
        assert!(is_empty_completion(0, "completed"));
        assert!(!is_empty_completion(1, "completed"));
    }

    #[test]
    fn an_interrupted_or_open_turn_is_unfinished() {
        let open = ConsumedWork::fold(&[event(1, "turn/start", 1, json!({"number": 1}))]);
        assert_eq!(
            open.turn(1).expect("turn").status,
            TurnWork::Unfinished,
            "an open turn is not an empty completion"
        );
        assert!(!open.turn(1).expect("turn").finished);

        let aborted = ConsumedWork::fold(&[
            event(1, "turn/start", 1, json!({"number": 1})),
            event(2, "turn/end", 1, json!({"reason": TURN_INTERRUPTED})),
        ]);
        assert_eq!(aborted.turn(1).expect("turn").status, TurnWork::Unfinished);
        assert!(aborted.turn(1).expect("turn").finished);
    }

    #[test]
    fn a_turn_that_claimed_inbox_input_counts_as_consumed() {
        let work = ConsumedWork::fold(&[
            event(1, "turn/start", 1, json!({"number": 1})),
            event(
                2,
                "agent/inbox/claimed",
                1,
                json!({"turn": 1, "message": {"id": "m1", "text": "hello"}}),
            ),
            event(3, "turn/end", 1, json!({"reason": "completed"})),
        ]);
        let turn = work.turn(1).expect("turn");
        assert_eq!(turn.status, TurnWork::Consumed);
        assert_eq!(turn.claimed_inputs, 1);
    }

    #[test]
    fn canceled_unrun_inputs_are_reported_but_moves_and_claims_are_not() {
        let msg = Msg::new("later").expect("id");
        let other = Msg::new("other").expect("id");
        let mut inbox = Inbox::default();
        let enqueue = inbox::enqueue("s1", inbox::Target::NextTurn, &inbox, &msg);
        inbox::apply(&mut inbox, &enqueue);
        let enqueue_other = inbox::enqueue("s1", inbox::Target::NextTurn, &inbox, &other);
        inbox::apply(&mut inbox, &enqueue_other);
        let moved = inbox::move_item("s1", &inbox, &msg.id, 1).expect("move");
        let events = vec![
            enqueue,
            event(
                2,
                &enqueue_other.typ,
                0,
                enqueue_other.payload.clone().expect("payload"),
            ),
            event(3, &moved.typ, 0, moved.payload.clone().expect("payload")),
        ];
        let work = ConsumedWork::fold(&events);
        assert!(
            work.canceled_inputs.is_empty(),
            "a moved input is not canceled: {:?}",
            work.canceled_inputs
        );

        let mut inbox = Inbox::default();
        let enqueue = inbox::enqueue("s1", inbox::Target::NextTurn, &inbox, &msg);
        inbox::apply(&mut inbox, &enqueue);
        let cleared = inbox::clear("s1", &inbox);
        let events = vec![
            enqueue,
            event(
                2,
                &cleared[0].typ,
                0,
                cleared[0].payload.clone().expect("payload"),
            ),
        ];
        let work = ConsumedWork::fold(&events);
        assert_eq!(work.canceled_inputs.len(), 1);
        assert_eq!(work.canceled_inputs[0].id, msg.id);
    }

    #[test]
    fn steering_an_input_to_next_step_is_not_a_cancellation() {
        let msg = Msg::new("steer me").expect("id");
        let mut inbox = Inbox::default();
        let enqueue = inbox::enqueue("s1", inbox::Target::NextTurn, &inbox, &msg);
        inbox::apply(&mut inbox, &enqueue);
        let steer = inbox::steer_to_next_step("s1", &inbox, &msg.id).expect("steer");
        let mut events = vec![event(
            1,
            &enqueue.typ,
            0,
            enqueue.payload.clone().expect("payload"),
        )];
        for (offset, row) in steer.iter().enumerate() {
            events.push(event(
                2 + offset as u64,
                &row.typ,
                0,
                row.payload.clone().expect("payload"),
            ));
        }
        let work = ConsumedWork::fold(&events);
        assert!(work.canceled_inputs.is_empty());
        assert_eq!(work.inbox.next_step.len(), 1);
    }

    #[test]
    fn moving_an_input_across_queues_is_not_a_cancellation() {
        let msg = Msg::new("change queue").expect("id");
        let mut inbox = Inbox::default();
        let enqueue = inbox::enqueue("s1", inbox::Target::NextTurn, &inbox, &msg);
        inbox::apply(&mut inbox, &enqueue);
        let moved =
            inbox::move_to_queue("s1", &inbox, &msg.id, inbox::Target::NextStep, 0).expect("move");
        let mut events = vec![event(
            1,
            &enqueue.typ,
            0,
            enqueue.payload.clone().expect("payload"),
        )];
        for (offset, row) in moved.iter().enumerate() {
            events.push(event(
                2 + offset as u64,
                &row.typ,
                0,
                row.payload.clone().expect("payload"),
            ));
        }
        let work = ConsumedWork::fold(&events);
        assert!(work.canceled_inputs.is_empty());
        assert!(work.inbox.next_turn.is_empty());
        assert_eq!(work.inbox.next_step.len(), 1);
        assert_eq!(work.inbox.next_step[0].id, msg.id);
    }

    #[test]
    fn a_claimed_input_is_not_reported_as_canceled() {
        let msg = Msg::new("run me").expect("id");
        let mut inbox = Inbox::default();
        let enqueue = inbox::enqueue("s1", inbox::Target::NextTurn, &inbox, &msg);
        inbox::apply(&mut inbox, &enqueue);
        let claim = inbox::claim("s1", inbox::Target::NextTurn, &inbox).expect("claim");
        let events = vec![
            enqueue,
            event(2, &claim.typ, 0, claim.payload.clone().expect("payload")),
            event(3, "step/start", 1, json!({"step": 0})),
        ];
        let work = ConsumedWork::fold(&events);
        assert!(work.canceled_inputs.is_empty());
        assert!(work.inbox.claim_pending.is_empty());
    }

    #[test]
    fn a_repeated_sequence_row_is_not_counted_twice() {
        let step = event(2, "step/start", 1, json!({"step": 0}));
        let work = ConsumedWork::fold(&[
            event(1, "turn/start", 1, json!({"number": 1})),
            step.clone(),
            step,
            event(3, "turn/end", 1, json!({"reason": "completed"})),
        ]);
        assert_eq!(work.turn(1).expect("turn").steps, 1);
    }
}
