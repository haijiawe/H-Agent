//! Control of a running child or a team dispatch.
//!
//! Two actions cross a process boundary:
//!
//! * prompting an existing continuable child (`h-agent subagent prompt`), and
//! * dispatching or stopping `h-agent team run`.
//!
//! The server owns the HTTP shape and the policy checks it can make from the
//! logs; the CLI owns the process runner because this crate must not depend on
//! the provider or on `h-agent-exec`. A server embedded without a CLI answers
//! `501` rather than pretending it can start a model.
//!
//! Interrupt is the exception: the cancel file is written directly in
//! [`crate::server`] after the parent/child relation is checked here, because
//! that is a file write, not a process start.

use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

pub use h_agent_protocol::PluginCallReply;
use h_agent_protocol::{
    PluginCatalog, WorkbenchDetail, WorkbenchDraft, WorkbenchInfo, WorkbenchPluginsConfig,
    WorkbenchPluginsDraft,
};

/// A prompt for an existing continuable child.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptRequest {
    pub text: String,
}

/// The accepted answer to `POST .../subagents/{child}/prompt`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptReply {
    pub child: String,
    pub accepted: bool,
}

/// `POST /api/teams`: dispatch one roster team over a fresh board.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamDispatchRequest {
    pub team: String,
    #[serde(default)]
    pub max_parallel: Option<usize>,
}

/// The accepted answer to a team dispatch. The board appears under
/// `<dataDir>/teams/<board>`; the caller polls `GET /api/teams` for its rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamDispatchReply {
    pub team: String,
    pub board: String,
    pub pid: u32,
    pub log: String,
}

/// `POST /api/teams/{board}/tasks`: enqueue one task on an existing board.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamEnqueueRequest {
    pub subject: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub blocked_by: Vec<String>,
    #[serde(default)]
    pub max_attempts: Option<u32>,
}

/// One board task, as the enqueue and per-task retry replies return it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamTaskReply {
    pub board: String,
    pub id: String,
    pub subject: String,
    pub status: String,
    pub owner: Option<String>,
    #[serde(rename = "blockedBy")]
    pub blocked_by: Vec<String>,
    #[serde(default, rename = "waitingOn")]
    pub waiting_on: Vec<String>,
    #[serde(default)]
    pub missing: Vec<String>,
    pub attempts: u32,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "lastError")]
    pub last_error: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "maxAttempts"
    )]
    pub max_attempts: Option<u32>,
    pub ready: bool,
}

/// The answer to `POST /api/teams/{board}/stop`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamStopReply {
    pub board: String,
    /// The process this server owns is gone. `false` with `requested:true`
    /// means the cancellation file was written for a run owned by another
    /// process, which is the only safe thing a restarted server can do.
    pub stopped: bool,
    /// A cancellation was requested, whether or not this process could observe
    /// the exit. A runner started with `--cancel-file` honours it at the next
    /// worker boundary.
    #[serde(default)]
    pub requested: bool,
}

/// One team in the CLI-owned roster.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamRosterEntry {
    pub slug: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub members: Vec<String>,
}

/// `GET /api/teams/roster`. The roots are display-only; the browser never
/// writes them or uses them as paths.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamRoster {
    #[serde(default)]
    pub roots: Vec<String>,
    #[serde(default)]
    pub teams: Vec<TeamRosterEntry>,
}

/// `GET /api/teams/{board}/log`. `truncated` means the file was larger than
/// the route's read bound and the operator should open it locally.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamLog {
    pub board: String,
    pub log: String,
    pub truncated: bool,
}

/// `POST /api/plugins/{name}/call`: run one tool exposed by an installed
/// process plugin on behalf of its own UI panel.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginCallRequest {
    pub tool: String,
    #[serde(default)]
    pub arguments: serde_json::Value,
}

/// `POST /api/plugins/import`: the same importer as `h-agent plugin import`.
/// `dryRun: true` inspects a package without writing anything; `force: true`
/// replaces a directory an earlier import created. `trustNativeUi: true` is
/// the explicit high-trust confirmation required to install a package whose
/// native UI module runs inside the host page realm.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginImportRequest {
    pub path: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default)]
    pub trust_native_ui: bool,
}

/// Optional body for `POST /api/plugins/{name}/enable` and
/// `POST /api/plugins/{name}/update`. It carries only the explicit high-trust
/// confirmation for packages that contribute a native host-page UI module.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginTrustRequest {
    #[serde(default)]
    pub trust_native_ui: bool,
}

/// Explainable compatibility verdict attached to plugin import/update replies.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginCompatibility {
    /// `native`, `declarative`, `compatible`, `subset` or `reference`.
    pub level: String,
    #[serde(default)]
    pub evidence: Vec<String>,
    #[serde(default)]
    pub gaps: Vec<String>,
    pub version_source: String,
    pub partial: bool,
}

/// One bounded prompt preview returned with a plugin import inspection.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginPromptPreview {
    pub kind: String,
    pub name: String,
    pub source: String,
    pub text: String,
    pub truncated: bool,
}

/// What `POST /api/plugins/import` planned or installed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginImportReply {
    pub name: String,
    pub version: String,
    pub description: String,
    pub plugin_dir: String,
    pub dry_run: bool,
    pub partial: bool,
    /// True when the package contributes a native same-origin UI module.
    #[serde(default)]
    pub native_ui: bool,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub files_truncated: bool,
    #[serde(default)]
    pub prompts: Vec<PluginPromptPreview>,
    #[serde(default)]
    pub prompts_truncated: bool,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub experts: Vec<String>,
    #[serde(default)]
    pub mcp_servers: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub skipped: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compatibility: Option<PluginCompatibility>,
}

/// What `POST /api/plugins/{name}/update` installed from the recorded source.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginUpdateReply {
    pub name: String,
    pub version: String,
    pub description: String,
    pub partial: bool,
    /// True when the installed package contributes a native same-origin UI module.
    #[serde(default)]
    pub native_ui: bool,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compatibility: Option<PluginCompatibility>,
}

/// One authenticated request under `/api/plugins/{name}/route/...`, forwarded
/// to a plugin that claims `httpRoutes` through `http/handle`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginRouteRequest {
    pub method: String,
    pub path: String,
    pub query: std::collections::BTreeMap<String, String>,
    pub headers: std::collections::BTreeMap<String, String>,
    pub body: String,
}

/// The plugin's full HTTP response for a route request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginRouteReply {
    pub status: u16,
    pub headers: std::collections::BTreeMap<String, String>,
    pub body: String,
}

/// Why a control action could not answer. Not found means "no such child or board".
pub use crate::route_problem::Problem;

/// `POST /api/sessions/{id}/pr/publish`: start `h-agent pr --publish` in the
/// background. An empty `token` means "use the one saved in the system
/// credential store"; a non-empty token is request-only and travels over the
/// child's stdin. Neither form is written to config, argv, the log or the
/// report.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrPublishRequest {
    pub repo: String,
    pub base: String,
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub draft: bool,
}

/// What the browser may know about the saved GitHub token. There is no token
/// field by construction: a status route that could echo the secret would undo
/// the store it reports on.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GithubCredentialStatus {
    pub available: bool,
    pub saved: bool,
    pub backend: String,
    pub note: String,
}

/// `POST /api/github/credential`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GithubCredentialRequest {
    #[serde(default)]
    pub token: String,
}

/// `GET /api/sessions/{id}/ci`: read PR review state, check-runs and workflow
/// runs using the saved GitHub credential. `reference` may be empty when `pr`
/// is set; the PR head then supplies the commit.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CiStatusRequest {
    pub repo: String,
    #[serde(default)]
    pub reference: String,
    #[serde(default)]
    pub pr: Option<u64>,
}

/// One check-run or legacy commit status row.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CiCheck {
    pub source: String,
    pub name: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conclusion: Option<String>,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub started_at: String,
    #[serde(default)]
    pub completed_at: String,
}

/// One GitHub Actions workflow run for the resolved commit.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CiRun {
    pub id: u64,
    pub name: String,
    pub event: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conclusion: Option<String>,
    pub branch: String,
    pub head_sha: String,
    pub url: String,
    pub created_at: String,
    pub updated_at: String,
}

/// One submitted pull-request review.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CiReview {
    pub author: String,
    pub state: String,
    pub submitted_at: String,
}

/// The pull request a status lookup resolved, including the review queue.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CiPullRequest {
    pub number: u64,
    pub title: String,
    pub state: String,
    pub draft: bool,
    pub merged: bool,
    pub url: String,
    pub branch: String,
    pub base: String,
    #[serde(default)]
    pub requested: Vec<String>,
    #[serde(default)]
    pub reviews: Vec<CiReview>,
}

/// The combined CI answer returned to the browser.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CiStatusReply {
    pub repo: String,
    pub reference: String,
    pub sha: String,
    pub branch: String,
    pub state: String,
    #[serde(default)]
    pub legacy_state: String,
    #[serde(default)]
    pub checks: Vec<CiCheck>,
    #[serde(default)]
    pub checks_truncated: bool,
    #[serde(default)]
    pub runs: Vec<CiRun>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<CiPullRequest>,
    pub fetched_at: i64,
}

/// `POST /api/sessions/{id}/ci/rerun`: request one workflow rerun. The route
/// only forwards after the body carries `confirm: true`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CiRerunRequest {
    pub repo: String,
    pub run_id: u64,
    #[serde(default)]
    pub failed_only: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CiRerunReply {
    pub repo: String,
    pub run_id: u64,
    pub failed_only: bool,
    pub accepted: bool,
}

/// `POST /api/sessions/{id}/ci/review`: submit one pull-request review. The
/// route only forwards after the body carries `confirm: true`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CiReviewRequest {
    pub repo: String,
    pub pr: u64,
    pub event: String,
    #[serde(default)]
    pub body: String,
}

/// `POST /api/sessions/{id}/ci/comment`: post one pull-request conversation
/// comment. The route only forwards after the body carries `confirm: true`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CiCommentRequest {
    pub repo: String,
    pub pr: u64,
    pub body: String,
}

/// `POST /api/sessions/{id}/ci/merge`: merge one pull request. The route only
/// forwards after the body carries `confirm: true`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CiMergeRequest {
    pub repo: String,
    pub pr: u64,
    #[serde(default)]
    pub method: String,
}

/// Receipt shared by review, comment and merge writes. `state` is the GitHub
/// review state, `created` for a comment, or `merged` / `not-merged`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CiActionReply {
    pub action: String,
    pub repo: String,
    pub pr: u64,
    pub state: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub sha: String,
    #[serde(default)]
    pub message: String,
}

/// What the browser gets once the publisher process has started.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrPublishReply {
    pub session: String,
    pub accepted: bool,
    /// Path of the publisher's stdout/stderr log.
    pub log: String,
}

/// `POST /api/sessions/{id}/subagents`: create one new child session.
///
/// The child is started as a separate `h-agent subagent start` process. It gets
/// its own builtin tool surface (the read-only set by default) inside the
/// session's workspace, so it can look at the workspace and cite real files; it
/// cannot write or execute unless the spawner names those tools. The reply says
/// what was started; the tree route shows the child and its own log.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentSpawnRequest {
    pub prompt: String,
    #[serde(default)]
    pub label: String,
    /// `"one-shot"` (the default when omitted) or `"continuable"`. A continuable
    /// child keeps its log open between turns, so an interruption, a spent token
    /// budget or a crash can be picked up again with another prompt; a one-shot
    /// child writes `session/end` and is finished for good.
    #[serde(default)]
    pub mode: String,
    /// `--tools` spec for the child: comma-separated builtin names, or the
    /// presets `read-only` / `none`. Empty means the default, `read-only`.
    #[serde(default)]
    pub tools: String,
    /// `--brief` handoff sheet (交接单) as a JSON object string. Empty means the
    /// child only gets `prompt`.
    #[serde(default)]
    pub brief: String,
}

/// The JSON body of `POST /api/sessions/{id}/subagents`.
///
/// `tools` is an array of builtin tool names (or the presets `read-only`,
/// `none`, `all`); the route validates it against this machine's builtin tool
/// list and turns it into the CLI's `--tools` spec. `brief` is the same
/// handoff object the `subagent` tool takes; unknown keys are refused here so a
/// typo does not silently drop the sheet, exactly like the delegation tool.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentSpawnBody {
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub tools: Option<Vec<String>>,
    #[serde(default)]
    pub brief: Option<serde_json::Value>,
}

/// What the browser gets once the child process has started.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentSpawnReply {
    pub session: String,
    pub child: String,
    pub name: String,
    pub accepted: bool,
    pub log: String,
}

/// One skill the scanner or the disabled scan found.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillEntry {
    pub name: String,
    pub description: String,
    pub root: String,
    pub dir: String,
    pub path: String,
    pub enabled: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillsReport {
    pub roots: Vec<String>,
    pub skills: Vec<SkillEntry>,
    /// Scanner warnings for the whole root set. They are data, not a failed
    /// request: a root that does not exist yet and one bad SKILL.md must stay
    /// visible without hiding the skills that did load.
    #[serde(default)]
    pub warnings: Vec<String>,
    /// Entries the scanner refused to load, with its own reason.
    #[serde(default)]
    pub skipped: Vec<String>,
}

/// One skill loaded for the inline editor. `body` excludes the frontmatter but
/// keeps the original markdown; the writer preserves the fields it does not
/// edit.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillDetail {
    pub name: String,
    pub description: String,
    pub body: String,
    pub root: String,
    pub dir: String,
    pub path: String,
    pub enabled: bool,
    /// Optional frontmatter fields the editor exposes. Unknown fields are still
    /// preserved on disk; this is only the editable common subset.
    #[serde(default)]
    pub advanced: SkillAdvanced,
}

/// Optional Agent Skills frontmatter fields. `None` means the key was absent,
/// which is different from `Some(false)`: clearing a field removes the line,
/// while setting it false writes an explicit false.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillAdvanced {
    #[serde(default)]
    pub argument_hint: String,
    #[serde(default)]
    pub user_invocable: Option<bool>,
    #[serde(default)]
    pub disable_model_invocation: Option<bool>,
    #[serde(default)]
    pub context: String,
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub allowed_tools: String,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub compatibility: String,
}

/// Create a new skill directory in one configured scan root. A missing root
/// means the first root; an explicit root must already be in `skills.roots`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillCreateRequest {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub root: String,
}

/// Open a skill in the desktop editor or file manager. `target` is `file` or
/// `folder`; the server resolves the path itself and never accepts a caller
/// supplied path.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillOpenRequest {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub target: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillOpenReply {
    pub name: String,
    pub target: String,
    pub path: String,
    pub opened: bool,
    pub message: String,
}

/// One tool advertised by a probed MCP server.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpTool {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// False when this server's allowedTools/deniedTools filters the tool out.
    /// Probes still list hidden tools so the operator can see what a rule hides.
    #[serde(default = "default_true")]
    pub allowed: bool,
}

fn default_true() -> bool {
    true
}

/// A real initialize + tools/list probe. `ok` is false for a disabled server,
/// a transport error, a timeout or a refused handshake; it is never inferred
/// from whether the config merely has a command or a URL.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpProbeReply {
    pub name: String,
    pub ok: bool,
    pub status: String,
    #[serde(default)]
    pub server_name: String,
    #[serde(default)]
    pub server_version: String,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub tools: Vec<McpTool>,
    #[serde(default)]
    pub elapsed_ms: u64,
}

/// Whether one HTTP server has a usable OAuth token. The token itself is never
/// returned; `expiresAt` is Unix seconds and zero means the server did not say.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpOAuthStatus {
    pub name: String,
    pub configured: bool,
    pub authorized: bool,
    #[serde(default)]
    pub expires_at: i64,
    #[serde(default)]
    pub token_path: String,
    #[serde(default)]
    pub error: String,
}

/// The connection fields every MCP server shape carries.
///
/// `McpEntry`, `McpInstallRequest` and `McpUpdateRequest` embed this with
/// `#[serde(flatten)]` so the wire format stays flat while the field list lives
/// once. `Deref` keeps `request.transport` reads working at call sites.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerFields {
    #[serde(default)]
    pub transport: String,
    #[serde(default)]
    pub command: Vec<String>,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub env: Vec<String>,
    #[serde(default)]
    pub headers: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub timeout_ms: i32,
    /// Remote tool names the bridge may expose; empty allows every tool.
    #[serde(default)]
    pub allowed_tools: Vec<String>,
    /// Remote tool names the bridge always hides.
    #[serde(default)]
    pub denied_tools: Vec<String>,
}

macro_rules! deref_server_fields {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl Deref for $ty {
                type Target = McpServerFields;

                fn deref(&self) -> &McpServerFields {
                    &self.config
                }
            }

            impl DerefMut for $ty {
                fn deref_mut(&mut self) -> &mut McpServerFields {
                    &mut self.config
                }
            }
        )+
    };
}

/// One configured MCP server. `problem` is the config validator's own line when
/// this entry cannot be dialled; an entry with a problem stays listed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpEntry {
    pub name: String,
    #[serde(flatten)]
    pub config: McpServerFields,
    /// True when this entry has an `oauth` section. The token state is a
    /// separate query; a configured server can still be unauthenticated.
    #[serde(default)]
    pub oauth: bool,
    pub enabled: bool,
    pub complete: bool,
    pub problem: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpReport {
    pub servers: Vec<McpEntry>,
}

/// Recent MCP connection attempts, newest first, capped by the config layer's
/// ring (`MCP_CONNECTION_LOG_LIMIT`). Entries never carry OAuth tokens or
/// header values.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpLogReport {
    #[serde(default)]
    pub entries: Vec<h_agent_config::MCPConnectionLogEntry>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MutationReply {
    pub name: String,
    pub enabled: bool,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillInstallRequest {
    #[serde(default)]
    pub from: String,
    #[serde(default)]
    pub rename: String,
    #[serde(default)]
    pub force: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpInstallRequest {
    #[serde(default)]
    pub name: String,
    #[serde(flatten)]
    pub config: McpServerFields,
}

/// Replace the editable fields of one MCP server. `new_name` moves the entry key
/// after a conflict check; `disabled` and `oauth` stay as the entry had them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpUpdateRequest {
    #[serde(default)]
    pub name: String,
    /// Empty keeps the current name. Non-empty renames the entry and is rejected
    /// when another server already uses that name.
    #[serde(default)]
    pub new_name: String,
    #[serde(flatten)]
    pub config: McpServerFields,
}

deref_server_fields!(McpEntry, McpInstallRequest, McpUpdateRequest);

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpImportCandidate {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub project: String,
    pub transport: String,
    #[serde(default)]
    pub command: Vec<String>,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default)]
    pub blocked: bool,
    #[serde(default)]
    pub reason: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpImportSource {
    pub kind: String,
    pub label: String,
    pub path: String,
    /// `missing`, `unreadable` or `read`.
    pub state: String,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub servers: Vec<McpImportCandidate>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpImportScan {
    pub sources: Vec<McpImportSource>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpImportRequest {
    /// Source kind, one of `codex`, `claude-code`, `kimi-code`, `zcode` or
    /// `antigravity`.
    #[serde(default)]
    pub from: String,
    /// Candidate ids from the scan; a server no longer present is skipped.
    #[serde(default)]
    pub ids: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpImportSkip {
    pub name: String,
    pub reason: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpImportReply {
    pub imported: Vec<String>,
    pub skipped: Vec<McpImportSkip>,
    pub message: String,
}

/// Edit one skill. `body` is the markdown after the frontmatter; omitted leaves
/// the body untouched. `new_name` moves the directory and updates both the
/// frontmatter name and the scanner-visible identity.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillUpdateRequest {
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub new_name: String,
    /// Omitted leaves the optional frontmatter fields alone; present replaces
    /// the common subset while keeping every unknown field on disk.
    #[serde(default)]
    pub advanced: Option<SkillAdvanced>,
}

/// Replace the ordered set of directories the skill scanner walks. Empty means
/// the default `<dataDir>/skills`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillRootsUpdateRequest {
    #[serde(default)]
    pub roots: Vec<String>,
}

/// One row in the local market. Installed rows and index rows share this shape:
/// the fields an index does not know stay empty, and the fields an install
/// record does not carry stay zero. A UI that receives a row can render it
/// without asking which endpoint produced it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketBundle {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tarball: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub platform: String,
    #[serde(default)]
    pub fits_this_host: bool,
    #[serde(default)]
    pub installed_at: String,
    #[serde(default)]
    pub files: usize,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub sha256: String,
    /// Origin metadata: what the index said, or what the install record kept.
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub homepage: String,
    #[serde(default)]
    pub kind: String,
    /// The index URL an installed bundle came from; empty when unknown.
    #[serde(default)]
    pub source: String,
    /// The key id claimed for the bundle; empty when unsigned.
    #[serde(default)]
    pub signed_by: String,
    /// `verified`, `unsigned`, `unknown-key`, `no-keyring`, `unusable-keyring`
    /// or `invalid`; an installed row is `verified` only when the record names
    /// the key that verified at install time.
    #[serde(default)]
    pub signature_status: String,
    /// On an installed row, the version a rollback would restore; empty when
    /// no replacement snapshot is kept.
    #[serde(default)]
    pub previous_version: String,
    /// Snapshots kept for rollback, newest first; empty on index rows.
    #[serde(default)]
    pub history: Vec<MarketHistoryEntry>,
}

/// One kept rollback snapshot of an installed bundle.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketHistoryEntry {
    pub id: String,
    pub version: String,
    #[serde(default)]
    pub replaced_at: String,
    #[serde(default)]
    pub replaced_by: String,
}

/// `POST /api/market/rollback` body. `snapshotId` is optional so older callers
/// that only send `name` still restore the newest kept snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketRollbackRequest {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub snapshot_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketReport {
    pub root: String,
    pub bundles: Vec<MarketBundle>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketSearchRequest {
    #[serde(default)]
    pub index: String,
    #[serde(default)]
    pub query: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketSearchReply {
    pub query: String,
    pub host: String,
    pub bundles: Vec<MarketBundle>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketInstallRequest {
    #[serde(default)]
    pub index: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub force: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketMutationReply {
    pub name: String,
    pub version: String,
    pub message: String,
}

/// The process-spawning half of the control routes. Implemented by `h-agent-cli`.
pub trait Admin: Send + Sync {
    /// Append one turn to an existing continuable child. The call returns once
    /// the child process has been started, not when the model answers.
    fn prompt_child(&self, parent: &str, child: &str, text: &str) -> Result<PromptReply, Problem>;

    /// Start one new child of `parent`. The caller has already chosen and
    /// recorded the child id and name; the implementation must use both. The
    /// child is `h-agent subagent start` run in the session's workspace with
    /// the read-only builtin tool set (and the receipt schema), so it can read
    /// and cite files without being able to write or execute.
    fn spawn_subagent(
        &self,
        parent: &str,
        child: &str,
        name: &str,
        request: &SubagentSpawnRequest,
    ) -> Result<SubagentSpawnReply, Problem>;

    /// Read the CLI-owned team roster. This is a scan of Markdown, not a
    /// process start; a server without a CLI still answers 501 rather than
    /// exposing a half roster.
    fn team_roster(&self) -> Result<TeamRoster, Problem>;

    /// Start `h-agent team run` on a fresh board and return before it finishes.
    fn dispatch_team(&self, request: &TeamDispatchRequest) -> Result<TeamDispatchReply, Problem>;

    /// Retry the pending tasks of an existing board with the same team. The
    /// completed tasks are skipped; a board this process cannot see is `NotFound`.
    fn retry_team(
        &self,
        board: &str,
        request: &TeamDispatchRequest,
    ) -> Result<TeamDispatchReply, Problem>;

    /// Stop a team run. A run owned by this process is signalled and, after a
    /// grace window, killed. A run owned by another process gets a cancellation
    /// file instead of a guessed pid; `stopped:false,requested:true` says so.
    fn stop_team(&self, board: &str) -> Result<TeamStopReply, Problem>;

    /// Enqueue one task on an existing board. Unknown blockers and dependency
    /// cycles are refused before the write; a board this process cannot see is
    /// `NotFound`.
    fn enqueue_team_task(
        &self,
        board: &str,
        request: &TeamEnqueueRequest,
    ) -> Result<TeamTaskReply, Problem>;

    /// Retry one failed task on an existing board. A task that is not `failed`,
    /// an exhausted attempt budget, or a missing id is a typed conflict or
    /// not-found rather than a generic failure.
    fn retry_team_task(&self, board: &str, id: &str) -> Result<TeamTaskReply, Problem>;

    /// Put one `in_progress` task back to `pending` and clear its owner, for
    /// operators taking over an old board whose worker died. Only `in_progress`
    /// is accepted; failed tasks use [`Self::retry_team_task`].
    fn reopen_team_task(&self, board: &str, id: &str) -> Result<TeamTaskReply, Problem>;

    /// Start `h-agent pr --publish` for one session. An empty request token uses
    /// the saved system credential; either token is passed on the child's stdin,
    /// and the implementation must not put it in argv or the log.
    fn publish_pr(
        &self,
        session: &str,
        request: &PrPublishRequest,
    ) -> Result<PrPublishReply, Problem>;

    /// Read PR review state, check-runs and workflow runs for one repository
    /// reference using the saved GitHub credential. A missing credential is a
    /// conflict; network and API failures are I/O problems.
    fn ci_status(&self, request: &CiStatusRequest) -> Result<CiStatusReply, Problem> {
        let _ = request;
        Err(Problem::Io(
            "CI status is not available in this process".to_string(),
        ))
    }

    /// Ask GitHub to rerun one workflow run. Callers must require explicit
    /// operator confirmation before reaching this method.
    fn ci_rerun(&self, request: &CiRerunRequest) -> Result<CiRerunReply, Problem> {
        let _ = request;
        Err(Problem::Io(
            "CI rerun is not available in this process".to_string(),
        ))
    }

    /// Submit one pull-request review. Callers must require explicit operator
    /// confirmation before reaching this method.
    fn ci_review(&self, request: &CiReviewRequest) -> Result<CiActionReply, Problem> {
        let _ = request;
        Err(Problem::Io(
            "pull-request review is not available in this process".to_string(),
        ))
    }

    /// Post one pull-request conversation comment. Callers must require
    /// explicit operator confirmation before reaching this method.
    fn ci_comment(&self, request: &CiCommentRequest) -> Result<CiActionReply, Problem> {
        let _ = request;
        Err(Problem::Io(
            "pull-request comment is not available in this process".to_string(),
        ))
    }

    /// Merge one pull request. Callers must require explicit operator
    /// confirmation before reaching this method.
    fn ci_merge(&self, request: &CiMergeRequest) -> Result<CiActionReply, Problem> {
        let _ = request;
        Err(Problem::Io(
            "pull-request merge is not available in this process".to_string(),
        ))
    }

    /// Whether a GitHub token is saved, without returning it.
    fn github_credential(&self) -> Result<GithubCredentialStatus, Problem>;

    /// Save or replace the GitHub token in the system credential store.
    fn set_github_credential(&self, token: &str) -> Result<GithubCredentialStatus, Problem>;

    /// Delete the saved GitHub token. The status reports what remains.
    fn remove_github_credential(&self) -> Result<GithubCredentialStatus, Problem>;

    /// Enabled and disabled skills under the configured roots.
    fn skills(&self) -> Result<SkillsReport, Problem>;

    /// Every agent definition (workbench pack) this process can run.
    ///
    /// The CLI owns the scanner because the server must not depend on the
    /// workbench crate; a server without a CLI falls back to the startup snapshot
    /// on `GET /api/workbenches` and answers 501 for every write.
    fn workbenches(&self) -> Result<Vec<WorkbenchInfo>, Problem> {
        Err(Problem::Io(
            "agent definitions are not available in this process".to_string(),
        ))
    }

    /// One definition with its prompt body, for the settings editor.
    fn workbench_detail(&self, _slug: &str) -> Result<WorkbenchDetail, Problem> {
        Err(Problem::Io(
            "agent definition editing is not available in this process".to_string(),
        ))
    }

    /// Write one definition as `WORKBENCH.md` and return the saved pack.
    fn save_workbench(&self, _draft: &WorkbenchDraft) -> Result<WorkbenchDetail, Problem> {
        Err(Problem::Io(
            "agent definition editing is not available in this process".to_string(),
        ))
    }

    /// Delete one user definition. A compiled-in pack is refused, not shadowed.
    fn delete_workbench(&self, _slug: &str) -> Result<MutationReply, Problem> {
        Err(Problem::Io(
            "agent definition editing is not available in this process".to_string(),
        ))
    }

    /// One mode's external plugin configuration (`plugins.json`) with every
    /// plugin listed by the mode, including missing ones.
    fn workbench_plugins(&self, _slug: &str) -> Result<WorkbenchPluginsConfig, Problem> {
        Err(Problem::Io(
            "mode plugin configuration is not available in this process".to_string(),
        ))
    }

    /// Validate and atomically replace one mode's `plugins.json`.
    fn save_workbench_plugins(
        &self,
        _slug: &str,
        _draft: &WorkbenchPluginsDraft,
    ) -> Result<WorkbenchPluginsConfig, Problem> {
        Err(Problem::Io(
            "mode plugin configuration is not available in this process".to_string(),
        ))
    }

    /// Every plugin this host can see: built-in preset modules, installed stdio
    /// packages and UI bundles. Discovery is read-only and starts no process.
    fn plugins(&self) -> Result<PluginCatalog, Problem> {
        Err(Problem::Io(
            "the plugin catalog is not available in this process".to_string(),
        ))
    }

    /// Rescan the plugin roots, publish a fresh capability epoch so the next
    /// turn rebuilds its tool surface and reloads plugin processes.
    fn reload_plugins(&self) -> Result<PluginCatalog, Problem> {
        Err(Problem::Io(
            "plugin reloading is not available in this process".to_string(),
        ))
    }

    /// Toggle a process or market plugin in `config.json` `plugins.enabled`.
    /// Built-in preset modules are composed by a mode; UI-only plugins are
    /// always served and have no process to stop. Enabling a plugin that
    /// contributes a native host-page UI module requires `trust_native_ui`.
    fn set_plugin_enabled(
        &self,
        _name: &str,
        _enabled: bool,
        _trust_native_ui: bool,
    ) -> Result<MutationReply, Problem> {
        Err(Problem::Io(
            "plugin toggling is not available in this process".to_string(),
        ))
    }

    /// Remove an installed process plugin package or a market bundle and drop
    /// its global switch. Built-in preset modules and UI-only panels are
    /// refused: a built-in belongs to a mode and a UI-only panel is not a
    /// package the host owns. The directory is deleted from disk (a market
    /// bundle only after its install record still verifies), the name is
    /// cleared from `plugins.enabled`, any cached plugin host is dropped and a
    /// fresh capability epoch is published.
    fn remove_plugin(&self, _name: &str) -> Result<MutationReply, Problem> {
        Err(Problem::Io(
            "plugin removal is not available in this process".to_string(),
        ))
    }

    /// Inspect or install a local plugin package with the same importer as
    /// `h-agent plugin import`. `dry_run: true` writes nothing and reports the
    /// planned package identity; `force: true` replaces a package an earlier
    /// import created. A real import rescans packs and bumps the capability
    /// epoch so the next turn sees the plugin.
    fn import_plugin(&self, _request: &PluginImportRequest) -> Result<PluginImportReply, Problem> {
        Err(Problem::Io(
            "plugin importing is not available in this process".to_string(),
        ))
    }

    /// Re-import an imported plugin package from the local source directory
    /// recorded in its `.h-agent-import.json`. Packages not installed by the
    /// importer are refused (`422`). Updating a package that contributes a
    /// native host-page UI module requires `trust_native_ui`.
    fn update_plugin(
        &self,
        _name: &str,
        _trust_native_ui: bool,
    ) -> Result<PluginUpdateReply, Problem> {
        Err(Problem::Io(
            "plugin updating is not available in this process".to_string(),
        ))
    }

    /// Call one tool on an installed process plugin for its own UI panel.
    /// Only process and market plugins are callable; built-in modules and
    /// static UI bundles have no plugin process behind them.
    fn call_plugin(
        &self,
        _name: &str,
        _request: &PluginCallRequest,
    ) -> Result<PluginCallReply, Problem> {
        Err(Problem::Io(
            "plugin tool calls are not available in this process".to_string(),
        ))
    }

    /// Forward one HTTP request to an installed plugin's own route namespace.
    fn plugin_route(
        &self,
        _name: &str,
        _request: &PluginRouteRequest,
    ) -> Result<PluginRouteReply, Problem> {
        Err(Problem::Io(
            "plugin HTTP routes are not available in this process".to_string(),
        ))
    }

    /// Read one skill's markdown body for the inline editor.
    fn skill_detail(&self, _name: &str) -> Result<SkillDetail, Problem> {
        Err(Problem::Io(
            "skill editing is not available in this process".to_string(),
        ))
    }

    /// Replace the directories the scanner walks.
    fn set_skill_roots(&self, _request: &SkillRootsUpdateRequest) -> Result<SkillsReport, Problem> {
        Err(Problem::Io(
            "skill root editing is not available in this process".to_string(),
        ))
    }

    /// Rename `SKILL.md` in either direction. Never deletes a skill.
    fn set_skill_enabled(&self, name: &str, enabled: bool) -> Result<MutationReply, Problem>;

    /// Edit name, description or body of one skill. A name change moves the
    /// directory; the body keeps everything after the frontmatter.
    fn update_skill(
        &self,
        _name: &str,
        _request: &SkillUpdateRequest,
    ) -> Result<MutationReply, Problem> {
        Err(Problem::Io(
            "skill editing is not available in this process".to_string(),
        ))
    }

    /// Copy one local directory into the first configured skill root.
    fn install_skill(&self, request: &SkillInstallRequest) -> Result<MutationReply, Problem>;

    /// Create a new `SKILL.md` directory in a configured root.
    fn create_skill(&self, _request: &SkillCreateRequest) -> Result<MutationReply, Problem> {
        Err(Problem::Io(
            "skill creation is not available in this process".to_string(),
        ))
    }

    /// Delete one skill directory within a configured root.
    fn delete_skill(&self, _name: &str) -> Result<MutationReply, Problem> {
        Err(Problem::Io(
            "skill deletion is not available in this process".to_string(),
        ))
    }

    /// Open `SKILL.md` or the skill directory in the desktop shell.
    fn open_skill(&self, _name: &str, _target: &str) -> Result<SkillOpenReply, Problem> {
        Err(Problem::Io(
            "opening a skill is not available in this process".to_string(),
        ))
    }

    /// Configured MCP servers, disabled ones included.
    fn mcp(&self) -> Result<McpReport, Problem>;

    /// Set `disabled` on one entry without deleting its command.
    fn set_mcp_enabled(&self, name: &str, enabled: bool) -> Result<MutationReply, Problem>;

    /// Replace the editable fields of one entry, preserving its identity and
    /// fields the settings panel does not expose.
    fn update_mcp(&self, _request: &McpUpdateRequest) -> Result<MutationReply, Problem> {
        Err(Problem::Io(
            "MCP editing is not available in this process".to_string(),
        ))
    }

    /// Add one server entry to `config.json`.
    fn install_mcp(&self, request: &McpInstallRequest) -> Result<MutationReply, Problem>;

    /// Delete one server entry.
    fn remove_mcp(&self, name: &str) -> Result<MutationReply, Problem>;

    /// Dial the server, initialize MCP and list its tools. This is a real
    /// probe, not a check of whether the config fields are non-empty.
    fn probe_mcp(&self, _name: &str) -> Result<McpProbeReply, Problem> {
        Err(Problem::Io(
            "MCP probing is not available in this process".to_string(),
        ))
    }

    /// Read recent MCP connection attempts, newest first. `limit == 0` returns
    /// every retained record.
    fn mcp_log(
        &self,
        _limit: usize,
    ) -> Result<Vec<h_agent_config::MCPConnectionLogEntry>, Problem> {
        Ok(Vec::new())
    }

    /// Read the MCP server entries other coding tools keep in their user
    /// configuration files. Credentials and headers are not included.
    fn scan_mcp_imports(&self) -> Result<McpImportScan, Problem> {
        Err(Problem::Io(
            "MCP import scanning is not available in this process".to_string(),
        ))
    }

    /// Add selected servers from one import source to `config.json`.
    fn import_mcp(&self, _request: &McpImportRequest) -> Result<McpImportReply, Problem> {
        Err(Problem::Io(
            "MCP import is not available in this process".to_string(),
        ))
    }

    /// Whether the optional OAuth section has a stored token.
    fn mcp_oauth_status(&self, _name: &str) -> Result<McpOAuthStatus, Problem> {
        Err(Problem::Io(
            "MCP OAuth is not available in this process".to_string(),
        ))
    }

    /// Start the browser OAuth flow in the background.
    fn start_mcp_oauth(&self, _name: &str) -> Result<MutationReply, Problem> {
        Err(Problem::Io(
            "MCP OAuth is not available in this process".to_string(),
        ))
    }

    /// Delete the stored OAuth token.
    fn logout_mcp_oauth(&self, _name: &str) -> Result<McpOAuthStatus, Problem> {
        Err(Problem::Io(
            "MCP OAuth is not available in this process".to_string(),
        ))
    }

    /// Bundles installed under `<dataDir>/market`.
    fn market(&self) -> Result<MarketReport, Problem> {
        Err(Problem::Io(
            "the local market is not available in this process".to_string(),
        ))
    }

    /// Index entries matching `request.query`. The index is supplied by the
    /// operator; this host never picks a store on its own.
    fn market_search(&self, _request: &MarketSearchRequest) -> Result<MarketSearchReply, Problem> {
        Err(Problem::Io(
            "the local market is not available in this process".to_string(),
        ))
    }

    /// Download, digest-check and install one bundle. This writes files and
    /// never executes the bundle.
    fn market_install(
        &self,
        _request: &MarketInstallRequest,
    ) -> Result<MarketMutationReply, Problem> {
        Err(Problem::Io(
            "the local market is not available in this process".to_string(),
        ))
    }

    /// Remove one bundle, refusing if any installed file was edited.
    fn market_remove(&self, _name: &str) -> Result<MarketMutationReply, Problem> {
        Err(Problem::Io(
            "the local market is not available in this process".to_string(),
        ))
    }

    /// Put back a kept snapshot of `name` (the newest when `snapshot_id` is
    /// `None`). Refuses if the current install or the kept snapshot was edited.
    fn market_rollback(
        &self,
        _name: &str,
        _snapshot_id: Option<&str>,
    ) -> Result<MarketMutationReply, Problem> {
        Err(Problem::Io(
            "the local market is not available in this process".to_string(),
        ))
    }
}

/// A shared handle stored on [`crate::api::Options`].
pub type AdminHandle = Arc<dyn Admin>;

/// The one child of `parent` with `child` as its id, using the parent's own
/// `subagent/catalog` rows. Missing is `NotFound`; an unreadable log is `Io`.
pub fn child_entry(
    data_dir: &std::path::Path,
    parent: &str,
    child: &str,
) -> Result<Option<h_agent_subagent::CatalogEntry>, Problem> {
    let nodes = h_agent_subagent::list::descendants(data_dir, parent)
        .map_err(|error| Problem::Io(error.message().to_string()))?;
    let mut stack = nodes;
    while let Some(node) = stack.pop() {
        if node.entry.child_id == child {
            return Ok(Some(node.entry));
        }
        stack.extend(node.children);
    }
    Ok(None)
}

/// The mode of one child, from the same catalog lookup [`child_entry`] does.
pub fn child_mode(
    data_dir: &std::path::Path,
    parent: &str,
    child: &str,
) -> Result<Option<h_agent_subagent::Mode>, Problem> {
    Ok(child_entry(data_dir, parent, child)?.map(|entry| entry.mode))
}

/// Flattened descendants, for the interrupt relation check.
pub fn is_descendant(
    data_dir: &std::path::Path,
    parent: &str,
    child: &str,
) -> Result<bool, Problem> {
    Ok(child_mode(data_dir, parent, child)?.is_some())
}
