//! The wire types shared by the server and the browser UI.
//!
//! Layer L2. This file is the frozen Rust half of `forge-go/internal/protocol/
//! protocol.go`; the Go tree is the oracle, and `forge-go/web/src/api/
//! protocol.ts` is generated from the same shapes. Nothing here touches the
//! filesystem, the log or the network — changing a field here is changing a
//! published contract and must be made in the Go oracle first.
//!
//! Two rules that are easy to break by accident:
//!   - An optional member is omitted, never sent as null. Every Option field
//!     therefore carries `skip_serializing_if = "Option::is_none"`.
//!   - Timestamps are integer Unix epoch milliseconds, never ISO strings and
//!     never floats (a float cannot represent every i64 millisecond).

#![forbid(unsafe_op_in_unsafe_fn)]

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Protocol version carried in `X-H-Agent-Protocol` and in every server-sent
/// WebSocket frame. A client that does not know this number must refuse the
/// connection rather than guess.
pub const VERSION: u8 = 1;
/// Header used by a client to state the protocol it speaks; echoed on responses.
pub const HEADER_VERSION: &str = "X-H-Agent-Protocol";
/// Makes `POST /messages` retry-safe: a replay must not append a second message.
pub const IDEMPOTENCY_KEY_HEADER: &str = "Idempotency-Key";

/// Stable error identifiers. A client branches on the code, a human reads the
/// message. Adding a code is additive; renaming one is not.
pub mod code {
    pub const BAD_REQUEST: &str = "bad_request";
    pub const UNAUTHORIZED: &str = "unauthorized";
    pub const FORBIDDEN: &str = "forbidden";
    pub const NOT_FOUND: &str = "not_found";
    pub const CONFLICT: &str = "conflict";
    pub const UNSUPPORTED_MEDIA: &str = "unsupported_media_type";
    pub const UNPROCESSABLE: &str = "unprocessable_entity";
    pub const PRECONDITION_FAILED: &str = "precondition_required";
    pub const METHOD_NOT_ALLOWED: &str = "method_not_allowed";
    /// A route exists in this build but this process was not wired for it.
    pub const NOT_IMPLEMENTED: &str = "not_implemented";
    /// The one code whose response also carries a header: `Retry-After` is the
    /// only thing a client can act on, and deriving it from a message string
    /// would make the contract prose load-bearing.
    pub const RATE_LIMITED: &str = "rate_limited";
    pub const INTERNAL: &str = "internal_error";
    pub const LOG_READ_FAILED: &str = "log_read_failed";
}

/// Session status values. Derived from the log, never stored.
pub mod status {
    pub const IDLE: &str = "idle";
    pub const RUNNING: &str = "running";
    pub const AWAITING_APPROVAL: &str = "awaiting_approval";
    pub const ENDED: &str = "ended";
    pub const ABORTED: &str = "aborted";
}

/// The same two words appear in the `approval/decision` event payload.
pub mod decision {
    pub const ALLOW: &str = "allow";
    pub const DENY: &str = "deny";
}

/// WebSocket frame kinds. The discriminator is always `kind`.
///
/// The event stream and the terminal share this vocabulary but never a socket:
/// `snapshot`/`event`/`delta` belong to `GET /api/sessions/{id}/stream`,
/// `run`/`cancel`/`start`/`output`/`exit`/`denied` to
/// `GET /api/sessions/{id}/terminal`. A client that meets an unknown kind on
/// either socket ignores that frame instead of guessing.
pub mod kind {
    pub const SNAPSHOT: &str = "snapshot";
    pub const EVENT: &str = "event";
    pub const DELTA: &str = "delta";
    pub const ERROR: &str = "error";
    pub const PING: &str = "ping";
    pub const PONG: &str = "pong";
    /// Client to server: run the command line in `cwd`.
    pub const RUN: &str = "run";
    /// Client to server: stop the command that is running, if any.
    pub const CANCEL: &str = "cancel";
    /// Server to client: the command was accepted and a process is starting.
    pub const START: &str = "start";
    /// Server to client: bytes the process wrote, already split on a character
    /// boundary so `text` is never half a UTF-8 sequence.
    pub const OUTPUT: &str = "output";
    /// Server to client: the process ended (or was cancelled); `exit` is the
    /// last frame a client needs before it may enable its input again.
    pub const EXIT: &str = "exit";
    /// Server to client: the request was refused and nothing ran.
    pub const DENIED: &str = "denied";
}

/// Attachment kinds accepted by `POST /messages`.
pub mod attachment_kind {
    pub const FILE: &str = "file";
    pub const IMAGE: &str = "image";
    pub const AUDIO: &str = "audio";
    pub const VIDEO: &str = "video";
    pub const DIFF: &str = "diff";
}

/// `GET /healthz` with a valid token. Unauthenticated callers get only
/// `status` and `protocol`; no disk access either way: it claims only that the
/// process is alive, not that a provider is reachable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Health {
    pub status: String,
    pub protocol: u8,
    pub version: String,
    #[serde(rename = "uptimeMs")]
    pub uptime_ms: i64,
}

/// One row of `GET /api/sessions`, and the body of `POST /api/sessions`.
/// It deliberately carries no transcript.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: String,
    /// 会话标题，由服务端从日志折出：第一条压完空白后非空的 `user/message`
    /// 文本，连续空白压成一个空格，按字符截到 60 个，超出补 `…`。空串意味着
    /// 日志里还没有用户消息——序列化时整个键省略，HTTP 面的旧 golden 与旧
    /// 客户端看到的字节因此不变；客户端这时应退回显示 id，而不是编一个标签。
    /// 它只属于 HTTP 面：WS 快照的会话对象是冻结形状，见 `StreamSession`。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(rename = "createdAt")]
    pub created_at: i64,
    #[serde(rename = "updatedAt")]
    pub updated_at: i64,
    pub status: String,
    #[serde(rename = "lastSeq")]
    pub last_seq: u64,
    pub turns: u32,
    pub workspace: String,
    pub model: String,
    /// True once the log carries a `session/archived` row.
    ///
    /// Omitted when false so every golden taken before this member existed keeps
    /// its bytes, and so the ordinary case costs no wire bytes. It is **not** a
    /// filter: an archived session still appears in the list, because archiving
    /// is a declaration that it starts no new work, not a statement that it is
    /// unreadable or gone (events-v1 §4.0, the three consequences of the record).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub archived: bool,
}

/// `GET /api/sessions/{id}`. `pending_approval` is omitted unless something is
/// actually waiting — an empty object would make a client think it can answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionDetail {
    #[serde(flatten)]
    pub summary: SessionSummary,
    #[serde(rename = "pendingApproval", skip_serializing_if = "Option::is_none")]
    pub pending_approval: Option<PendingApproval>,
    /// Questions asked with a bounded wait (`ask_user_question` + `waitMs`)
    /// that are still answerable after the turn moved on. They never block the
    /// session; answering one delivers the answer as a new user message.
    #[serde(
        rename = "pendingQuestions",
        default,
        skip_serializing_if = "Vec::is_empty"
    )]
    pub pending_questions: Vec<PendingApproval>,
    /// The capability pack in force, folded from the log. Omitted when the log
    /// recorded none: a client must not read an absent member as "general",
    /// because the default belongs to the process (events-v1 §4.0.14).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub workbench: String,
    /// The approval mode this session runs under, folded from `session/start`.
    /// Omitted for logs written before the field existed; such a session uses
    /// the process default, which the browser can read from the catalog.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub approve: String,
    /// The sandbox mode this session runs tools under, folded from
    /// `session/start.sandbox` and `sandbox/mode` rows. Omitted for logs written
    /// before the field existed; such a session uses the process default.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sandbox: String,
}

/// An `approval/request` with no matching `approval/decision`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingApproval {
    #[serde(rename = "approvalId")]
    pub approval_id: String,
    #[serde(rename = "callId")]
    pub call_id: String,
    pub tool: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(rename = "requestedAt")]
    pub requested_at: i64,
    #[serde(rename = "timeoutMs", skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<i64>,
    /// `"question"` when this approval is a question rather than a permission.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// True for a question that stays answerable after its foreground wait.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub timed: bool,
    /// The foreground wait in milliseconds, for timed questions.
    #[serde(rename = "waitMs", default, skip_serializing_if = "Option::is_none")]
    pub wait_ms: Option<i64>,
}

/// `GET /api/sessions`. `next_cursor` absent (not null) means the last page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionList {
    pub sessions: Vec<SessionSummary>,
    #[serde(rename = "nextCursor", skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// `POST /api/sessions`. Workspace must be an absolute existing directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateSessionRequest {
    pub workspace: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// The capability pack the session starts in. Absent means "the process's
    /// default", which is a process decision rather than a wire one: a client
    /// that sent `general` explicitly would be recording a choice nobody made.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workbench: Option<String>,
    /// The approval mode this session should run under. Absent takes the
    /// process default. The server refuses a mode the process did not offer, so
    /// a session can only narrow the startup decision.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approve: Option<String>,
}

/// `GET /api/workbenches`: every pack this process can offer, in catalog order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkbenchCatalog {
    pub workbenches: Vec<WorkbenchInfo>,
    /// Approval modes this process allows a new session to choose. Empty means
    /// the process did not expose the choice; a client must then omit `approve`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approvals: Vec<String>,
    /// The mode a create request that names none will run under. Empty when
    /// the process did not record one.
    #[serde(
        rename = "defaultApprove",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub default_approve: String,
}

/// One capability pack as the interface needs it.
///
/// The prompt body is deliberately absent. It is the reviewed instruction the
/// model runs under, not a UI concern, and shipping it to every page load would
/// put a prompt in browser caches that nobody asked to publish. `tools` and
/// `deny` are here because a card that claims a pack cannot run commands has to
/// be checkable against what it actually declares.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkbenchInfo {
    pub slug: String,
    pub name: String,
    pub description: String,
    pub emoji: String,
    /// `none`, `files`, `terminal` or `manuscript`: the dock page this pack
    /// opens. A hint about layout, never a permission.
    pub dock: String,
    pub tabs: Vec<String>,
    pub tools: Vec<String>,
    pub deny: Vec<String>,
    /// MCP servers this pack may expose. Empty means every configured server.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp: Vec<String>,
    pub skills: Vec<String>,
    pub experts: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ptc_root: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// True for the packs compiled into the binary. A built-in can be overlaid by
    /// a user pack of the same slug, and then this is false: the card must not
    /// claim a file is shipped when the operator wrote it.
    pub builtin: bool,
    /// Where the pack was read from, so "open its file" can go somewhere real.
    pub path: String,
}

/// One pack with the fields the editor needs, including the prompt body.
///
/// The catalog deliberately omits `prompt`; this shape is returned only by
/// `GET /api/workbenches/{slug}` for the editor that asked for that pack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkbenchDetail {
    pub slug: String,
    pub name: String,
    pub description: String,
    pub emoji: String,
    pub dock: String,
    pub tabs: Vec<String>,
    pub tools: Vec<String>,
    pub deny: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp: Vec<String>,
    pub search: bool,
    pub core: Vec<String>,
    pub skills: Vec<String>,
    pub experts: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<String>,
    /// Resolved preset plugins: what each contributes and which tools it surfaces.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugin_details: Vec<WorkbenchPluginDetail>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ptc_root: bool,
    pub model: String,
    /// The system prompt, verbatim (the pack body, without plugin sections).
    pub prompt: String,
    /// The final persona prompt after plugin sections are appended.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub resolved_prompt: String,
    pub builtin: bool,
    pub path: String,
}

/// One plugin in a mode's configuration view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkbenchPluginDetail {
    pub id: String,
    pub name: String,
    pub description: String,
    pub tools: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// Where the plugin comes from: `builtin` for a compiled-in preset module,
    /// `process` for an installed stdio plugin, `ui` for a legacy UI-only
    /// plugin, or `missing` when the mode names a plugin that is not installed.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
    /// `ready` or `missing`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub status: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub permissions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui: Option<PluginUi>,
}

/// `GET /api/workbenches/{slug}/plugins`: the graphical editor for one mode's
/// `plugins.json`. Every external plugin the mode lists gets a card, including
/// ones that are not installed yet (their `status` is `missing`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkbenchPluginsConfig {
    pub slug: String,
    pub path: String,
    pub plugins: Vec<WorkbenchPluginConfig>,
}

/// One mode-level plugin configuration entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkbenchPluginConfig {
    pub id: String,
    pub name: String,
    pub description: String,
    /// `ready` or `missing`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub status: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
    /// Permissions the plugin's own `plugin.json` declares; the mode can only
    /// narrow this set, never widen it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declared_permissions: Vec<String>,
    /// `None` means the plugin keeps every permission it declared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<Vec<String>>,
    #[serde(default)]
    pub config: Value,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

/// `PUT /api/workbenches/{slug}/plugins`: the complete replacement list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkbenchPluginsDraft {
    #[serde(default)]
    pub plugins: Vec<WorkbenchPluginConfigDraft>,
}

/// One entry in a `plugins.json` save request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkbenchPluginConfigDraft {
    pub id: String,
    #[serde(default)]
    pub config: Value,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub permissions: Option<Vec<String>>,
}

/// An iframe panel an installed plugin contributes to the workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginUi {
    /// Entry page relative to the plugin's `ui/` directory.
    pub entry: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// Opaque fingerprint of every file under `ui/`. It changes when a panel
    /// asset changes so an open iframe can reload in place; older payloads and
    /// hand-written manifests can omit it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub revision: String,
}

/// A same-origin native client module an installed plugin contributes. The host
/// serves `entry` (and any relative imports) from the plugin's `client/`
/// directory; `css` is optional and loaded alongside the module.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginClient {
    /// Entry module relative to the plugin's `client/` directory.
    pub entry: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub css: String,
    /// Opaque fingerprint of every file under `client/`. A changed revision
    /// makes the Web runtime unload the previous module/CSS generation and
    /// import the new one through a revisioned URL.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub revision: String,
}

/// One entry in `GET /api/plugins`: every capability package this host can
/// see, whether or not a mode currently composes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    /// `builtin`, `process`, `ui` or `market`.
    pub source: String,
    /// `ready`, `missing` or `error`.
    pub status: String,
    /// Whether the host loads this plugin globally (`config.json`
    /// `plugins.enabled`). Built-in and UI-only entries are always `true`:
    /// they have no process switch.
    #[serde(default)]
    pub enabled: bool,
    pub description: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
    /// Optional upstream/project page declared by the plugin manifest.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub homepage: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    /// Slash commands contributed by the plugin (`commands` in plugin.json,
    /// written by `plugin import` for external commands).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<PluginCommandInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub permissions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui: Option<PluginUi>,
    /// Optional native client module contribution (`contributes.client`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<PluginClient>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
}

/// One slash command exposed by a plugin. Selecting it in the composer inserts
/// a prompt that asks the model to run `tool` (the adapter's `command_<slug>`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginCommandInfo {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argument_hint: Option<String>,
    pub tool: String,
}

/// `GET /api/plugins`: the host's plugin catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginCatalog {
    pub plugins: Vec<PluginInfo>,
    /// Manifests that could not be read, as `path: reason`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
    /// How many modes or plugin entries reloaded.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// `POST /api/plugins/{name}/call`: one tool result from an installed process
/// plugin. `is_error` is a tool that ran and reported a problem; transport or
/// lifecycle failures arrive as HTTP errors.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginCallReply {
    pub output: String,
    pub is_error: bool,
}

/// The editable fields of one agent definition.
///
/// This is the workbench pack format seen from a form: a new pack is written to
/// the first configured root as `WORKBENCH.md`, and the same shape updates an
/// existing one. `path` and `builtin` are facts about the file, never client
/// input, so they are absent here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkbenchDraft {
    pub slug: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub emoji: String,
    #[serde(default = "default_dock")]
    pub dock: String,
    #[serde(default)]
    pub tabs: Vec<String>,
    pub tools: Vec<String>,
    #[serde(default)]
    pub deny: Vec<String>,
    #[serde(default)]
    pub mcp: Vec<String>,
    #[serde(default)]
    pub search: bool,
    #[serde(default)]
    pub core: Vec<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub experts: Vec<String>,
    #[serde(default)]
    pub plugins: Vec<String>,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub prompt: String,
}

fn default_dock() -> String {
    "none".to_string()
}

/// `POST /api/sessions/{id}/workbench`. Requires `Idempotency-Key`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwitchWorkbenchRequest {
    pub workbench: String,
}

/// 201 from the switch route: the row is already in the log before this is sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwitchWorkbenchResponse {
    #[serde(rename = "sessionId")]
    pub session_id: String,
    pub workbench: String,
    /// The pack in force before this row. Absent when the log recorded none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// The seq of the appended `workbench/switch` row.
    pub seq: u64,
}

/// `POST /api/sessions/{id}/approve`. Requires `Idempotency-Key`.
///
/// The mode must be one this process exposed at startup; a wider one is refused
/// here, not clamped after the fact, so the log never records a promise the
/// process cannot keep.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetApproveRequest {
    pub approve: String,
}

/// 201 from the approve route: the row is already in the log before this is sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetApproveResponse {
    #[serde(rename = "sessionId")]
    pub session_id: String,
    pub approve: String,
    /// The mode in force before this row. Absent when the log recorded none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// The seq of the appended `session/approve` row.
    pub seq: u64,
}

/// One selectable permission preset: a sandbox mode and an approval mode
/// bundled under one name, the way the desktop product names them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionPreset {
    /// Stable option value (`workspace-write`, `danger-full-access`, …).
    pub value: String,
    /// Host-supplied display name. Clients localize the built-ins by `value`.
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The sandbox mode this preset selects.
    pub sandbox: String,
    /// The approval mode this preset selects.
    pub approve: String,
}

/// `GET /api/permissions`: the process-level catalog. Separate from session
/// history on purpose — options change with the process, the current value with
/// the session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionCatalog {
    pub presets: Vec<PermissionPreset>,
    #[serde(rename = "defaultPreset")]
    pub default_preset: String,
    /// The sandbox mode a session with nothing recorded starts in.
    #[serde(rename = "defaultSandbox")]
    pub default_sandbox: String,
    /// The approval mode a session with nothing recorded starts in.
    #[serde(rename = "defaultApprove")]
    pub default_approve: String,
}

/// `POST /api/sessions/{id}/permission`. `confirm` is required when the preset
/// widens the sandbox; it is the wire form of the risk gate the UI showed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetPermissionRequest {
    pub preset: String,
    #[serde(default)]
    pub confirm: bool,
}

/// The seqs appended by a permission switch. Either may be absent when the
/// preset left that knob unchanged; `None` means no row, not "unknown".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionChangeSeqs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approve: Option<u64>,
}

/// 201 (or 200 for a no-op / replay) from the permission route.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetPermissionResponse {
    #[serde(rename = "sessionId")]
    pub session_id: String,
    pub preset: String,
    pub sandbox: String,
    pub approve: String,
    pub seqs: PermissionChangeSeqs,
}

/// 200 from `POST /api/sessions/{id}/delete`: the log is gone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteSessionResponse {
    #[serde(rename = "sessionId")]
    pub session_id: String,
    /// Always true — a delete that did nothing answers 404 instead, so a client
    /// never has to guess whether its id was a typo.
    pub deleted: bool,
}

/// `POST /api/sessions/{id}/archive`. The reason is optional; when it is empty,
/// no `reason` member is written at all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveSessionRequest {
    #[serde(default)]
    pub reason: String,
}

/// 201 when a row was appended, 200 when the session was already archived.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveSessionResponse {
    #[serde(rename = "sessionId")]
    pub session_id: String,
    pub archived: bool,
    pub seq: u64,
}

/// `POST /api/sessions/{id}/rename`. Requires `Idempotency-Key`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenameSessionRequest {
    pub title: String,
}

/// 201 from the rename route: the row is in the log before this is sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenameSessionResponse {
    #[serde(rename = "sessionId")]
    pub session_id: String,
    /// The title as it will be folded: clipped and trimmed by the server, so a
    /// client that sent 200 characters is told which 60 were kept.
    pub title: String,
    /// The seq of the appended `session/renamed` row.
    pub seq: u64,
}

/// `POST /api/sessions/{id}/title`: ask the model for a fresh title from all
/// human prompts so far. Refused when the operator renamed the session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegenerateTitleResponse {
    #[serde(rename = "sessionId")]
    pub session_id: String,
    pub title: String,
    /// Seq of the appended `session/titled` row, or 0 when the response was
    /// superseded by a newer title before it could be written.
    pub seq: u64,
}

/// `POST /api/sessions/{id}/command`. Requires `Idempotency-Key`.
///
/// The body is the surface command as the composer saw it, but only the two
/// canonical commands this build knows are accepted: a command is not a place
/// to smuggle arbitrary text into the log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandRequest {
    pub command: String,
}

/// 201 from the command route: the `command/run` row is already in the log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandResponse {
    #[serde(rename = "sessionId")]
    pub session_id: String,
    pub command: String,
    pub name: String,
    /// The seq of the appended `command/run` row.
    pub seq: u64,
}

/// `POST /api/sessions/{id}/feedback`. Requires `Idempotency-Key`.
///
/// Feedback names the assistant message it is about by that message's seq. It
/// is an operator's verdict, not model history: the agent loop never reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedbackRequest {
    #[serde(rename = "targetSeq")]
    pub target_seq: u64,
    /// `like` or `dislike`; no other word is recorded.
    pub rating: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// 201 from the feedback route: the `feedback/record` row is in the log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedbackResponse {
    #[serde(rename = "sessionId")]
    pub session_id: String,
    #[serde(rename = "targetSeq")]
    pub target_seq: u64,
    pub rating: String,
    /// The seq of the appended `feedback/record` row.
    pub seq: u64,
}

/// 201 from `POST /api/sessions`: the new log already has `session/start` at 1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateSessionResponse {
    pub session: SessionSummary,
    #[serde(rename = "lastSeq")]
    pub last_seq: u64,
}

/// `POST /api/sessions/{id}/fork`: copy the parent through the event with
/// `atSeq` into a new session. `0` means "after the last completed turn".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForkSessionRequest {
    #[serde(default, rename = "atSeq")]
    pub at_seq: u64,
}

/// `GET /api/sessions/{id}/events`. Events are verbatim log values so the
/// server can never accidentally reshape history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventsPage {
    #[serde(rename = "sessionId")]
    pub session_id: String,
    pub from: u64,
    pub to: u64,
    #[serde(rename = "lastSeq")]
    pub last_seq: u64,
    pub events: Vec<Value>,
    #[serde(rename = "nextAfter")]
    pub next_after: u64,
    /// Every event type present in the session log, independent of the active
    /// `type`/`q` filter, so a filtered view can still offer the full picker.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub types: Option<Vec<String>>,
}

/// One entry of `PostMessageRequest.attachments`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
    /// What the client calls the file. Optional: a client that only sends
    /// bytes is still understood.
    #[serde(rename = "mediaType", skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// `POST /api/sessions/{id}/messages`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostMessageRequest {
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attachments: Option<Vec<Attachment>>,
    /// Plan mode for this turn: the model may look, not touch. Carried on the
    /// message rather than kept as session state because a mode that outlives
    /// the turn it was chosen for is a mode nobody asked for: the next message
    /// says what it wants, and a default of `false` keeps every existing client
    /// exactly where it was.
    #[serde(default)]
    pub plan: bool,
    /// `prompt`: durable `next-turn` inbox row + wake the resident agent;
    /// `queue`: DSH-style busy queue (requires a running turn);
    /// `steer`: durable `next-step` inbox row while running.
    /// Omitted keeps the legacy direct-turn path that writes `turn/start` +
    /// `user/message` synchronously.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
}

/// `PUT /api/sessions/{id}/file`: save an edited buffer.
///
/// `expectedSha256` is the digest `GET /api/sessions/{id}/file` handed back with
/// the body. When it is present the file must still hash to it, so an editor that
/// opened a file ten minutes ago cannot silently undo an agent that rewrote it.
/// Absent means "this is a new file, and I am not claiming to have read it".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileWriteRequest {
    pub path: String,
    pub text: String,
    #[serde(rename = "expectedSha256", skip_serializing_if = "Option::is_none")]
    pub expected_sha256: Option<String>,
}

/// What `POST /api/sessions/{id}/revert` asks for: one path, no body bytes.
///
/// Reverting takes no text because the bytes come from git, not from the caller.
/// That is also why it takes no digest: a digest would be the caller claiming to
/// know what the committed version holds, and the point of asking git is that
/// nobody has to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRevertRequest {
    pub path: String,
}

/// What a `user/message` event records about an attachment.
///
/// The body is not in the event: it lives under a name in the data
/// directory's blob store, and `GET /api/sessions/{id}/attachments/{id}`
/// serves it. A log line that carried a base64 body would be paid for by
/// every reader of the log — projection, fork, the index, the browser — and
/// could never be deleted, because the log is append-only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentRef {
    pub kind: String,
    /// 32 hex characters, the name in the data directory's blob store. Absent
    /// when the attachment names a path instead of carrying a body.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(rename = "mediaType", skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    /// What the file was called, for a human reading the transcript.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub bytes: u64,
    /// The workspace-relative path a `kind: "file"` attachment referred to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// 202 (accepted) or 200 (replay of the same `Idempotency-Key`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostMessageResponse {
    pub seq: u64,
    pub accepted: bool,
    pub deduplicated: bool,
}

/// `POST /api/sessions/{id}/steer`: text for the turn already running.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SteerRequest {
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SteerResponse {
    pub seq: u64,
    pub accepted: bool,
    pub deduplicated: bool,
}

/// 202 from `POST /api/sessions/{id}/cancel`. The loop writes `turn/end` later.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CancelResponse {
    pub cancelled: bool,
    pub seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalDecisionRequest {
    pub decision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalDecisionResponse {
    #[serde(rename = "approvalId")]
    pub approval_id: String,
    pub decision: String,
    pub seq: u64,
}

/// Machine-readable part of a failure. A client must not depend on `details`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct APIError {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

/// Envelope of every non-2xx body that has one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErrorResponse {
    pub error: APIError,
}

/// WS 快照里的会话对象：protocol-1 冻结的八个成员，刻意**不是**
/// `SessionSummary`/`SessionDetail`。`tests/conformance/cases/ws/` 的录制逐字节
/// 冻住了这个形状（法则 1：语料只读），所以后来加到 HTTP 面上的 `title`、
/// `workbench`、`pendingApproval` 都不许漏进快照——它们是展示元数据，客户端
/// 从 `GET /api/sessions/{id}` 拿，并在合并快照时保留（web/src/api/stream.ts）。
/// 快照只负责恢复锚点：status 与 lastSeq 以它为准。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamSession {
    pub id: String,
    #[serde(rename = "createdAt")]
    pub created_at: i64,
    #[serde(rename = "updatedAt")]
    pub updated_at: i64,
    pub status: String,
    #[serde(rename = "lastSeq")]
    pub last_seq: u64,
    pub turns: u32,
    pub workspace: String,
    pub model: String,
}

/// One struct per frame kind: an illegal field combination cannot be expressed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SnapshotFrame {
    pub kind: String,
    pub protocol: u8,
    #[serde(rename = "lastSeq")]
    pub last_seq: u64,
    pub session: StreamSession,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventFrame {
    pub kind: String,
    pub protocol: u8,
    pub event: Value,
}

/// Advisory text: the authoritative text is the `assistant/message` event.
///
/// `reasoning` is the same advisory channel for the model's thinking stream.
/// It is kept out of `text` so a client can render the thought in its own
/// disclosure instead of mistaking it for the answer. An empty string is
/// omitted on the wire, which keeps a server that never sends reasoning
/// byte-compatible with the old frame shape.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeltaFrame {
    pub kind: String,
    pub protocol: u8,
    pub turn: u32,
    pub step: u32,
    pub seq: u64,
    pub text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reasoning: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErrorFrame {
    pub kind: String,
    pub protocol: u8,
    pub fatal: bool,
    pub error: APIError,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PongFrame {
    pub kind: String,
    pub protocol: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PingFrame {
    pub kind: String,
}

/// `GET /api/sessions/{id}/terminal`, client to server: run one command line.
///
/// `command` is one line as a person typed it, handed to the platform shell by
/// the runner. `cwd` is relative to the session workspace and defaults to its
/// root; the server resolves it and refuses anything that escapes, so this field
/// can never name a directory the session does not own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalRunFrame {
    pub kind: String,
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

/// `GET /api/sessions/{id}/terminal`, client to server: stop the live command.
///
/// Cancelling costs no event of its own: the `terminal/end` line records
/// `cancelled: true`, so the log still says what happened without a second
/// write racing the one that does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalCancelFrame {
    pub kind: String,
}

/// `GET /api/sessions/{id}/terminal`, server to client: the command was accepted.
///
/// Sent before the process starts, so a client that never sees `start` knows
/// nothing ran.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalStartFrame {
    pub kind: String,
    pub protocol: u8,
    pub command: String,
    pub cwd: String,
}

/// `GET /api/sessions/{id}/terminal`, server to client: streamed output.
///
/// `stream` is `"stdout"` or `"stderr"`; `text` is always whole UTF-8
/// characters, because a reader that split a multi-byte character would show a
/// replacement glyph where the process wrote a letter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalOutputFrame {
    pub kind: String,
    pub protocol: u8,
    pub stream: String,
    pub text: String,
}

/// `GET /api/sessions/{id}/terminal`, server to client: the command is over.
///
/// The tails are the same bytes that reached `terminal/end`, bounded and
/// possibly marked truncated. `exitCode` is `-1` when nothing ran.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalExitFrame {
    pub kind: String,
    pub protocol: u8,
    #[serde(rename = "exitCode")]
    pub exit_code: i32,
    #[serde(rename = "durationMs")]
    pub duration_ms: i64,
    pub cancelled: bool,
    #[serde(rename = "stdoutTail")]
    pub stdout_tail: String,
    #[serde(rename = "stderrTail")]
    pub stderr_tail: String,
}

/// `GET /api/sessions/{id}/terminal`, server to client: the request was refused.
///
/// Nothing ran and no `terminal/run` was written; a refusal that left a log line
/// would make a denied click look like a command that ran.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalDeniedFrame {
    pub kind: String,
    pub protocol: u8,
    pub reason: String,
}

/// `GET /api/sessions/{id}/pty`, client to server: bytes typed into the shell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PtyInputFrame {
    pub kind: String,
    pub text: String,
}

/// `GET /api/sessions/{id}/pty`, client to server: resize the terminal grid.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PtyResizeFrame {
    pub kind: String,
    pub cols: u16,
    pub rows: u16,
}

/// `GET /api/sessions/{id}/pty`, client to server: end the shell process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PtyKillFrame {
    pub kind: String,
}

/// `GET /api/sessions/{id}/pty`, server to client: the shell process exists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PtyReadyFrame {
    pub kind: String,
    pub protocol: u8,
    pub pid: u32,
    pub cwd: String,
    pub cols: u16,
    pub rows: u16,
}

/// `GET /api/sessions/{id}/pty`, server to client: base64 merged PTY bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PtyOutputFrame {
    pub kind: String,
    pub protocol: u8,
    pub data: String,
}

/// `GET /api/sessions/{id}/pty`, server to client: the shell process ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PtyExitFrame {
    pub kind: String,
    pub protocol: u8,
    #[serde(rename = "exitCode")]
    pub exit_code: i32,
}

/// `GET /api/sessions/{id}/pty`, server to client: one frame was refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PtyDeniedFrame {
    pub kind: String,
    pub protocol: u8,
    pub reason: String,
}

/// 记忆的作用域。`global` 跨工作区，`project` 必须指名一个工作区，`session`
/// 只在一条会话里有效（标识放在 `workspace` 字段里，由工具自动填入当前会话 id）。
/// 这些词是线上契约，所以和别的词汇表一样住在这个文件里。
pub mod memory_scope {
    pub const GLOBAL: &str = "global";
    pub const PROJECT: &str = "project";
    pub const SESSION: &str = "session";
}

/// What a memory entry is. `Fact` is the default durable preference/constraint;
/// `Todo` marks an explicitly unfinished item that a later session should pick
/// up. Stored only when it is `Todo`, so old rows and ordinary facts stay
/// unchanged on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryKind {
    Fact,
    Todo,
}

impl MemoryKind {
    /// Parse the wire spelling. Empty means the default (`Fact`) is omitted.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "fact" => Some(Self::Fact),
            "todo" => Some(Self::Todo),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fact => memory_kind::FACT,
            Self::Todo => memory_kind::TODO,
        }
    }
}

/// Wire spellings of [`MemoryKind`].
pub mod memory_kind {
    pub const FACT: &str = "fact";
    pub const TODO: &str = "todo";
}

/// 一条活着的记忆，即 `<dataDir>/memory/memory.jsonl` 里一个 entry 行折叠之后的样子。
///
/// `v` 与 `seq` 是从盘上原样带过来的：客户端要能看见「第几行」，否则它无法解释
/// 为什么两条记忆的顺序是这样。`workspace` 对 global 作用域是空串（不是缺席）：
/// 一个键在有和没有之间摇摆，会让折叠出两种「同一个 global」。
/// `supersedes` 指向被这条记忆替换掉的旧条目：写入近义归并时，新行会显式带上它，
/// 旧条目随后的 forget 行仍然在盘上，读者能解释「为什么少了一条」。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryEntry {
    pub v: u8,
    pub seq: u64,
    pub id: String,
    pub ts: i64,
    pub scope: String,
    pub workspace: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes: Option<String>,
    /// The session that first stated this fact, when the writer knew it. Empty
    /// for entries written before provenance was recorded; never invented at
    /// read time.
    #[serde(
        default,
        rename = "sourceSession",
        skip_serializing_if = "Option::is_none"
    )]
    pub source_session: Option<String>,
    /// Writer's confidence in this fact, 0-100. Integer basis points rather than
    /// a float so the stored line and the wire answer compare exactly.
    #[serde(
        default,
        rename = "confidence",
        skip_serializing_if = "Option::is_none"
    )]
    pub confidence: Option<u8>,
    /// Unix milliseconds after which this memory is no longer live. Absent
    /// means the entry never expires.
    #[serde(default, rename = "expiresAt", skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    /// Absent means `fact`; `todo` marks an unfinished item to resume later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<MemoryKind>,
}

/// One entry's place in the review view: current, replaced by a correction,
/// explicitly forgotten, or past its TTL.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryRecordState {
    Current,
    Corrected,
    Forgotten,
    Expired,
}

/// A memory entry with provenance, scope and lifecycle state. History records
/// are evidence of what was believed before; only `Current` records are live
/// preferences/facts that recall may present as current.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryRecord {
    pub entry: MemoryEntry,
    pub state: MemoryRecordState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forgotten_at: Option<i64>,
    /// Unix ms at which a TTL-bearing entry stopped being live.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expired_at: Option<i64>,
    pub detail: String,
}

/// Read-only provenance review for one scope/workspace. `current` is the same
/// live set recall sees; `history` separates corrected/forgotten/expired
/// entries so old facts remain explainable without being recalled as current.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryReview {
    pub scope: String,
    pub workspace: String,
    pub current: Vec<MemoryRecord>,
    pub history: Vec<MemoryRecord>,
    pub path: String,
}

/// Why recall kept one entry in the answer. Serialized in kebab-case so the
/// panel can map each code to its own wording; the server never sends prose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MemoryRecallReason {
    /// The entry is live: neither forgotten, corrected nor expired.
    Current,
    /// The entry's scope/workspace matched the query that was asked.
    Scope,
    /// At least one query term appears in the entry text.
    QueryMatch,
    /// A query was given but none of its terms appear; kept below matches.
    NoQueryMatch,
    /// No query ranked the list, so newer entries come first.
    NewestFirst,
}

impl MemoryRecallReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::Scope => "scope",
            Self::QueryMatch => "query-match",
            Self::NoQueryMatch => "no-query-match",
            Self::NewestFirst => "newest-first",
        }
    }
}

/// How recall ordered [`MemoryExplain::entries`].
pub mod memory_order {
    /// Ranked by lexical term score, newest first on ties.
    pub const RELEVANCE: &str = "relevance";
    /// No query ranked the list; newest seq first.
    pub const NEWEST_FIRST: &str = "newest-first";
}

/// One recalled entry plus where it ranked and why it was kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryExplainEntry {
    pub entry: MemoryEntry,
    /// 1-based position in the recall order.
    pub rank: u64,
    /// Sum of matched term lengths; 0 when newest-first or nothing matched.
    pub score: u64,
    /// Query terms found in the entry text (lower-cased), in query order.
    pub matched_terms: Vec<String>,
    /// Why recall kept this entry; at least `current` and `scope`.
    pub reasons: Vec<MemoryRecallReason>,
}

/// `GET /api/memory/explain` 的答案：这一边在给定查询下怎样被召回、每条为什么在列。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryExplain {
    pub scope: String,
    pub workspace: String,
    pub query: String,
    /// `relevance` or `newest-first`; see [`memory_order`].
    pub order: String,
    pub entries: Vec<MemoryExplainEntry>,
}

/// `POST /api/memory/forget` 追加的那一行。
///
/// 它有自己的 `id`（这一行是新记录），`forget` 指向被忘记的那条 entry。把两者
/// 混成一个字段会让「谁忘了谁」在读日志时无法回答。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryForgetRow {
    pub v: u8,
    pub seq: u64,
    pub id: String,
    pub ts: i64,
    pub scope: String,
    pub workspace: String,
    pub forget: String,
}

/// `GET /api/memory` 的答案：折叠后的条目，以及这份文件在哪。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryList {
    pub entries: Vec<MemoryEntry>,
    pub path: String,
}

/// `POST /api/memory` 的请求体。`workspace` 缺省为空串，于是「漏了一个字段」
/// 和「显式说了空」是同一件事，判定只有一条：project 作用域下它必须非空。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryRememberRequest {
    pub scope: String,
    #[serde(default)]
    pub workspace: String,
    pub text: String,
    /// Optional provenance supplied by the UI or extractor. The server records
    /// it verbatim; it does not guess a session or a confidence.
    #[serde(
        default,
        rename = "sourceSession",
        skip_serializing_if = "Option::is_none"
    )]
    pub source_session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<u8>,
    /// Optional kind spelling (`fact` or `todo`). Kept as a string on the request so
    /// the route can answer 422 with an actionable message instead of a generic
    /// JSON parse error; the route validates and stores [`MemoryKind`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Optional lifetime in seconds (1 second to 365 days). The server stores
    /// the computed `expiresAt`; an expired entry stops being live and recalled.
    #[serde(
        default,
        rename = "ttlSeconds",
        skip_serializing_if = "Option::is_none"
    )]
    pub ttl_seconds: Option<u64>,
}

/// `POST /api/memory/forget` 的请求体，只有一个要忘记的 entry id。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryForgetRequest {
    pub id: String,
}

/// One entry that `POST /api/memory/compact` retires, and the entry left behind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgottenMemory {
    pub id: String,
    pub seq: u64,
    pub text: String,
    pub kept_id: String,
    pub kept_seq: u64,
    pub kept_text: String,
}

/// `POST /api/memory/compact` 的答案。
///
/// `dryRun` 为真时 `forgotten` 只是将要忘记的东西，文件一行都没有动；为假时那些
/// forget 行已经落盘。`considered` 是作用域里的活条目数，`kept` 是整理后剩下的条数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryCompactReport {
    pub dry_run: bool,
    pub considered: usize,
    pub kept: usize,
    pub forgotten: Vec<ForgottenMemory>,
    pub path: String,
}

/// `POST /api/memory/compact` 的请求体。
///
/// `dryRun` 为真时只回答会忘记哪些、保留哪些，不追加任何行。作用域语义与
/// `GET /api/memory` 一致：缺省的 `workspace` 对 global 无意义，对 project
/// 必须是工作区，对 session 必须是会话 id。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryCompactRequest {
    pub scope: String,
    #[serde(default)]
    pub workspace: String,
    #[serde(default)]
    pub dry_run: bool,
}

/// `POST /api/memory/purge` 的请求体。`dryRun` 只回答会抹掉多少条，不改写文件；
/// 实际运行会把该作用域里 forgotten / expired 的条目连同它们的 forget 标记行
/// 从 JSONL 里物理删除，并把剩余行的 `seq` 重新压成稠密序列。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryPurgeRequest {
    pub scope: String,
    #[serde(default)]
    pub workspace: String,
    #[serde(default)]
    pub dry_run: bool,
}

/// `POST /api/memory/purge` 的答案。`removed` 是被抹掉的记忆条目数，
/// `rows_removed` 是随之删掉的 JSONL 行数（含 forget 标记行），`kept` 是重写后
/// 文件里剩余的行数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryPurgeReport {
    pub scope: String,
    pub workspace: String,
    pub dry_run: bool,
    pub removed: usize,
    pub rows_removed: usize,
    pub kept: usize,
    pub path: String,
}

/// `GET /api/search` 的答案：所有会话日志里含查询文本的消息行。
///
/// `sessions` 是**真的读过**多少个会话文件，不是这台机器上有多少个会话。没有它，
/// `hits: []` 就分不清「扫过了，但没有」和「一个会话都没扫到」——前者该换个词再搜，
/// 后者该先去看数据目录，而两者的下一步完全不同。
///
/// `truncated` 表示**触到了 limit**，与 `GET /api/sessions/{id}/search`（api.md
/// §4.22）同一个口径：`hits: []` 配 `true` 的读法是「还没找到」，不是「没有」。
///
/// `diagnostics` 是读不了的会话文件，一行一条。一个坏文件是那条会话的诊断，不是
/// 整条路由的失败：一个人有十二个会话、其中一个 `.jsonl` 被写坏，他仍然必须看见
/// 另外十一个的结果。只有**一个都读不了**时路由才回 500——那时候空列表会谎称
/// 「没有这条消息」，而实际上这份构建根本没看过那些日志。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchReport {
    /// 查询原文（已去掉首尾空白）：让调用方确认它搜的是它以为的那几个字。
    pub query: String,
    /// 扫过多少个会话文件。
    pub sessions: usize,
    /// 触到上限了，所以这份答案不完整。
    pub truncated: bool,
    pub hits: Vec<SearchHit>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<String>,
}

/// 一条命中：哪条会话、第几行、哪类事件，以及命中位置前后的一小段原文。
///
/// 没有时间戳，也没有整段正文：这个面是给人用来**认出**一条会话的，正文由
/// `GET /api/sessions/{id}/events` 负责，在这里重复一遍只会让一次搜索变得很大。
/// `title` 读不到折叠标题时是空串，绝不编一个（api.md §4.2 同一口径），客户端这时
/// 应当退回显示 `sessionId`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    #[serde(rename = "sessionId")]
    pub session_id: String,
    pub title: String,
    /// 事件在它自己那条日志里的序号，稠密且从 1 开始：拿到它就能用
    /// `GET /api/sessions/{id}/events?after=` 把上下文读回来。
    pub seq: u64,
    /// `user/message` 或 `assistant/message`，即这条文本记在哪一类记录里。
    #[serde(rename = "type")]
    pub typ: String,
    pub snippet: String,
    /// 这条记录属于哪一轮；0 表示它不在任何一轮里（与事件信封同一口径）。
    pub turn: u32,
}

/// `todo_write` 一个条目的三种状态。
///
/// 这三个词是工具 JSON Schema 里的 enum，也就是线上契约：读者按它们分派，
/// 加一个词是加能力，改一个词是让历史里的行失去含义。
pub mod plan_status {
    pub const PENDING: &str = "pending";
    pub const IN_PROGRESS: &str = "in_progress";
    pub const COMPLETED: &str = "completed";
}

/// `GET /api/sessions/{id}/activity` 里一个工具调用的三种状态。
///
/// 只有三种，因为日志只支持三种结论：`tool/result` 说成功、说失败，或者根本没有。
/// `running` 是「没有配对的 result」，所以它同时覆盖「还在跑」和「进程半路死了」——
/// 它说的是「日志没有结论」，不是「一定还在跑」，谁把它读成后者谁就在谎报。
pub mod activity_state {
    pub const RUNNING: &str = "running";
    pub const OK: &str = "ok";
    pub const ERROR: &str = "error";
}

/// 当前计划里的一条。`status` 取 `plan_status` 的三个词之一。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanItem {
    pub text: String,
    pub status: String,
}

/// `GET /api/sessions/{id}/todos` 的答案。
///
/// `updated_at_seq` 是这份计划来自哪一条日志记录，`0` 表示这个会话从没写过计划。
/// 用序号而不是时间戳：`ts` 是墙钟，它不排序任何东西（事件封装的注释里写着），
/// 而「第几行」是读者唯一能拿来和别的记录对上的数字。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub todos: Vec<PlanItem>,
    pub updated_at_seq: u64,
}

/// 一个工具调用在这次活动里的样子。
///
/// 没有耗时成员：`tool/result` 的载荷里没有耗时，编一个出来就是编数据。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityCall {
    pub call_id: String,
    /// 调用时模型写的工具名，例如 `fs.read`。result 不改写它：一次调用只有一个名字。
    pub tool: String,
    /// 取 `activity_state` 的三个词之一。
    pub state: String,
    /// `tool/call` 落在第几轮。0 表示这条记录不在任何一轮里——不是正常路径，
    /// 但读一份手改过的日志的人不该被它绊倒。
    pub turn: u32,
    /// `tool/call` 自己的序号，也是这份列表的排序键。
    pub seq: u64,
}

/// `GET /api/sessions/{id}/activity` 的答案：按 `seq` 降序，最新的在前。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Activity {
    pub calls: Vec<ActivityCall>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optional_members_are_omitted_not_null() {
        let value = serde_json::to_value(SessionList {
            sessions: vec![],
            next_cursor: None,
        })
        .unwrap();
        assert_eq!(value, serde_json::json!({"sessions": []}));
    }

    #[test]
    fn a_memory_entry_round_trips_with_the_members_the_store_writes() {
        // 客户端读的是这一组键；盘上的行也是这一组键，多一个少一个都会让
        // 「读回来的就是写下去的那一条」变成一句需要验证的话。
        let entry = MemoryEntry {
            v: 1,
            seq: 3,
            id: "abc".into(),
            ts: 1_700_000_000_000,
            scope: memory_scope::GLOBAL.into(),
            workspace: String::new(),
            text: "先读 AGENTS.md".into(),
            supersedes: None,
            source_session: None,
            confidence: None,
            expires_at: None,
            kind: None,
        };
        let value = serde_json::to_value(&entry).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "v": 1, "seq": 3, "id": "abc", "ts": 1_700_000_000_000i64,
                "scope": "global", "workspace": "", "text": "先读 AGENTS.md"
            })
        );
        let back: MemoryEntry = serde_json::from_value(value).unwrap();
        assert_eq!(back, entry);
    }

    #[test]
    fn a_memory_entry_can_name_the_entry_it_replaced() {
        let entry = MemoryEntry {
            v: 1,
            seq: 4,
            id: "new".into(),
            ts: 1_700_000_000_001,
            scope: memory_scope::GLOBAL.into(),
            workspace: String::new(),
            text: "提交信息用中文".into(),
            supersedes: Some("old".into()),
            source_session: None,
            confidence: None,
            expires_at: Some(1_700_000_000_002),
            kind: None,
        };
        let value = serde_json::to_value(&entry).unwrap();
        assert_eq!(value["supersedes"], serde_json::json!("old"));
        assert_eq!(value["expiresAt"], serde_json::json!(1_700_000_000_002i64));
        let back: MemoryEntry = serde_json::from_value(value).unwrap();
        assert_eq!(back, entry);
    }

    #[test]
    fn a_todo_kind_is_written_and_an_ordinary_fact_omits_it() {
        let mut entry = MemoryEntry {
            v: 1,
            seq: 5,
            id: "todo".into(),
            ts: 1_700_000_000_003,
            scope: memory_scope::GLOBAL.into(),
            workspace: String::new(),
            text: "把剩下的导出做完".into(),
            supersedes: None,
            source_session: None,
            confidence: None,
            expires_at: None,
            kind: Some(MemoryKind::Todo),
        };
        let value = serde_json::to_value(&entry).unwrap();
        assert_eq!(value["kind"], serde_json::json!("todo"));
        let back: MemoryEntry = serde_json::from_value(value).unwrap();
        assert_eq!(back, entry);

        entry.kind = None;
        let value = serde_json::to_value(&entry).unwrap();
        assert!(value.get("kind").is_none());
        assert!(MemoryKind::parse(" Todo ").is_some());
        assert!(MemoryKind::parse("later").is_none());
    }

    #[test]
    fn a_memory_request_without_a_workspace_still_parses() {
        // 「漏了这个字段」与「显式说了空」是同一件事：判定只有一条，写在路由里。
        let request: MemoryRememberRequest = serde_json::from_value(
            serde_json::json!({ "scope": "global", "text": "x", "ttlSeconds": 60 }),
        )
        .unwrap();
        assert_eq!(request.workspace, "");
        assert_eq!(request.ttl_seconds, Some(60));
    }

    #[test]
    fn a_session_detail_flattens_the_summary() {
        let detail = SessionDetail {
            summary: SessionSummary {
                id: "s_test".into(),
                title: String::new(),
                created_at: 1,
                updated_at: 2,
                status: status::IDLE.into(),
                last_seq: 1,
                turns: 0,
                workspace: "/tmp".into(),
                model: "m".into(),
                archived: false,
            },
            pending_approval: None,
            pending_questions: Vec::new(),
            workbench: String::new(),
            approve: String::new(),
            sandbox: "workspace-write".into(),
        };
        let value = serde_json::to_value(&detail).unwrap();
        assert_eq!(value["id"], "s_test");
        assert_eq!(value["lastSeq"], 1);
        assert!(value.get("pendingApproval").is_none());
        // 空标题必须整个键缺席：旧 golden 的字节不能因为新增字段而改变。
        assert!(value.get("title").is_none());
        // 没有审批记录时同样不能凭空多出一个键。
        assert!(value.get("approve").is_none());
    }

    #[test]
    fn a_set_title_flattens_into_the_detail_and_round_trips() {
        let detail = SessionDetail {
            summary: SessionSummary {
                id: "s_test".into(),
                title: "把登录页的报错改成中文".into(),
                created_at: 1,
                updated_at: 2,
                status: status::IDLE.into(),
                last_seq: 1,
                turns: 0,
                workspace: "/tmp".into(),
                model: "m".into(),
                archived: false,
            },
            pending_approval: None,
            pending_questions: Vec::new(),
            workbench: String::new(),
            approve: String::new(),
            sandbox: "workspace-write".into(),
        };
        let value = serde_json::to_value(&detail).unwrap();
        assert_eq!(value["title"], "把登录页的报错改成中文");
        let back: SessionDetail = serde_json::from_value(value).unwrap();
        assert_eq!(back, detail);
        // 旧日志折出的旧响应没有 title 键，反序列化必须仍然成立。
        let legacy = serde_json::json!({
            "id": "s_old", "createdAt": 1, "updatedAt": 2, "status": "idle",
            "lastSeq": 1, "turns": 0, "workspace": "/tmp", "model": "m"
        });
        let old: SessionSummary = serde_json::from_value(legacy).unwrap();
        assert_eq!(old.title, "");
    }
}
