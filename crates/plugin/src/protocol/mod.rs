//! JSON-RPC 2.0 framing: one object per line.
//!
//! This is the same framing `h-agent-mcp` uses. A length-prefixed binary
//! format would make Python and Node plugins harder to write without changing
//! the round-trip cost (`docs/decisions/09-platform-tier.md` §2.3).
//!
//! Every name here is the wire name. `PROTOCOL.md` documents these fields, and
//! the reference plugin in `tests/reference-node/` is written from that document
//! alone. A rename here without the same rename there breaks the contract.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{Error, Kind, Result};

/// The protocol version this host speaks.
///
/// An integer, not a date: the plugin protocol is this crate's own contract and
/// has no MCP revision to track. A plugin that answers a different number is
/// refused rather than "upgraded", because a silent version mismatch is how a
/// half-working plugin ships.
pub const PROTOCOL_VERSION: u32 = 1;

/// The default cap on one reply, in bytes.
///
/// Larger than any tool output the harness prints, small enough that a plugin
/// stuck in a loop cannot exhaust memory before the cap notices. A plugin with
/// a legitimate 10 MB result is a plugin that should write a file and return
/// the path — that is what `present` is for.
pub const DEFAULT_MAX_BYTES: usize = 4 << 20;

/// The default call deadline.
pub const DEFAULT_TIMEOUT_MS: u64 = 10_000;

/// JSON-RPC error codes this host uses when it answers, and recognises when it
/// asks. A plugin may use any code in a reply; the host reports the number and
/// the message, it does not interpret them.
pub mod code {
    pub const PARSE_ERROR: i64 = -32700;
    pub const METHOD_NOT_FOUND: i64 = -32601;
    pub const INVALID_PARAMS: i64 = -32602;
    pub const INTERNAL_ERROR: i64 = -32603;
    /// "I cannot honour this request" — an unsupported protocol version, an
    /// unknown capability. Distinct from `INTERNAL_ERROR`, which means the
    /// plugin tried and broke.
    pub const REFUSED: i64 = -32000;
}

/// An outgoing request. One line, newline included.
#[derive(Debug, Clone, Serialize)]
pub struct Request {
    pub jsonrpc: &'static str,
    pub id: u64,
    pub method: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

impl Request {
    pub fn new(id: u64, method: impl Into<String>, params: Option<Value>) -> Request {
        Request {
            jsonrpc: "2.0",
            id,
            method: method.into(),
            params,
        }
    }

    /// The bytes to write, newline included.
    ///
    /// Serialising a `Request` cannot fail in practice (the fields are a string,
    /// a `u64` and a `Value`), but it is a `Result` because the alternative at
    /// the last call site would be an `expect` in library code — and the one
    /// case this must never do is take the host down because a plugin sent a
    /// number `serde_json` refuses to re-encode.
    pub fn to_line(&self) -> Result<Vec<u8>> {
        let mut bytes = serde_json::to_vec(self).map_err(|error| {
            Error::new(
                Kind::ProtocolError,
                format!("cannot encode the request {}: {error}", self.method),
            )
        })?;
        bytes.push(b'\n');
        Ok(bytes)
    }
}

/// An incoming message: a reply to us, or something the plugin volunteered.
#[derive(Debug, Clone, Deserialize)]
pub struct Message {
    #[serde(default)]
    pub jsonrpc: Option<String>,
    #[serde(default)]
    pub id: Option<Value>,
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default)]
    pub result: Option<Value>,
    #[serde(default)]
    pub error: Option<WireError>,
    #[serde(default)]
    pub params: Option<Value>,
}

impl Message {
    /// A reply carries `result` or `error`; a notification carries `method`.
    pub fn is_reply(&self) -> bool {
        self.result.is_some() || self.error.is_some()
    }

    /// Whether this is a notification (a request from the plugin, which has no
    /// reply). The host has no callback surface, so it logs and skips these.
    pub fn is_notification(&self) -> bool {
        self.method.is_some() && !self.is_reply()
    }

    /// The id as a `u64`, or `None` when it is absent or not a number.
    ///
    /// A quoted numeric id is accepted because JSON-RPC clients in the wild
    /// emit them and refusing would be a needless incompatibility — but it is
    /// only ever a match for the *same* number: an id that differs by one is a
    /// protocol error, never "close enough".
    pub fn numeric_id(&self) -> Option<u64> {
        match self.id.as_ref()? {
            Value::Number(number) => number.as_u64(),
            Value::String(text) => text.trim().parse().ok(),
            _ => None,
        }
    }
}

/// A JSON-RPC error object as a plugin sends it.
#[derive(Debug, Clone, Deserialize)]
pub struct WireError {
    pub code: i64,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub data: Option<Value>,
}

impl std::fmt::Display for WireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (code {})", self.message, self.code)
    }
}

/// Parse one line into a message, or say why it is not one.
///
/// The checks are the ones a reply can fail: valid JSON, an object, and an
/// explicit `"jsonrpc": "2.0"`. They are strict on purpose — a host that
/// accepted a shape because it was probably fine would be a host that reports
/// its own guesses as a plugin's answers.
pub fn parse_message(line: &[u8]) -> std::result::Result<Message, String> {
    let value: Value =
        serde_json::from_slice(line).map_err(|error| format!("not JSON: {error}"))?;
    let object: &Map<String, Value> = value
        .as_object()
        .ok_or_else(|| "not a JSON object".to_string())?;
    match object.get("jsonrpc").and_then(Value::as_str) {
        Some("2.0") => {}
        Some(other) => return Err(format!("unexpected JSON-RPC version {other:?}")),
        None => return Err("there is no \"jsonrpc\": \"2.0\" field".to_string()),
    }
    serde_json::from_value(value).map_err(|error| format!("not a JSON-RPC message: {error}"))
}

/// The first 200 bytes of a line, quoted for an error message.
///
/// Why exactly this much: enough to recognise the offending output (a stray
/// `console.log` line, a stack trace, a BOM), short enough that a 5 MB line
/// does not become a 5 MB error message in a log file.
pub const MALFORMED_HEAD_BYTES: usize = 200;

pub fn quote_head(line: &[u8]) -> String {
    let head = &line[..line.len().min(MALFORMED_HEAD_BYTES)];
    format!("{:?}", String::from_utf8_lossy(head))
}

/// A tool a plugin advertises. `schema` is a JSON Schema object describing
/// `arguments`; an absent schema is `{}`, never `null`, so a caller can index it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "empty_schema")]
    pub schema: Value,
}

fn empty_schema() -> Value {
    Value::Object(Map::new())
}

/// One model a plugin-contributed provider offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderModelSpec {
    pub id: String,
    #[serde(default)]
    pub name: String,
}

/// A model provider a plugin contributes to the host.
///
/// The host only accepts a definition it can express as one of its own custom
/// providers (`openai`, `responses` or `anthropic` wire). Credentials are
/// deliberately absent from this shape: keys stay host-owned and are entered
/// by the operator in the provider panel, so a plugin cannot point the host at
/// an arbitrary environment variable and read it back through a request header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderSpec {
    /// Globally unique id in the host's custom-provider namespace:
    /// `<plugin>__<local-id>`, lowercase ASCII letters, digits, '-' or '_'.
    pub id: String,
    pub label: String,
    /// Wire dialect: `openai`, `responses` or `anthropic`.
    pub api: String,
    #[serde(rename = "baseUrl")]
    pub base_url: String,
    #[serde(default)]
    pub models: Vec<ProviderModelSpec>,
}

/// The wire dialects a contributed provider may speak. Mirrors
/// `h-agent-config`'s custom-provider validation so a plugin gets the same
/// answer from the handshake-time check and from `config.json` loading.
pub const PROVIDER_APIS: &[&str] = &["openai", "responses", "anthropic"];

/// The prefix every provider id from `plugin` must carry. Plugin names may
/// contain dots, which host provider ids cannot, so dots become hyphens here
/// and the result is what the plugin writes in front of its local ids.
pub fn provider_namespace(plugin: &str) -> String {
    let mut namespace: String = plugin
        .chars()
        .map(|c| match c {
            'a'..='z' | '0'..='9' | '-' | '_' => c,
            _ => '-',
        })
        .collect();
    if !namespace
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    {
        namespace.insert(0, 'p');
    }
    namespace
}

impl ProviderSpec {
    /// Check the parts a host would otherwise discover only when it tries to
    /// use the provider. `plugin` owns the namespace the id must be in.
    pub fn validate(&self, plugin: &str) -> std::result::Result<(), String> {
        let id = self.id.trim();
        let prefix = format!("{}__", provider_namespace(plugin));
        let id_ok = !id.is_empty()
            && id.len() <= 64
            && id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
            && id
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
        if !id_ok || self.id != id {
            return Err(
                "id must be 1..=64 lowercase ASCII letters, digits, '-' or '_' with no surrounding spaces"
                    .to_string(),
            );
        }
        if !id.starts_with(&prefix) || id.len() == prefix.len() {
            return Err(format!(
                "id {id:?} must be namespaced as {prefix}<local-id>"
            ));
        }
        if self.label.trim().is_empty()
            || self.label.len() > 200
            || self.label.chars().any(char::is_control)
        {
            return Err(
                "label must be non-empty, at most 200 bytes and have no control characters"
                    .to_string(),
            );
        }
        let api = self.api.trim();
        if !PROVIDER_APIS.contains(&api) {
            return Err(format!(
                "api {:?} must be one of {}",
                self.api,
                PROVIDER_APIS.join(", ")
            ));
        }
        let url = self.base_url.trim();
        if url.is_empty()
            || (!url.starts_with("https://")
                && !url.starts_with("http://127.0.0.1")
                && !url.starts_with("http://localhost"))
            || url.chars().any(char::is_whitespace)
            || url.chars().any(char::is_control)
        {
            return Err(
                "baseUrl must be https (or http on 127.0.0.1/localhost for a local gateway), with no spaces or control characters"
                    .to_string(),
            );
        }
        if self.models.is_empty() {
            return Err("models must contain at least one model".to_string());
        }
        let mut seen = std::collections::BTreeSet::new();
        for model in &self.models {
            let model_id = model.id.trim();
            if model_id.is_empty()
                || model_id.len() > 200
                || model.id != model_id
                || model_id.chars().any(char::is_control)
            {
                return Err(format!(
                    "model id {:?} must be non-empty, at most 200 bytes and have no control characters or surrounding spaces",
                    model.id
                ));
            }
            if !seen.insert(model_id) {
                return Err(format!("model id {model_id:?} appears more than once"));
            }
            if model.name.len() > 200 || model.name.chars().any(char::is_control) {
                return Err(format!(
                    "model {model_id:?} name must be at most 200 bytes and have no control characters"
                ));
            }
        }
        Ok(())
    }
}

/// A prompt a plugin contributes. A prompt is text, addressed by name; the host
/// concatenates it into the system prompt, it does not run anything.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PromptSpec {
    pub name: String,
    #[serde(default)]
    pub description: String,
}

/// What a plugin says it can do. The host calls nothing the plugin did not
/// claim: a plugin that does not list `before_turn` is not asked to run it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    #[serde(default)]
    pub tools: bool,
    #[serde(default)]
    pub prompts: bool,
    #[serde(default)]
    pub hooks: Vec<String>,
    /// The plugin answers `providers/list` with model providers the host can
    /// import into its custom-provider configuration.
    #[serde(default)]
    pub providers: bool,
}

impl Capabilities {
    pub fn runs_hook(&self, phase: &str) -> bool {
        self.hooks.iter().any(|name| name == phase)
    }
}

/// What `initialize` returns.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Handshake {
    #[serde(default)]
    pub protocol_version: u32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub capabilities: Capabilities,
}

/// The result shape of `tools/call`.
///
/// A tool-level failure is data (`is_error == true`), not a Rust `Err`: "the
/// command ran and said 3" and "the plugin could not be reached" are different
/// facts, and the model has to see the first one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolOutput {
    pub output: String,
    #[serde(default, alias = "is_error")]
    pub is_error: bool,
}

/// The hooks the host will call, spelled once so a plugin cannot invent a phase
/// name and silently never be called.
pub const HOOK_PHASES: &[&str] = &["before_turn", "before_tool", "after_tool"];

pub fn is_hook_phase(phase: &str) -> bool {
    HOOK_PHASES.contains(&phase)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_one_line_and_ends_in_a_newline() {
        let line = Request::new(7, "tools/list", None)
            .to_line()
            .expect("encode");
        assert!(line.ends_with(b"\n"));
        assert_eq!(line.iter().filter(|byte| **byte == b'\n').count(), 1);
        let text = std::str::from_utf8(&line).expect("utf8");
        assert_eq!(
            text.trim_end(),
            r#"{"jsonrpc":"2.0","id":7,"method":"tools/list"}"#
        );
    }

    #[test]
    fn params_are_included_only_when_present() {
        let with = Request::new(1, "tools/call", Some(serde_json::json!({"name": "echo"})))
            .to_line()
            .expect("encode");
        assert!(std::str::from_utf8(&with)
            .expect("utf8")
            .contains("\"params\""));
        let without = Request::new(1, "tools/list", None)
            .to_line()
            .expect("encode");
        assert!(!std::str::from_utf8(&without)
            .expect("utf8")
            .contains("\"params\""));
    }

    #[test]
    fn a_reply_is_recognised_by_result_or_error_never_by_method() {
        let reply: Message =
            serde_json::from_str(r#"{"jsonrpc":"2.0","id":1,"result":{}}"#).expect("parse");
        assert!(reply.is_reply());
        assert_eq!(reply.numeric_id(), Some(1));
        let notification: Message =
            serde_json::from_str(r#"{"jsonrpc":"2.0","method":"log","params":{}}"#).expect("parse");
        assert!(!notification.is_reply());
        assert!(notification.is_notification());
        assert_eq!(notification.numeric_id(), None);
        let failure: Message = serde_json::from_str(
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32603,"message":"boom"}}"#,
        )
        .expect("parse");
        assert!(failure.is_reply());
        assert!(failure.result.is_none());
        assert_eq!(failure.error.as_ref().map(|e| e.code), Some(-32603));
    }

    #[test]
    fn a_quoted_numeric_id_is_accepted_but_only_as_the_same_number() {
        let quoted: Message = serde_json::from_str(r#"{"id":"42","result":{}}"#).expect("parse");
        assert_eq!(quoted.numeric_id(), Some(42));
        let not_a_number: Message =
            serde_json::from_str(r#"{"id":"x","result":{}}"#).expect("parse");
        assert_eq!(not_a_number.numeric_id(), None);
    }

    #[test]
    fn a_line_that_is_not_json_rpc_is_refused_with_a_reason() {
        assert!(parse_message(b"console.log('hi')")
            .expect_err("not json")
            .contains("not JSON"));
        assert!(parse_message(b"[1,2,3]")
            .expect_err("not object")
            .contains("not a JSON object"));
        assert!(parse_message(br#"{"id":1,"result":{}}"#)
            .expect_err("no version")
            .contains("jsonrpc"));
        assert!(parse_message(br#"{"jsonrpc":"1.0","id":1,"result":{}}"#)
            .expect_err("wrong version")
            .contains("1.0"));
        assert!(parse_message(br#"{"jsonrpc":"2.0","id":1,"result":{}}"#).is_ok());
    }

    #[test]
    fn a_malformed_line_is_quoted_no_further_than_two_hundred_bytes() {
        let long = format!("{}rest of a very long line", "x".repeat(500));
        let quoted = quote_head(long.as_bytes());
        assert!(!quoted.contains(&"x".repeat(201)), "{quoted}");
        assert!(quoted.contains(&"x".repeat(200)), "{quoted}");
        assert!(quoted.starts_with('"') && quoted.ends_with('"'), "{quoted}");
    }

    #[test]
    fn a_capability_list_decides_which_hooks_are_called() {
        let capabilities = Capabilities {
            tools: true,
            prompts: false,
            hooks: vec!["before_turn".to_string()],
            providers: true,
        };
        assert!(capabilities.providers);
        assert!(capabilities.runs_hook("before_turn"));
        assert!(!capabilities.runs_hook("after_tool"));
        // A phase that is not in the closed set is not a hook, whatever the
        // plugin claims.
        assert!(!is_hook_phase("during_breakfast"));
        assert!(is_hook_phase("before_tool"));
        assert!(is_hook_phase("after_tool"));
    }

    #[test]
    fn a_tool_without_a_schema_gets_an_empty_object_not_null() {
        let tool: ToolSpec =
            serde_json::from_str(r#"{"name":"echo","description":"says it back"}"#).expect("parse");
        assert_eq!(tool.schema, serde_json::json!({}));
    }

    #[test]
    fn the_handshake_and_tool_result_use_the_camel_case_names_from_the_document() {
        let handshake: Handshake = serde_json::from_str(
            r#"{"protocolVersion":1,"name":"p","version":"1.0.0","capabilities":{"tools":true,"prompts":true,"hooks":["before_turn"]}}"#,
        )
        .expect("parse");
        assert_eq!(handshake.protocol_version, 1);
        assert!(handshake.capabilities.tools);
        assert_eq!(handshake.capabilities.hooks, vec!["before_turn"]);

        let output: ToolOutput =
            serde_json::from_str(r#"{"output":"42","isError":false}"#).expect("parse");
        assert_eq!(output.output, "42");
        assert!(!output.is_error);
    }

    #[test]
    fn a_contributed_provider_is_namespaced_and_carries_no_credentials() {
        let valid: ProviderSpec = serde_json::from_str(
            r#"{"id":"subscription-hub__chatgpt-api","label":"ChatGPT API","api":"openai","baseUrl":"http://127.0.0.1:3425/v1","models":[{"id":"auto/hy4flash-free","name":""}]}"#,
        )
        .expect("parse");
        valid.validate("subscription-hub").expect("valid provider");
        assert_eq!(provider_namespace("subscription-hub"), "subscription-hub");

        let malformed = |json: &str| {
            serde_json::from_str::<ProviderSpec>(json).expect_err("must be rejected by serde")
        };
        // Credentials and headers are host-owned. A plugin cannot smuggle an
        // apiKeyEnv or a custom header through the provider descriptor.
        assert!(malformed(
            r#"{"id":"p__x","label":"X","api":"openai","baseUrl":"https://example.com/v1","apiKeyEnv":"AWS_SECRET_ACCESS_KEY","models":[{"id":"m"}]}"#
        )
        .to_string()
        .contains("apiKeyEnv"));
        assert!(malformed(
            r#"{"id":"p__x","label":"X","api":"openai","baseUrl":"https://example.com/v1","headers":{},"models":[{"id":"m"}]}"#
        )
        .to_string()
        .contains("headers"));

        let mut wrong_namespace = valid.clone();
        wrong_namespace.id = "chatgpt-api".to_string();
        assert!(wrong_namespace
            .validate("subscription-hub")
            .expect_err("unprefixed id")
            .contains("namespaced"));

        let mut other_plugin = valid.clone();
        other_plugin.id = "someone-else__chatgpt-api".to_string();
        assert!(other_plugin.validate("subscription-hub").is_err());

        let mut plain_http = valid.clone();
        plain_http.base_url = "http://example.com/v1".to_string();
        assert!(plain_http.validate("subscription-hub").is_err());

        let mut no_models = valid.clone();
        no_models.models.clear();
        assert!(no_models.validate("subscription-hub").is_err());

        let mut duplicate_model = valid;
        duplicate_model.models.push(ProviderModelSpec {
            id: "auto/hy4flash-free".to_string(),
            name: String::new(),
        });
        assert!(duplicate_model.validate("subscription-hub").is_err());
    }
}
