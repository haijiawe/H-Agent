//! The P3 bridges: plugins, expert rosters and teams, as tools.
//!
//! These live in the CLI crate for the same reason the MCP bridge does
//! (`wiring/mod.rs`): they need three things at once that no single library crate
//! owns — what the operator configured, the process that must own the children,
//! and the provider a team worker runs on. `h-agent-tool` deliberately does not
//! depend on `h-agent-plugin` or `h-agent-team`; it only ever sees `Arc<dyn Tool>`.
//!
//! Three rules shaped this module:
//!
//! 1. **A plugin tool's name is namespaced** (`<plugin>.<tool>`). Two plugins can
//!    both ship an `add`, and a registry with two `add`s panics on the second
//!    registration.
//! 2. **A failing call is data.** A plugin or worker that reports failure has
//!    still produced an answer the model should read; only a broken host, a dead
//!    child or a timeout is an error result.
//! 3. **Nothing here spawns at wiring time.** `Host::start` and `Board::open`
//!    are lazy; a team member is only started when a `team` call arrives.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use h_agent_llm::ToolSpec;
use h_agent_tool::{
    decode_args, effective_limits, truncate, Call, Limits, Meta, Result as ToolResult, Tool,
    CODE_IO_ERROR, CODE_NOT_FOUND, ERR_BAD_ARGS,
};
use serde::Deserialize;
use serde_json::{json, Value};

/// Separator between a plugin name and its tool name.
pub const PLUGIN_NAME_SEPARATOR: char = '.';
/// Tool that summons one expert from the roster.
pub const EXPERT_TOOL_NAME: &str = "expert";
/// Tool that runs a team of workers over a shared board.
pub const TEAM_TOOL_NAME: &str = "team";
/// Tool that runs a workflow document over a board of its own.
pub const WORKFLOW_TOOL_NAME: &str = "workflow";
/// The plugin host refused the call itself (spawn, timeout, protocol) rather than
/// the plugin's tool reporting a failure.
pub const CODE_PLUGIN_CALL_FAILED: &str = "plugin_call_failed";
/// The dispatch finished but something in it did not.
pub const CODE_TEAM_INCOMPLETE: &str = "team_incomplete";
/// The workflow ran but a step failed or was skipped.
pub const CODE_WORKFLOW_INCOMPLETE: &str = "workflow_incomplete";

/// How many slugs a description lists. The description is sent on every request,
/// so a 300-expert roster must not cost 300 lines of prompt.
pub const MAX_EXPERTS_IN_DESCRIPTION: usize = 24;

// ---------------------------------------------------------------------------
// Plugins
// ---------------------------------------------------------------------------

/// One tool a plugin contributed, behind the `Tool` interface.
pub struct PluginTool {
    host: Arc<h_agent_plugin::Host>,
    plugin: String,
    /// The name the plugin knows.
    tool: String,
    /// `<plugin>.<tool>`.
    name: String,
    /// Precomputed: the loop asks for the spec on every request and a plugin
    /// must not be asked again for a description it already gave.
    spec: ToolSpec,
    limits: Limits,
}

impl PluginTool {
    pub fn new(
        host: Arc<h_agent_plugin::Host>,
        plugin: impl Into<String>,
        tool: impl Into<String>,
        spec: ToolSpec,
        limits: Limits,
    ) -> Self {
        let plugin = plugin.into();
        let tool = tool.into();
        let name = format!("{plugin}{}{tool}", PLUGIN_NAME_SEPARATOR);
        Self {
            host,
            plugin,
            tool,
            name,
            spec,
            limits,
        }
    }

    /// `<plugin>.<tool>`.
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl Tool for PluginTool {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> ToolSpec {
        self.spec.clone()
    }

    fn call(&self, call: Call) -> ToolResult {
        // Verbatim, not decoded and re-encoded: the arguments belong to the
        // plugin tool's schema, and a round trip would drop fields this build
        // does not know about.
        let args = if call.args.is_null() {
            json!({})
        } else {
            call.args.clone()
        };

        let mut meta = Meta::new();
        meta.insert("plugin".into(), json!(self.plugin));
        meta.insert("tool".into(), json!(self.tool));

        match self.host.call_tool(&self.plugin, &self.tool, args) {
            Ok(output) => {
                let (text, cut) = truncate(&output.output, effective_limits(self.limits));
                let mut out = ToolResult::ok(text);
                out.truncated = cut;
                out.meta = meta;
                if output.is_error {
                    // A successful call that failed: pass the text through and
                    // let the model decide, exactly as the MCP bridge does.
                    out.is_error = true;
                    out.code = "plugin_tool_error".to_string();
                }
                out
            }
            Err(err) => {
                // The host's own failure codes are stable strings, but they are
                // not this crate's vocabulary: report the host code in `meta`
                // and use one code here, so a caller can tell "the plugin said
                // no" from "the plugin is gone".
                meta.insert("hostCode".into(), json!(err.code()));
                let mut out =
                    ToolResult::error(CODE_PLUGIN_CALL_FAILED, format!("{}: {err}", self.name));
                out.meta = meta;
                out
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Experts
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct ExpertArgs {
    #[serde(default)]
    name: String,
}

/// The single tool for a scanned expert roster.
///
/// Skill-shaped on purpose: a roster is documentation the operator wrote, and the
/// useful action is "give me that document", not "run something". A team is the
/// other half (see [`TeamTool`]).
pub struct ExpertTool {
    set: h_agent_experts::Set,
    /// Sorted, so the description and every "available experts" list is stable.
    slugs: Vec<String>,
    description: String,
    limits: Limits,
}

impl ExpertTool {
    pub fn new(set: h_agent_experts::Set, limits: Limits) -> Self {
        let slugs: Vec<String> = {
            let mut names: Vec<String> = set
                .experts()
                .iter()
                .filter(|expert| expert.enabled)
                .map(|expert| expert.slug.clone())
                .collect();
            names.sort();
            names.dedup();
            names
        };
        let listed = &slugs[..slugs.len().min(MAX_EXPERTS_IN_DESCRIPTION)];
        let description = format!(
            "Summon one expert from the operator's roster: call with {{\"name\":\"<slug>\"}} and the brief comes back as text. \
             Available experts: {}{}.",
            if listed.is_empty() {
                "none".to_string()
            } else {
                listed.join(", ")
            },
            if slugs.len() > listed.len() {
                format!(" (and {} more)", slugs.len() - listed.len())
            } else {
                String::new()
            }
        );
        Self {
            set,
            slugs,
            description,
            limits,
        }
    }
}

impl Tool for ExpertTool {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: EXPERT_TOOL_NAME.to_string(),
            description: self.description.clone(),
            schema: serde_json::from_str(
                r#"{"type":"object","properties":{"name":{"type":"string","description":"Expert slug from the roster."}},"required":["name"]}"#,
            )
            .expect("the expert schema is a constant"),
        }
    }

    fn call(&self, call: Call) -> ToolResult {
        let args: ExpertArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(fail) => return fail,
        };
        let name = args.name.trim();
        if name.is_empty() {
            return ToolResult::error(
                ERR_BAD_ARGS,
                format!(
                    "{EXPERT_TOOL_NAME}: \"name\" is required; available experts: {}",
                    self.available()
                ),
            );
        }
        // A disabled expert is `not_found` rather than `bad_args`: the name was
        // well formed and the listing is the recovery hint, but summoning a
        // retired persona is the operator's decision, not the model's.
        let Some(brief) = h_agent_experts::prompt_for(&self.set, name) else {
            return ToolResult::error(
                CODE_NOT_FOUND,
                format!(
                    "{EXPERT_TOOL_NAME}: no enabled expert named {name:?}; available experts: {}",
                    self.available()
                ),
            );
        };
        let (text, cut) = truncate(&brief, effective_limits(self.limits));
        let mut out = ToolResult::ok(text);
        out.truncated = cut;
        out.meta.insert("expert".into(), json!(name));
        if let Some(expert) = self
            .set
            .experts()
            .iter()
            .find(|expert| expert.enabled && expert.slug == name)
        {
            match &expert.tools {
                Some(tools) => {
                    out.meta.insert("tools".into(), json!(tools));
                    out.output.push_str(&format!(
                        "\n\nWhen delegating this brief, pass tools: {} so the restriction is enforced by the runner rather than merely stated here.",
                        serde_json::to_string(tools).unwrap_or_else(|_| "[]".into())
                    ));
                }
                None => {
                    out.meta.insert("tools".into(), Value::Null);
                    out.output.push_str(
                        "\n\nThis expert states no tool restriction; the child inherits the parent's tool surface.",
                    );
                }
            }
        }
        out
    }
}

impl ExpertTool {
    fn available(&self) -> String {
        if self.slugs.is_empty() {
            return "none".to_string();
        }
        self.slugs.join(", ")
    }
}

/// Wraps the `subagent` tool so `persona` is not merely a label.
///
/// The `expert` tool hands the parent a brief plus a `tools` list, and until now
/// the parent had to copy that list into its `subagent` call. A model that forgot
/// (or chose not to) left the restriction as prose. This wrapper makes the roster
/// the authority: when `persona` names a summonable expert, the child's system
/// prompt is filled from the expert body (only if the caller left it empty) and
/// the tool allow-list is applied. An explicit `tools` list is intersected with
/// the expert's list, never used to widen it.
pub struct ExpertAwareSubagent {
    inner: Arc<dyn Tool>,
    set: h_agent_experts::Set,
}

impl ExpertAwareSubagent {
    pub fn new(inner: Arc<dyn Tool>, set: h_agent_experts::Set) -> Self {
        Self { inner, set }
    }

    /// Rewrite `args` for a summonable persona. Returns the slug when applied.
    fn apply(&self, args: &mut Value) -> Option<String> {
        let persona = args
            .get("persona")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())?;
        let expert = self.set.summonable(persona)?;
        let object = args.as_object_mut()?;
        if object
            .get("system")
            .and_then(Value::as_str)
            .is_none_or(|system| system.trim().is_empty())
        {
            object.insert("system".into(), json!(expert.prompt));
        }
        if let Some(allowed) = &expert.tools {
            let requested: Option<Vec<String>> = object.get("tools").and_then(|tools| {
                tools.as_array().map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
            });
            let effective = match requested {
                Some(requested) => requested
                    .into_iter()
                    .filter(|tool| allowed.iter().any(|name| name == tool))
                    .collect(),
                None => allowed.clone(),
            };
            object.insert("tools".into(), json!(effective));
        }
        Some(expert.slug.clone())
    }
}

impl Tool for ExpertAwareSubagent {
    fn spec(&self) -> ToolSpec {
        let mut spec = self.inner.spec();
        spec.description.push_str(
            " When persona names a roster expert, its system brief and tool allow-list are applied automatically.",
        );
        spec
    }

    fn call(&self, mut call: Call) -> ToolResult {
        let applied = self.apply(&mut call.args);
        let mut result = self.inner.call(call);
        if let Some(slug) = applied {
            result.meta.insert("expert".into(), json!(slug));
        }
        result
    }

    fn parallel_safe(&self) -> bool {
        self.inner.parallel_safe()
    }

    fn timeout(&self) -> Option<std::time::Duration> {
        self.inner.timeout()
    }
}

/// Wraps the `team` tool so a member's `expert` is not merely a label.
///
/// The expansion is the same one [`ExpertAwareSubagent`] performs for a
/// subagent: the roster brief is prepended to the member prompt, the member is
/// restricted to the expert's tools (an explicit list only narrows), and the
/// slug is recorded as the worker's persona. The dispatcher still owns the
/// board and the transcript; this wrapper only rewrites the request.
pub struct ExpertAwareTeam {
    inner: Arc<dyn Tool>,
    set: h_agent_experts::Set,
}

impl ExpertAwareTeam {
    pub fn new(inner: Arc<dyn Tool>, set: h_agent_experts::Set) -> Self {
        Self { inner, set }
    }

    /// Expand every recognised `expert` member. Returns the applied slugs.
    fn apply(&self, args: &mut Value) -> Vec<String> {
        let Some(members) = args.get_mut("members").and_then(Value::as_array_mut) else {
            return Vec::new();
        };
        let mut applied = Vec::new();
        for member in members {
            let Some(object) = member.as_object_mut() else {
                continue;
            };
            let slug = object
                .get("expert")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty());
            let Some(expert) = slug.and_then(|name| self.set.summonable(name)) else {
                continue;
            };
            let prompt = object
                .get("prompt")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim();
            let combined = if prompt.is_empty() {
                expert.prompt.clone()
            } else {
                format!("{}\n\n{prompt}", expert.prompt)
            };
            object.insert("prompt".into(), json!(combined));
            if let Some(allowed) = &expert.tools {
                let requested: Option<Vec<String>> = object.get("tools").and_then(|tools| {
                    tools.as_array().map(|items| {
                        items
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                });
                let effective = match requested {
                    Some(requested) => requested
                        .into_iter()
                        .filter(|tool| allowed.iter().any(|item| item == tool))
                        .collect(),
                    None => allowed.clone(),
                };
                object.insert("tools".into(), json!(effective));
            }
            object.insert("persona".into(), json!(expert.slug));
            applied.push(expert.slug.clone());
        }
        applied
    }
}

impl Tool for ExpertAwareTeam {
    fn spec(&self) -> ToolSpec {
        let mut spec = self.inner.spec();
        spec.description.push_str(
            " A member may name a roster expert; its brief and tool limit are applied automatically.",
        );
        spec
    }

    fn call(&self, mut call: Call) -> ToolResult {
        let applied = self.apply(&mut call.args);
        let mut result = self.inner.call(call);
        if !applied.is_empty() {
            result.meta.insert("experts".into(), json!(applied));
        }
        result
    }

    fn parallel_safe(&self) -> bool {
        self.inner.parallel_safe()
    }

    fn timeout(&self) -> Option<std::time::Duration> {
        self.inner.timeout()
    }
}

// ---------------------------------------------------------------------------
// Teams
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct TeamArgs {
    #[serde(default)]
    members: Vec<TeamMemberArg>,
    #[serde(default)]
    max_parallel: usize,
    /// Isolate every member unless a member overrides it.
    #[serde(default)]
    isolate: bool,
    /// Let members claim further ready board tasks while they run, unless a
    /// member overrides it.
    #[serde(default)]
    pull: bool,
    /// Lease each claimed task for this many milliseconds (default: no lease).
    #[serde(default)]
    lease_ms: Option<u64>,
}

#[derive(Deserialize)]
struct TeamMemberArg {
    #[serde(default)]
    name: String,
    #[serde(default)]
    prompt: String,
    #[serde(default)]
    task: String,
    /// Override the call-level `isolate` for this member.
    #[serde(default)]
    isolate: Option<bool>,
    /// Override the call-level `pull` for this member.
    #[serde(default)]
    pull: Option<bool>,
    /// Internal: written by `ExpertAwareTeam`, not advertised in the schema.
    #[serde(default)]
    tools: Option<Vec<String>>,
    #[serde(default)]
    persona: Option<String>,
}

/// One tool that dispatches workers over a shared board.
pub struct TeamTool {
    runner: Arc<dyn h_agent_team::WorkerRunner>,
    /// `<dataDir>/teams/<call-id>` per call: a board per dispatch, because a
    /// mutable board shared between unrelated calls would let one call's failure
    /// make the next call's report wrong.
    root: PathBuf,
    /// The configured bound, restated in the description so the model knows how
    /// much parallelism it is asking for.
    parallel: usize,
    description: String,
    /// Whether `members[].expert` is advertised. Only a roster-aware wrapper
    /// can act on it, so the plain tool must not offer a field it would ignore.
    expert_field: bool,
    limits: Limits,
}

impl TeamTool {
    pub fn new(
        runner: Arc<dyn h_agent_team::WorkerRunner>,
        root: impl Into<PathBuf>,
        max_parallel: usize,
        limits: Limits,
    ) -> Self {
        let parallel = max_parallel.max(1);
        let description = format!(
            "Dispatch parallel workers over a shared task board. Each member gets its own session, \
             prompt and transcript; the report comes back here and the board stays on disk. At most \
             {parallel} run at once. Use this when the work splits into independent pieces; for one \
             piece, use `subagent`."
        );
        Self {
            runner,
            root: root.into(),
            parallel,
            description,
            expert_field: false,
            limits,
        }
    }

    /// Advertise `members[].expert`; call only when the wrapper that expands a
    /// roster is installed in front of this tool.
    pub fn with_expert_field(mut self) -> Self {
        self.expert_field = true;
        self
    }
}

/// The team schema. `expert` is conditional because a field the plain tool
/// cannot honour is worse than no field: the model would set it and see it
/// silently dropped.
fn team_schema(advertise_expert: bool) -> Value {
    let mut schema = json!({
        "type": "object",
        "properties": {
            "members": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "name": {"type": "string"},
                        "prompt": {"type": "string"},
                        "task": {"type": "string"},
                        "isolate": {
                            "type": "boolean",
                            "description": "Run this member in its own git worktree"
                        },
                        "pull": {
                            "type": "boolean",
                            "description": "Let this member claim and run further ready board tasks while it runs"
                        }
                    },
                    "required": ["name", "prompt"]
                }
            },
            "max_parallel": {
                "type": "integer",
                "description": "Workers allowed to run at once; cannot exceed the configured bound."
            },
            "isolate": {
                "type": "boolean",
                "description": "Run every worker in its own git worktree; requires a clean parent tree."
            },
            "pull": {
                "type": "boolean",
                "description": "Let workers claim further ready board tasks while they run, after finishing their assigned task."
            },
            "leaseMs": {
                "type": "integer",
                "minimum": 1,
                "description": "Lease each claimed task for this many milliseconds and renew it while running; another dispatcher may recover expired claims."
            }
        },
        "required": ["members"]
    });
    if advertise_expert {
        schema["properties"]["members"]["items"]["properties"]["expert"] = json!({
            "type": "string",
            "description": "Roster slug; applies its brief and tool limit"
        });
    }
    schema
}

impl Tool for TeamTool {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: TEAM_TOOL_NAME.to_string(),
            description: self.description.clone(),
            schema: team_schema(self.expert_field),
        }
    }

    fn call(&self, call: Call) -> ToolResult {
        let args: TeamArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(fail) => return fail,
        };
        if args.members.is_empty() {
            return ToolResult::error(
                ERR_BAD_ARGS,
                format!("{TEAM_TOOL_NAME}: \"members\" is empty; a team needs at least one worker"),
            );
        }

        // The board root is per call and named after the call id, which is unique
        // per tool invocation. The id is model-visible in the log and therefore
        // not a file name, so it is sanitised before it reaches the filesystem.
        let board_root = self.root.join(sanitise(&call.id));
        let board = match h_agent_team::Board::open(&board_root) {
            Ok(board) => board,
            Err(err) => {
                return ToolResult::error(
                    CODE_IO_ERROR,
                    format!(
                        "{TEAM_TOOL_NAME}: open board {}: {err}",
                        board_root.display()
                    ),
                )
            }
        };

        // A caller asking for more parallelism than configured gets the
        // configured bound: the config is the operator's ceiling, and a model
        // that ignored it would be spending money the operator did not agree to.
        let asked = if args.max_parallel == 0 {
            self.parallel
        } else {
            args.max_parallel.min(self.parallel)
        };
        let mut plan = h_agent_team::Plan::new(&board_root).max_parallel(asked);
        if let Some(ms) = args.lease_ms {
            if ms == 0 {
                return ToolResult::error(
                    ERR_BAD_ARGS,
                    format!("{TEAM_TOOL_NAME}: leaseMs must be a positive number of milliseconds"),
                );
            }
            plan = plan.task_lease_ms(ms);
        }
        let mut specs: Vec<(String, String)> = Vec::new();
        for member in &args.members {
            let name = member.name.trim().to_string();
            if name.is_empty() {
                return ToolResult::error(
                    ERR_BAD_ARGS,
                    format!("{TEAM_TOOL_NAME}: every member needs a name"),
                );
            }
            let prompt = member.prompt.trim();
            if prompt.is_empty() {
                return ToolResult::error(
                    ERR_BAD_ARGS,
                    format!("{TEAM_TOOL_NAME}: member {name:?} has an empty prompt"),
                );
            }
            let isolate = member.isolate.unwrap_or(args.isolate);
            let pull = member.pull.unwrap_or(args.pull);
            plan = plan.worker(
                h_agent_team::WorkerSpec::new(&name, prompt)
                    .isolate(isolate)
                    .pull(pull)
                    .tools(member.tools.clone())
                    .persona(member.persona.clone()),
            );
            specs.push((name, member.task.trim().to_string()));
        }

        // Tasks go on the board before the dispatch so the claim inside `run`
        // has something to claim; a rejected task is a board fact reported here
        // rather than a worker that mysteriously found nothing to do.
        for (name, subject) in &specs {
            let mut new_task = h_agent_team::NewTask::new(subject.as_str());
            new_task.description = format!("assigned to {name}");
            if let Err(err) = board.add_task(new_task) {
                return ToolResult::error(
                    CODE_IO_ERROR,
                    format!("{TEAM_TOOL_NAME}: add task for {name:?}: {err}"),
                );
            }
        }

        // `run` is the dispatcher function, but `run` is also the module that
        // holds it, so the path has to be spelled out.
        let report = h_agent_team::run::run(&plan, &board, self.runner.as_ref());
        let (text, cut) = truncate(&render(&report, &board_root), effective_limits(self.limits));
        let mut out = ToolResult::ok(text);
        out.truncated = cut;
        out.meta
            .insert("workers".into(), json!(report.workers.len()));
        out.meta.insert("failed".into(), json!(report.tasks.failed));
        if !report.problems.is_empty() {
            out.meta.insert("problems".into(), json!(report.problems));
        }
        if !report.ok() {
            // Somebody did not do their part. The text is still the answer: the
            // caller needs to read which worker said what.
            out.is_error = true;
            out.code = CODE_TEAM_INCOMPLETE.to_string();
        }
        out
    }
}

/// Renders a report as the model should read it: a header, one section per
/// worker, then the board problems. The JSON board stays on disk for anyone who
/// wants more.
///
/// The worker's own words are not in the report — the dispatcher keeps the
/// report small and writes each worker's answer to
/// `<board root>/workers/<name>.jsonl` — so they are read back here. A report
/// without the answers would tell the model which workers failed and nothing
/// about what they said.
fn render(report: &h_agent_team::Report, board_root: &Path) -> String {
    let ok = report.workers.iter().filter(|worker| worker.ok).count();
    let mut out = format!(
        "{} worker(s): {ok} ok, {} failed\n",
        report.workers.len(),
        report.workers.len() - ok
    );
    for worker in &report.workers {
        let body =
            worker_text(board_root, &worker.name).unwrap_or_else(|| worker.note.trim().to_string());
        out.push_str(&format!(
            "\n## {} ({})\n{body}\n",
            worker.name,
            if worker.ok { "ok" } else { "failed" }
        ));
    }
    if !report.problems.is_empty() {
        out.push_str("\nproblems:\n");
        for problem in &report.problems {
            out.push_str(&format!("- {problem}\n"));
        }
    }
    out
}

/// The last `worker/end` line's `text` for one worker, if the transcript is
/// readable.
///
/// Best effort on purpose: a transcript that cannot be read is a missing section
/// in the answer, not a failed dispatch, so the caller falls back to the report's
/// note. The file is the dispatcher's own writing, under `<board root>/workers/`.
fn worker_text(board_root: &Path, name: &str) -> Option<String> {
    if !h_agent_team::valid_name(name) {
        return None;
    }
    let path = board_root
        .join(h_agent_team::WORKERS_DIR)
        .join(format!("{name}.jsonl"));
    let text = std::fs::read_to_string(path).ok()?;
    let mut answer = None;
    for line in text.lines() {
        let value: Value = serde_json::from_str(line).ok()?;
        if value.get("kind").and_then(Value::as_str) == Some("worker/end") {
            answer = value
                .get("text")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|body| !body.is_empty())
                .map(str::to_string);
        }
    }
    answer
}

/// A call id is model-visible in the log, so it is not a file name. Keep the
/// characters that survive a round trip and replace the rest.
fn sanitise(id: &str) -> String {
    let mut out: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if out.is_empty() || out.chars().all(|c| c == '_') {
        out = "call".to_string();
    }
    out
}

/// Foreground runs use the same job-id space as background runs. The call id
/// is sanitised; an id that still fails the run-store rules is shortened to a
/// deterministic hash so a record write never refuses an otherwise valid run.
fn foreground_job_id(call_id: &str) -> String {
    let base = sanitise(call_id);
    if h_agent_team::valid_name(&base) {
        return base;
    }
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    base.hash(&mut hasher);
    format!("wf-{:016x}", hasher.finish())
}

// ---------------------------------------------------------------------------
// The subagent-backed worker runner
// ---------------------------------------------------------------------------

/// Runs one team worker as a subagent session.
///
/// The worker's transcript is a `h-agent-team` file, not a session log; the session
/// log belongs to the child subagent. Law 1 ("one writer per log") holds because
/// the team writes the transcript and the child's `Store` writes the session, and
/// neither writes the other's file.
pub struct SubagentWorkers {
    runner: Arc<h_agent_subagent::Runner>,
    workspace: String,
}

impl SubagentWorkers {
    pub fn new(runner: Arc<h_agent_subagent::Runner>, workspace: impl Into<String>) -> Self {
        Self {
            runner,
            workspace: workspace.into(),
        }
    }
}

impl SubagentWorkers {
    /// Run one child for one prompt, with the plan's cancel flag wired to a
    /// watcher. Pull workers call this once for their starting prompt and again
    /// for each task claimed off the board while they run.
    fn run_one(
        &self,
        call: &h_agent_team::Call<'_>,
        prompt: &str,
        steering: Option<h_agent_agent::SteeringHook>,
    ) -> h_agent_core::Result<h_agent_team::WorkerResult> {
        if call.cancel.load(std::sync::atomic::Ordering::SeqCst) {
            return Ok(h_agent_team::WorkerResult::failed(
                "the worker was cancelled before start",
            ));
        }
        let child_cancel = h_agent_agent::Cancel::default();
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let watcher_done = Arc::clone(&done);
        let team_cancel = Arc::clone(&call.cancel);
        let watched_cancel = child_cancel.clone();
        let watcher = std::thread::spawn(move || {
            while !watcher_done.load(std::sync::atomic::Ordering::SeqCst) {
                if team_cancel.load(std::sync::atomic::Ordering::SeqCst) {
                    watched_cancel.cancel();
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        });

        let ctx = h_agent_subagent::CallContext {
            cancel: child_cancel,
            parent_session_id: String::new(),
            workspace: self.workspace.clone(),
            isolate: call.spec.isolate,
            tool_filter: call
                .spec
                .tools
                .as_ref()
                .map(|tools| h_agent_subagent::ToolFilter {
                    allow: Some(tools.clone()),
                    deny: None,
                }),
            persona: call.spec.persona.clone(),
            inherit: h_agent_subagent::Inherit::Fresh,
            steering,
        };
        let ran = self.runner.run(&ctx, prompt, "", "");
        done.store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = watcher.join();
        match ran {
            Ok(run) => {
                let mut result = if let Some(err) = &run.error {
                    h_agent_team::WorkerResult::failed(err.message().to_string())
                } else if run.cancelled {
                    h_agent_team::WorkerResult::failed("the child was cancelled")
                } else {
                    h_agent_team::WorkerResult::ok(format!(
                        "{} turn(s), session {}",
                        run.turns, run.id
                    ))
                };
                result.text = run.text;
                if let Some(tree) = &run.worktree {
                    result.note.push_str(&format!("; worktree {tree}"));
                    if let Some(branch) = &run.worktree_branch {
                        result.note.push_str(&format!(" on {branch}"));
                    }
                }
                Ok(result)
            }
            // A setup failure is the runner's problem, not this worker's: the
            // dispatcher records it as a failed worker either way, but the note
            // names who to blame.
            Err(err) => Ok(h_agent_team::WorkerResult::failed(
                err.message().to_string(),
            )),
        }
    }
}

impl h_agent_team::WorkerRunner for SubagentWorkers {
    fn run(
        &self,
        call: &h_agent_team::Call<'_>,
    ) -> h_agent_core::Result<h_agent_team::WorkerResult> {
        // Mail that arrived before the run is part of the prompt, which is what
        // makes a worker's starting state reproducible from its transcript.
        let mut prompt = call.prompt().to_string();
        if let Some(task) = &call.task {
            append_task(&mut prompt, task);
        }
        if !call.mail.is_empty() {
            prompt.push_str("\n\nMail from the team:\n");
            for message in &call.mail {
                prompt.push_str(&format!("- {}: {}\n", message.from, message.text));
            }
        }

        // Messages arriving while the worker runs are polled from the same
        // Mailbox clone whose in-memory cursor already sits past the pre-run
        // drain. The agent's steering hook turns them into user messages before
        // the next model call, so a teammate can redirect a running worker
        // instead of waiting for the next dispatch.
        let steering: Option<h_agent_agent::SteeringHook> = call.mailbox.clone().map(|mailbox| {
            let worker = call.spec.name.clone();
            Arc::new(move || match mailbox.drain(&worker) {
                Ok(messages) => messages
                    .into_iter()
                    .map(|message| {
                        if message.from.trim().is_empty() {
                            format!("[team message] {}", message.text)
                        } else {
                            format!("[team message from {}] {}", message.from, message.text)
                        }
                    })
                    .collect(),
                Err(_) => Vec::new(),
            }) as h_agent_agent::SteeringHook
        });

        let mut total = self.run_one(call, &prompt, steering.clone())?;
        let Some(tasks) = call.tasks.filter(|_| call.spec.pull) else {
            return Ok(total);
        };
        if !total.ok {
            return Ok(total);
        }

        loop {
            if call.cancel.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }
            let task = match tasks.claim_next() {
                Ok(Some(task)) => task,
                Ok(None) => break,
                Err(error) => {
                    // The assigned task already succeeded. A board read error
                    // while looking for optional extra work must not flip the
                    // whole worker to failed and reopen that completed task.
                    total.note.push_str(&format!(
                        "; could not claim the next board task: {}",
                        error.message()
                    ));
                    break;
                }
            };
            let mut task_prompt = call.prompt().to_string();
            append_task(&mut task_prompt, &task);
            let result = self.run_one(call, &task_prompt, steering.clone())?;
            if !result.ok {
                // Reopen this pulled task explicitly so the dispatcher does
                // not treat a later failure as a verdict on the already
                // succeeded assigned task. Report.ok still turns false via
                // tasks.failed, while the first task and its text survive.
                let failure = format!("task {} failed: {}", task.id, result.note);
                match tasks.reopen(&task) {
                    Ok(_) => total.note.push_str(&format!("; {failure}")),
                    Err(error) => {
                        tasks.fail_claim(&task.id);
                        total.note.push_str(&format!(
                            "; {failure} (the board refused to reopen it: {})",
                            error.message()
                        ));
                    }
                }
                break;
            }
            if let Err(error) = tasks.complete(&task) {
                let failure = format!(
                    "task {} finished but the board refused completion: {}",
                    task.id,
                    error.message()
                );
                // A CAS conflict means another writer moved the task; drop
                // the stale open entry instead of retrying completion at an
                // old revision. The board may still hold our claim, so try a
                // reopen first and only forget it if that is refused too.
                if tasks.reopen(&task).is_err() {
                    tasks.fail_claim(&task.id);
                }
                total.note.push_str(&format!("; {failure}"));
                break;
            }
            total
                .note
                .push_str(&format!("; task {}: {}", task.id, result.note));
            if !result.text.is_empty() {
                if !total.text.is_empty() {
                    total.text.push_str("\n\n");
                }
                total.text.push_str(&result.text);
            }
        }
        Ok(total)
    }
}

fn append_task(prompt: &mut String, task: &h_agent_team::Task) {
    prompt.push_str(&format!(
        "\n\nYour task on the board ({id}): {subject}",
        id = task.id,
        subject = task.subject
    ));
    if !task.description.trim().is_empty() {
        prompt.push_str(&format!("\n{}", task.description.trim()));
    }
}

/// Path of the board root for a data directory, so `h-agent team` and the tool
/// agree on one place.
pub fn team_root(data_dir: &Path) -> PathBuf {
    data_dir.join("teams")
}

/// Agents inside a `run_script` script, run by the same worker runner `team` and
/// `workflow` use.
///
/// One runner for all three is the point: a script-started agent is a worker,
/// not a fourth kind of child, so it inherits the same child path, the same tool
/// gate and the same limits. A second runner would be a second set of options to
/// keep equal, and the first time they drifted a script would quietly get a
/// weaker child than a delegation.
pub struct WorkerAgents {
    runner: Arc<dyn h_agent_team::WorkerRunner>,
    root: PathBuf,
}

impl WorkerAgents {
    pub fn new(runner: Arc<dyn h_agent_team::WorkerRunner>, root: PathBuf) -> Self {
        Self { runner, root }
    }
}

impl h_agent_tool::ptc::ScriptAgents for WorkerAgents {
    fn run(
        &self,
        spec: &h_agent_tool::ptc::AgentSpec,
    ) -> std::result::Result<h_agent_tool::ptc::AgentRun, String> {
        let mut worker =
            h_agent_team::WorkerSpec::new(worker_name(&spec.name), spec.prompt.clone());
        worker.tools = spec.tools.clone();
        worker.persona = Some(spec.persona.clone()).filter(|slug| !slug.trim().is_empty());
        worker.isolate = spec.isolate;
        if let Err(err) = worker.validate() {
            return Err(format!(
                "agent(): {:?} cannot be started: {}",
                spec.name,
                err.message()
            ));
        }
        // A script-started agent has no board task: it was asked for by a script,
        // not claimed off the board, so `task` is `None` and the prompt is the
        // whole brief. It keeps the worker's transcript path so a runner that
        // writes one writes it where `team` writes its own.
        let transcript = self
            .root
            .join("workers")
            .join(format!("{}.jsonl", worker.name));
        let call = h_agent_team::Call {
            spec: &worker,
            task: None,
            root: self.root.as_path(),
            transcript: transcript.as_path(),
            mail: Vec::new(),
            mailbox: None,
            cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            tasks: None,
        };
        // A runner that cannot start anything at all is a refusal, not a failed
        // agent: the script may catch it and do something else, and no row is
        // written claiming an agent ran.
        let result = self
            .runner
            .run(&call)
            .map_err(|err| format!("agent(): {}", err.message()))?;
        Ok(h_agent_tool::ptc::AgentRun {
            ok: result.ok,
            note: result.note,
            text: result.text,
        })
    }
}

/// A worker name derived from the script's label.
///
/// The worker layer accepts `[A-Za-z0-9._-]` only, and a script author writes
/// labels for humans ("review the diff"). Replacing the parts that are not
/// usable keeps the label recognisable instead of refusing a name the author
/// never knew was restricted.
fn worker_name(label: &str) -> String {
    let mut name: String = label
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
                ch
            } else {
                '-'
            }
        })
        .collect();
    name.truncate(60);
    let trimmed = name.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "script-agent".to_string()
    } else {
        trimmed
    }
}

/// Slug sorted expert names, for the CLI listing and the tests. Not a tool
/// concern, but it keeps the sort rule in one place.
pub fn expert_slugs(set: &h_agent_experts::Set) -> Vec<String> {
    let mut names: Vec<String> = set
        .experts()
        .iter()
        .filter(|expert| expert.enabled)
        .map(|expert| expert.slug.clone())
        .collect();
    names.sort();
    names.dedup();
    names
}

/// The empty schema, for callers that would otherwise repeat it.
pub fn empty_schema() -> Value {
    json!({"type":"object","properties":{}})
}

/// A plugin's three hook phases, exposed on the loop's matching seams.
///
/// `before_turn` maps to `pre-step`: the payload's `text` is the turn's originating
/// user message. We map "the turn's text" to the most recent `user` message rather
/// than the last message in the list, because on steps after the first the last
/// message is a tool result — taking the last user message keeps the hook editing
/// the same string every step of the turn, which is what "the turn's text" means
/// and what a redactor must see.
///
/// `before_tool` maps to `pre-tool`: the plugin sees the call's id, namespaced tool
/// name and arguments, and may answer `deny` with a `reason`. It cannot rewrite the
/// arguments (`tool/call` already recorded them) and cannot allow a call the policy
/// denied: the loop runs this before the executor, and a plugin hook is not a wider
/// policy.
///
/// `after_tool` maps to `post-tool`: the payload carries the call and its result,
/// and the plugin may return a replacement `result`. The loop writes the replaced
/// result as `tool/result`, so the log keeps what the model read; the pre-rewrite
/// bytes are never written, which is what lets a decorator redact a secret without
/// putting it back into the log. Image `parts` are not in the payload and are
/// preserved by the loop.
pub fn plugin_hook(
    host: Arc<h_agent_plugin::Host>,
    plugin: impl Into<String>,
) -> h_agent_agent::Hook {
    let plugin = plugin.into();
    let name = plugin.clone();
    h_agent_agent::Hook::new(name, move |call| run_plugin_hook(&host, &plugin, call))
}

fn run_plugin_hook(
    host: &h_agent_plugin::Host,
    plugin: &str,
    call: &h_agent_agent::HookCall<'_>,
) -> h_agent_core::Result<h_agent_agent::HookOutcome> {
    // A hook is a read of the host's data. A plugin that did not declare the
    // read gets no payload and no effect: silently running it would make the
    // manifest's permission list decorative.
    let permissions = host.permissions(plugin);
    let allows = |permission: &str| permissions.iter().any(|known| known == permission);
    match call {
        h_agent_agent::HookCall::PreStep { .. } if !allows("read_prompt") => {
            return Ok(h_agent_agent::HookOutcome::Unchanged);
        }
        h_agent_agent::HookCall::PreTool { .. } | h_agent_agent::HookCall::PostTool { .. }
            if !allows("read_tool") =>
        {
            return Ok(h_agent_agent::HookOutcome::Unchanged);
        }
        _ => {}
    }
    match call {
        h_agent_agent::HookCall::PreStep {
            turn,
            step,
            messages,
        } => run_before_turn(host, plugin, *turn, *step, messages),
        h_agent_agent::HookCall::PreTool { turn, step, call } => {
            let payload = json!({
                "turn": turn,
                "step": step,
                "callId": call.id,
                "tool": call.name,
                "args": call.args,
            });
            let returned = call_hook(host, plugin, "before_tool", payload)?;
            let deny = returned
                .get("deny")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if !deny {
                return Ok(h_agent_agent::HookOutcome::Unchanged);
            }
            let reason = returned
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            Ok(h_agent_agent::HookOutcome::DenyTool {
                code: h_agent_agent::CODE_HOOK_DENIED.to_string(),
                message: reason,
            })
        }
        h_agent_agent::HookCall::PostTool {
            turn,
            step,
            call,
            result,
        } => {
            let payload = json!({
                "turn": turn,
                "step": step,
                "callId": call.id,
                "tool": call.name,
                "args": call.args,
                "result": tool_result_json(result),
            });
            let returned = call_hook(host, plugin, "after_tool", payload)?;
            let Some(value) = returned.get("result") else {
                return Ok(h_agent_agent::HookOutcome::Unchanged);
            };
            let next = tool_result_from_json(value, result).map_err(|why| {
                h_agent_core::Error::new(
                    h_agent_core::ErrorKind::Refused,
                    format!("plugin hook {plugin}: after_tool returned a bad result: {why}"),
                )
            })?;
            if next.same_outcome(result) {
                Ok(h_agent_agent::HookOutcome::Unchanged)
            } else {
                Ok(h_agent_agent::HookOutcome::ToolResult(next))
            }
        }
        // A plugin hook has no request-phase surface: it edits the turn's text and
        // the tools, not the assembled request's model choice.
        h_agent_agent::HookCall::Request { .. } => Ok(h_agent_agent::HookOutcome::Unchanged),
        // Nor a retry-decision surface: a plugin asks for retries by failing, not
        // by voting on the harness's transport policy.
        h_agent_agent::HookCall::RequestError { .. } => Ok(h_agent_agent::HookOutcome::Unchanged),
        // Plugins have no turn-stopping steering surface yet; the phase is inert.
        h_agent_agent::HookCall::TurnStopping { .. } => Ok(h_agent_agent::HookOutcome::Unchanged),
    }
}

fn run_before_turn(
    host: &h_agent_plugin::Host,
    plugin: &str,
    turn: u32,
    step: u32,
    messages: &[h_agent_llm::Message],
) -> h_agent_core::Result<h_agent_agent::HookOutcome> {
    let Some(index) = messages
        .iter()
        .rposition(|m| m.role == h_agent_llm::Role::User)
    else {
        // No user message to edit: a plugin cannot invent one.
        return Ok(h_agent_agent::HookOutcome::Unchanged);
    };
    let before = messages[index].content.clone();
    let payload = json!({ "turn": turn, "step": step, "text": before });
    let returned = call_hook(host, plugin, "before_turn", payload)?;
    match returned.get("text").and_then(|v| v.as_str()) {
        Some(text) if text != before => {
            let mut next = messages.to_vec();
            next[index].content = text.to_string();
            Ok(h_agent_agent::HookOutcome::Messages(next))
        }
        _ => Ok(h_agent_agent::HookOutcome::Unchanged),
    }
}

fn call_hook(
    host: &h_agent_plugin::Host,
    plugin: &str,
    phase: &str,
    payload: Value,
) -> h_agent_core::Result<Value> {
    host.run_hook(plugin, phase, payload).map_err(|e| {
        // A host error (dead child, timeout, protocol) is loud: the loop turns
        // this into a tool result with `hook_failed`, so a broken extension does
        // not look like a clean turn.
        h_agent_core::Error::new(
            h_agent_core::ErrorKind::Refused,
            format!("plugin hook {plugin}: {}", e.message()),
        )
    })
}

fn tool_result_json(result: &h_agent_agent::ToolResult) -> Value {
    json!({
        "output": result.output,
        "isError": result.is_error,
        "code": result.code,
        "truncated": result.truncated,
        "meta": result.meta,
    })
}

fn tool_result_from_json(
    value: &Value,
    previous: &h_agent_agent::ToolResult,
) -> std::result::Result<h_agent_agent::ToolResult, String> {
    let object = value.as_object().ok_or("the result must be an object")?;
    let output = object
        .get("output")
        .and_then(Value::as_str)
        .ok_or("the result needs a string output")?;
    let is_error = match object.get("isError") {
        None => previous.is_error,
        Some(value) => value
            .as_bool()
            .ok_or("isError must be a boolean or absent")?,
    };
    let code = match object.get("code") {
        None => previous.code.clone(),
        Some(value) => value
            .as_str()
            .ok_or("code must be a string or absent")?
            .to_string(),
    };
    let truncated = match object.get("truncated") {
        None => previous.truncated,
        Some(value) => value
            .as_bool()
            .ok_or("truncated must be a boolean or absent")?,
    };
    let meta = match object.get("meta") {
        None => previous.meta.clone(),
        Some(Value::Null) => None,
        Some(value) => Some(value.clone()),
    };
    Ok(h_agent_agent::ToolResult {
        output: output.to_string(),
        is_error,
        code,
        truncated,
        meta,
        // A decorator may rewrite text, not drop the screenshot the tool returned.
        parts: previous.parts.clone(),
    })
}

// ---------------------------------------------------------------------------
// Workflows
// ---------------------------------------------------------------------------

/// One tool that runs a workflow document the model wrote or found in the
/// workspace.
///
/// A workflow is the same dispatcher the `team` tool uses, with the order of
/// its steps declared in advance instead of decided per request. That is the
/// only difference, and it is why this is a thin wrapper rather than a second
/// engine: the board, the levels, the resumption and the report all come from
/// `h_agent_team::run_workflow`.
///
/// Paths, not inline documents. A workflow is a file a person can review,
/// commit and re-run (`h-agent team workflow <file>`); accepting a blob in
/// the arguments would let the model run a plan that exists only inside one
/// tool call and that no operator ever saw.
pub struct WorkflowTool {
    runner: Arc<dyn h_agent_team::WorkerRunner>,
    /// `<dataDir>/workflows`: one board per call, named after the call id.
    root: PathBuf,
    /// The directory a relative `path` is resolved against, and the fence a
    /// resolved path must stay inside.
    workspace: PathBuf,
    parallel: usize,
    limits: Limits,
}

type ActiveRuns = Mutex<HashMap<PathBuf, HashMap<String, Arc<AtomicBool>>>>;

fn active_runs() -> &'static ActiveRuns {
    static ACTIVE: OnceLock<ActiveRuns> = OnceLock::new();
    ACTIVE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn active_root(root: &Path) -> PathBuf {
    std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf())
}

/// Register a background run under its root and return the cancellation token
/// shared by the worker thread and later tool calls.
fn register_active(root: &Path, job_id: &str) -> Arc<AtomicBool> {
    let token = Arc::new(AtomicBool::new(false));
    let mut roots = active_runs()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    roots
        .entry(active_root(root))
        .or_default()
        .insert(job_id.to_string(), Arc::clone(&token));
    token
}

fn active_token(root: &Path, job_id: &str) -> Option<Arc<AtomicBool>> {
    let roots = active_runs()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    roots
        .get(&active_root(root))
        .and_then(|jobs| jobs.get(job_id))
        .cloned()
}

fn is_active(root: &Path, job_id: &str) -> bool {
    active_token(root, job_id).is_some()
}

fn clear_active(root: &Path, job_id: &str) {
    let mut roots = active_runs()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let key = active_root(root);
    if let Some(jobs) = roots.get_mut(&key) {
        jobs.remove(job_id);
        if jobs.is_empty() {
            roots.remove(&key);
        }
    }
}

#[derive(Deserialize)]
struct WorkflowArgs {
    #[serde(default)]
    path: String,
    /// Start the run on a background thread and return a pollable job id.
    #[serde(default)]
    background: bool,
    /// Poll a background job started by an earlier call.
    #[serde(default)]
    job: String,
    /// Ask a background job to stop.
    #[serde(default)]
    cancel: String,
    /// List background jobs recorded under this workspace.
    #[serde(default)]
    list: bool,
    /// Re-run a recorded workflow synchronously on its existing board.
    #[serde(default)]
    resume: String,
}

/// On-disk state written by earlier builds. New runs use `RunStore`; a legacy
/// `job.json` is still readable so an upgrade does not lose a finished report.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyWorkflowJob {
    job_id: String,
    workflow: String,
    status: String,
    started_at: i64,
    #[serde(default)]
    finished_at: Option<i64>,
    #[serde(default)]
    report: Option<h_agent_team::WorkflowReport>,
    #[serde(default)]
    error: Option<String>,
}

fn legacy_status(value: &str) -> h_agent_team::RunStatus {
    match value {
        "completed" => h_agent_team::RunStatus::Completed,
        "incomplete" => h_agent_team::RunStatus::Incomplete,
        "failed" => h_agent_team::RunStatus::Failed,
        "cancelled" => h_agent_team::RunStatus::Cancelled,
        "orphaned" => h_agent_team::RunStatus::Orphaned,
        _ => h_agent_team::RunStatus::Orphaned,
    }
}

impl WorkflowTool {
    pub fn new(
        runner: Arc<dyn h_agent_team::WorkerRunner>,
        root: impl Into<PathBuf>,
        workspace: impl Into<PathBuf>,
        max_parallel: usize,
        limits: Limits,
    ) -> Self {
        Self {
            runner,
            root: root.into(),
            workspace: workspace.into(),
            parallel: max_parallel.max(1),
            limits,
        }
    }

    fn store(&self) -> h_agent_team::RunStore {
        h_agent_team::RunStore::new(&self.root)
    }

    fn is_active(&self, job_id: &str) -> bool {
        is_active(&self.root, job_id)
    }

    fn load_record(
        &self,
        job_id: &str,
    ) -> std::result::Result<Option<h_agent_team::RunRecord>, String> {
        let store = self.store();
        match store.load(job_id) {
            Ok(Some(record)) => return Ok(Some(record)),
            Ok(None) => {}
            Err(error) => return Err(error.message().to_string()),
        }
        let legacy_path = self.root.join(sanitise(job_id)).join("job.json");
        if !legacy_path.exists() {
            return Ok(None);
        }
        let bytes = std::fs::read(&legacy_path)
            .map_err(|error| format!("read {}: {error}", legacy_path.display()))?;
        let legacy: LegacyWorkflowJob = serde_json::from_slice(&bytes)
            .map_err(|error| format!("parse workflow job {}: {error}", legacy_path.display()))?;
        let result = legacy
            .report
            .as_ref()
            .map(serde_json::to_value)
            .transpose()
            .map_err(|error| format!("encode legacy report: {error}"))?;
        Ok(Some(h_agent_team::RunRecord {
            id: legacy.job_id,
            kind: "workflow".into(),
            name: legacy.workflow,
            status: legacy_status(&legacy.status),
            started_at: legacy.started_at,
            finished_at: legacy.finished_at,
            owner_pid: None,
            error: legacy.error,
            lease_until: None,
            cancel_requested: false,
            result,
        }))
    }

    /// Resolve `path` against the workspace, refusing anything that leaves it.
    ///
    /// The refusal is by shape, not by canonicalised location: a `..` component
    /// or an absolute path is answered with what was expected, because a model
    /// that reached outside the workspace should be told the rule rather than
    /// handed a filesystem error it will try again.
    fn resolve(&self, path: &str) -> std::result::Result<PathBuf, String> {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return Err(
                "expected \"path\", for example {\"path\": \"workflows/review.json\"}".into(),
            );
        }
        let candidate = Path::new(trimmed);
        if candidate.is_absolute() {
            return Err(format!(
                "\"path\" must be relative to the workspace, got the absolute path {trimmed:?}"
            ));
        }
        if candidate
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
        {
            return Err(format!("\"path\" must not contain \"..\", got {trimmed:?}"));
        }
        Ok(self.workspace.join(candidate))
    }

    /// Run a foreground workflow under a durable run record so it can be
    /// listed, inspected, cancelled from another thread, and resumed later.
    fn run_foreground(&self, call_id: &str, workflow: &h_agent_team::Workflow) -> ToolResult {
        let job_id = foreground_job_id(call_id);
        let store = self.store();
        let mut record =
            h_agent_team::RunRecord::new(job_id.clone(), "workflow", workflow.name.clone());
        if let Err(err) = store.save(&record) {
            return ToolResult::error(
                CODE_IO_ERROR,
                format!("{WORKFLOW_TOOL_NAME}: write run record for {job_id}: {err}"),
            );
        }
        let cancel = register_active(&self.root, &job_id);
        let board_root = self.root.join(&job_id);
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
            || -> h_agent_core::Result<h_agent_team::WorkflowReport> {
                let board = h_agent_team::Board::open(&board_root)?;
                h_agent_team::run_workflow_with_cancel(
                    workflow,
                    &board,
                    &board_root,
                    self.runner.as_ref(),
                    self.parallel,
                    Some(Arc::clone(&cancel)),
                )
            },
        ));
        clear_active(&self.root, &job_id);
        let report = match outcome {
            Ok(Ok(report)) => report,
            Ok(Err(err)) => {
                record.settle(
                    h_agent_team::RunStatus::Failed,
                    None,
                    Some(err.message().to_string()),
                );
                let _ = store.save(&record);
                return ToolResult::error(
                    CODE_IO_ERROR,
                    format!(
                        "{WORKFLOW_TOOL_NAME}: run {}: {}",
                        workflow.name,
                        err.message()
                    ),
                );
            }
            Err(_) => {
                record.settle(
                    h_agent_team::RunStatus::Failed,
                    None,
                    Some("workflow worker panicked before settling".into()),
                );
                let _ = store.save(&record);
                return ToolResult::error(
                    CODE_IO_ERROR,
                    format!(
                        "{WORKFLOW_TOOL_NAME}: run {}: worker panicked",
                        workflow.name
                    ),
                );
            }
        };
        let result = match serde_json::to_value(&report) {
            Ok(value) => value,
            Err(err) => {
                record.settle(
                    h_agent_team::RunStatus::Failed,
                    None,
                    Some(format!("encode report: {err}")),
                );
                let _ = store.save(&record);
                return ToolResult::error(
                    CODE_IO_ERROR,
                    format!("{WORKFLOW_TOOL_NAME}: encode report: {err}"),
                );
            }
        };
        let completed = report.ok();
        if cancel.load(Ordering::SeqCst) && !completed {
            record.settle(
                h_agent_team::RunStatus::Cancelled,
                Some(result),
                Some("workflow cancelled".into()),
            );
        } else {
            record.settle(
                if completed {
                    h_agent_team::RunStatus::Completed
                } else {
                    h_agent_team::RunStatus::Incomplete
                },
                Some(result),
                None,
            );
        }
        if let Err(err) = store.save(&record) {
            return ToolResult::error(
                CODE_IO_ERROR,
                format!("{WORKFLOW_TOOL_NAME}: save run record for {job_id}: {err}"),
            );
        }
        let (text, cut) = truncate(&render_workflow(&report), effective_limits(self.limits));
        let mut out = ToolResult::ok(text);
        out.truncated = cut;
        out.meta.insert("jobId".into(), json!(job_id));
        out.meta
            .insert("status".into(), json!(record.status.as_str()));
        out.meta.insert("workflow".into(), json!(record.name));
        attach_report_meta(&mut out, &report);
        match record.status {
            h_agent_team::RunStatus::Incomplete => {
                out.is_error = true;
                out.code = CODE_WORKFLOW_INCOMPLETE.to_string();
            }
            h_agent_team::RunStatus::Cancelled => {
                out.is_error = true;
                out.code = CODE_IO_ERROR.to_string();
            }
            _ => {}
        }
        out
    }

    fn status(&self, job_id: &str) -> ToolResult {
        if job_id.trim().is_empty() {
            return ToolResult::error(
                ERR_BAD_ARGS,
                format!("{WORKFLOW_TOOL_NAME}: \"job\" must not be empty"),
            );
        }
        let store = self.store();
        let mut record = match self.load_record(job_id) {
            Ok(Some(record)) => record,
            Ok(None) => {
                return ToolResult::error(
                    CODE_NOT_FOUND,
                    format!("{WORKFLOW_TOOL_NAME}: no workflow job {job_id:?}"),
                )
            }
            Err(why) => {
                return ToolResult::error(CODE_IO_ERROR, format!("{WORKFLOW_TOOL_NAME}: {why}"))
            }
        };
        self.settle_if_stale(&store, job_id, &mut record);
        let report = record.result.as_ref().and_then(|value| {
            serde_json::from_value::<h_agent_team::WorkflowReport>(value.clone()).ok()
        });
        let mut out = ToolResult::ok(render_run(&record, report.as_ref()));
        out.meta.insert("jobId".into(), json!(record.id));
        out.meta
            .insert("status".into(), json!(record.status.as_str()));
        out.meta.insert("workflow".into(), json!(record.name));
        if let Some(report) = &report {
            attach_report_meta(&mut out, report);
        }
        if let Some(error) = &record.error {
            out.meta.insert("error".into(), json!(error));
        }
        match record.status {
            h_agent_team::RunStatus::Incomplete => {
                out.is_error = true;
                out.code = CODE_WORKFLOW_INCOMPLETE.to_string();
            }
            h_agent_team::RunStatus::Failed
            | h_agent_team::RunStatus::Cancelled
            | h_agent_team::RunStatus::Orphaned => {
                out.is_error = true;
                out.code = CODE_IO_ERROR.to_string();
            }
            h_agent_team::RunStatus::Running | h_agent_team::RunStatus::Completed => {}
        }
        out
    }

    /// A `running` record not owned by this process is only orphaned when
    /// its owner pid is gone or its lease expired. Another live process may
    /// still be working on it; claiming otherwise would turn a healthy run
    /// into a false error. The decision and write happen under the run lock
    /// in `RunStore::orphan_stale`, so a live owner settling concurrently is
    /// never overwritten by a stale view.
    fn settle_if_stale(
        &self,
        store: &h_agent_team::RunStore,
        job_id: &str,
        record: &mut h_agent_team::RunRecord,
    ) {
        if !record.is_orphan_candidate() {
            return;
        }
        let message = format!(
            "owner process {} is no longer tracking this run",
            record.owner_pid.unwrap_or(0)
        );
        if store
            .record_path(job_id)
            .map(|path| path.exists())
            .unwrap_or(false)
        {
            match store.orphan_stale(
                job_id,
                h_agent_exec::process_alive,
                |id| self.is_active(id),
                &message,
            ) {
                Ok(Some(updated)) => {
                    *record = updated;
                    return;
                }
                Ok(None) => {}
                Err(_) => return,
            }
        }
        // Legacy `job.json` rows live outside the canonical store; settle them
        // in memory when their owner is gone or their lease is stale.
        let live_owner_elsewhere = record
            .owner_pid
            .is_some_and(|pid| pid != std::process::id() && h_agent_exec::process_alive(pid));
        if !self.is_active(job_id) && (!live_owner_elsewhere || record.lease_expired_now()) {
            record.settle(h_agent_team::RunStatus::Orphaned, None, Some(message));
        }
    }

    fn list_runs(&self) -> ToolResult {
        let store = self.store();
        let mut records = match store.list() {
            Ok(records) => records,
            Err(error) => {
                return ToolResult::error(CODE_IO_ERROR, format!("{WORKFLOW_TOOL_NAME}: {error}"))
            }
        };
        records.retain(|record| record.kind == "workflow");
        for record in &mut records {
            let id = record.id.clone();
            self.settle_if_stale(&store, &id, record);
        }
        records.sort_by(|left, right| {
            right
                .started_at
                .cmp(&left.started_at)
                .then_with(|| left.id.cmp(&right.id))
        });
        let mut out = if records.is_empty() {
            ToolResult::ok(format!(
                "workflow: no background jobs under {}",
                self.root.display()
            ))
        } else {
            let mut text = format!("workflow: {} background job(s)\n", records.len());
            for record in &records {
                text.push_str(&format!(
                    "- {} [{}] {} (started {})\n",
                    record.id,
                    record.status.as_str(),
                    record.name,
                    record.started_at
                ));
            }
            ToolResult::ok(text)
        };
        let jobs: Vec<Value> = records
            .iter()
            .map(|record| {
                json!({
                    "jobId": record.id,
                    "status": record.status.as_str(),
                    "workflow": record.name,
                    "startedAt": record.started_at,
                    "finishedAt": record.finished_at,
                })
            })
            .collect();
        out.meta.insert("jobs".into(), json!(jobs));
        out.meta.insert("count".into(), json!(records.len()));
        out
    }

    /// Re-run a terminal workflow job on its existing board synchronously.
    /// Completed steps stay completed; steps that failed, were skipped, or
    /// were cut off by cancellation run again.
    fn resume(
        &self,
        job_id: &str,
        workflow: &h_agent_team::Workflow,
        background: bool,
    ) -> ToolResult {
        if background {
            return ToolResult::error(
                ERR_BAD_ARGS,
                format!(
                    "{WORKFLOW_TOOL_NAME}: \"resume\" runs synchronously; omit \"background\" \
                     and use {{\"resume\": \"{job_id}\"}} with \"path\""
                ),
            );
        }
        if !h_agent_team::valid_name(job_id) {
            return ToolResult::error(
                ERR_BAD_ARGS,
                format!("{WORKFLOW_TOOL_NAME}: {job_id:?} is not a valid job id"),
            );
        }
        let store = self.store();
        let mut record = match self.load_record(job_id) {
            Ok(Some(record)) => record,
            Ok(None) => {
                return ToolResult::error(
                    CODE_NOT_FOUND,
                    format!("{WORKFLOW_TOOL_NAME}: no workflow job {job_id:?}"),
                )
            }
            Err(why) => {
                return ToolResult::error(CODE_IO_ERROR, format!("{WORKFLOW_TOOL_NAME}: {why}"))
            }
        };
        if record.kind != "workflow" {
            return ToolResult::error(
                ERR_BAD_ARGS,
                format!(
                    "{WORKFLOW_TOOL_NAME}: job {job_id} is a {} run, not a workflow",
                    record.kind
                ),
            );
        }
        self.settle_if_stale(&store, job_id, &mut record);
        if record.status == h_agent_team::RunStatus::Running {
            return ToolResult::error(
                "job_running",
                format!(
                    "{WORKFLOW_TOOL_NAME}: job {job_id} is still running; poll \
                     {{\"{WORKFLOW_TOOL_NAME}\": {{\"job\": \"{job_id}\"}}}} or cancel it first"
                ),
            );
        }
        let board_root = self.root.join(sanitise(job_id));
        if !board_root.join(h_agent_team::BOARD_FILE).exists() {
            return ToolResult::error(
                CODE_NOT_FOUND,
                format!(
                    "{WORKFLOW_TOOL_NAME}: job {job_id} has no board to resume at {}",
                    board_root.display()
                ),
            );
        }
        let board = match h_agent_team::Board::open(&board_root) {
            Ok(board) => board,
            Err(err) => {
                return ToolResult::error(
                    CODE_IO_ERROR,
                    format!(
                        "{WORKFLOW_TOOL_NAME}: open board {}: {err}",
                        board_root.display()
                    ),
                )
            }
        };
        let report = match h_agent_team::run_workflow(
            workflow,
            &board,
            &board_root,
            self.runner.as_ref(),
            self.parallel,
        ) {
            Ok(report) => report,
            Err(err) => {
                return ToolResult::error(
                    CODE_IO_ERROR,
                    format!(
                        "{WORKFLOW_TOOL_NAME}: resume {}: {}",
                        workflow.name,
                        err.message()
                    ),
                )
            }
        };
        let result = match serde_json::to_value(&report) {
            Ok(value) => value,
            Err(err) => {
                return ToolResult::error(
                    CODE_IO_ERROR,
                    format!("{WORKFLOW_TOOL_NAME}: encode resumed report: {err}"),
                )
            }
        };
        let completed = report.ok();
        record.settle(
            if completed {
                h_agent_team::RunStatus::Completed
            } else {
                h_agent_team::RunStatus::Incomplete
            },
            Some(result),
            if completed {
                None
            } else {
                Some("resumed run left steps incomplete".into())
            },
        );
        record.cancel_requested = false;
        if let Err(error) = store.save(&record) {
            return ToolResult::error(
                CODE_IO_ERROR,
                format!("{WORKFLOW_TOOL_NAME}: save resumed job {job_id}: {error}"),
            );
        }
        let (text, cut) = truncate(&render_workflow(&report), effective_limits(self.limits));
        let mut out = ToolResult::ok(text);
        out.truncated = cut;
        out.meta.insert("jobId".into(), json!(job_id));
        out.meta
            .insert("status".into(), json!(record.status.as_str()));
        out.meta.insert("workflow".into(), json!(record.name));
        out.meta.insert("resumed".into(), json!(true));
        attach_report_meta(&mut out, &report);
        if !completed {
            out.is_error = true;
            out.code = CODE_WORKFLOW_INCOMPLETE.to_string();
        }
        out
    }

    fn cancel(&self, job_id: &str) -> ToolResult {
        if job_id.trim().is_empty() {
            return ToolResult::error(
                ERR_BAD_ARGS,
                format!("{WORKFLOW_TOOL_NAME}: \"cancel\" must name a job"),
            );
        }
        let store = self.store();
        let record = match store.request_cancel(job_id) {
            Ok(Some(record)) => record,
            Ok(None) => {
                return ToolResult::error(
                    CODE_NOT_FOUND,
                    format!("{WORKFLOW_TOOL_NAME}: no workflow job {job_id:?}"),
                )
            }
            Err(error) => {
                return ToolResult::error(CODE_IO_ERROR, format!("{WORKFLOW_TOOL_NAME}: {error}"))
            }
        };
        if record.status != h_agent_team::RunStatus::Running {
            return ToolResult::error(
                "job_not_running",
                format!(
                    "{WORKFLOW_TOOL_NAME}: job {job_id} is already {}",
                    record.status.as_str()
                ),
            );
        }
        let local = active_token(&self.root, job_id);
        if let Some(token) = &local {
            token.store(true, Ordering::SeqCst);
        }
        let mut out = ToolResult::ok(format!(
            "workflow job {job_id}: cancellation requested{}; poll with \
             {{\"{WORKFLOW_TOOL_NAME}\": {{\"job\": \"{job_id}\"}}}} until it settles",
            if local.is_none() {
                " (owner process will observe it on its next heartbeat)"
            } else {
                ""
            }
        ));
        out.meta.insert("jobId".into(), json!(job_id));
        out.meta.insert("status".into(), json!("cancelling"));
        out
    }

    fn start_background(&self, call_id: &str, workflow: h_agent_team::Workflow) -> ToolResult {
        let job_id = sanitise(call_id);
        let board_root = self.root.join(&job_id);
        let board = match h_agent_team::Board::open(&board_root) {
            Ok(board) => board,
            Err(err) => {
                return ToolResult::error(
                    CODE_IO_ERROR,
                    format!(
                        "{WORKFLOW_TOOL_NAME}: open board {}: {err}",
                        board_root.display()
                    ),
                )
            }
        };
        drop(board);
        let store = self.store();
        let mut record =
            h_agent_team::RunRecord::new(job_id.clone(), "workflow", workflow.name.clone());
        record.renew_lease(h_agent_team::DEFAULT_LEASE_MS);
        if let Err(err) = store.save(&record) {
            return ToolResult::error(
                CODE_IO_ERROR,
                format!("{WORKFLOW_TOOL_NAME}: write run record for {job_id}: {err}"),
            );
        }
        let cancel_token = register_active(&self.root, &job_id);
        let runner = Arc::clone(&self.runner);
        let parallel = self.parallel;
        let thread_record = record.clone();
        let thread_store = store.clone();
        let thread_root = self.root.clone();
        let thread_job_id = job_id.clone();
        let thread_cancel = Arc::clone(&cancel_token);
        let spawned = std::thread::Builder::new()
            .name(format!("workflow-{job_id}"))
            .spawn(move || {
                let heartbeat_stop = Arc::new(AtomicBool::new(false));
                let heartbeat = {
                    let stop = Arc::clone(&heartbeat_stop);
                    let store = thread_store.clone();
                    let id = thread_job_id.clone();
                    let cancel = Arc::clone(&thread_cancel);
                    std::thread::Builder::new()
                        .name(format!("workflow-heartbeat-{}", id))
                        .spawn(move || {
                            while !stop.load(Ordering::Relaxed) {
                                if let Ok(Some(record)) =
                                    store.heartbeat(&id, h_agent_team::DEFAULT_LEASE_MS)
                                {
                                    if record.cancel_requested {
                                        cancel.store(true, Ordering::SeqCst);
                                    }
                                }
                                for _ in 0..5 {
                                    if stop.load(Ordering::Relaxed) {
                                        break;
                                    }
                                    std::thread::sleep(std::time::Duration::from_millis(200));
                                }
                            }
                        })
                        .ok()
                };
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                    || -> h_agent_core::Result<h_agent_team::WorkflowReport> {
                        let board = h_agent_team::Board::open(&board_root)?;
                        h_agent_team::run_workflow_with_cancel(
                            &workflow,
                            &board,
                            &board_root,
                            runner.as_ref(),
                            parallel,
                            Some(Arc::clone(&thread_cancel)),
                        )
                    },
                ));
                // Stop heartbeats before settling, so an in-flight heartbeat
                // write can never overwrite the terminal record.
                heartbeat_stop.store(true, Ordering::Relaxed);
                if let Some(handle) = heartbeat {
                    let _ = handle.join();
                }
                let mut finished = thread_record;
                match outcome {
                    Ok(Ok(report)) => {
                        let result = serde_json::to_value(&report).ok();
                        if thread_cancel.load(Ordering::SeqCst) && !report.ok() {
                            finished.settle(
                                h_agent_team::RunStatus::Cancelled,
                                result,
                                Some("workflow cancelled".into()),
                            );
                        } else {
                            let status = if report.ok() {
                                h_agent_team::RunStatus::Completed
                            } else {
                                h_agent_team::RunStatus::Incomplete
                            };
                            finished.settle(status, result, None);
                        }
                    }
                    Ok(Err(err)) => {
                        finished.settle(
                            h_agent_team::RunStatus::Failed,
                            None,
                            Some(err.message().to_string()),
                        );
                    }
                    Err(_) => {
                        finished.settle(
                            h_agent_team::RunStatus::Failed,
                            None,
                            Some("workflow worker panicked before settling".into()),
                        );
                    }
                }
                let _ = thread_store.save(&finished);
                clear_active(&thread_root, &thread_job_id);
            });
        if let Err(err) = spawned {
            clear_active(&self.root, &job_id);
            record.settle(
                h_agent_team::RunStatus::Failed,
                None,
                Some(format!("spawn workflow job: {err}")),
            );
            let _ = store.save(&record);
            return ToolResult::error(
                CODE_IO_ERROR,
                format!("{WORKFLOW_TOOL_NAME}: spawn job {job_id}: {err}"),
            );
        }

        let mut out = ToolResult::ok(format!(
            "workflow {:?} started in background as job {job_id}; poll with \
             {{\"{WORKFLOW_TOOL_NAME}\": {{\"job\": \"{job_id}\"}}}}",
            record.name
        ));
        out.meta.insert("jobId".into(), json!(job_id));
        out.meta.insert("status".into(), json!("running"));
        out.meta.insert("background".into(), json!(true));
        out.meta.insert("workflow".into(), json!(record.name));
        out
    }
}

fn attach_report_meta(out: &mut ToolResult, report: &h_agent_team::WorkflowReport) {
    out.meta.insert("steps".into(), json!(report.steps.len()));
    out.meta.insert("levels".into(), json!(report.levels));
    out.meta.insert(
        "failed".into(),
        json!(report.steps.iter().filter(|step| !step.ok).count()),
    );
    out.meta
        .insert("skipped".into(), json!(report.skipped.len()));
    if !report.problems.is_empty() {
        out.meta.insert("problems".into(), json!(report.problems));
    }
}

fn render_run(
    record: &h_agent_team::RunRecord,
    report: Option<&h_agent_team::WorkflowReport>,
) -> String {
    let mut out = format!(
        "workflow job {} ({}): {}\n",
        record.id,
        record.name,
        record.status.as_str()
    );
    if let Some(report) = report {
        out.push_str(&render_workflow(report));
    } else if let Some(error) = &record.error {
        out.push_str(error);
        out.push('\n');
    }
    out
}

impl Tool for WorkflowTool {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: WORKFLOW_TOOL_NAME.to_string(),
            description: format!(
                "Run a workflow document: a JSON file naming steps, each with a prompt and the \
                 steps it depends on. Steps at the same level run in parallel (at most {} at \
                 once); a failed step skips everything that needed it. The report lists every \
                 step and why it did or did not run. Pass \"background\": true to start it as a \
                 pollable job (returns a jobId; call again with \"job\": \"<jobId>\" to read \
                 progress and the final report, or \"cancel\": \"<jobId>\" to ask the \
                 owner process to stop it, or \"list\": true to list recorded jobs). Pass \
                 \"resume\": \"<jobId>\" with \"path\" to re-run a settled job synchronously \
                 on its existing board, keeping completed steps. Use this when the plan is \
                 known before the work starts; use `team` when the split is decided per call.",
                self.parallel
            ),
            schema: json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Workflow document, relative to the workspace (for example \"workflows/review.json\"). Required for a run; absolute paths and \"..\" are refused."
                    },
                    "background": {
                        "type": "boolean",
                        "description": "Start the workflow on a background job and return its jobId immediately. Poll with {\"job\": \"<jobId>\"}."
                    },
                    "job": {
                        "type": "string",
                        "description": "Return the status and report of a background workflow job started by an earlier call."
                    },
                    "cancel": {
                        "type": "string",
                        "description": "Ask a running background workflow job to stop; its owning process observes the request on its next heartbeat. Poll {\"job\": \"<jobId>\"} until it settles."
                    },
                    "list": {
                        "type": "boolean",
                        "description": "List background workflow jobs recorded under this workspace, newest first."
                    },
                    "resume": {
                        "type": "string",
                        "description": "With \"path\": re-run a settled background workflow job synchronously on its existing board. Completed steps are reused; steps that failed or were skipped run again."
                    }
                },
                "anyOf": [
                    {"required": ["path"]},
                    {"required": ["job"]},
                    {"required": ["cancel"]},
                    {"required": ["list"]}
                ]
            }),
        }
    }

    fn call(&self, call: Call) -> ToolResult {
        let args: WorkflowArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(fail) => return fail,
        };
        if args.list {
            return self.list_runs();
        }
        if !args.cancel.trim().is_empty() {
            return self.cancel(args.cancel.trim());
        }
        if !args.job.trim().is_empty() {
            return self.status(&args.job);
        }
        let path = match self.resolve(&args.path) {
            Ok(path) => path,
            Err(why) => {
                return ToolResult::error(ERR_BAD_ARGS, format!("{WORKFLOW_TOOL_NAME}: {why}"))
            }
        };
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return ToolResult::error(
                    CODE_NOT_FOUND,
                    format!(
                        "{WORKFLOW_TOOL_NAME}: no workflow document at {}",
                        path.display()
                    ),
                )
            }
            Err(err) => {
                return ToolResult::error(
                    CODE_IO_ERROR,
                    format!("{WORKFLOW_TOOL_NAME}: read {}: {err}", path.display()),
                )
            }
        };
        let workflow = match h_agent_team::Workflow::parse(&bytes) {
            Ok(workflow) => workflow,
            Err(err) => {
                // A document that does not parse is the caller's own doing, and
                // the message names the member and the rule it broke.
                return ToolResult::error(
                    ERR_BAD_ARGS,
                    format!(
                        "{WORKFLOW_TOOL_NAME}: {}: {}",
                        path.display(),
                        err.message()
                    ),
                );
            }
        };
        if !args.resume.trim().is_empty() {
            return self.resume(args.resume.trim(), &workflow, args.background);
        }
        if args.background {
            return self.start_background(&call.id, workflow);
        }

        self.run_foreground(&call.id, &workflow)
    }
}

/// The report as the model should read it: one line per step, then the steps
/// that never ran and the board's own complaints.
fn render_workflow(report: &h_agent_team::WorkflowReport) -> String {
    let ok = report.steps.iter().filter(|step| step.ok).count();
    let mut out = format!(
        "workflow {}: {} step(s) over {} level(s), {ok} ok, {} failed, {} skipped\n",
        report.name,
        report.steps.len(),
        report.levels,
        report.steps.len() - ok,
        report.skipped.len()
    );
    for step in &report.steps {
        let state = if !step.ok {
            "failed"
        } else if step.resumed {
            "reused"
        } else {
            "ok"
        };
        out.push_str(&format!("- {} ({}): {}\n", step.id, state, step.note));
        if !step.output.trim().is_empty() {
            out.push_str("  output:\n");
            for line in step.output.lines() {
                out.push_str(&format!("    {line}\n"));
            }
        }
    }
    for skip in &report.skipped {
        out.push_str(&format!("- {} skipped: {}\n", skip.id, skip.why));
    }
    if !report.problems.is_empty() {
        out.push_str("problems:\n");
        for problem in &report.problems {
            out.push_str(&format!("- {problem}\n"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct Recorder {
        seen: Mutex<Value>,
    }

    impl Tool for Recorder {
        fn spec(&self) -> ToolSpec {
            h_agent_llm::ToolSpec {
                name: "subagent".into(),
                description: "fake".into(),
                schema: json!({"type":"object"}),
            }
        }

        fn call(&self, call: Call) -> ToolResult {
            *self.seen.lock().expect("seen") = call.args;
            ToolResult::ok("ok")
        }
    }

    fn roster() -> h_agent_experts::Set {
        let root =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../experts/tests/fixtures/good");
        h_agent_experts::scan(&root).expect("fixture roster")
    }

    fn call(args: Value) -> Call {
        Call {
            id: "c1".into(),
            name: "subagent".into(),
            args,
            workspace: ".".into(),
            approved_escalation: false,
            deadline: None,
        }
    }

    #[test]
    fn a_persona_that_names_an_expert_supplies_the_brief_and_its_tool_filter() {
        let recorder = Arc::new(Recorder {
            seen: Mutex::new(Value::Null),
        });
        let tool = ExpertAwareSubagent::new(recorder.clone(), roster());
        let out = tool.call(call(json!({
            "prompt": "review this",
            "persona": "rust-concurrency-review",
            "tools": ["fs_read", "shell"]
        })));
        assert!(!out.is_error);
        assert_eq!(
            out.meta.get("expert"),
            Some(&json!("rust-concurrency-review"))
        );
        let seen = recorder.seen.lock().expect("seen").clone();
        assert_eq!(seen["tools"], json!(["fs_read"]));
        assert!(
            seen["system"]
                .as_str()
                .is_some_and(|text| text.contains("You review Rust concurrency changes.")),
            "{seen}"
        );
    }

    #[test]
    fn an_omitted_tool_list_gets_the_experts_list_and_an_unknown_persona_is_untouched() {
        let recorder = Arc::new(Recorder {
            seen: Mutex::new(Value::Null),
        });
        let tool = ExpertAwareSubagent::new(recorder.clone(), roster());
        tool.call(call(json!({
            "prompt": "review this",
            "persona": "rust-concurrency-review"
        })));
        let seen = recorder.seen.lock().expect("seen").clone();
        assert_eq!(seen["tools"], json!(["fs_read", "fs_grep"]));

        tool.call(call(json!({"prompt": "x", "persona": "not-in-the-roster"})));
        let seen = recorder.seen.lock().expect("seen").clone();
        assert!(seen.get("tools").is_none(), "{seen}");
        assert!(seen.get("system").is_none(), "{seen}");
    }

    #[test]
    fn a_team_member_that_names_an_expert_gets_the_brief_and_its_tool_filter() {
        let recorder = Arc::new(Recorder {
            seen: Mutex::new(Value::Null),
        });
        let tool = ExpertAwareTeam::new(recorder.clone(), roster());
        let out = tool.call(call(json!({
            "members": [
                {
                    "name": "reviewer",
                    "prompt": "review this",
                    "expert": "rust-concurrency-review",
                    "tools": ["fs_read", "shell"]
                },
                {
                    "name": "plain",
                    "prompt": "do something else"
                }
            ]
        })));
        assert!(!out.is_error);
        assert_eq!(
            out.meta.get("experts"),
            Some(&json!(["rust-concurrency-review"]))
        );
        let seen = recorder.seen.lock().expect("seen").clone();
        let members = seen["members"].as_array().expect("members");
        assert_eq!(members[0]["tools"], json!(["fs_read"]));
        assert_eq!(members[0]["persona"], json!("rust-concurrency-review"));
        assert!(
            members[0]["prompt"]
                .as_str()
                .is_some_and(|text| text.contains("You review Rust concurrency changes.")),
            "{}",
            members[0]
        );
        assert!(members[1].get("tools").is_none(), "{}", members[1]);
        assert!(members[1].get("persona").is_none(), "{}", members[1]);
    }

    fn scratch(name: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!(
            "agent-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("scratch dir");
        base
    }

    fn workflow_call(args: Value) -> Call {
        Call {
            id: "wf-1".into(),
            name: WORKFLOW_TOOL_NAME.into(),
            args,
            workspace: ".".into(),
            approved_escalation: false,
            deadline: None,
        }
    }

    #[test]
    fn a_workflow_document_runs_every_step_and_reports_it() {
        let base = scratch("workflow-ok");
        std::fs::create_dir_all(base.join("flows")).expect("dir");
        let doc = json!({
            "v": 1,
            "name": "review",
            "steps": [
                {"id": "read", "prompt": "read the diff"},
                {"id": "test", "prompt": "run the tests", "needs": ["read"]}
            ]
        });
        std::fs::write(base.join("flows/review.json"), doc.to_string()).expect("write");

        let tool = WorkflowTool::new(
            Arc::new(h_agent_team::RecordingRunner::succeeding()),
            base.join("boards"),
            base.clone(),
            2,
            Limits::default(),
        );
        let out = tool.call(workflow_call(json!({"path": "flows/review.json"})));
        assert!(!out.is_error, "{}", out.output);
        assert_eq!(out.meta.get("steps"), Some(&json!(2)));
        assert_eq!(out.meta.get("levels"), Some(&json!(2)));
        assert!(out.output.contains("read (ok)"), "{}", out.output);
        assert!(out.output.contains("test (ok)"), "{}", out.output);
        let job_id = out
            .meta
            .get("jobId")
            .and_then(Value::as_str)
            .expect("foreground run returns a jobId");
        assert_eq!(out.meta.get("status"), Some(&json!("completed")));
        let record = h_agent_team::RunStore::new(base.join("boards"))
            .load(job_id)
            .expect("load")
            .expect("foreground workflow writes a run record");
        assert_eq!(record.status, h_agent_team::RunStatus::Completed);
        let listed = tool.call(workflow_call(json!({"list": true})));
        assert_eq!(listed.meta.get("count"), Some(&json!(1)));
        assert_eq!(listed.meta["jobs"][0]["jobId"], json!(job_id));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_background_workflow_job_is_pollable_and_survives_later_calls() {
        let base = scratch("workflow-background");
        std::fs::create_dir_all(base.join("flows")).expect("dir");
        let doc = json!({
            "v": 1,
            "name": "review",
            "steps": [
                {"id": "read", "prompt": "read the diff"},
                {"id": "test", "prompt": "run the tests", "needs": ["read"]}
            ]
        });
        std::fs::write(base.join("flows/review.json"), doc.to_string()).expect("write");
        let tool = WorkflowTool::new(
            Arc::new(h_agent_team::RecordingRunner::succeeding()),
            base.join("boards"),
            base.clone(),
            2,
            Limits::default(),
        );

        let started = tool.call(workflow_call(
            json!({"path": "flows/review.json", "background": true}),
        ));
        assert!(!started.is_error, "{}", started.output);
        let job_id = started
            .meta
            .get("jobId")
            .and_then(Value::as_str)
            .expect("jobId")
            .to_string();
        assert_eq!(started.meta.get("status"), Some(&json!("running")));
        assert!(started.output.contains("started in background"));
        assert!(base
            .join("boards")
            .join(&job_id)
            .join(h_agent_team::RUN_FILE)
            .exists());

        let mut finished = None;
        for _ in 0..200 {
            let polled = tool.call(workflow_call(json!({"job": job_id})));
            assert!(!polled.is_error, "{}", polled.output);
            let status = polled
                .meta
                .get("status")
                .and_then(Value::as_str)
                .expect("status")
                .to_string();
            if status != "running" {
                finished = Some(polled);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let finished = finished.expect("background workflow finishes");
        assert_eq!(finished.meta.get("status"), Some(&json!("completed")));
        assert!(finished.output.contains("read (ok)"), "{}", finished.output);
        assert!(finished.output.contains("test (ok)"), "{}", finished.output);

        let listed = tool.call(workflow_call(json!({"list": true})));
        assert!(!listed.is_error, "{}", listed.output);
        assert_eq!(listed.meta.get("count"), Some(&json!(1)));
        assert_eq!(listed.meta["jobs"][0]["jobId"], json!(job_id));
        assert_eq!(listed.meta["jobs"][0]["status"], json!("completed"));
        assert!(listed.output.contains("[completed]"), "{}", listed.output);

        let missing = tool.call(workflow_call(json!({"job": "wf-missing"})));
        assert!(missing.is_error);
        assert_eq!(missing.code, CODE_NOT_FOUND);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_rendered_workflow_shows_step_output() {
        let report = h_agent_team::WorkflowReport {
            name: "review".into(),
            levels: 1,
            steps: vec![h_agent_team::StepReport {
                id: "read".into(),
                worker: "w-read".into(),
                ok: true,
                note: "done".into(),
                output: "first line\nsecond line".into(),
                resumed: false,
                attempts: 1,
            }],
            skipped: Vec::new(),
            tasks: h_agent_team::TaskCounts::default(),
            problems: Vec::new(),
        };
        let rendered = render_workflow(&report);
        assert!(
            rendered.contains("  output:\n    first line\n    second line\n"),
            "{rendered}"
        );
    }

    #[test]
    fn a_settled_workflow_job_resumes_on_its_board() {
        let base = scratch("workflow-resume");
        std::fs::create_dir_all(base.join("flows")).expect("dir");
        let doc = json!({
            "v": 1,
            "name": "resume",
            "steps": [
                {"id": "read", "prompt": "read the diff"},
                {"id": "test", "prompt": "fail this step", "needs": ["read"]}
            ]
        });
        std::fs::write(base.join("flows/resume.json"), doc.to_string()).expect("write");
        let boards = base.join("boards");
        let first_runner = h_agent_team::RecordingRunner::from_fn(|worker| {
            if worker.spec.prompt.contains("fail this step") {
                Ok(h_agent_team::WorkerResult::failed("not yet"))
            } else {
                Ok(h_agent_team::WorkerResult::ok("read output"))
            }
        });
        let tool = WorkflowTool::new(
            Arc::new(first_runner),
            boards.clone(),
            base.clone(),
            2,
            Limits::default(),
        );
        let started = tool.call(workflow_call(json!({
            "path": "flows/resume.json",
            "background": true
        })));
        assert!(!started.is_error, "{}", started.output);
        let job_id = started
            .meta
            .get("jobId")
            .and_then(Value::as_str)
            .expect("jobId")
            .to_string();
        let mut incomplete = None;
        for _ in 0..200 {
            let polled = tool.call(workflow_call(json!({"job": job_id})));
            if polled.meta.get("status").and_then(Value::as_str) != Some("running") {
                incomplete = Some(polled);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let incomplete = incomplete.expect("first run settles");
        assert_eq!(incomplete.meta.get("status"), Some(&json!("incomplete")));
        assert_eq!(incomplete.meta.get("failed"), Some(&json!(1)));
        assert_eq!(incomplete.meta.get("steps"), Some(&json!(2)));

        let succeeding = Arc::new(h_agent_team::RecordingRunner::succeeding());
        let runner: Arc<dyn h_agent_team::WorkerRunner> = succeeding.clone();
        let resumer = WorkflowTool::new(runner, boards.clone(), base.clone(), 2, Limits::default());
        let resumed = resumer.call(workflow_call(json!({
            "path": "flows/resume.json",
            "resume": job_id
        })));
        assert!(!resumed.is_error, "{}", resumed.output);
        assert_eq!(resumed.meta.get("status"), Some(&json!("completed")));
        assert_eq!(resumed.meta.get("resumed"), Some(&json!(true)));
        assert!(
            resumed.output.contains("read (reused)"),
            "{}",
            resumed.output
        );
        assert!(resumed.output.contains("test (ok)"), "{}", resumed.output);
        assert_eq!(
            succeeding.calls(),
            1,
            "the completed step must not run again"
        );
        let record = h_agent_team::RunStore::new(&boards)
            .load(&job_id)
            .expect("load")
            .expect("record");
        assert_eq!(record.status, h_agent_team::RunStatus::Completed);

        let running = resumer.call(workflow_call(
            json!({"path": "flows/resume.json", "resume": job_id, "background": true}),
        ));
        assert!(running.is_error);
        assert_eq!(running.code, ERR_BAD_ARGS);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_durable_cancel_request_is_observed_by_the_heartbeat() {
        let base = scratch("workflow-cancel-request");
        std::fs::create_dir_all(base.join("flows")).expect("dir");
        let doc = json!({
            "v": 1,
            "name": "waits2",
            "steps": [{"id": "slow", "prompt": "wait until cancelled"}]
        });
        std::fs::write(base.join("flows/waits2.json"), doc.to_string()).expect("write");
        let boards = base.join("boards");
        let tool = WorkflowTool::new(
            Arc::new(WaitsForCancel),
            boards.clone(),
            base.clone(),
            1,
            Limits::default(),
        );
        let started = tool.call(workflow_call(
            json!({"path": "flows/waits2.json", "background": true}),
        ));
        assert!(!started.is_error, "{}", started.output);
        let job_id = started
            .meta
            .get("jobId")
            .and_then(Value::as_str)
            .expect("jobId")
            .to_string();
        let store = h_agent_team::RunStore::new(&boards);
        let requested = store
            .request_cancel(&job_id)
            .expect("request cancel")
            .expect("record");
        assert!(requested.cancel_requested);

        let mut settled = None;
        for _ in 0..250 {
            let polled = tool.call(workflow_call(json!({"job": job_id})));
            let status = polled
                .meta
                .get("status")
                .and_then(Value::as_str)
                .expect("status")
                .to_string();
            if status != "running" {
                settled = Some(polled);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let settled = settled.expect("heartbeat observes cancel and settles the run");
        assert_eq!(settled.meta.get("status"), Some(&json!("cancelled")));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_running_record_left_by_another_owner_is_marked_orphaned() {
        let base = scratch("workflow-orphan");
        let boards = base.join("boards");
        let store = h_agent_team::RunStore::new(&boards);
        let mut record = h_agent_team::RunRecord::new("wf-orphan", "workflow", "review");
        record.owner_pid = Some(999_999);
        store.save(&record).expect("save running record");
        let tool = WorkflowTool::new(
            Arc::new(h_agent_team::RecordingRunner::succeeding()),
            boards.clone(),
            base.clone(),
            2,
            Limits::default(),
        );

        let polled = tool.call(workflow_call(json!({"job": "wf-orphan"})));
        assert!(polled.is_error, "{}", polled.output);
        assert_eq!(polled.meta.get("status"), Some(&json!("orphaned")));
        assert!(
            polled.output.contains("no longer tracking"),
            "{}",
            polled.output
        );
        let saved = store.load("wf-orphan").expect("load").expect("record");
        assert_eq!(saved.status, h_agent_team::RunStatus::Orphaned);
        assert!(saved.finished_at.is_some());
        let _ = std::fs::remove_dir_all(&base);
    }

    struct WaitsForCancel;

    impl h_agent_team::WorkerRunner for WaitsForCancel {
        fn run(
            &self,
            call: &h_agent_team::Call<'_>,
        ) -> h_agent_core::Result<h_agent_team::WorkerResult> {
            while !call.cancel.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Ok(h_agent_team::WorkerResult::failed("cancelled"))
        }
    }

    #[test]
    fn a_second_tool_instance_can_see_and_cancel_a_running_workflow() {
        let base = scratch("workflow-cancel");
        std::fs::create_dir_all(base.join("flows")).expect("dir");
        let doc = json!({
            "v": 1,
            "name": "waits",
            "steps": [{"id": "slow", "prompt": "wait until cancelled"}]
        });
        std::fs::write(base.join("flows/waits.json"), doc.to_string()).expect("write");
        let start_tool = WorkflowTool::new(
            Arc::new(WaitsForCancel),
            base.join("boards"),
            base.clone(),
            1,
            Limits::default(),
        );
        let started = start_tool.call(workflow_call(
            json!({"path": "flows/waits.json", "background": true}),
        ));
        assert!(!started.is_error, "{}", started.output);
        let job_id = started
            .meta
            .get("jobId")
            .and_then(Value::as_str)
            .expect("jobId")
            .to_string();

        let other = WorkflowTool::new(
            Arc::new(WaitsForCancel),
            base.join("boards"),
            base.clone(),
            1,
            Limits::default(),
        );
        let polled = other.call(workflow_call(json!({"job": job_id})));
        assert!(!polled.is_error, "{}", polled.output);
        assert_eq!(polled.meta.get("status"), Some(&json!("running")));

        let cancelled = other.call(workflow_call(json!({"cancel": job_id})));
        assert!(!cancelled.is_error, "{}", cancelled.output);
        assert_eq!(cancelled.meta.get("status"), Some(&json!("cancelling")));

        let mut settled = None;
        for _ in 0..200 {
            let polled = other.call(workflow_call(json!({"job": job_id})));
            let status = polled
                .meta
                .get("status")
                .and_then(Value::as_str)
                .expect("status")
                .to_string();
            if status != "running" {
                settled = Some(polled);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let settled = settled.expect("cancelled workflow settles");
        assert_eq!(settled.meta.get("status"), Some(&json!("cancelled")));
        assert!(settled.is_error, "{}", settled.output);
        let again = other.call(workflow_call(json!({"cancel": job_id})));
        assert!(again.is_error);
        assert_eq!(again.code, "job_not_running");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_workflow_path_outside_the_workspace_is_refused_by_shape() {
        let base = scratch("workflow-escape");
        let tool = WorkflowTool::new(
            Arc::new(h_agent_team::RecordingRunner::succeeding()),
            base.join("boards"),
            base.clone(),
            2,
            Limits::default(),
        );
        let up = tool.call(workflow_call(json!({"path": "../secret.json"})));
        assert!(up.is_error);
        assert_eq!(up.code, ERR_BAD_ARGS);
        assert!(up.output.contains("\"..\""), "{}", up.output);

        let absolute = tool.call(workflow_call(json!({"path": "C:\\\\flows\\\\x.json"})));
        assert!(absolute.is_error);
        assert_eq!(absolute.code, ERR_BAD_ARGS);
        assert!(absolute.output.contains("relative"), "{}", absolute.output);

        let missing = tool.call(workflow_call(json!({"path": "flows/none.json"})));
        assert_eq!(missing.code, CODE_NOT_FOUND);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_pull_worker_claims_and_runs_further_ready_board_tasks() {
        use h_agent_llm::{Delta, Provider, Request, Stream};
        use std::collections::VecDeque;

        struct ScriptedProvider {
            replies: Mutex<VecDeque<String>>,
            requests: Mutex<Vec<Request>>,
        }
        struct ReplyStream {
            delta: Option<Delta>,
        }
        impl Stream for ReplyStream {
            fn recv(&mut self) -> h_agent_core::Result<Option<Delta>> {
                Ok(self.delta.take())
            }
            fn close(&mut self) {}
        }
        impl Provider for ScriptedProvider {
            fn stream(&self, req: &Request) -> h_agent_core::Result<Box<dyn Stream>> {
                self.requests.lock().expect("requests").push(req.clone());
                let text = self
                    .replies
                    .lock()
                    .expect("replies")
                    .pop_front()
                    .ok_or_else(|| {
                        h_agent_core::Error::new(h_agent_core::ErrorKind::Invalid, "no reply")
                    })?;
                Ok(Box::new(ReplyStream {
                    delta: Some(Delta {
                        text,
                        stop_reason: Some("stop".into()),
                        ..Default::default()
                    }),
                }))
            }
        }

        let base = scratch("pull-worker");
        let provider = Arc::new(ScriptedProvider {
            replies: Mutex::new(VecDeque::from([
                "first answer".to_string(),
                "second answer".to_string(),
            ])),
            requests: Mutex::new(Vec::new()),
        });
        let mut opt = h_agent_subagent::Options::new(
            provider.clone(),
            &base,
            base.to_string_lossy().into_owned(),
            "test-model",
        );
        opt.now = Arc::new(|| 1_777_863_721_000);
        opt.clock = Arc::new(|| 1_777_863_721_000);
        let subagent = Arc::new(h_agent_subagent::Runner::new(opt).expect("subagent runner"));
        let workers = SubagentWorkers::new(subagent, base.to_string_lossy().into_owned());

        let team_root = base.join("team");
        let board = h_agent_team::Board::open(&team_root).expect("board");
        board
            .add_task(h_agent_team::NewTask::new("task one").id("t1"))
            .expect("add t1");
        board
            .add_task(h_agent_team::NewTask::new("task two").id("t2"))
            .expect("add t2");
        let plan = h_agent_team::Plan::new(&team_root).worker(
            h_agent_team::WorkerSpec::new("alpha", "do the work")
                .task("t1")
                .pull(true),
        );
        let report = h_agent_team::run::run(&plan, &board, &workers);
        assert!(report.ok(), "report: {report:?}");
        assert_eq!(
            report.tasks,
            h_agent_team::TaskCounts {
                claimed: 2,
                completed: 2,
                failed: 0
            }
        );
        for id in ["t1", "t2"] {
            assert_eq!(
                board.task(id).expect("task").status,
                h_agent_team::Status::Completed,
                "{id} should be completed"
            );
        }
        let requests = provider.requests.lock().expect("requests");
        assert_eq!(requests.len(), 2, "one child per claimed task");
        let prompts: Vec<String> = requests
            .iter()
            .map(|req| {
                req.messages
                    .iter()
                    .map(|message| message.content.clone())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .collect();
        assert!(prompts[0].contains("task one"), "{}", prompts[0]);
        assert!(prompts[1].contains("task two"), "{}", prompts[1]);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_failed_pulled_task_does_not_reopen_the_already_completed_assigned_task() {
        use h_agent_llm::{Delta, Provider, Request, Stream};

        struct FirstThenError {
            calls: Mutex<usize>,
        }
        struct Reply(Option<Delta>);
        impl Stream for Reply {
            fn recv(&mut self) -> h_agent_core::Result<Option<Delta>> {
                Ok(self.0.take())
            }
            fn close(&mut self) {}
        }
        impl Provider for FirstThenError {
            fn stream(&self, _req: &Request) -> h_agent_core::Result<Box<dyn Stream>> {
                let mut calls = self.calls.lock().expect("calls");
                *calls += 1;
                if *calls == 1 {
                    Ok(Box::new(Reply(Some(Delta {
                        text: "first answer".into(),
                        stop_reason: Some("stop".into()),
                        ..Default::default()
                    }))))
                } else {
                    Err(h_agent_core::Error::new(
                        h_agent_core::ErrorKind::Invalid,
                        "second task exploded",
                    ))
                }
            }
        }

        let base = scratch("pull-failure");
        let provider = Arc::new(FirstThenError {
            calls: Mutex::new(0),
        });
        let mut opt = h_agent_subagent::Options::new(
            provider.clone(),
            &base,
            base.to_string_lossy().into_owned(),
            "test-model",
        );
        opt.now = Arc::new(|| 1_777_863_721_000);
        opt.clock = Arc::new(|| 1_777_863_721_000);
        let subagent = Arc::new(h_agent_subagent::Runner::new(opt).expect("subagent runner"));
        let workers = SubagentWorkers::new(subagent, base.to_string_lossy().into_owned());

        let team_root = base.join("team");
        let board = h_agent_team::Board::open(&team_root).expect("board");
        board
            .add_task(h_agent_team::NewTask::new("task one").id("t1"))
            .expect("add t1");
        board
            .add_task(h_agent_team::NewTask::new("task two").id("t2"))
            .expect("add t2");
        let plan = h_agent_team::Plan::new(&team_root).worker(
            h_agent_team::WorkerSpec::new("alpha", "do the work")
                .task("t1")
                .pull(true),
        );
        let report = h_agent_team::run::run(&plan, &board, &workers);
        assert!(
            !report.ok(),
            "a failed pulled task must still fail the report: {report:?}"
        );
        assert_eq!(
            report.tasks,
            h_agent_team::TaskCounts {
                claimed: 2,
                completed: 1,
                failed: 1
            }
        );
        assert_eq!(
            board.task("t1").expect("t1").status,
            h_agent_team::Status::Completed,
            "the already succeeded assigned task must stay completed"
        );
        assert_eq!(
            board.task("t2").expect("t2").status,
            h_agent_team::Status::Pending,
            "the failed pulled task goes back to pending"
        );
        let worker = report.worker("alpha").expect("alpha");
        assert!(worker.ok, "the assigned task itself succeeded: {worker:?}");
        assert_eq!(worker.text, "first answer");
        assert!(worker.note.contains("task t2 failed"), "{}", worker.note);
        assert_eq!(*provider.calls.lock().expect("calls"), 2);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn the_team_schema_advertises_expert_only_when_a_roster_is_wired() {
        let plain = team_schema(false);
        assert!(
            plain["properties"]["members"]["items"]["properties"]
                .get("expert")
                .is_none(),
            "the plain team tool must not offer a field it ignores: {plain}"
        );

        let aware = team_schema(true);
        assert_eq!(
            aware["properties"]["members"]["items"]["properties"]["expert"]["type"],
            json!("string")
        );
        assert_eq!(aware["required"], json!(["members"]));
        for schema in [&plain, &aware] {
            assert_eq!(schema["properties"]["pull"]["type"], json!("boolean"));
            assert_eq!(schema["properties"]["leaseMs"]["type"], json!("integer"));
            assert_eq!(schema["properties"]["leaseMs"]["minimum"], json!(1));
            assert_eq!(
                schema["properties"]["members"]["items"]["properties"]["pull"]["type"],
                json!("boolean")
            );
        }
    }

    #[test]
    fn the_team_tool_passes_pull_defaults_and_member_overrides_to_workers() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let runner: Arc<dyn h_agent_team::WorkerRunner> = Arc::new(
            h_agent_team::RecordingRunner::from_fn(move |call: &h_agent_team::Call<'_>| {
                sink.lock()
                    .expect("seen")
                    .push((call.name().to_string(), call.spec.pull));
                Ok(h_agent_team::WorkerResult::ok("done"))
            }),
        );
        let base = scratch("team-tool-pull");
        let tool = TeamTool::new(runner, base.join("teams"), 2, Limits::default());
        let mut request = call(json!({
            "pull": true,
            "members": [
                {"name": "alpha", "prompt": "do alpha", "task": "alpha"},
                {"name": "beta", "prompt": "do beta", "task": "beta", "pull": false}
            ]
        }));
        request.name = TEAM_TOOL_NAME.to_string();
        let out = tool.call(request);
        assert!(!out.is_error, "{}", out.output);
        let mut seen = seen.lock().expect("seen").clone();
        seen.sort();
        assert_eq!(
            seen,
            vec![("alpha".to_string(), true), ("beta".to_string(), false)]
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
