//! The two durable input queues: `next-turn` and `next-step`.
//!
//! A message handed to a busy agent has to go *somewhere* that survives a
//! restart. Two shapes are useful, and they are different promises:
//!
//! - **next-step**: deliver before the agent's next model call. This is how a
//!   running turn is steered without starting another one.
//! - **next-turn**: deliver when the current turn is over, as the prompt of a
//!   fresh turn.
//!
//! Both live in the log, not in memory. The queue is a fold of `agent/inbox`
//! rows, so another process sees the same pending work and a crash cannot lose
//! an accepted message. An in-process deque would be a second source of truth.
//!
//! The row is a splice because a queue must express removal as well as addition:
//!
//! ```text
//! {"target":"next-turn","start":0,"removed":1,"inserted":[{"id":"...","text":"..."}]}
//! ```
//!
//! `start` and `removed` describe the slice taken out of the existing queue and
//! `inserted` is what goes in its place — so appending is `{start: len,
//! removed: 0}`, claiming the head is `{start: 0, removed: 1, inserted: []}`,
//! and clearing is `{start: 0, removed: len}`. One shape covers every operation,
//! which is why a reader does not need to know which verb the writer had in
//! mind.

use agent_evolution_core::{new_id, Event, EventType, Result};
use serde_json::{json, Value};

/// Which queue a message goes into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    NextTurn,
    NextStep,
}

impl Target {
    pub fn as_str(self) -> &'static str {
        match self {
            Target::NextTurn => "next-turn",
            Target::NextStep => "next-step",
        }
    }

    pub fn parse(text: &str) -> Option<Target> {
        match text {
            "next-turn" => Some(Target::NextTurn),
            "next-step" => Some(Target::NextStep),
            // An unknown target is skipped by the fold rather than guessed at:
            // putting a message in the wrong queue changes when the model sees
            // it, and that is not a decision a reader gets to make.
            _ => None,
        }
    }
}

/// One pending message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Msg {
    pub id: String,
    pub text: String,
    /// Who put this in the queue. `None` for a row written before the field
    /// existed; a reader shows that as "not recorded" rather than guessing
    /// "user".
    pub source: Option<String>,
    /// When the row entered the queue, milliseconds since the Unix epoch. It is
    /// carried through a move so reordering does not rewrite history.
    pub at: Option<i64>,
}

impl Msg {
    /// A new message. The id comes from `agent_evolution_core::new_id`, which can fail if
    /// the platform entropy source does, so this returns a `Result` rather than
    /// inventing an id: two prompts with the same words must stay distinct rows.
    pub fn new(text: impl Into<String>) -> Result<Msg> {
        Ok(Msg {
            id: new_id()?,
            text: text.into(),
            source: None,
            at: None,
        })
    }

    /// Record where the message came from (`web`, `subagent`, ...).
    pub fn with_source(mut self, source: impl Into<String>) -> Msg {
        self.source = Some(source.into());
        self
    }

    /// The row as it goes into a splice. `at` is omitted before the log has
    /// assigned a timestamp; the fold then uses the event's own `ts`.
    fn to_payload(&self) -> Value {
        let mut row = json!({"id": self.id, "text": self.text});
        if let Some(source) = &self.source {
            row["source"] = json!(source);
        }
        if let Some(at) = self.at {
            row["at"] = json!(at);
        }
        row
    }
}

/// The folded queues.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Inbox {
    pub next_turn: Vec<Msg>,
    pub next_step: Vec<Msg>,
    /// When true, `kick` and the in-turn steer loop leave both queues alone.
    /// Pausing does not hide messages and does not stop a turn that is already
    /// running; it only stops the next claim.
    pub paused: bool,
}

impl Inbox {
    pub fn is_empty(&self) -> bool {
        self.next_turn.is_empty() && self.next_step.is_empty()
    }

    pub fn len(&self) -> usize {
        self.next_turn.len() + self.next_step.len()
    }

    pub fn queue(&self, target: Target) -> &[Msg] {
        match target {
            Target::NextTurn => &self.next_turn,
            Target::NextStep => &self.next_step,
        }
    }

    /// Find an unclaimed message by id. The index is the splice address the
    /// cancel event needs; an id is unique per enqueue, so there is at most one
    /// hit across both queues.
    pub fn find(&self, id: &str) -> Option<(Target, usize)> {
        for target in [Target::NextTurn, Target::NextStep] {
            if let Some(index) = self.queue(target).iter().position(|msg| msg.id == id) {
                return Some((target, index));
            }
        }
        None
    }
}

/// Build one splice row. `start`/`removed` address what is already there;
/// `inserted` is what replaces it.
pub fn splice(
    session: &str,
    target: Target,
    start: usize,
    removed: usize,
    inserted: &[Msg],
) -> Event {
    let inserted: Vec<Value> = inserted.iter().map(Msg::to_payload).collect();
    let mut ev = Event::new(
        session,
        EventType::AGENT_INBOX,
        Some(json!({
            "target": target.as_str(),
            "start": start,
            "removed": removed,
            "inserted": inserted,
        })),
    );
    // The queue belongs to no turn or step, so the envelope leaves both zero.
    ev.turn = 0;
    ev.step = 0;
    ev
}

/// Append a message to a queue.
pub fn enqueue(session: &str, target: Target, existing: &Inbox, msg: &Msg) -> Event {
    let at = existing.queue(target).len();
    splice(session, target, at, 0, std::slice::from_ref(msg))
}

/// Remove the head of a queue, if it has one.
pub fn claim(session: &str, target: Target, existing: &Inbox) -> Option<Event> {
    if existing.queue(target).is_empty() {
        return None;
    }
    Some(splice(session, target, 0, 1, &[]))
}

/// Pause or resume delivery for both queues.
///
/// This is one `agent/inbox` row with `{"paused": bool}` and no target. The fold
/// recognises the member before it looks for a splice address, so an old reader
/// that only understands splices skips it rather than placing a phantom message.
pub fn set_paused(session: &str, paused: bool) -> Event {
    let mut ev = Event::new(
        session,
        EventType::AGENT_INBOX,
        Some(json!({"paused": paused})),
    );
    ev.turn = 0;
    ev.step = 0;
    ev
}

/// Remove one still-pending message by id.
///
/// The caller must pass the inbox it folded while holding the session's write
/// lock: the index in the event is relative to that snapshot. An unknown id is
/// `None`, never a guess at a queue or a clear.
pub fn remove(session: &str, existing: &Inbox, id: &str) -> Option<Event> {
    let (target, start) = existing.find(id)?;
    Some(splice(session, target, start, 1, &[]))
}

/// Move one still-pending message to another position in its own queue.
///
/// The move is one splice row, so a reader never sees the message twice or
/// missing: the replaced span is `to..=from` (moving up) or `from..=to` (moving
/// down), and `inserted` is the same messages in the new order. An unknown id, an
/// unchanged position, or an index outside the queue is `None`; the caller
/// refuses that instead of appending a row that would rewrite nothing.
pub fn move_item(session: &str, existing: &Inbox, id: &str, to: usize) -> Option<Event> {
    let (target, from) = existing.find(id)?;
    let items = existing.queue(target);
    if to >= items.len() || to == from {
        return None;
    }
    let mut ordered: Vec<Msg> = items.to_vec();
    let moved = ordered.remove(from);
    ordered.insert(to, moved);
    if to < from {
        Some(splice(
            session,
            target,
            to,
            from - to + 1,
            &ordered[to..=from],
        ))
    } else {
        Some(splice(
            session,
            target,
            from,
            to - from + 1,
            &ordered[from..=to],
        ))
    }
}

/// Drop everything pending in both queues.
pub fn clear(session: &str, existing: &Inbox) -> Vec<Event> {
    let mut out = Vec::new();
    for target in [Target::NextTurn, Target::NextStep] {
        let len = existing.queue(target).len();
        if len > 0 {
            out.push(splice(session, target, 0, len, &[]));
        }
    }
    out
}

/// Fold one log row into the queues.
///
/// A row that does not fit the queue it names (`start` past the end, or
/// `removed` reaching past the end) is **skipped, not clamped**: clamping would
/// silently delete a message the writer did not mean to delete, and a queue that
/// loses prompts is worse than a queue that misses one update.
pub fn apply(inbox: &mut Inbox, ev: &Event) {
    if ev.typ != EventType::AGENT_INBOX.as_str() {
        return;
    }
    let Some(payload) = ev.payload.as_ref() else {
        return;
    };
    // A pause row has no target. Read the flag first so an old reader that only
    // knows splice rows skips it instead of treating its missing `target` as a
    // malformed append.
    if let Some(paused) = payload.get("paused").and_then(Value::as_bool) {
        inbox.paused = paused;
        return;
    }
    let Some(target) = payload
        .get("target")
        .and_then(Value::as_str)
        .and_then(Target::parse)
    else {
        return;
    };
    let start = match payload.get("start").and_then(Value::as_u64) {
        Some(value) => match usize::try_from(value) {
            Ok(value) => value,
            Err(_) => return,
        },
        None => 0,
    };
    let removed = match payload.get("removed").and_then(Value::as_u64) {
        Some(value) => match usize::try_from(value) {
            Ok(value) => value,
            Err(_) => return,
        },
        None => 0,
    };
    let inserted: Vec<Msg> = payload
        .get("inserted")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    let id = row.get("id").and_then(Value::as_str)?;
                    let text = row.get("text").and_then(Value::as_str)?;
                    // A moved row carries its original timestamp; a new row has
                    // none, so the event's own clock is the moment it entered.
                    // A zero/absent envelope timestamp stays `None` rather than
                    // claiming 1970.
                    let at = row
                        .get("at")
                        .and_then(Value::as_i64)
                        .or(Some(ev.ts))
                        .filter(|value| *value > 0);
                    Some(Msg {
                        id: id.to_string(),
                        text: text.to_string(),
                        source: row
                            .get("source")
                            .and_then(Value::as_str)
                            .filter(|value| !value.is_empty())
                            .map(str::to_string),
                        at,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let queue = match target {
        Target::NextTurn => &mut inbox.next_turn,
        Target::NextStep => &mut inbox.next_step,
    };
    let Some(end) = start.checked_add(removed) else {
        // A damaged/imported `removed` value is a bad row, not a reason to
        // panic the reader (and, in a release build, abort the process).
        return;
    };
    if start > queue.len() || end > queue.len() {
        return;
    }
    queue.splice(start..end, inserted);
}

/// Fold the queue back out of an in-memory log slice.
///
/// This is the test/double path. Production readers call [`apply`] from a
/// streaming read so they never need the whole `Vec<Event>`.
pub fn fold(events: &[Event]) -> Inbox {
    let mut inbox = Inbox::default();
    for ev in events {
        apply(&mut inbox, ev);
    }
    inbox
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log(rows: Vec<Event>) -> Vec<Event> {
        rows
    }

    #[test]
    fn enqueue_then_claim_folds_to_an_empty_queue() {
        let mut events = Vec::new();
        let mut inbox = Inbox::default();
        let ev = enqueue(
            "s",
            Target::NextStep,
            &inbox,
            &Msg::new("steer me").expect("id"),
        );
        events.push(ev.clone());
        inbox = fold(&log(events.clone()));
        assert_eq!(inbox.next_step.len(), 1);
        assert_eq!(inbox.next_step[0].text, "steer me");

        let claim = claim("s", Target::NextStep, &inbox).expect("a pending message");
        events.push(claim);
        let after = fold(&events);
        assert!(after.is_empty(), "claiming the head empties the queue");
    }

    #[test]
    fn the_two_queues_are_independent() {
        let mut events = Vec::new();
        let mut inbox = Inbox::default();
        events.push(enqueue(
            "s",
            Target::NextTurn,
            &inbox,
            &Msg::new("next turn").expect("id"),
        ));
        inbox = fold(&events);
        events.push(enqueue(
            "s",
            Target::NextTurn,
            &inbox,
            &Msg::new("also next turn").expect("id"),
        ));
        inbox = fold(&events);
        events.push(enqueue(
            "s",
            Target::NextStep,
            &inbox,
            &Msg::new("next step").expect("id"),
        ));
        let inbox = fold(&events);

        assert_eq!(inbox.next_turn.len(), 2);
        assert_eq!(inbox.next_step.len(), 1);
        assert_eq!(inbox.len(), 3);

        let claim_step = claim("s", Target::NextStep, &inbox).expect("pending");
        events.push(claim_step);
        let after = fold(&events);
        assert_eq!(after.next_turn.len(), 2, "claiming a step left turns alone");
        assert!(after.next_step.is_empty());
    }

    #[test]
    fn clear_empties_both_queues() {
        let mut events = Vec::new();
        let mut inbox = Inbox::default();
        events.push(enqueue(
            "s",
            Target::NextTurn,
            &inbox,
            &Msg::new("a").expect("id"),
        ));
        inbox = fold(&events);
        events.push(enqueue(
            "s",
            Target::NextStep,
            &inbox,
            &Msg::new("b").expect("id"),
        ));
        let inbox = fold(&events);

        for ev in clear("s", &inbox) {
            events.push(ev);
        }
        let after = fold(&events);
        assert!(after.is_empty());
    }

    #[test]
    fn a_removed_value_that_overflows_is_a_bad_row_not_a_panic() {
        let enqueue_event = enqueue(
            "s",
            Target::NextTurn,
            &Inbox::default(),
            &Msg::new("keep me").expect("id"),
        );
        let mut bad = Event::new(
            "s",
            EventType::AGENT_INBOX,
            Some(json!({
                "target": Target::NextTurn.as_str(),
                "start": 1,
                "removed": u64::MAX,
                "inserted": []
            })),
        );
        bad.seq = 2;
        let after = fold(&[enqueue_event, bad]);
        // A damaged row is skipped; the queue that was already folded stays.
        assert_eq!(after.next_turn.len(), 1);
        assert_eq!(after.next_turn[0].text, "keep me");
    }

    #[test]
    fn a_splice_that_does_not_fit_is_skipped_not_clamped() {
        // Removing two rows from an empty queue would, under clamping, look
        // like "remove nothing" and pass silently. It must be ignored instead,
        // so the queue never claims to have lost something it never had.
        let ev = splice("s", Target::NextTurn, 0, 2, &[]);
        let inbox = fold(&[ev]);
        assert!(inbox.is_empty());
    }

    #[test]
    fn an_unknown_target_is_skipped() {
        let mut ev = splice("s", Target::NextTurn, 0, 0, &[Msg::new("x").expect("id")]);
        ev.payload =
            Some(json!({"target": "somewhere-else", "start": 0, "removed": 0, "inserted": []}));
        let inbox = fold(&[ev]);
        assert!(
            inbox.is_empty(),
            "a queue this build does not know is not guessed at"
        );
    }

    #[test]
    fn inserting_in_the_middle_keeps_order() {
        let mut events = Vec::new();
        let mut inbox = Inbox::default();
        events.push(enqueue(
            "s",
            Target::NextStep,
            &inbox,
            &Msg::new("first").expect("id"),
        ));
        inbox = fold(&events);
        events.push(enqueue(
            "s",
            Target::NextStep,
            &inbox,
            &Msg::new("third").expect("id"),
        ));
        // Insert "second" between them.
        events.push(splice(
            "s",
            Target::NextStep,
            1,
            0,
            &[Msg::new("second").expect("id")],
        ));
        let inbox = fold(&events);
        let texts: Vec<&str> = inbox.next_step.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(texts, vec!["first", "second", "third"]);
    }

    #[test]
    fn a_msg_gets_a_fresh_id_each_time() {
        let a = Msg::new("same text").expect("id");
        let b = Msg::new("same text").expect("id");
        assert_ne!(
            a.id, b.id,
            "two prompts with the same words are two messages"
        );
        assert_eq!(a.id.len(), 32);
    }

    #[test]
    fn remove_takes_only_the_named_message() {
        let mut events = Vec::new();
        let mut inbox = Inbox::default();
        for text in ["first", "second", "third"] {
            events.push(enqueue(
                "s",
                Target::NextStep,
                &inbox,
                &Msg::new(text).expect("id"),
            ));
            inbox = fold(&events);
        }
        let second = inbox.next_step[1].id.clone();
        events.push(remove("s", &inbox, &second).expect("the pending message"));
        let after = fold(&events);
        let texts: Vec<&str> = after.next_step.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(texts, vec!["first", "third"]);
        assert_eq!(after.next_step[1].id, inbox.next_step[2].id);
    }

    #[test]
    fn remove_of_an_unknown_id_writes_nothing() {
        let inbox = Inbox::default();
        assert!(remove("s", &inbox, "missing").is_none());
    }

    #[test]
    fn move_reorders_in_one_splice_without_losing_or_duplicating_a_message() {
        let mut events = Vec::new();
        let mut inbox = Inbox::default();
        for text in ["a", "b", "c", "d"] {
            events.push(enqueue(
                "s",
                Target::NextTurn,
                &inbox,
                &Msg::new(text).expect("id"),
            ));
            inbox = fold(&events);
        }

        let d = inbox.next_turn[3].id.clone();
        events.push(move_item("s", &inbox, &d, 1).expect("move up"));
        let inbox = fold(&events);
        let texts: Vec<&str> = inbox.next_turn.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(texts, vec!["a", "d", "b", "c"]);

        let a = inbox.next_turn[0].id.clone();
        events.push(move_item("s", &inbox, &a, 3).expect("move down"));
        let inbox = fold(&events);
        let texts: Vec<&str> = inbox.next_turn.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(texts, vec!["d", "b", "c", "a"]);

        assert!(move_item("s", &inbox, &a, 3).is_none(), "same index");
        assert!(move_item("s", &inbox, &a, 9).is_none(), "past the end");
        assert!(move_item("s", &inbox, "missing", 0).is_none());
    }

    #[test]
    fn source_and_time_survive_a_move_but_an_old_row_stays_unrecorded() {
        let mut events = Vec::new();
        let mut inbox = Inbox::default();
        let first = Msg::new("from the web").expect("id").with_source("web");
        let second = Msg::new("from a child")
            .expect("id")
            .with_source("subagent");
        for msg in [&first, &second] {
            let mut ev = enqueue("s", Target::NextTurn, &inbox, msg);
            ev.ts = if msg.source.as_deref() == Some("web") {
                1_700_000_000_000
            } else {
                1_700_000_001_000
            };
            events.push(ev);
            inbox = fold(&events);
        }
        assert_eq!(inbox.next_turn[0].at, Some(1_700_000_000_000));
        assert_eq!(inbox.next_turn[0].source.as_deref(), Some("web"));

        let moved = move_item("s", &inbox, &first.id, 1).expect("move");
        events.push(moved);
        let after = fold(&events);
        assert_eq!(after.next_turn[1].source.as_deref(), Some("web"));
        assert_eq!(
            after.next_turn[1].at,
            Some(1_700_000_000_000),
            "a move must not rewrite the message's arrival time"
        );

        // A row written before the fields existed has neither, and the fold does
        // not invent a source or a 1970 timestamp for it.
        let legacy = Event::new(
            "s",
            EventType::AGENT_INBOX,
            Some(json!({
                "target": "next-turn",
                "start": 2,
                "removed": 0,
                "inserted": [{"id": "legacy", "text": "old row"}],
            })),
        );
        let mut with_legacy = events.clone();
        with_legacy.push(legacy);
        let after_legacy = fold(&with_legacy);
        assert_eq!(after_legacy.next_turn[2].source, None);
        assert_eq!(after_legacy.next_turn[2].at, None);
    }

    #[test]
    fn a_pause_row_is_folded_and_does_not_touch_either_queue() {
        let mut events = Vec::new();
        let mut inbox = Inbox::default();
        for target in [Target::NextTurn, Target::NextStep] {
            events.push(enqueue("s", target, &inbox, &Msg::new("kept").expect("id")));
            inbox = fold(&events);
        }
        events.push(set_paused("s", true));
        let paused = fold(&events);
        assert!(paused.paused);
        assert_eq!(paused.next_turn.len(), 1);
        assert_eq!(paused.next_step.len(), 1);

        events.push(set_paused("s", false));
        let resumed = fold(&events);
        assert!(!resumed.paused);
        assert_eq!(resumed.next_turn.len(), 1);
        assert_eq!(resumed.next_step.len(), 1);
    }
}
