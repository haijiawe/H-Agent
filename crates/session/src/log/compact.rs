//! Context compaction (port of `forge-go/internal/session/compact.go` and
//! `compact_wire.go`).
//!
//! Compaction replaces the oldest complete history with one summary record. The
//! log is append-only, so nothing is rewritten: a `compaction/summary` event
//! declares the seq range it stands in for, and every reader folds the log
//! through it.
//!
//! The module is split the same way the Go original is, and for the same reason:
//! [`plan_compaction`] is a pure selector that decides *what* could be replaced,
//! and [`compact`] is a writer that only ever appends one record. The rules exist
//! to protect a transcript — a cut inside a turn, or between a tool call and its
//! result, produces a projection a UI cannot render and a resume path that
//! misattributes work. A pure selector makes each rule individually testable, and
//! a writer that only appends makes it impossible for compaction to corrupt
//! history even when handed a bad plan.

use std::collections::HashMap;

use agent_evolution_core::{Error, ErrorKind, Event, EventType, Result};
use serde_json::{json, Value};

use crate::store::Store;

/// A plan's range already overlaps a range an earlier summary replaced.
/// Appending a second summary for history that is already hidden is a bug rather
/// than idempotency, so the write is refused and nothing is appended.
pub const ERR_ALREADY_COMPACTED: &str = "session: range already compacted";

/// A structurally impossible plan: a zero `from`, a `to` before `from`, or a
/// `to` naming a seq the log does not have yet. Such a plan cannot describe real
/// history, and guessing at the caller's intent would hide the wrong events.
pub const ERR_INVALID_PLAN: &str = "session: invalid compaction plan";

/// An event slice that cannot be reasoned about: a zero seq, or seqs that do not
/// ascend. The store never produces such a slice, so it is a caller bug, and a
/// guess would cut the wrong range.
pub const ERR_INVALID_LOG: &str = "session: invalid event log for compaction";

/// A compaction whose summary carries no text. An empty summary hides the
/// conversation and replaces it with nothing, so it is refused rather than
/// appended.
pub const ERR_EMPTY_SUMMARY: &str = "session: compaction summary is empty";

/// How many of the most recent turns [`plan_compaction`] keeps verbatim when the
/// caller passes 0. Two is the current turn plus the one before it: the pair a
/// follow-up question almost always refers to.
pub const DEFAULT_KEEP_TURNS: usize = 2;

/// The size budget [`TruncatingSummarizer`] uses when its budget is unset: large
/// enough to keep the shape of a long history, small enough that the summary
/// never becomes the context problem it was meant to solve.
pub const DEFAULT_SUMMARY_BYTES: usize = 2048;

/// Caps one event's excerpt inside a generated summary, so a single 64 KiB tool
/// result cannot consume the whole budget and hide the rest of the history.
const SNIPPET_BYTES: usize = 120;

/// `agent_evolution_core::Error` carries no downcast target, so the four refusals are
/// identified by the message each one starts with — the same strings the Go
/// sentinels use, which is what lets a ported test read either implementation.
pub fn is_already_compacted(err: &Error) -> bool {
    err.message().starts_with(ERR_ALREADY_COMPACTED)
}

pub fn is_invalid_plan(err: &Error) -> bool {
    err.message().starts_with(ERR_INVALID_PLAN)
}

pub fn is_invalid_log(err: &Error) -> bool {
    err.message().starts_with(ERR_INVALID_LOG)
}

pub fn is_empty_summary(err: &Error) -> bool {
    err.message().starts_with(ERR_EMPTY_SUMMARY)
}

/// Names the seq range a compaction replaces. `from` and `to` are inclusive, so
/// `[from, to]` is exactly the set of events whose content the summary stands in
/// for. `reason` is for humans and operator logs; it is never persisted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompactPlan {
    pub from: u64,
    pub to: u64,
    pub reason: String,
}

impl CompactPlan {
    pub fn from(&self) -> u64 {
        self.from
    }

    pub fn to(&self) -> u64 {
        self.to
    }

    pub fn reason(&self) -> &str {
        &self.reason
    }

    /// A zero plan means "nothing worth compacting", not failure.
    pub fn is_empty(&self) -> bool {
        self.to == 0
    }
}

/// An inclusive seq range. Compaction reasons in ranges rather than slice
/// offsets because the log is the durable artifact: a range still means the same
/// thing after a replay, an index does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SeqSpan {
    from: u64,
    to: u64,
}

impl SeqSpan {
    fn new(from: u64, to: u64) -> SeqSpan {
        SeqSpan { from, to }
    }

    /// Whether two inclusive ranges share at least one seq.
    fn overlaps(self, other: SeqSpan) -> bool {
        self.from <= other.to && other.from <= self.to
    }
}

/// One turn's inclusive seq range. `closed` reports that a `turn/end` closed it:
/// an open block is the live tail of the session, so it is never a compaction
/// boundary.
#[derive(Debug, Clone, Copy)]
struct TurnBlock {
    span: SeqSpan,
    closed: bool,
}

/// Selects the oldest complete history that can be replaced by a summary, keeping
/// the most recent `keep_turns` turns verbatim (0 means [`DEFAULT_KEEP_TURNS`]).
///
/// A zero plan is not a failure: a short session, a session whose turns are all
/// inside the kept window, and a log whose tool pairs straddle every candidate
/// boundary are all normal states. Callers use [`CompactPlan::is_empty`] to decide
/// whether to call [`compact`] at all.
///
/// The rules, in the order they are applied:
///
/// 1. Turn atomicity. A turn runs from `turn/start` to `turn/end`, so the range
///    may end only at a `turn/end`, never inside one.
/// 2. Tool pairing. A `tool/call` and its `tool/result` are one unit; a call whose
///    result lands in a later turn glues the turns together.
/// 3. Already-compacted ranges are never re-included.
/// 4. The most recent `keep_turns` turns stay verbatim.
///
/// The function is pure: it reads the slice, returns a value, performs no I/O and
/// keeps no state.
pub fn plan_compaction(events: &[Event], keep_turns: usize) -> Result<CompactPlan> {
    let mut planner = CompactionPlanner::new(keep_turns);
    for event in events {
        planner.push(event)?;
    }
    Ok(planner.finish())
}

/// The streaming form of [`plan_compaction`].
///
/// Feed events in log order with [`push`](Self::push), then call
/// [`finish`](Self::finish). The builder keeps only the metadata the selector
/// needs — turn spans, tool-pair spans, the last seq already summarized, and the
/// last seq seen — so a store reader can plan a large log without retaining
/// every payload. `finish` applies the same rules as [`plan_compaction`].
#[derive(Debug)]
pub struct CompactionPlanner {
    keep_turns: usize,
    index: usize,
    prev_seq: u64,
    last_seq: u64,
    settled: u64,
    turns: Vec<TurnBlock>,
    spans: Vec<SeqSpan>,
    current: SeqSpan,
    open: bool,
    calls: HashMap<String, u64>,
}

impl CompactionPlanner {
    pub fn new(keep_turns: usize) -> Self {
        Self {
            keep_turns: if keep_turns == 0 {
                DEFAULT_KEEP_TURNS
            } else {
                keep_turns
            },
            index: 0,
            prev_seq: 0,
            last_seq: 0,
            settled: 0,
            turns: Vec::new(),
            spans: Vec::new(),
            current: SeqSpan::new(0, 0),
            open: false,
            calls: HashMap::new(),
        }
    }

    /// Feed one event. A zero seq or a seq that does not ascend is refused with
    /// the same [`ERR_INVALID_LOG`] message the slice form uses; the index in
    /// that message is the event's position in this stream.
    pub fn push(&mut self, event: &Event) -> Result<()> {
        if event.seq == 0 {
            return Err(Error::new(
                ErrorKind::NotDense,
                format!("{ERR_INVALID_LOG}: event at index {} has seq 0", self.index),
            ));
        }
        if event.seq <= self.prev_seq {
            return Err(Error::new(
                ErrorKind::NotDense,
                format!(
                    "{ERR_INVALID_LOG}: seq {} at index {} does not follow {}",
                    event.seq, self.index, self.prev_seq
                ),
            ));
        }
        let previous = self.prev_seq;
        self.prev_seq = event.seq;
        self.last_seq = event.seq;
        self.index += 1;

        // Rule 3: everything up to the last summary is already replaced.
        if event.typ == EventType::COMPACTION_SUMMARY.as_str() {
            let (_, end) = replaced_span(event);
            if end > self.settled {
                self.settled = end;
            }
        }

        let typ = event.typ.as_str();
        if typ == EventType::TURN_START.as_str() {
            if self.open {
                // A new turn while the previous one is still open means its
                // turn/end is missing. Keep the block so no cut can land inside
                // it, but mark it unclosed so it is never chosen as a boundary.
                self.current.to = previous;
                self.turns.push(TurnBlock {
                    span: self.current,
                    closed: false,
                });
                self.spans.push(self.current);
            }
            self.current = SeqSpan::new(event.seq, event.seq);
            self.open = true;
        } else if typ == EventType::TURN_END.as_str() {
            if self.open {
                self.current.to = event.seq;
                self.turns.push(TurnBlock {
                    span: self.current,
                    closed: true,
                });
                self.spans.push(self.current);
                self.open = false;
            } else {
                // A turn/end whose turn/start is lost (a log tail): the projection
                // synthesises a turn from it, so it is a one-event turn here too.
                let span = SeqSpan::new(event.seq, event.seq);
                self.turns.push(TurnBlock { span, closed: true });
                self.spans.push(span);
            }
        } else if self.open {
            self.current.to = event.seq;
        } else if event.turn != 0 {
            // Mid-turn start: the log begins inside a turn, so the first event
            // carrying a turn number opens an implicit block.
            self.current = SeqSpan::new(event.seq, event.seq);
            self.open = true;
        }

        // Rule 2: a call and its result are one atomic unit. Calls are keyed by
        // the same alias precedence the projection uses.
        if typ == EventType::TOOL_CALL.as_str() {
            if let Some(id) = payload_call_id(event.payload.as_ref()) {
                self.calls.entry(id).or_insert(event.seq);
            }
        } else if typ == EventType::TOOL_RESULT.as_str() {
            if let Some(id) = payload_call_id(event.payload.as_ref()) {
                if let Some(&call_seq) = self.calls.get(&id) {
                    self.spans.push(SeqSpan::new(call_seq, event.seq));
                }
            }
        }
        Ok(())
    }

    /// Close the last turn and apply the selector rules accumulated so far.
    pub fn finish(mut self) -> CompactPlan {
        if self.open && self.last_seq != 0 {
            self.current.to = self.last_seq;
            self.turns.push(TurnBlock {
                span: self.current,
                closed: false,
            });
            self.spans.push(self.current);
        }
        finish_plan(
            self.turns,
            self.spans,
            self.settled,
            self.last_seq,
            self.keep_turns,
        )
    }
}

/// Plan a compaction by streaming the store instead of materialising its events.
pub fn plan_compaction_from_store(store: &Store, keep_turns: usize) -> Result<CompactPlan> {
    let mut planner = CompactionPlanner::new(keep_turns);
    store.read_from(0, |event| planner.push(event))?;
    Ok(planner.finish())
}

fn finish_plan(
    turns: Vec<TurnBlock>,
    spans: Vec<SeqSpan>,
    settled: u64,
    last_seq: u64,
    keep_turns: usize,
) -> CompactPlan {
    if last_seq == 0 {
        return CompactPlan::default();
    }
    let mut from = settled.saturating_add(1);
    if from > last_seq {
        return CompactPlan::default(); // the whole log is already summarized
    }

    let atomic = merge_spans(spans);

    // A plan must also *start* on an atomic boundary: a range that begins inside a
    // turn would split it just as surely as one that ends there.
    from = advance_boundary(from, &atomic);

    // Rule 4: the last keep_turns turns are off limits, and the cut is the end of
    // the newest turn that is still eligible. The arithmetic is signed because
    // `keep_turns` can exceed the number of turns, and the Go original then walks
    // to a negative index and returns the zero plan.
    let eligible = turns.len() as isize - keep_turns as isize;
    let mut idx = eligible - 1;
    while idx >= 0 && !turns[idx as usize].closed {
        idx -= 1; // an unclosed turn can never be a boundary; look further back
    }
    if idx < 0 {
        return CompactPlan::default();
    }

    // A candidate cut that would split an atomic unit retreats to the start of
    // that unit. It never advances: advancing would compact a turn the caller
    // asked to keep.
    let cut = retreat_cut(turns[idx as usize].span.to, &atomic);
    if cut < from {
        return CompactPlan::default();
    }
    // A range that holds no complete turn replaces nothing: it would swap a
    // session/start or a stray event for a summary and shrink no conversation.
    if !covers_turn(&turns, from, cut) {
        return CompactPlan::default();
    }
    CompactPlan {
        from,
        to: cut,
        reason: format!(
            "replace seq {from}..{cut} with a summary; keep the last {keep_turns} of {} turns verbatim",
            turns.len()
        ),
    }
}

/// The `callId`/`call_id`/`id` alias chain, first non-empty wins — the same order
/// `projection` reads them in.
fn payload_call_id(payload: Option<&Value>) -> Option<String> {
    let object = payload?.as_object()?;
    for key in ["callId", "call_id", "id"] {
        if let Some(text) = object.get(key).and_then(Value::as_str) {
            if !text.is_empty() {
                return Some(text.to_string());
            }
        }
    }
    None
}

/// Flattens overlapping spans into disjoint ones, sorted by start. Merely adjacent
/// spans are deliberately not merged: two spans that touch still leave a legal cut
/// between them, and merging would throw away usable history.
fn merge_spans(mut spans: Vec<SeqSpan>) -> Vec<SeqSpan> {
    if spans.len() < 2 {
        return spans;
    }
    spans.sort_by_key(|span| span.from);
    let mut out: Vec<SeqSpan> = Vec::with_capacity(spans.len());
    for span in spans {
        match out.last_mut() {
            Some(last) if span.from <= last.to => {
                if span.to > last.to {
                    last.to = span.to;
                }
            }
            _ => out.push(span),
        }
    }
    out
}

/// Whether `[from, to]` holds at least one whole closed turn. A range without one
/// is not worth compacting, and is the shape a greedy cut takes when tool pairs
/// have glued the whole history to the kept tail.
fn covers_turn(turns: &[TurnBlock], from: u64, to: u64) -> bool {
    turns
        .iter()
        .any(|block| block.closed && block.span.from >= from && block.span.to <= to)
}

/// Moves `seq` forward past any atomic span it falls inside, so a plan never
/// starts in the middle of a turn or of a call/result pair. Returns the smallest
/// boundary at or after `seq`.
fn advance_boundary(mut seq: u64, atomic: &[SeqSpan]) -> u64 {
    loop {
        let mut moved = false;
        for span in atomic {
            if seq > span.from && seq <= span.to {
                seq = span.to + 1;
                moved = true;
            }
        }
        if !moved {
            return seq;
        }
    }
}

/// Returns `cut`, or the last boundary before it when `cut` would split an atomic
/// span. It only ever moves backwards, because moving forward would compact a turn
/// the keep-turns rule protects.
fn retreat_cut(mut cut: u64, atomic: &[SeqSpan]) -> u64 {
    while cut > 0 {
        let mut moved = false;
        for span in atomic {
            if cut >= span.from && cut < span.to {
                cut = span.from.saturating_sub(1);
                moved = true;
            }
        }
        if !moved {
            return cut;
        }
    }
    cut
}

/// Reads the seq range a compaction event stands in for: the declared range from
/// its payload, and the boundary at or before which history counts as summarized.
///
/// A summary with no readable `replaces` range — hand-written, or written by a
/// future producer that spells the range differently — is treated as covering
/// everything up to the marker itself. That is the strongest claim the event can
/// be making, and assuming less would let a later plan re-compact history the
/// summary already stands in for. The marker's own seq is included in `settled` so
/// a new plan never re-includes its predecessor.
fn replaced_span(event: &Event) -> (SeqSpan, u64) {
    let declared = event
        .payload
        .as_ref()
        .and_then(|payload| payload.get("replaces"))
        .and_then(|replaces| {
            let from = replaces.get("from").and_then(Value::as_u64)?;
            let to = replaces.get("to").and_then(Value::as_u64)?;
            Some(SeqSpan::new(from, to))
        })
        .filter(|span| span.to > 0)
        .map(|span| SeqSpan::new(span.from.max(1), span.to))
        .unwrap_or(SeqSpan::new(1, event.seq));
    let settled = declared.to.max(event.seq);
    (declared, settled)
}

/// The seq range a `compaction/summary` event claims to replace, expressed as
/// inclusive `(from, to)` bounds. Returns `None` for every other event type.
///
/// A summary with no readable `replaces` range is treated the same way
/// `replaced_span` treats it: it covers everything up to its own seq. That is
/// the strongest claim the record can make, so a writer checking for an
/// overlapping range fails closed instead of appending a second summary for
/// history that may already be represented.
pub fn summary_range(event: &Event) -> Option<(u64, u64)> {
    if event.typ != EventType::COMPACTION_SUMMARY.as_str() {
        return None;
    }
    let span = replaced_span(event).0;
    Some((span.from, span.to))
}

/// Appends exactly one `compaction/summary` event that replaces `[plan.from,
/// plan.to]` with `summary`. It never rewrites, truncates or reorders anything: the
/// event goes through [`Store::append`], which assigns the next seq, so an existing
/// record cannot change.
///
/// A plan is refused, appending nothing, when it is structurally impossible, when
/// its `to` names a seq the log does not have yet, when it overlaps a range an
/// earlier summary already replaced, or when the summary is empty. Refusals are
/// safe to retry with a corrected plan because no bytes were written.
///
/// `now_ms` supplies the event timestamp so a test can be deterministic; `None`
/// means "use the wall clock" (the store fills it in). The session id is taken from the
/// log itself: the plan names history, and the log it was computed from already
/// knows which session that history belongs to.
pub fn compact(
    store: &Store,
    plan: &CompactPlan,
    summary: &str,
    now_ms: Option<i64>,
) -> Result<()> {
    compact_with_meta(store, plan, summary, None, now_ms)
}

/// Like [`compact`], but carries optional accounting metadata (`model`,
/// `usage`, `usageReported`, …) on the summary row. The metadata is a nested
/// object, never mixed into the summary text, and a non-object is refused so
/// a reader never has to guess the shape of a known member.
pub fn compact_with_meta(
    store: &Store,
    plan: &CompactPlan,
    summary: &str,
    meta: Option<&Value>,
    now_ms: Option<i64>,
) -> Result<()> {
    if let Some(meta) = meta {
        if !meta.is_object() {
            return Err(Error::new(
                ErrorKind::Invalid,
                "session: compaction metadata must be a JSON object",
            ));
        }
    }
    if plan.from == 0 || plan.to < plan.from {
        return Err(Error::new(
            ErrorKind::Invalid,
            format!("{ERR_INVALID_PLAN}: from={} to={}", plan.from, plan.to),
        ));
    }
    if summary.trim().is_empty() {
        return Err(Error::new(
            ErrorKind::Refused,
            format!(
                "{ERR_EMPTY_SUMMARY}: refusing to replace seq {}..{} with no text",
                plan.from, plan.to
            ),
        ));
    }

    // One pass over the log yields the facts the write depends on: the session
    // id the event must carry, the last seq the plan may name, the ranges
    // already replaced, and the events inside the plan — the last of which is
    // what the region map is made of.
    let mut replaced: Vec<SeqSpan> = Vec::new();
    let mut last_seq = 0u64;
    let mut session_id = String::new();
    let mut folded: Vec<Event> = Vec::new();
    store.read_from(1, |event| {
        if session_id.is_empty() {
            session_id = event.session.clone();
        }
        if event.seq > last_seq {
            last_seq = event.seq;
        }
        if event.typ == EventType::COMPACTION_SUMMARY.as_str() {
            replaced.push(replaced_span(event).0);
        }
        if event.seq >= plan.from && event.seq <= plan.to {
            folded.push(event.clone());
        }
        Ok(())
    })?;
    if session_id.is_empty() {
        return Err(Error::new(
            ErrorKind::Invalid,
            format!(
                "{ERR_INVALID_PLAN}: log {} has no events to compact",
                store.path().display()
            ),
        ));
    }
    if plan.to > last_seq {
        return Err(Error::new(
            ErrorKind::Invalid,
            format!(
                "{ERR_INVALID_PLAN}: to={} is past the log's last seq {last_seq}",
                plan.to
            ),
        ));
    }

    let want = SeqSpan::new(plan.from, plan.to);
    for span in &replaced {
        if want.overlaps(*span) {
            return Err(Error::new(
                ErrorKind::Conflict,
                format!(
                    "{ERR_ALREADY_COMPACTED}: plan seq {}..{} overlaps the summary covering seq {}..{}",
                    plan.from, plan.to, span.from, span.to
                ),
            ));
        }
    }

    let mut payload = serde_json::Map::new();
    payload.insert("summary".into(), json!(summary));
    payload.insert("replaces".into(), json!({"from": plan.from, "to": plan.to}));
    // A map of what the range held, so a reader a day later knows turn 3 was the
    // failed build and turn 4 the fix instead of only "seq 12..40 is gone". The
    // bands are bounded by `MAX_BANDS`, so this row cannot grow with the session.
    if let Some(regions) =
        crate::history::regions::to_payload(&folded, crate::history::regions::MAX_BANDS)
    {
        payload.insert("regions".into(), regions);
    }
    if let Some(meta) = meta {
        payload.insert("meta".into(), meta.clone());
    }
    let mut event = Event::new(
        session_id,
        EventType::COMPACTION_SUMMARY,
        Some(Value::Object(payload)),
    );
    if let Some(ms) = now_ms {
        event.ts = ms;
    }
    store.append(&event)?;
    Ok(())
}

/// Turns a range of events into the text that will stand in for them.
///
/// The trait is declared here, in the consumer, because compaction is the only
/// thing that needs one: a provider-backed summary (an LLM) is an option, not a
/// dependency, so `agent-evolution-session` must not import one to name the shape it wants.
pub trait Summarizer {
    fn summarize(&self, events: &[Event]) -> Result<String>;

    /// Accounting facts about the call that produced the last summary. The
    /// session crate cannot name a provider or a token type, so the shape stays
    /// an opaque object; a summarizer with nothing to report returns `None`.
    fn metadata(&self) -> Option<Value> {
        None
    }
}

/// A deterministic, offline [`Summarizer`]: it joins each event's type and a short
/// excerpt of its text, then clips the result to the budget at a UTF-8 rune
/// boundary.
///
/// It exists so that tests and the CLI can compact without a provider and without
/// a network call. It reads no clock, uses no randomness and calls no model, so the
/// same events always produce the same summary — which is what makes a compaction
/// event reproducible in a test.
pub struct TruncatingSummarizer {
    /// Maximum size of the returned summary in bytes. Zero means
    /// [`DEFAULT_SUMMARY_BYTES`].
    pub budget: usize,
}

impl TruncatingSummarizer {
    pub fn new(budget: usize) -> TruncatingSummarizer {
        TruncatingSummarizer { budget }
    }
}

impl Default for TruncatingSummarizer {
    fn default() -> Self {
        TruncatingSummarizer {
            budget: DEFAULT_SUMMARY_BYTES,
        }
    }
}

impl Summarizer for TruncatingSummarizer {
    /// Renders events as one line per event and clips the output to the byte
    /// budget. An event whose payload cannot be decoded still contributes its
    /// type: an unreadable body is forward compatibility to tolerate, not a reason
    /// to drop the fact that the event happened.
    fn summarize(&self, events: &[Event]) -> Result<String> {
        let budget = if self.budget == 0 {
            DEFAULT_SUMMARY_BYTES
        } else {
            self.budget
        };
        let mut out = String::new();
        for event in events {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&event.seq.to_string());
            out.push(' ');
            out.push_str(&event.typ);
            let snippet = event_snippet(event);
            if !snippet.is_empty() {
                out.push_str(": ");
                out.push_str(&snippet);
            }
            // Stop early once the budget is spent: the tail is clipped anyway, and
            // a 10k-event log should not build a megabyte string to throw it away.
            if out.len() >= budget {
                break;
            }
        }
        Ok(clip_bytes(&out, budget))
    }
}

/// A one-line excerpt of an event's payload, using the same field aliases the
/// projection accepts so the summary names what the view shows.
fn event_snippet(event: &Event) -> String {
    let Some(payload) = event.payload.as_ref().and_then(Value::as_object) else {
        return String::new();
    };
    let mut snippet = String::new();
    for key in [
        "text", "content", "summary", "output", "message", "error", "name", "tool", "reason",
    ] {
        if let Some(text) = payload.get(key).and_then(Value::as_str) {
            if !text.is_empty() {
                snippet = text.to_string();
                break;
            }
        }
    }
    if snippet.is_empty() {
        return String::new();
    }
    // Collapse whitespace so one event stays one line: a multi-line tool output
    // would otherwise turn the summary into an unreadable block and make the line
    // count depend on payload formatting.
    clip_bytes(&snippet, SNIPPET_BYTES)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// At most `budget` bytes of `s`, cut at a UTF-8 rune boundary so the result is
/// always valid UTF-8, and marked with an ellipsis when truncated so a reader can
/// tell a clipped summary from a short one.
fn clip_bytes(s: &str, budget: usize) -> String {
    if budget == 0 {
        return String::new();
    }
    if s.len() <= budget {
        return s.to_string();
    }
    const ELLIPSIS: &str = "…"; // 3 bytes
    if budget > ELLIPSIS.len() {
        let kept = agent_evolution_core::text::truncate_utf8(s, budget - ELLIPSIS.len());
        format!("{kept}{ELLIPSIS}")
    } else {
        agent_evolution_core::text::truncate_utf8(s, budget).to_string()
    }
}

/// Compacts the log in place when there is something to compact, and reports
/// whether it wrote anything.
///
/// It exists because compaction needs both a [`Store`] (to append the one summary
/// record) and a [`Summarizer`] (to produce its text), and neither the agent loop
/// nor a UI needs to know about the other. A caller hands over both and learns only
/// "did a record land", so a surface can treat compaction as best effort: the log
/// is already correct whether or not this runs.
///
/// `keep_turns` is the verbatim tail the plan must preserve (0 means
/// [`DEFAULT_KEEP_TURNS`]). `min_events` is a floor on the log length: below it the
/// whole log is still the conversation the model should see, so planning is
/// skipped.
pub fn compact_log(
    store: &Store,
    summarizer: &dyn Summarizer,
    keep_turns: usize,
    min_events: u64,
) -> Result<bool> {
    // Planning only needs the selector metadata, not the events themselves.
    // The first pass keeps `CompactionPlanner` alive and drops each record as
    // it is folded; the second pass collects only the planned range. The old
    // shape held every `Event` (payload included) for the whole function.
    let mut planner = CompactionPlanner::new(keep_turns);
    let mut count = 0u64;
    let mut session_id = String::new();
    store.read_from(1, |event| {
        if session_id.is_empty() {
            session_id = event.session.clone();
        }
        count += 1;
        planner.push(event)
    })?;

    // Below the floor nothing worthwhile is compactable: the planner keeps the
    // recent tail verbatim, so a short log would lose at most a turn or two while
    // paying for a provider call and appending a record that can never be removed
    // (append-only).
    if count < min_events {
        return Ok(false);
    }

    let plan = planner.finish();
    if plan.is_empty() {
        // The log is empty, already summarized, or the recent turns are all that is
        // left. That is an answer, not a failure, and it must not reach the caller
        // as an error or every idle turn would report a broken compaction.
        return Ok(false);
    }

    // Exactly the events the plan covers, in log order: the summary replaces that
    // range and nothing else, so handing it the whole log (or the tail) would
    // describe events the record does not claim. A record appended between the
    // two passes is outside `from..=to` and is ignored.
    let mut covered: Vec<Event> = Vec::new();
    store.read_from(1, |event| {
        if event.seq >= plan.from && event.seq <= plan.to {
            covered.push(event.clone());
        }
        Ok(())
    })?;

    // No fallback text: a summary that is not the model's words would become the
    // permanent record of what those events said.
    //
    // The transaction is opened on the record *before* anyone is asked for text. If
    // the process dies here, a reader sees a `compaction/start` with no matching
    // `compaction/end` and knows a compaction was in flight — [`open_compaction`]
    // reports exactly that orphan, instead of a silent half-write.
    append_control(
        store,
        &session_id,
        EventType::COMPACTION_START,
        json!({"from": plan.from, "to": plan.to}),
    )?;

    // A summarizer error or an empty summary must never hide events: an empty
    // summary would become the permanent record of what the range said, and a
    // failure is the one case where giving the model *more* context is correct. So
    // the round is recorded as a failed transaction (`summary-error` + `end{ok:false}`)
    // and the history stays visible; the turn proceeds because compaction is best
    // effort and the log is already correct.
    let summary = match summarizer.summarize(&covered) {
        Ok(text) if !text.trim().is_empty() => text,
        Ok(_) => {
            let mut payload =
                json!({"reason": "empty", "message": "the summarizer returned no text"});
            if let Some(meta) = summarizer.metadata() {
                payload["meta"] = meta;
            }
            append_control(
                store,
                &session_id,
                EventType::COMPACTION_SUMMARY_ERROR,
                payload,
            )?;
            append_control(
                store,
                &session_id,
                EventType::COMPACTION_END,
                json!({"ok": false, "reason": "empty"}),
            )?;
            return Ok(false);
        }
        Err(err) => {
            let mut payload = json!({"reason": "error", "message": err.message()});
            if let Some(meta) = summarizer.metadata() {
                payload["meta"] = meta;
            }
            append_control(
                store,
                &session_id,
                EventType::COMPACTION_SUMMARY_ERROR,
                payload,
            )?;
            append_control(
                store,
                &session_id,
                EventType::COMPACTION_END,
                json!({"ok": false, "reason": "error"}),
            )?;
            return Ok(false);
        }
    };
    let meta = summarizer.metadata();

    // A real clock, never zero: the summary is a normal log record, and a zero ts
    // would make it the first event on every timestamp-ordered reader.
    match compact_with_meta(store, &plan, &summary, meta.as_ref(), None) {
        Ok(()) => {
            append_control(
                store,
                &session_id,
                EventType::COMPACTION_END,
                json!({"ok": true}),
            )?;
            Ok(true)
        }
        // The plan and the append are not one atomic step: another compactor can
        // write a summary for the same range between our read and our append. That
        // is the "already done" outcome — an expected race, not a broken log, so the
        // caller must not fail the turn over it.
        Err(err) if is_already_compacted(&err) => {
            append_control(
                store,
                &session_id,
                EventType::COMPACTION_END,
                json!({"ok": false, "reason": "already-compacted"}),
            )?;
            Ok(false)
        }
        Err(err) => {
            append_control(
                store,
                &session_id,
                EventType::COMPACTION_END,
                json!({"ok": false, "reason": "error"}),
            )?;
            Err(Error::new(
                err.kind(),
                format!("session: compact log {}: {}", store.path().display(), err),
            ))
        }
    }
}

/// Appends one control event of a compaction transaction. The session id comes from
/// the log being compacted, so the bracket lands in the same stream as the summary
/// it describes.
fn append_control(
    store: &Store,
    session_id: &str,
    typ: EventType,
    payload: serde_json::Value,
) -> Result<()> {
    let event = Event::new(session_id, typ, Some(payload));
    store.append(&event)?;
    Ok(())
}

/// The seq of a `compaction/start` that never got its `compaction/end`: a compaction
/// that died in flight. Returns `None` when every transaction on the log is closed.
///
/// This is the only thing an operator can see from a crash mid-compaction; a reader
/// that trusts a half-written range would otherwise treat a partial summary as the
/// whole story. It reads, it does not repair — the log is append-only.
pub fn open_compaction(store: &Store) -> Result<Option<u64>> {
    let mut open: Option<u64> = None;
    store.read_from(1, |event| {
        if event.typ == EventType::COMPACTION_START.as_str() {
            open = Some(event.seq);
        } else if event.typ == EventType::COMPACTION_END.as_str() {
            open = None;
        }
        Ok(())
    })?;
    Ok(open)
}

/// The seq range the newest compaction summary in the log replaces, for telling an
/// operator how much history one compaction folded.
///
/// The range is read back from the record rather than taken from the plan that
/// produced it: the number a caller prints must be the one a reader will honour,
/// and a second compactor may have won the append.
pub fn last_compacted_span(store: &Store) -> Option<(u64, u64)> {
    let mut found: Option<(u64, u64)> = None;
    let read = store.read_from(1, |event| {
        if event.typ != EventType::COMPACTION_SUMMARY.as_str() {
            return Ok(());
        }
        let Some(payload) = event.payload.as_ref() else {
            return Ok(());
        };
        let Some(replaces) = payload.get("replaces") else {
            return Ok(());
        };
        let (Some(from), Some(to)) = (
            replaces.get("from").and_then(Value::as_u64),
            replaces.get("to").and_then(Value::as_u64),
        ) else {
            // Undecodable payloads belong to a log this build cannot fully read;
            // the previous summary is still a truthful answer.
            return Ok(());
        };
        // Log order is append order, so the last summary seen wins.
        found = Some((from, to));
        Ok(())
    });
    match read {
        Ok(()) => found,
        Err(_) => None,
    }
}
