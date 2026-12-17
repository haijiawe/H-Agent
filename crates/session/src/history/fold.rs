//! Shared event-payload decoding for the session readers.
//!
//! `agent-session`, the runtime read model and `agent_agent`'s turn facts all
//! read the same rows. Alias names (`approvalId` / `approval_id`, `callId` /
//! `call_id`, usage camel/snake keys) and the approval row shape live here so
//! there is one vocabulary instead of one per reader. State machines stay in
//! their owning reader; this module only turns rows into typed fields.

use agent_core::Event;
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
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
}

fn is_zero_u32(value: &u32) -> bool {
    *value == 0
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

pub fn first_non_empty(values: &[&str]) -> String {
    values
        .iter()
        .find(|value| !value.is_empty())
        .map(|value| (*value).to_string())
        .unwrap_or_default()
}

/// Usage buckets as written on `assistant/message.usage`.
///
/// The log has both camelCase (`inputTokens`) and older snake_case
/// (`prompt_tokens`, `input_tokens`) names. The same aliases are used for the
/// input and output buckets no matter which reader asks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UsageRecord {
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_write_tokens: i64,
    pub uncached_input_tokens: Option<i64>,
}

impl UsageRecord {
    pub fn add(&mut self, other: UsageRecord) {
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cache_read_tokens += other.cache_read_tokens;
        self.cache_write_tokens += other.cache_write_tokens;
        if let Some(part) = other.uncached_input_tokens {
            self.uncached_input_tokens = Some(self.uncached_input_tokens.unwrap_or(0) + part);
        }
    }
}

/// Read one `usage` object from a message payload.
pub fn usage_record(value: &Value) -> Option<UsageRecord> {
    if !value.is_object() {
        return None;
    }
    let int = |keys: &[&str]| -> i64 {
        keys.iter()
            .find_map(|key| value.get(*key).and_then(Value::as_i64))
            .unwrap_or(0)
    };
    let input = int(&["inputTokens", "prompt_tokens", "input_tokens"]);
    let output = int(&["outputTokens", "completion_tokens", "output_tokens"]);
    let cache_read = int(&["cacheReadTokens", "cache_read_tokens"]);
    let cache_write = int(&["cacheWriteTokens", "cache_write_tokens"]);
    let uncached = value
        .get("uncachedInputTokens")
        .or_else(|| value.get("uncached_input_tokens"))
        .and_then(Value::as_i64);
    Some(UsageRecord {
        input_tokens: input,
        output_tokens: output,
        cache_read_tokens: cache_read,
        cache_write_tokens: cache_write,
        uncached_input_tokens: uncached,
    })
}

pub fn message_usage(payload: Option<&Value>) -> Option<UsageRecord> {
    payload.and_then(|value| value.get("usage")).and_then(usage_record)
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

#[cfg(test)]
mod tests {
    use super::*;
    use agent_core::EventType;
    use serde_json::json;

    #[test]
    fn usage_accepts_camel_and_legacy_snake_names() {
        let camel = usage_record(&json!({
            "inputTokens": 10,
            "outputTokens": 2,
            "uncachedInputTokens": 6
        }))
        .expect("camel");
        assert_eq!(camel.input_tokens, 10);
        assert_eq!(camel.output_tokens, 2);
        assert_eq!(camel.uncached_input_tokens, Some(6));
        let legacy = usage_record(&json!({
            "prompt_tokens": 7,
            "completion_tokens": 3
        }))
        .expect("legacy");
        assert_eq!(legacy.input_tokens, 7);
        assert_eq!(legacy.output_tokens, 3);
        assert_eq!(legacy.uncached_input_tokens, None);
    }

    #[test]
    fn an_approval_row_carries_host_fields_and_aliases() {
        let mut event = Event::new("s1", EventType::APPROVAL_REQUEST, Some(json!({
            "approvalId": "a1",
            "callId": "c1",
            "tool": "fs_write",
            "args": {"path": "src/main.rs"},
            "reason": "write outside workspace",
            "timeoutMs": 5000
        })));
        event.seq = 9;
        let fields = approval_request(&event);
        let approval = fields.into_approval(&event);
        assert_eq!(approval.id, "a1");
        assert_eq!(approval.call_id, "c1");
        assert_eq!(approval.tool, "fs_write");
        assert_eq!(approval.args.as_ref().and_then(|v| v.get("path")).and_then(Value::as_str), Some("src/main.rs"));
        assert_eq!(approval.reason.as_deref(), Some("write outside workspace"));
        assert_eq!(approval.timeout_ms, 5000);
    }
}

