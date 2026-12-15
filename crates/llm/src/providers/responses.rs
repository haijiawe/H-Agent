//! OpenAI Responses API wire shape and SSE decoder.
//!
//! Responses is a different dialect from Chat Completions even though it lives
//! under the same host: tool calls and results are input *items*, not message
//! roles, and the stream ends with `response.completed` rather than `[DONE]`.

use std::time::Duration;

use haijiawe_core::{Error, ErrorKind, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::sse::{clip, provider_error_with, MAX_ERROR_BODY};
use crate::{ContentPart, Delta, Message, ProviderError, Request, Role, ToolCallDelta, Usage};

#[derive(Serialize)]
struct ResponsesRequest {
    model: String,
    input: Vec<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<WireTool>,
    #[serde(rename = "max_output_tokens", skip_serializing_if = "Option::is_none")]
    max_output_tokens: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_p: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<Reasoning>,
    /// Codex rejects requests that ask the server to store the response.
    #[serde(skip_serializing_if = "Option::is_none")]
    store: Option<bool>,
    stream: bool,
}

#[derive(Serialize)]
struct Reasoning {
    effort: String,
}

#[derive(Serialize)]
struct WireTool {
    #[serde(rename = "type")]
    kind: String,
    name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    description: String,
    parameters: Value,
}

fn text_item(role: &str, text: &str) -> Value {
    json!({"role": role, "content": text})
}

fn user_content(message: &Message) -> Value {
    if message.parts.is_empty() {
        return Value::String(message.content.clone());
    }
    let mut parts = Vec::new();
    if !message.content.is_empty() {
        parts.push(json!({"type": "input_text", "text": message.content}));
    }
    for part in &message.parts {
        match part {
            ContentPart::Text(text) => parts.push(json!({"type": "input_text", "text": text})),
            ContentPart::Image { media_type, data } => parts.push(json!({
                "type": "input_image",
                "image_url": format!(
                    "data:{media_type};base64,{}",
                    haijiawe_core::codec::base64_encode_padded(data)
                ),
            })),
            ContentPart::Audio { media_type, data } => match audio_format(media_type) {
                Some(format) => parts.push(json!({
                    "type": "input_audio",
                    "input_audio": {
                        "data": haijiawe_core::codec::base64_encode_padded(data),
                        "format": format,
                    },
                })),
                None => parts.push(json!({
                    "type": "input_text",
                    "text": format!(
                        "[audio {media_type} omitted: Responses input_audio accepts wav or mp3]"
                    ),
                })),
            },
            ContentPart::Video { .. } => parts.push(json!({
                "type": "input_text",
                "text": part.omitted("OpenAI Responses"),
            })),
        }
    }
    Value::Array(parts)
}

fn audio_format(media_type: &str) -> Option<&'static str> {
    match media_type {
        "audio/wav" | "audio/x-wav" | "audio/wave" => Some("wav"),
        "audio/mpeg" | "audio/mp3" => Some("mp3"),
        _ => None,
    }
}

/// Encode a [`Request`] as a Responses API body.
pub(crate) fn encode_request(request: &Request, store: Option<bool>) -> Result<Vec<u8>> {
    let mut input = Vec::new();
    for message in &request.messages {
        match message.role {
            Role::System => {
                if !message.content.is_empty() {
                    input.push(text_item("system", &message.content));
                }
            }
            Role::User => {
                input.push(json!({"role": "user", "content": user_content(message)}));
            }
            Role::Assistant => {
                if !message.content.is_empty() {
                    input.push(text_item("assistant", &message.content));
                }
                for call in &message.tool_calls {
                    let arguments = if call.args.is_null() {
                        "{}".to_string()
                    } else {
                        call.args.to_string()
                    };
                    input.push(json!({
                        "type": "function_call",
                        "call_id": call.id,
                        "name": call.name,
                        "arguments": arguments,
                    }));
                }
            }
            Role::Tool => {
                let id = message.tool_call_id.clone().unwrap_or_default();
                input.push(json!({
                    "type": "function_call_output",
                    "call_id": id,
                    "output": message.content,
                }));
            }
        }
    }

    let mut tools = Vec::with_capacity(request.tools.len());
    for tool in &request.tools {
        let schema = match &tool.schema {
            Value::Null => json!({"type": "object", "properties": {}}),
            other => other.clone(),
        };
        if !schema.is_object() {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!("responses: tool {:?} schema must be an object", tool.name),
            ));
        }
        tools.push(WireTool {
            kind: "function".to_string(),
            name: tool.name.clone(),
            description: tool.description.clone(),
            parameters: schema,
        });
    }

    let body = ResponsesRequest {
        model: request.model.clone(),
        input,
        tools,
        max_output_tokens: request.max_tokens.filter(|n| *n > 0),
        temperature: request.temperature,
        top_p: request.top_p,
        reasoning: request
            .reasoning_effort
            .as_ref()
            .map(|effort| effort.trim().to_string())
            .filter(|effort| !effort.is_empty())
            .map(|effort| Reasoning { effort }),
        store,
        stream: true,
    };
    serde_json::to_vec(&body).map_err(Error::from)
}

#[derive(Deserialize, Default)]
struct Event {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    delta: String,
    #[serde(default)]
    item: Option<Item>,
    #[serde(default)]
    output_index: Option<usize>,
    #[serde(default)]
    response: Option<ResponseBody>,
    #[serde(default)]
    error: Option<Value>,
}

#[derive(Deserialize, Default)]
struct Item {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    id: String,
    #[serde(default)]
    call_id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    arguments: String,
}

#[derive(Deserialize, Default)]
struct ResponseBody {
    #[serde(default)]
    status: String,
    #[serde(default)]
    usage: Option<UsageWire>,
    #[serde(default)]
    error: Option<Value>,
}

#[derive(Deserialize, Default)]
struct UsageWire {
    #[serde(default)]
    input_tokens: i64,
    #[serde(default)]
    output_tokens: i64,
    #[serde(default)]
    input_tokens_details: InputDetails,
}

#[derive(Deserialize, Default)]
struct InputDetails {
    #[serde(default)]
    cached_tokens: i64,
    #[serde(default)]
    cache_write_tokens: i64,
}

impl UsageWire {
    fn into_usage(self) -> Usage {
        let input = self.input_tokens.max(0);
        let cached = self.input_tokens_details.cached_tokens.max(0);
        Usage {
            input_tokens: input,
            output_tokens: self.output_tokens.max(0),
            cache_read_tokens: cached,
            cache_write_tokens: self.input_tokens_details.cache_write_tokens.max(0),
            uncached_input_tokens: Some((input - cached).max(0)),
        }
    }
}

fn responses_error(code: &str, message: String, body: String) -> Error {
    provider_error_with(
        ErrorKind::Invalid,
        ProviderError {
            provider: "responses".to_string(),
            code: code.to_string(),
            status: 0,
            retryable: false,
            retry_after: Duration::ZERO,
            body,
            message,
        },
    )
}

fn error_from_value(value: &Value, fallback: &str) -> Error {
    let message = value
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or(fallback)
        .to_string();
    let code = value
        .get("code")
        .or_else(|| value.get("type"))
        .and_then(Value::as_str)
        .unwrap_or("stream_error")
        .to_string();
    responses_error(&code, message, String::new())
}

/// Decode one Responses SSE payload.
pub(crate) fn decode_event(payload: &str) -> Result<Vec<Delta>> {
    let event: Event = serde_json::from_str(payload).map_err(|e| {
        responses_error(
            "bad_event",
            e.to_string(),
            clip(&payload.as_bytes()[..payload.len().min(MAX_ERROR_BODY)]),
        )
    })?;

    if event.kind == "error" {
        let error = event
            .error
            .as_ref()
            .map(|value| error_from_value(value, "provider error"))
            .unwrap_or_else(|| {
                responses_error("stream_error", "provider error".into(), String::new())
            });
        return Err(error);
    }

    let mut out = Vec::new();
    match event.kind.as_str() {
        "response.output_text.delta" if !event.delta.is_empty() => out.push(Delta {
            text: event.delta,
            ..Default::default()
        }),
        "response.reasoning_summary_text.delta" | "response.reasoning_text.delta"
            if !event.delta.is_empty() =>
        {
            out.push(Delta {
                reasoning: event.delta,
                ..Default::default()
            })
        }
        "response.output_item.added" => {
            if let Some(item) = event.item {
                if item.kind == "function_call" {
                    let index = event.output_index.unwrap_or(0);
                    out.push(Delta {
                        tool_call: Some(ToolCallDelta {
                            index,
                            id: if item.call_id.is_empty() {
                                item.id
                            } else {
                                item.call_id
                            },
                            name: item.name,
                            args_fragment: item.arguments,
                        }),
                        ..Default::default()
                    });
                }
            }
        }
        "response.function_call_arguments.delta" if !event.delta.is_empty() => {
            out.push(Delta {
                tool_call: Some(ToolCallDelta {
                    index: event.output_index.unwrap_or(0),
                    id: String::new(),
                    name: String::new(),
                    args_fragment: event.delta,
                }),
                ..Default::default()
            });
        }
        "response.completed" => {
            if let Some(response) = event.response {
                if response.status == "failed" {
                    let error = response
                        .error
                        .as_ref()
                        .map(|value| error_from_value(value, "response failed"))
                        .unwrap_or_else(|| {
                            responses_error(
                                "response_failed",
                                "response failed".into(),
                                String::new(),
                            )
                        });
                    return Err(error);
                }
                if let Some(usage) = response.usage {
                    out.push(Delta {
                        usage: Some(usage.into_usage()),
                        ..Default::default()
                    });
                }
                if response.status == "incomplete" {
                    out.push(Delta {
                        stop_reason: Some("max_tokens".to_string()),
                        ..Default::default()
                    });
                }
            }
        }
        "response.incomplete" => {
            if let Some(response) = event.response {
                if let Some(usage) = response.usage {
                    out.push(Delta {
                        usage: Some(usage.into_usage()),
                        ..Default::default()
                    });
                }
            }
            out.push(Delta {
                stop_reason: Some("max_tokens".to_string()),
                ..Default::default()
            });
        }
        "response.failed" => {
            let response = event.response.unwrap_or_default();
            let error = response
                .error
                .as_ref()
                .map(|value| error_from_value(value, "response failed"))
                .unwrap_or_else(|| {
                    responses_error("response_failed", "response failed".into(), String::new())
                });
            return Err(error);
        }
        _ => {}
    }
    Ok(out)
}

/// A completed, failed, or incomplete response ends the stream.
pub(crate) fn is_terminal(payload: &str) -> bool {
    serde_json::from_str::<Value>(payload)
        .ok()
        .and_then(|value| {
            value
                .get("type")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .is_some_and(|kind| {
            matches!(
                kind.as_str(),
                "response.completed" | "response.failed" | "response.incomplete"
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_uses_input_audio_and_video_is_named_as_omitted() {
        let request = Request {
            model: "gpt-test".into(),
            messages: vec![Message::user("").with_parts(vec![
                ContentPart::audio("audio/wav", b"RIFF".to_vec()),
                ContentPart::video("video/mp4", vec![0, 1]),
            ])],
            tools: vec![],
            temperature: None,
            top_p: None,
            reasoning_effort: None,
            max_tokens: None,
            stop: Vec::new(),
        };
        let body: Value = serde_json::from_slice(&encode_request(&request, None).unwrap()).unwrap();
        let content = &body["input"][0]["content"];
        assert_eq!(content[0]["type"], "input_audio");
        assert_eq!(content[0]["input_audio"]["format"], "wav");
        assert_eq!(content[0]["input_audio"]["data"], "UklGRg==");
        assert_eq!(content[1]["type"], "input_text");
        assert!(content[1]["text"]
            .as_str()
            .unwrap()
            .contains("video/mp4 omitted"));
    }

    #[test]
    fn request_uses_input_items_for_tools() {
        let request = Request {
            model: "gpt-test".into(),
            messages: vec![
                Message::system("rules"),
                Message::user("hi"),
                Message {
                    role: Role::Assistant,
                    content: String::new(),
                    tool_calls: vec![crate::ToolCall {
                        id: "call_1".into(),
                        name: "fs_read".into(),
                        args: json!({"path":"README.md"}),
                    }],
                    tool_call_id: None,
                    parts: Vec::new(),
                },
                Message::tool_result("call_1", "one"),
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
        let body: Value = serde_json::from_slice(&encode_request(&request, None).unwrap()).unwrap();
        assert_eq!(body["input"][0]["role"], "system");
        assert_eq!(body["input"][2]["type"], "function_call");
        assert_eq!(body["input"][3]["type"], "function_call_output");
        assert_eq!(body["tools"][0]["type"], "function");
        assert_eq!(body["max_output_tokens"], 32);
    }

    #[test]
    fn text_tool_and_completed_usage_decode() {
        let text =
            decode_event(r#"{"type":"response.output_text.delta","delta":"hello"}"#).unwrap();
        assert_eq!(text[0].text, "hello");

        let tool = decode_event(
            r#"{"type":"response.output_item.added","output_index":1,"item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"fs_read","arguments":""}}"#,
        )
        .unwrap();
        assert_eq!(tool[0].tool_call.as_ref().unwrap().id, "call_1");
        let args = decode_event(
            r#"{"type":"response.function_call_arguments.delta","output_index":1,"delta":"{\"path\":\"README.md\"}"}"#,
        )
        .unwrap();
        assert_eq!(
            args[0].tool_call.as_ref().unwrap().args_fragment,
            r#"{"path":"README.md"}"#
        );

        let done = decode_event(
            r#"{"type":"response.completed","response":{"status":"completed","usage":{"input_tokens":10,"output_tokens":2,"input_tokens_details":{"cached_tokens":4}}}}"#,
        )
        .unwrap();
        assert_eq!(done[0].usage.as_ref().unwrap().cache_read_tokens, 4);
        assert!(is_terminal(r#"{"type":"response.completed"}"#));
    }
}
