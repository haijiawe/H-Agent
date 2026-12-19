//! Approval request and decision projection.
//!
//! Only approval rows participate here: pending requests, answered ids and the
//! decision record used by turn summaries. Turn and message events are ignored,
//! so a reader that only needs approvals does not retain turn history.

use std::collections::{HashMap, HashSet};

use h_agent_core::Event;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::decode::{approval_decision, approval_request, is_zero_u32};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Approval {
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub call_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub turn: u32,
    pub seq: u64,
    pub ts: i64,
    /// Tool name for the host read model; snapshots do not serialize it
    /// because `title`/`kind` already carry the rendered request.
    #[serde(skip)]
    pub tool: String,
    #[serde(skip)]
    pub args: Option<Value>,
    /// The policy reason as a host needs it (`None` when the row had none).
    #[serde(skip)]
    pub reason: Option<String>,
    #[serde(skip)]
    pub timeout_ms: i64,
    /// A question that may outlive its foreground wait and stay answerable in
    /// the session after the turn continues.
    #[serde(skip)]
    pub timed: bool,
    /// How long the foreground waited, for surfaces that describe the card.
    #[serde(skip)]
    pub wait_ms: i64,
    /// The one argument a person sees: payload `target`, else the same
    /// preview `turn_facts` used to extract from `args`.
    #[serde(skip)]
    pub target: String,
}

/// One approval decision retained by the approval projection for turn summaries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApprovalDecisionRecord {
    pub approval_id: String,
    pub call_id: String,
    pub tool: String,
    pub target: String,
    pub reason: String,
    pub decision: String,
    pub turn: u32,
    pub seq: u64,
}

/// Pure approval state machine over committed events.
#[derive(Debug, Clone, Default)]
pub struct ApprovalProjection {
    pub pending: HashMap<String, Approval>,
    pub answered: HashSet<String>,
    /// Decisions in log order, for turn summaries.
    pub decisions: Vec<ApprovalDecisionRecord>,
}

impl ApprovalProjection {
    pub fn pending_sorted(&self) -> Vec<Approval> {
        let mut approvals: Vec<Approval> = self.pending.values().cloned().collect();
        approvals.sort_by_key(|approval| approval.seq);
        approvals
    }

    /// Apply one approval row lossily, for readers that never fail on a
    /// malformed payload.
    pub fn observe(&mut self, event: &Event) {
        match event.typ.as_str() {
            "approval/request" => {
                let fields = approval_request(event);
                self.add_approval(fields.into_approval(event));
            }
            "approval/decision" => {
                let fields = approval_decision(event);
                self.decide(event, &fields.id(), &fields.call_id(), &fields.decision);
            }
            _ => {}
        }
    }

    pub fn add_approval(&mut self, approval: Approval) {
        if self.answered.contains(&approval.id) || self.pending.contains_key(&approval.id) {
            return;
        }
        self.pending.insert(approval.id.clone(), approval);
    }

    pub fn decide(&mut self, event: &Event, id: &str, call_id: &str, decision: &str) {
        if !id.is_empty() {
            self.answered.insert(id.to_string());
            if let Some(approval) = self.pending.remove(id) {
                self.record_decision(event, &approval, decision);
            } else {
                self.record_missing_decision(event, id, call_id, decision, 0);
            }
            return;
        }
        if !call_id.is_empty() {
            let ids: Vec<String> = self
                .pending
                .values()
                .filter(|approval| approval.call_id == call_id)
                .map(|approval| approval.id.clone())
                .collect();
            if ids.is_empty() {
                self.record_missing_decision(event, "", call_id, decision, 0);
            } else {
                for id in ids {
                    if let Some(approval) = self.pending.remove(&id) {
                        self.record_decision(event, &approval, decision);
                    }
                }
            }
            return;
        }
        self.record_missing_decision(event, "", "", decision, 0);
    }

    pub fn clear_pending_for_turn(&mut self, turn: u32) {
        if turn != 0 {
            // Timed questions stay answerable after the turn that asked them
            // ends; that is the whole point of not blocking on them.
            self.pending
                .retain(|_, approval| approval.turn != turn || approval.timed);
        }
    }

    fn record_decision(&mut self, event: &Event, approval: &Approval, decision: &str) {
        let turn = if event.turn != 0 {
            event.turn
        } else {
            approval.turn
        };
        self.decisions.push(ApprovalDecisionRecord {
            approval_id: approval.id.clone(),
            call_id: approval.call_id.clone(),
            tool: approval.tool.clone(),
            target: approval.target.clone(),
            reason: approval.reason.clone().unwrap_or_default(),
            decision: decision.to_string(),
            turn,
            seq: event.seq,
        });
    }

    fn record_missing_decision(
        &mut self,
        event: &Event,
        id: &str,
        call_id: &str,
        decision: &str,
        fallback_turn: u32,
    ) {
        let turn = if event.turn != 0 {
            event.turn
        } else {
            fallback_turn
        };
        self.decisions.push(ApprovalDecisionRecord {
            approval_id: id.to_string(),
            call_id: call_id.to_string(),
            tool: String::new(),
            target: String::new(),
            reason: String::new(),
            decision: decision.to_string(),
            turn,
            seq: event.seq,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use h_agent_core::EventType;
    use serde_json::json;

    fn event(seq: u64, typ: EventType, turn: u32, payload: Value) -> Event {
        let mut event = Event::new("s1", typ, Some(payload));
        event.seq = seq;
        event.turn = turn;
        event
    }

    #[test]
    fn an_approval_row_carries_host_fields_and_aliases() {
        let mut event = event(
            9,
            EventType::APPROVAL_REQUEST,
            1,
            json!({
                "approvalId": "a1",
                "callId": "c1",
                "tool": "fs_write",
                "args": {"path": "src/main.rs"},
                "reason": "write outside workspace",
                "timeoutMs": 5000
            }),
        );
        event.seq = 9;
        let fields = approval_request(&event);
        let approval = fields.into_approval(&event);
        assert_eq!(approval.id, "a1");
        assert_eq!(approval.call_id, "c1");
        assert_eq!(approval.tool, "fs_write");
        assert_eq!(
            approval
                .args
                .as_ref()
                .and_then(|v| v.get("path"))
                .and_then(Value::as_str),
            Some("src/main.rs")
        );
        assert_eq!(approval.reason.as_deref(), Some("write outside workspace"));
        assert_eq!(approval.timeout_ms, 5000);
    }

    #[test]
    fn approvals_fold_requests_decisions_and_turn_clearing() {
        let mut approvals = ApprovalProjection::default();
        approvals.observe(&event(
            1,
            EventType::APPROVAL_REQUEST,
            1,
            json!({"approvalId": "a1", "callId": "c1", "tool": "shell", "args": {"cmd": "ls"}}),
        ));
        approvals.observe(&event(
            2,
            EventType::APPROVAL_REQUEST,
            2,
            json!({"approvalId": "a2"}),
        ));
        assert_eq!(approvals.pending.len(), 2);

        approvals.observe(&event(
            3,
            EventType::APPROVAL_DECISION,
            1,
            json!({"approvalId": "a1", "decision": "allow"}),
        ));
        assert_eq!(approvals.decisions.len(), 1);
        assert_eq!(approvals.decisions[0].call_id, "c1");
        assert_eq!(approvals.decisions[0].tool, "shell");
        assert_eq!(approvals.decisions[0].target, "ls");

        approvals.clear_pending_for_turn(2);
        assert!(approvals.pending.is_empty());
    }

    #[test]
    fn a_timed_question_survives_turn_clearing_and_carries_its_wait() {
        let mut approvals = ApprovalProjection::default();
        approvals.observe(&event(
            1,
            EventType::APPROVAL_REQUEST,
            1,
            json!(
                {"approvalId": "q1", "callId": "c1", "tool": "ask_user_question",
                 "timed": true, "waitMs": 30000}
            ),
        ));
        approvals.observe(&event(
            2,
            EventType::APPROVAL_REQUEST,
            1,
            json!({"approvalId": "a1", "callId": "c2", "tool": "shell"}),
        ));
        let timed = approvals.pending.get("q1").expect("timed question");
        assert!(timed.timed);
        assert_eq!(timed.wait_ms, 30000);
        assert!(!approvals.pending.get("a1").expect("approval").timed);

        approvals.clear_pending_for_turn(1);
        assert!(
            approvals.pending.contains_key("q1"),
            "an outliving question stays pending after its turn ends"
        );
        assert!(!approvals.pending.contains_key("a1"));
    }
}
