//! What one finished turn cost, what it asked a human to approve, and what went
//! wrong.
//!
//! The log is the only source. A surface that wants the turn summary reads it
//! once, streaming, and keeps only these small facts; the events themselves are
//! dropped as the cursor advances. This used to be three full scans in the CLI
//! (usage, approvals, no-approver), which parsed the same 4 KiB records three
//! times and shared nothing but the file.

use std::collections::HashMap;

use haijiawe_core::EventType;
use haijiawe_llm::Usage;
use serde_json::Value;

use crate::payload::error_class;
use crate::tool::EventLog;

/// One approval decision, named the way the wire names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnApproval {
    pub call_id: String,
    pub tool: String,
    pub decision: String,
    /// The file, command, or search root the person was shown.
    pub target: String,
    /// The policy reason the request carried.
    pub reason: String,
}

/// A call that a tool refused because there was nobody to ask.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnNoApprover {
    pub call_id: String,
    pub tool: String,
    pub target: String,
}

/// One runtime error, already classified for the operator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnError {
    pub code: String,
    pub category: String,
    pub retryable: bool,
    pub message: String,
    pub next_action: String,
}

/// The facts a surface reports about one turn.
#[derive(Debug, Clone, Default)]
pub struct TurnFacts {
    pub usage: Usage,
    /// Decisions, not requests: a request without a decision is still pending
    /// and belongs to the inbox, not to a finished turn.
    pub approvals: Vec<TurnApproval>,
    /// A tool result said there was nobody to ask.
    pub ask_denied: bool,
    /// The first call that hit `ask_denied`, with the target the person would
    /// have been shown. `None` means no call was refused for lack of an
    /// approver, including when the turn never asked.
    pub no_approver: Option<TurnNoApprover>,
    /// Runtime errors that belong to this turn, in log order.
    pub errors: Vec<TurnError>,
}

/// Fold one turn out of `log` in a single streaming pass.
///
/// `no_approver_code` is the tool-result code that means "no human was
/// available"; the caller owns that vocabulary because this crate deliberately
/// does not depend on `haijiawe-tool`. A read error yields an empty summary, the
/// same answer the three old readers gave when the log could not be read.
pub fn turn_facts(log: &dyn EventLog, turn: u32, no_approver_code: &str) -> TurnFacts {
    let mut usage_parts = Vec::new();
    let mut by_approval: HashMap<String, (String, String, String, String)> = HashMap::new();
    let mut calls: HashMap<String, (String, String)> = HashMap::new();
    let mut approvals = Vec::new();
    let mut ask_denied = false;
    let mut no_approver = None;
    let mut errors = Vec::new();
    let mut active_turn: Option<u32> = None;
    let read = log.read_after(0, &mut |event| {
        if event.typ == EventType::TURN_START.as_str() {
            active_turn = event
                .payload
                .as_ref()
                .and_then(|payload| payload.get("number"))
                .and_then(Value::as_u64)
                .map(|number| number as u32)
                .or(Some(event.turn));
        }
        if event.typ == EventType::TURN_END.as_str() && event.turn == turn {
            active_turn = None;
        }
        // Older logs wrote `error` with turn=0. A gap reader can still place it
        // inside the turn whose `turn/start` opened and whose `turn/end` has not
        // closed; that is the only fallback allowed, so an old error is not
        // attributed to every later turn.
        let belongs = event.turn == turn
            || (event.typ == EventType::ERROR.as_str()
                && event.turn == 0
                && active_turn == Some(turn));
        if !belongs {
            return Ok(());
        }
        if event.typ == EventType::ASSISTANT_MESSAGE.as_str() {
            if let Some(payload) = &event.payload {
                if let Some(value) = payload.get("usage") {
                    if let Ok(part) = serde_json::from_value::<Usage>(value.clone()) {
                        usage_parts.push(part);
                    }
                }
            }
        } else if event.typ == EventType::TOOL_CALL.as_str() {
            let Some(payload) = event.payload.as_ref() else {
                return Ok(());
            };
            let call_id = payload
                .get("callId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let tool = payload
                .get("tool")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let target = payload
                .get("args")
                .map(target_of)
                .unwrap_or_else(|| "—".to_string());
            if !call_id.is_empty() {
                calls.insert(call_id, (tool, target));
            }
        } else if event.typ == EventType::APPROVAL_REQUEST.as_str() {
            let Some(payload) = event.payload.as_ref() else {
                return Ok(());
            };
            let id = payload
                .get("approvalId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let call_id = payload
                .get("callId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let tool = payload
                .get("tool")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let target = payload
                .get("target")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| payload.get("args").map(target_of))
                .unwrap_or_else(|| "—".to_string());
            let reason = payload
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or_default();
            by_approval.insert(
                id,
                (
                    call_id.to_string(),
                    tool.to_string(),
                    target,
                    reason.to_string(),
                ),
            );
        } else if event.typ == EventType::APPROVAL_DECISION.as_str() {
            let Some(payload) = event.payload.as_ref() else {
                return Ok(());
            };
            let id = payload
                .get("approvalId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let (fallback_call, tool, target, reason) = by_approval
                .get(id)
                .map(|(call, tool, target, reason)| {
                    (
                        call.as_str(),
                        tool.as_str(),
                        target.as_str(),
                        reason.as_str(),
                    )
                })
                .unwrap_or_default();
            let call_id = payload
                .get("callId")
                .and_then(Value::as_str)
                .unwrap_or(fallback_call);
            let decision = payload
                .get("decision")
                .and_then(Value::as_str)
                .unwrap_or_default();
            approvals.push(TurnApproval {
                call_id: call_id.to_string(),
                tool: tool.to_string(),
                decision: decision.to_string(),
                target: target.to_string(),
                reason: reason.to_string(),
            });
        } else if event.typ == EventType::TOOL_RESULT.as_str() && !ask_denied {
            if let Some(payload) = &event.payload {
                if payload.get("ok").and_then(Value::as_bool) == Some(false)
                    && payload.get("code").and_then(Value::as_str) == Some(no_approver_code)
                {
                    ask_denied = true;
                    let call_id = payload
                        .get("callId")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let (tool, target) = calls
                        .get(call_id)
                        .map(|(tool, target)| (tool.clone(), target.clone()))
                        .unwrap_or_default();
                    no_approver = Some(TurnNoApprover {
                        call_id: call_id.to_string(),
                        tool,
                        target,
                    });
                }
            }
        } else if event.typ == EventType::ERROR.as_str() {
            let Some(payload) = event.payload.as_ref() else {
                return Ok(());
            };
            let code = payload
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let retryable = payload
                .get("retryable")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let (fallback_category, fallback_action) = error_class(&code, retryable);
            let category = payload
                .get("category")
                .and_then(Value::as_str)
                .unwrap_or(fallback_category)
                .to_string();
            let next_action = payload
                .get("nextAction")
                .and_then(Value::as_str)
                .unwrap_or(fallback_action)
                .to_string();
            errors.push(TurnError {
                code,
                category,
                retryable,
                message: payload
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                next_action,
            });
        }
        Ok(())
    });
    if read.is_err() {
        return TurnFacts::default();
    }
    approvals.sort_by(|a, b| a.call_id.cmp(&b.call_id).then(a.tool.cmp(&b.tool)));
    TurnFacts {
        usage: merge_usage(usage_parts),
        approvals,
        ask_denied,
        no_approver,
        errors,
    }
}

/// The one argument a person needs to see. Kept local because this crate does
/// not depend on `haijiawe-tool`; the tool's own preview is the richer one.
fn target_of(args: &Value) -> String {
    let Value::Object(map) = args else {
        return "—".to_string();
    };
    for key in ["path", "file_path", "command", "cmd", "pattern"] {
        if let Some(Value::String(text)) = map.get(key) {
            if !text.trim().is_empty() {
                return clip(text, 160);
            }
        }
        if let Some(Value::Array(items)) = map.get(key) {
            let joined = items
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ");
            if !joined.trim().is_empty() {
                return clip(&joined, 160);
            }
        }
    }
    if let Some(Value::Array(items)) = map.get("paths") {
        let joined = items
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        if !joined.trim().is_empty() {
            return clip(&joined, 160);
        }
    }
    "—".to_string()
}

fn clip(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (index, ch) in text.chars().enumerate() {
        if index == max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

/// Add up one usage record per step.
///
/// "Uncached input" missing means "not reported", not zero. If any step stayed
/// silent the turn cannot state that split: adding up the reported steps would
/// produce a precise-looking lower bound, so the total keeps its other buckets
/// and drops the split. The other buckets have no such ambiguity.
pub fn merge_usage(parts: impl IntoIterator<Item = Usage>) -> Usage {
    let mut usage = Usage::default();
    let mut uncached_incomplete = false;
    for part in parts {
        if part.uncached_input_tokens.is_none() {
            uncached_incomplete = true;
        }
        usage.add(part);
    }
    if uncached_incomplete {
        usage.uncached_input_tokens = None;
    }
    usage
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merged_usage_keeps_uncached_only_when_every_step_reported_it() {
        let reported = Usage {
            input_tokens: 100,
            output_tokens: 20,
            uncached_input_tokens: Some(60),
            ..Usage::default()
        };
        let silent = Usage {
            input_tokens: 50,
            output_tokens: 5,
            ..Usage::default()
        };
        let both = merge_usage(vec![reported, reported]);
        assert_eq!(both.input_tokens, 200);
        assert_eq!(both.uncached_input_tokens, Some(120));
        // One silent step: the total survives, the split does not.
        let partial = merge_usage(vec![reported, silent]);
        assert_eq!(partial.input_tokens, 150);
        assert_eq!(partial.uncached_input_tokens, None);
    }

    #[test]
    fn a_preview_names_the_path_before_the_payload() {
        assert_eq!(
            target_of(&serde_json::json!({"path": "src/main.rs", "old": "a"})),
            "src/main.rs"
        );
    }
}
