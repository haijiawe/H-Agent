//! Shared payload vocabulary for the session event log.
//!
//! Every reader decodes the same aliases (`approvalId` / `approval_id`,
//! `callId` / `call_id`, camel and snake usage keys) through these fields so a
//! historical row reads the same everywhere.

use h_agent_core::Event;
use serde::Deserialize;
use serde_json::Value;

use super::approval::Approval;
use super::usage::{usage_record, UsageRecord};

pub(super) fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

pub(super) fn is_zero_u64(value: &u64) -> bool {
    *value == 0
}

pub(crate) fn first_non_empty(values: &[&str]) -> String {
    values
        .iter()
        .find(|value| !value.is_empty())
        .map(|value| (*value).to_string())
        .unwrap_or_default()
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct TurnStartFields {
    pub number: u32,
    pub attempt: u32,
    #[serde(rename = "retryOf")]
    pub retry_of_camel: u32,
    #[serde(rename = "retry_of")]
    pub retry_of_snake: u32,
}

impl TurnStartFields {
    pub fn retry_of(&self) -> u32 {
        if self.retry_of_camel != 0 {
            self.retry_of_camel
        } else {
            self.retry_of_snake
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct TurnEndFields {
    pub reason: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct UserMessageFields {
    pub text: String,
    pub content: String,
    pub model: String,
    pub attachments: Vec<Value>,
    pub steering: bool,
    pub plan: bool,
}

impl UserMessageFields {
    pub fn text(&self) -> String {
        first_non_empty(&[self.text.as_str(), self.content.as_str()])
    }
}

/// Lossy decode of a `user/message` or `assistant/message` payload.
pub fn user_message(event: &Event) -> UserMessageFields {
    event
        .payload
        .as_ref()
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or_default()
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ApprovalRequestFields {
    #[serde(rename = "approvalId")]
    pub approval_id_camel: String,
    #[serde(rename = "approval_id")]
    pub approval_id_snake: String,
    pub id: String,
    #[serde(rename = "callId")]
    pub call_id_camel: String,
    #[serde(rename = "call_id")]
    pub call_id_snake: String,
    pub kind: String,
    pub title: String,
    pub detail: String,
    pub reason: String,
    pub target: String,
    pub tool: String,
    pub args: Option<Value>,
    pub arguments: Option<Value>,
    #[serde(rename = "timeoutMs")]
    pub timeout_ms: i64,
    pub timed: bool,
    #[serde(rename = "waitMs")]
    pub wait_ms: i64,
}

impl ApprovalRequestFields {
    pub fn raw_id(&self) -> String {
        first_non_empty(&[
            self.approval_id_camel.as_str(),
            self.id.as_str(),
            self.approval_id_snake.as_str(),
        ])
    }

    pub fn call_id(&self) -> String {
        first_non_empty(&[self.call_id_camel.as_str(), self.call_id_snake.as_str()])
    }

    pub fn args(&self) -> Option<Value> {
        self.args
            .clone()
            .filter(|value| !value.is_null())
            .or_else(|| self.arguments.clone().filter(|value| !value.is_null()))
    }

    /// The approval a snapshot stores: an empty id becomes `seq-{seq}` so two
    /// unnamed requests cannot collide.
    pub fn into_approval(self, event: &Event) -> Approval {
        let raw_id = self.raw_id();
        let id = if raw_id.is_empty() {
            format!("seq-{}", event.seq)
        } else {
            raw_id
        };
        let call_id = self.call_id();
        let tool = first_non_empty(&[self.tool.as_str(), self.title.as_str(), self.kind.as_str()]);
        let args = self.args();
        let target = if !self.target.is_empty() {
            self.target.clone()
        } else if let Some(value) = args.as_ref() {
            target_of_args(value)
        } else {
            "—".to_string()
        };
        let reason = if !self.reason.is_empty() {
            Some(self.reason.clone())
        } else if !self.detail.is_empty() {
            Some(self.detail.clone())
        } else {
            None
        };
        Approval {
            id,
            call_id,
            kind: self.kind,
            title: self.title,
            detail: first_non_empty(&[self.detail.as_str(), self.reason.as_str()]),
            turn: event.turn,
            seq: event.seq,
            ts: event.ts,
            tool,
            args,
            reason,
            timeout_ms: self.timeout_ms,
            timed: self.timed,
            wait_ms: self.wait_ms,
            target,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ApprovalDecisionFields {
    #[serde(rename = "approvalId")]
    pub approval_id_camel: String,
    #[serde(rename = "approval_id")]
    pub approval_id_snake: String,
    pub id: String,
    #[serde(rename = "callId")]
    pub call_id_camel: String,
    #[serde(rename = "call_id")]
    pub call_id_snake: String,
    pub decision: String,
}

impl ApprovalDecisionFields {
    pub fn id(&self) -> String {
        first_non_empty(&[
            self.approval_id_camel.as_str(),
            self.id.as_str(),
            self.approval_id_snake.as_str(),
        ])
    }

    pub fn call_id(&self) -> String {
        first_non_empty(&[self.call_id_camel.as_str(), self.call_id_snake.as_str()])
    }
}

/// Lossy decoding for readers that never fail on a malformed row. The strict
/// projection uses `decode::<ApprovalRequestFields>` instead.
pub fn approval_request(event: &Event) -> ApprovalRequestFields {
    event
        .payload
        .as_ref()
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or_default()
}

pub fn approval_decision(event: &Event) -> ApprovalDecisionFields {
    event
        .payload
        .as_ref()
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or_default()
}

pub fn turn_start(event: &Event) -> TurnStartFields {
    event
        .payload
        .as_ref()
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or_default()
}

pub fn turn_end(event: &Event) -> TurnEndFields {
    event
        .payload
        .as_ref()
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or_default()
}

pub fn message_usage(payload: Option<&Value>) -> Option<UsageRecord> {
    payload
        .and_then(|value| value.get("usage"))
        .and_then(usage_record)
}

/// First useful argument a person sees on an approval or call preview. The
/// tool crate has the richer preview; this is the log-reader fallback.
pub fn target_of_args(args: &Value) -> String {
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
