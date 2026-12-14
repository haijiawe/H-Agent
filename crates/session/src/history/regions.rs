//! The regions a compaction folds: a bounded map of what the summary stands in for.
//!
//! `compaction/summary` names the seq range it replaces — `{from, to}` — which
//! says how much was folded but not *what* was in it. A later turn that reads
//! the summary therefore knows a range vanished, not that turn 3 was the failed
//! build and turn 4 the fix. This module turns the folded events into a bounded
//! list of **bands**: each band is a run of turns, carrying its seq range, how
//! many events and tool calls it held, and whether it ended badly or never
//! ended.
//!
//! Two decisions are load-bearing:
//!
//! - **Bands, not turns.** A hundred-turn range would produce a hundred rows and
//!   the map would cost more than the summary it describes. Consecutive turns are
//!   merged into at most `max_bands` bands, so the payload's size is a property
//!   of the constant, not of how long the session ran.
//! - **Only what the log says.** `failed` is a `turn/end` whose `reason` is one of
//!   error, cancelled or interrupted, or an `error` event inside the band; `open`
//!   is a band with no `turn/end` at all. Nothing is inferred from the text.

use agent_evolution_core::{Event, EventType};

/// One band of a folded range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region {
    /// First seq in the band.
    pub from: u64,
    /// Last seq in the band.
    pub to: u64,
    /// First turn in the band; 0 for events recorded before any turn opened.
    pub turn_first: u32,
    /// Last turn in the band.
    pub turn_last: u32,
    /// Events in the band.
    pub events: usize,
    /// `tool/call` events in the band — calls, not results, so a refusal that
    /// never produced a result still counts as an attempt.
    pub tools: usize,
    /// The band contains a failed or cancelled turn end, or an `error` event.
    pub failed: bool,
    /// The band has no `turn/end` at all: the transcript was cut mid-turn.
    pub open: bool,
}

/// How many bands a fold may describe. Small enough to sit in a payload beside
/// the summary without competing with it.
pub const MAX_BANDS: usize = 12;

/// Partition a folded range into at most `max_bands` bands, in log order.
///
/// `max_bands` of 0 means [`MAX_BANDS`]. Events with seq 0 are skipped, as
/// everywhere else in this crate: they are not in the log.
pub fn partition(events: &[Event], max_bands: usize) -> Vec<Region> {
    let max_bands = if max_bands == 0 { MAX_BANDS } else { max_bands };
    let mut buckets: Vec<Region> = Vec::new();
    for event in events.iter().filter(|event| event.seq > 0) {
        match buckets.last_mut() {
            Some(bucket) if bucket.turn_last == event.turn => {
                bucket.to = bucket.to.max(event.seq);
                bucket.events += 1;
                if event.typ == EventType::TOOL_CALL.as_str() {
                    bucket.tools += 1;
                }
                bucket.failed |= is_failure(event);
                // A band stops being open once the turn that opened it closes.
                if event.typ == EventType::TURN_END.as_str() {
                    bucket.open = false;
                }
            }
            _ => {
                let mut bucket = Region {
                    from: event.seq,
                    to: event.seq,
                    turn_first: event.turn,
                    turn_last: event.turn,
                    events: 1,
                    tools: usize::from(event.typ == EventType::TOOL_CALL.as_str()),
                    failed: is_failure(event),
                    // A turn is open until its `turn/end` appears; events before
                    // any turn (turn 0) are preamble and are never open.
                    open: event.turn > 0 && event.typ != EventType::TURN_END.as_str(),
                };
                if event.typ == EventType::TURN_END.as_str() {
                    bucket.open = false;
                }
                buckets.push(bucket);
            }
        }
    }
    if buckets.len() <= max_bands {
        return buckets;
    }
    merge_to(buckets, max_bands)
}

/// Merge adjacent buckets, evenly, until there are at most `max_bands`.
///
/// Even chunks rather than "merge the smallest": the result should be a map you
/// can read in order, and unequal bands would make one row mean thirty turns
/// while its neighbour means one.
fn merge_to(buckets: Vec<Region>, max_bands: usize) -> Vec<Region> {
    let size = buckets.len().div_ceil(max_bands);
    let mut out: Vec<Region> = Vec::new();
    for chunk in buckets.chunks(size) {
        let mut merged = chunk[0].clone();
        for next in &chunk[1..] {
            merged.to = next.to;
            merged.turn_last = next.turn_last;
            merged.events += next.events;
            merged.tools += next.tools;
            merged.failed |= next.failed;
            merged.open = next.open;
        }
        out.push(merged);
    }
    out
}

fn is_failure(event: &Event) -> bool {
    if event.typ == EventType::ERROR.as_str() {
        return true;
    }
    if event.typ != EventType::TURN_END.as_str() {
        return false;
    }
    matches!(
        reason_of(event).as_deref(),
        Some("error") | Some("cancelled") | Some("interrupted")
    )
}

fn reason_of(event: &Event) -> Option<String> {
    event
        .payload
        .as_ref()?
        .get("reason")?
        .as_str()
        .map(str::to_string)
}

/// The regions as payload rows, or `None` when there is nothing to say.
///
/// The shape is the payload's, not a second struct: `{from, to, turns: [first,
/// last], events, tools, failed, open}`.
pub fn to_payload(events: &[Event], max_bands: usize) -> Option<serde_json::Value> {
    let regions = partition(events, max_bands);
    if regions.is_empty() {
        return None;
    }
    let rows: Vec<serde_json::Value> = regions
        .iter()
        .map(|region| {
            serde_json::json!({
                "from": region.from,
                "to": region.to,
                "turns": [region.turn_first, region.turn_last],
                "events": region.events,
                "tools": region.tools,
                "failed": region.failed,
                "open": region.open,
            })
        })
        .collect();
    Some(serde_json::Value::Array(rows))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event(seq: u64, turn: u32, typ: EventType, payload: Option<serde_json::Value>) -> Event {
        let mut event = Event::new("s", typ, payload);
        event.seq = seq;
        event.id = format!("e{seq}");
        event.ts = 1_700_000_000_000 + seq as i64;
        event.turn = turn;
        event
    }

    fn turn_of(seq: u64, turn: u32) -> Event {
        event(
            seq,
            turn,
            EventType::USER_MESSAGE,
            Some(json!({"text":"x"})),
        )
    }

    fn tool_of(seq: u64, turn: u32) -> Event {
        event(
            seq,
            turn,
            EventType::TOOL_CALL,
            Some(json!({"tool":"fs_read"})),
        )
    }

    fn end_of(seq: u64, turn: u32, reason: &str) -> Event {
        event(
            seq,
            turn,
            EventType::TURN_END,
            Some(json!({"reason": reason})),
        )
    }

    #[test]
    fn one_band_per_turn_until_the_ceiling() {
        let events = vec![
            turn_of(1, 1),
            tool_of(2, 1),
            end_of(3, 1, "completed"),
            turn_of(4, 2),
            tool_of(5, 2),
            tool_of(6, 2),
            end_of(7, 2, "error"),
        ];
        let regions = partition(&events, 0);
        assert_eq!(regions.len(), 2, "{regions:?}");
        assert_eq!(regions[0].from, 1);
        assert_eq!(regions[0].to, 3);
        assert_eq!(regions[0].tools, 1);
        assert!(!regions[0].failed);
        assert!(!regions[0].open, "the band closed with a turn/end");
        assert_eq!(regions[1].tools, 2);
        assert!(regions[1].failed, "reason=error is a failure");
    }

    #[test]
    fn a_band_without_a_turn_end_is_open_and_a_ceiling_merges_neighbours() {
        let mut events = Vec::new();
        for turn in 1..=6u32 {
            events.push(turn_of(turn as u64 * 3 - 2, turn));
            events.push(tool_of(turn as u64 * 3 - 1, turn));
            if turn < 6 {
                events.push(end_of(turn as u64 * 3, turn, "completed"));
            }
        }
        let all = partition(&events, 0);
        assert_eq!(all.len(), 6);
        assert!(all[5].open, "turn 6 never ended");
        assert!(!all[4].open);

        let merged = partition(&events, 3);
        assert_eq!(merged.len(), 3, "{merged:?}");
        assert_eq!(merged[0].turn_first, 1);
        assert_eq!(merged[0].turn_last, 2);
        assert_eq!(merged[0].tools, 2);
        assert_eq!(merged[2].to, 17, "the last band ends at the last event");
        assert!(merged[2].open, "the last band carries the open turn");
    }

    #[test]
    fn the_payload_rows_are_the_shape_a_reader_expects() {
        let events = vec![turn_of(1, 1), tool_of(2, 1), end_of(3, 1, "interrupted")];
        let payload = to_payload(&events, 0).expect("rows");
        let rows = payload.as_array().expect("array");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["turns"], json!([1, 1]));
        assert_eq!(rows[0]["failed"], json!(true));
        assert_eq!(rows[0]["open"], json!(false));
        assert!(to_payload(&[], 0).is_none(), "nothing to describe");
    }
}
