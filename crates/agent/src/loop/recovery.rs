//! Recovery preview for a session after a restart (G09 pilot).
//!
//! The log is the source of truth, but "where did this run stop?" is not one
//! field: a crash can land while a step is only planned, after a tool call was
//! appended but before its result, after an external receipt, or at acceptance.
//! This module folds those durable facts into a list a caller can show before
//! resuming, and it separates two permissions that are easy to conflate:
//!
//! * `can_continue` — the run may move forward (resume the step, verify an
//!   unknown outcome, fix a failed acceptance).
//! * `can_redo` — the same side effect may be executed again. A confirmed or
//!   unknown tool call is never redoable, even when the run may continue.
//!
//! It is a read-only projection: it appends nothing, calls no tool and stores
//! no payload bodies.

use h_agent_core::{Event, EventType};
use serde_json::Value;

use crate::tool::{CODE_ABORTED_BEFORE_DISPATCH, CODE_TOOL_NOT_STARTED, CODE_TOOL_OUTCOME_UNKNOWN};

/// Where a run stopped inside one turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryStage {
    /// A step was opened, but no tool call was emitted yet.
    Planning,
    /// A tool call is on the record; its result may be missing.
    ToolDispatched,
    /// An external receipt was reported for a call or intent.
    Receipt,
    /// An acceptance check was reported for a deliverable.
    Acceptance,
    /// The turn itself ended without a later incomplete point.
    Turn,
}

impl RecoveryStage {
    pub fn as_str(self) -> &'static str {
        match self {
            RecoveryStage::Planning => "planning",
            RecoveryStage::ToolDispatched => "tool_dispatched",
            RecoveryStage::Receipt => "receipt",
            RecoveryStage::Acceptance => "acceptance",
            RecoveryStage::Turn => "turn",
        }
    }
}

/// What is known about one point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryState {
    /// A recorded fact finished (tool result ok, confirmed receipt, accepted).
    Completed,
    /// The step was opened and no side effect left the process yet.
    InFlight,
    /// Something may have happened outside the log; verify before redoing.
    Unknown,
    /// The run may continue and (for this point) may retry the action.
    Allowed,
}

impl RecoveryState {
    pub fn as_str(self) -> &'static str {
        match self {
            RecoveryState::Completed => "completed",
            RecoveryState::InFlight => "in_flight",
            RecoveryState::Unknown => "unknown",
            RecoveryState::Allowed => "allowed",
        }
    }
}

/// One resumable piece of the last turn, or one external evidence item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryPoint {
    pub id: String,
    pub turn: u32,
    /// Sequence number of the log row this point came from; zero for external
    /// evidence that has no session row.
    pub seq: u64,
    pub stage: RecoveryStage,
    pub state: RecoveryState,
    pub summary: String,
    /// The run may move forward from here.
    pub can_continue: bool,
    /// Repeating the side effect is safe. Never true for a confirmed or unknown
    /// tool call.
    pub can_redo: bool,
}

/// The state of an external action receipt, as reported by the caller (for
/// example from `h_agent_tool::ExternalActions`). This crate does not depend on
/// the tool crate; the caller adapts its ledger into this shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvidenceState {
    Pending,
    Confirmed,
    Rejected,
    Unknown,
}

/// One receipt fact to merge into the preview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptEvidence {
    pub intent_id: String,
    /// The tool call this receipt belongs to, when the host can link them.
    pub call_id: Option<String>,
    pub state: EvidenceState,
    pub detail: String,
}

/// One deliverable acceptance fact to merge into the preview. `digest` should
/// be a content hash, never the content itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcceptanceEvidence {
    pub item: String,
    pub passed: bool,
    pub digest: Option<String>,
    pub detail: String,
}

/// A read-only summary of where a session stands after a restart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryPreview {
    pub session: String,
    pub open_turn: Option<u32>,
    pub turn_ended: bool,
    pub points: Vec<RecoveryPoint>,
}

impl RecoveryPreview {
    /// Whether the run has a point it may move forward from.
    pub fn can_continue(&self) -> bool {
        self.open_turn.is_some()
            || self
                .points
                .iter()
                .any(|point| point.can_continue && point.state != RecoveryState::Completed)
    }

    /// Points whose side effect must not be repeated (`can_redo == false`).
    pub fn forbidden_redo(&self) -> Vec<&RecoveryPoint> {
        self.points.iter().filter(|point| !point.can_redo).collect()
    }

    /// Points the run may act on next.
    pub fn allowed_next(&self) -> Vec<&RecoveryPoint> {
        self.points
            .iter()
            .filter(|point| point.can_continue && point.state != RecoveryState::Completed)
            .collect()
    }

    /// Merge external action receipts. A receipt linked to a tool call updates
    /// that call's point as well as adding its own receipt point.
    pub fn with_receipts(mut self, receipts: &[ReceiptEvidence]) -> Self {
        for receipt in receipts {
            let (state, can_redo) = match receipt.state {
                EvidenceState::Confirmed => (RecoveryState::Completed, false),
                EvidenceState::Pending => (RecoveryState::Unknown, false),
                EvidenceState::Rejected => (RecoveryState::Allowed, true),
                EvidenceState::Unknown => (RecoveryState::Unknown, false),
            };
            if let Some(call_id) = &receipt.call_id {
                if let Some(point) = self
                    .points
                    .iter_mut()
                    .find(|point| point.id == format!("tool:{call_id}"))
                {
                    point.state = state;
                    point.can_redo = can_redo;
                    point.can_continue = true;
                    point.summary = format!(
                        "tool {} reconciled by receipt {}: {}",
                        call_id, receipt.intent_id, receipt.detail
                    );
                }
            }
            self.points.push(RecoveryPoint {
                id: format!("receipt:{}", receipt.intent_id),
                turn: self.open_turn.unwrap_or(0),
                seq: 0,
                stage: RecoveryStage::Receipt,
                state,
                summary: format!(
                    "receipt {} for {}: {}",
                    receipt.intent_id,
                    receipt.call_id.as_deref().unwrap_or("(unlinked call)"),
                    receipt.detail
                ),
                can_continue: true,
                can_redo,
            });
        }
        self
    }

    /// Merge deliverable acceptance results. A failed acceptance may be fixed
    /// and re-run, but it does not make any confirmed write redoable.
    pub fn with_acceptances(mut self, acceptances: &[AcceptanceEvidence]) -> Self {
        for acceptance in acceptances {
            let digest = acceptance
                .digest
                .as_deref()
                .map(|digest| format!(" digest={digest}"))
                .unwrap_or_default();
            self.points.push(RecoveryPoint {
                id: format!("acceptance:{}", acceptance.item),
                turn: self.open_turn.unwrap_or(0),
                seq: 0,
                stage: RecoveryStage::Acceptance,
                state: if acceptance.passed {
                    RecoveryState::Completed
                } else {
                    RecoveryState::Allowed
                },
                summary: format!(
                    "acceptance for {}{}: {} — {}",
                    acceptance.item,
                    digest,
                    if acceptance.passed {
                        "passed"
                    } else {
                        "failed"
                    },
                    acceptance.detail
                ),
                can_continue: !acceptance.passed,
                can_redo: !acceptance.passed,
            });
        }
        self
    }
}

fn payload_str<'a>(event: &'a Event, key: &str) -> Option<&'a str> {
    event.payload.as_ref()?.get(key)?.as_str()
}

fn payload_bool(event: &Event, key: &str) -> Option<bool> {
    event.payload.as_ref()?.get(key)?.as_bool()
}

fn receipt_state_of(result: &Event) -> Option<EvidenceState> {
    let meta: &Value = result.payload.as_ref()?.get("meta")?;
    let raw = meta
        .get("actionState")
        .or_else(|| meta.get("receiptState"))
        .and_then(Value::as_str)?;
    match raw {
        "confirmed" => Some(EvidenceState::Confirmed),
        "pending" => Some(EvidenceState::Pending),
        "rejected" => Some(EvidenceState::Rejected),
        _ => Some(EvidenceState::Unknown),
    }
}

/// Fold a session log into a recovery preview for its last turn.
pub fn recovery_preview(events: &[Event]) -> RecoveryPreview {
    let session = events
        .first()
        .map(|event| event.session.clone())
        .unwrap_or_default();
    let last_turn = events
        .iter()
        .filter(|event| event.turn > 0)
        .map(|event| event.turn)
        .max()
        .unwrap_or(0);
    if last_turn == 0 {
        return RecoveryPreview {
            session,
            open_turn: None,
            turn_ended: false,
            points: Vec::new(),
        };
    }
    let rows: Vec<&Event> = events
        .iter()
        .filter(|event| event.turn == last_turn)
        .collect();
    let turn_ended = rows.iter().any(|event| event.typ == EventType::TURN_END.0);
    let open_turn = if turn_ended { None } else { Some(last_turn) };

    let mut points: Vec<RecoveryPoint> = Vec::new();
    let mut step_open = false;
    let mut step_had_tool = false;
    let mut step_seq = 0u64;

    for event in &rows {
        match event.typ.as_str() {
            "step/start" => {
                step_open = true;
                step_had_tool = false;
                step_seq = event.seq;
            }
            "step/end" => {
                step_open = false;
            }
            "tool/call" => {
                step_had_tool = true;
                let call_id = payload_str(event, "callId").unwrap_or("").to_string();
                let tool = payload_str(event, "tool").unwrap_or("tool");
                if call_id.is_empty() {
                    continue;
                }
                points.retain(|point| point.id != format!("tool:{call_id}"));
                points.push(RecoveryPoint {
                    id: format!("tool:{call_id}"),
                    turn: last_turn,
                    seq: event.seq,
                    stage: RecoveryStage::ToolDispatched,
                    state: RecoveryState::Unknown,
                    summary: format!(
                        "tool {tool} ({call_id}) was emitted with no recorded result; verify before re-running"
                    ),
                    can_continue: true,
                    can_redo: false,
                });
            }
            "tool/result" => {
                let call_id = payload_str(event, "callId").unwrap_or("").to_string();
                if call_id.is_empty() {
                    continue;
                }
                let tool = payload_str(event, "tool").unwrap_or("tool");
                let ok = payload_bool(event, "ok").unwrap_or(false);
                let code = payload_str(event, "code").unwrap_or("");
                let (state, can_redo, note) = if ok {
                    (
                        RecoveryState::Completed,
                        false,
                        "result confirmed; do not repeat this write".to_string(),
                    )
                } else if code == CODE_TOOL_OUTCOME_UNKNOWN {
                    (
                        RecoveryState::Unknown,
                        false,
                        "outcome unknown; verify before retrying".to_string(),
                    )
                } else if code == CODE_TOOL_NOT_STARTED || code == CODE_ABORTED_BEFORE_DISPATCH {
                    (
                        RecoveryState::Allowed,
                        true,
                        format!("failed before dispatch ({code}); safe to retry"),
                    )
                } else {
                    (
                        RecoveryState::Unknown,
                        false,
                        format!("failed with {code:?}; verify side effects before retrying"),
                    )
                };
                if let Some(point) = points
                    .iter_mut()
                    .find(|point| point.id == format!("tool:{call_id}"))
                {
                    point.seq = event.seq;
                    point.state = state;
                    point.can_redo = can_redo;
                    point.can_continue = true;
                    point.summary = format!("tool {tool} ({call_id}): {note}");
                    if let Some(receipt) = receipt_state_of(event) {
                        // A tool result that embeds a receipt state is still
                        // governed by the stricter of the two facts.
                        let (rstate, rredo) = match receipt {
                            EvidenceState::Confirmed => (RecoveryState::Completed, false),
                            EvidenceState::Pending | EvidenceState::Unknown => {
                                (RecoveryState::Unknown, false)
                            }
                            EvidenceState::Rejected => (RecoveryState::Allowed, true),
                        };
                        if state == RecoveryState::Unknown || rstate != RecoveryState::Completed {
                            point.state = rstate;
                            point.can_redo = rredo;
                        }
                    }
                } else {
                    points.push(RecoveryPoint {
                        id: format!("tool:{call_id}"),
                        turn: last_turn,
                        seq: event.seq,
                        stage: RecoveryStage::ToolDispatched,
                        state,
                        summary: format!("tool {tool} ({call_id}): {note}"),
                        can_continue: true,
                        can_redo,
                    });
                }
            }
            _ => {}
        }
    }

    // A step opened after the last tool point and never closed is a planned
    // step: resumable, no side effect emitted from it.
    if step_open && !step_had_tool {
        points.push(RecoveryPoint {
            id: format!("step:{last_turn}:{}", points.len() + 1),
            turn: last_turn,
            seq: step_seq,
            stage: RecoveryStage::Planning,
            state: RecoveryState::InFlight,
            summary: "step was opened without a recorded end; safe to resume from planning"
                .to_string(),
            can_continue: true,
            can_redo: true,
        });
    }

    // The turn row explains why nothing above is open: a completed turn is a
    // finished point, a stopped one is an allowed continuation.
    if turn_ended && points.is_empty() {
        let reason = rows
            .iter()
            .rev()
            .find(|event| event.typ == EventType::TURN_END.0)
            .and_then(|event| payload_str(event, "reason"))
            .unwrap_or("unknown");
        let completed = reason == "completed";
        points.push(RecoveryPoint {
            id: format!("turn:{last_turn}"),
            turn: last_turn,
            seq: rows
                .iter()
                .rev()
                .find(|event| event.typ == EventType::TURN_END.0)
                .map(|event| event.seq)
                .unwrap_or(0),
            stage: RecoveryStage::Turn,
            state: if completed {
                RecoveryState::Completed
            } else {
                RecoveryState::Allowed
            },
            summary: format!("turn {last_turn} ended with reason {reason}"),
            can_continue: !completed,
            can_redo: !completed,
        });
    }

    RecoveryPreview {
        session,
        open_turn,
        turn_ended,
        points,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event(seq: u64, turn: u32, step: u32, typ: EventType, payload: Value) -> Event {
        let mut event = Event::new("s_recovery", typ, Some(payload));
        event.seq = seq;
        event.turn = turn;
        event.step = step;
        event
    }

    #[test]
    fn a_planned_step_is_in_flight_and_safe_to_resume() {
        let events = vec![
            event(1, 1, 0, EventType::TURN_START, json!({})),
            event(2, 1, 0, EventType::USER_MESSAGE, json!({"text": "go"})),
            event(3, 1, 1, EventType::STEP_START, json!({"index": 0})),
        ];
        let preview = recovery_preview(&events);
        assert_eq!(preview.open_turn, Some(1));
        assert!(!preview.turn_ended);
        let planned = preview
            .points
            .iter()
            .find(|p| p.stage == RecoveryStage::Planning)
            .expect("planning point");
        assert_eq!(planned.state, RecoveryState::InFlight);
        assert!(planned.can_continue);
        assert!(planned.can_redo);
        assert!(preview.can_continue());
    }

    #[test]
    fn a_tool_emitted_without_a_result_is_unknown_and_forbidden_to_redo() {
        let events = vec![
            event(1, 1, 0, EventType::TURN_START, json!({})),
            event(2, 1, 1, EventType::STEP_START, json!({})),
            event(
                3,
                1,
                1,
                EventType::TOOL_CALL,
                json!({"callId": "c1", "tool": "fs_write", "args": {"path": "a.txt"}}),
            ),
        ];
        let preview = recovery_preview(&events);
        let point = preview
            .points
            .iter()
            .find(|p| p.id == "tool:c1")
            .expect("tool point");
        assert_eq!(point.state, RecoveryState::Unknown);
        assert!(point.can_continue);
        assert!(!point.can_redo);
        assert!(preview.forbidden_redo().iter().any(|p| p.id == "tool:c1"));
        // The summary must not copy tool arguments into the preview.
        assert!(!point.summary.contains("a.txt"));
    }

    #[test]
    fn a_confirmed_result_is_completed_and_never_redone_while_a_pre_dispatch_failure_is_allowed() {
        let events = vec![
            event(1, 1, 0, EventType::TURN_START, json!({})),
            event(2, 1, 1, EventType::STEP_START, json!({})),
            event(
                3,
                1,
                1,
                EventType::TOOL_CALL,
                json!({"callId": "c1", "tool": "fs_write"}),
            ),
            event(
                4,
                1,
                1,
                EventType::TOOL_RESULT,
                json!({"callId": "c1", "tool": "fs_write", "ok": true, "output": "written"}),
            ),
            event(
                5,
                1,
                1,
                EventType::TOOL_CALL,
                json!({"callId": "c2", "tool": "fs_write"}),
            ),
            event(
                6,
                1,
                1,
                EventType::TOOL_RESULT,
                json!({"callId": "c2", "tool": "fs_write", "ok": false, "output": "", "code": "aborted_before_dispatch"}),
            ),
        ];
        let preview = recovery_preview(&events);
        let done = preview.points.iter().find(|p| p.id == "tool:c1").unwrap();
        assert_eq!(done.state, RecoveryState::Completed);
        assert!(!done.can_redo);
        let allowed = preview.points.iter().find(|p| p.id == "tool:c2").unwrap();
        assert_eq!(allowed.state, RecoveryState::Allowed);
        assert!(allowed.can_redo);
    }

    #[test]
    fn receipts_reconcile_a_pending_call_and_rejected_receipts_allow_a_new_attempt() {
        let events = vec![
            event(1, 1, 0, EventType::TURN_START, json!({})),
            event(
                2,
                1,
                1,
                EventType::TOOL_CALL,
                json!({"callId": "c1", "tool": "deploy"}),
            ),
            event(
                3,
                1,
                1,
                EventType::TOOL_CALL,
                json!({"callId": "c2", "tool": "deploy"}),
            ),
        ];
        let receipts = vec![
            ReceiptEvidence {
                intent_id: "i1".into(),
                call_id: Some("c1".into()),
                state: EvidenceState::Confirmed,
                detail: "provider confirmed".into(),
            },
            ReceiptEvidence {
                intent_id: "i2".into(),
                call_id: Some("c2".into()),
                state: EvidenceState::Rejected,
                detail: "provider rejected".into(),
            },
            ReceiptEvidence {
                intent_id: "i3".into(),
                call_id: None,
                state: EvidenceState::Pending,
                detail: "still pending".into(),
            },
        ];
        let preview = recovery_preview(&events).with_receipts(&receipts);
        let c1 = preview.points.iter().find(|p| p.id == "tool:c1").unwrap();
        assert_eq!(c1.state, RecoveryState::Completed);
        assert!(!c1.can_redo);
        let c2 = preview.points.iter().find(|p| p.id == "tool:c2").unwrap();
        assert_eq!(c2.state, RecoveryState::Allowed);
        assert!(c2.can_redo);
        let pending = preview
            .points
            .iter()
            .find(|p| p.id == "receipt:i3")
            .unwrap();
        assert_eq!(pending.state, RecoveryState::Unknown);
        assert!(!pending.can_redo);
    }

    #[test]
    fn a_failed_acceptance_is_allowed_to_fix_but_does_not_unlock_confirmed_writes() {
        let events = vec![
            event(1, 1, 0, EventType::TURN_START, json!({})),
            event(
                2,
                1,
                1,
                EventType::TOOL_CALL,
                json!({"callId": "c1", "tool": "fs_write"}),
            ),
            event(
                3,
                1,
                1,
                EventType::TOOL_RESULT,
                json!({"callId": "c1", "tool": "fs_write", "ok": true, "output": "ok"}),
            ),
            event(4, 1, 0, EventType::TURN_END, json!({"reason": "completed"})),
        ];
        let preview = recovery_preview(&events).with_acceptances(&[AcceptanceEvidence {
            item: "report.md".into(),
            passed: false,
            digest: Some("sha256:abc".into()),
            detail: "size mismatch".into(),
        }]);
        let write = preview.points.iter().find(|p| p.id == "tool:c1").unwrap();
        assert_eq!(write.state, RecoveryState::Completed);
        assert!(!write.can_redo);
        let acceptance = preview
            .points
            .iter()
            .find(|p| p.id == "acceptance:report.md")
            .unwrap();
        assert_eq!(acceptance.state, RecoveryState::Allowed);
        assert!(acceptance.can_redo);
        assert!(acceptance.summary.contains("sha256:abc"));
        assert_eq!(preview.open_turn, None);
        assert!(preview.can_continue());
    }

    #[test]
    fn a_cleanly_completed_turn_has_no_open_turn_and_no_continuation() {
        let events = vec![
            event(1, 1, 0, EventType::TURN_START, json!({})),
            event(2, 1, 0, EventType::TURN_END, json!({"reason": "completed"})),
        ];
        let preview = recovery_preview(&events);
        assert_eq!(preview.open_turn, None);
        assert!(preview.turn_ended);
        assert!(!preview.can_continue());
        let turn = preview.points.iter().find(|p| p.id == "turn:1").unwrap();
        assert_eq!(turn.state, RecoveryState::Completed);
    }
}
