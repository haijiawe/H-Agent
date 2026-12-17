//! Token usage projection.
//!
//! `assistant/message.usage` is the only source. The unit keeps the per-turn
//! parts needed by turn summaries and the running totals needed by a full
//! snapshot; it ignores every other event.

use std::collections::HashMap;

use h_agent_core::Event;
use serde_json::Value;

use super::decode::message_usage;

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

#[derive(Debug, Clone, Default)]
pub struct UsageProjection {
    /// Usage parts grouped by the turn number on the message event.
    pub by_turn: HashMap<u32, Vec<UsageRecord>>,
    pub input_tokens: i64,
    pub output_tokens: i64,
}

impl UsageProjection {
    /// Apply an assistant message payload if it carries usage.
    pub fn record_message(&mut self, event: &Event) {
        if event.typ != "assistant/message" {
            return;
        }
        let Some(usage) = message_usage(event.payload.as_ref()) else {
            return;
        };
        self.input_tokens += usage.input_tokens;
        self.output_tokens += usage.output_tokens;
        self.by_turn.entry(event.turn).or_default().push(usage);
    }

    pub fn take_turn(&mut self, turn: u32) -> Vec<UsageRecord> {
        self.by_turn.remove(&turn).unwrap_or_default()
    }

    pub fn total_tokens(&self) -> i64 {
        self.input_tokens + self.output_tokens
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use h_agent_core::EventType;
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
    fn usage_groups_by_turn_and_tracks_totals() {
        let mut usage = UsageProjection::default();
        let mut event = Event::new(
            "s1",
            EventType::ASSISTANT_MESSAGE,
            Some(json!({
                "text": "answer",
                "usage": {"inputTokens": 4, "outputTokens": 2}
            })),
        );
        event.turn = 1;
        usage.record_message(&event);
        event.turn = 2;
        usage.record_message(&event);
        assert_eq!(usage.input_tokens, 8);
        assert_eq!(usage.output_tokens, 4);
        assert_eq!(usage.by_turn.get(&1).map(Vec::len), Some(1));
        assert_eq!(usage.by_turn.get(&2).map(Vec::len), Some(1));
        let taken = usage.take_turn(1);
        assert_eq!(taken.len(), 1);
        assert!(!usage.by_turn.contains_key(&1));
    }
}
