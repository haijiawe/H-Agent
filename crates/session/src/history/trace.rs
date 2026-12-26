//! Diagnostic timeline for one turn.
//!
//! The report answers one question: where did a slow turn spend its time?
//! Queue wait, model response, tool execution, approval wait, crash reclaim
//! and failed provider attempts are attributed separately. An interval that was
//! never closed is reported as unknown (`None` plus a gap), not as zero.
//!
//! Privacy: the report contains stage names, millisecond totals, counts and
//! token totals only. Message bodies, tool arguments, tool output and error
//! text never enter it, so it is safe to show in a diagnostic surface.

use std::collections::VecDeque;

use h_agent_core::Event;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::fold::{approval_decision, approval_request, usage_record, TurnEndFields};

/// The buckets a turn's elapsed time can be attributed to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceStage {
    /// Accepted inbox work waiting for `turn/start`.
    Queue,
    /// `llm/call` to the matching `assistant/message` (includes failed attempts).
    Model,
    /// `tool/call` to `tool/result`, with overlapping approval wait subtracted.
    Tool,
    /// `approval/request` to the matching `approval/decision`.
    Approval,
    /// A recovered `turn/end` with reason `interrupted`: gap from the last
    /// recorded activity of that turn to the recovery row.
    Reclaim,
    /// Failed `assistant/attempt` rows (their own `durationMs`); this is a cost
    /// subset of the model wait, shown separately so retries are visible.
    Retry,
}

impl TraceStage {
    pub const ALL: [TraceStage; 6] = [
        TraceStage::Queue,
        TraceStage::Model,
        TraceStage::Tool,
        TraceStage::Approval,
        TraceStage::Reclaim,
        TraceStage::Retry,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            TraceStage::Queue => "queue",
            TraceStage::Model => "model",
            TraceStage::Tool => "tool",
            TraceStage::Approval => "approval",
            TraceStage::Reclaim => "reclaim",
            TraceStage::Retry => "retry",
        }
    }
}

/// What data was missing, so a `None` duration is explained rather than guessed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceGap {
    TurnStart,
    TurnEnd,
    ModelStart,
    ModelResponse,
    ToolResult,
    ApprovalDecision,
    AttemptDuration,
}

/// One stage's total. `duration_ms == None` means unknown, not zero.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageCost {
    pub stage: TraceStage,
    pub duration_ms: Option<i64>,
    /// Completed intervals (or attempt rows for `Retry`) behind the total.
    pub samples: usize,
}

/// Failed provider attempts and retry-related cost in this turn.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttemptSummary {
    /// Rows of `assistant/attempt` in this turn.
    pub failed: usize,
    /// Subset whose `outcome` is `retry`.
    pub retries_requested: usize,
    /// Sum of `durationMs` across failed attempts; `None` when there were no
    /// attempt rows or any row lacked a duration.
    pub duration_ms: Option<i64>,
    /// Sum of usage tokens consumed by failed attempts; `None` when no row
    /// carried usage.
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    /// From `turn/start.attempt` (1-based; `None` when omitted).
    pub turn_attempt: Option<u32>,
    /// From `turn/start.retryOf` (the earlier turn this turn retries).
    pub retry_of: Option<u32>,
}

/// A turn's diagnostic timeline.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnTrace {
    pub turn: u32,
    /// `turn/end.ts - turn/start.ts`; `None` when either boundary is missing.
    pub total_ms: Option<i64>,
    /// Every stage in fixed order; unknown stages carry `None`.
    pub stages: Vec<StageCost>,
    /// The stage with the largest known duration (ties broken by stage order).
    /// `None` when no stage has any recorded duration.
    pub primary_wait: Option<TraceStage>,
    pub attempts: AttemptSummary,
    /// Missing rows behind the unknown values.
    pub gaps: Vec<TraceGap>,
}

#[derive(Default)]
struct StageAcc {
    total: i64,
    samples: usize,
    unknown: bool,
}

impl StageAcc {
    fn add(&mut self, ms: i64) {
        self.total += ms.max(0);
        self.samples += 1;
    }

    fn mark_unknown(&mut self) {
        self.unknown = true;
    }

    fn finish(&self) -> Option<i64> {
        if self.samples == 0 || self.unknown {
            None
        } else {
            Some(self.total)
        }
    }
}

struct OpenInterval {
    id: Option<String>,
    start: i64,
}

fn string_of(value: Option<&Value>, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(text) = value.and_then(|v| v.get(*key)).and_then(Value::as_str) {
            if !text.is_empty() {
                return Some(text.to_string());
            }
        }
    }
    None
}

fn overlaps(a: (i64, i64), b: (i64, i64)) -> i64 {
    let start = a.0.max(b.0);
    let end = a.1.min(b.1);
    if end > start {
        end - start
    } else {
        0
    }
}

impl TurnTrace {
    /// Build the trace for `turn` from session events (in log order).
    ///
    /// Events whose `turn` differs are ignored except for the inbox rows that
    /// precede `turn/start`, which are how queue wait is measured.
    pub fn from_events(events: &[Event], turn: u32) -> TurnTrace {
        let mut gaps = Vec::new();
        let mut queue = StageAcc::default();
        let mut model = StageAcc::default();
        let mut tool = StageAcc::default();
        let mut approval = StageAcc::default();
        let mut reclaim = StageAcc::default();
        let mut retry = StageAcc::default();
        let mut attempts = AttemptSummary::default();

        let mut turn_start: Option<&Event> = None;
        let mut turn_end: Option<&Event> = None;

        let mut queue_start: Option<i64> = None;
        let mut model_start: Option<i64> = None;
        let mut open_tools: VecDeque<OpenInterval> = VecDeque::new();
        let mut open_approvals: VecDeque<OpenInterval> = VecDeque::new();
        let mut tool_intervals: Vec<(i64, i64)> = Vec::new();
        let mut approval_intervals: Vec<(i64, i64)> = Vec::new();

        let mut attempt_rows = 0usize;
        let mut attempt_duration_known = true;
        let mut attempt_duration = 0i64;
        let mut attempt_input: Option<i64> = None;
        let mut attempt_output: Option<i64> = None;

        for event in events {
            match event.typ.as_str() {
                "agent/inbox" if queue_start.is_none() => {
                    let inserted = event
                        .payload
                        .as_ref()
                        .and_then(|value| value.get("inserted"))
                        .and_then(Value::as_array)
                        .is_some_and(|items| !items.is_empty());
                    if inserted {
                        queue_start = Some(event.ts);
                    }
                }
                "turn/start" if event.turn == turn && turn_start.is_none() => {
                    turn_start = Some(event);
                    if let Some(start) = queue_start {
                        if event.ts >= start {
                            queue.add(event.ts - start);
                        }
                    }
                    let payload = event.payload.as_ref();
                    if let Some(attempt) = payload
                        .and_then(|v| v.get("attempt"))
                        .and_then(Value::as_u64)
                        .filter(|value| *value > 0)
                    {
                        attempts.turn_attempt = u32::try_from(attempt).ok();
                    }
                    if let Some(retry_of) = payload
                        .and_then(|v| v.get("retryOf").or_else(|| v.get("retry_of")))
                        .and_then(Value::as_u64)
                        .filter(|value| *value > 0)
                    {
                        attempts.retry_of = u32::try_from(retry_of).ok();
                    }
                }
                "turn/end" if event.turn == turn => {
                    turn_end = Some(event);
                }
                "llm/call" if event.turn == turn => {
                    if model_start.is_some() {
                        model.mark_unknown();
                        gaps.push(TraceGap::ModelStart);
                    }
                    model_start = Some(event.ts);
                }
                "assistant/attempt" if event.turn == turn => {
                    attempt_rows += 1;
                    attempts.failed = attempt_rows;
                    let outcome = event
                        .payload
                        .as_ref()
                        .and_then(|v| v.get("outcome"))
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if outcome == "retry" {
                        attempts.retries_requested += 1;
                    }
                    match event
                        .payload
                        .as_ref()
                        .and_then(|v| v.get("durationMs"))
                        .and_then(Value::as_i64)
                        .filter(|ms| *ms >= 0)
                    {
                        Some(ms) => {
                            attempt_duration += ms;
                            retry.add(ms);
                        }
                        None => {
                            attempt_duration_known = false;
                            retry.mark_unknown();
                        }
                    }
                    if let Some(usage) = event
                        .payload
                        .as_ref()
                        .and_then(|v| v.get("usage"))
                        .and_then(usage_record)
                    {
                        attempt_input = Some(attempt_input.unwrap_or(0) + usage.input_tokens);
                        attempt_output = Some(attempt_output.unwrap_or(0) + usage.output_tokens);
                    }
                }
                "assistant/message" if event.turn == turn => match model_start.take() {
                    Some(start) if event.ts >= start => model.add(event.ts - start),
                    Some(_) => {
                        model.mark_unknown();
                        gaps.push(TraceGap::ModelResponse);
                    }
                    None => {
                        model.mark_unknown();
                        gaps.push(TraceGap::ModelStart);
                    }
                },
                "tool/call" if event.turn == turn => {
                    let id = string_of(event.payload.as_ref(), &["callId", "call_id", "id"]);
                    open_tools.push_back(OpenInterval {
                        id,
                        start: event.ts,
                    });
                }
                "tool/result" if event.turn == turn => {
                    let id = string_of(event.payload.as_ref(), &["callId", "call_id", "id"]);
                    let position = match id.as_ref() {
                        Some(wanted) => open_tools
                            .iter()
                            .position(|open| open.id.as_ref() == Some(wanted)),
                        None => {
                            if open_tools.is_empty() {
                                None
                            } else {
                                Some(0)
                            }
                        }
                    };
                    match position.and_then(|index| open_tools.remove(index)) {
                        Some(open) if event.ts >= open.start => {
                            tool_intervals.push((open.start, event.ts));
                        }
                        Some(_) => {
                            tool.mark_unknown();
                            gaps.push(TraceGap::ToolResult);
                        }
                        None => {
                            tool.mark_unknown();
                            gaps.push(TraceGap::ToolResult);
                        }
                    }
                }
                "approval/request" if event.turn == turn => {
                    let fields = approval_request(event);
                    let id = fields.raw_id();
                    let id = if id.is_empty() { fields.call_id() } else { id };
                    open_approvals.push_back(OpenInterval {
                        id: if id.is_empty() { None } else { Some(id) },
                        start: event.ts,
                    });
                }
                "approval/decision" if event.turn == turn => {
                    let fields = approval_decision(event);
                    let id = if fields.id().is_empty() {
                        fields.call_id()
                    } else {
                        fields.id()
                    };
                    let position = if id.is_empty() {
                        if open_approvals.is_empty() {
                            None
                        } else {
                            Some(0)
                        }
                    } else {
                        open_approvals
                            .iter()
                            .position(|open| open.id.as_deref() == Some(id.as_str()))
                    };
                    if position.is_none() {
                        if !open_approvals.is_empty() {
                            approval.mark_unknown();
                            gaps.push(TraceGap::ApprovalDecision);
                        }
                    } else if let Some(open) =
                        position.and_then(|index| open_approvals.remove(index))
                    {
                        if event.ts >= open.start {
                            approval_intervals.push((open.start, event.ts));
                        } else {
                            approval.mark_unknown();
                            gaps.push(TraceGap::ApprovalDecision);
                        }
                    }
                }
                _ => {}
            }
        }

        if turn_start.is_none() {
            gaps.push(TraceGap::TurnStart);
        }
        if turn_end.is_none() {
            gaps.push(TraceGap::TurnEnd);
        }
        if model_start.is_some() {
            model.mark_unknown();
            gaps.push(TraceGap::ModelResponse);
        }
        if !open_tools.is_empty() {
            tool.mark_unknown();
            gaps.push(TraceGap::ToolResult);
        }
        if !open_approvals.is_empty() {
            approval.mark_unknown();
            gaps.push(TraceGap::ApprovalDecision);
        }

        for (start, end) in &tool_intervals {
            let waited = approval_intervals
                .iter()
                .map(|approval_interval| overlaps((*start, *end), *approval_interval))
                .sum::<i64>();
            tool.add((end - start) - waited);
        }
        for (start, end) in &approval_intervals {
            approval.add(end - start);
        }

        if attempt_rows == 0 {
            attempts.duration_ms = None;
            retry.mark_unknown();
        } else if attempt_duration_known {
            attempts.duration_ms = Some(attempt_duration);
            attempts.input_tokens = attempt_input;
            attempts.output_tokens = attempt_output;
        } else {
            attempts.duration_ms = None;
            attempts.input_tokens = attempt_input;
            attempts.output_tokens = attempt_output;
            gaps.push(TraceGap::AttemptDuration);
        }
        if attempt_rows == 0 {
            attempts.input_tokens = None;
            attempts.output_tokens = None;
        }

        // Reclaim measures how long a crashed turn stayed open before a later
        // writer closed it as `interrupted`.
        if let (Some(start_event), Some(end_event)) = (turn_start, turn_end) {
            let reason = event_turn_end_reason(end_event);
            if reason == "interrupted" {
                if let Some(last) = last_turn_ts_before(end_event, events, turn, start_event.ts) {
                    if end_event.ts >= last {
                        reclaim.add(end_event.ts - last);
                    }
                }
            }
        }

        let total_ms = match (turn_start, turn_end) {
            (Some(start), Some(end)) if end.ts >= start.ts => Some(end.ts - start.ts),
            (Some(_), Some(_)) => {
                gaps.push(TraceGap::TurnEnd);
                None
            }
            _ => None,
        };

        let stages = vec![
            StageCost {
                stage: TraceStage::Queue,
                duration_ms: queue.finish(),
                samples: queue.samples,
            },
            StageCost {
                stage: TraceStage::Model,
                duration_ms: model.finish(),
                samples: model.samples,
            },
            StageCost {
                stage: TraceStage::Tool,
                duration_ms: tool.finish(),
                samples: tool.samples,
            },
            StageCost {
                stage: TraceStage::Approval,
                duration_ms: approval.finish(),
                samples: approval.samples,
            },
            StageCost {
                stage: TraceStage::Reclaim,
                duration_ms: reclaim.finish(),
                samples: reclaim.samples,
            },
            StageCost {
                stage: TraceStage::Retry,
                duration_ms: retry.finish(),
                samples: retry.samples,
            },
        ];

        let mut primary_wait: Option<(TraceStage, i64)> = None;
        for stage in &stages {
            if let Some(ms) = stage.duration_ms {
                match primary_wait {
                    Some((_, best)) if best >= ms => {}
                    _ => primary_wait = Some((stage.stage, ms)),
                }
            }
        }

        TurnTrace {
            turn,
            total_ms,
            stages,
            primary_wait: primary_wait.map(|(stage, _)| stage),
            attempts,
            gaps,
        }
    }

    /// The duration recorded for one stage, if known.
    pub fn stage(&self, stage: TraceStage) -> Option<i64> {
        self.stages
            .iter()
            .find(|cost| cost.stage == stage)
            .and_then(|cost| cost.duration_ms)
    }
}

fn event_turn_end_reason(event: &Event) -> String {
    if let Some(payload) = event.payload.as_ref() {
        if let Ok(fields) = serde_json::from_value::<TurnEndFields>(payload.clone()) {
            return fields.reason;
        }
    }
    String::new()
}

/// The timestamp of the last turn row before `end_event` (excluding `end_event`).
fn last_turn_ts_before(
    end_event: &Event,
    events: &[Event],
    turn: u32,
    start_ts: i64,
) -> Option<i64> {
    let mut last = Some(start_ts);
    for event in events {
        if std::ptr::eq(event, end_event) {
            break;
        }
        if event.turn == turn {
            last = Some(event.ts);
        }
    }
    last
}

#[cfg(test)]
mod tests {
    use super::*;
    use h_agent_core::{Event, EventType};
    use serde_json::json;

    fn ev(typ: EventType, turn: u32, ts: i64, payload: Value) -> Event {
        let mut event = Event::new("s", typ, Some(payload));
        event.turn = turn;
        event.ts = ts;
        event
    }

    #[test]
    fn a_slow_turn_is_attributed_to_its_largest_wait_stage() {
        let events = vec![
            ev(
                EventType::H_AGENT_INBOX,
                0,
                0,
                json!({"target": "next-turn", "inserted": [{"id": "m1", "text": "secret prompt"}]}),
            ),
            ev(EventType::TURN_START, 1, 500, json!({"number": 1})),
            ev(
                EventType::LLM_CALL,
                1,
                600,
                json!({"model": "m", "messages": 1, "tools": []}),
            ),
            ev(
                EventType::ASSISTANT_ATTEMPT,
                1,
                1100,
                json!({
                    "attempt": 1,
                    "outcome": "retry",
                    "durationMs": 300,
                    "message": "private provider error",
                    "usage": {"inputTokens": 10, "outputTokens": 2}
                }),
            ),
            ev(
                EventType::ASSISTANT_MESSAGE,
                1,
                1600,
                json!({"text": "private answer", "usage": {"inputTokens": 20, "outputTokens": 5}}),
            ),
            ev(
                EventType::TOOL_CALL,
                1,
                1700,
                json!({"callId": "c1", "tool": "shell", "arguments": {"command": "sk-token"}}),
            ),
            ev(
                EventType::APPROVAL_REQUEST,
                1,
                2100,
                json!({"approvalId": "a1", "callId": "c1", "title": "run secret command"}),
            ),
            ev(
                EventType::APPROVAL_DECISION,
                1,
                3600,
                json!({"approvalId": "a1", "callId": "c1", "decision": "allow"}),
            ),
            ev(
                EventType::TOOL_RESULT,
                1,
                3900,
                json!({"callId": "c1", "tool": "shell", "output": "private output"}),
            ),
            ev(
                EventType::TURN_END,
                1,
                4300,
                json!({"reason": "completed", "steps": 1}),
            ),
        ];

        let trace = TurnTrace::from_events(&events, 1);
        assert_eq!(trace.total_ms, Some(3800));
        assert_eq!(trace.stage(TraceStage::Queue), Some(500));
        assert_eq!(trace.stage(TraceStage::Model), Some(1000));
        assert_eq!(trace.stage(TraceStage::Approval), Some(1500));
        assert_eq!(trace.stage(TraceStage::Tool), Some(700));
        assert_eq!(trace.stage(TraceStage::Retry), Some(300));
        assert_eq!(trace.stage(TraceStage::Reclaim), None);
        assert_eq!(trace.primary_wait, Some(TraceStage::Approval));
        assert_eq!(trace.attempts.failed, 1);
        assert_eq!(trace.attempts.retries_requested, 1);
        assert_eq!(trace.attempts.duration_ms, Some(300));
        assert_eq!(trace.attempts.input_tokens, Some(10));
        assert_eq!(trace.attempts.output_tokens, Some(2));
        assert!(trace.gaps.is_empty(), "{:?}", trace.gaps);

        let wire = serde_json::to_string(&trace).expect("serialize");
        for secret in [
            "secret prompt",
            "private provider error",
            "private answer",
            "sk-token",
            "run secret command",
            "private output",
        ] {
            assert!(!wire.contains(secret), "trace leaked {secret:?}: {wire}");
        }
    }

    #[test]
    fn a_recovered_interrupted_turn_reports_reclaim_time() {
        let events = vec![
            ev(EventType::TURN_START, 1, 1000, json!({"number": 1})),
            ev(EventType::LLM_CALL, 1, 1100, json!({"model": "m"})),
            ev(EventType::ASSISTANT_MESSAGE, 1, 1500, json!({"text": "hi"})),
            ev(
                EventType::TURN_END,
                1,
                2500,
                json!({"reason": "interrupted"}),
            ),
        ];
        let trace = TurnTrace::from_events(&events, 1);
        assert_eq!(trace.stage(TraceStage::Reclaim), Some(1000));
        assert_eq!(trace.stage(TraceStage::Model), Some(400));
        assert_eq!(trace.primary_wait, Some(TraceStage::Reclaim));
    }

    #[test]
    fn missing_rows_are_unknown_not_zero() {
        let events = vec![
            ev(EventType::TURN_START, 1, 100, json!({"number": 1})),
            ev(EventType::LLM_CALL, 1, 200, json!({"model": "m"})),
            ev(
                EventType::TOOL_CALL,
                1,
                300,
                json!({"callId": "c1", "tool": "shell"}),
            ),
            ev(
                EventType::APPROVAL_REQUEST,
                1,
                400,
                json!({"approvalId": "a1", "callId": "c1"}),
            ),
            ev(
                EventType::ASSISTANT_ATTEMPT,
                1,
                500,
                json!({"attempt": 0, "outcome": "retry"}),
            ),
        ];
        let trace = TurnTrace::from_events(&events, 1);
        assert_eq!(trace.total_ms, None);
        assert_eq!(trace.stage(TraceStage::Model), None);
        assert_eq!(trace.stage(TraceStage::Tool), None);
        assert_eq!(trace.stage(TraceStage::Approval), None);
        assert_eq!(trace.stage(TraceStage::Retry), None);
        assert_eq!(trace.primary_wait, None);
        for gap in [
            TraceGap::TurnEnd,
            TraceGap::ModelResponse,
            TraceGap::ToolResult,
            TraceGap::ApprovalDecision,
            TraceGap::AttemptDuration,
        ] {
            assert!(
                trace.gaps.contains(&gap),
                "missing {gap:?}: {:?}",
                trace.gaps
            );
        }
    }

    #[test]
    fn no_events_means_every_stage_unknown() {
        let trace = TurnTrace::from_events(&[], 7);
        assert_eq!(trace.total_ms, None);
        assert_eq!(trace.primary_wait, None);
        assert!(trace.stages.iter().all(|stage| stage.duration_ms.is_none()));
        assert!(trace.gaps.contains(&TraceGap::TurnStart));
        assert!(trace.gaps.contains(&TraceGap::TurnEnd));
    }

    #[test]
    fn a_retry_turn_names_its_attempt_and_previous_turn() {
        let events = vec![
            ev(
                EventType::TURN_START,
                2,
                1000,
                json!({"number": 2, "attempt": 2, "retryOf": 1}),
            ),
            ev(EventType::TURN_END, 2, 1500, json!({"reason": "completed"})),
        ];
        let trace = TurnTrace::from_events(&events, 2);
        assert_eq!(trace.attempts.turn_attempt, Some(2));
        assert_eq!(trace.attempts.retry_of, Some(1));
        assert_eq!(trace.total_ms, Some(500));
    }
}
