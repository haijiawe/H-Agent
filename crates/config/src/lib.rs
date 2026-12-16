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

use agent_core::{Error, ErrorKind, Result};
use serde::{Deserialize, Serialize};

pub mod subscription;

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

/// `cache.providers[].mode` names. They mirror `agent_llm::CacheMode`, which
/// this crate cannot import (L0 must not know the LLM crate).
pub const CACHE_MODE_AUTOMATIC: &str = "automatic";
/// The client marks the break points itself.
pub const CACHE_MODE_EXPLICIT: &str = "explicit";
/// Nothing was measured; the conservative answer.
pub const CACHE_MODE_UNKNOWN: &str = "unknown";

/// `cache.providers[].scope` names, mirroring `agent_llm::CacheScope`.
pub const CACHE_SCOPE_SHARED: &str = "shared";
/// One cache per credential: a second account over the same bytes misses.
pub const CACHE_SCOPE_ACCOUNT: &str = "account";
/// Nothing was measured.
pub const CACHE_SCOPE_UNKNOWN: &str = "unknown";

/// Unusable `mcp.servers` entries, reported by [`Config::validate`] as a
/// distinct type.
///
/// The distinction is load-bearing: `agent doctor` must fail on a typo in an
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
    /// Which dialect the program speaks: empty or `"jsonl"` is this tree's own
    /// one-line protocol, `"acp"` is the Agent Client Protocol, and
    /// `"claude-code"` / `"codex"` drive that vendor's own one-shot CLI
    /// (`claude -p … --output-format stream-json`, `codex exec --json …`).
    /// Anything else is refused rather than guessed at, because these wires are
    /// not compatible with each other.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub protocol: String,
    /// ACP only: `"reject"` (the default) answers every permission request with
    /// `cancelled`, `"allow"` selects the first `allow_once` option the child
    /// offers. Ignored by `"jsonl"`, which has no permission channel.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub permission: String,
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
/// Unlike the expert roster, the four built-in packs are always reachable: they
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
}

impl Default for WebConfig {
    fn default() -> Self {
        WebConfig {
            max_resident_sessions: 64,
            resident_idle_secs: 1800,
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
        }
    }
}

/// One operator declaration. Field names mirror `agent_llm::CachePolicy`, and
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
}

/// User-level configuration stored in `$AGENT_HOME/config.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Config {
    /// Named preset of model/tool settings.
    pub profile: String,
    /// Default model id; empty means the profile decides.
    pub model: String,
    /// Wire dialect the LLM client speaks: `openai`, `anthropic`, `gemini`,
    /// `responses` or `codex`. Empty keeps the historical behaviour
    /// (`AGENT_PROVIDER`, then OpenAI-compatible). This names a protocol, not a
    /// vendor: a gateway can expose any of them.
    pub provider: String,
    /// Provider base URL. Empty falls back to `AGENT_BASE_URL`, then a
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

impl Default for PtcConfig {
    fn default() -> Self {
        Self {
            enabled: false,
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
}

/// Cross-session memory recall.
///
/// The notebook itself is a host concern (`agent-server` owns the file); this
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

/// One OpenAI-compatible embeddings endpoint.
///
/// `endpoint` and `model` must both be non-empty to enable it; an absent or
/// empty section keeps the lexical path. `apiKeyEnv` names the environment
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
    /// `agent auth login` store `AGENT_API_KEY`. Empty means a custom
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
                // store a name; `agent auth login` reads AGENT_API_KEY once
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
        self.apply_paths(raw.data_dir, raw.sandbox, raw.debug);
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
        self.apply_runtime(
            raw.cache,
            raw.verify,
            raw.context,
            raw.model_defaults,
            raw.oauth,
            raw.fallback,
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
        }
        if let Some(v) = store {
            if let Some(fsync) = v.fsync {
                self.store.fsync = fsync;
            }
        }
    }

    fn apply_runtime(
        &mut self,
        cache: Option<CacheConfig>,
        verify: Option<VerifyConfig>,
        context: Option<ContextConfig>,
        model_defaults: Option<Vec<ModelDefaultConfig>>,
        oauth: Option<OAuthConfig>,
        fallback: Option<Vec<FallbackRouteConfig>>,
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

    fn validate_search_and_oauth(
        &self,
        custom_ids: &std::collections::BTreeSet<String>,
    ) -> Result<()> {
        match self.search.provider.trim().to_ascii_lowercase().as_str() {
            "" | "json" | "generic" | "duckduckgo" | "ddg" | "bing" => {}
            other => {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!(
                        "config: invalid search.provider {other:?} (want json|duckduckgo|bing)"
                    ),
                ))
            }
        }
        if matches!(
            self.search.provider.trim().to_ascii_lowercase().as_str(),
            "json" | "generic"
        ) && self.search.endpoint.trim().is_empty()
        {
            return Err(Error::new(
                ErrorKind::Invalid,
                "config: search.provider is json but search.endpoint is empty",
            ));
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
    pub fn skill_roots(&self) -> Vec<String> {
        self.skills
            .roots
            .iter()
            .map(|root| expand_tilde(root))
            .collect()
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
        self.experts
            .roots
            .iter()
            .map(|root| expand_tilde(root))
            .collect()
    }

    /// Configured workbench roots with a leading `~` expanded, same rule as
    /// [`Config::expert_roots`].
    pub fn workbench_roots(&self) -> Vec<String> {
        self.workbench
            .roots
            .iter()
            .map(|root| expand_tilde(root))
            .collect()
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

/// `$AGENT_HOME` when set, else `~/.agent`.
///
/// There is no fallback to the retired name: 0.2.0 is a rename, not a
/// compatibility layer. Existing local sessions are test data, not a migration
/// obligation.
pub fn home_dir() -> Result<PathBuf> {
    if let Some(value) = nonempty_var("AGENT_HOME") {
        return Ok(PathBuf::from(value));
    }
    match user_home_dir() {
        Some(home) => Ok(home.join(".agent")),
        None => Err(Error::new(
            ErrorKind::NotFound,
            "config: locate home directory: no home directory in the environment",
        )),
    }
}

/// The operating system's user home, independent of `AGENT_HOME`.
///
/// `~` in a skill root means the user's home as the shell means it; using
/// `home_dir()` there would expand it to `$AGENT_HOME`, which is a different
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
    search: Option<SearchConfig>,
    memory: Option<MemoryConfig>,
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
}
