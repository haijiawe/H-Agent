//! On-disk configuration shapes split out of lib.rs (D-01).
//! The types are re-exported from the crate root, so public paths stay unchanged.

use super::*;

/// Unusable `mcp.servers` entries, reported by [`Config::validate`] as a
/// distinct type.
///
/// The distinction is load-bearing: `h-agent doctor` must fail on a typo in an
/// MCP server so the operator sees it, while the runtime starts anyway and
/// drops exactly those servers. A caller that cannot tell this error apart
/// would turn one typo into "agent does not start".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MCPConfigError {
    /// One operator-facing line per bad entry, in declaration order.
    pub problems: Vec<String>,
}

impl fmt::Display for MCPConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "config: {}", self.problems.join("; "))
    }
}

impl std::error::Error for MCPConfigError {}

/// Optional OAuth settings for one HTTP MCP server.
///
/// An empty object is meaningful: it asks the CLI to discover the protected
/// resource and authorization-server metadata from the server URL. Explicit
/// endpoints win over discovery, and a configured `clientId` skips dynamic
/// registration. Tokens live outside `config.json` (see `tokenFile`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MCPOAuthConfig {
    /// Authorization endpoint, when the operator does not want discovery.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub authorization_url: String,
    /// Token endpoint for the code exchange and refreshes.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub token_url: String,
    /// RFC 7591 dynamic client registration endpoint.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub registration_url: String,
    /// Pre-registered public client id. Empty asks for dynamic registration.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub client_id: String,
    /// Optional client secret for a confidential client.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub client_secret: String,
    /// Requested scopes. Empty uses the server's advertised defaults.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
    /// RFC 8707 resource indicator. Empty uses the MCP server URL.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub resource: String,
    /// Loopback redirect URI. Empty means `http://127.0.0.1:0/callback`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub redirect_uri: String,
    /// Token file. Relative paths resolve against `dataDir`, and the default is
    /// `<dataDir>/mcp-oauth/<server>.json`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub token_file: String,
}

impl MCPOAuthConfig {
    /// True when the operator wrote any explicit setting. An empty object is
    /// still a request for OAuth: only discovery fills the endpoints later.
    pub fn is_configured(&self) -> bool {
        !self.authorization_url.trim().is_empty()
            || !self.token_url.trim().is_empty()
            || !self.registration_url.trim().is_empty()
            || !self.client_id.trim().is_empty()
            || !self.client_secret.trim().is_empty()
            || !self.scopes.is_empty()
            || !self.resource.trim().is_empty()
            || !self.redirect_uri.trim().is_empty()
            || !self.token_file.trim().is_empty()
    }
}

/// One entry of `"mcp": {"servers": [...]}`.
///
/// It is a neutral record: which fields matter depends on the transport, and
/// the MCP layer owns that decision. Keeping it neutral here avoids a config
/// dependency on a layer above L0.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MCPServerConfig {
    /// Middle segment of `mcp__<server>__<tool>`, so it must be unique.
    pub name: String,
    /// `stdio` or `http`; empty means "infer from what is set".
    #[serde(skip_serializing_if = "String::is_empty")]
    pub transport: String,
    /// argv of a stdio server; element 0 is the program.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub command: Vec<String>,
    /// Extra `K=V` pairs for a stdio server.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<String>,
    /// Endpoint of an http server.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub url: String,
    /// Extra request headers for an http server.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub headers: std::collections::BTreeMap<String, String>,
    /// One-call timeout; zero means the MCP package default.
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub timeout_ms: i32,
    /// Remote tool names this server may expose. Empty means every tool the
    /// server advertises; non-empty restricts the bridge to these names.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub allowed_tools: Vec<String>,
    /// Remote tool names that are always hidden, even if listed in
    /// `allowed_tools`. Matching is against the server's own tool name, before
    /// the `mcp__<server>__` prefix.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub denied_tools: Vec<String>,
    /// Remote tool names that only read remote data. A listed tool is exposed
    /// with an allow rule (subject to `allowed_tools`/`denied_tools`); every
    /// other exposed tool still asks for approval before it runs. Presets set
    /// this from the provider's documented read-only tool list.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub read_tools: Vec<String>,
    /// OAuth for this HTTP server. `Some({})` asks for metadata discovery.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oauth: Option<MCPOAuthConfig>,
    /// Kept in the file but not dialled. This is the "off" half of the
    /// settings-page switch; deleting the entry would lose its command.
    #[serde(default, skip_serializing_if = "is_false")]
    pub disabled: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero_i32(v: &i32) -> bool {
    *v == 0
}

/// Serde helper: an absent number and a zero mean the same thing here, so a
/// zero is not written back out.
fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}

/// One explicitly registered language server.
///
/// The command is the operator's statement that this binary is trusted. No
/// server is discovered from `PATH`; an entry whose program cannot be found is
/// dropped with a warning, so a name that looks configured never silently turns
/// into a tool that cannot start.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LspServerConfig {
    pub name: String,
    /// LSP `languageId`, for example `rust` or `typescript`.
    pub language: String,
    /// Program name or absolute path.
    pub command: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// File extensions without a leading dot, for example `["rs"]`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub extensions: Vec<String>,
    /// One request's timeout; zero means the tool default.
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub timeout_ms: i64,
}

impl LspServerConfig {
    pub fn is_complete(&self) -> bool {
        !self.name.trim().is_empty()
            && !self.command.trim().is_empty()
            && !self.extensions.is_empty()
            && self.timeout_ms >= 0
    }
}

/// The `"lsp"` object. Empty `servers` means the `lsp` tool does not exist.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LspConfig {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub servers: Vec<LspServerConfig>,
}

/// The `"mcp"` object.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MCPConfig {
    /// Servers to expose as tools, in declaration order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub servers: Vec<MCPServerConfig>,
}

/// The `"skills"` object: directories the skill scanner walks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SkillsConfig {
    /// Roots, most trusted first. A leading `~` is expanded by
    /// [`Config::skill_roots`], never stored expanded, so the file stays
    /// inspectable.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub roots: Vec<String>,

    /// Also scan the workspace's own skill directories
    /// ([`WORKSPACE_SKILL_ROOTS`]), after the configured roots.
    ///
    /// Off by default, and that is the point: a skill is instructions, so a
    /// repository must not be able to add one just by containing a directory.
    /// Turning this on is the operator saying "the repositories I open here are
    /// mine to trust", and the startup notes say which roots were added.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub workspace_roots: bool,
}

/// The directories inside a workspace that a skill root may be, relative to it.
///
/// `.agents/skills` is the name this project's workflows already use, and
/// `.skills` is what people write by hand. Both are scanned one level deep, like
/// every other root: `root/*/SKILL.md`.
pub const WORKSPACE_SKILL_ROOTS: [&str; 2] = [".agents/skills", ".skills"];

/// One named subagent backend: a program that speaks the child protocol on
/// stdin/stdout (one request line in, one response line out).
///
/// The point of naming them is that "which backend ran my child" must never be a
/// guess. A default of none means the built-in in-process path runs the child;
/// registering a provider is the operator saying "this one leaves the process".
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SubagentProviderConfig {
    /// The name the model and the CLI use to refer to this backend.
    pub name: String,
    /// The program to spawn.
    pub program: String,
    /// Arguments passed before the request is written.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// How long to wait for the answer, in seconds. Zero means the package
    /// default.
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub timeout_secs: i64,
    /// Which dialect the program speaks. Empty or `"jsonl"` is this tree's own
    /// one-line worker protocol. Other agent clients' protocols (ACP, Claude
    /// Code, Codex) are not supported; runtime wiring refuses them with a note
    /// rather than guessing.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub protocol: String,
}

impl SubagentProviderConfig {
    /// Whether this entry is usable: both halves have to be there.
    pub fn is_complete(&self) -> bool {
        !self.name.trim().is_empty() && !self.program.trim().is_empty()
    }
}

/// The `"subagent"` object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SubagentConfig {
    /// Nesting depth. Zero leaves the `subagent` tool unregistered; a positive
    /// value is the maximum delegation depth. Defaults to 2 so a fresh install
    /// can delegate without editing config, while still bounded.
    pub max_depth: i32,
    /// How many children may run at once. Zero means the subagent package's own
    /// default (one, the historical serial behaviour); a higher number lets the
    /// model fan out. Excess children queue rather than fail. Defaults to 1.
    pub max_active: i32,
    /// Named out-of-process backends. Empty means every child runs in this
    /// process, which is the historical behaviour.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<SubagentProviderConfig>,
    /// Which provider to use when the caller does not name one. Empty means the
    /// in-process path, so an unset value cannot silently route children
    /// somewhere else.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub backend: String,
}

impl Default for SubagentConfig {
    fn default() -> Self {
        Self {
            max_depth: 2,
            max_active: 1,
            providers: Vec::new(),
            backend: String::new(),
        }
    }
}

/// The `"sandboxAccess"` object: what the sandboxed child may touch outside its
/// workspace, and whether it may reach the network.
///
/// Absent members mean "use the built-in behaviour", which for the path lists is
/// what makes a contained `git` or `npm` work at all and for the network is "no
/// outbound sockets"; an empty list is the explicit way to say "grant nothing
/// extra". The distinction matters: a caller who found the defaults too wide must
/// be able to narrow them without editing code, a casing or key typo must not
/// silently turn into "everything allowed", and an explicit `false` must stay
/// false even if a future default ever says otherwise — which is why `network` is
/// an `Option<bool>` here and an `Option<bool>` in the raw form.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SandboxAccessConfig {
    /// Read-only grants, for the platforms that deny reads by default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read: Option<Vec<String>>,
    /// Read-write grants.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub write: Option<Vec<String>>,
    /// Whether the sandboxed child may use the network. `Some(false)` is a
    /// statement the operator made out loud; `None` is "nobody said", which is
    /// the same answer today but not the same answer as a written default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network: Option<bool>,
    /// Linux cgroup v2 `memory.max` in MB. `None` keeps the built-in ceiling;
    /// `Some(0)` removes the ceiling explicitly.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_max_mb: Option<u64>,
    /// Linux cgroup v2 `pids.max`. `None` keeps the built-in ceiling;
    /// `Some(0)` removes it explicitly.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pids_max: Option<u32>,
    /// Linux cgroup v2 `cpu.max`, in `"quota period"` form. `None` leaves CPU
    /// uncapped; `Some("max")` also leaves it uncapped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_max: Option<String>,
    /// Host allowlist for network access. Empty with `network: true` means the
    /// whole network; a non-empty list runs through the sandbox proxy and only
    /// those hosts (exact or `*.suffix`) are reachable. Requires network on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net_allowlist: Option<Vec<String>>,
}

/// The `"plugins"` object: which plugins in `<dataDir>/plugins` a session may
/// start.
///
/// Off by default. A plugin is a process this harness spawns, so its existence
/// is a decision the operator makes in the file rather than something discovered
/// by walking a directory: a stray `plugin.json` in a data directory must not be
/// able to put a new tool in front of the model.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PluginsConfig {
    /// Plugin names to load. Empty means none, which is the default.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub enabled: Vec<String>,
    /// Overrides `<dataDir>/plugins`; `~` is expanded by [`Config::plugin_root`].
    #[serde(skip_serializing_if = "String::is_empty")]
    pub dir: String,
}

/// The `"experts"` object: directories the expert scanner walks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ExpertsConfig {
    /// Roots, most trusted first. A leading `~` is expanded by
    /// [`Config::expert_roots`], never stored expanded.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub roots: Vec<String>,
}

/// The `"workbench"` object: directories the workbench scanner walks.
///
/// A workbench is a capability pack — a prompt plus the tools it may use plus
/// the dock page it opens. Roots are searched most trusted first and the first
/// non-empty one wins, exactly like [`ExpertsConfig`], so a machine that has
/// never created the directory still starts.
///
/// Unlike the expert roster, the five built-in packs are always reachable: they
/// are compiled into the binary, and a scanned root *overlays* them by slug
/// rather than replacing the set. A user who writes their own `coding` pack
/// must not thereby lose `general`, which is the default a session falls back
/// to. The default root is `<dataDir>/workbenches`, like skills.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WorkbenchConfig {
    /// Roots, most trusted first. A leading `~` is expanded by
    /// [`Config::workbench_roots`], never stored expanded.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub roots: Vec<String>,
}

/// The `"team"` object: parallel workers over a shared board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TeamConfig {
    /// Workers allowed to run at once. Zero means the `team` tool is not
    /// registered at all, because a team that cannot overlap is a subagent with
    /// extra steps. Defaults to 4.
    pub max_parallel: i32,
}

impl Default for TeamConfig {
    fn default() -> Self {
        Self { max_parallel: 4 }
    }
}

/// The `"web"` object: how many resident agents the HTTP surface keeps.
///
/// A resident host owns live MCP children, plugins and a tool registry, so
/// "one per session forever" is a leak on a long-running server. The cache is
/// bounded by count and by idle time; a host in the middle of a turn is never
/// evicted, because doing so would drop the `Agent` whose `run` is still
/// writing the log. Both limits use zero as the explicit "no limit" value,
/// which is useful for a single-user desktop that would rather keep every
/// session warm than spend a rebuild.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WebConfig {
    /// Maximum number of resident sessions. Zero means unbounded.
    pub max_resident_sessions: u64,
    /// Evict a host idle for at least this many seconds. Zero means never
    /// evict on time alone.
    pub resident_idle_secs: u64,
    /// Continue sessions whose latest turn was interrupted by a host restart.
    /// A restart that stops again before `auto_resume_settle_secs` passes is
    /// treated as a crash loop and skips resumption until a later start settles.
    pub auto_resume: bool,
    /// How long a starting host must stay alive before it counts as settled.
    pub auto_resume_settle_secs: u64,
}

impl Default for WebConfig {
    fn default() -> Self {
        WebConfig {
            max_resident_sessions: 64,
            resident_idle_secs: 1800,
            auto_resume: true,
            auto_resume_settle_secs: 60,
        }
    }
}

/// The `"store"` object: how the append-only log reaches the device.
///
/// This is the one setting that trades a measured factor for a durability
/// window, so it is explicit rather than automatic: `turn` (the default) flushes
/// once per 64 records and always at a turn boundary, `every` flushes each
/// record. On the development machine the two differ by about 15× on the append
/// path (see the bench's `session_append_shipped` row).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StoreConfig {
    /// One of the `FSYNC_*` constants.
    pub fsync: String,
}

impl Default for StoreConfig {
    fn default() -> Self {
        StoreConfig {
            fsync: FSYNC_TURN.to_string(),
        }
    }
}

/// What the harness is allowed to assume about a line's prompt cache.
///
/// The built-in table knows a handful of authorities; this section is how an
/// operator declares one it does not (a gateway, a proxy, a regional host).
/// It is also the only place a trim can be switched on, and the two are
/// deliberately one section: a trim is only safe where the policy says the line
/// tolerates a rewritten history.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CacheConfig {
    /// Per-authority declarations. A declaration replaces the built-in row for
    /// that host; an unknown host with no declaration stays unknown.
    pub providers: Vec<CacheProviderConfig>,
    /// Shorten old tool results on the wire. Off unless stated.
    pub prune: PruneConfig,
}

/// The model's context budget, as the operator knows it.
///
/// The loop cannot discover a window from the OpenAI wire; this section is how
/// an operator states one. When `contextWindowTokens` is zero the loop keeps its
/// historical byte threshold and writes nothing different. When it is set, the
/// loop estimates tokens conservatively and compacts before the request can
/// exceed the window. `maxOutputTokens` is sent as `max_tokens`; zero leaves the
/// provider default in place.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ContextConfig {
    /// Model context window in tokens. Zero means unknown.
    pub context_window_tokens: u64,
    /// Estimated input tokens that trigger compaction. Zero means 80% of the
    /// space left after `reserveOutputTokens`.
    pub compact_at_tokens: u64,
    /// Output tokens held back from the input budget. Default 4096.
    pub reserve_output_tokens: u64,
    /// Sent as `max_tokens`. Zero means the provider default.
    pub max_output_tokens: i64,
    /// Tokens charged per image when estimating. Default 2048.
    pub image_tokens: u64,
    /// Most images one request may carry. Zero means unbounded. Default 20.
    pub max_images: u64,
    /// Bytes of image data one request may carry. Zero means unbounded.
    /// Default 20 MiB.
    pub max_image_bytes: u64,
    /// Add a `Current time:` line to the prompt. Off by default: a clock in the
    /// system prompt is a fact about the turn, and a turn that does not need it
    /// should not pay for it (or cache-bust on it).
    pub prompt_time: bool,
    /// Minutes east of UTC for that line. Zero renders `Z`; this crate has no
    /// timezone database and will not guess one.
    pub utc_offset_minutes: i32,
    /// Expand `@path` references found in the user's message into the request.
    /// Off by default. A reference is read from the workspace only; anything
    /// that escapes it is refused by name rather than silently dropped.
    pub prompt_references: bool,
    /// Bytes one referenced file may contribute. Zero means the default 32 KiB.
    pub reference_max_bytes: u64,
    /// Bytes all referenced files together may contribute. Zero means the
    /// default 64 KiB.
    pub reference_total_bytes: u64,
    /// Expand `session://<id>` references into the request. Off by default, and
    /// it only does anything when the host also attaches a session reader: a
    /// reference nobody can resolve is a refusal on every turn.
    pub session_references: bool,
    /// Bytes one session reference may contribute. Zero means the default 32 KiB.
    pub session_max_bytes: u64,
    /// Restate the turn's standing instruction once this many steps have run.
    /// Zero means never; the loop then sends exactly what it sent before.
    pub remind_latest_after: u32,
    /// Tell the model to share short progress updates during multi-step tool
    /// work through the `progress` tool. On by default; turn off to keep the
    /// prompt smaller or when a host shows progress itself.
    pub progress_updates: bool,
}

impl Default for ContextConfig {
    fn default() -> Self {
        ContextConfig {
            context_window_tokens: 0,
            compact_at_tokens: 0,
            reserve_output_tokens: 4096,
            max_output_tokens: 0,
            image_tokens: 2048,
            max_images: 20,
            max_image_bytes: 20 * 1024 * 1024,
            prompt_time: false,
            utc_offset_minutes: 0,
            prompt_references: false,
            reference_max_bytes: 32 << 10,
            reference_total_bytes: 64 << 10,
            session_references: false,
            session_max_bytes: 32 << 10,
            remind_latest_after: 0,
            progress_updates: true,
        }
    }
}

/// One operator declaration. Field names mirror `h_agent_llm::CachePolicy`, and
/// the strings mirror its enums; this crate is L0 and must not import the LLM
/// crate to reuse its types.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CacheProviderConfig {
    /// Authority as it appears in the base URL, e.g. `gateway.example.com:8443`.
    pub host: String,
    /// `automatic` | `explicit` | `unknown`.
    pub mode: String,
    /// `shared` | `account` | `unknown`.
    pub scope: String,
    /// Published cache lifetime in milliseconds; absent means unpublished.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttl_ms: Option<u64>,
    /// Whether the cached span begins at the system prompt + tool table, which
    /// is what makes a stable opening worth anything.
    pub static_prefix: bool,
    /// Whether the line still hits its cache when the history is rewritten
    /// (a trim, a redaction). False is the conservative answer and the default.
    pub allows_history_rewrite: bool,
}

impl Default for CacheProviderConfig {
    fn default() -> Self {
        CacheProviderConfig {
            host: String::new(),
            mode: CACHE_MODE_UNKNOWN.to_string(),
            scope: CACHE_SCOPE_UNKNOWN.to_string(),
            ttl_ms: None,
            static_prefix: false,
            allows_history_rewrite: false,
        }
    }
}

/// Request-level tool-result trim (§ADR-0009 W3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PruneConfig {
    /// Off by default: a trim is only a win on a line that tolerates one.
    pub enabled: bool,
    /// Results kept at full length, counting back from the newest.
    pub keep_recent: usize,
    /// Byte cap for each older result.
    pub max_output_bytes: usize,
}

impl Default for PruneConfig {
    fn default() -> Self {
        PruneConfig {
            enabled: false,
            keep_recent: 3,
            max_output_bytes: 2048,
        }
    }
}

/// One model's generation defaults. Empty/`None` fields mean "send nothing",
/// which is the provider's own default, not a number this harness invented.
///
/// `maxOutputTokens` is mirrored into `[context].maxOutputTokens` only when the
/// older section is unset, so a per-model value can be added without rewriting
/// the historical config shape.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ModelDefaultConfig {
    /// Exact model id this row applies to. Empty rows are refused by validation.
    pub model: String,
    /// Sent as `temperature` when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    /// Sent as `top_p` when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f64>,
    /// Sent as `max_tokens` / `max_output_tokens`; zero leaves the provider
    /// default in place.
    pub max_output_tokens: i64,
    /// Sent as `reasoning_effort` where the wire supports it. Empty means the
    /// provider's default.
    pub reasoning_effort: String,
}

impl ModelDefaultConfig {
    /// True when the row carries no instruction at all, so it should be removed
    /// rather than persisted as a no-op.
    pub fn is_empty(&self) -> bool {
        self.temperature.is_none()
            && self.top_p.is_none()
            && self.max_output_tokens == 0
            && self.reasoning_effort.trim().is_empty()
    }
}

/// One model published by a custom platform.
///
/// The id is what is sent on the wire; `name` is display only and may be empty.
/// Keeping the pair lets a gateway expose an opaque model id with a readable
/// label without inventing an id the upstream will reject.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CustomModelConfig {
    pub id: String,
    pub name: String,
}

/// A user-defined OpenAI/Anthropic-compatible platform.
///
/// This is deliberately separate from [`subscription::SubscriptionLine`]: the
/// built-in catalogue is compiled in and may carry OAuth endpoints, while a
/// custom platform is operator data with a stable id, an endpoint, a wire
/// dialect and at most one credential reference. The id enters config,
/// sessions and token-file names, so it is validated but never rewritten.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CustomProviderConfig {
    /// Stable lowercase id; `config.provider` uses this spelling.
    pub id: String,
    /// Human label for the settings panel.
    pub label: String,
    /// Wire dialect: `openai`, `responses` or `anthropic`.
    pub api: String,
    /// Endpoint base, with the path the upstream expects (`/v1`, ...).
    pub base_url: String,
    /// Optional environment variable holding the key. Empty means the key is
    /// stored in the token file, or the process-wide environment variable is
    /// used when neither is present.
    pub api_key_env: String,
    /// At least one model the endpoint accepts.
    pub models: Vec<CustomModelConfig>,
    /// Credential owner: empty or `"host"` means the host key/token store;
    /// `"plugin"` means the contributing plugin supplies per-request credentials
    /// via `providers/request/prepare`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub auth: String,
    /// Plugin that owns `auth: "plugin"` credentials. Empty for host-keyed rows.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub plugin: String,
}

/// User-level configuration stored in `$H_AGENT_HOME/config.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Config {
    /// Named preset of model/tool settings.
    pub profile: String,
    /// Default model id; empty means the profile decides.
    pub model: String,
    /// Wire dialect the LLM client speaks: `openai`, `anthropic`, `gemini`,
    /// `responses` or `codex`. Empty keeps the historical behaviour
    /// (`H_AGENT_PROVIDER`, then OpenAI-compatible). This names a protocol, not a
    /// vendor: a gateway can expose any of them.
    pub provider: String,
    /// Provider base URL. Empty falls back to `H_AGENT_BASE_URL`, then a
    /// preset's endpoint, then the OpenAI default.
    pub base_url: String,
    /// Operator-defined platforms. Built-in subscription lines stay compiled in;
    /// these add gateways and company endpoints that are not in the catalogue.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub custom_providers: Vec<CustomProviderConfig>,
    /// Optional PEM file holding extra CA roots (for example a private CA) for
    /// the LLM HTTPS client. Absent means the pinned public bundle only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ca_file: Option<String>,
    /// Where sessions, indexes and logs live.
    pub data_dir: String,
    /// One of the `SANDBOX_*` constants.
    pub sandbox: String,
    /// Verbose logging.
    pub debug: bool,
    /// MCP servers.
    pub mcp: MCPConfig,
    /// Skill roots.
    pub skills: SkillsConfig,
    /// Operator-registered language servers. Empty means no `lsp` tool.
    pub lsp: LspConfig,
    /// Subagent depth.
    pub subagent: SubagentConfig,
    /// Extra paths the sandboxed child may read or write.
    pub sandbox_access: SandboxAccessConfig,
    /// Local filesystem write protection. Off by default to preserve the
    /// historical unconditional mutation behaviour.
    pub files: FilesConfig,
    /// Tool output spill threshold and inline preview budget.
    pub tools: ToolsConfig,
    /// Web search endpoint. Absent means `web_search` is not registered at all.
    pub search: SearchConfig,
    /// Cross-session memory recall. Empty embedding endpoint keeps the
    /// historical lexical ranking; setting it opts into an embedding round trip.
    pub memory: MemoryConfig,
    /// Labels written after a turn: a title for the session and an outline for
    /// the turn. Off by default because each is one extra model call; a surface
    /// that wants them says so.
    pub session: SessionConfig,
    /// Plugins this session may start.
    pub plugins: PluginsConfig,
    /// Expert roster roots.
    pub experts: ExpertsConfig,
    /// Workbench capability-pack roots.
    pub workbench: WorkbenchConfig,
    /// Team concurrency.
    pub team: TeamConfig,
    /// Resident web-host capacity.
    pub web: WebConfig,
    /// Session-log durability.
    pub store: StoreConfig,
    /// Prompt-cache policy and the request-level tool-result trim.
    pub cache: CacheConfig,
    /// Opt-in verification after a successful file edit.
    pub verify: VerifyConfig,
    /// Model context window and output budget.
    pub context: ContextConfig,
    /// Per-model generation defaults. Empty is the historical behaviour: every
    /// request leaves temperature, top_p and reasoning effort to the provider.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub model_defaults: Vec<ModelDefaultConfig>,
    /// OAuth 2.0 login settings for a provider that issues access tokens.
    pub oauth: OAuthConfig,
    /// Ordered backup routes. Empty keeps the single primary provider.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fallback: Vec<FallbackRouteConfig>,
    /// Statement-level tool binding: the `run_script` tool.
    pub ptc: PtcConfig,
}

/// One model call that runs a JavaScript program whose statements are tool
/// calls.
///
/// Off by default. A script is a second way to reach every tool, and an
/// operator who has not asked for a script engine should not be running one.
/// Enabling it decides only that the tool exists: each inner call still goes
/// through the same policy, approval and event log as a handwritten call, and
/// a script may not call `run_script` from inside itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PtcConfig {
    /// Whether `run_script` is registered at all.
    pub enabled: bool,
    /// Root-only presentation. When true (and `enabled` is true), the model is
    /// shown only `run_script`; every other tool remains registered and can be
    /// called from inside a script as `tools.<name>(args)`. The system prompt
    /// carries a compact SDK summary instead of every tool schema, and the
    /// script built-in `help(name)` returns one tool's full schema on demand.
    /// Off by default, and requires `enabled: true`: enabling the engine is one
    /// decision, hiding the normal tool surface is another.
    pub root: bool,
    /// Heap ceiling for one script, in mebibytes. Zero means the default.
    pub memory_mb: u64,
    /// Wall clock for one script, in milliseconds. Zero means the default. The
    /// parent call gets the same deadline, so a script cannot outlive it.
    pub wall_ms: u64,
    /// Whether a script may start agents with `agent()`.
    ///
    /// Off by default, and off even when `enabled` is on: starting a child is a
    /// second decision an operator makes on purpose, and a script engine that
    /// silently gained the ability to fan out work would be the kind of quiet
    /// widening this tree refuses. On, a script-started agent is a worker on the
    /// same path `team` uses — same tool gate, same limits, same event log.
    pub agents: bool,
}

/// Local filesystem safety settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct FilesConfig {
    /// Require a prior read before overwriting an existing file, and reject
    /// writes/edits whose bytes changed after the last observation.
    pub read_before_write: bool,
}

/// The `"tools"` object: how tool output is bounded before it reaches the model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ToolsConfig {
    /// Outputs larger than this many bytes are written under
    /// `<workspace>/.h-agent/spill/` and replaced with a head/tail preview.
    /// Zero turns spilling off; an untouched install uses 32 KiB.
    pub spill_bytes: usize,
    /// How many bytes of the spilled output stay inline, split between the
    /// beginning and the end. Zero uses 4096. Clamped to `spill_bytes`.
    pub spill_preview_bytes: usize,
}

impl Default for ToolsConfig {
    fn default() -> Self {
        Self {
            spill_bytes: 32 * 1024,
            spill_preview_bytes: 4096,
        }
    }
}

impl Default for PtcConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            root: false,
            memory_mb: 64,
            wall_ms: 20_000,
            agents: false,
        }
    }
}

impl PtcConfig {
    /// The heap ceiling in bytes, with the default standing in for a zero the
    /// operator probably did not mean.
    pub fn memory_bytes(&self) -> usize {
        let mib = if self.memory_mb == 0 {
            64
        } else {
            self.memory_mb
        };
        usize::try_from(mib)
            .ok()
            .and_then(|mib| mib.checked_mul(1024 * 1024))
            .unwrap_or(64 * 1024 * 1024)
    }

    /// The wall clock, with the default standing in for zero.
    pub fn wall(&self) -> std::time::Duration {
        let millis = if self.wall_ms == 0 {
            20_000
        } else {
            self.wall_ms
        };
        std::time::Duration::from_millis(millis)
    }
}

/// Automatic verification after a successful `fs_write`, `fs_edit` or
/// `fs_apply_patch`. Off by default: running a repository's test command after
/// every edit is a choice, not a default the harness may spend the operator's
/// time and tokens on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct VerifyConfig {
    pub after_edit: bool,
    /// `all`, `test`, `lint` or `build`. Empty means `all`. Defaults to `test`,
    /// the cheapest useful check after an edit.
    pub only: String,
}

impl Default for VerifyConfig {
    fn default() -> Self {
        Self {
            after_edit: false,
            only: "test".into(),
        }
    }
}

/// One ordered fallback route. The primary provider is always tried first;
/// these are tried in file order only when its stream cannot open.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct FallbackRouteConfig {
    /// A label that appears in errors. Empty is refused.
    pub name: String,
    /// Wire dialect: `openai`, `anthropic`, `gemini`, `responses` or `codex`.
    /// Empty reuses the primary dialect.
    pub provider: String,
    /// Model id for this route. Empty reuses the request's model.
    pub model: String,
    /// Base URL. Empty reuses the primary endpoint when `provider` is unchanged;
    /// changing the provider without a URL uses that provider's default endpoint.
    pub base_url: String,
    /// Environment variable holding this route's key. Empty reuses the primary
    /// credentials, except that changing `provider` or `base_url` clears the
    /// primary OAuth subscription. Set this for any route that leaves the primary
    /// host.
    pub api_key_env: String,
}

impl FallbackRouteConfig {
    pub fn is_complete(&self) -> bool {
        !self.name.trim().is_empty()
    }
}

/// The search endpoint `web_search` posts to.
///
/// An empty `endpoint` with an empty `provider` means the tool does not exist
/// for this session. `provider: "duckduckgo"` or `provider: "bing"` is a
/// built-in, key-free HTML provider; it is opt-in because every query leaves the
/// machine. `provider: "json"` (or empty with an endpoint) keeps the generic
/// JSON POST contract.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SearchConfig {
    /// Built-in provider name: empty/`json` for the endpoint contract,
    /// `duckduckgo` or `bing` for a key-free HTML page. Unknown names are
    /// refused.
    pub provider: String,
    /// Full URL of the endpoint; the request is a JSON `POST`.
    pub endpoint: String,
    /// Bearer token sent with the request. Empty means no `Authorization`.
    pub key: String,
    /// Extra providers `research` queries beside the primary one. Each is one
    /// level deep and uses the same provider/endpoint/key contract. `web_search`
    /// itself keeps using only the primary provider.
    pub fallbacks: Vec<SearchFallback>,
}

/// One additional search backend for `research` fan-out.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SearchFallback {
    /// `json` (or empty with an endpoint), `duckduckgo`, or `bing`.
    pub provider: String,
    /// Full URL of the endpoint; empty uses the provider default for the
    /// built-in HTML providers and is refused for `json`.
    pub endpoint: String,
    /// Bearer token sent with the request. Empty means no `Authorization`.
    pub key: String,
}

/// Cross-session memory recall.
///
/// The notebook itself is a host concern (`h-agent-server` owns the file); this
/// section only decides how an explicit `memory` recall with a `query` ranks
/// entries. The default is the lexical scorer, which is offline and
/// deterministic. An embedding endpoint is opt-in because it leaves the
/// machine and can fail; on failure the tool falls back to lexical ranking
/// rather than refusing to recall.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MemoryConfig {
    pub embedding: EmbeddingConfig,
    /// Extract durable memories after a completed turn. One extra model call
    /// per turn; off is the only way to keep a turn to one request. The
    /// extractor never runs on cancelled or failed turns.
    pub auto_extract: bool,
}

impl Default for MemoryConfig {
    fn default() -> Self {
        Self {
            embedding: EmbeddingConfig::default(),
            // Memory that only grows when someone remembers to ask is a
            // notebook, not memory. The extractor is bounded, filtered, and
            // logged; an operator who pays per token can still turn it off.
            auto_extract: true,
        }
    }
}

/// One OpenAI-compatible embeddings endpoint, or the reserved `local`
/// endpoint for built-in offline feature-hashing vectors.
///
/// `endpoint` and `model` must both be non-empty to enable it; an absent or
/// empty section keeps the lexical path. `endpoint = "local"` (case-insensitive)
/// performs no network requests, needs no model files and ignores
/// `apiKeyEnv`; `model` is still required so the derived vector cache key is
/// explicit. `apiKeyEnv` names the environment
/// variable holding the bearer token, never the token itself, so a config file
/// can be shared. An empty `apiKeyEnv` means no `Authorization` header, which
/// is what a local endpoint wants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct EmbeddingConfig {
    /// Full URL of the embeddings endpoint.
    pub endpoint: String,
    /// Model id sent in the request body.
    pub model: String,
    /// Environment variable holding the bearer token.
    pub api_key_env: String,
    /// Whole-exchange timeout. Zero is treated as the default by the client.
    pub timeout_secs: u64,
    /// How many of the newest entries one recall embeds. Zero means the
    /// built-in default; the value is capped by the retriever.
    pub max_entries: usize,
}

impl Default for EmbeddingConfig {
    fn default() -> Self {
        Self {
            endpoint: String::new(),
            model: String::new(),
            api_key_env: String::new(),
            timeout_secs: 20,
            max_entries: 64,
        }
    }
}

impl EmbeddingConfig {
    /// Both endpoint and model are required; one without the other is a typo,
    /// not a request to use part of the feature.
    pub fn is_enabled(&self) -> bool {
        !self.endpoint.trim().is_empty() && !self.model.trim().is_empty()
    }
}

impl Default for Config {
    fn default() -> Self {
        Config::defaults()
    }
}

/// What a finished turn is allowed to write about itself.
///
/// Two independent switches rather than one, because they answer different
/// questions: a title is a property of the whole session and is asked for once,
/// an outline is a property of one turn. Both default to off — a turn that costs
/// two requests is a decision the operator makes, not one the loop makes for it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SessionConfig {
    /// Ask the model for a session title after a completed turn, until one
    /// exists. An operator rename always wins over it.
    pub titles: bool,
    /// Ask the model for up to three lines describing what the turn did.
    pub outlines: bool,
    /// With `titles` enabled, re-title after every completed turn from all
    /// human prompts so far. Off keeps the first-title-only behaviour. An
    /// operator rename always wins over a generated title.
    pub title_refresh: bool,
}

/// OAuth 2.0 client settings for a provider that accepts a bearer access token.
///
/// `preset` selects a known subscription login (Anthropic, OpenAI Codex, Kimi,
/// xAI, OpenRouter, GitHub Copilot, WorkBuddy) or an API-key line (RelayOne,
/// OpenCode Zen); it fills the endpoints and public client id when the operator
/// leaves them empty. Without a preset the operator registers an OAuth
/// application with the provider and fills this section.
/// `deviceAuthorizationUrl` selects the device flow; otherwise `authorizeUrl`
/// selects the loopback authorization-code + PKCE flow. An empty `clientId` and
/// empty `preset` mean OAuth is off.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct OAuthConfig {
    /// Built-in subscription preset from [`subscription::LINES`]. OAuth lines
    /// fill their public endpoints; API-key lines only record the line and let
    /// `h-agent auth login` store `H_AGENT_API_KEY`. Empty means a custom
    /// registration.
    pub preset: String,
    /// Account name inside a built-in line. Empty is the historical default
    /// account; a non-empty value writes `<dataDir>/oauth/<line>.<account>.json`.
    /// Only an ASCII slug so a name cannot become a path.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub account: String,
    /// WorkBuddy deployment: `cn` (default) or `intl`. Only read by the
    /// WorkBuddy preset.
    pub region: String,
    /// RFC 8628 device-authorization endpoint. Non-empty selects the device flow.
    pub device_authorization_url: String,
    /// OpenAI Codex's non-standard device poll endpoint and verification page.
    /// The RFC 8628 fields above keep their standard meaning.
    pub device_token_url: String,
    pub device_verification_url: String,
    /// Authorization endpoint for the loopback code flow, used when the device
    /// endpoint is empty.
    pub authorize_url: String,
    /// Token endpoint for both the code exchange and refreshes.
    pub token_url: String,
    /// GitHub Copilot's second-stage token endpoint. The GitHub access token
    /// from the device flow is exchanged here for a short-lived Copilot token.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub copilot_token_url: String,
    /// The provider's client id for this application.
    pub client_id: String,
    /// Optional client secret. Public desktop clients normally leave this empty
    /// and rely on PKCE.
    pub client_secret: String,
    /// Space-separated scopes. Empty sends no `scope` parameter.
    pub scope: String,
    /// Optional `audience` parameter for providers that need one.
    pub audience: String,
    /// Token endpoint encoding: `form` (default) or `json`. Anthropic's OAuth
    /// endpoints take JSON and reject an `application/x-www-form-urlencoded`
    /// body, so its preset sets this to `json`.
    pub token_style: String,
    /// Loopback redirect URI; `http://127.0.0.1:0/callback` asks the harness to
    /// bind an ephemeral port. Ignored by the device flow.
    pub redirect_uri: String,
    /// Where the token file lives. Empty means
    /// `<dataDir>/oauth/<canonical-line>.json` for a built-in subscription line,
    /// and `<dataDir>/oauth.json` for a custom OAuth client. A non-empty value
    /// is an exact single-file override.
    pub token_file: String,
}

/// A safe account name inside one built-in line.
///
/// The value becomes a filename component (`<line>.<account>.json`), so only
/// ASCII letters, digits, `_` and `-` are accepted. Empty means the default
/// account and is handled by callers before this check.
pub fn valid_account_name(name: &str) -> bool {
    let name = name.trim();
    !name.is_empty()
        && name.len() <= 32
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

impl OAuthConfig {
    /// True when the operator asked for OAuth at all.
    pub fn is_configured(&self) -> bool {
        !self.preset.trim().is_empty()
            || !self.client_id.trim().is_empty()
            || !self.token_url.trim().is_empty()
            || !self.device_authorization_url.trim().is_empty()
            || !self.authorize_url.trim().is_empty()
    }

    /// The selected preset, lowercased, or an empty string for a custom client.
    pub fn preset_name(&self) -> String {
        self.preset.trim().to_ascii_lowercase()
    }

    /// Fill a preset's public endpoints and client id. Explicit fields win, so
    /// a caller can point a preset at a test server without editing the preset.
    ///
    /// Unknown presets are left untouched; [`Config::validate`] refuses them.
    pub fn resolved(&self) -> Self {
        let mut out = self.clone();
        if let Some(line) = subscription::find(&self.preset_name()) {
            out.preset = line.id.to_string();
        }
        match out.preset_name().as_str() {
            "anthropic"
            | "claude"
            | "openai-codex"
            | "codex"
            | "kimi"
            | "kimi-coding"
            | "minimax-code"
            | "minimax"
            | "minimax-coding"
            | "minimax-code-global"
            | "minimax-global"
            | "minimax-code-intl"
            | "xai"
            | "grok"
            | "openrouter"
            | "github-copilot"
            | "copilot"
            | "workbuddy"
            | "workbuddy-cn"
            | "glm-coding-plan"
            | "glm"
            | "zcode"
            | "glm-coding-plan-intl"
            | "glm-intl"
            | "zai" => {
                Self::apply_oauth_presets(&mut out);
                Self::apply_device_presets(&mut out);
                Self::apply_region_presets(&mut out);
            }
            "relayone" => out.preset = "relayone".to_string(),
            "opencode-zen" | "opencode" => out.preset = "opencode-zen".to_string(),
            _ => {}
        }
        out
    }

    fn apply_oauth_presets(out: &mut Self) {
        match out.preset_name().as_str() {
            "anthropic" | "claude" => {
                if out.preset.trim().is_empty() {
                    out.preset = "anthropic".to_string();
                }
                set_if_empty(&mut out.authorize_url, "https://claude.ai/oauth/authorize");
                set_if_empty(
                    &mut out.token_url,
                    "https://platform.claude.com/v1/oauth/token",
                );
                set_if_empty(&mut out.client_id, "9d1c250a-e61b-44d9-88ed-5944d1962f5e");
                set_if_empty(
                    &mut out.scope,
                    "org:create_api_key user:profile user:inference user:sessions:claude_code user:mcp_servers user:file_upload",
                );
                set_if_empty(&mut out.redirect_uri, "http://localhost:53692/callback");
                set_if_empty(&mut out.token_style, "json");
            }
            "openai-codex" | "codex" => {
                if out.preset.trim().is_empty() {
                    out.preset = "openai-codex".to_string();
                }
                set_if_empty(
                    &mut out.authorize_url,
                    "https://auth.openai.com/oauth/authorize",
                );
                set_if_empty(&mut out.token_url, "https://auth.openai.com/oauth/token");
                set_if_empty(&mut out.client_id, "app_EMoamEEZ73f0CkXaXp7hrann");
                set_if_empty(&mut out.scope, "openid profile email offline_access");
                set_if_empty(&mut out.redirect_uri, "http://localhost:1455/auth/callback");
                set_if_empty(
                    &mut out.device_authorization_url,
                    "https://auth.openai.com/api/accounts/deviceauth/usercode",
                );
                set_if_empty(
                    &mut out.device_token_url,
                    "https://auth.openai.com/api/accounts/deviceauth/token",
                );
                set_if_empty(
                    &mut out.device_verification_url,
                    "https://auth.openai.com/codex/device",
                );
            }
            _ => {}
        }
    }

    fn apply_device_presets(out: &mut Self) {
        match out.preset_name().as_str() {
            "kimi" | "kimi-coding" => {
                if out.preset.trim().is_empty() {
                    out.preset = "kimi".to_string();
                }
                set_if_empty(
                    &mut out.device_authorization_url,
                    "https://auth.kimi.com/api/oauth/device_authorization",
                );
                set_if_empty(&mut out.token_url, "https://auth.kimi.com/api/oauth/token");
                set_if_empty(&mut out.client_id, "17e5f671-d194-4dfb-9706-5516cb48c098");
            }
            "minimax-code" | "minimax" | "minimax-coding" => {
                // MiniMax Code registers a public RFC 8628 client. The device
                // flow additionally requires PKCE, which `oauth.rs` adds for
                // this preset.
                out.preset = "minimax-code".to_string();
                set_if_empty(
                    &mut out.device_authorization_url,
                    "https://account.minimax.cn/oauth2/device/code",
                );
                set_if_empty(
                    &mut out.token_url,
                    "https://account.minimax.cn/oauth2/token",
                );
                set_if_empty(&mut out.client_id, "mcode-public");
                set_if_empty(&mut out.scope, "agent.default");
                set_if_empty(&mut out.audience, "agent-backend");
                set_if_empty(&mut out.token_style, "form");
            }
            "minimax-code-global" | "minimax-global" | "minimax-code-intl" => {
                out.preset = "minimax-code-global".to_string();
                set_if_empty(
                    &mut out.device_authorization_url,
                    "https://account.minimax.io/oauth2/device/code",
                );
                set_if_empty(
                    &mut out.token_url,
                    "https://account.minimax.io/oauth2/token",
                );
                set_if_empty(&mut out.client_id, "mcode-public");
                set_if_empty(&mut out.scope, "agent.default");
                set_if_empty(&mut out.audience, "agent-backend");
                set_if_empty(&mut out.token_style, "form");
            }
            "xai" | "grok" => {
                if out.preset.trim().is_empty() {
                    out.preset = "xai".to_string();
                }
                set_if_empty(
                    &mut out.device_authorization_url,
                    "https://auth.x.ai/oauth2/device/code",
                );
                set_if_empty(&mut out.token_url, "https://auth.x.ai/oauth2/token");
                set_if_empty(&mut out.client_id, "b1a00492-073a-47ea-816f-4c329264a828");
                set_if_empty(
                    &mut out.scope,
                    "openid profile email offline_access grok-cli:access api:access",
                );
            }
            "openrouter" => {
                if out.preset.trim().is_empty() {
                    out.preset = "openrouter".to_string();
                }
                set_if_empty(&mut out.authorize_url, "https://openrouter.ai/auth");
                set_if_empty(&mut out.token_url, "https://openrouter.ai/api/v1/auth/keys");
            }
            "github-copilot" | "copilot" => {
                out.preset = "github-copilot".to_string();
                set_if_empty(
                    &mut out.device_authorization_url,
                    "https://github.com/login/device/code",
                );
                set_if_empty(
                    &mut out.token_url,
                    "https://github.com/login/oauth/access_token",
                );
                set_if_empty(&mut out.client_id, "Iv1.b507a08c87ecfe98");
                set_if_empty(&mut out.scope, "read:user");
                set_if_empty(
                    &mut out.copilot_token_url,
                    "https://api.github.com/copilot_internal/v2/token",
                );
            }
            _ => {}
        }
    }

    fn apply_region_presets(out: &mut Self) {
        match out.preset_name().as_str() {
            "workbuddy" | "workbuddy-cn" => {
                // WorkBuddy's browser authorization has no OAuth client id and
                // no token URL in the RFC 8628 sense; the CLI polls its plugin
                // endpoint with a state value. `region` selects the deployment.
                out.preset = "workbuddy".to_string();
                if out.region.trim().is_empty() {
                    out.region = "cn".to_string();
                }
            }
            "glm-coding-plan" | "glm" | "zcode" => {
                // ZCode's CLI authorization also has no RFC 6749 endpoints: the
                // CLI opens a flow id, the browser approves it, and the CLI polls
                // for the OAuth access token before exchanging it for a Coding
                // Plan key. `region` selects the deployment.
                if out.region.trim().is_empty() {
                    out.region = "cn".to_string();
                }
                out.preset = if out.region.trim().eq_ignore_ascii_case("intl") {
                    "glm-coding-plan-intl".to_string()
                } else {
                    "glm-coding-plan".to_string()
                };
            }
            "glm-coding-plan-intl" | "glm-intl" | "zai" => {
                out.preset = "glm-coding-plan-intl".to_string();
                out.region = "intl".to_string();
            }
            "relayone" => {
                // An API-key line. Selecting the preset only gives the token
                // store a name; `h-agent auth login` reads H_AGENT_API_KEY once
                // and keeps it beside the OAuth tokens.
                out.preset = "relayone".to_string();
            }
            "opencode-zen" | "opencode" => {
                out.preset = "opencode-zen".to_string();
            }
            _ => {}
        }
    }

    /// `json` when the token endpoint speaks JSON instead of form encoding.
    /// Anthropic's OAuth endpoints do; the others use form encoding.
    pub fn token_style(&self) -> String {
        self.token_style.trim().to_ascii_lowercase()
    }
}
