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
    /// Optional presentation hint: `ptc` tools are hidden from the native tool
    /// array (only callable from `run_script`), `both` stays visible natively
    /// too. Absent/native means the historical native advertisement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presentation: Option<String>,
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
    /// Who owns credentials for this provider. `"host"` (the default) means the
    /// operator enters a key in the host panel. `"plugin"` means the plugin
    /// supplies per-request credentials through `providers/request/prepare`,
    /// which lets a plugin implement OAuth, account pools and token refresh
    /// without moving any of that logic into the host.
    #[serde(default = "default_provider_auth")]
    pub auth: String,
}

fn default_provider_auth() -> String {
    "host".to_string()
}

impl ProviderSpec {
    /// Whether credentials for this provider are managed by the contributing
    /// plugin rather than by the host's key/token store.
    pub fn plugin_managed_auth(&self) -> bool {
        self.auth == "plugin"
    }
}

/// The wire dialects a contributed provider may speak. Mirrors
/// `h-agent-config`'s custom-provider validation so a plugin gets the same
/// answer from the handshake-time check and from `config.json` loading.
pub const PROVIDER_APIS: &[&str] = &["openai", "responses", "anthropic"];

/// Who owns credentials for a contributed provider.
pub const PROVIDER_AUTH_MODES: &[&str] = &["host", "plugin"];

/// Authentication schemes a prepared request may ask the host to send.
pub const PROVIDER_AUTH_SCHEMES: &[&str] = &["bearer", "x-api-key", "x-goog-api-key", "none"];

/// Response from `providers/auth/start`, `providers/auth/poll` and
/// `providers/auth/complete`. Credentials never appear here: the plugin keeps
/// tokens in its own data directory and only tells the host which account is
/// waiting or ready.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderAuthState {
    #[serde(default)]
    pub flow_id: String,
    /// `pending`, `done` or `failed`.
    pub state: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub verification_url: String,
    #[serde(default)]
    pub user_code: String,
    #[serde(default)]
    pub account: String,
    #[serde(default)]
    pub message: String,
    /// Suggested delay between polls, in milliseconds (0 means the host's default).
    #[serde(default)]
    pub poll_interval_ms: u64,
    /// Remaining lifetime of the flow, in seconds (0 means unknown).
    #[serde(default)]
    pub expires_in: u64,
}

impl ProviderAuthState {
    pub fn validate(&self) -> std::result::Result<(), String> {
        if !matches!(self.state.as_str(), "pending" | "done" | "failed") {
            return Err(format!(
                "state {:?} must be pending, done or failed",
                self.state
            ));
        }
        for (name, value, max) in [
            ("flowId", &self.flow_id, 128usize),
            ("url", &self.url, 4096),
            ("verificationUrl", &self.verification_url, 4096),
            ("userCode", &self.user_code, 128),
            ("account", &self.account, 128),
            ("message", &self.message, 500),
        ] {
            if value.len() > max || value.chars().any(char::is_control) {
                return Err(format!(
                    "{name} must be at most {max} bytes and have no control characters"
                ));
            }
        }
        for (name, value) in [
            ("url", &self.url),
            ("verificationUrl", &self.verification_url),
        ] {
            if !value.is_empty() && !is_allowed_provider_url(value) {
                return Err(format!(
                    "{name} must be https (or http on 127.0.0.1/localhost for a local gateway)"
                ));
            }
        }
        if self.user_code.chars().any(char::is_whitespace) && !self.user_code.is_empty() {
            return Err("userCode must not contain whitespace".to_string());
        }
        if self.poll_interval_ms > 3_600_000 {
            return Err("pollIntervalMs must be at most 3600000".to_string());
        }
        if self.expires_in > 86_400 {
            return Err("expiresIn must be at most 86400 seconds".to_string());
        }
        Ok(())
    }
}

/// One account kept by a plugin for one of its providers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderAccount {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub note: String,
}

impl ProviderAccount {
    fn validate(&self) -> std::result::Result<(), String> {
        if self.id.is_empty()
            || self.id.len() > 128
            || self.id.chars().any(char::is_control)
            || self.id.chars().any(char::is_whitespace)
        {
            return Err(
                "account id must be 1..=128 non-whitespace bytes with no control characters"
                    .to_string(),
            );
        }
        if self.label.len() > 200 || self.label.chars().any(char::is_control) {
            return Err(
                "account label must be at most 200 bytes and have no control characters"
                    .to_string(),
            );
        }
        if self.note.len() > 500 || self.note.chars().any(char::is_control) {
            return Err(
                "account note must be at most 500 bytes and have no control characters".to_string(),
            );
        }
        Ok(())
    }
}

/// Response from `providers/accounts/list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderAccounts {
    #[serde(default)]
    pub accounts: Vec<ProviderAccount>,
    #[serde(default)]
    pub active_account: String,
    #[serde(default)]
    pub rotation_strategy: String,
    #[serde(default)]
    pub message: String,
}

impl ProviderAccounts {
    pub fn validate(&self) -> std::result::Result<(), String> {
        if self.accounts.len() > 64 {
            return Err("at most 64 accounts may be listed".to_string());
        }
        if self.message.len() > 500 || self.message.chars().any(char::is_control) {
            return Err(
                "message must be at most 500 bytes and have no control characters".to_string(),
            );
        }
        if self.active_account.len() > 128 || self.active_account.chars().any(char::is_control) {
            return Err(
                "activeAccount must be at most 128 bytes and have no control characters"
                    .to_string(),
            );
        }
        if self.rotation_strategy.len() > 64 || self.rotation_strategy.chars().any(char::is_control)
        {
            return Err(
                "rotationStrategy must be at most 64 bytes and have no control characters"
                    .to_string(),
            );
        }
        let mut seen = std::collections::BTreeSet::new();
        for account in &self.accounts {
            account.validate()?;
            if !seen.insert(account.id.as_str()) {
                return Err(format!(
                    "account id {:?} appears more than once",
                    account.id
                ));
            }
        }
        if !self.active_account.is_empty() && !seen.contains(self.active_account.as_str()) {
            return Err(format!(
                "activeAccount {:?} is not in the accounts list",
                self.active_account
            ));
        }
        Ok(())
    }
}

/// Response from `providers/accounts/select`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderAccountSelection {
    pub active_account: String,
}

impl ProviderAccountSelection {
    pub fn validate(&self) -> std::result::Result<(), String> {
        if self.active_account.is_empty()
            || self.active_account.len() > 128
            || self.active_account.chars().any(char::is_control)
            || self.active_account.chars().any(char::is_whitespace)
        {
            return Err(
                "activeAccount must be 1..=128 non-whitespace bytes with no control characters"
                    .to_string(),
            );
        }
        Ok(())
    }
}

/// Per-request material returned by `providers/request/prepare`.
///
/// `apiKey` is handed straight to the host's HTTP client and is never logged,
/// persisted in `config.json` or echoed by host commands. `headers` is limited
/// to safe custom headers; framing, content negotiation and authentication
/// headers are controlled by the host through the dedicated fields.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PreparedProviderRequest {
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub auth_scheme: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub headers: std::collections::BTreeMap<String, String>,
}

const HEADER_NAME_MAX: usize = 64;
const HEADER_VALUE_MAX: usize = 4096;
const HEADER_COUNT_MAX: usize = 32;
const API_KEY_MAX: usize = 32_768;

fn is_allowed_provider_url(url: &str) -> bool {
    !url.is_empty()
        && (url.starts_with("https://")
            || url.starts_with("http://127.0.0.1")
            || url.starts_with("http://localhost"))
        && !url.chars().any(char::is_whitespace)
        && !url.chars().any(char::is_control)
}

impl PreparedProviderRequest {
    pub fn validate(&self) -> std::result::Result<(), String> {
        if let Some(key) = &self.api_key {
            if key.len() > API_KEY_MAX || key.chars().any(char::is_control) {
                return Err(format!(
                    "apiKey must be at most {API_KEY_MAX} bytes and have no control characters"
                ));
            }
        }
        if let Some(scheme) = &self.auth_scheme {
            if !PROVIDER_AUTH_SCHEMES.contains(&scheme.as_str()) {
                return Err(format!(
                    "authScheme {:?} must be one of {}",
                    scheme,
                    PROVIDER_AUTH_SCHEMES.join(", ")
                ));
            }
        }
        if let Some(url) = &self.base_url {
            if !is_allowed_provider_url(url) {
                return Err(
                    "baseUrl must be https (or http on 127.0.0.1/localhost for a local gateway), with no spaces or control characters"
                        .to_string(),
                );
            }
        }
        if self.headers.len() > HEADER_COUNT_MAX {
            return Err(format!(
                "headers may contain at most {HEADER_COUNT_MAX} entries"
            ));
        }
        for (name, value) in &self.headers {
            let name_ok = !name.is_empty()
                && name.len() <= HEADER_NAME_MAX
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
            if !name_ok {
                return Err(format!("header name {name:?} is not a valid HTTP token"));
            }
            let lower = name.to_ascii_lowercase();
            if [
                "host",
                "content-length",
                "transfer-encoding",
                "connection",
                "upgrade",
                "te",
                "trailer",
                "content-type",
                "accept",
                "authorization",
                "x-api-key",
                "x-goog-api-key",
                "cookie",
            ]
            .contains(&lower.as_str())
            {
                return Err(format!(
                    "header {name:?} is managed by the host and cannot be overridden by a plugin"
                ));
            }
            if value.len() > HEADER_VALUE_MAX || value.chars().any(|c| c.is_control() && c != '\t')
            {
                return Err(format!(
                    "header {name:?} value must be at most {HEADER_VALUE_MAX} bytes and have no control characters"
                ));
            }
        }
        Ok(())
    }
}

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
        let auth = self.auth.trim();
        if !PROVIDER_AUTH_MODES.contains(&auth) {
            return Err(format!(
                "auth {:?} must be one of {}",
                self.auth,
                PROVIDER_AUTH_MODES.join(", ")
            ));
        }
        let url = self.base_url.trim();
        if !is_allowed_provider_url(url) {
            return Err(
                "baseUrl must be https (or http on 127.0.0.1/localhost for a local gateway), with no spaces or control characters"
                    .to_string(),
            );
        }
        validate_provider_models(&self.models)?;
        Ok(())
    }
}

/// Response from `providers/models/list`.
///
/// A plugin that claims `providerModels` returns the provider's current model
/// list. The host validates it with the same rules as a `providers/list`
/// descriptor, so a malformed catalogue cannot erase a working config.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderModelCatalog {
    pub models: Vec<ProviderModelSpec>,
}

const PROVIDER_CATALOG_MODELS_MAX: usize = 500;

/// Validate a provider's model rows. Shared by `ProviderSpec` and the dynamic
/// `providers/models/list` answer.
pub fn validate_provider_models(models: &[ProviderModelSpec]) -> std::result::Result<(), String> {
    if models.is_empty() {
        return Err("models must contain at least one model".to_string());
    }
    if models.len() > PROVIDER_CATALOG_MODELS_MAX {
        return Err(format!(
            "models may contain at most {PROVIDER_CATALOG_MODELS_MAX} entries"
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    for model in models {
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

impl ProviderModelCatalog {
    pub fn validate(&self) -> std::result::Result<(), String> {
        validate_provider_models(&self.models)
    }
}

/// One failed model request reported to `providers/request/failure`.
///
/// The host never includes request headers, API keys or prompt text: only the
/// upstream status, clipped error body, classification fields and model/phase.
/// A plugin may inspect this to suggest retry/backoff or a better error code.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderFailureRequest {
    pub provider: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub phase: String,
    #[serde(default)]
    pub status: i32,
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub retryable: bool,
    #[serde(default)]
    pub retry_after_ms: u64,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub message: String,
}

const PROVIDER_FAILURE_BODY_MAX: usize = 16_384;
const PROVIDER_FAILURE_MESSAGE_MAX: usize = 1_000;

impl ProviderFailureRequest {
    pub fn validate(&self) -> std::result::Result<(), String> {
        if self.provider.is_empty()
            || self.provider.len() > 64
            || self.provider.chars().any(char::is_control)
        {
            return Err("provider must be 1..=64 bytes with no control characters".to_string());
        }
        if self.model.len() > 200 || self.model.chars().any(char::is_control) {
            return Err("model must be at most 200 bytes with no control characters".to_string());
        }
        if !matches!(self.phase.as_str(), "chat" | "models") {
            return Err("phase must be chat or models".to_string());
        }
        if !(0..=599).contains(&self.status) {
            return Err("status must be within 0..=599".to_string());
        }
        if self.code.len() > 128 || self.code.chars().any(char::is_control) {
            return Err("code must be at most 128 bytes with no control characters".to_string());
        }
        if self.retry_after_ms > 3_600_000 {
            return Err("retryAfterMs must be at most 3600000".to_string());
        }
        if self.body.len() > PROVIDER_FAILURE_BODY_MAX
            || self.message.len() > PROVIDER_FAILURE_MESSAGE_MAX
            || self
                .body
                .chars()
                .any(|c| c.is_control() && c != '\n' && c != '\r' && c != '\t')
            || self
                .message
                .chars()
                .any(|c| c.is_control() && c != '\n' && c != '\r' && c != '\t')
        {
            return Err(format!(
                "body must be at most {PROVIDER_FAILURE_BODY_MAX} bytes, message at most {PROVIDER_FAILURE_MESSAGE_MAX} bytes, with no binary control characters"
            ));
        }
        Ok(())
    }
}

/// Answer from `providers/request/failure`. Every field is optional: an empty
/// object means "keep the host's own classification".
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderRetryAdvice {
    #[serde(default)]
    pub retryable: Option<bool>,
    #[serde(default)]
    pub retry_after_ms: Option<u64>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
}

impl ProviderRetryAdvice {
    pub fn validate(&self) -> std::result::Result<(), String> {
        if let Some(delay) = self.retry_after_ms {
            if delay > 3_600_000 {
                return Err("retryAfterMs must be at most 3600000".to_string());
            }
        }
        if let Some(code) = &self.code {
            if code.len() > 128 || code.chars().any(char::is_control) {
                return Err("code must be at most 128 bytes with no control characters".to_string());
            }
        }
        if let Some(message) = &self.message {
            if message.len() > PROVIDER_FAILURE_MESSAGE_MAX
                || message
                    .chars()
                    .any(|c| c.is_control() && c != '\n' && c != '\r' && c != '\t')
            {
                return Err(format!(
                    "message must be at most {PROVIDER_FAILURE_MESSAGE_MAX} bytes with no binary control characters"
                ));
            }
        }
        Ok(())
    }
}

/// Status card from `providers/status`.
///
/// A plugin that claims `providerStatus` answers with a small human-readable
/// health summary for one provider. The host renders it in the settings panel;
/// it never contains credentials or prompt text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderStatus {
    /// One of `ok`, `info`, `warn` or `error`.
    pub level: String,
    /// One-line summary (1..=200 bytes).
    pub summary: String,
    /// Optional detail rows (at most 16, each at most 200 bytes).
    #[serde(default)]
    pub details: Vec<String>,
    /// Unix milliseconds when the plugin produced this snapshot, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<u64>,
}

const PROVIDER_STATUS_DETAILS_MAX: usize = 16;
const PROVIDER_STATUS_TEXT_MAX: usize = 200;

impl ProviderStatus {
    pub fn validate(&self) -> std::result::Result<(), String> {
        if !matches!(self.level.as_str(), "ok" | "info" | "warn" | "error") {
            return Err("level must be one of ok, info, warn, error".to_string());
        }
        if self.summary.trim().is_empty()
            || self.summary.len() > PROVIDER_STATUS_TEXT_MAX
            || self.summary.chars().any(char::is_control)
        {
            return Err(format!(
                "summary must be non-empty, at most {PROVIDER_STATUS_TEXT_MAX} bytes and have no control characters"
            ));
        }
        if self.details.len() > PROVIDER_STATUS_DETAILS_MAX {
            return Err(format!(
                "details may contain at most {PROVIDER_STATUS_DETAILS_MAX} entries"
            ));
        }
        for detail in &self.details {
            if detail.len() > PROVIDER_STATUS_TEXT_MAX || detail.chars().any(char::is_control) {
                return Err(format!(
                    "each detail must be at most {PROVIDER_STATUS_TEXT_MAX} bytes and have no control characters"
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

/// One HTTP request forwarded to `http/handle`. The host has already
/// authenticated the caller and parsed path/query/headers; the plugin owns
/// routing and authorization decisions within its own namespace.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginHttpRequest {
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub query: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub headers: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub body: String,
}

impl PluginHttpRequest {
    pub fn validate(&self) -> std::result::Result<(), String> {
        if self.method.is_empty()
            || self.method.len() > 16
            || !self
                .method
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte == b'-')
        {
            return Err("method must be an uppercase HTTP token of at most 16 bytes".to_string());
        }
        if self.path.len() > 2048 || self.path.chars().any(char::is_control) {
            return Err(
                "path must be at most 2048 bytes and have no control characters".to_string(),
            );
        }
        if self.query.len() > 64 {
            return Err("query may contain at most 64 entries".to_string());
        }
        for (key, value) in &self.query {
            if key.len() > 128
                || value.len() > 2048
                || key.chars().any(char::is_control)
                || value.chars().any(char::is_control)
            {
                return Err(
                    "query keys/values are too long or contain control characters".to_string(),
                );
            }
        }
        validate_http_headers(&self.headers)?;
        if self.body.len() > 2 * 1024 * 1024 {
            return Err("request body exceeds 2 MiB".to_string());
        }
        Ok(())
    }
}

/// The plugin's HTTP response. Status is forwarded verbatim; headers are
/// filtered by the host only for framing fields it must control itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginHttpResponse {
    #[serde(default = "default_http_status")]
    pub status: u16,
    #[serde(default)]
    pub headers: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub body: String,
}

fn default_http_status() -> u16 {
    200
}

impl PluginHttpResponse {
    pub fn validate(&self) -> std::result::Result<(), String> {
        if !(100..=599).contains(&self.status) {
            return Err("status must be a valid HTTP status code (100..=599)".to_string());
        }
        validate_http_headers(&self.headers)?;
        if self.body.len() > 4 * 1024 * 1024 {
            return Err("response body exceeds 4 MiB".to_string());
        }
        Ok(())
    }
}

fn validate_http_headers(
    headers: &std::collections::BTreeMap<String, String>,
) -> std::result::Result<(), String> {
    if headers.len() > 64 {
        return Err("at most 64 headers may be sent".to_string());
    }
    for (name, value) in headers {
        let name_ok = !name.is_empty()
            && name.len() <= 128
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte));
        if !name_ok {
            return Err(format!("header name {name:?} is not a valid HTTP token"));
        }
        if value.len() > 8192 || value.chars().any(|ch| ch.is_control() && ch != '\t') {
            return Err(format!(
                "header {name:?} value must be at most 8192 bytes and have no control characters"
            ));
        }
    }
    Ok(())
}

/// What a plugin says it can do. The host calls nothing the plugin did not
/// claim: a plugin that does not list `before_turn` is not asked to run it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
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
    /// The plugin can run provider sign-in flows and report account pools.
    #[serde(default)]
    pub provider_auth: bool,
    /// The plugin can supply per-request credentials/headers/base URL through
    /// `providers/request/prepare`.
    #[serde(default)]
    pub provider_middleware: bool,
    /// The plugin can answer `providers/models/list` with the provider's
    /// current model catalogue (for example after a live `/models` refresh).
    #[serde(default)]
    pub provider_models: bool,
    /// The plugin can answer `providers/request/failure` to classify a failed
    /// request and suggest whether/how the host should retry it.
    #[serde(default)]
    pub provider_retry: bool,
    /// The plugin can answer `providers/status` with a health/status card for
    /// its provider, rendered natively by the host settings panel.
    #[serde(default)]
    pub provider_status: bool,
    /// The plugin can answer `http/handle` with a full HTTP response, giving
    /// it an arbitrary authenticated server route namespace under
    /// `/api/plugins/{name}/route/...`.
    #[serde(default)]
    pub http_routes: bool,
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
            provider_auth: true,
            provider_middleware: true,
            provider_models: true,
            provider_retry: true,
            provider_status: true,
            http_routes: true,
        };
        assert!(capabilities.providers);
        assert!(capabilities.http_routes);
        assert!(capabilities.provider_auth);
        assert!(capabilities.provider_middleware);
        assert!(capabilities.provider_models);
        assert!(capabilities.provider_retry);
        assert!(capabilities.provider_status);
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
    fn provider_status_rejects_unknown_levels_and_oversized_details() {
        let ok: ProviderStatus = serde_json::from_str(
            r#"{"level":"warn","summary":"expires soon","details":["one"],"updatedAt":10}"#,
        )
        .expect("parse");
        assert!(ok.validate().is_ok());
        let mut bad = ok.clone();
        bad.level = "fatal".to_string();
        assert!(bad.validate().is_err());
        let mut too_many = ok.clone();
        too_many.details = (0..17).map(|_| "row".to_string()).collect();
        assert!(too_many.validate().is_err());
        let mut blank = ok;
        blank.summary = "  ".to_string();
        assert!(blank.validate().is_err());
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

        let mut duplicate_model = valid.clone();
        duplicate_model.models.push(ProviderModelSpec {
            id: "auto/hy4flash-free".to_string(),
            name: String::new(),
        });
        assert!(duplicate_model.validate("subscription-hub").is_err());

        let plugin_auth: ProviderSpec = serde_json::from_str(
            r#"{"id":"subscription-hub__github-copilot","label":"GitHub Copilot","api":"openai","baseUrl":"https://api.githubcopilot.com","auth":"plugin","models":[{"id":"gpt-4.1"}]}"#,
        )
        .expect("parse plugin auth provider");
        plugin_auth.validate("subscription-hub").expect("valid");
        assert!(plugin_auth.plugin_managed_auth());

        let mut bad_auth = plugin_auth.clone();
        bad_auth.auth = "magic".to_string();
        assert!(bad_auth.validate("subscription-hub").is_err());
    }

    #[test]
    fn provider_auth_states_and_accounts_are_bounded_and_redacted() {
        let pending: ProviderAuthState = serde_json::from_str(
            r#"{"flowId":"f1","state":"pending","verificationUrl":"https://github.com/login/device","userCode":"ABCD-1234","pollIntervalMs":5000,"expiresIn":900}"#,
        )
        .expect("pending state");
        pending.validate().expect("valid pending");

        let mut bad_state = pending.clone();
        bad_state.state = "waiting".to_string();
        assert!(bad_state.validate().is_err());

        let mut bad_url = pending.clone();
        bad_url.url = "http://example.com/login".to_string();
        assert!(bad_url.validate().is_err());

        let token_leak = serde_json::from_str::<ProviderAuthState>(
            r#"{"flowId":"f1","state":"done","apiKey":"secret"}"#,
        )
        .expect_err("tokens are not part of the auth state");
        assert!(token_leak.to_string().contains("apiKey"));
        let accounts: ProviderAccounts = serde_json::from_str(
            r#"{"accounts":[{"id":"default","label":"Work","active":true,"note":"api-key"}],"activeAccount":"default","rotationStrategy":"round-robin"}"#,
        )
        .expect("accounts");
        accounts.validate().expect("valid accounts");

        let mut missing_active = accounts.clone();
        missing_active.active_account = "other".to_string();
        assert!(missing_active.validate().is_err());

        let mut duplicate = accounts.clone();
        duplicate.accounts.push(duplicate.accounts[0].clone());
        assert!(duplicate.validate().is_err());

        let selection: ProviderAccountSelection =
            serde_json::from_str(r#"{"activeAccount":"default"}"#).expect("selection");
        selection.validate().expect("valid selection");
    }

    #[test]
    fn prepared_provider_requests_allow_safe_headers_only() {
        let prepared: PreparedProviderRequest = serde_json::from_str(
            r#"{"apiKey":"token","authScheme":"bearer","baseUrl":"https://api.example.com/v1","headers":{"X-Client-Version":"1.0"}}"#,
        )
        .expect("prepared request");
        prepared.validate().expect("valid prepared request");

        for forbidden in [
            "host",
            "content-length",
            "authorization",
            "x-api-key",
            "cookie",
        ] {
            let mut bad = prepared.clone();
            bad.headers.insert(forbidden.to_string(), "x".to_string());
            assert!(bad.validate().is_err(), "{forbidden} must be refused");
        }

        let mut newline = prepared.clone();
        newline
            .headers
            .insert("X-Test".to_string(), "a\r\nb".to_string());
        assert!(newline.validate().is_err());

        let mut bad_scheme = prepared.clone();
        bad_scheme.auth_scheme = Some("basic".to_string());
        assert!(bad_scheme.validate().is_err());

        let mut bad_url = prepared;
        bad_url.base_url = Some("http://example.com/v1".to_string());
        assert!(bad_url.validate().is_err());
    }
}
