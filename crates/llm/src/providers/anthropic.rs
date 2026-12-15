//! Anthropic Messages wire shape and SSE decoder.
//!
//! The transport is shared with the OpenAI-compatible client; this module only
//! owns the request body and the event vocabulary. Keeping it separate means a
//! new dialect can be tested from a JSON transcript without a socket.

use std::time::Duration;

use haijiawe_core::{Error, ErrorKind, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::sse::{clip, provider_error_with, MAX_ERROR_BODY};
use crate::{
    CacheMode, CachePolicy, ContentPart, Delta, Message, ProviderError, Request, Role,
    ToolCallDelta, Usage,
};

const DEFAULT_MAX_TOKENS: i64 = 4096;

#[derive(Serialize)]
struct MessagesRequest {
    model: String,
    max_tokens: i64,
    messages: Vec<WireMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    system: Option<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<WireTool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_p: Option<f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    stop_sequences: Vec<String>,
    stream: bool,
}

#[derive(Serialize)]
struct WireMessage {
    role: String,
    content: Vec<Value>,
}

#[derive(Serialize)]
struct WireTool {
    name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    description: String,
    input_schema: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_control: Option<Value>,
}

/// The one breakpoint shape this build emits. Anthropic's short-lived cache is
/// the documented default; a 1-hour TTL is a separate product decision and is
/// not guessed from an unpublished vendor lifetime.
fn breakpoint() -> Value {
    json!({"type": "ephemeral"})
}

fn text_block(text: &str) -> Value {
    json!({"type": "text", "text": text})
}

fn image_block(media_type: &str, data: &[u8]) -> Value {
    json!({
        "type": "image",
        "source": {
            "type": "base64",
            "media_type": media_type,
            "data": haijiawe_core::codec::base64_encode_padded(data),
        }
    })
}

fn user_blocks(message: &Message) -> Vec<Value> {
    let mut blocks = Vec::new();
    if !message.content.is_empty() {
        blocks.push(text_block(&message.content));
    }
    for part in &message.parts {
        match part {
            ContentPart::Text(text) => blocks.push(text_block(text)),
            ContentPart::Image { media_type, data } => {
                blocks.push(image_block(media_type, data));
            }
            // Messages accepts text, images and documents only. Saying so in
            // the text channel is better than silently dropping the part or
            // sending a block the API will reject.
            ContentPart::Audio { .. } | ContentPart::Video { .. } => {
                blocks.push(text_block(&part.omitted("Anthropic Messages")));
            }
        }
    }
    if blocks.is_empty() {
        blocks.push(text_block(""));
    }
    blocks
}

fn assistant_blocks(message: &Message) -> Vec<Value> {
    let mut blocks = Vec::new();
    if !message.content.is_empty() {
        blocks.push(text_block(&message.content));
    }
    for call in &message.tool_calls {
        let input = if call.args.is_null() {
            json!({})
        } else {
            call.args.clone()
        };
        blocks.push(json!({
            "type": "tool_use",
            "id": call.id,
            "name": call.name,
            "input": input,
        }));
    }
    if blocks.is_empty() {
        blocks.push(text_block(""));
    }
    blocks
}

/// Encode a [`Request`] into the Messages API body.
///
/// System messages are hoisted to the top-level `system` string; consecutive
/// tool results are merged into one user message because the API expects all
/// results for an assistant `tool_use` turn together.
///
/// When `cache.mode` is [`CacheMode::Explicit`], three breakpoints are marked:
/// the system block, the last tool, and the last content block of the last
/// message. That is the stable prefix plus the newest turn — the prefix a later
/// request can read, and the bytes this request must write once.
pub(crate) fn encode_request(request: &Request, cache: CachePolicy) -> Result<Vec<u8>> {
    let explicit = cache.mode == CacheMode::Explicit;
    let mut system_parts = Vec::new();
    let mut messages = Vec::new();
    let mut i = 0;
    while i < request.messages.len() {
        let message = &request.messages[i];
        match message.role {
            Role::System => {
                if !message.content.is_empty() {
                    system_parts.push(message.content.clone());
                }
                i += 1;
            }
            Role::User => {
                messages.push(WireMessage {
                    role: "user".to_string(),
                    content: user_blocks(message),
                });
                i += 1;
            }
            Role::Assistant => {
                messages.push(WireMessage {
                    role: "assistant".to_string(),
                    content: assistant_blocks(message),
                });
                i += 1;
            }
            Role::Tool => {
                let mut blocks = Vec::new();
                while i < request.messages.len() && request.messages[i].role == Role::Tool {
                    let tool = &request.messages[i];
                    let id = tool.tool_call_id.clone().unwrap_or_default();
                    blocks.push(json!({
                        "type": "tool_result",
                        "tool_use_id": id,
                        "content": tool.content,
                    }));
                    i += 1;
                }
                messages.push(WireMessage {
                    role: "user".to_string(),
                    content: blocks,
                });
            }
        }
    }

    let mut tools = Vec::with_capacity(request.tools.len());
    let last_tool = request.tools.len().saturating_sub(1);
    for (index, tool) in request.tools.iter().enumerate() {
        let schema = match &tool.schema {
            Value::Null => json!({"type": "object", "properties": {}}),
            other => other.clone(),
        };
        if !schema.is_object() {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!("anthropic: tool {:?} schema must be an object", tool.name),
            ));
        }
        tools.push(WireTool {
            name: tool.name.clone(),
            description: tool.description.clone(),
            input_schema: schema,
            cache_control: (explicit && index == last_tool).then(breakpoint),
        });
    }
    if explicit {
        if let Some(last) = messages.last_mut() {
            if let Some(Value::Object(map)) = last.content.last_mut() {
                map.insert("cache_control".to_string(), breakpoint());
            }
        }
    }

    let system = if system_parts.is_empty() {
        None
    } else {
        let text = system_parts.join("\n\n");
        Some(if explicit {
            json!([{
                "type": "text",
                "text": text,
                "cache_control": breakpoint(),
            }])
        } else {
            Value::String(text)
        })
    };

    let body = MessagesRequest {
        model: request.model.clone(),
        max_tokens: request
            .max_tokens
            .filter(|n| *n > 0)
            .unwrap_or(DEFAULT_MAX_TOKENS),
        messages,
        system,
        tools,
        temperature: request.temperature,
        top_p: request.top_p,
        stop_sequences: request.stop.clone(),
        stream: true,
    };
    serde_json::to_vec(&body).map_err(Error::from)
}

#[derive(Deserialize, Default)]
struct Event {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    index: Option<usize>,
    #[serde(default)]
    content_block: Option<ContentBlock>,
    #[serde(default)]
    delta: Option<EventDelta>,
    #[serde(default)]
    usage: Option<UsageWire>,
    #[serde(default)]
    message: Option<MessageStart>,
    #[serde(default)]
    error: Option<Value>,
}

#[derive(Deserialize, Default)]
struct ContentBlock {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
}

#[derive(Deserialize, Default)]
struct EventDelta {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    thinking: String,
    #[serde(default)]
    partial_json: String,
    #[serde(default)]
    stop_reason: Option<String>,
}

#[derive(Deserialize, Default)]
struct MessageStart {
    #[serde(default)]
    usage: Option<UsageWire>,
}

#[derive(Deserialize, Default)]
struct UsageWire {
    #[serde(default)]
    input_tokens: i64,
    #[serde(default)]
    output_tokens: i64,
    #[serde(default)]
    cache_read_input_tokens: i64,
    #[serde(default)]
    cache_creation_input_tokens: i64,
}

impl UsageWire {
    fn into_usage(self) -> Usage {
        Usage {
            input_tokens: self.input_tokens.max(0),
            output_tokens: self.output_tokens.max(0),
            cache_read_tokens: self.cache_read_input_tokens.max(0),
            cache_write_tokens: self.cache_creation_input_tokens.max(0),
            // The Messages API reports `input_tokens` as the uncached part;
            // unlike `prompt_tokens`, it is not inclusive of cache reads.
            uncached_input_tokens: Some(self.input_tokens.max(0)),
        }
    }
}

fn anthropic_error(code: &str, message: String, body: String) -> Error {
    let error = ProviderError {
        provider: "anthropic".to_string(),
        code: code.to_string(),
        status: 0,
        retryable: false,
        retry_after: Duration::ZERO,
        body,
        message,
    };
    provider_error_with(ErrorKind::Invalid, error)
}

/// Decode one Messages SSE payload.
pub(crate) fn decode_event(payload: &str) -> Result<Vec<Delta>> {
    let event: Event = serde_json::from_str(payload).map_err(|e| {
        anthropic_error(
            "bad_event",
            e.to_string(),
            clip(&payload.as_bytes()[..payload.len().min(MAX_ERROR_BODY)]),
        )
    })?;

    if event.kind == "error" {
        let message = event
            .error
            .as_ref()
            .and_then(|v| v.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("provider error")
            .to_string();
        let code = event
            .error
            .as_ref()
            .and_then(|v| v.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("stream_error")
            .to_string();
        return Err(anthropic_error(&code, message, clip(payload.as_bytes())));
    }

    let mut out = Vec::new();
    match event.kind.as_str() {
        "message_start" => {
            if let Some(usage) = event.message.and_then(|m| m.usage).or(event.usage) {
                out.push(Delta {
                    usage: Some(usage.into_usage()),
                    ..Default::default()
                });
            }
        }
        "content_block_start" => {
            if let Some(block) = event.content_block {
                match block.kind.as_str() {
                    "text" if !block.text.is_empty() => out.push(Delta {
                        text: block.text,
                        ..Default::default()
                    }),
                    "tool_use" => out.push(Delta {
                        tool_call: Some(ToolCallDelta {
                            index: event.index.unwrap_or(0),
                            id: block.id,
                            name: block.name,
                            args_fragment: String::new(),
                        }),
                        ..Default::default()
                    }),
                    _ => {}
                }
            }
        }
        "content_block_delta" => {
            if let Some(delta) = event.delta {
                match delta.kind.as_str() {
                    "text_delta" if !delta.text.is_empty() => out.push(Delta {
                        text: delta.text,
                        ..Default::default()
                    }),
                    "thinking_delta" if !delta.thinking.is_empty() => out.push(Delta {
                        reasoning: delta.thinking,
                        ..Default::default()
                    }),
                    "input_json_delta" if !delta.partial_json.is_empty() => out.push(Delta {
                        tool_call: Some(ToolCallDelta {
                            index: event.index.unwrap_or(0),
                            id: String::new(),
                            name: String::new(),
                            args_fragment: delta.partial_json,
                        }),
                        ..Default::default()
                    }),
                    _ => {}
                }
            }
        }
        "message_delta" => {
            if let Some(delta) = event.delta {
                if let Some(reason) = delta.stop_reason.filter(|r| !r.is_empty()) {
                    out.push(Delta {
                        stop_reason: Some(reason),
                        ..Default::default()
                    });
                }
            }
            if let Some(usage) = event.usage {
                out.push(Delta {
                    usage: Some(usage.into_usage()),
                    ..Default::default()
                });
            }
        }
        _ => {}
    }
    Ok(out)
}

/// `message_stop` is the Messages API's clean terminal event; there is no
/// `[DONE]` sentinel.
pub(crate) fn is_terminal(payload: &str) -> bool {
    serde_json::from_str::<Value>(payload)
        .ok()
        .and_then(|value| {
            value
                .get("type")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .is_some_and(|kind| kind == "message_stop")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_and_video_are_named_as_omitted_in_text() {
        let message = Message::user("").with_parts(vec![
            ContentPart::audio("audio/wav", b"RIFF".to_vec()),
            ContentPart::video("video/mp4", vec![0, 1]),
        ]);
        let blocks = user_blocks(&message);
        assert!(blocks[0]["text"]
            .as_str()
            .unwrap()
            .contains("audio/wav omitted"));
        assert!(blocks[1]["text"]
            .as_str()
            .unwrap()
            .contains("video/mp4 omitted"));
    }

    #[test]
    fn request_hoists_system_and_merges_tool_results() {
        let request = Request {
            model: "claude-test".into(),
            messages: vec![
                Message::system("rules"),
                Message::user("hi"),
                Message {
                    role: Role::Assistant,
                    content: String::new(),
                    tool_calls: vec![crate::ToolCall {
                        id: "toolu_1".into(),
                        name: "fs_read".into(),
                        args: json!({"path":"README.md"}),
                    }],
                    tool_call_id: None,
                    parts: Vec::new(),
                },
                Message::tool_result("toolu_1", "one"),
                Message::tool_result("toolu_1", "two"),
            ],
            tools: vec![crate::ToolSpec {
                name: "fs_read".into(),
                description: "read".into(),
                schema: json!({"type":"object","properties":{}}),
            }],
            temperature: None,
            top_p: None,
            reasoning_effort: None,
            max_tokens: Some(32),
            stop: Vec::new(),
        };
        let body: Value =
            serde_json::from_slice(&encode_request(&request, crate::UNKNOWN).unwrap()).unwrap();
        assert_eq!(body["system"], "rules");
        assert_eq!(body["max_tokens"], 32);
        assert_eq!(body["messages"][1]["content"][0]["type"], "tool_use");
        assert_eq!(body["messages"][2]["content"].as_array().unwrap().len(), 2);
        assert_eq!(body["tools"][0]["input_schema"]["type"], "object");
    }

    #[test]
    fn explicit_cache_marks_system_tools_and_the_last_message() {
        let request = Request {
            model: "claude-test".into(),
            messages: vec![Message::system("rules"), Message::user("hi")],
            tools: vec![crate::ToolSpec {
                name: "fs_read".into(),
                description: "read".into(),
                schema: json!({"type":"object","properties":{}}),
            }],
            temperature: None,
            top_p: None,
            reasoning_effort: None,
            max_tokens: Some(32),
            stop: Vec::new(),
        };
        let policy = CachePolicy {
            mode: CacheMode::Explicit,
            ..crate::UNKNOWN
        };
        let body: Value =
            serde_json::from_slice(&encode_request(&request, policy).unwrap()).unwrap();
        assert_eq!(body["system"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(body["tools"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(
            body["messages"][0]["content"][0]["cache_control"]["type"],
            "ephemeral"
        );
    }

    #[test]
    fn automatic_cache_keeps_the_old_wire_bytes() {
        let request = Request {
            model: "claude-test".into(),
            messages: vec![Message::system("rules"), Message::user("hi")],
            tools: vec![crate::ToolSpec {
                name: "fs_read".into(),
                description: "read".into(),
                schema: json!({"type":"object","properties":{}}),
            }],
            temperature: None,
            top_p: None,
            reasoning_effort: None,
            max_tokens: Some(32),
            stop: Vec::new(),
        };
        let policy = CachePolicy {
            mode: CacheMode::Automatic,
            ..crate::UNKNOWN
        };
        let body: Value =
            serde_json::from_slice(&encode_request(&request, policy).unwrap()).unwrap();
        assert_eq!(body["system"], "rules");
        assert!(body["tools"][0].get("cache_control").is_none());
        assert!(body["messages"][0]["content"][0]
            .get("cache_control")
            .is_none());
    }

    #[test]
    fn text_and_tool_deltas_decode() {
        let text = decode_event(
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hello"}}"#,
        )
        .unwrap();
        assert_eq!(text[0].text, "hello");

        let tool = decode_event(
            r#"{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_1","name":"fs_read"}}"#,
        )
        .unwrap();
        assert_eq!(tool[0].tool_call.as_ref().unwrap().id, "toolu_1");
        let args = decode_event(
            r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"path\":\"README.md\"}"}}"#,
        )
        .unwrap();
        assert_eq!(
            args[0].tool_call.as_ref().unwrap().args_fragment,
            r#"{"path":"README.md"}"#
        );
    }

    #[test]
    fn usage_separates_cached_and_uncached_input() {
        let deltas = decode_event(
            r#"{"type":"message_start","message":{"usage":{"input_tokens":12,"output_tokens":1,"cache_read_input_tokens":100,"cache_creation_input_tokens":3}}}"#,
        )
        .unwrap();
        let usage = deltas[0].usage.unwrap();
        assert_eq!(usage.input_tokens, 12);
        assert_eq!(usage.uncached_input_tokens, Some(12));
        assert_eq!(usage.cache_read_tokens, 100);
        assert_eq!(usage.cache_write_tokens, 3);
    }

    #[test]
    fn message_stop_is_terminal() {
        assert!(is_terminal(r#"{"type":"message_stop"}"#));
        assert!(!is_terminal(r#"{"type":"message_delta"}"#));
    }
}
