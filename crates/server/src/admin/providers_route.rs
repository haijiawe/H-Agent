//! The model line this process speaks to, plus the write requests a browser
//! may send. Layer L3.
//!
//! The read shape deliberately carries a snapshot instead of discovering one:
//! reading `config.json`, the subscription catalogue and the token file belongs
//! to `h-agent-cli`, and the HTTP crate must not grow a provider or a secret
//! store. The CLI builds [`Report`] once at startup; `GET /api/providers` only
//! serialises what it was handed. Writes go through the [`Admin`] trait; the
//! implementation owns both files and the HTTP crate only maps errors to status
//! codes.
//!
//! Two rules keep the answer honest:
//!
//! 1. **No secret leaves the process.** `credential` says *where* a credential
//!    was found (`token-file`, `environment`, `missing`), never its value. A
//!    token path or an environment variable name is not included either. Write
//!    responses never carry a key or a token.
//! 2. **A snapshot is labelled as one.** `note` says the report describes the
//!    process at startup; a config edit is not reflected until the next start.
//!    A successful write therefore says `restartRequired: true`.

use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// One stored account inside a built-in line. `id` is empty for the historical
/// default account; `label` is for display only.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: String,
    pub label: String,
    pub active: bool,
}

/// One built-in subscription line the operator could choose.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Line {
    /// Canonical id, as `config.provider` spells it.
    pub id: String,
    /// Human label from the subscription catalogue.
    pub label: String,
    /// Wire dialect: `openai`, `anthropic`, `responses` or `codex`.
    pub api: String,
    /// Endpoint authority, or empty when the token or environment names it.
    pub endpoint: String,
    /// `oauth`, `api-key` or `workbuddy`.
    pub auth: String,
    /// True when this is the line the process started with.
    pub active: bool,
    /// Stored accounts for this line, default first. Empty when no account has a
    /// readable token or when `oauth.tokenFile` disables account separation.
    #[serde(default)]
    pub accounts: Vec<Account>,
    /// True for a user-defined platform, not a compiled-in subscription line.
    #[serde(default)]
    pub custom: bool,
    /// Models the custom platform declares. Empty for built-in lines; the live
    /// catalogue remains a separate request.
    #[serde(default)]
    pub models: Vec<String>,
    /// Environment variable a custom platform references for its key. Empty
    /// when the key is stored in the token file or the global variable is used.
    #[serde(default)]
    pub api_key_env: String,
}

/// One ordered fallback route from `config.fallback`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Route {
    /// The operator's label; it is what appears in an error.
    pub name: String,
    /// The line this route speaks to; empty reuses the primary.
    pub provider: String,
    /// The model this route asks for; empty reuses the request's model.
    pub model: String,
    /// Endpoint authority, or empty when it inherits the primary.
    pub endpoint: String,
    /// `api-key` when the route names its own environment variable, otherwise
    /// `primary`.
    pub auth: String,
    /// `environment`, `token-file`, `missing` or `inherited`.
    pub credential: String,
}

/// Per-model generation defaults, as saved in `config.json`.
///
/// Every field is optional on the wire. `None`/`0`/empty means "send nothing",
/// which leaves the provider's own default in place. The server never fills a
/// provider parameter with a number the operator did not choose.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ModelDefaults {
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub max_output_tokens: i64,
    pub reasoning_effort: String,
}

/// `GET /api/providers`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    /// False when this server was embedded without a provider snapshot. The
    /// route still answers 200: "this process cannot describe its line" is a
    /// fact, not a missing endpoint.
    pub available: bool,
    /// Canonical provider id, or `openai` when the default dialect is in force.
    pub provider: String,
    /// Active account id inside `provider`; empty is the default account.
    #[serde(default)]
    pub account: String,
    /// False when `oauth.tokenFile` makes all accounts share one file.
    #[serde(default)]
    pub account_separated: bool,
    /// Human label for `provider`.
    pub label: String,
    /// The model the process will ask for.
    pub model: String,
    /// Wire dialect.
    pub api: String,
    /// Endpoint authority; empty when the environment or a token names it.
    pub endpoint: String,
    /// Authentication kind for the primary line.
    pub auth: String,
    /// Where a credential was found, never the credential itself.
    pub credential: String,
    /// Declared context window in tokens; zero means unknown.
    pub context_window_tokens: u64,
    /// `maxOutputTokens`; zero leaves the provider default in place.
    pub max_output_tokens: i64,
    /// Saved generation defaults for `model`; empty means none were saved.
    #[serde(default)]
    pub defaults: ModelDefaults,
    /// Ordered backups, in the order they are tried.
    pub fallback: Vec<Route>,
    /// Every built-in line in catalogue order.
    pub lines: Vec<Line>,
    /// One sentence about the snapshot's age and what it cannot answer.
    pub note: String,
}

/// What a successful write changed on disk. It does not claim the running
/// process changed its client: `restartRequired` is always true for this
/// server, because a provider is built once at startup.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mutation {
    pub provider: String,
    #[serde(default)]
    pub account: String,
    pub label: String,
    pub model: String,
    pub restart_required: bool,
    pub message: String,
}

/// `POST /api/providers/effort`. `effort` names one level the wire accepts;
/// empty clears it and leaves the provider's own default in place.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffortRequest {
    #[serde(default)]
    pub effort: String,
}

/// The answer to one reasoning-effort change. Unlike the other writes this one
/// also moves the running process: `applied` is true when the next turn will
/// ask for the new level without a restart.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffortReply {
    pub model: String,
    /// The level now in force; empty means the provider's default.
    pub effort: String,
    pub applied: bool,
    pub message: String,
}

/// `POST /api/providers/select`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectRequest {
    pub provider: String,
    /// Empty selects the historical default account.
    #[serde(default)]
    pub account: String,
    /// Empty keeps the configured model.
    #[serde(default)]
    pub model: String,
}

/// `POST /api/providers/key`. The key is request-only: it is never serialised
/// back, logged, or included in an error.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyRequest {
    pub provider: String,
    /// Empty writes the historical default account.
    #[serde(default)]
    pub account: String,
    #[serde(default)]
    pub key: String,
    /// Empty keeps the configured model.
    #[serde(default)]
    pub model: String,
}

/// `POST /api/providers/oauth`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthRequest {
    pub provider: String,
    /// Empty logs into the historical default account.
    #[serde(default)]
    pub account: String,
}

/// The handle a browser polls after `POST /api/providers/oauth`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthStart {
    pub id: String,
    pub provider: String,
    #[serde(default)]
    pub account: String,
    pub state: String,
}

/// `GET /api/providers/oauth/{id}`. `url` and `code` are instructions for the
/// operator, never credentials. `message` is the one line to show when the
/// state is `failed` or `done`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthStatus {
    pub id: String,
    pub provider: String,
    #[serde(default)]
    pub account: String,
    pub state: String,
    pub url: String,
    pub code: String,
    pub message: String,
}

/// `POST /api/providers/probe`. The probe is a real, bounded request to the
/// selected line: `provider`/`account` empty use the running snapshot, and
/// `model` empty uses the configured model. It never writes config and never
/// returns a credential.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeRequest {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub account: String,
    #[serde(default)]
    pub model: String,
}

/// The result of one probe. A transport or upstream failure is still `200`
/// with `ok:false`: "the line answered with 401" is a fact about the line, not
/// a failure of the probe endpoint. `status` is the upstream HTTP status when
/// there was one, zero when the request never reached an HTTP response.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeReply {
    pub ok: bool,
    pub provider: String,
    #[serde(default)]
    pub account: String,
    pub model: String,
    pub status: i32,
    pub latency_ms: u64,
    pub message: String,
}

/// `GET /api/providers/catalog`. Empty `provider`/`account` use the running
/// line. The catalogue is a live upstream call, never a saved snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogRequest {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub account: String,
}

/// `POST /api/providers/catalog/draft`. Ask a form's *current* address,
/// protocol and credential for its model catalogue before the platform is
/// saved. This is what makes "fetch models" work in the add form; it never
/// writes `config.json`, never persists the key, and never returns it.
///
/// `provider` may name an existing line or custom platform so a blank key can
/// fall back to its stored credential. For a brand-new platform it may be
/// empty; in that case a temporary row is used only for this request.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DraftCatalogRequest {
    pub provider: String,
    /// `openai`, `responses` or `anthropic`.
    pub api: String,
    pub base_url: String,
    /// Dedicated environment variable reference, if the form declares one.
    pub api_key_env: String,
    /// Request-only plaintext key. Never serialized back or logged.
    pub key: String,
}

/// One model row as the upstream published it. `contextWindowTokens` and
/// `maxOutputTokens` are zero when the catalogue did not say; `reasoningEfforts`
/// is empty when no named levels were published; `capabilities` contains only
/// discovered keys. None of these fields is guessed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogModel {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub context_window_tokens: u64,
    pub max_output_tokens: u64,
    pub reasoning: bool,
    #[serde(default)]
    pub reasoning_efforts: Vec<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// True for the model the running config names.
    pub configured: bool,
}

/// The answer to one catalogue request. Like a probe, an upstream failure is
/// still `200` with `ok:false`, so the panel can show the status and keep the
/// previous list instead of treating the line as missing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogReply {
    pub ok: bool,
    pub provider: String,
    #[serde(default)]
    pub account: String,
    pub status: i32,
    pub latency_ms: u64,
    #[serde(default)]
    pub models: Vec<CatalogModel>,
    /// True when the upstream returned more rows than this answer keeps.
    pub truncated: bool,
    pub message: String,
}

/// `POST /api/providers/model`. The model is process state rather than a
/// per-session override: the next turn rebuilds its resident host against this
/// id, and the write also persists it in `config.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ModelSwitchRequest {
    pub model: String,
}

/// The model the process will ask for from the next turn on. `runtime` is true
/// because this route mutates the live runner as well as the file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelSwitchReply {
    pub model: String,
    pub runtime: bool,
    pub message: String,
}

/// `GET /api/providers/model`. The process currently asks for this id; unlike
/// the startup [`Report`], it moves when a live switch succeeds.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CurrentModelReply {
    pub model: String,
    pub runtime: bool,
}

/// `POST /api/providers/defaults`. Empty `provider` uses the running line;
/// empty `model` uses the running model. Omitting every value removes the saved
/// row instead of writing a no-op.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DefaultsRequest {
    pub provider: String,
    pub model: String,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub max_output_tokens: i64,
    pub reasoning_effort: String,
}

/// What the defaults write actually saved. Like a provider switch, this is a
/// file change, not a live process change: `restartRequired` is true because the
/// running client was built at startup.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DefaultsReply {
    pub provider: String,
    pub model: String,
    pub defaults: ModelDefaults,
    pub restart_required: bool,
    pub message: String,
}

/// One model declared by a custom platform.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomModel {
    pub id: String,
    #[serde(default)]
    pub name: String,
}

/// Health/status card contributed by a plugin through `providers/status`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderStatus {
    /// `ok`, `info`, `warn` or `error`.
    pub level: String,
    pub summary: String,
    #[serde(default)]
    pub details: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<u64>,
}

/// One operator-defined platform, as the settings panel sees it. The key is
/// never part of this shape; `credential` only says where it was found.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomProvider {
    pub id: String,
    pub label: String,
    /// `openai`, `responses` or `anthropic`.
    pub api: String,
    pub base_url: String,
    #[serde(default)]
    pub api_key_env: String,
    #[serde(default)]
    pub models: Vec<CustomModel>,
    /// True when this row is the configured provider.
    pub active: bool,
    /// Model the running config asks for this platform. Empty when the
    /// platform is not active.
    #[serde(default)]
    pub active_model: String,
    /// `token-file`, `environment`, `missing`, `global-environment` or `plugin`.
    pub credential: String,
    /// `host` (empty means host) or `plugin`; plugin-managed rows get their
    /// credentials from the plugin's `providers/request/prepare`.
    #[serde(default)]
    pub auth: String,
    /// Plugin that owns the credentials when `auth` is `plugin`.
    #[serde(default)]
    pub plugin: String,
    /// Plugin-contributed status card (`providers/status`); absent when the
    /// plugin does not claim `providerStatus` or could not be reached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_status: Option<ProviderStatus>,
}

/// `POST /api/providers/custom`: create or update one custom platform. `id` is
/// immutable after creation; changing it would orphan sessions and credentials.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CustomProviderRequest {
    pub id: String,
    pub label: String,
    pub api: String,
    pub base_url: String,
    pub api_key_env: String,
    pub models: Vec<CustomModel>,
    /// Optional for older clients; when empty an existing row keeps its owner.
    #[serde(default)]
    pub auth: String,
    #[serde(default)]
    pub plugin: String,
}

/// `GET/POST/DELETE /api/providers/custom` response.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomProvidersReply {
    #[serde(default)]
    pub providers: Vec<CustomProvider>,
    pub restart_required: bool,
    pub message: String,
}

/// Why a provider write could not be performed. The server maps these onto
/// HTTP statuses; the CLI never decides a status code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdminErrorKind {
    BadRequest,
    Conflict,
    NotFound,
    Unavailable,
    Internal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdminError {
    pub kind: AdminErrorKind,
    pub message: String,
}

impl AdminError {
    pub fn bad(message: impl Into<String>) -> Self {
        Self {
            kind: AdminErrorKind::BadRequest,
            message: message.into(),
        }
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self {
            kind: AdminErrorKind::Conflict,
            message: message.into(),
        }
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self {
            kind: AdminErrorKind::NotFound,
            message: message.into(),
        }
    }

    pub fn unavailable(message: impl Into<String>) -> Self {
        Self {
            kind: AdminErrorKind::Unavailable,
            message: message.into(),
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self {
            kind: AdminErrorKind::Internal,
            message: message.into(),
        }
    }
}

/// The write half of the provider panel. Implemented by `h-agent-cli`, which is
/// the only crate that may read `config.json` or the token file. The server
/// stays a wire adapter: it validates HTTP shape and maps errors, then hands the
/// request to this trait.
pub trait Admin: Send + Sync {
    fn select(&self, request: SelectRequest) -> Result<Mutation, AdminError>;
    fn set_key(&self, request: KeyRequest) -> Result<Mutation, AdminError>;
    fn begin_oauth(&self, request: OAuthRequest) -> Result<OAuthStart, AdminError>;
    fn oauth_status(&self, id: &str) -> Result<OAuthStatus, AdminError>;
    /// Make one small real request to a line and report what the upstream said.
    /// The implementation must not echo a key, token or provider body.
    fn probe(&self, request: ProbeRequest) -> Result<ProbeReply, AdminError>;
    /// The current custom-platform list, read from config rather than the
    /// startup snapshot. The default is unavailable for embedded servers.
    fn custom_providers(&self) -> Result<CustomProvidersReply, AdminError> {
        Err(AdminError::unavailable(
            "this server cannot list custom providers",
        ))
    }
    /// Create or update one custom platform. The id is immutable; a caller that
    /// wants a different id must create a new platform and delete the old one.
    fn save_custom_provider(
        &self,
        request: CustomProviderRequest,
    ) -> Result<CustomProvidersReply, AdminError> {
        let _ = request;
        Err(AdminError::unavailable(
            "this server cannot edit custom providers",
        ))
    }
    /// Delete one custom platform and its stored credential when it is not the
    /// running line.
    fn delete_custom_provider(&self, id: &str) -> Result<CustomProvidersReply, AdminError> {
        let _ = id;
        Err(AdminError::unavailable(
            "this server cannot delete custom providers",
        ))
    }
    /// Ask the selected line for its live model catalogue. The implementation
    /// must not cache a stale table or fill missing metadata with guesses.
    fn catalog(&self, request: CatalogRequest) -> Result<CatalogReply, AdminError>;
    /// Ask a form's current address/protocol/key for its catalogue without
    /// saving the platform or the credential. Used by the add/edit panel before
    /// "save". The default is unavailable for embedded servers.
    fn catalog_draft(&self, request: DraftCatalogRequest) -> Result<CatalogReply, AdminError> {
        let _ = request;
        Err(AdminError::unavailable(
            "this server cannot discover models from an unsaved platform",
        ))
    }
    /// Save generation defaults for one model. This is a file write, never a
    /// live mutation of the running client.
    fn write_defaults(&self, request: DefaultsRequest) -> Result<DefaultsReply, AdminError>;
    /// Switch the model the running process asks for from the next turn on. The
    /// implementation writes `config.json` and updates the runner's shared model
    /// state; it must not claim a change when the write failed.
    fn select_model(&self, model: &str) -> Result<ModelSwitchReply, AdminError> {
        let _ = model;
        Err(AdminError::unavailable(
            "this server cannot switch the running model",
        ))
    }
    /// Change the reasoning level the running process asks for from the next
    /// turn on. Like [`Self::select_model`], it must only claim success after
    /// the write committed.
    fn select_effort(&self, request: EffortRequest) -> Result<EffortReply, AdminError> {
        let _ = request;
        Err(AdminError::unavailable(
            "this server cannot change the reasoning level",
        ))
    }
    /// The level the next turn will ask for. `None` means this process does not
    /// track one, and the startup report's saved value stands.
    fn live_effort(&self) -> Option<String> {
        None
    }
    /// Report the model the runner reads on the next turn. The default is an
    /// unavailable answer rather than an echo of the startup snapshot: a caller
    /// must not mistake a stale report for a live id.
    fn current_model(&self) -> Result<CurrentModelReply, AdminError> {
        Err(AdminError::unavailable(
            "this server cannot report the running model",
        ))
    }
}

/// A shared handle stored on the server options. `None` is a server embedded
/// without a CLI; the write routes answer 501 instead of pretending to write.
pub type AdminHandle = Arc<dyn Admin>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_report_names_the_snapshot_and_does_not_claim_a_line() {
        let json = serde_json::to_string(&Report::default()).expect("encode");
        for key in [
            "available",
            "provider",
            "label",
            "model",
            "api",
            "endpoint",
            "auth",
            "credential",
            "contextWindowTokens",
            "maxOutputTokens",
            "defaults",
            "fallback",
            "lines",
            "note",
        ] {
            assert!(
                json.contains(&format!("\"{key}\"")),
                "missing {key}: {json}"
            );
        }
    }

    #[test]
    fn a_line_marks_itself_active_without_carrying_a_key() {
        let line = Line {
            id: "anthropic".into(),
            label: "Claude subscription".into(),
            api: "anthropic".into(),
            endpoint: "api.anthropic.com".into(),
            auth: "oauth".into(),
            active: true,
            accounts: Vec::new(),
            ..Line::default()
        };
        let json = serde_json::to_string(&line).expect("encode");
        assert!(json.contains("\"active\":true"));
        assert!(!json.contains("token"));
        assert!(!json.contains("secret"));
    }
}
