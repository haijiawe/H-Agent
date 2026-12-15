//! Google Gemini `streamGenerateContent` wire shape and SSE decoder.
//!
//! Gemini's REST dialect differs from both OpenAI and Anthropic: model and
//! method live in the URL, tools are grouped under `functionDeclarations`, and
//! tool results are `functionResponse` parts in a `user` turn. The transport is
//! shared with the other clients; only this module knows those names.

use std::collections::HashMap;
use std::time::Duration;

use haijiawe_core::{Error, ErrorKind, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::sse::{clip, provider_error_with, MAX_ERROR_BODY};
use crate::{ContentPart, Delta, Message, ProviderError, Request, Role, ToolCallDelta, Usage};

#[derive(Serialize)]
struct GeminiRequest {
    contents: Vec<WireContent>,
    #[serde(rename = "systemInstruction", skip_serializing_if = "Option::is_none")]
    system_instruction: Option<WireContent>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<WireToolGroup>,
    #[serde(rename = "generationConfig", skip_serializing_if = "Option::is_none")]
    generation_config: Option<GenerationConfig>,
}

#[derive(Serialize)]
struct WireContent {
    #[serde(skip_serializing_if = "String::is_empty")]
    role: String,
    parts: Vec<Value>,
}

#[derive(Serialize)]
struct WireToolGroup {
    #[serde(rename = "functionDeclarations")]
    function_declarations: Vec<WireFunction>,
}

#[derive(Serialize)]
struct WireFunction {
    name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    description: String,
    parameters: Value,
}

#[derive(Serialize)]
struct GenerationConfig {
    #[serde(rename = "maxOutputTokens", skip_serializing_if = "Option::is_none")]
    max_output_tokens: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f64>,
    #[serde(rename = "topP", skip_serializing_if = "Option::is_none")]
    top_p: Option<f64>,
    #[serde(rename = "stopSequences", skip_serializing_if = "Vec::is_empty")]
    stop_sequences: Vec<String>,
}

fn text_part(text: &str) -> Value {
    json!({"text": text})
}

fn inline_part(media_type: &str, data: &[u8]) -> Value {
    json!({
        "inlineData": {
            "mimeType": media_type,
            "data": haijiawe_core::codec::base64_encode_padded(data),
        }
    })
}

fn user_parts(message: &Message) -> Vec<Value> {
    let mut parts = Vec::new();
    if !message.content.is_empty() {
        parts.push(text_part(&message.content));
    }
    for part in &message.parts {
        match part {
            ContentPart::Text(text) => parts.push(text_part(text)),
            ContentPart::Image { media_type, data }
            | ContentPart::Audio { media_type, data }
            | ContentPart::Video { media_type, data } => {
                parts.push(inline_part(media_type, data));
            }
        }
    }
    if parts.is_empty() {
        parts.push(text_part(""));
    }
    parts
}

fn tool_names(request: &Request) -> HashMap<String, String> {
    let mut names = HashMap::new();
    for message in &request.messages {
        for call in &message.tool_calls {
            names.insert(call.id.clone(), call.name.clone());
        }
    }
    names
}

/// Encode a [`Request`] as a `generateContent` body.
pub(crate) fn encode_request(request: &Request) -> Result<Vec<u8>> {
    let names = tool_names(request);
    let mut system_parts = Vec::new();
    let mut contents = Vec::new();
    let mut i = 0;
    while i < request.messages.len() {
        let message = &request.messages[i];
        match message.role {
            Role::System => {
                if !message.content.is_empty() {
                    system_parts.push(text_part(&message.content));
                }
                i += 1;
            }
            Role::User => {
                contents.push(WireContent {
                    role: "user".to_string(),
                    parts: user_parts(message),
                });
                i += 1;
            }
            Role::Assistant => {
                let mut parts = Vec::new();
                if !message.content.is_empty() {
                    parts.push(text_part(&message.content));
                }
                for call in &message.tool_calls {
                    let args = if call.args.is_null() {
                        json!({})
                    } else {
                        call.args.clone()
                    };
                    let mut call_object = json!({
                        "name": call.name,
                        "args": args,
                    });
                    if !call.id.is_empty() {
                        call_object["id"] = Value::String(call.id.clone());
                    }
                    parts.push(json!({"functionCall": call_object}));
                }
                if parts.is_empty() {
                    parts.push(text_part(""));
                }
                contents.push(WireContent {
                    role: "model".to_string(),
                    parts,
                });
                i += 1;
            }
            Role::Tool => {
                let mut parts = Vec::new();
                while i < request.messages.len() && request.messages[i].role == Role::Tool {
                    let tool = &request.messages[i];
                    let id = tool.tool_call_id.clone().unwrap_or_default();
                    let name = names.get(&id).cloned().unwrap_or_else(|| id.clone());
                    let mut response = json!({
                        "name": name,
                        "response": {"result": tool.content},
                    });
                    if !id.is_empty() {
                        response["id"] = Value::String(id);
                    }
                    parts.push(json!({"functionResponse": response}));
                    i += 1;
                }
                contents.push(WireContent {
                    role: "user".to_string(),
                    parts,
                });
            }
        }
    }

    let mut declarations = Vec::with_capacity(request.tools.len());
    for tool in &request.tools {
        let schema = match &tool.schema {
            Value::Null => json!({"type": "object", "properties": {}}),
            other => other.clone(),
        };
        if !schema.is_object() {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!("gemini: tool {:?} schema must be an object", tool.name),
            ));
        }
        declarations.push(WireFunction {
            name: tool.name.clone(),
            description: tool.description.clone(),
            parameters: schema,
        });
    }

    let generation_config = if request.max_tokens.is_some()
        || request.temperature.is_some()
        || request.top_p.is_some()
        || !request.stop.is_empty()
    {
        Some(GenerationConfig {
            max_output_tokens: request.max_tokens.filter(|n| *n > 0),
            temperature: request.temperature,
            top_p: request.top_p,
            stop_sequences: request.stop.clone(),
        })
    } else {
        None
    };

    let body = GeminiRequest {
        contents,
        system_instruction: (!system_parts.is_empty()).then(|| WireContent {
            role: String::new(),
            parts: system_parts,
        }),
        tools: if declarations.is_empty() {
            Vec::new()
        } else {
            vec![WireToolGroup {
                function_declarations: declarations,
            }]
        },
        generation_config,
    };
    serde_json::to_vec(&body).map_err(Error::from)
}

#[derive(Deserialize, Default)]
struct Event {
    #[serde(default)]
    candidates: Vec<Candidate>,
    #[serde(default, rename = "usageMetadata")]
    usage_metadata: Option<UsageMetadata>,
    #[serde(default, rename = "promptFeedback")]
    prompt_feedback: Option<Value>,
    #[serde(default)]
    error: Option<Value>,
}

#[derive(Deserialize, Default)]
struct Candidate {
    #[serde(default)]
    content: Option<Content>,
    #[serde(default, rename = "finishReason")]
    finish_reason: Option<String>,
}

#[derive(Deserialize, Default)]
struct Content {
    #[serde(default)]
    parts: Vec<Part>,
}

#[derive(Deserialize, Default)]
struct Part {
    #[serde(default)]
    text: String,
    #[serde(default)]
    thought: bool,
    #[serde(default, rename = "functionCall")]
    function_call: Option<FunctionCall>,
}

#[derive(Deserialize, Default)]
struct FunctionCall {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    args: Value,
}

#[derive(Deserialize, Default)]
struct UsageMetadata {
    #[serde(default, rename = "promptTokenCount")]
    prompt_tokens: i64,
    #[serde(default, rename = "candidatesTokenCount")]
    candidates_tokens: i64,
    #[serde(default, rename = "thoughtsTokenCount")]
    thoughts_tokens: i64,
    #[serde(default, rename = "cachedContentTokenCount")]
    cached_tokens: i64,
}

impl UsageMetadata {
    fn into_usage(self) -> Usage {
        let cached = self.cached_tokens.max(0);
        let prompt = self.prompt_tokens.max(0);
        Usage {
            input_tokens: prompt,
            output_tokens: self.candidates_tokens.max(0) + self.thoughts_tokens.max(0),
            cache_read_tokens: cached,
            cache_write_tokens: 0,
            uncached_input_tokens: Some((prompt - cached).max(0)),
        }
    }
}

fn gemini_error(code: &str, message: String, body: String) -> Error {
    provider_error_with(
        ErrorKind::Invalid,
        ProviderError {
            provider: "gemini".to_string(),
            code: code.to_string(),
            status: 0,
            retryable: false,
            retry_after: Duration::ZERO,
            body,
            message,
        },
    )
}

fn normalize_finish(reason: &str) -> String {
    match reason {
        "STOP" => "end_turn".to_string(),
        "MAX_TOKENS" => "max_tokens".to_string(),
        "SAFETY" | "RECITATION" | "BLOCKLIST" | "PROHIBITED_CONTENT" => {
            "content_filter".to_string()
        }
        other => other.to_string(),
    }
}

/// Decode one Gemini SSE payload. `next_tool_index` is owned by the stream:
/// Gemini function calls carry no stream index, but the aggregator needs one.
pub(crate) fn decode_event(payload: &str, next_tool_index: &mut usize) -> Result<Vec<Delta>> {
    let event: Event = serde_json::from_str(payload).map_err(|e| {
        gemini_error(
            "bad_event",
            e.to_string(),
            clip(&payload.as_bytes()[..payload.len().min(MAX_ERROR_BODY)]),
        )
    })?;

    if let Some(error) = event.error.as_ref().filter(|v| !v.is_null()) {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("provider error")
            .to_string();
        let code = error
            .get("status")
            .or_else(|| error.get("code"))
            .and_then(Value::as_str)
            .unwrap_or("stream_error")
            .to_string();
        return Err(gemini_error(&code, message, clip(payload.as_bytes())));
    }
    if let Some(feedback) = event.prompt_feedback.as_ref().filter(|v| !v.is_null()) {
        if let Some(reason) = feedback.get("blockReason").and_then(Value::as_str) {
            return Err(gemini_error(
                "content_filter",
                format!("prompt blocked: {reason}"),
                clip(payload.as_bytes()),
            ));
        }
    }

    let mut out = Vec::new();
    for candidate in &event.candidates {
        if let Some(content) = &candidate.content {
            for part in &content.parts {
                if !part.text.is_empty() {
                    if part.thought {
                        out.push(Delta {
                            reasoning: part.text.clone(),
                            ..Default::default()
                        });
                    } else {
                        out.push(Delta {
                            text: part.text.clone(),
                            ..Default::default()
                        });
                    }
                }
                if let Some(call) = &part.function_call {
                    let index = *next_tool_index;
                    *next_tool_index += 1;
                    let id = if call.id.is_empty() {
                        format!("gemini_{index}")
                    } else {
                        call.id.clone()
                    };
                    let args = if call.args.is_null() {
                        "{}".to_string()
                    } else {
                        serde_json::to_string(&call.args).map_err(Error::from)?
                    };
                    out.push(Delta {
                        tool_call: Some(ToolCallDelta {
                            index,
                            id,
                            name: call.name.clone(),
                            args_fragment: args,
                        }),
                        ..Default::default()
                    });
                }
            }
        }
        if let Some(reason) = candidate.finish_reason.as_deref().filter(|r| !r.is_empty()) {
            out.push(Delta {
                stop_reason: Some(normalize_finish(reason)),
                ..Default::default()
            });
        }
    }
    if let Some(usage) = event.usage_metadata {
        out.push(Delta {
            usage: Some(usage.into_usage()),
            ..Default::default()
        });
    }
    Ok(out)
}

/// A candidate's `finishReason` is Gemini's end-of-stream marker.
pub(crate) fn is_terminal(payload: &str) -> bool {
    serde_json::from_str::<Event>(payload)
        .ok()
        .is_some_and(|event| {
            event.candidates.iter().any(|candidate| {
                candidate
                    .finish_reason
                    .as_deref()
                    .is_some_and(|r| !r.is_empty())
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_uses_model_role_and_function_responses() {
        let request = Request {
            model: "gemini-test".into(),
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
            max_tokens: Some(16),
            stop: Vec::new(),
        };
        let body: Value = serde_json::from_slice(&encode_request(&request).unwrap()).unwrap();
        assert_eq!(body["systemInstruction"]["parts"][0]["text"], "rules");
        assert_eq!(body["contents"][1]["role"], "model");
        assert_eq!(
            body["contents"][1]["parts"][0]["functionCall"]["name"],
            "fs_read"
        );
        assert_eq!(
            body["contents"][2]["parts"][0]["functionResponse"]["name"],
            "fs_read"
        );
        assert_eq!(body["generationConfig"]["maxOutputTokens"], 16);
    }

    #[test]
    fn audio_and_video_parts_use_inline_data() {
        let message = Message::user("").with_parts(vec![
            ContentPart::audio("audio/wav", b"RIFF".to_vec()),
            ContentPart::video("video/mp4", vec![0, 0, 0, 0]),
        ]);
        let parts = user_parts(&message);
        assert_eq!(parts[0]["inlineData"]["mimeType"], "audio/wav");
        assert_eq!(parts[0]["inlineData"]["data"], "UklGRg==");
        assert_eq!(parts[1]["inlineData"]["mimeType"], "video/mp4");
        assert_eq!(parts[1]["inlineData"]["data"], "AAAAAA==");
    }

    #[test]
    fn text_tool_and_usage_decode() {
        let mut index = 0;
        let text = decode_event(
            r#"{"candidates":[{"content":{"parts":[{"text":"hi"}]}}]}"#,
            &mut index,
        )
        .unwrap();
        assert_eq!(text[0].text, "hi");

        let tool = decode_event(
            r#"{"candidates":[{"content":{"parts":[{"functionCall":{"id":"call_1","name":"fs_read","args":{"path":"README.md"}}}]}}]}"#,
            &mut index,
        )
        .unwrap();
        let call = tool[0].tool_call.as_ref().unwrap();
        assert_eq!(call.id, "call_1");
        assert_eq!(call.name, "fs_read");
        assert_eq!(call.args_fragment, r#"{"path":"README.md"}"#);

        let usage = decode_event(
            r#"{"candidates":[{"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":2,"cachedContentTokenCount":4}}"#,
            &mut index,
        )
        .unwrap();
        assert!(is_terminal(r#"{"candidates":[{"finishReason":"STOP"}]}"#));
        assert_eq!(usage[0].stop_reason.as_deref(), Some("end_turn"));
        let usage = usage[1].usage.unwrap();
        assert_eq!(usage.input_tokens, 10);
        assert_eq!(usage.cache_read_tokens, 4);
        assert_eq!(usage.uncached_input_tokens, Some(6));
    }
}
