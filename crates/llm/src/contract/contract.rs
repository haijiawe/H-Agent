//! The contract between the agent loop and a language-model provider.
//!
//! This file is owned by the consumer: it declares only what the loop needs.
//! Provider-specific knobs live in the provider's own options, never here.
//! A provider that needs a new method must first prove the agent uses it.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use h_agent_core::{Error, ErrorKind, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Who produced a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        }
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A model request to run a tool. Arguments are the model's own JSON; checking
/// them is the tool's job, not this crate's.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    #[serde(default = "empty_object")]
    pub args: Value,
}

fn empty_object() -> Value {
    Value::Object(serde_json::Map::new())
}

/// A non-text piece of a message.
///
/// The provider wire format is where this matters: an OpenAI-compatible server
/// wants `{"role":"user","content":[{"type":"text",...},{"type":"image_url",...}]}`
/// while a plain message wants a bare string. `Message::parts` is therefore
/// skipped by serde — a message with no parts serializes exactly as it did
/// before this existed — and only the request builder looks at it.
#[derive(Debug, Clone, PartialEq)]
pub enum ContentPart {
    Text(String),
    /// Bytes rather than a URL: the harness stores attachments in its own blob
    /// store, so there is no URL to hand over. The request builder turns this
    /// into a `data:` URI.
    Image {
        media_type: String,
        data: Vec<u8>,
    },
    /// Audio bytes the operator asked to send as audio rather than as a
    /// transcript. Only providers with a native inline-audio part receive it;
    /// the others put an explicit omission note in the prompt.
    Audio {
        media_type: String,
        data: Vec<u8>,
    },
    /// Video bytes; same rule as [`ContentPart::Audio`]. Gemini is the only
    /// provider in this tree with a native inline-video part.
    Video {
        media_type: String,
        data: Vec<u8>,
    },
}

impl ContentPart {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text(text.into())
    }

    pub fn image(media_type: impl Into<String>, data: impl Into<Vec<u8>>) -> Self {
        Self::Image {
            media_type: media_type.into(),
            data: data.into(),
        }
    }

    pub fn audio(media_type: impl Into<String>, data: impl Into<Vec<u8>>) -> Self {
        Self::Audio {
            media_type: media_type.into(),
            data: data.into(),
        }
    }

    pub fn video(media_type: impl Into<String>, data: impl Into<Vec<u8>>) -> Self {
        Self::Video {
            media_type: media_type.into(),
            data: data.into(),
        }
    }

    /// A short, explicit note used by a provider that cannot carry this part.
    /// It goes through the text channel so the model is told what was dropped;
    /// silently omitting an attachment would make the request look complete.
    pub fn omitted(&self, provider: &str) -> String {
        match self {
            ContentPart::Text(_) => String::new(),
            ContentPart::Image { media_type, .. } => {
                format!("[image {media_type} omitted: {provider} does not accept inline images]")
            }
            ContentPart::Audio { media_type, .. } => {
                format!("[audio {media_type} omitted: {provider} does not accept inline audio]")
            }
            ContentPart::Video { media_type, .. } => {
                format!("[video {media_type} omitted: {provider} does not accept inline video]")
            }
        }
    }
}

/// What the inline images of one request will cost on the wire.
///
/// Every provider in this tree sends image bytes as base64 text, so a limit
/// expressed in decoded bytes is off by a third. This is the measurement the
/// request will actually produce, taken from the same encoder that fills the
/// body; a caller that enforces a limit must use these numbers, not
/// `data.len()`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ImagePressure {
    pub images: usize,
    pub wire_bytes: usize,
}

/// Measure a whole request. Message parts are the only place images live
/// (`Message` serializes without them), so this is exhaustive.
pub fn image_pressure(messages: &[Message]) -> ImagePressure {
    let mut pressure = ImagePressure::default();
    for message in messages {
        for part in &message.parts {
            if let ContentPart::Image { data, .. } = part {
                pressure.images += 1;
                pressure.wire_bytes = pressure
                    .wire_bytes
                    .saturating_add(h_agent_core::codec::base64_encoded_len(data.len()));
            }
        }
    }
    pressure
}

/// One entry of the conversation.
///
/// `tool_call_id` is set on a `Tool` message; `tool_calls` on an `Assistant`
/// message that decided to call tools. `content` may be empty when tool calls
/// are present, but never when both are empty — providers reject that, and the
/// error would otherwise surface as a confusing 400 after a round trip.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Images, audio and video. Never serialized here: this is the harness's own
    /// model of the message, and the JSON this struct produces is compared byte
    /// for byte against frozen fixtures.
    #[serde(skip)]
    pub parts: Vec<ContentPart>,
}

impl Message {
    fn text(role: Role, text: impl Into<String>) -> Self {
        Self {
            role,
            content: text.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            parts: Vec::new(),
        }
    }

    pub fn user(text: impl Into<String>) -> Self {
        Self::text(Role::User, text)
    }

    pub fn system(text: impl Into<String>) -> Self {
        Self::text(Role::System, text)
    }

    pub fn assistant(text: impl Into<String>) -> Self {
        Self::text(Role::Assistant, text)
    }

    pub fn tool_result(id: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            role: Role::Tool,
            content: text.into(),
            tool_calls: Vec::new(),
            tool_call_id: Some(id.into()),
            parts: Vec::new(),
        }
    }

    /// Attach non-text parts to this message. Chainable so a constructor keeps
    /// reading as one expression.
    pub fn with_parts(mut self, parts: Vec<ContentPart>) -> Self {
        self.parts = parts;
        self
    }

    /// Whether anything in this message needs the array form on the wire.
    pub fn has_parts(&self) -> bool {
        !self.parts.is_empty()
    }
}

/// A tool as described to the model. `schema` is a JSON Schema object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub schema: Value,
}

impl ToolSpec {
    /// A tool that takes no arguments.
    ///
    /// Writing the struct by hand needs a `Value` for `schema`, which drags
    /// `serde_json` into every host that only wants to advertise a tool. This
    /// constructor keeps that dependency on this side of the boundary: the
    /// schema is an empty object, meaning "no constraints", which is the same
    /// shape a provider sends for a zero-argument tool.
    pub fn of(name: impl Into<String>, description: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            schema: empty_object(),
        }
    }
}

/// One model call. `None`/empty means "provider default".
#[derive(Debug, Clone, Default)]
pub struct Request {
    pub model: String,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
    pub temperature: Option<f64>,
    /// Nucleus sampling probability. `None` leaves the provider default.
    pub top_p: Option<f64>,
    /// Provider-native reasoning level id, e.g. `low`/`high`. Empty/`None`
    /// leaves the provider default. This is never mapped to a guessed level.
    pub reasoning_effort: Option<String>,
    pub max_tokens: Option<i64>,
    pub stop: Vec<String>,
}

impl Request {
    /// Catch the mistakes that would otherwise cost a round trip and produce a
    /// provider-shaped error message. Error text matches the Go reference so
    /// cross-language fixture tests can compare it literally.
    pub fn validate(&self) -> Result<()> {
        if self.model.is_empty() {
            return Err(Error::new(ErrorKind::Invalid, "llm: request has no model"));
        }
        if self.messages.is_empty() {
            return Err(Error::new(
                ErrorKind::Invalid,
                "llm: request has no messages",
            ));
        }
        if let Some(temperature) = self.temperature {
            if !temperature.is_finite() || !(0.0..=2.0).contains(&temperature) {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!("llm: temperature {temperature} must be between 0 and 2"),
                ));
            }
        }
        if let Some(top_p) = self.top_p {
            if !top_p.is_finite() || !(0.0..=1.0).contains(&top_p) {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!("llm: top_p {top_p} must be between 0 and 1"),
                ));
            }
        }
        for (i, m) in self.messages.iter().enumerate() {
            if m.role == Role::Tool && m.tool_call_id.as_deref().unwrap_or("").is_empty() {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!("llm: message {i} is a tool result without toolCallId"),
                ));
            }
            if m.content.is_empty() && m.tool_calls.is_empty() && !m.has_parts() {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!("llm: message {i} is empty"),
                ));
            }
            for (j, tc) in m.tool_calls.iter().enumerate() {
                if tc.id.is_empty() {
                    return Err(Error::new(
                        ErrorKind::Invalid,
                        format!("llm: message {i} tool call {j} has no id"),
                    ));
                }
                if tc.name.is_empty() {
                    return Err(Error::new(
                        ErrorKind::Invalid,
                        format!("llm: message {i} tool call {j} has no name"),
                    ));
                }
            }
        }
        let mut seen = std::collections::HashSet::new();
        for (i, t) in self.tools.iter().enumerate() {
            if t.name.is_empty() {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!("llm: tool {i} has no name"),
                ));
            }
            if !seen.insert(&t.name) {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!("llm: duplicate tool {:?}", t.name),
                ));
            }
        }
        Ok(())
    }
}

/// What one call cost. Providers that omit it leave it zero; callers must not
/// assume it is present.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default, rename = "inputTokens")]
    pub input_tokens: i64,
    #[serde(default, rename = "outputTokens")]
    pub output_tokens: i64,
    #[serde(default, rename = "cacheReadTokens")]
    pub cache_read_tokens: i64,
    #[serde(default, rename = "cacheWriteTokens")]
    pub cache_write_tokens: i64,
    /// The part of `input_tokens` the provider billed *without* a cache hit.
    ///
    /// `input_tokens` stays whatever the provider called its input count, and
    /// the two major APIs disagree about that: OpenAI/DeepSeek report
    /// `prompt_tokens` inclusive of cache hits (so the uncached part is a
    /// subtraction), while the Messages API reports `input_tokens` already
    /// exclusive. Rather than reinterpret a frozen field, this member carries
    /// the split when the decoder can compute it and stays absent when it
    /// cannot. An absent member means "not reported", never "zero".
    #[serde(
        default,
        rename = "uncachedInputTokens",
        skip_serializing_if = "Option::is_none"
    )]
    pub uncached_input_tokens: Option<i64>,
}

impl Usage {
    pub fn add(&mut self, other: Usage) {
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cache_read_tokens += other.cache_read_tokens;
        self.cache_write_tokens += other.cache_write_tokens;
        // Usage normally arrives once, on the last chunk. When more than one
        // chunk carries it, a part that omits the split is treated as zero,
        // exactly like the numeric members above — inventing a number here
        // would be worse than under-reporting one.
        if let Some(part) = other.uncached_input_tokens {
            self.uncached_input_tokens = Some(self.uncached_input_tokens.unwrap_or(0) + part);
        }
    }

    /// A rough upper bound on the tokens involved, not a bill: for providers
    /// whose `input_tokens` already includes cache hits, adding the cache
    /// members counts that part twice. Use `uncached_input_tokens` when a
    /// number has to add up.
    pub fn total(&self) -> i64 {
        self.input_tokens + self.output_tokens + self.cache_read_tokens + self.cache_write_tokens
    }
}

/// One fragment of a streamed tool call. Arguments arrive as text tagged with
/// an index; `crate::Aggregator` joins them into final `ToolCall`s.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolCallDelta {
    pub index: usize,
    pub id: String,
    pub name: String,
    pub args_fragment: String,
}

/// One increment of a stream. More than one member may be set in a single
/// delta; callers must handle each independently.
///
/// `stop_reason` is the provider's own vocabulary ("stop", "tool_calls",
/// "length"). Normalising it into the harness vocabulary is the agent's job,
/// so this crate stays provider-agnostic.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Delta {
    pub text: String,
    pub reasoning: String,
    pub tool_call: Option<ToolCallDelta>,
    pub usage: Option<Usage>,
    pub stop_reason: Option<String>,
}

impl Delta {
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
            && self.reasoning.is_empty()
            && self.tool_call.is_none()
            && self.usage.is_none()
            && self.stop_reason.is_none()
    }
}

/// An in-flight response. `recv` returns `Ok(None)` at a clean end of stream;
/// any error also ends the stream. `close` is idempotent and safe after an
/// error — the agent calls it from cancellation while the reader may be blocked.
pub trait Stream: Send {
    fn recv(&mut self) -> Result<Option<Delta>>;
    fn close(&mut self);
}

/// One model named by an upstream catalogue.
///
/// Every field is discovery, not configuration: `context_window` and
/// `max_output_tokens` are zero when the upstream did not publish them;
/// `reasoning_efforts` is empty when the upstream names no levels; and
/// `capabilities` only contains facts the catalogue actually exposed. An empty
/// value means "unknown", never "unsupported".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelInfo {
    /// The id a request must put in `Request::model`.
    pub id: String,
    /// A display name when the upstream offers one, otherwise empty.
    pub name: String,
    /// Context window in tokens; zero is unknown.
    pub context_window: u64,
    /// Maximum output tokens; zero is unknown.
    pub max_output_tokens: u64,
    /// True only when the catalogue says the model accepts reasoning controls.
    pub reasoning: bool,
    /// Named reasoning levels, in upstream order. Empty is unknown.
    pub reasoning_efforts: Vec<String>,
    /// Stable capability keys discovered from the catalogue (for example
    /// `tools`, `vision`, `structured-output`). Empty is unknown.
    pub capabilities: Vec<String>,
}

/// Starts a stream. No async runtime: a turn is one thread and the stream is
/// read on that thread, which keeps cancellation a single explicit token.
pub trait Provider: Send + Sync {
    fn stream(&self, req: &Request) -> Result<Box<dyn Stream>>;
}

/// A provider failure carrying the fields the retry policy needs. `body` is
/// truncated by the provider and is for logs only — never send it to the model.
#[derive(Debug, Clone)]
pub struct ProviderError {
    pub provider: String,
    pub code: String,
    pub status: i32,
    pub retryable: bool,
    pub retry_after: Duration,
    pub body: String,
    pub message: String,
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "llm")?;
        if !self.provider.is_empty() {
            write!(f, " {}", self.provider)?;
        }
        if self.status != 0 {
            write!(f, ": status {}", self.status)?;
        }
        if !self.code.is_empty() {
            write!(f, ": {}", self.code)?;
        }
        if !self.message.is_empty() {
            write!(f, ": {}", self.message)?;
        }
        Ok(())
    }
}

/// Cancellation is never retryable: the caller asked for it, so it never
/// becomes a `ProviderError` in the first place.
pub fn retryable(err: &ProviderError) -> bool {
    err.retryable
}

/// The server-requested delay, or zero.
pub fn retry_after_of(err: &ProviderError) -> Duration {
    err.retry_after
}

/// A failed provider request handed to an optional error advisor before the
/// error is returned to the agent loop. `phase` is `"chat"` or `"models"`.
#[derive(Debug, Clone)]
pub struct ProviderErrorContext {
    pub model: String,
    pub phase: String,
    pub error: ProviderError,
}

/// Optional overrides returned by an error advisor. `None` keeps the host's
/// own classification. Cancellation is never overridden by an advisor.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderErrorAdvice {
    pub retryable: Option<bool>,
    pub retry_after: Option<Duration>,
    pub code: Option<String>,
    pub message: Option<String>,
}

/// Generic provider-error policy hook. A plugin-managed provider uses it to
/// classify upstream errors the host's HTTP status table does not know (for
/// example quota/context-overflow bodies or provider-specific retry windows).
pub type ProviderErrorAdvisor =
    Arc<dyn Fn(&ProviderErrorContext) -> Option<ProviderErrorAdvice> + Send + Sync>;

/// Joins streamed tool-call fragments into final calls, preserving arrival
/// order by index and tolerating providers that emit `[0,1,0,1]`.
#[derive(Debug, Default)]
pub struct Aggregator {
    calls: Vec<ToolCallDelta>,
}

impl Aggregator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, delta: ToolCallDelta) {
        // Providers are allowed to reuse `index` across calls. A non-empty id or
        // name that disagrees with the resident slot is a new call, not another
        // fragment of the old one; concatenating them produces invalid JSON at
        // the boundary. `rev()` keeps a call's own empty-id fragments attached
        // to the newest matching slot when indices repeat.
        let slot = self.calls.iter_mut().rev().find(|c| {
            c.index == delta.index
                && (delta.id.is_empty() || c.id.is_empty() || c.id == delta.id)
                && (delta.name.is_empty() || c.name.is_empty() || c.name == delta.name)
        });
        if let Some(slot) = slot {
            if !delta.id.is_empty() {
                slot.id = delta.id;
            }
            if !delta.name.is_empty() {
                slot.name = delta.name;
            }
            slot.args_fragment.push_str(&delta.args_fragment);
        } else {
            self.calls.push(delta);
        }
    }

    /// Returns `(id, name, parsed args)`. Invalid JSON is an error: silently
    /// substituting `{}` would turn a malformed model response into a tool
    /// call with no arguments, which is indistinguishable from a real one.
    pub fn finish(&self) -> Result<Vec<ToolCall>> {
        let mut ordered: Vec<&ToolCallDelta> = self.calls.iter().collect();
        ordered.sort_by_key(|c| c.index);
        let mut out = Vec::with_capacity(ordered.len());
        for c in ordered {
            let args: Value = if c.args_fragment.trim().is_empty() {
                empty_object()
            } else {
                serde_json::from_str(&c.args_fragment)
                    .map_err(|e| Error::new(ErrorKind::Json, format!("llm: tool arguments: {e}")))?
            };
            out.push(ToolCall {
                id: c.id.clone(),
                name: c.name.clone(),
                args,
            });
        }
        Ok(out)
    }

    /// Like [`Self::finish`], but an argument fragment that never completed (or
    /// is not valid JSON) becomes `{}` instead of failing the whole batch. Only
    /// the cancellation path uses this: those calls are never dispatched, and
    /// dropping them would leave the model's visible tool calls unanswered.
    pub fn finish_lossy(&self) -> Vec<ToolCall> {
        let mut ordered: Vec<&ToolCallDelta> = self.calls.iter().collect();
        ordered.sort_by_key(|c| c.index);
        ordered
            .into_iter()
            .map(|c| ToolCall {
                id: c.id.clone(),
                name: c.name.clone(),
                args: serde_json::from_str(&c.args_fragment).unwrap_or_else(|_| empty_object()),
            })
            .collect()
    }
}

#[cfg(test)]
mod aggregator_tests {
    use super::*;

    fn delta(index: usize, id: &str, name: &str, args: &str) -> ToolCallDelta {
        ToolCallDelta {
            index,
            id: id.to_string(),
            name: name.to_string(),
            args_fragment: args.to_string(),
        }
    }

    #[test]
    fn reused_index_with_a_new_id_starts_a_new_call() {
        let mut aggregator = Aggregator::new();
        aggregator.add(delta(0, "a", "fs_read", r#"{"path":"README.md"}"#));
        aggregator.add(delta(0, "b", "fs_read", r#"{"path":"Cargo.toml"}"#));
        let calls = aggregator.finish().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].id, "a");
        assert_eq!(calls[1].id, "b");
        assert_eq!(calls[0].args, serde_json::json!({"path": "README.md"}));
        assert_eq!(calls[1].args, serde_json::json!({"path": "Cargo.toml"}));
    }

    #[test]
    fn empty_id_fragments_stay_with_the_newest_call() {
        let mut aggregator = Aggregator::new();
        aggregator.add(delta(0, "a", "fs_read", r#"{"path":"RE"#));
        aggregator.add(delta(0, "", "", r#"ADME.md"}"#));
        aggregator.add(delta(0, "b", "fs_read", r#"{"path":"Cargo.toml"}"#));
        let calls = aggregator.finish().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].args, serde_json::json!({"path": "README.md"}));
        assert_eq!(calls[1].id, "b");
    }

    #[test]
    fn a_new_name_on_the_same_index_is_a_new_call() {
        let mut aggregator = Aggregator::new();
        aggregator.add(delta(0, "", "fs_read", r#"{"path":"README.md"}"#));
        aggregator.add(delta(0, "", "fs_glob", r#"{"pattern":"*.md"}"#));
        let calls = aggregator.finish().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].name, "fs_read");
        assert_eq!(calls[1].name, "fs_glob");
    }

    #[test]
    fn lossy_finish_keeps_truncated_calls_for_cancellation() {
        let mut aggregator = Aggregator::new();
        aggregator.add(delta(0, "c1", "echo", r#"{"x":"#));
        aggregator.add(delta(1, "c2", "echo", r#"{"x":1}"#));
        assert!(aggregator.finish().is_err());
        let calls = aggregator.finish_lossy();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].id, "c1");
        assert_eq!(calls[0].args, serde_json::json!({}));
        assert_eq!(calls[1].args, serde_json::json!({"x": 1}));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pressure_is_the_wire_length_not_the_byte_count() {
        let five =
            Message::user("look").with_parts(vec![ContentPart::image("image/png", vec![0u8; 5])]);
        let three =
            Message::user("and").with_parts(vec![ContentPart::image("image/jpeg", vec![0u8; 3])]);
        let pressure = image_pressure(&[five, Message::assistant("ok"), three]);
        assert_eq!(pressure.images, 2);
        // 5 bytes -> 8 characters, 3 bytes -> 4; decoded bytes would say 8.
        assert_eq!(pressure.wire_bytes, 12);
    }

    #[test]
    fn a_request_without_images_is_free() {
        let pressure = image_pressure(&[Message::user("no pictures here")]);
        assert_eq!(pressure, ImagePressure::default());
    }
}
