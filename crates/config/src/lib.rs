//! config file, home directory, defaults.
//!
//! Layer L0. The shape here is the on-disk contract: a Go build wrote these
//! files, and a newer config must still load in an older binary. That is why
//! unknown members are ignored rather than rejected — refusing a file with one
//! extra key would break forward compatibility for no safety gain.
//!
//! MCP entries are the one deliberate exception to "validate everything": a
//! typo in one server drops that server, not the harness. [`Config::warnings`]
//! reports what was dropped and [`Config::usable_mcp_servers`] returns exactly
//! the rest, so the two lists can never disagree.

#![forbid(unsafe_code)]
#![forbid(unsafe_op_in_unsafe_fn)]

use std::env;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use h_agent_core::{Error, ErrorKind, Result};
use serde::{Deserialize, Serialize};

pub mod mcp_log;
pub mod mcp_presets;
pub mod subscription;

pub use mcp_presets::{mcp_preset, McpPreset, McpPresetAccess, MCP_PRESETS};

pub use mcp_log::{
    append_mcp_connection_log, mcp_connection_log_path, read_mcp_connection_log,
    MCPConnectionLogEntry, MCP_CONNECTION_LOG_LIMIT,
};

/// Sandbox modes, ordered from most to least restrictive.
pub const SANDBOX_READ_ONLY: &str = "read-only";
/// The default: writes are confined to the workspace.
pub const SANDBOX_WORKSPACE_WRITE: &str = "workspace-write";
/// No containment at all; the operator asked for it out loud.
pub const SANDBOX_FULL_ACCESS: &str = "full-access";

/// Durability policies for the session log, as `store.fsync` spells them.
///
/// `turn` groups flushes and forces one at every turn boundary; `every` pays a
/// device flush per record. Neither changes what a reader sees after a clean
/// exit — only how much of an *unfinished* turn a power cut can take.
pub const FSYNC_TURN: &str = "turn";
/// One flush per record. For hosts where power loss is routine.
pub const FSYNC_EVERY: &str = "every";

/// MCP transport names, spelled as the clients dial them.
pub const MCP_TRANSPORT_STDIO: &str = "stdio";
/// HTTP MCP transport.
pub const MCP_TRANSPORT_HTTP: &str = "http";

/// `cache.providers[].mode` names. They mirror `h_agent_llm::CacheMode`, which
/// this crate cannot import (L0 must not know the LLM crate).
pub const CACHE_MODE_AUTOMATIC: &str = "automatic";
/// The client marks the break points itself.
pub const CACHE_MODE_EXPLICIT: &str = "explicit";
/// Nothing was measured; the conservative answer.
pub const CACHE_MODE_UNKNOWN: &str = "unknown";

/// `cache.providers[].scope` names, mirroring `h_agent_llm::CacheScope`.
pub const CACHE_SCOPE_SHARED: &str = "shared";
/// One cache per credential: a second account over the same bytes misses.
pub const CACHE_SCOPE_ACCOUNT: &str = "account";
/// Nothing was measured.
pub const CACHE_SCOPE_UNKNOWN: &str = "unknown";

mod types;
pub use types::*;

fn set_if_empty(field: &mut String, value: &str) {
    if field.trim().is_empty() {
        *field = value.to_string();
    }
}

impl Config {
    /// The populated default configuration used when no file exists.
    ///
    /// The home directory is allowed to fail: `DataDir` then stays empty and
    /// [`Config::validate`] reports it, which is more useful than panicking in
    /// a constructor whose signature has no place to return the error.
    pub fn defaults() -> Self {
        let home = home_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let skills_root = Path::new(&home)
            .join("skills")
            .to_string_lossy()
            .into_owned();
        let workbenches_root = Path::new(&home)
            .join("workbenches")
            .to_string_lossy()
            .into_owned();
        Config {
            profile: "default".to_string(),
            model: String::new(),
            provider: String::new(),
            base_url: String::new(),
            custom_providers: Vec::new(),
            ca_file: None,
            data_dir: home,
            sandbox: SANDBOX_WORKSPACE_WRITE.to_string(),
            debug: false,
            mcp: MCPConfig::default(),
            skills: SkillsConfig {
                roots: vec![skills_root],
                workspace_roots: false,
            },
            lsp: LspConfig::default(),
            subagent: SubagentConfig::default(),
            sandbox_access: SandboxAccessConfig::default(),
            files: FilesConfig::default(),
            tools: ToolsConfig::default(),
            search: SearchConfig::default(),
            memory: MemoryConfig::default(),
            session: SessionConfig::default(),
            plugins: PluginsConfig::default(),
            experts: ExpertsConfig::default(),
            workbench: WorkbenchConfig {
                roots: vec![workbenches_root],
            },
            team: TeamConfig::default(),
            web: WebConfig::default(),
            store: StoreConfig::default(),
            cache: CacheConfig::default(),
            verify: VerifyConfig::default(),
            context: ContextConfig::default(),
            model_defaults: Vec::new(),
            oauth: OAuthConfig::default(),
            fallback: Vec::new(),
            ptc: PtcConfig::default(),
        }
    }

    /// The custom platform with this exact id, if the operator defined one.
    pub fn custom_provider(&self, id: &str) -> Option<&CustomProviderConfig> {
        let id = id.trim();
        if id.is_empty() {
            return None;
        }
        self.custom_providers
            .iter()
            .find(|provider| provider.id == id)
    }

    /// The wire dialect a custom platform speaks, in `config.provider` spelling.
    pub fn custom_provider_api(&self, id: &str) -> Option<&str> {
        self.custom_provider(id)
            .map(|provider| provider.api.trim())
            .filter(|api| !api.is_empty())
    }

    /// The defaults row for one exact model id, if the operator saved one.
    ///
    /// Matching is exact after trimming, never a prefix: `gpt-4` and `gpt-4o`
    /// must not share a temperature just because one name starts with the other.
    pub fn model_defaults_for(&self, model: &str) -> Option<&ModelDefaultConfig> {
        let model = model.trim();
        if model.is_empty() {
            return None;
        }
        self.model_defaults
            .iter()
            .find(|row| row.model.trim() == model)
    }

    /// Insert or replace one model's defaults, keeping every other row.
    pub fn set_model_default(&mut self, defaults: ModelDefaultConfig) {
        let model = defaults.model.trim().to_string();
        self.model_defaults.retain(|row| row.model.trim() != model);
        if !defaults.is_empty() {
            self.model_defaults
                .push(ModelDefaultConfig { model, ..defaults });
        }
    }

    /// The output budget a request for `model` should carry. Zero means "leave
    /// it to the provider", and a per-model value wins over the legacy
    /// `[context]` value.
    pub fn max_output_tokens_for(&self, model: &str) -> i64 {
        self.model_defaults_for(model)
            .map(|row| row.max_output_tokens)
            .filter(|tokens| *tokens > 0)
            .unwrap_or(self.context.max_output_tokens)
    }

    /// Read `path`, falling back to defaults when the file is absent.
    ///
    /// A missing file is not an error: first-run must work without asking the
    /// operator to create one. Every other read or parse failure is an error,
    /// because silently ignoring a corrupt file hides the operator's mistake.
    pub fn load(path: &Path) -> Result<Config> {
        let mut config = Config::defaults();
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(config),
            Err(err) => {
                return Err(Error::new(
                    ErrorKind::Io,
                    format!("config: read {}: {err}", path.display()),
                )
                .with_source(err))
            }
        };
        // Go's `json.Unmarshal("null", &cfg)` leaves the populated struct
        // untouched. A file containing `null` is still a legal (if pointless)
        // config document, so keep the defaults instead of failing the load.
        if text.trim() == "null" {
            return Ok(config);
        }
        let raw: RawConfig = serde_json::from_str(&text).map_err(|err| {
            Error::new(
                ErrorKind::Json,
                format!("config: parse {}: {err}", path.display()),
            )
            .with_source(err)
        })?;
        config.apply_raw(raw);
        if config.data_dir.is_empty() {
            config.data_dir = Config::defaults().data_dir;
        }
        Ok(config)
    }

    /// Overlay only the members the file actually contained.
    ///
    /// Go's `json.Unmarshal` into a pre-populated struct keeps a default when
    /// the member is absent (`{"skills":{}}` keeps the default roots). Serde's
    /// `#[serde(default)]` cannot express "keep the caller's value", so the
    /// raw form makes presence explicit and the helpers below apply it field
    /// by field.
    fn apply_raw(&mut self, raw: RawConfig) {
        self.apply_connection(
            raw.profile,
            raw.model,
            raw.provider,
            raw.base_url,
            raw.custom_providers,
            raw.ca_file,
        );
        self.apply_paths(raw.data_dir, raw.sandbox, raw.debug, raw.files);
        self.apply_capabilities(raw.mcp, raw.skills, raw.lsp);
        self.apply_subagent(raw.subagent, raw.sandbox_access);
        self.apply_content(
            raw.search,
            raw.memory,
            raw.plugins,
            raw.experts,
            raw.workbench,
            raw.team,
        );
        self.apply_web_store(raw.web, raw.store);
        if let Some(tools) = raw.tools {
            self.tools = tools;
        }
        self.apply_runtime(
            raw.cache,
            raw.verify,
            raw.context,
            raw.model_defaults,
            raw.oauth,
            raw.fallback,
            raw.session,
            raw.ptc,
        );
    }

    fn apply_connection(
        &mut self,
        profile: Option<String>,
        model: Option<String>,
        provider: Option<String>,
        base_url: Option<String>,
        custom_providers: Option<Vec<CustomProviderConfig>>,
        ca_file: Option<String>,
    ) {
        if let Some(v) = profile {
            self.profile = v;
        }
        if let Some(v) = model {
            self.model = v;
        }
        if let Some(v) = provider {
            self.provider = v;
        }
        if let Some(v) = base_url {
            self.base_url = v;
        }
        if let Some(v) = custom_providers {
            self.custom_providers = v;
        }
        if let Some(v) = ca_file {
            self.ca_file = Some(v);
        }
    }

    fn apply_paths(
        &mut self,
        data_dir: Option<String>,
        sandbox: Option<String>,
        debug: Option<bool>,
        files: Option<RawFilesConfig>,
    ) {
        if let Some(v) = data_dir {
            self.data_dir = v;
        }
        if let Some(v) = sandbox {
            self.sandbox = v;
        }
        if let Some(v) = debug {
            self.debug = v;
        }
        if let Some(v) = files {
            if let Some(on) = v.read_before_write {
                self.files.read_before_write = on;
            }
        }
    }

    fn apply_capabilities(
        &mut self,
        mcp: Option<RawMCPConfig>,
        skills: Option<RawSkillsConfig>,
        lsp: Option<RawLspConfig>,
    ) {
        if let Some(v) = mcp {
            if let Some(servers) = v.servers {
                self.mcp.servers = servers;
            }
        }
        if let Some(v) = skills {
            if let Some(roots) = v.roots {
                self.skills.roots = roots;
            }
            if let Some(on) = v.workspace_roots {
                self.skills.workspace_roots = on;
            }
        }
        if let Some(v) = lsp {
            if let Some(servers) = v.servers {
                self.lsp.servers = servers;
            }
        }
    }

    fn apply_subagent(
        &mut self,
        subagent: Option<RawSubagentConfig>,
        access: Option<RawSandboxAccessConfig>,
    ) {
        if let Some(v) = subagent {
            if let Some(max_depth) = v.max_depth {
                self.subagent.max_depth = max_depth;
            }
            if let Some(max_active) = v.max_active {
                self.subagent.max_active = max_active;
            }
            if let Some(providers) = v.providers {
                self.subagent.providers = providers;
            }
            if let Some(backend) = v.backend {
                self.subagent.backend = backend;
            }
        }
        if let Some(v) = access {
            if v.read.is_some() {
                self.sandbox_access.read = v.read;
            }
            if v.write.is_some() {
                self.sandbox_access.write = v.write;
            }
            if v.network.is_some() {
                self.sandbox_access.network = v.network;
            }
            if v.memory_max_mb.is_some() {
                self.sandbox_access.memory_max_mb = v.memory_max_mb;
            }
            if v.pids_max.is_some() {
                self.sandbox_access.pids_max = v.pids_max;
            }
            if v.cpu_max.is_some() {
                self.sandbox_access.cpu_max = v.cpu_max;
            }
            if v.net_allowlist.is_some() {
                self.sandbox_access.net_allowlist = v.net_allowlist;
            }
        }
    }

    fn apply_content(
        &mut self,
        search: Option<SearchConfig>,
        memory: Option<MemoryConfig>,
        plugins: Option<RawPluginsConfig>,
        experts: Option<RawExpertsConfig>,
        workbench: Option<RawWorkbenchConfig>,
        team: Option<RawTeamConfig>,
    ) {
        if let Some(mut search) = search {
            // An explicitly present but empty `"search": {}` means "use the
            // built-in provider"; an absent section still means "no search
            // tool". Writing the section is the operator's opt-in to queries
            // leaving the machine, so the default is not silent.
            if search.provider.trim().is_empty() && search.endpoint.trim().is_empty() {
                search.provider = "duckduckgo".to_string();
            }
            self.search = search;
        }
        if let Some(v) = memory {
            self.memory = v;
        }
        if let Some(v) = plugins {
            if let Some(enabled) = v.enabled {
                self.plugins.enabled = enabled;
            }
            if let Some(dir) = v.dir {
                self.plugins.dir = dir;
            }
        }
        if let Some(v) = experts {
            if let Some(roots) = v.roots {
                self.experts.roots = roots;
            }
        }
        if let Some(v) = workbench {
            if let Some(roots) = v.roots {
                self.workbench.roots = roots;
            }
        }
        if let Some(v) = team {
            if let Some(max_parallel) = v.max_parallel {
                self.team.max_parallel = max_parallel;
            }
        }
    }

    fn apply_web_store(&mut self, web: Option<RawWebConfig>, store: Option<RawStoreConfig>) {
        if let Some(v) = web {
            if let Some(max) = v.max_resident_sessions {
                self.web.max_resident_sessions = max;
            }
            if let Some(idle) = v.resident_idle_secs {
                self.web.resident_idle_secs = idle;
            }
            if let Some(auto_resume) = v.auto_resume {
                self.web.auto_resume = auto_resume;
            }
            if let Some(settle) = v.auto_resume_settle_secs {
                self.web.auto_resume_settle_secs = settle;
            }
        }
        if let Some(v) = store {
            if let Some(fsync) = v.fsync {
                self.store.fsync = fsync;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_runtime(
        &mut self,
        cache: Option<CacheConfig>,
        verify: Option<VerifyConfig>,
        context: Option<ContextConfig>,
        model_defaults: Option<Vec<ModelDefaultConfig>>,
        oauth: Option<OAuthConfig>,
        fallback: Option<Vec<FallbackRouteConfig>>,
        session: Option<SessionConfig>,
        ptc: Option<PtcConfig>,
    ) {
        if let Some(v) = cache {
            self.cache = v;
        }
        if let Some(v) = verify {
            self.verify = v;
        }
        if let Some(v) = context {
            self.context = v;
        }
        if let Some(v) = model_defaults {
            self.model_defaults = v;
        }
        if let Some(v) = oauth {
            self.oauth = v;
        }
        if let Some(v) = fallback {
            self.fallback = v;
        }
        if let Some(v) = session {
            self.session = v;
        }
        if let Some(v) = ptc {
            self.ptc = v;
        }
    }

    /// Check the values other packages assume are sound.
    ///
    /// MCP problems are returned as [`MCPConfigError`] rather than a generic
    /// [`Error`]: `Loader` never rejects a broken server entry, and a runtime
    /// caller can match the type, warn, and keep going with
    /// [`Config::usable_mcp_servers`]. A bad sandbox mode or negative depth is
    /// still an ordinary validation failure and must stop the start.
    pub fn validate(&self) -> Result<()> {
        self.validate_basics()?;
        self.validate_formats()?;
        let custom_ids = self.validate_custom_providers()?;
        self.validate_provider(&custom_ids)?;
        self.validate_fallback()?;
        self.validate_search_and_oauth(&custom_ids)?;
        self.validate_subagent()?;
        self.validate_tool_limits()?;
        self.validate_model_defaults()?;
        self.validate_context_window()?;
        self.validate_mcp()?;
        self.validate_cache()?;
        Ok(())
    }

    fn validate_basics(&self) -> Result<()> {
        match self.sandbox.as_str() {
            SANDBOX_READ_ONLY | SANDBOX_WORKSPACE_WRITE | SANDBOX_FULL_ACCESS => {}
            "" => {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    "config: sandbox mode is empty (want read-only|workspace-write|full-access)",
                ))
            }
            other => {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!(
                        "config: invalid sandbox mode {other:?} (want read-only|workspace-write|full-access)"
                    ),
                ))
            }
        }
        if self.data_dir.is_empty() {
            return Err(Error::new(ErrorKind::Invalid, "config: dataDir is empty"));
        }
        if self
            .sandbox_access
            .net_allowlist
            .as_ref()
            .is_some_and(|hosts| !hosts.is_empty())
            && !self.sandbox_allow_net()
        {
            // A host allowlist without the network switch is contradictory: the
            // sandbox would be built with `allow_net = false`, and every listed
            // host would be dead on arrival. Refuse the file instead of letting
            // the first command discover it.
            return Err(Error::new(
                ErrorKind::Invalid,
                "config: sandboxAccess.netAllowlist requires sandboxAccess.network: true",
            ));
        }
        Ok(())
    }

    fn validate_formats(&self) -> Result<()> {
        match self.store.fsync.as_str() {
            FSYNC_TURN | FSYNC_EVERY => {}
            "" => {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    "config: store.fsync is empty (want turn|every)",
                ))
            }
            other => {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!("config: invalid store.fsync {other:?} (want turn|every)"),
                ))
            }
        }
        match self.verify.only.trim().to_ascii_lowercase().as_str() {
            "" | "all" | "test" | "lint" | "build" => {}
            other => {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!("config: invalid verify.only {other:?} (want all|test|lint|build)"),
                ))
            }
        }
        let embedding = &self.memory.embedding;
        if embedding.endpoint.trim().is_empty() != embedding.model.trim().is_empty() {
            return Err(Error::new(
                ErrorKind::Invalid,
                "config: memory.embedding needs both endpoint and model, or neither",
            ));
        }
        Ok(())
    }

    fn validate_custom_providers(&self) -> Result<std::collections::BTreeSet<String>> {
        let mut custom_ids = std::collections::BTreeSet::new();
        for (index, custom) in self.custom_providers.iter().enumerate() {
            self.validate_custom_provider(index, custom, &mut custom_ids)?;
        }
        Ok(custom_ids)
    }

    fn validate_custom_provider(
        &self,
        index: usize,
        custom: &CustomProviderConfig,
        custom_ids: &mut std::collections::BTreeSet<String>,
    ) -> Result<()> {
        Self::validate_custom_provider_identity(index, custom, custom_ids)?;
        Self::validate_custom_provider_endpoint(index, custom)?;
        if custom.models.is_empty() {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!("config: customProviders[{index}] needs at least one model"),
            ));
        }
        let mut model_ids = std::collections::BTreeSet::new();
        for (model_index, model) in custom.models.iter().enumerate() {
            Self::validate_custom_model(index, model_index, model, &mut model_ids)?;
        }
        Ok(())
    }

    fn validate_custom_provider_identity(
        index: usize,
        custom: &CustomProviderConfig,
        custom_ids: &mut std::collections::BTreeSet<String>,
    ) -> Result<()> {
        let id = custom.id.trim();
        let id_ok = !id.is_empty()
            && id.len() <= 64
            && id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
            && id
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
        if !id_ok {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!(
                    "config: customProviders[{index}].id must be 1..=64 lowercase ASCII letters, digits, '-' or '_'"
                ),
            ));
        }
        if custom.id != id {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!("config: customProviders[{index}].id cannot have surrounding spaces"),
            ));
        }
        if subscription::find(id).is_some()
            || matches!(
                id,
                "openai"
                    | "openai-compatible"
                    | "anthropic"
                    | "claude"
                    | "gemini"
                    | "google"
                    | "responses"
                    | "openai-responses"
                    | "codex"
                    | "openai-codex"
                    | "github-copilot"
                    | "copilot"
            )
        {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!("config: customProviders[{index}].id {id:?} collides with a built-in line"),
            ));
        }
        if !custom_ids.insert(id.to_string()) {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!("config: customProviders names {id:?} twice"),
            ));
        }
        Ok(())
    }

    fn validate_custom_provider_endpoint(
        index: usize,
        custom: &CustomProviderConfig,
    ) -> Result<()> {
        if custom.label.trim().is_empty() {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!("config: customProviders[{index}].label is empty"),
            ));
        }
        let api = custom.api.trim().to_ascii_lowercase();
        if !matches!(api.as_str(), "openai" | "responses" | "anthropic") {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!(
                    "config: customProviders[{index}].api {api:?} must be openai, responses or anthropic"
                ),
            ));
        }
        let url = custom.base_url.trim();
        if url.is_empty()
            || (!url.starts_with("https://")
                && !url.starts_with("http://127.0.0.1")
                && !url.starts_with("http://localhost"))
            || url.chars().any(char::is_control)
            || url.chars().any(char::is_whitespace)
        {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!(
                    "config: customProviders[{index}].baseUrl must be https (or loopback for a local test server)"
                ),
            ));
        }
        let auth = custom.auth.trim();
        if !matches!(auth, "" | "host" | "plugin") {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!(
                    "config: customProviders[{index}].auth {:?} must be empty, \"host\" or \"plugin\"",
                    custom.auth
                ),
            ));
        }
        if custom.auth != auth {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!("config: customProviders[{index}].auth cannot have surrounding spaces"),
            ));
        }
        let plugin = custom.plugin.trim();
        if custom.plugin != plugin || plugin.len() > 64 || plugin.chars().any(char::is_control) {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!("config: customProviders[{index}].plugin must be at most 64 bytes with no control characters or surrounding spaces"),
            ));
        }
        if auth == "plugin" {
            let plugin_name_ok = !plugin.is_empty()
                && plugin.len() <= 64
                && plugin.chars().all(|c| {
                    c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_' || c == '.'
                })
                && plugin
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
            if !plugin_name_ok {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!(
                        "config: customProviders[{index}].plugin {plugin:?} is not a valid plugin name"
                    ),
                ));
            }
            if !custom.api_key_env.trim().is_empty() {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!(
                        "config: customProviders[{index}] is plugin-managed and cannot also set apiKeyEnv"
                    ),
                ));
            }
        } else if !plugin.is_empty() {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!(
                    "config: customProviders[{index}].plugin is only valid when auth is \"plugin\""
                ),
            ));
        }
        if !custom.api_key_env.trim().is_empty()
            && !custom
                .api_key_env
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!(
                    "config: customProviders[{index}].apiKeyEnv {:?} is not an environment variable name",
                    custom.api_key_env
                ),
            ));
        }
        Ok(())
    }

    fn validate_custom_model(
        index: usize,
        model_index: usize,
        model: &CustomModelConfig,
        model_ids: &mut std::collections::BTreeSet<String>,
    ) -> Result<()> {
        let model_id = model.id.trim();
        if model_id.is_empty() {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!("config: customProviders[{index}].models[{model_index}].id is empty"),
            ));
        }
        if model.id != model_id {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!(
                    "config: customProviders[{index}].models[{model_index}].id cannot have surrounding spaces"
                ),
            ));
        }
        if !model_ids.insert(model_id.to_string()) {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!("config: customProviders[{index}] names model {model_id:?} twice"),
            ));
        }
        if model.name.chars().any(char::is_control) {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!(
                    "config: customProviders[{index}].models[{model_index}].name contains a control character"
                ),
            ));
        }
        Ok(())
    }

    fn validate_provider(&self, custom_ids: &std::collections::BTreeSet<String>) -> Result<()> {
        let provider = self.provider.trim().to_ascii_lowercase();
        let legacy_provider = matches!(
            provider.as_str(),
            "" | "openai"
                | "openai-compatible"
                | "anthropic"
                | "claude"
                | "gemini"
                | "google"
                | "responses"
                | "openai-responses"
                | "codex"
                | "openai-codex"
                | "github-copilot"
                | "copilot"
        );
        if !legacy_provider
            && subscription::find(&provider).is_none()
            && !custom_ids.contains(&provider)
        {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!(
                    "config: invalid provider {provider:?} (want openai|anthropic|gemini|responses|codex or a customProviders id)"
                ),
            ));
        }
        Ok(())
    }

    fn validate_fallback(&self) -> Result<()> {
        let mut fallback_names = std::collections::BTreeSet::new();
        for (index, route) in self.fallback.iter().enumerate() {
            let name = route.name.trim();
            if name.is_empty() {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!("config: fallback[{index}].name is empty"),
                ));
            }
            if !fallback_names.insert(name.to_ascii_lowercase()) {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!("config: fallback names {name:?} twice"),
                ));
            }
            let dialect = route.provider.trim().to_ascii_lowercase();
            let known = matches!(
                dialect.as_str(),
                "" | "openai"
                    | "openai-compatible"
                    | "anthropic"
                    | "claude"
                    | "gemini"
                    | "google"
                    | "responses"
                    | "openai-responses"
                    | "codex"
                    | "openai-codex"
            );
            if !known && subscription::find(&dialect).is_none() {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!(
                        "config: fallback[{index}].provider {dialect:?} is not a known dialect or subscription"
                    ),
                ));
            }
            let url = route.base_url.trim();
            if !url.is_empty()
                && !url.starts_with("https://")
                && !url.starts_with("http://127.0.0.1")
                && !url.starts_with("http://localhost")
            {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!(
                        "config: fallback[{index}].baseUrl {url:?} must be https (or loopback for a local test server)"
                    ),
                ));
            }
            if !route.api_key_env.trim().is_empty()
                && !route
                    .api_key_env
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_')
            {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!(
                        "config: fallback[{index}].apiKeyEnv {:?} is not an environment variable name",
                        route.api_key_env
                    ),
                ));
            }
        }
        Ok(())
    }

    fn validate_search_provider(provider: &str, endpoint: &str, path: &str) -> Result<()> {
        match provider.to_ascii_lowercase().as_str() {
            "" | "json" | "generic" | "duckduckgo" | "ddg" | "bing" => {}
            other => {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!(
                        "config: invalid {path}.provider {other:?} (want json|duckduckgo|bing)"
                    ),
                ))
            }
        }
        if matches!(provider.to_ascii_lowercase().as_str(), "json" | "generic")
            && endpoint.is_empty()
        {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!("config: {path}.provider is json but {path}.endpoint is empty"),
            ));
        }
        Ok(())
    }

    fn validate_search_and_oauth(
        &self,
        custom_ids: &std::collections::BTreeSet<String>,
    ) -> Result<()> {
        Self::validate_search_provider(
            self.search.provider.trim(),
            self.search.endpoint.trim(),
            "search",
        )?;
        const MAX_SEARCH_FALLBACKS: usize = 4;
        if self.search.fallbacks.len() > MAX_SEARCH_FALLBACKS {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!(
                    "config: search.fallbacks has {} entries (maximum is {MAX_SEARCH_FALLBACKS})",
                    self.search.fallbacks.len()
                ),
            ));
        }
        for (index, fallback) in self.search.fallbacks.iter().enumerate() {
            let path = format!("search.fallbacks[{index}]");
            let provider = fallback.provider.trim();
            let endpoint = fallback.endpoint.trim();
            if provider.is_empty() && endpoint.is_empty() {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!("config: {path}.provider is empty (want json|duckduckgo|bing)"),
                ));
            }
            Self::validate_search_provider(provider, endpoint, &path)?;
        }
        if self.oauth.is_configured() {
            validate_oauth(&self.oauth.resolved(), custom_ids)?;
        }
        Ok(())
    }

    fn validate_subagent(&self) -> Result<()> {
        if self.subagent.max_depth < 0 {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!(
                    "config: subagent.maxDepth {} is negative (0 disables the subagent tool)",
                    self.subagent.max_depth
                ),
            ));
        }
        if self.subagent.max_active < 0 {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!(
                    "config: subagent.maxActive {} is negative (0 means the subagent package default, one child at a time)",
                    self.subagent.max_active
                ),
            ));
        }
        // A provider entry that names nothing is a typo that would otherwise
        // read as "no backends configured" and silently run in-process.
        for provider in &self.subagent.providers {
            if !provider.is_complete() {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    "config: subagent.providers entries need both name and program",
                ));
            }
            if provider.timeout_secs < 0 {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!(
                        "config: subagent.providers[{}].timeoutSecs {} is negative",
                        provider.name, provider.timeout_secs
                    ),
                ));
            }
        }
        let mut seen = std::collections::BTreeSet::new();
        for provider in &self.subagent.providers {
            if !seen.insert(provider.name.clone()) {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!(
                        "config: subagent.providers names {} twice; which one ran a child would depend on order",
                        provider.name
                    ),
                ));
            }
        }
        // A default backend that is not registered would route every child to a
        // name nothing answers to. Refusing here means the operator finds out at
        // load time rather than the first delegation.
        if !self.subagent.backend.trim().is_empty() && !seen.contains(&self.subagent.backend) {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!(
                    "config: subagent.backend names {:?}, which is not in subagent.providers",
                    self.subagent.backend
                ),
            ));
        }
        Ok(())
    }

    fn validate_tool_limits(&self) -> Result<()> {
        if self.team.max_parallel < 0 {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!(
                    "config: team.maxParallel {} is negative (0 means the team tool is not registered)",
                    self.team.max_parallel
                ),
            ));
        }
        if self.context.max_output_tokens < 0 {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!(
                    "config: context.maxOutputTokens {} is negative (0 means the provider default)",
                    self.context.max_output_tokens
                ),
            ));
        }
        Ok(())
    }

    fn validate_model_defaults(&self) -> Result<()> {
        let mut default_models = std::collections::BTreeSet::new();
        for (index, row) in self.model_defaults.iter().enumerate() {
            let model = row.model.trim();
            if model.is_empty() {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!("config: modelDefaults[{index}].model is empty"),
                ));
            }
            if !default_models.insert(model.to_string()) {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!("config: modelDefaults names {model:?} twice"),
                ));
            }
            if let Some(temperature) = row.temperature {
                if !temperature.is_finite() || !(0.0..=2.0).contains(&temperature) {
                    return Err(Error::new(
                        ErrorKind::Invalid,
                        format!(
                            "config: modelDefaults[{index}].temperature {temperature} must be between 0 and 2"
                        ),
                    ));
                }
            }
            if let Some(top_p) = row.top_p {
                if !top_p.is_finite() || !(0.0..=1.0).contains(&top_p) {
                    return Err(Error::new(
                        ErrorKind::Invalid,
                        format!(
                            "config: modelDefaults[{index}].topP {top_p} must be between 0 and 1"
                        ),
                    ));
                }
            }
            if row.max_output_tokens < 0 {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!(
                        "config: modelDefaults[{index}].maxOutputTokens {} is negative (0 means the provider default)",
                        row.max_output_tokens
                    ),
                ));
            }
            if self.context.context_window_tokens > 0
                && row.max_output_tokens as u64 > self.context.context_window_tokens
            {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!(
                        "config: modelDefaults[{index}].maxOutputTokens {} is larger than contextWindowTokens {}",
                        row.max_output_tokens, self.context.context_window_tokens
                    ),
                ));
            }
            let effort = row.reasoning_effort.trim();
            if effort
                .chars()
                .any(|c| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
            {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!(
                        "config: modelDefaults[{index}].reasoningEffort {effort:?} is not a level id"
                    ),
                ));
            }
        }
        Ok(())
    }

    fn validate_context_window(&self) -> Result<()> {
        if self.context.image_tokens == 0 {
            return Err(Error::new(
                ErrorKind::Invalid,
                "config: context.imageTokens 0 would make every image free in the budget; set at least 1",
            ));
        }
        if self.context.context_window_tokens > 0 {
            let window = self.context.context_window_tokens;
            if self.context.reserve_output_tokens >= window {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!(
                        "config: context.reserveOutputTokens {} leaves no input room in a {} token window",
                        self.context.reserve_output_tokens, window
                    ),
                ));
            }
            if self.context.compact_at_tokens >= window {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!(
                        "config: context.compactAtTokens {} must be below contextWindowTokens {}",
                        self.context.compact_at_tokens, window
                    ),
                ));
            }
            if self.context.max_output_tokens as u64 > window {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!(
                        "config: context.maxOutputTokens {} is larger than contextWindowTokens {}",
                        self.context.max_output_tokens, window
                    ),
                ));
            }
        }
        Ok(())
    }

    fn validate_mcp(&self) -> Result<()> {
        let problems = self.mcp_warnings();
        if !problems.is_empty() {
            let message = format!("config: {}", problems.join("; "));
            return Err(
                Error::new(ErrorKind::Invalid, message).with_source(MCPConfigError { problems })
            );
        }
        Ok(())
    }

    fn validate_cache(&self) -> Result<()> {
        // A declaration is a promise about someone else's cache behaviour, so a
        // typo in it must fail here rather than silently fall back to "unknown"
        // and disable the very gate it was meant to open.
        for (i, decl) in self.cache.providers.iter().enumerate() {
            if decl.host.trim().is_empty() {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!("config: cache.providers[{i}].host is empty"),
                ));
            }
            match decl.mode.as_str() {
                CACHE_MODE_AUTOMATIC | CACHE_MODE_EXPLICIT | CACHE_MODE_UNKNOWN => {}
                other => {
                    return Err(Error::new(
                        ErrorKind::Invalid,
                        format!(
                            "config: cache.providers[{i}].mode {other:?} is not one of automatic|explicit|unknown"
                        ),
                    ))
                }
            }
            match decl.scope.as_str() {
                CACHE_SCOPE_SHARED | CACHE_SCOPE_ACCOUNT | CACHE_SCOPE_UNKNOWN => {}
                other => {
                    return Err(Error::new(
                        ErrorKind::Invalid,
                        format!(
                            "config: cache.providers[{i}].scope {other:?} is not one of shared|account|unknown"
                        ),
                    ))
                }
            }
            // Two declarations for one host would make the winner depend on file
            // order; the operator meant one of them.
            for earlier in &self.cache.providers[..i] {
                if earlier.host.eq_ignore_ascii_case(&decl.host) {
                    return Err(Error::new(
                        ErrorKind::Invalid,
                        format!("config: cache.providers declares {:?} twice", decl.host),
                    ));
                }
            }
        }
        if self.cache.prune.enabled && self.cache.prune.max_output_bytes == 0 {
            return Err(Error::new(
                ErrorKind::Invalid,
                "config: cache.prune.maxOutputBytes is 0 (want a positive byte cap)",
            ));
        }
        Ok(())
    }

    /// The MCP entries that cannot be dialled, in declaration order.
    ///
    /// This is the "warning" half of validation: names are unique, a transport
    /// is either stated or inferable, and each effective transport has the
    /// field it needs.
    pub fn mcp_warnings(&self) -> Vec<String> {
        self.mcp_problems()
            .into_iter()
            .map(|(_, reason)| reason)
            .collect()
    }

    /// The LSP entries that cannot be used, in declaration order. A duplicate
    /// name is ambiguous; an empty command or extension list names nothing a
    /// manager could start or select.
    pub fn lsp_warnings(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for (index, server) in self.lsp.servers.iter().enumerate() {
            if !seen.insert(server.name.clone()) {
                warnings.push(format!(
                    "lsp.servers[{index}] repeats the name {:?}; the first one wins",
                    server.name
                ));
            }
            if server.name.trim().is_empty() {
                warnings.push(format!("lsp.servers[{index}] has an empty name"));
            }
            if server.command.trim().is_empty() {
                warnings.push(format!("lsp.servers[{index}] has an empty command"));
            } else if !program_exists(&server.command) {
                warnings.push(format!(
                    "lsp.servers[{index}] ({}) command {:?} was not found; that server is disabled",
                    server.name, server.command
                ));
            }
            if server.extensions.is_empty() {
                warnings.push(format!(
                    "lsp.servers[{index}] ({}) has no extensions; no file can select it",
                    server.name
                ));
            }
            if server.timeout_ms < 0 {
                warnings.push(format!(
                    "lsp.servers[{index}] ({}) has a negative timeoutMs",
                    server.name
                ));
            }
        }
        warnings
    }

    /// Entries a tool manager can actually start. Structurally complete, a
    /// program this machine can find, and the first declaration of each name.
    pub fn usable_lsp_servers(&self) -> Vec<&LspServerConfig> {
        let mut seen = std::collections::BTreeSet::new();
        self.lsp
            .servers
            .iter()
            .filter(|server| {
                server.is_complete()
                    && program_exists(&server.command)
                    && seen.insert(server.name.clone())
            })
            .collect()
    }

    /// Alias kept short for callers that treat every config warning the same.
    pub fn warnings(&self) -> Vec<String> {
        let mut warnings = self.mcp_warnings();
        warnings.extend(self.lsp_warnings());
        warnings
    }

    /// Entries that can be dialled, in declaration order. Exactly the entries
    /// [`Config::mcp_warnings`] does not name; a repeated name keeps its first
    /// definition.
    pub fn usable_mcp_servers(&self) -> Vec<MCPServerConfig> {
        let bad: Vec<usize> = self
            .mcp_problems()
            .into_iter()
            .map(|(index, _)| index)
            .collect();
        self.mcp
            .servers
            .iter()
            .enumerate()
            .filter(|(index, _)| !bad.contains(index))
            .map(|(_, server)| server.clone())
            .filter(|server| !server.disabled)
            .collect()
    }

    /// Configured skill roots with a leading `~` expanded against the user
    /// home. `~user` is left alone: guessing another account's home is worse
    /// than reporting a missing root.
    ///
    /// `<dataDir>/market/bundles` is appended when it exists: a skill bundle
    /// installed with `h-agent market install` lands in
    /// `<dataDir>/market/bundles/<name>/SKILL.md`, the same `root/*/SKILL.md`
    /// shape a skill root already has. It joins only once it exists, because a
    /// missing root would otherwise be reported by the scanner as "does not
    /// exist (yet)" on every turn for a machine that installed nothing.
    pub fn skill_roots(&self) -> Vec<String> {
        let mut roots = expanded_roots(&self.skills.roots);
        let bundles = Path::new(&self.data_dir).join("market").join("bundles");
        if bundles.is_dir() {
            roots.push(bundles.to_string_lossy().into_owned());
        }
        roots
    }

    /// The skill roots for one turn: the configured ones, then — only when
    /// [`SkillsConfig::workspace_roots`] is on — the workspace's own directories
    /// that actually exist.
    ///
    /// Workspace roots come last because the configured ones are the operator's
    /// explicit set; a repository cannot shadow a skill it does not own just by
    /// being opened. A directory that is not there is not returned at all: the
    /// scanner would report it as "does not exist (yet)", which is a note nobody
    /// needs twice per turn for a repository that simply has no skills.
    pub fn skill_roots_for(&self, workspace: &std::path::Path) -> Vec<String> {
        let mut roots = self.skill_roots();
        if !self.skills.workspace_roots || workspace.as_os_str().is_empty() {
            return roots;
        }
        for name in WORKSPACE_SKILL_ROOTS {
            let candidate = workspace.join(name);
            if candidate.is_dir() {
                roots.push(candidate.to_string_lossy().into_owned());
            }
        }
        roots
    }

    /// Where plugins live: `plugins.dir` when set, else `<dataDir>/plugins`.
    ///
    /// A relative `dir` is resolved against nothing — it is returned as written,
    /// because turning it into an absolute path here would make the value depend
    /// on the process's working directory, and a plugin root that moves when you
    /// `cd` is a plugin root that loads different code in different terminals.
    pub fn plugin_root(&self) -> String {
        if !self.plugins.dir.trim().is_empty() {
            return expand_tilde(self.plugins.dir.trim());
        }
        Path::new(&self.data_dir)
            .join("plugins")
            .to_string_lossy()
            .into_owned()
    }

    /// Configured expert roots with a leading `~` expanded, same rule as
    /// [`Config::skill_roots`].
    pub fn expert_roots(&self) -> Vec<String> {
        expanded_roots(&self.experts.roots)
    }

    /// Configured workbench roots with a leading `~` expanded, same rule as
    /// [`Config::expert_roots`].
    pub fn workbench_roots(&self) -> Vec<String> {
        expanded_roots(&self.workbench.roots)
    }

    /// Whether a sandboxed child may use the network.
    ///
    /// The absent-and-explicit-false distinction lives in the file so a future
    /// default can tell "the operator wrote false" from "the operator wrote
    /// nothing"; every reader wants the effective answer, which is this method.
    /// The default is `false`, matching the sandbox's own `allow_net` default:
    /// a containment switch nobody asked for must not be the permissive one.
    pub fn sandbox_allow_net(&self) -> bool {
        self.sandbox_access.network.unwrap_or(false)
    }

    /// Create the data directory and prove it is writable with a probe file.
    ///
    /// The probe is removed in every success path; a leftover `.write-probe`
    /// is evidence the process died between write and remove.
    pub fn ensure_data_dir(&self) -> Result<()> {
        let dir = Path::new(&self.data_dir);
        fs::create_dir_all(dir).map_err(|err| {
            Error::new(
                ErrorKind::Io,
                format!("config: create data dir {}: {err}", dir.display()),
            )
            .with_source(err)
        })?;
        let probe = dir.join(".write-probe");
        fs::write(&probe, b"ok").map_err(|err| {
            Error::new(
                ErrorKind::Io,
                format!("config: data dir {} is not writable: {err}", dir.display()),
            )
            .with_source(err)
        })?;
        fs::remove_file(&probe).map_err(|err| {
            Error::new(
                ErrorKind::Io,
                format!("config: remove probe {}: {err}", probe.display()),
            )
            .with_source(err)
        })?;
        Ok(())
    }

    fn mcp_problems(&self) -> Vec<(usize, String)> {
        let mut seen: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
        let mut problems = Vec::new();
        for (index, server) in self.mcp.servers.iter().enumerate() {
            if server.disabled {
                continue;
            }
            if let Some(problem) = Self::mcp_identity_problem(index, server, &mut seen) {
                problems.push((index, problem));
                continue;
            }
            let at = format!("mcp.servers[{index}] ({:?})", server.name);
            if let Some(problem) = Self::mcp_connection_problem(server, &at) {
                problems.push((index, problem));
                continue;
            }
            if server.timeout_ms < 0 {
                problems.push((
                    index,
                    format!("{at}: timeoutMs {} is negative", server.timeout_ms),
                ));
            }
            if let Some(problem) = Self::mcp_tool_access_problem(server, &at) {
                problems.push((index, problem));
                continue;
            }
            if server.oauth.is_some() && server.effective_transport() != MCP_TRANSPORT_HTTP {
                problems.push((
                    index,
                    format!("{at}: \"oauth\" is only supported for transport \"http\""),
                ));
                continue;
            }
            if let Some(oauth) = &server.oauth {
                problems.extend(
                    Self::mcp_oauth_problems(oauth, &at)
                        .into_iter()
                        .map(|problem| (index, problem)),
                );
            }
        }
        problems
    }

    /// Allow/deny names are matched verbatim against `tools/list`, so empty,
    /// duplicated or contradictory entries are configuration mistakes rather
    /// than something to silently trim.
    fn mcp_tool_access_problem(server: &MCPServerConfig, at: &str) -> Option<String> {
        let mut seen = std::collections::HashSet::new();
        for (field, tools) in [
            ("allowedTools", &server.allowed_tools),
            ("deniedTools", &server.denied_tools),
            ("readTools", &server.read_tools),
        ] {
            for tool in tools {
                let name = tool.trim();
                if name.is_empty() {
                    return Some(format!("{at}: {field} contains an empty tool name"));
                }
                if name != tool {
                    return Some(format!(
                        "{at}: {field} entry {tool:?} has leading or trailing whitespace"
                    ));
                }
                if !seen.insert((field, name)) {
                    return Some(format!("{at}: {field} contains duplicate tool {name:?}"));
                }
            }
        }
        for tool in &server.denied_tools {
            if server.allowed_tools.iter().any(|allowed| allowed == tool) {
                return Some(format!(
                    "{at}: tool {tool:?} is listed in both allowedTools and deniedTools"
                ));
            }
            if server.read_tools.iter().any(|read| read == tool) {
                return Some(format!(
                    "{at}: tool {tool:?} is listed in both readTools and deniedTools"
                ));
            }
        }
        // A read tool outside `allowedTools` is not an error: narrowing the
        // exposure list simply hides it, and its read classification no longer
        // matters until the tool is exposed again.
        None
    }

    fn mcp_identity_problem<'a>(
        index: usize,
        server: &'a MCPServerConfig,
        seen: &mut std::collections::HashMap<&'a str, usize>,
    ) -> Option<String> {
        let name = server.name.trim();
        if name.is_empty() {
            return Some(format!(
                "mcp.servers[{index}]: name is empty (it is the middle segment of mcp__<server>__<tool>)"
            ));
        }
        if let Some(first) = seen.get(name) {
            return Some(format!(
                "mcp.servers[{index}] ({name:?}): duplicate server name (first declared at mcp.servers[{first}])"
            ));
        }
        seen.insert(name, index);
        None
    }

    fn mcp_connection_problem(server: &MCPServerConfig, at: &str) -> Option<String> {
        if server.command.is_empty() && server.url.trim().is_empty() {
            return Some(format!("{at}: needs \"command\" (stdio) or \"url\" (http)"));
        }
        if !server.transport.is_empty()
            && server.transport != MCP_TRANSPORT_STDIO
            && server.transport != MCP_TRANSPORT_HTTP
        {
            return Some(format!(
                "{at}: transport {:?} is not {:?} or {:?}",
                server.transport, MCP_TRANSPORT_STDIO, MCP_TRANSPORT_HTTP
            ));
        }
        match server.effective_transport() {
            MCP_TRANSPORT_STDIO if server.command.is_empty() => Some(format!(
                "{at}: transport \"stdio\" needs a non-empty \"command\""
            )),
            MCP_TRANSPORT_HTTP if server.url.trim().is_empty() => Some(format!(
                "{at}: transport \"http\" needs a non-empty \"url\""
            )),
            MCP_TRANSPORT_STDIO | MCP_TRANSPORT_HTTP => None,
            _ => Some(format!(
                "{at}: both \"command\" and \"url\" are set; add \"transport\" to choose"
            )),
        }
    }

    fn mcp_oauth_problems(oauth: &MCPOAuthConfig, at: &str) -> Vec<String> {
        let mut problems = Vec::new();
        for (field, url) in [
            ("authorizationUrl", oauth.authorization_url.as_str()),
            ("tokenUrl", oauth.token_url.as_str()),
            ("registrationUrl", oauth.registration_url.as_str()),
        ] {
            if !url.trim().is_empty() && !oauth_https_or_loopback(url) {
                problems.push(format!(
                    "{at}: oauth.{field} must be HTTPS (loopback HTTP is allowed for tests)"
                ));
            }
        }
        if !oauth.redirect_uri.trim().is_empty() && !is_loopback_url(&oauth.redirect_uri) {
            problems.push(format!(
                "{at}: oauth.redirectUri must be a loopback HTTP(S) URL"
            ));
        }
        for scope in &oauth.scopes {
            if scope.trim().is_empty() || scope.split_whitespace().count() != 1 {
                problems.push(format!(
                    "{at}: oauth.scopes entry {scope:?} is not one scope token"
                ));
            }
        }
        problems
    }
}

/// Validates the OAuth section only when the operator started filling it in.
///
/// The endpoint check is deliberately about transport, not reachability: a
/// token over plain HTTP would leak the refresh token, so only loopback may use
/// it (a local test server). A hosted provider must be HTTPS.
fn validate_oauth(
    oauth: &OAuthConfig,
    custom_ids: &std::collections::BTreeSet<String>,
) -> Result<()> {
    let preset = oauth.preset_name();
    let line = subscription::find(&preset);
    let custom_api_key = custom_ids.contains(&preset);
    validate_oauth_account(oauth, line, custom_api_key)?;
    validate_oauth_flow(oauth, line, &preset, custom_api_key)?;
    validate_oauth_urls(oauth)?;
    match oauth.token_style().as_str() {
        "" | "form" | "json" => {}
        other => {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!("config: oauth.tokenStyle {other:?} is unknown (want form|json)"),
            ))
        }
    }
    Ok(())
}

fn validate_oauth_account(
    oauth: &OAuthConfig,
    line: Option<&'static subscription::SubscriptionLine>,
    custom_api_key: bool,
) -> Result<()> {
    if !oauth.account.trim().is_empty() {
        if oauth.account != oauth.account.trim() {
            return Err(Error::new(
                ErrorKind::Invalid,
                "config: oauth.account cannot have leading or trailing spaces",
            ));
        }
        if !valid_account_name(&oauth.account) {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!(
                    "config: oauth.account {:?} must be 1..=32 ASCII letters, digits, '_' or '-'",
                    oauth.account
                ),
            ));
        }
        if !oauth.token_file.trim().is_empty() {
            return Err(Error::new(
                ErrorKind::Invalid,
                "config: oauth.account cannot be combined with oauth.tokenFile",
            ));
        }
        if line.is_none() && !custom_api_key {
            return Err(Error::new(
                ErrorKind::Invalid,
                "config: oauth.account requires a custom provider",
            ));
        }
    }
    Ok(())
}

fn validate_oauth_flow(
    oauth: &OAuthConfig,
    line: Option<&'static subscription::SubscriptionLine>,
    preset: &str,
    custom_api_key: bool,
) -> Result<()> {
    if line.is_none() && !preset.is_empty() && !custom_api_key {
        return Err(Error::new(
            ErrorKind::Invalid,
            format!(
                "config: oauth.preset {preset:?} is unknown (the built-in subscription catalogue is retired; use a customProviders id)"
            ),
        ));
    }
    let workbuddy = line.is_some_and(|line| line.auth == subscription::AuthKind::WorkBuddy);
    let api_key_preset =
        custom_api_key || line.is_some_and(subscription::SubscriptionLine::is_api_key);
    let glm_flow = preset.starts_with("glm-coding-plan") && !api_key_preset;
    if oauth.client_id.trim().is_empty()
        && preset != "openrouter"
        && !workbuddy
        && !api_key_preset
        && !glm_flow
    {
        return Err(Error::new(
            ErrorKind::Invalid,
            "config: oauth.clientId is empty while oauth endpoints are set",
        ));
    }
    if oauth.token_url.trim().is_empty() && !workbuddy && !api_key_preset && !glm_flow {
        return Err(Error::new(
            ErrorKind::Invalid,
            "config: oauth.tokenUrl is empty",
        ));
    }
    let custom_flow =
        oauth.device_authorization_url.trim().is_empty() && oauth.authorize_url.trim().is_empty();
    if custom_flow && preset != "openai-codex" && !workbuddy && !api_key_preset && !glm_flow {
        return Err(Error::new(
            ErrorKind::Invalid,
            "config: oauth needs deviceAuthorizationUrl (device flow) or authorizeUrl (code flow)",
        ));
    }
    if workbuddy || glm_flow {
        match oauth.region.trim().to_ascii_lowercase().as_str() {
            "" | "cn" | "intl" => {}
            other => {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!("config: oauth.region {other:?} is unknown (want cn|intl)"),
                ))
            }
        }
    }
    Ok(())
}

fn validate_oauth_urls(oauth: &OAuthConfig) -> Result<()> {
    for (name, url) in [
        ("tokenUrl", oauth.token_url.as_str()),
        (
            "deviceAuthorizationUrl",
            oauth.device_authorization_url.as_str(),
        ),
        ("authorizeUrl", oauth.authorize_url.as_str()),
        ("copilotTokenUrl", oauth.copilot_token_url.as_str()),
    ] {
        if !url.is_empty() && !oauth_https_or_loopback(url) {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!("config: oauth.{name} must be HTTPS (loopback HTTP is allowed for tests)"),
            ));
        }
    }
    if !oauth.redirect_uri.trim().is_empty() && !is_loopback_url(&oauth.redirect_uri) {
        return Err(Error::new(
            ErrorKind::Invalid,
            "config: oauth.redirectUri must be a loopback HTTP(S) URL",
        ));
    }
    Ok(())
}

fn oauth_https_or_loopback(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("https://") || is_loopback_url(&lower)
}

fn is_loopback_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("http://127.0.0.1:") || lower.starts_with("http://localhost:")
}

impl MCPServerConfig {
    /// Declared transport wins; otherwise infer from the fields that are set.
    /// Empty means neither form was declared, so the entry is unusable.
    pub fn effective_transport(&self) -> &str {
        if !self.transport.is_empty() {
            return &self.transport;
        }
        if !self.command.is_empty() && self.url.is_empty() {
            MCP_TRANSPORT_STDIO
        } else if !self.url.is_empty() && self.command.is_empty() {
            MCP_TRANSPORT_HTTP
        } else {
            ""
        }
    }

    /// Whether one remote tool name may be exposed by this entry. A non-empty
    /// allow list is an allow-list; the deny list always wins over it. Matching
    /// is against the server's own name, before any bridge prefix is added.
    pub fn allows_tool(&self, tool_name: &str) -> bool {
        let name = tool_name.trim();
        if self.denied_tools.iter().any(|denied| denied == name) {
            return false;
        }
        self.allowed_tools.is_empty() || self.allowed_tools.iter().any(|allowed| allowed == name)
    }

    /// Whether one remote tool is on this entry's declared read-only list.
    /// Only classified read tools may skip the MCP approval prompt; every other
    /// exposed tool (including writes and newly advertised unknown tools) asks.
    pub fn is_read_only_tool(&self, tool_name: &str) -> bool {
        let name = tool_name.trim();
        self.read_tools.iter().any(|read| read == name)
    }
}

/// Whether a language-server command can be executed as named.
///
/// A path is checked directly. A bare name is looked up in `PATH`, with the
/// Windows executable extensions from `PATHEXT` (or `.exe`/`.cmd`/`.bat` when
/// `PATHEXT` is absent). This is deliberately a file check, not a spawn: doctor
/// and wiring must not start a language server just to decide whether it exists.
fn program_exists(program: &str) -> bool {
    let program = program.trim();
    if program.is_empty() {
        return false;
    }
    let path = Path::new(program);
    if path.is_absolute() || program.contains('/') || program.contains('\\') {
        return path.is_file();
    }
    let Some(paths) = env::var_os("PATH") else {
        return false;
    };
    let extensions: Vec<String> = if cfg!(windows) {
        env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string())
            .split(';')
            .filter(|extension| !extension.is_empty())
            .map(|extension| extension.to_ascii_lowercase())
            .collect()
    } else {
        Vec::new()
    };
    for directory in env::split_paths(&paths) {
        let candidate = directory.join(program);
        if candidate.is_file() {
            return true;
        }
        if cfg!(windows) {
            for extension in &extensions {
                let candidate = directory.join(format!("{program}{extension}"));
                if candidate.is_file() {
                    return true;
                }
            }
        }
    }
    false
}

/// Package-level spelling of [`Config::load`], matching the Go `config.Load`.
pub fn load(path: &Path) -> Result<Config> {
    Config::load(path)
}

/// `$H_AGENT_HOME` when set, else `~/.h-agent`.
///
/// There is no fallback to the retired name: 0.2.0 is a rename, not a
/// compatibility layer. Existing local sessions are test data, not a migration
/// obligation.
pub fn home_dir() -> Result<PathBuf> {
    if let Some(value) = nonempty_var("H_AGENT_HOME") {
        return Ok(PathBuf::from(value));
    }
    match user_home_dir() {
        Some(home) => Ok(home.join(".h-agent")),
        None => Err(Error::new(
            ErrorKind::NotFound,
            "config: locate home directory: no home directory in the environment",
        )),
    }
}

/// The operating system's user home, independent of `H_AGENT_HOME`.
///
/// `~` in a skill root means the user's home as the shell means it; using
/// `home_dir()` there would expand it to `$H_AGENT_HOME`, which is a different
/// directory when an operator points H at a custom home.
fn user_home_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        nonempty_var("USERPROFILE").map(PathBuf::from).or_else(|| {
            let drive = nonempty_var("HOMEDRIVE")?;
            let path = nonempty_var("HOMEPATH")?;
            Some(PathBuf::from(drive).join(path))
        })
    } else {
        nonempty_var("HOME").map(PathBuf::from)
    }
}

/// The config file path inside [`home_dir`].
pub fn default_path() -> Result<PathBuf> {
    Ok(home_dir()?.join("config.json"))
}

fn nonempty_var(name: &str) -> Option<std::ffi::OsString> {
    env::var_os(name).filter(|value| !value.is_empty())
}

fn expanded_roots(roots: &[String]) -> Vec<String> {
    roots.iter().map(|root| expand_tilde(root)).collect()
}

fn expand_tilde(path: &str) -> String {
    if path != "~" && !path.starts_with("~/") && !path.starts_with("~\\") {
        return path.to_string();
    }
    let Some(user_home) = user_home_dir() else {
        return path.to_string();
    };
    if path == "~" {
        return user_home.to_string_lossy().into_owned();
    }
    user_home.join(&path[2..]).to_string_lossy().into_owned()
}

/// The subset of the file that was actually present. `Option` is what keeps
/// "absent" distinct from "present and empty".
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RawConfig {
    profile: Option<String>,
    model: Option<String>,
    provider: Option<String>,
    base_url: Option<String>,
    custom_providers: Option<Vec<CustomProviderConfig>>,
    ca_file: Option<String>,
    data_dir: Option<String>,
    sandbox: Option<String>,
    debug: Option<bool>,
    mcp: Option<RawMCPConfig>,
    skills: Option<RawSkillsConfig>,
    lsp: Option<RawLspConfig>,
    subagent: Option<RawSubagentConfig>,
    sandbox_access: Option<RawSandboxAccessConfig>,
    files: Option<RawFilesConfig>,
    tools: Option<ToolsConfig>,
    search: Option<SearchConfig>,
    memory: Option<MemoryConfig>,
    session: Option<SessionConfig>,
    plugins: Option<RawPluginsConfig>,
    experts: Option<RawExpertsConfig>,
    workbench: Option<RawWorkbenchConfig>,
    team: Option<RawTeamConfig>,
    web: Option<RawWebConfig>,
    store: Option<RawStoreConfig>,
    cache: Option<CacheConfig>,
    verify: Option<VerifyConfig>,
    context: Option<ContextConfig>,
    model_defaults: Option<Vec<ModelDefaultConfig>>,
    oauth: Option<OAuthConfig>,
    fallback: Option<Vec<FallbackRouteConfig>>,
    ptc: Option<PtcConfig>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RawFilesConfig {
    read_before_write: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RawStoreConfig {
    fsync: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RawMCPConfig {
    servers: Option<Vec<MCPServerConfig>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RawSkillsConfig {
    roots: Option<Vec<String>>,
    workspace_roots: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RawLspConfig {
    servers: Option<Vec<LspServerConfig>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RawSubagentConfig {
    max_depth: Option<i32>,
    max_active: Option<i32>,
    /// Absent means "no out-of-process backends", which is the in-process path.
    providers: Option<Vec<SubagentProviderConfig>>,
    /// Absent means "use the in-process path". The distinction between absent
    /// and empty matters: an empty name is a typo, not a request to fall back.
    backend: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RawSandboxAccessConfig {
    read: Option<Vec<String>>,
    write: Option<Vec<String>>,
    /// Absent is `None`, an explicit `false` is `Some(false)`. The whole point of
    /// this type is that the two are distinguishable, so this must not be a bare
    /// `bool` with `#[serde(default)]`.
    network: Option<bool>,
    memory_max_mb: Option<u64>,
    pids_max: Option<u32>,
    cpu_max: Option<String>,
    net_allowlist: Option<Vec<String>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RawPluginsConfig {
    enabled: Option<Vec<String>>,
    dir: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RawExpertsConfig {
    roots: Option<Vec<String>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RawWorkbenchConfig {
    roots: Option<Vec<String>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RawTeamConfig {
    max_parallel: Option<i32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RawWebConfig {
    max_resident_sessions: Option<u64>,
    resident_idle_secs: Option<u64>,
    auto_resume: Option<bool>,
    auto_resume_settle_secs: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tools_and_title_refresh_parse_from_config_and_keep_defaults() {
        let path =
            std::env::temp_dir().join(format!("agent-config-tools-{}.json", std::process::id()));
        std::fs::write(
            &path,
            r#"{
                "tools": {"spillBytes": 8192, "spillPreviewBytes": 1024},
                "session": {"titles": true, "titleRefresh": true}
            }"#,
        )
        .expect("write config");
        let cfg = Config::load(&path).expect("load config");
        let _ = std::fs::remove_file(&path);
        assert_eq!(cfg.tools.spill_bytes, 8192);
        assert_eq!(cfg.tools.spill_preview_bytes, 1024);
        assert!(cfg.session.titles);
        assert!(cfg.session.title_refresh);

        let defaults = Config::defaults();
        assert_eq!(defaults.tools, ToolsConfig::default());
        assert_eq!(defaults.tools.spill_bytes, 32 * 1024);
        assert_eq!(defaults.tools.spill_preview_bytes, 4096);
        assert!(!defaults.session.title_refresh);
        assert!(defaults.context.progress_updates);
    }

    #[test]
    fn progress_updates_can_be_switched_off() {
        let path = std::env::temp_dir().join(format!(
            "agent-config-progress-updates-{}.json",
            std::process::id()
        ));
        std::fs::write(&path, r#"{"context": {"progressUpdates": false}}"#).expect("write");
        let cfg = Config::load(&path).expect("load");
        let _ = std::fs::remove_file(&path);
        assert!(!cfg.context.progress_updates);
    }
}
