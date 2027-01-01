// Wiring helpers take the pieces they connect; a context struct would only
// rename the same list, so the argument count is intentional here.
#![allow(clippy::too_many_arguments)]

//! Tool wiring shared by every host: the built-ins plus the bridges that reach
//! outside this process (MCP servers, installed skills, subagent delegation,
//! plugins, experts and teams).
//!
//! This lives in `h-agent-runtime`, not in `h-agent-tool`, because it is the
//! place that knows all three of "what the operator configured", "which
//! process owns the MCP children" and "who is allowed to approve". The host
//! supplies those as `BuildOptions`; the runtime owns the resulting registry,
//! policy and child-process lifecycle. A library that dialled without owning
//! the lifecycle would leak MCP children on every restart.
//!
//! Ordering matters and is deliberate:
//!
//! 1. built-ins first, so the unconditional names exist even when nothing else
//!    is configured;
//! 2. every MCP tool becomes its own `mcp__<server>__<tool>` entry with an
//!    `ask` rule ahead of the sandbox defaults — a remote process is not the
//!    sandbox, and the operator should see the call before it leaves;
//! 3. one `skill` tool for the whole installed set, registered only when at
//!    least one skill was found (an always-present tool that can only say
//!    "there are no skills" costs tokens on every request);
//! 4. the `subagent` tool last, because it has to be built from the registry
//!    it is about to join.
//!
//! `surfaces` owns the optional experts, skills and workbench phases. Their
//! order is the order in `build`: a workbench may select experts and narrow
//! skills, and it must narrow the registry before a child is handed a copy.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};

#[cfg(test)]
use h_agent_config::Config;
use h_agent_llm::{ToolCall, ToolSpec};
#[cfg(test)]
use h_agent_mcp::ToolDef;
#[cfg(test)]
use h_agent_mcp::{CallResult, Content};
use h_agent_mcp::{Client, Server as McpServer};
#[cfg(test)]
use h_agent_skill::{Set as SkillSet, Skill};
use h_agent_tool::{
    Call, Decision, Executor, ExecutorOptions, Limits, Policy, Registry, Rules, Tool, ACTION_ALLOW,
    ACTION_ASK,
};
#[cfg(test)]
use h_agent_tool::{CODE_NOT_FOUND, CODE_OUTSIDE_WORKSPACE, CODE_TIMEOUT, ERR_BAD_ARGS};

use serde_json::{json, Value};

use crate::bridges;

pub mod auto_review;
mod executor;
pub mod external_hooks;
mod mcp;
mod options;
pub mod plugin_support;
mod ptc_root;
mod skills;
mod surfaces;

pub use executor::NoteLogger;
use executor::{auto_verify_group, ExecutorRunner};
pub use mcp::{escape_mcp_name, mcp_tool_name};
use mcp::{
    mcp_change_surface, mcp_prompt_spec, mcp_resource_spec, mcp_spec, transport_of,
    McpNotificationTool, McpPromptTool, McpRefreshTool, McpResourceTool, McpSurfaces, McpTool,
};
#[cfg(test)]
use mcp::{missing_required_prompt_args, render_block};
pub use options::{BuildOptions, BuildOptionsBuilder};
#[cfg(test)]
use skills::skill_tool;
use skills::{builtin_computer_use_skill, restrict_skills, skill_tool_with_builtins};

/// Prefix of every bridged MCP tool name.
pub const MCP_NAME_PREFIX: &str = "mcp__";

/// The MCP call succeeded at the protocol level but the server said the tool
/// failed. The model should read the text and decide.
pub const CODE_MCP_TOOL_ERROR: &str = "mcp_tool_error";
/// The server is gone for the rest of the session (sticky in `h-agent-mcp`).
pub const CODE_MCP_SERVER_GONE: &str = "mcp_server_gone";
/// A transport or protocol failure that is the remote's fault.
pub const CODE_MCP_CALL_FAILED: &str = "mcp_call_failed";

/// The one tool that exposes every installed skill.
pub const SKILL_TOOL_NAME: &str = "skill";
/// How many skill names the single tool description lists. The description is
/// sent on every request, so an operator with 300 skills must not pay for all
/// of them.
pub const MAX_SKILLS_IN_DESCRIPTION: usize = 24;

/// A line the caller should print on stderr (a skipped server, a skill
/// warning). Collected rather than printed so this module stays testable
/// without capturing a process's stderr.
pub type Notes = Vec<String>;

/// Host-provided MCP OAuth lookup. The interactive browser/loopback login lives
/// in the host (today, `h-agent-cli`); the reusable runtime only asks for a token.
pub trait McpAuth: Send + Sync {
    fn access_token(
        &self,
        oauth: &h_agent_config::MCPOAuthConfig,
        server: &str,
        data_dir: &str,
        ca_file: Option<&str>,
    ) -> std::result::Result<String, String>;
}

/// The operator's rules plus the bridge rules wiring discovered at startup.
///
/// The bridge half is behind a lock because an MCP server can add a tool after
/// the session started. `Rules` itself is immutable, and rebuilding the whole
/// policy would leave every already-built executor on the old copy; this
/// wrapper lets new remote tools ask without losing the base mode.
struct OverlayPolicy {
    base: Rules,
    extra: Arc<RwLock<Vec<h_agent_tool::Rule>>>,
}

impl OverlayPolicy {
    fn new(base: Rules, extra: Arc<RwLock<Vec<h_agent_tool::Rule>>>) -> Self {
        Self { base, extra }
    }
}

/// Append one bridge rule unless the exact rule is already there.
fn push_bridge_rule(extra: &Arc<RwLock<Vec<h_agent_tool::Rule>>>, rule: h_agent_tool::Rule) {
    let mut rules = extra
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if rules.iter().any(|existing| {
        existing.tool == rule.tool && existing.path == rule.path && existing.action == rule.action
    }) {
        return;
    }
    rules.push(rule);
}

impl Policy for OverlayPolicy {
    fn decide(&self, call: &Call) -> (Decision, String) {
        // Bridge rules are checked first, the order `merge` used: a remote
        // tool's `ask` must beat the sandbox mode's `allow`.
        let rules = self
            .extra
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for rule in rules.iter() {
            if rule.tool != "*" && rule.tool != call.name {
                continue;
            }
            // Every bridge rule is name-only today. A path rule here would
            // silently match every call, so skip it rather than widen it.
            if !rule.path.is_empty() {
                continue;
            }
            let decision = match rule.action.as_str() {
                h_agent_tool::ACTION_ALLOW => Decision::Allow,
                h_agent_tool::ACTION_ASK => Decision::Ask,
                h_agent_tool::ACTION_DENY => Decision::Deny,
                _ => continue,
            };
            return (
                decision,
                format!(
                    "bridge rule {:?} -> {} for tool {:?}",
                    rule.tool, rule.action, call.name
                ),
            );
        }
        drop(rules);
        self.base.decide(call)
    }

    fn escalation_is_redundant(&self) -> bool {
        self.base.escalation_is_redundant()
    }
}

/// A fail-closed runner for the unreachable case where root mode was selected
/// but the built registry no longer carries `run_script`. It advertises no
/// tools and refuses any call rather than falling back to the full surface.
struct RefusingRunner {
    reason: String,
}

impl h_agent_agent::ToolRunner for RefusingRunner {
    fn specs(&self) -> Vec<ToolSpec> {
        Vec::new()
    }

    fn run(&self, _call: ToolCall) -> h_agent_core::Result<h_agent_agent::tool::ToolResult> {
        Err(h_agent_core::Error::new(
            h_agent_core::ErrorKind::Invalid,
            self.reason.clone(),
        ))
    }
}

/// The result of wiring: a registry the loop reads specs from, the policy that
/// gates it, and the MCP clients that must be closed on exit.
pub struct WiredTools {
    pub registry: Arc<Registry>,
    pub policy: Arc<dyn Policy>,
    pub notes: Notes,
    approver: Option<Arc<dyn h_agent_tool::Approver>>,
    middleware: Option<Arc<dyn h_agent_tool::ToolMiddleware>>,
    limits: Limits,
    workspace: String,
    clients: Vec<Arc<Mutex<Box<dyn Client>>>>,
    /// Kept alive for the life of the turn: dropping a `Host` unloads every
    /// plugin, and a plugin tool that outlived its host would fail on its first
    /// call with "not loaded".
    plugins: Option<Arc<h_agent_plugin::Host>>,
    /// The rewrite seams contributed by loaded plugins. Empty when no enabled
    /// plugin claims any hook phase, and empty is inert: the loop then never
    /// consults a hook and writes no `hook/rewrite`.
    hooks: h_agent_agent::Hooks,
    /// The seam `run_script` needs: a tool cannot hold the executor that runs
    /// it, because the executor holds the registry that holds the tool. Wiring
    /// builds both in this order, so the tool gets a slot and every executor
    /// built here installs itself into it. `None` when `ptc.enabled` is off.
    script_slot: Option<h_agent_tool::ptc::Slot>,
    /// Published by `bind_cancel`: the per-session cancellation probe the
    /// script engine polls, so a user cancel also interrupts a running script.
    script_cancel: Option<h_agent_tool::ptc::CancelSlot>,
    /// `Some(only)` when the config asked for a verify after every file edit and
    /// this registry actually carries `verify`. Computed once at build so the
    /// loop-facing runner and the subagent adapters cannot disagree.
    auto_verify: Option<String>,
    /// `Some(core)` when the turn runs under a `search: true` pack. The runner
    /// then advertises `core` plus `tool_search` instead of every schema, which
    /// is what the pack was written for: the parts that stay visible, and the
    /// long tail behind a search.
    search_core: Option<Vec<String>>,
    /// The pack's half of the system prompt, already composed: header, prompt,
    /// and — for a `search: true` pack — the long-tail catalog, or — in PTC
    /// root mode — the compact SDK summary. Built here because the pack and
    /// the final registry are both in scope, and a host should not have to
    /// name the `Workbench` type to get its own prompt.
    workbench_prompt: Option<String>,
    /// Prompt sections contributed by loaded external plugins (only plugins
    /// that declare the `prompts` capability and hold `read_prompt`).
    plugin_prompt: String,
    /// Whether the model-visible tool surface is the PTC root mode: only
    /// `run_script` advertised, every other allowed tool reachable from inside
    /// a script. Computed once at build from `ptc.enabled && ptc.root`.
    ptc_root: bool,
    /// Tools a plugin presented as `ptc`-only: hidden from the native schema
    /// array and refused on direct calls, still reachable inside `run_script`.
    ptc_only: Vec<String>,
    /// `tools.spillBytes` / `tools.spillPreviewBytes` resolved at build time.
    spill_bytes: usize,
    spill_preview_bytes: usize,
    /// Policy classes of host-injected (`BuildOptions::extra`) tools, keyed by
    /// name. Kept so `capabilities()` reports the same class execution gates on
    /// instead of looking only at the builtin table.
    host_classes: BTreeMap<String, h_agent_tool::Class>,
}

impl WiredTools {
    /// The executor the loop runs tools through: the registry this wiring built,
    /// the policy that includes every MCP `ask` rule, and the approver the caller
    /// supplied (a human, or nobody).
    pub fn executor(&self) -> Executor {
        let executor = Executor::new(
            Arc::clone(&self.registry),
            ExecutorOptions {
                policy: Some(Arc::clone(&self.policy)),
                approver: self.approver.clone(),
                limits: self.limits,
                workspace: self.workspace.clone(),
                spill_bytes: self.spill_bytes,
                spill_preview_bytes: self.spill_preview_bytes,
                batch_max: h_agent_tool::DEFAULT_BATCH_MAX,
                middleware: self.middleware.clone(),
            },
        );
        self.install_script(&executor);
        executor
    }

    /// Point `run_script` at the executor its inner calls will run on.
    ///
    /// Installing per build rather than once is deliberate: the executor
    /// carries this turn's workspace, and a script from a later turn must not
    /// run in an earlier turn's directory. Nothing happens when `ptc` is off,
    /// and the tool was never registered to notice.
    fn install_script(&self, executor: &Executor) {
        if let Some(slot) = &self.script_slot {
            h_agent_tool::ptc::install(slot, Arc::new(executor.clone()));
        }
        // `agent()` is not filled here: it starts a child through the same worker
        // path `team` uses, so it does not depend on which executor is running
        // this turn's script, and `wiring` fills it once.
    }

    /// Bind `run_script` to the session's cancellation token. The probe reads
    /// the token when polled, so resetting the token for a later turn works
    /// without reinstalling anything.
    pub fn bind_cancel(&self, cancel: &h_agent_agent::Cancel) {
        if let Some(slot) = &self.script_cancel {
            let token = cancel.clone();
            h_agent_tool::ptc::install_cancel(slot, Some(Arc::new(move || token.is_cancelled())));
        }
    }

    /// The same executor, narrowed to the agent loop's `ToolRunner` seam.
    ///
    /// A host that already has a turn loop should not re-implement the adapter:
    /// `ExecutorRunner` lives here because this crate knows both sides.
    ///
    /// The runner a host gets here is the runner the CLI builds for itself:
    ///
    /// - it carries the turn's `auto_verify` (see [`Self::auto_verify`]);
    /// - under a `search: true` pack it advertises `core` plus `tool_search`
    ///   instead of every schema (see [`Self::search_core`]).
    ///
    /// Those two used to live only in `cli/chat/chat/turn.rs`, which built its own
    /// adapter with the same expressions. A host therefore ran with auto verify
    /// off and every long-tail schema on every request — the same config, two
    /// behaviours, and the difference was invisible because the CLI never calls
    /// this function.
    pub fn runner(&self) -> Arc<dyn h_agent_agent::ToolRunner> {
        let base: Arc<dyn h_agent_agent::ToolRunner> = Arc::new(ExecutorRunner {
            executor: self.executor(),
            auto_verify: self.auto_verify.clone(),
            ptc_only: Arc::new(self.ptc_only.clone()),
        });
        if self.ptc_root {
            return match h_agent_agent::ptc_root::PtcRootRunner::new(base) {
                Some(root) => Arc::new(root),
                // `build` refuses root mode before construction when
                // `run_script` is missing, so this branch only guards a host
                // that mutated state outside the builder's view.
                None => Arc::new(RefusingRunner {
                    reason:
                        "PTC root mode requires run_script, but this runtime no longer provides it"
                            .to_string(),
                }),
            };
        }
        match &self.search_core {
            Some(core) => Arc::new(h_agent_agent::search::SearchingRunner::new(
                base,
                core.clone(),
            )),
            None => base,
        }
    }

    /// Whether this runtime presents the PTC root tool surface.
    pub fn ptc_root(&self) -> bool {
        self.ptc_root
    }

    /// The `core` list of the `search: true` pack this turn runs under, or `None`.
    ///
    /// Public because a host that renders its own system prompt wants to know
    /// which names the runner is keeping out of the array.
    pub fn search_core(&self) -> Option<&[String]> {
        self.search_core.as_deref()
    }

    /// The system prompt for this turn: the pack's half, then `base`.
    ///
    /// A `search: true` pack tells the model to read a native-tool catalog, and
    /// that catalog is part of this string — which is why a host should use this
    /// method rather than pasting `pack.prompt` into its own system prompt. The
    /// pasted version promises a catalog that is not there, and the model then
    /// looks for tools it has no way to find.
    ///
    /// `system_for_with_tools` is the same composition, for a caller that already
    /// names the `Workbench`; this one needs nothing but the built wiring.
    pub fn system(&self, base: &str) -> String {
        let Some(prefix) = &self.workbench_prompt else {
            return base.to_owned();
        };
        if prefix.trim().is_empty() {
            return base.to_owned();
        }
        let mut out = prefix.clone();
        if !base.trim().is_empty() {
            out.push_str("\n\n---\n\n");
            out.push_str(base);
        }
        out
    }

    /// Whether this turn asked for a `verify` run after every file edit, and
    /// with which filter (`all` / `test` / `lint` / `build`).
    ///
    /// One value, computed once, read by every runner this wiring builds. It used
    /// to be two: the subagent and worker paths called `auto_verify_group`, while
    /// [`Self::runner`] — the only runner a façade host ever gets — answered
    /// `None` unconditionally. Same config, two behaviours, and the difference
    /// surfaced only in hosts, never in the CLI, because the CLI builds its own
    /// adapter with the same expression.
    pub fn auto_verify(&self) -> Option<&str> {
        self.auto_verify.as_deref()
    }

    /// Names in registry order, for the `tools=N` diagnostic line.
    pub fn names(&self) -> Vec<String> {
        self.registry.names()
    }

    /// Every registered capability, classified by source and search deferral.
    pub fn capabilities(&self) -> Vec<crate::capability::CapabilityDescriptor> {
        if self.ptc_root {
            let visible = [h_agent_agent::ptc_root::ROOT_TOOL.to_string()];
            return crate::capability::describe_all_with_classes(
                &self.registry.names(),
                Some(&visible),
                |name| self.host_classes.get(name).copied(),
            );
        }
        crate::capability::describe_all_with_classes(
            &self.registry.names(),
            self.search_core.as_deref(),
            |name| self.host_classes.get(name).copied(),
        )
    }

    /// Every advertised tool with its description, sorted by name.
    ///
    /// This is the registry view a host turns into the workbench's native-tool
    /// catalog. It is deliberately the registry, not a hand-written list: a
    /// tool that disappears on this platform must disappear from the catalog in
    /// the same build.
    pub fn catalog(&self) -> Vec<ToolSpec> {
        self.registry.specs()
    }

    /// The plugin host, if any plugin was loaded.
    ///
    /// The field exists to keep the host alive: dropping it unloads every plugin
    /// (its `Drop` does that), and a `PluginTool` that outlived its host would
    /// fail on its first call. Reading it is therefore only for callers that want
    /// to ask a plugin something out of band — the tools hold their own `Arc`.
    pub fn plugins(&self) -> Option<&Arc<h_agent_plugin::Host>> {
        self.plugins.as_ref()
    }

    /// Prompt sections contributed by loaded external plugins. Empty when no
    /// loaded plugin declares prompts (or none holds `read_prompt`).
    pub fn plugin_prompt(&self) -> &str {
        &self.plugin_prompt
    }

    /// The hook seams a loaded plugin contributed. Empty means the loop runs
    /// with no extension point installed — the inert case.
    pub fn hooks(&self) -> &h_agent_agent::Hooks {
        &self.hooks
    }

    /// Plan-review closure backed by the configured approver, when there is
    /// one. The review goes through the same approval surface as tool
    /// escalation, using the planning call's own id so a UI can attach the
    /// decision to the visible `tool/call` row.
    pub fn plan_review(&self) -> Option<h_agent_agent::PlanReview> {
        let approver = self.approver.clone()?;
        let workspace = self.workspace.clone();
        Some(Arc::new(move |call_id: &str, plan: &str| {
            let call = h_agent_tool::Call::new(
                call_id,
                h_agent_agent::EXIT_PLAN_TOOL,
                serde_json::json!({ "plan": plan }),
                workspace.clone(),
            );
            let request = h_agent_tool::ApprovalRequest {
                call,
                reason: "Approve the plan and leave plan mode?".to_string(),
                approval_id: String::new(),
            };
            match approver.approve(request) {
                Ok(true) => Ok(h_agent_agent::PlanDecision::Approve),
                Ok(false) => Ok(h_agent_agent::PlanDecision::KeepPlanning(String::new())),
                Err(err) => Err(err),
            }
        }))
    }

    /// Tool-approval closure backed by the configured approver, when there is
    /// one. A pre-tool hook's `ask` (for example DSH's `tools/pre-execute`
    /// `{ kind: "ask" }`) goes through the same approval surface as policy asks.
    /// Without an approver the closure is absent and the agent fails closed.
    pub fn tool_review(&self) -> Option<h_agent_agent::ToolReview> {
        let approver = self.approver.clone()?;
        let workspace = self.workspace.clone();
        Some(Arc::new(
            move |call_id: &str, tool: &str, args: &serde_json::Value, reason: &str| {
                let call = h_agent_tool::Call::new(call_id, tool, args.clone(), workspace.clone());
                let request = h_agent_tool::ApprovalRequest {
                    call,
                    reason: if reason.trim().is_empty() {
                        format!("Approve the call to {tool}?")
                    } else {
                        reason.to_string()
                    },
                    approval_id: String::new(),
                };
                approver.approve(request)
            },
        ))
    }

    /// Close every MCP client. Idempotent; children are killed here, so it must
    /// run before the process exits even on the error paths.
    pub fn close(&mut self) {
        for client in &self.clients {
            let mut guard = match client.lock() {
                Ok(guard) => guard,
                // A poisoned lock means a tool call panicked while holding the
                // connection; closing through the poison is still correct.
                Err(poisoned) => poisoned.into_inner(),
            };
            let _ = guard.close();
        }
        self.clients.clear();
    }
}

impl Drop for WiredTools {
    fn drop(&mut self) {
        self.close();
    }
}

// ---------------------------------------------------------------------------
// Wiring
// ---------------------------------------------------------------------------

/// The system prompt for a turn under `pack`, without a native-tool catalog.
///
/// Most callers want [`system_for_with_tools`]: a search workbench needs the
/// registry's long-tail names in the prompt. This wrapper keeps the old
/// signature for prompts that do not carry tools.
pub fn system_for(pack: Option<&h_agent_workbench::Workbench>, base: &str) -> String {
    system_for_with_tools(pack, base, &[])
}

/// The system prompt for a turn under `pack`, with the native-tool catalog.
///
/// The pack body goes first, then a catalog generated from `tools`, then the
/// caller's own prompt after a rule. The catalog is only for packs with
/// `search: true`: those are the packs whose `tools` array contains the core
/// set, so a list of long-tail names is the missing half. A pack that
/// advertises every schema does not need the duplicate.
///
/// Pure: no clock, no filesystem, no randomness. Two calls with the same pack,
/// base and tool list produce the same bytes, which is what makes the prompt
/// fingerprint in `request/context` a stable identity.
pub fn system_for_with_tools(
    pack: Option<&h_agent_workbench::Workbench>,
    base: &str,
    tools: &[ToolSpec],
) -> String {
    system_for_with_tools_mode(pack, base, tools, false)
}

/// The same composition with the PTC root-mode switch.
///
/// In root mode the native-tool catalog is replaced by a compact SDK summary:
/// signatures for every registered tool plus a pointer to `help(name)` for the
/// full schema. The pack body stays so repository rules survive; the root
/// section says explicitly that it overrides the pack's own tool-layer wording.
pub fn system_for_with_tools_mode(
    pack: Option<&h_agent_workbench::Workbench>,
    base: &str,
    tools: &[ToolSpec],
    ptc_root: bool,
) -> String {
    let ptc_root = ptc_root || pack.is_some_and(|pack| pack.ptc_root());
    let mut out = String::new();
    if let Some(pack) = pack {
        out.push_str(&format!(
            "<!-- workbench:{} -->\n\n{}",
            pack.slug,
            pack.full_prompt()
        ));
    }
    if ptc_root {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(&ptc_root::root_prompt(tools));
    } else if let Some(pack) = pack {
        let catalog = native_catalog(pack, tools);
        if !catalog.is_empty() {
            out.push_str("\n\n");
            out.push_str(&catalog);
        }
    }
    if !base.trim().is_empty() {
        if !out.is_empty() {
            out.push_str("\n\n---\n\n");
        }
        out.push_str(base);
    }
    out
}

/// The long-tail half of a search workbench, rendered from registry specs.
///
/// Core tools are already in the `tools` array every step, so repeating them
/// here only spends tokens. `batch` and `tool_search` are adapter mechanics,
/// not native tools the model should try to load. Everything else is listed
/// with a one-line description; the model still has to load a schema before it
/// can call one, because a name alone is not an argument contract.
fn native_catalog(pack: &h_agent_workbench::Workbench, tools: &[ToolSpec]) -> String {
    if !pack.search {
        return String::new();
    }
    let mut rows = catalog_rows(&pack.core, tools);
    // This catalog is the native half. MCP tools carry the `mcp__` prefix and
    // plugin tools carry the plugin name plus `.`, so both stay behind
    // `tool_search {"list": true}`: their set is dynamic and can be large.
    // `catalog_rows` already removed those names; this pass applies the pack's
    // own allow/deny list.
    rows.retain(|spec| {
        (pack.unrestricted() || pack.tools.iter().any(|name| name == &spec.name))
            && !pack.deny.iter().any(|name| name == &spec.name)
    });
    render_catalog(rows)
}

/// The long-tail half of a search child's tools, rendered from the specs that
/// survived the child's own `ToolFilter`.
///
/// A child's core set and its long tail both come from the same filtered
/// registry, so the catalog cannot name a tool the child is unable to call.
/// MCP and plugin tools stay out for the same reason they stay out of the main
/// catalog: the child can still see them through `tool_search {"list": true}`.
pub(crate) fn child_catalog(core: &[String], tools: &[ToolSpec]) -> String {
    render_catalog(catalog_rows(core, tools))
}

fn catalog_rows<'a>(core: &[String], tools: &'a [ToolSpec]) -> Vec<&'a ToolSpec> {
    tools
        .iter()
        .filter(|spec| crate::capability::is_search_catalog_row(&spec.name, core))
        .collect()
}

fn render_catalog(mut rows: Vec<&ToolSpec>) -> String {
    if rows.is_empty() {
        return String::new();
    }
    rows.sort_by(|a, b| a.name.cmp(&b.name));
    let mut out = String::from(
        "## 原生工具目录\n\n\
         这些工具不在当前 `tools` 数组里。按名字发 `tool_search` 加载完整 schema，\
         下一步再调用；`core` 工具已经直接可用，不在这里重复。\n\n",
    );
    for spec in rows {
        let description = one_line(&spec.description, 120);
        out.push_str(&format!("- `{}` — {}\n", spec.name, description));
    }
    out
}

/// Collapse a description to one line and clip it on a character boundary.
fn one_line(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = flat.chars();
    let clipped: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        format!("{clipped}…")
    } else {
        clipped
    }
}

// The system prompt with the repository's standing instructions and the
// memories the model is allowed to see is a host adapter: it needs the
// host-owned memory storage and project-instruction reader. The reusable
// runtime only keeps the pure workbench composition in [`system_for`].

/// Resolves platform capabilities once, before any tool is registered.
fn platform_options(options: &BuildOptions<'_>, notes: &mut Notes) -> h_agent_tool::Options {
    let mut tool_options = h_agent_tool::Options::new(options.limits);
    tool_options.data_dir = options.data_dir.clone();
    tool_options.goal = options.goal;
    tool_options.session_log = options.log.clone();
    tool_options.asker = options.asker.clone();
    if options.cfg.files.read_before_write {
        tool_options.fs_observation =
            Some(Arc::new(h_agent_tool::observation::ObservedFiles::new()));
    }
    // The shell tool starts children; this is the enforcer they are submitted to.
    tool_options.sandbox = options.exec_sandbox.clone();
    // Remote shell is an execution surface: only `shell` talks to it. The file
    // tools keep the local workspace, which is why the remote directory must
    // already be the same tree.
    tool_options.remote = match (&options.remote, &options.remote_sandbox) {
        (Some(remote), Some(sandbox)) => Some(remote.clone().with_sandbox(sandbox.clone())),
        (Some(remote), None) => Some(remote.clone()),
        (None, _) => None,
    };
    tool_options.remote_fs = options.remote_fs.clone();
    // The remote browser is a separate capability from the local one: the SSH
    // host must have Node 22 and a Chromium browser in its own PATH. Probe it
    // here so a host without either gets no tool instead of a failing one.
    if let Some(remote) = &options.remote_fs {
        let remote_fs = h_agent_tool::builtin::RemoteFs::new(remote.clone());
        tool_options.remote_browser =
            h_agent_tool::builtin::RemoteBrowserCheck::available(&remote_fs);
        if !tool_options.remote_browser {
            notes.push(format!(
                "remote browser_check disabled on {}: Node 22 and Edge/Chrome/Chromium are required there",
                remote.target()
            ));
        }
    }
    // Browser verification is a platform capability: Node 22 supplies the CDP
    // client, a local Edge/Chrome supplies the browser. Detection happens once
    // here so an absent pair is a missing tool, not a call that always fails.
    tool_options.browser = h_agent_tool::builtin::BrowserCheck::available();
    if !tool_options.browser {
        notes.push("browser_check disabled: Node 22 and Edge/Chrome/Chromium are required".into());
    }
    // A real terminal is a full-access capability on Windows and Unix. The
    // Windows enforcer cannot install an AppContainer on ConPTY's raw
    // CreateProcessW and the Unix sandbox cannot wrap a fork/exec pseudoterminal,
    // so confined modes get no `pty` tool rather than a terminal that silently
    // is not confined.
    tool_options.pty = cfg!(any(windows, unix))
        && options.sandbox == "full-access"
        && options.remote_fs.is_none()
        && options.remote.is_none();
    // The same rule for the real desktop: full-access on Windows only. It is a
    // local capability, so a remote file surface gets no `computer` tool.
    tool_options.computer = cfg!(windows)
        && options.sandbox == "full-access"
        && options.remote_fs.is_none()
        && options.remote.is_none();
    // The ASR adapter runs an operator-supplied local command. Detection here
    // keeps an unconfigured host from advertising a tool that always fails;
    // remote file mode has no local audio to hand it, so it omits the tool too.
    tool_options.asr = options.remote_fs.is_none()
        && std::env::var("H_AGENT_ASR_CMD")
            .map(|value| !value.trim().is_empty())
            .unwrap_or(false);
    // The image adapter runs an operator-supplied local command and writes the
    // published image into the local workspace. Unset means the tool is absent;
    // remote file mode has no local workspace to publish into.
    tool_options.image_gen = options.remote_fs.is_none()
        && std::env::var("H_AGENT_IMAGE_CMD")
            .map(|value| !value.trim().is_empty())
            .unwrap_or(false);
    // The mail adapter reads H_AGENT_EMAIL_* once at wiring time. No account
    // configured means no `email` tool; credentials never enter the schema.
    tool_options.email =
        h_agent_tool::builtin::EmailConfig::from_env_with_dir(Some(options.data_dir.as_path()));
    if tool_options.email.is_none()
        && std::env::var("H_AGENT_EMAIL_ADDRESS")
            .map(|value| !value.trim().is_empty())
            .unwrap_or(false)
    {
        notes.push(
            "email tool disabled: set H_AGENT_EMAIL_PASSWORD, H_AGENT_EMAIL_OAUTH_TOKEN, \
             refresh-token env vars (H_AGENT_EMAIL_OAUTH_REFRESH_TOKEN, \
             H_AGENT_EMAIL_OAUTH_TOKEN_URL, H_AGENT_EMAIL_OAUTH_CLIENT_ID) or run \
             `h-agent auth email login --provider google|microsoft` and set at least one of \
             H_AGENT_EMAIL_IMAP_HOST / H_AGENT_EMAIL_SMTP_HOST; optional security is \
             implicit|starttls|none and H_AGENT_EMAIL_CA_FILE must be a readable PEM bundle"
                .into(),
        );
    }

    // Language servers are named by the operator, never discovered on the
    // model's behalf. An empty list means no `lsp` tool at all.
    let lsp_servers: Vec<h_agent_tool::LspServer> = options
        .cfg
        .usable_lsp_servers()
        .into_iter()
        .map(|server| h_agent_tool::LspServer {
            name: server.name.clone(),
            language: server.language.clone(),
            command: server.command.clone(),
            args: server.args.clone(),
            extensions: server.extensions.clone(),
            timeout_ms: if server.timeout_ms > 0 {
                server.timeout_ms as u64
            } else {
                10_000
            },
        })
        .collect();
    if !lsp_servers.is_empty() {
        tool_options.lsp = Some(h_agent_tool::LspOptions {
            servers: lsp_servers,
        });
    }
    for warning in options.cfg.lsp_warnings() {
        notes.push(warning);
    }
    match h_agent_net::Client::new(h_agent_net::ClientOptions {
        ca_file: options.cfg.ca_file.as_deref().map(PathBuf::from),
        ..h_agent_net::ClientOptions::default()
    }) {
        Ok(client) => {
            let client = Arc::new(client);
            tool_options.net = Some(Arc::clone(&client));
            let resolve = |provider: &str,
                           endpoint: &str,
                           key: &str|
             -> Option<(h_agent_tool::SearchKind, String, String)> {
                let provider = provider.trim().to_ascii_lowercase();
                let endpoint = endpoint.trim();
                let kind = if provider == "duckduckgo" || provider == "ddg" {
                    Some(h_agent_tool::SearchKind::DuckDuckGo)
                } else if provider == "bing" {
                    Some(h_agent_tool::SearchKind::Bing)
                } else if !endpoint.is_empty() {
                    Some(h_agent_tool::SearchKind::Json)
                } else {
                    None
                }?;
                let endpoint = if !endpoint.is_empty() {
                    endpoint.to_string()
                } else if provider == "bing" {
                    "https://www.bing.com/search".to_string()
                } else {
                    "https://html.duckduckgo.com/html/".to_string()
                };
                Some((kind, endpoint, key.to_string()))
            };
            if let Some((kind, endpoint, key)) = resolve(
                &options.cfg.search.provider,
                &options.cfg.search.endpoint,
                &options.cfg.search.key,
            ) {
                let fallbacks = options
                    .cfg
                    .search
                    .fallbacks
                    .iter()
                    .filter_map(|fallback| {
                        resolve(&fallback.provider, &fallback.endpoint, &fallback.key)
                    })
                    .map(|(kind, endpoint, key)| h_agent_tool::SearchSource {
                        kind,
                        endpoint,
                        key,
                    })
                    .collect();
                tool_options.search = Some(h_agent_tool::SearchConfig {
                    kind,
                    endpoint,
                    key,
                    fallbacks,
                });
            }
        }
        Err(err) => {
            // No client means no `web_fetch` and no `web_search`. Say so once:
            // an absent tool is discoverable, a tool that always fails is not.
            notes.push(format!("web tools disabled: {err}"));
        }
    }
    // `research`'s second round and semantic judging ask the active model when
    // a model name is available; failed calls fall back inside the tool.
    if !options.model.trim().is_empty() {
        tool_options.research_planner = Some(Arc::new(h_agent_tool::LlmResearchPlanner::new(
            Arc::clone(&options.provider),
            options.model.clone(),
        )));
        tool_options.research_judge = Some(Arc::new(h_agent_tool::LlmResearchJudge::new(
            Arc::clone(&options.provider),
            options.model.clone(),
        )));
    }
    tool_options
}

/// Add one contribution under the name its spec declares. A name already
/// owned by a builtin or an earlier surface is a configuration collision, not
/// a programming error: keep the first owner, drop the loser, and say which
/// tool disappeared. `Registry::register_arc` remains the panicking primitive
/// for callers that construct a fixed list and should have caught it.
fn register_tool(registry: &Arc<Registry>, tool: Arc<dyn Tool>, notes: &mut Notes) -> bool {
    let name = tool.spec().name;
    if registry.lookup(&name).is_some() {
        notes.push(format!(
            "tool {name:?} skipped; the registry already owns that name"
        ));
        return false;
    }
    registry.register_arc(tool);
    true
}
/// Register a fixed runtime-owned tool and its optional mode rule in one step.
/// The name is taken from the tool's own spec so the registration and the rule
/// cannot drift apart.
fn register_fixed(
    registry: &Arc<Registry>,
    tool: Arc<dyn Tool>,
    action: Option<&str>,
    bridge_rules: &mut Vec<h_agent_tool::Rule>,
) {
    let name = tool.spec().name;
    registry.register_arc(tool);
    if let Some(action) = action {
        bridge_rules.push(h_agent_tool::Rule::new(name, "", action));
    }
}

/// Register one contributed tool, skipping a name collision with a note, and
/// add its bridge rule only when the tool actually joined the registry.
fn register_unique_with_rule(
    registry: &Arc<Registry>,
    tool: Arc<dyn Tool>,
    action: &str,
    notes: &mut Notes,
    bridge_rules: &mut Vec<h_agent_tool::Rule>,
) -> bool {
    let name = tool.spec().name;
    if !register_tool(registry, tool, notes) {
        return false;
    }
    bridge_rules.push(h_agent_tool::Rule::new(name, "", action));
    true
}

/// Loads enabled plugins (global `plugins.enabled` plus the external plugins
/// the active mode composes) and registers their tools.
///
/// A plugin enabled globally that fails to load stays a note, as before. A
/// plugin the active mode names in `plugins:` is a requirement: failing to load
/// it refuses the turn instead of silently dropping a capability the mode
/// promised.
type PluginRegistration = (
    Option<Arc<h_agent_plugin::Host>>,
    h_agent_agent::Hooks,
    Vec<String>,
    String,
    Vec<String>,
);

fn register_plugins(
    options: &BuildOptions<'_>,
    registry: &Arc<Registry>,
    bridge_rules: &mut Vec<h_agent_tool::Rule>,
    contributed: &mut BTreeSet<String>,
    notes: &mut Notes,
) -> h_agent_core::Result<PluginRegistration> {
    // --- Plugins -----------------------------------------------------------
    // A plugin is a child process the operator named in `plugins.enabled` or
    // the active mode named in its `plugins:` list. The host is started here but
    // spawns nothing until a plugin is loaded, and a globally enabled plugin
    // that fails to load is a note rather than a failed turn: one broken
    // third-party process must not cost the operator their session.
    let mut plugin_host: Option<Arc<h_agent_plugin::Host>> = None;
    let mut plugin_hooks = h_agent_agent::Hooks::none();
    let mut mode_tools: Vec<String> = Vec::new();
    let mut plugin_prompt = String::new();
    let mut ptc_only: Vec<String> = Vec::new();
    let mode_external: Vec<&str> = options
        .workbench
        .map(|pack| pack.external_plugins())
        .unwrap_or_default();
    let mode_slug = options
        .workbench
        .map(|pack| pack.slug.as_str())
        .unwrap_or("");
    let mut active: Vec<(String, bool)> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mode_config = match options.workbench {
        Some(pack) => match plugin_support::load_mode_config(&options.data_dir, pack) {
            Ok(config) => config,
            Err(error) => {
                return Err(h_agent_core::Error::new(
                    h_agent_core::ErrorKind::Invalid,
                    format!("workbench {:?}: {}", pack.slug, error),
                ))
            }
        },
        None => std::collections::BTreeMap::new(),
    };
    for name in &options.cfg.plugins.enabled {
        let name = name.trim();
        if !name.is_empty() && seen.insert(name.to_string()) {
            active.push((name.to_string(), false));
        }
    }
    for name in &mode_external {
        if seen.insert((*name).to_string()) {
            active.push(((*name).to_string(), true));
        } else if let Some(entry) = active.iter_mut().find(|(seen_name, _)| seen_name == name) {
            entry.1 = true;
        }
    }
    if !active.is_empty() {
        let mut host = h_agent_plugin::Host::start(options.cfg.plugin_root());
        // Read market-installed bundles too, so a plugin enabled by name is found
        // whether it was hand-installed under plugins/ or installed by the market.
        host.add_root(
            std::path::Path::new(&options.cfg.data_dir)
                .join("market")
                .join("bundles"),
        );
        let host = Arc::new(host);
        let (discovered_manifests, broken_manifests) = host.discover();
        for (path, error) in &broken_manifests {
            let dir_name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            if active.iter().any(|(name, _)| *name == dir_name) {
                notes.push(format!(
                    "plugin {dir_name} manifest broken ({}): {}",
                    error.code(),
                    error.message()
                ));
            }
        }
        let discovered: std::collections::BTreeMap<String, h_agent_plugin::Manifest> =
            discovered_manifests
                .into_iter()
                .map(|manifest| (manifest.name.clone(), manifest))
                .collect();
        let mut prompt_sections: Vec<String> = Vec::new();
        for (name, required_by_mode) in &active {
            let name = name.as_str();
            let plugin_data = options.data_dir.join("plugin-data").join(name);
            let load_options = match plugin_support::load_options_for(
                mode_config.get(name),
                mode_slug,
                &plugin_data,
                discovered.get(name),
                options.exec_sandbox.is_some() && plugin_support::os_sandbox_available(),
                notes,
            ) {
                Ok(load_options) => load_options,
                Err(refusal) => {
                    // Fail closed: a plugin whose OS confinement could not be
                    // installed is skipped with a visible note, not started
                    // unconfined.
                    notes.push(format!("plugin {name} skipped: {refusal}"));
                    continue;
                }
            };
            match host.load_with(name, load_options) {
                Ok(loaded) => {
                    let version = &loaded.handshake.version;
                    let capabilities = &loaded.handshake.capabilities;
                    let mut parts: Vec<String> = Vec::new();
                    if capabilities.tools {
                        parts.push("tools".to_string());
                    }
                    if capabilities.prompts {
                        parts.push("prompts".to_string());
                    }
                    if capabilities.providers {
                        parts.push("providers".to_string());
                    }
                    if !capabilities.hooks.is_empty() {
                        parts.push(format!("hooks={}", capabilities.hooks.join(",")));
                    }
                    notes.push(format!(
                        "plugin {name} {version} loaded ({})",
                        if parts.is_empty() {
                            "no capabilities".to_string()
                        } else {
                            parts.join(", ")
                        }
                    ));
                    // A plugin that claims any tool lifecycle phase gets one hook
                    // closure on the loop; the closure routes each phase to the
                    // matching plugin hook. A plugin that claims none is not called,
                    // which is what makes its capability list mean something.
                    if ["before_turn", "before_tool", "after_tool"]
                        .iter()
                        .any(|phase| capabilities.runs_hook(phase))
                    {
                        let mut missing: Vec<&str> = Vec::new();
                        if capabilities.runs_hook("before_turn")
                            && !loaded.manifest.allows("read_prompt")
                        {
                            missing.push("before_turn needs read_prompt");
                        }
                        if ["before_tool", "after_tool"]
                            .iter()
                            .any(|phase| capabilities.runs_hook(phase))
                            && !loaded.manifest.allows("read_tool")
                        {
                            missing.push("before_tool/after_tool need read_tool");
                        }
                        if !missing.is_empty() {
                            notes.push(format!(
                                "plugin {name} declares hook phases without permission; {} (add \"permissions\" to plugin.json)",
                                missing.join("; ")
                            ));
                        }
                        plugin_hooks.push(bridges::plugin_hook(Arc::clone(&host), name));
                    }
                    // Prompt contribution is opt-in twice: the plugin must claim
                    // the `prompts` capability and hold `read_prompt`.
                    if capabilities.prompts && loaded.manifest.allows("read_prompt") {
                        match host.prompts(name) {
                            Ok(prompts) => {
                                for prompt in prompts {
                                    match host.prompt_text(name, &prompt.name) {
                                        Ok(text) if !text.trim().is_empty() => {
                                            prompt_sections.push(format!(
                                                "### Plugin `{name}`: `{}`\n\n{}",
                                                prompt.name,
                                                text.trim_end()
                                            ));
                                        }
                                        Ok(_) => {}
                                        Err(err) => notes.push(format!(
                                            "plugin {name} prompt {} skipped: {err}",
                                            prompt.name
                                        )),
                                    }
                                }
                            }
                            Err(err) => notes.push(format!("plugin {name} prompts skipped: {err}")),
                        }
                    } else if capabilities.prompts {
                        notes.push(format!(
                            "plugin {name} declares prompts without read_prompt permission; skipped"
                        ));
                    }
                }
                Err(err) => {
                    if *required_by_mode {
                        return Err(h_agent_core::Error::new(
                            h_agent_core::ErrorKind::Invalid,
                            format!(
                                "workbench {mode_slug:?} requires plugin {name:?}, which failed to load: {err}"
                            ),
                        ));
                    }
                    notes.push(format!("plugin {name} skipped: {err}"));
                }
            }
        }
        if !prompt_sections.is_empty() {
            plugin_prompt = prompt_sections.join("\n\n");
        }
        let (plugin_tools, plugin_failures) = host.all_tools_with_errors();
        for (plugin, error) in &plugin_failures {
            notes.push(format!(
                "plugin {plugin} tools unavailable ({}): {}",
                error.code(),
                error.message()
            ));
        }
        for (plugin, spec) in plugin_tools {
            let remote = spec.name.clone();
            let name = format!("{plugin}{}{remote}", bridges::PLUGIN_NAME_SEPARATOR);
            if !contributed.insert(name.clone()) {
                // Two plugins cannot share a tool name once namespaced, so a
                // duplicate here means the same plugin was listed twice.
                continue;
            }
            if mode_external.iter().any(|wanted| *wanted == plugin) {
                mode_tools.push(name.clone());
            }
            let presentation = spec.presentation.clone();
            if presentation.as_deref() == Some("ptc") {
                ptc_only.push(name.clone());
            }
            // `h_agent_plugin::ToolSpec` is the plugin's own copy of the shape (the
            // plugin crate does not depend on the LLM crate), so the host's answer
            // is translated here rather than made to share a type.
            let spec = ToolSpec {
                name: name.clone(),
                description: spec.description.clone(),
                schema: if spec.schema.is_object() {
                    spec.schema.clone()
                } else {
                    serde_json::json!({ "type": "object", "properties": {} })
                },
            };
            let tool = bridges::PluginTool::new_with_presentation(
                Arc::clone(&host),
                plugin.clone(),
                remote,
                spec,
                presentation,
                options.limits,
            );
            // Plugin tools ask every time, for the reason MCP tools do: the
            // call leaves this process and the operator should see it first.
            register_unique_with_rule(registry, Arc::new(tool), ACTION_ASK, notes, bridge_rules);
        }
        plugin_host = Some(host);
    }

    Ok((
        plugin_host,
        plugin_hooks,
        mode_tools,
        plugin_prompt,
        ptc_only,
    ))
}

/// Per-server allow/deny snapshot taken at wiring time. The settings form and
/// CLI flatten these lists in `config.json`; matching is against the remote
/// tool name exactly as `tools/list` reports it.
#[derive(Clone, Debug, Default)]
pub(super) struct McpToolFilter {
    allowed: BTreeSet<String>,
    denied: BTreeSet<String>,
    /// Documented read-only remote tools that may skip the approval prompt.
    read_only: BTreeSet<String>,
}

impl McpToolFilter {
    pub(super) fn from_server(server: &h_agent_config::MCPServerConfig) -> Self {
        Self {
            allowed: server.allowed_tools.iter().cloned().collect(),
            denied: server.denied_tools.iter().cloned().collect(),
            read_only: server.read_tools.iter().cloned().collect(),
        }
    }

    pub(super) fn is_read_only(&self, tool_name: &str) -> bool {
        self.read_only.contains(tool_name.trim())
    }

    pub(super) fn allows(&self, tool_name: &str) -> bool {
        let name = tool_name.trim();
        if self.denied.contains(name) {
            return false;
        }
        self.allowed.is_empty() || self.allowed.contains(name)
    }

    /// Split a `tools/list` result into exposed definitions and the count that
    /// the allow/deny lists hid. Shared by the initial registration and the
    /// refresh bridge so a later `list_changed` cannot re-admit a hidden tool.
    pub(super) fn filter(
        &self,
        defs: Vec<h_agent_mcp::ToolDef>,
    ) -> (Vec<h_agent_mcp::ToolDef>, usize) {
        let before = defs.len();
        let kept: Vec<h_agent_mcp::ToolDef> = defs
            .into_iter()
            .filter(|def| self.allows(&def.name))
            .collect();
        let hidden = before.saturating_sub(kept.len());
        (kept, hidden)
    }
}

fn mcp_log_entry(
    server: &h_agent_config::MCPServerConfig,
    status: &str,
    ok: bool,
    tool_count: usize,
    hidden_tools: usize,
    error: String,
) -> h_agent_config::MCPConnectionLogEntry {
    h_agent_config::MCPConnectionLogEntry {
        at: String::new(),
        server: server.name.clone(),
        transport: server.effective_transport().to_string(),
        source: "runtime".to_string(),
        status: status.to_string(),
        ok,
        tool_count,
        hidden_tools,
        error,
    }
}

/// Builds the full tool set for one command.
///
/// Refuses rather than notes when the workbench names a tool this build does
/// not provide: the turn would otherwise run without a tool the operator
/// believed was there.
struct PreparedMcp {
    name: String,
    handle: Arc<Mutex<Box<dyn Client>>>,
    info: h_agent_mcp::ServerInfo,
    defs: Vec<h_agent_mcp::ToolDef>,
    resources: Vec<h_agent_mcp::ResourceDef>,
    prompts: Vec<h_agent_mcp::PromptDef>,
    filter: McpToolFilter,
}

fn mcp_headers(
    server: &h_agent_config::MCPServerConfig,
    options: &BuildOptions<'_>,
    notes: &mut Notes,
) -> Option<Vec<String>> {
    let mut headers: Vec<String> = server
        .headers
        .iter()
        .map(|(name, value)| format!("{name}: {value}"))
        .collect();
    if let Some(oauth) = server.oauth.as_ref() {
        let Some(auth) = options.mcp_auth.as_ref() else {
            notes.push(format!(
                "mcp server skipped: {:?}: oauth: no host MCP auth",
                server.name
            ));
            return None;
        };
        match auth.access_token(
            oauth,
            &server.name,
            &options.cfg.data_dir,
            options.cfg.ca_file.as_deref(),
        ) {
            Ok(token) => {
                // OAuth is the configured credential for this server. Do
                // not send two Authorization headers if the operator also
                // left one in `headers`.
                headers.retain(|header| !header.to_ascii_lowercase().starts_with("authorization:"));
                headers.push(format!("Authorization: Bearer {token}"));
            }
            Err(err) => {
                notes.push(format!(
                    "mcp server skipped: {:?}: oauth: {err}",
                    server.name
                ));
                return None;
            }
        }
    }
    Some(headers)
}

fn connect_mcp_server(
    options: &BuildOptions<'_>,
    server: &h_agent_config::MCPServerConfig,
    logger: &NoteLogger,
    notes: &mut Notes,
) -> Option<PreparedMcp> {
    let headers = match mcp_headers(server, options, notes) {
        Some(headers) => headers,
        None => {
            let _ = h_agent_config::append_mcp_connection_log(
                &options.cfg.data_dir,
                &mcp_log_entry(
                    server,
                    "headers_failed",
                    false,
                    0,
                    0,
                    "headers or OAuth token could not be resolved".to_string(),
                ),
            );
            return None;
        }
    };
    let mut spec = McpServer {
        name: server.name.clone(),
        transport: transport_of(server.effective_transport()),
        command: server.command.clone(),
        env: server.env.clone(),
        url: server.url.clone(),
        headers,
        timeout_ms: if server.timeout_ms > 0 {
            server.timeout_ms as u64
        } else {
            0
        },
        // The MCP package default: HTTP clients repair themselves in the
        // background, stdio clients never do.
        reconnect: Default::default(),
    };
    if spec.name.trim().is_empty() {
        spec.name = server.name.clone();
    }

    let mut client = match h_agent_mcp::dial(&spec, Arc::new(logger.clone())) {
        Ok(client) => client,
        Err(err) => {
            // One bad server must not cost the operator the other servers
            // or the turn: say which one and continue.
            let message = err.to_string();
            notes.push(format!("mcp server skipped: {:?}: {err}", server.name,));
            let _ = h_agent_config::append_mcp_connection_log(
                &options.cfg.data_dir,
                &mcp_log_entry(server, "dial_failed", false, 0, 0, message),
            );
            return None;
        }
    };
    let info = match client.initialize() {
        Ok(info) => info,
        Err(err) => {
            let message = err.to_string();
            notes.push(format!(
                "mcp server skipped: {:?}: initialize: {err}",
                server.name
            ));
            let _ = h_agent_config::append_mcp_connection_log(
                &options.cfg.data_dir,
                &mcp_log_entry(server, "initialize_failed", false, 0, 0, message),
            );
            let _ = client.close();
            return None;
        }
    };
    let defs = match client.tools() {
        Ok(defs) => defs,
        Err(err) => {
            let message = err.to_string();
            notes.push(format!(
                "mcp server skipped: {:?}: list tools: {err}",
                server.name
            ));
            let _ = h_agent_config::append_mcp_connection_log(
                &options.cfg.data_dir,
                &mcp_log_entry(server, "tools_failed", false, 0, 0, message),
            );
            let _ = client.close();
            return None;
        }
    };
    let filter = McpToolFilter::from_server(server);
    let advertised = defs.len();
    let (defs, hidden_tools) = filter.filter(defs);
    let _ = h_agent_config::append_mcp_connection_log(
        &options.cfg.data_dir,
        &mcp_log_entry(
            server,
            "connected",
            true,
            advertised,
            hidden_tools,
            String::new(),
        ),
    );
    // Resources and prompts are negotiated surfaces, not guesses: only ask
    // when the server declared them. A method-level failure stays a note,
    // because one broken surface must not remove the server's tools.
    let mut resources = Vec::new();
    if info.capabilities.get("resources").is_some() {
        match client.resources() {
            Ok(list) => resources = list,
            Err(err) => notes.push(format!(
                "mcp server {:?}: resources/list failed: {err}",
                server.name
            )),
        }
    }
    let mut prompts = Vec::new();
    if info.capabilities.get("prompts").is_some() {
        match client.prompts() {
            Ok(list) => prompts = list,
            Err(err) => notes.push(format!(
                "mcp server {:?}: prompts/list failed: {err}",
                server.name
            )),
        }
    }
    let handle: Arc<Mutex<Box<dyn Client>>> = Arc::new(Mutex::new(client));
    Some(PreparedMcp {
        name: server.name.clone(),
        handle,
        info,
        defs,
        resources,
        prompts,
        filter,
    })
}

pub(super) fn mcp_remote_tool_rule(filter: &McpToolFilter, remote: &str) -> &'static str {
    if filter.is_read_only(remote) {
        ACTION_ALLOW
    } else {
        ACTION_ASK
    }
}

fn mcp_receipt_store(options: &BuildOptions<'_>) -> Option<h_agent_tool::receipt::Receipts> {
    if options.data_dir.as_os_str().is_empty() {
        return None;
    }
    let session = options
        .log
        .as_ref()?
        .file_stem()?
        .to_str()
        .filter(|stem| !stem.is_empty())?;
    Some(h_agent_tool::receipt::Receipts::for_session(
        options.data_dir.join("receipts").join("mcp"),
        session,
    ))
}

fn register_remote_tools(
    options: &BuildOptions<'_>,
    server_name: &str,
    handle: &Arc<Mutex<Box<dyn Client>>>,
    defs: Vec<h_agent_mcp::ToolDef>,
    filter: &McpToolFilter,
    receipts: Option<h_agent_tool::receipt::Receipts>,
    contributed: &mut BTreeSet<String>,
    notes: &mut Notes,
    registry: &Arc<Registry>,
    bridge_rules: &mut Vec<h_agent_tool::Rule>,
) -> BTreeSet<String> {
    let mut server_tools: BTreeSet<String> = BTreeSet::new();
    for def in defs {
        let remote = def.name.trim().to_string();
        if remote.is_empty() {
            // A nameless remote tool cannot be called or named.
            continue;
        }
        let name = mcp_tool_name(server_name, &remote);
        if !contributed.insert(name.clone()) {
            // A server listing the same tool twice, or a remote tool whose
            // bridge name is already a resource/prompt surface, would give the
            // registry two entries with one name. Keep the first owner and say
            // which tool disappeared instead of dropping it silently.
            notes.push(format!(
                "mcp server {server_name:?}: tool {remote:?} skipped; bridge name {name:?} is already owned"
            ));
            continue;
        }
        server_tools.insert(name.clone());
        let tool = McpTool {
            client: Arc::clone(handle),
            server: server_name.to_string(),
            remote: remote.clone(),
            spec: mcp_spec(&name, server_name, &remote, &def),
            name: name.clone(),
            limits: options.limits,
        };
        let tool = mcp::receipted_mcp_tool(tool, receipts.clone(), filter.is_read_only(&remote));
        // Documented read-only tools may run without a prompt; every other
        // remote tool (writes and unclassified tools) asks whatever the sandbox
        // mode says, because the call leaves this process. Remote rules are
        // prepended by `merge`, so they beat the mode defaults.
        let rule = mcp_remote_tool_rule(filter, &remote);
        register_unique_with_rule(registry, tool, rule, notes, bridge_rules);
    }
    server_tools
}

fn register_mcp_lists(
    options: &BuildOptions<'_>,
    server_name: &str,
    handle: &Arc<Mutex<Box<dyn Client>>>,
    resources: Vec<h_agent_mcp::ResourceDef>,
    prompts: Vec<h_agent_mcp::PromptDef>,
    resource_name: &str,
    prompt_name: &str,
    owns_resource: bool,
    owns_prompt: bool,
    registry: &Arc<Registry>,
    bridge_rules: &mut Vec<h_agent_tool::Rule>,
) -> (BTreeSet<String>, BTreeSet<String>) {
    if owns_resource && !resources.is_empty() {
        register_fixed(
            registry,
            Arc::new(McpResourceTool {
                client: Arc::clone(handle),
                server: server_name.to_string(),
                spec: mcp_resource_spec(resource_name, server_name, &resources),
                limits: options.limits,
            }),
            Some(ACTION_ASK),
            bridge_rules,
        );
    }
    let resource_known: BTreeSet<String> = resources
        .iter()
        .map(|resource| resource.uri.trim().to_string())
        .filter(|uri| !uri.is_empty())
        .collect();

    if owns_prompt && !prompts.is_empty() {
        register_fixed(
            registry,
            Arc::new(McpPromptTool {
                client: Arc::clone(handle),
                server: server_name.to_string(),
                spec: mcp_prompt_spec(prompt_name, server_name, &prompts),
                limits: options.limits,
                prompts: prompts.clone(),
            }),
            Some(ACTION_ASK),
            bridge_rules,
        );
    }
    let prompt_known: BTreeSet<String> = prompts
        .iter()
        .map(|prompt| prompt.name.trim().to_string())
        .filter(|name| !name.is_empty())
        .collect();
    (resource_known, prompt_known)
}

fn register_mcp_changes(
    options: &BuildOptions<'_>,
    server_name: &str,
    handle: &Arc<Mutex<Box<dyn Client>>>,
    capabilities: &Value,
    surfaces: &McpSurfaces,
    changes_name: &str,
    owns_changes: bool,
    registry: &Arc<Registry>,
    bridge_rules: &mut Vec<h_agent_tool::Rule>,
) {
    if owns_changes {
        let subscribable = capabilities
            .get("resources")
            .and_then(|resources| resources.get("subscribe"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut actions = vec!["poll"];
        if subscribable {
            actions.push("subscribe");
            actions.push("unsubscribe");
        }
        let mut hints = Vec::new();
        if surfaces.tools {
            hints.push(
                    "`notifications/tools/list_changed`: the tool list changed; call the refresh bridge.",
                );
        }
        if surfaces.resources {
            hints.push(
                    "`notifications/resources/list_changed`: the resource list changed; call the refresh bridge.",
                );
        }
        if surfaces.prompts {
            hints.push(
                    "`notifications/prompts/list_changed`: the prompt list changed; call the refresh bridge.",
                );
        }
        let hint_text = if hints.is_empty() {
            "This server declared no `listChanged` capability, so a list change requires restarting the session.".to_string()
        } else {
            hints.join(" ")
        };
        let description = format!(
                "Read change notifications queued by the MCP server {:?}, or subscribe to one resource URI when the server declared `resources.subscribe`. A poll drains the queue; it does not replay. {hint_text} The server runs outside h; every call asks for approval.",
                server_name
            );
        let schema = json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": actions },
                "uri": { "type": "string", "description": "Required by subscribe and unsubscribe." }
            },
            "required": ["action"],
            "additionalProperties": false
        });
        register_fixed(
            registry,
            Arc::new(McpNotificationTool {
                client: Arc::clone(handle),
                server: server_name.to_string(),
                spec: ToolSpec {
                    name: changes_name.to_string(),
                    description,
                    schema,
                },
                limits: options.limits,
            }),
            Some(ACTION_ASK),
            bridge_rules,
        );
    }
}

struct McpBridgeNames {
    resource_name: String,
    prompt_name: String,
    changes_name: String,
    refresh_name: String,
    owns_resource: bool,
    owns_prompt: bool,
    owns_changes: bool,
    owns_refresh: bool,
    reserved: BTreeSet<String>,
}

fn claim_mcp_bridge_names(
    server_name: &str,
    capabilities: &Value,
    surfaces: &mut McpSurfaces,
    contributed: &mut BTreeSet<String>,
    notes: &mut Notes,
) -> McpBridgeNames {
    let has_resources = capabilities.get("resources").is_some();
    let has_prompts = capabilities.get("prompts").is_some();
    let has_changes = mcp_change_surface(capabilities);
    let resource_name = format!(
        "{MCP_NAME_PREFIX}{}__resources",
        escape_mcp_name(server_name)
    );
    let prompt_name = format!("{MCP_NAME_PREFIX}{}__prompts", escape_mcp_name(server_name));
    let changes_name = format!("{MCP_NAME_PREFIX}{}__changes", escape_mcp_name(server_name));
    let refresh_name = format!("{MCP_NAME_PREFIX}{}__refresh", escape_mcp_name(server_name));
    let mut reserved: BTreeSet<String> = BTreeSet::new();
    // Claim bridge names before remote tools, whether or not the list is
    // empty right now. A remote tool that happens to be called `resources`
    // must not take the name a later `resources/list` refresh needs.
    let owns_resource = has_resources && contributed.insert(resource_name.clone());
    if has_resources {
        reserved.insert(resource_name.clone());
    }
    let owns_prompt = has_prompts && contributed.insert(prompt_name.clone());
    if has_prompts {
        reserved.insert(prompt_name.clone());
    }
    // A bridge this server could not claim belongs to another server with
    // the same escaped name; refreshing it would overwrite the winner.
    surfaces.resources &= owns_resource;
    surfaces.prompts &= owns_prompt;
    let owns_changes = has_changes && contributed.insert(changes_name.clone());
    if has_changes {
        reserved.insert(changes_name.clone());
    }
    let owns_refresh = surfaces.any() && contributed.insert(refresh_name.clone());
    if surfaces.any() {
        reserved.insert(refresh_name.clone());
    }
    if has_resources && !owns_resource {
        notes.push(format!(
            "mcp server {server_name:?}: resources not exposed; bridge name {resource_name:?} is already owned"
        ));
    }
    if has_prompts && !owns_prompt {
        notes.push(format!(
            "mcp server {server_name:?}: prompts not exposed; bridge name {prompt_name:?} is already owned"
        ));
    }
    if has_changes && !owns_changes {
        notes.push(format!(
            "mcp server {server_name:?}: change feed not exposed; bridge name {changes_name:?} is already owned"
        ));
    }
    if surfaces.any() && !owns_refresh {
        notes.push(format!(
            "mcp server {server_name:?}: refresh not exposed; bridge name {refresh_name:?} is already owned"
        ));
    }
    McpBridgeNames {
        resource_name,
        prompt_name,
        changes_name,
        refresh_name,
        owns_resource,
        owns_prompt,
        owns_changes,
        owns_refresh,
        reserved,
    }
}

fn register_mcp_refresh(
    options: &BuildOptions<'_>,
    server_name: &str,
    handle: &Arc<Mutex<Box<dyn Client>>>,
    registry: &Arc<Registry>,
    shared_bridge_rules: &Arc<RwLock<Vec<h_agent_tool::Rule>>>,
    resource_name: &str,
    prompt_name: &str,
    changes_name: &str,
    refresh_name: &str,
    owns_resource: bool,
    owns_prompt: bool,
    owns_refresh: bool,
    reserved: &BTreeSet<String>,
    server_tools: BTreeSet<String>,
    resource_known: BTreeSet<String>,
    prompt_known: BTreeSet<String>,
    surfaces: McpSurfaces,
    filter: McpToolFilter,
    receipts: Option<h_agent_tool::receipt::Receipts>,
    bridge_rules: &mut Vec<h_agent_tool::Rule>,
) {
    if owns_refresh {
        let mut lists = Vec::new();
        if surfaces.tools {
            lists.push("tool");
        }
        if surfaces.resources {
            lists.push("resource");
        }
        if surfaces.prompts {
            lists.push("prompt");
        }
        let description = format!(
                "Re-read the {} list(s) of the MCP server {:?} and update this session. Use after a change notification from `{}`. New tools and list entries take effect on the next model request; removed tools disappear immediately. A surface the server did not declare as changeable is left alone. The server runs outside h; every call asks for approval.",
                lists.join(" and "),
                server_name,
                changes_name
            );
        let schema = json!({
            "type": "object",
            "properties": {},
            "additionalProperties": false
        });
        register_fixed(
            registry,
            Arc::new(McpRefreshTool {
                client: Arc::clone(handle),
                server: server_name.to_string(),
                registry: Arc::clone(registry),
                extra: Arc::clone(shared_bridge_rules),
                known: Arc::new(Mutex::new(server_tools)),
                resource_known: Arc::new(Mutex::new(resource_known)),
                prompt_known: Arc::new(Mutex::new(prompt_known)),
                surfaces,
                resource_name: resource_name.to_string(),
                prompt_name: prompt_name.to_string(),
                owns_resource,
                owns_prompt,
                reserved: reserved.clone(),
                filter: filter.clone(),
                receipts,
                spec: ToolSpec {
                    name: refresh_name.to_string(),
                    description,
                    schema,
                },
                limits: options.limits,
            }),
            Some(ACTION_ASK),
            bridge_rules,
        );
    }
}

fn register_mcp_servers(
    options: &BuildOptions<'_>,
    notes: &mut Notes,
    registry: &Arc<Registry>,
    clients: &mut Vec<Arc<Mutex<Box<dyn Client>>>>,
    bridge_rules: &mut Vec<h_agent_tool::Rule>,
    shared_bridge_rules: &Arc<RwLock<Vec<h_agent_tool::Rule>>>,
    logger: &NoteLogger,
) -> BTreeSet<String> {
    // --- MCP ---------------------------------------------------------------
    let mcp_receipts = mcp_receipt_store(options);
    let mut contributed: BTreeSet<String> = BTreeSet::new();
    for server in options.cfg.usable_mcp_servers() {
        let Some(prepared) = connect_mcp_server(options, &server, logger, notes) else {
            continue;
        };
        clients.push(Arc::clone(&prepared.handle));
        let PreparedMcp {
            name,
            handle,
            info,
            defs,
            resources,
            prompts,
            filter,
        } = prepared;
        let server_name = name;
        let mut surfaces = McpSurfaces::of(&info.capabilities);
        let McpBridgeNames {
            resource_name,
            prompt_name,
            changes_name,
            refresh_name,
            owns_resource,
            owns_prompt,
            owns_changes,
            owns_refresh,
            reserved,
        } = claim_mcp_bridge_names(
            &server_name,
            &info.capabilities,
            &mut surfaces,
            &mut contributed,
            notes,
        );

        let server_tools = register_remote_tools(
            options,
            &server_name,
            &handle,
            defs,
            &filter,
            mcp_receipts.clone(),
            &mut contributed,
            notes,
            registry,
            bridge_rules,
        );
        let (resource_known, prompt_known) = register_mcp_lists(
            options,
            &server_name,
            &handle,
            resources,
            prompts,
            &resource_name,
            &prompt_name,
            owns_resource,
            owns_prompt,
            registry,
            bridge_rules,
        );
        register_mcp_changes(
            options,
            &server_name,
            &handle,
            &info.capabilities,
            &surfaces,
            &changes_name,
            owns_changes,
            registry,
            bridge_rules,
        );
        register_mcp_refresh(
            options,
            &server_name,
            &handle,
            registry,
            shared_bridge_rules,
            &resource_name,
            &prompt_name,
            &changes_name,
            &refresh_name,
            owns_resource,
            owns_prompt,
            owns_refresh,
            &reserved,
            server_tools,
            resource_known,
            prompt_known,
            surfaces,
            filter,
            mcp_receipts.clone(),
            bridge_rules,
        );
    }

    contributed
}

fn register_team(
    options: &BuildOptions<'_>,
    registry: &Arc<Registry>,
    policy: &Arc<dyn Policy>,
    team_wanted: bool,
    agents_slot: Option<&h_agent_tool::ptc::AgentSlot>,
    expert_set: Option<&h_agent_experts::Set>,
    allowed: Option<&BTreeSet<String>>,
    logger: &NoteLogger,
    notes: &mut Notes,
) {
    // Two callers want a worker runner and they must get the same one: `team`
    // and `workflow` dispatch workers, and a script's `agent()` starts the same
    // kind of child. Building it here once is what keeps them from drifting.
    if !team_wanted && agents_slot.is_none() {
        return;
    }
    let runner = match build_worker_runner(options, registry, Arc::clone(policy), logger.clone()) {
        Ok(runner) => runner,
        Err(err) => {
            notes.push(format!("team tool skipped: {}", err.message()));
            return;
        }
    };
    let workers = Arc::new(bridges::SubagentWorkers::new(
        Arc::clone(&runner),
        options.workspace.clone(),
    ));
    // Both bridges take the same runner behind the same trait object; the
    // concrete runner is dropped here so the two tools cannot drift to
    // different ones.
    let shared: Arc<dyn h_agent_team::WorkerRunner> = workers.clone();

    if let Some(slot) = agents_slot {
        // `agent()` inside a script is a worker, not a fourth kind of child:
        // same runner, same tool gate, same limits. A refusal here (a runner
        // that would not start) leaves the slot empty, which a script sees as
        // "no runner wired" rather than a silent no-op.
        h_agent_tool::ptc::install_agents(
            slot,
            Arc::new(bridges::WorkerAgents::new(
                Arc::clone(&shared),
                bridges::team_root(&options.data_dir),
            )),
        );
    }

    if !team_wanted
        || allowed
            .as_ref()
            .is_some_and(|set| !set.contains(bridges::TEAM_TOOL_NAME))
    {
        return;
    }
    let tool = bridges::TeamTool::new(
        Arc::clone(&shared),
        bridges::team_root(&options.data_dir),
        options.cfg.team.max_parallel as usize,
        options.limits,
    );
    // A member's `expert` is expanded only when a roster exists; without one the
    // plain tool stays, exactly like `subagent`, and the schema does not
    // advertise a field it would ignore.
    match expert_set {
        Some(set) => registry.register_arc(Arc::new(bridges::ExpertAwareTeam::new(
            Arc::new(tool.with_expert_field()),
            set.clone(),
        ))),
        None => registry.register_arc(Arc::new(tool)),
    }
    // The workflow tool shares the same worker runner: a workflow is the same
    // dispatcher with the order declared in advance, so a second runner would be
    // a second set of options to keep equal.
    if allowed
        .as_ref()
        .is_none_or(|set| set.contains(bridges::WORKFLOW_TOOL_NAME))
    {
        registry.register_arc(Arc::new(bridges::WorkflowTool::new(
            shared,
            bridges::team_root(&options.data_dir).join("workflows"),
            options.workspace.clone(),
            options.cfg.team.max_parallel as usize,
            options.limits,
        )));
    }
}

/// The parent tool runner a child sees: the live registry behind a weak handle,
/// no interactive approver, and the same limits/spill settings as the host.
fn parent_executor_runner(
    options: &BuildOptions<'_>,
    registry: &Arc<Registry>,
    policy: Arc<dyn Policy>,
) -> Arc<dyn h_agent_agent::ToolRunner> {
    let auto_verify = auto_verify_group(registry, options.cfg);
    Arc::new(ExecutorRunner {
        executor: Executor::new_weak(
            Arc::downgrade(registry),
            ExecutorOptions {
                policy: Some(policy),
                approver: None,
                limits: options.limits,
                workspace: options.workspace.clone(),
                spill_bytes: options.cfg.tools.spill_bytes,
                spill_preview_bytes: options.cfg.tools.spill_preview_bytes,
                batch_max: h_agent_tool::DEFAULT_BATCH_MAX,
                middleware: None,
            },
        ),
        auto_verify,
        ptc_only: Arc::new(Vec::new()),
    })
}

/// Fields every in-process subagent runner starts from; callers only set the
/// pool depth/size, tools and per-mode extras.
fn base_subagent_options(options: &BuildOptions<'_>) -> h_agent_subagent::Options {
    let mut sub = h_agent_subagent::Options::new(
        Arc::clone(&options.provider),
        options.data_dir.clone(),
        options.workspace.clone(),
        options.model.clone(),
    );
    sub.system = options.system.clone();
    configure_child_search(&mut sub, options.workbench);
    sub
}

fn subagent_options(
    options: &BuildOptions<'_>,
    registry: &Arc<Registry>,
    policy: &Arc<dyn Policy>,
    logger: &NoteLogger,
) -> h_agent_subagent::Options {
    let parent_runner = parent_executor_runner(options, registry, Arc::clone(policy));
    let mut sub = base_subagent_options(options);
    sub.tools = Some(parent_runner);
    sub.max_depth = options.cfg.subagent.max_depth as usize;
    // Zero means "the package default" (one, serial). A higher number lets the
    // model fan out; excess children queue on the runner's pool.
    sub.max_active = options.cfg.subagent.max_active.max(0) as usize;
    sub.logger = Arc::new(logger.clone());
    sub
}

fn configure_subagent_providers(
    sub: &mut h_agent_subagent::Options,
    options: &BuildOptions<'_>,
    notes: &mut Notes,
) {
    for entry in &options.cfg.subagent.providers {
        let timeout = if entry.timeout_secs > 0 {
            Some(std::time::Duration::from_secs(entry.timeout_secs as u64))
        } else {
            None
        };
        // Only this tree's own one-line JSONL worker protocol is supported.
        // Other agent clients' protocols (ACP, Claude Code, Codex) were removed:
        // delegation runs our own child agent, not somebody else's CLI.
        let backend: Arc<dyn h_agent_subagent::Backend> = match entry.protocol.trim() {
            "" | "jsonl" => {
                let mut process =
                    h_agent_subagent::ProcessBackend::new(&entry.program, entry.args.clone());
                if let Some(timeout) = timeout {
                    process = process.with_timeout(timeout);
                }
                Arc::new(process)
            }
            other => {
                notes.push(format!(
                    "subagent provider {:?} skipped: external agent protocol {other:?} is not \
                     supported (only \"jsonl\"; delegation uses this agent's own worker)",
                    entry.name
                ));
                continue;
            }
        };
        match sub.providers.register_named(entry.name.trim(), backend) {
            Ok(()) => notes.push(format!("subagent provider {:?} registered", entry.name)),
            Err(err) => notes.push(format!(
                "subagent provider {:?} skipped: {}",
                entry.name,
                err.message()
            )),
        }
    }
}

fn register_subagent(
    options: &BuildOptions<'_>,
    registry: &Arc<Registry>,
    policy: &Arc<dyn Policy>,
    expert_set: Option<&h_agent_experts::Set>,
    allowed: Option<&BTreeSet<String>>,
    shared_bridge_rules: &Arc<RwLock<Vec<h_agent_tool::Rule>>>,
    logger: &NoteLogger,
    notes: &mut Notes,
    hooks: &h_agent_agent::Hooks,
) {
    // --- Subagent ----------------------------------------------------------
    // Only when the operator asked for it: `maxDepth` defaults to zero, and a
    // tool nobody configured is a tool that spends a turn discovering that.
    if options.cfg.subagent.max_depth > 0
        && allowed
            .as_ref()
            .is_none_or(|set| set.contains(h_agent_subagent::TOOL_NAME))
    {
        let mut sub = subagent_options(options, registry, policy, logger);
        sub.hooks = hooks.clone();
        configure_subagent_providers(&mut sub, options, notes);
        if !options.cfg.subagent.backend.trim().is_empty() {
            sub.backend_name = Some(options.cfg.subagent.backend.trim().to_string());
        }
        sub.parent_session_id = options.parent_session.clone();
        if !options.parent_session.is_empty() {
            // The parent log, so the runner can reserve a sibling name and hand
            // the loop a catalog row. The runner only reads this path.
            sub.parent_log = Some(
                options
                    .data_dir
                    .join("sessions")
                    .join(format!("{}.jsonl", options.parent_session)),
            );
        }
        sub.policy = Some(Arc::clone(policy));
        sub.approver = options.child_approver.clone();
        sub.limits = options.limits;
        match h_agent_subagent::Runner::new(sub) {
            Ok(runner) => {
                let runner = Arc::new(runner);
                let tool = runner.tool();
                // The two read-only tools over children and the two live
                // controls only act on descendants this process already started:
                // `list_agents`/`wait_agent` fold logs, `send_message` appends
                // an inbox row after an ancestor check, and `interrupt_agent`
                // uses the same authority as the CLI. An operator allow-list
                // still decides whether each name is registered.
                for extra in runner.control_tools() {
                    let name = extra.spec().name;
                    if allowed.as_ref().is_none_or(|set| set.contains(&name)) {
                        registry.register_arc(extra);
                    }
                }
                match expert_set {
                    Some(set) => registry.register_arc(Arc::new(
                        bridges::ExpertAwareSubagent::new(tool, set.clone()),
                    )),
                    None => registry.register_arc(tool),
                }
                // A child is another model call, so enabling `maxDepth` makes
                // the tool exist but does not pre-approve every delegation.
                // Gate it exactly like `team`: ask in every sandbox mode.
                push_bridge_rule(
                    shared_bridge_rules,
                    h_agent_tool::Rule::new(
                        h_agent_subagent::TOOL_NAME,
                        "",
                        h_agent_tool::ACTION_ASK,
                    ),
                );
                // Reading the children this process already started is not a new
                // authority: both tools only fold logs under the data directory,
                // and a child exists because a delegation was already approved.
                for name in crate::capability::SUBAGENT_CONTROL_NAMES {
                    push_bridge_rule(
                        shared_bridge_rules,
                        h_agent_tool::Rule::new(name, "", h_agent_tool::ACTION_ALLOW),
                    );
                }
            }
            Err(err) => notes.push(format!("subagent tool skipped: {}", err.message())),
        }
    }
}

fn register_context_tools(
    options: &BuildOptions<'_>,
    registry: &Arc<Registry>,
    bridge_rules: &mut Vec<h_agent_tool::Rule>,
) {
    // --- Context (addressable compression) ---------------------------------
    // These three read and describe the session log, so they are registered only
    // when the caller handed over the log it is writing. All three are `allow`:
    // they never touch the workspace, the network or a child process — the only
    // thing `compress` changes is which records the next request pays for, and
    // the loop records that as an event like any other.
    if let Some(log) = &options.log {
        for tool in crate::context_tools::tools(options.limits, log) {
            register_fixed(
                registry,
                tool,
                Some(h_agent_tool::ACTION_ALLOW),
                bridge_rules,
            );
        }
    }
}

fn register_memory_tool(
    options: &BuildOptions<'_>,
    registry: &Arc<Registry>,
    bridge_rules: &mut Vec<h_agent_tool::Rule>,
) {
    if let Some(memory) = options.memory.clone() {
        register_fixed(
            registry,
            memory,
            Some(h_agent_tool::ACTION_ALLOW),
            bridge_rules,
        );
    }
}

fn register_extra_tools(
    options: &BuildOptions<'_>,
    registry: &Arc<Registry>,
    bridge_rules: &mut Vec<h_agent_tool::Rule>,
) {
    for (tool, class) in &options.extra {
        // `None` means this mode offers that class no rule at all, and the
        // mode's fallback decides — which is deny in every confined mode. An
        // extra therefore cannot turn a read-only session into a writer by
        // declaring itself something the mode would not hand a builtin.
        let action = h_agent_tool::action_for(&options.sandbox, *class);
        register_fixed(registry, Arc::clone(tool), action, bridge_rules);
    }
}

pub fn build(options: BuildOptions<'_>) -> h_agent_core::Result<WiredTools> {
    let mut notes: Notes = Vec::new();
    let logger = NoteLogger::default();
    // A workbench can request the PTC root presentation through its preset
    // plugins (`ptc-root`); that turns the script engine on for this build even
    // when `ptc.enabled` is off globally.
    let pack_ptc_root = options.workbench.is_some_and(|pack| pack.ptc_root());
    let ptc_enabled = options.cfg.ptc.enabled || pack_ptc_root;
    if options.cfg.ptc.root && !options.cfg.ptc.enabled && !pack_ptc_root {
        return Err(h_agent_core::Error::new(
            h_agent_core::ErrorKind::Invalid,
            "ptc.root requires ptc.enabled = true: turn on the script engine before hiding the normal tool surface"
                .to_string(),
        ));
    }

    // --- Platform tools ----------------------------------------------------
    // The network client is built once per command, not per turn: TLS roots are
    // expensive to assemble, and a bad CA file must be reported once rather than
    // surfacing as a failing `web_fetch` in the middle of a conversation.
    let tool_options = platform_options(&options, &mut notes);
    let registry = Arc::new(Registry::new(h_agent_tool::all(&tool_options)));
    // Memory is optional here: the CLI passes its server-backed tool, while a
    // host without memory simply does not offer the capability. It is still a
    // normal tool, so it gets an allow rule in every sandbox mode.
    let mut bridge_rules: Vec<h_agent_tool::Rule> = Vec::new();
    register_memory_tool(&options, &registry, &mut bridge_rules);

    // --- Host-contributed tools --------------------------------------------
    // Registered before the workbench filter and the policy, so an extra is
    // treated exactly like a builtin: a pack that does not name it removes it,
    // and its rule comes from the same class table. This is the seam that lets
    // a fork add a tool without editing this function.
    let host_classes: BTreeMap<String, h_agent_tool::Class> = options
        .extra
        .iter()
        .map(|(tool, class)| (tool.spec().name, *class))
        .collect();
    register_extra_tools(&options, &registry, &mut bridge_rules);
    let mut clients: Vec<Arc<Mutex<Box<dyn Client>>>> = Vec::new();
    // The live half of the policy. MCP refresh tools append a rule here when a
    // server reveals a tool after startup; the overlay reads it on every call.
    let shared_bridge_rules: Arc<RwLock<Vec<h_agent_tool::Rule>>> =
        Arc::new(RwLock::new(Vec::new()));

    // --- Context (addressable compression) ---------------------------------
    register_context_tools(&options, &registry, &mut bridge_rules);

    // --- Statement-level tool binding --------------------------------------
    // Opt-in (`ptc.enabled`). The tool is registered here but its executor is
    // installed by `WiredTools::executor`, because the executor is built from
    // this registry: the tool cannot hold the thing that holds it.
    let mut agents_slot: Option<h_agent_tool::ptc::AgentSlot> = None;
    let (script_slot, script_cancel) = if ptc_enabled {
        let tool = h_agent_tool::ptc::RunScriptTool::new(
            options.cfg.ptc.memory_bytes(),
            options.cfg.ptc.wall(),
        );
        let slot = tool.slot();
        agents_slot = if options.cfg.ptc.agents {
            Some(tool.agents_slot())
        } else {
            None
        };
        let cancel = tool.cancel_slot();
        registry.register_arc(Arc::new(tool));
        (Some(slot), Some(cancel))
    } else {
        (None, None)
    };

    let mut contributed = register_mcp_servers(
        &options,
        &mut notes,
        &registry,
        &mut clients,
        &mut bridge_rules,
        &shared_bridge_rules,
        &logger,
    );
    let (plugin_host, plugin_hooks, mode_plugin_tools, plugin_prompt, ptc_only) = register_plugins(
        &options,
        &registry,
        &mut bridge_rules,
        &mut contributed,
        &mut notes,
    )?;
    // --- Experts -----------------------------------------------------------
    let expert_set = surfaces::find_experts(&options, &mut notes);
    surfaces::register_expert_tool(&options, &registry, &mut bridge_rules, &expert_set);

    // --- Teams -------------------------------------------------------------
    // `team` spends money per worker, so it exists only when the operator asked
    // for it (`team.maxParallel > 0`) and there is a roster with a team in it.
    // The runner needs the finished policy (workers run tools through it), so the
    // tool itself is registered after the policy is built — the `ask` rule has to
    // exist first, and rules are a list, not a callback.
    let mut team_wanted = false;
    if options.cfg.team.max_parallel > 0 {
        if let Some(set) = &expert_set {
            if !set.teams().is_empty() {
                team_wanted = true;
                bridge_rules.push(h_agent_tool::Rule::new(
                    bridges::TEAM_TOOL_NAME,
                    "",
                    ACTION_ASK,
                ));
            }
        }
    }

    // --- Skills ------------------------------------------------------------
    surfaces::add_skills(&options, &registry, &mut bridge_rules, &mut notes);

    // --- Workbench (capability pack) ---------------------------------------
    // Applied *before* the team and subagent bridges, because both hand a copy
    // of this registry to a child. Filtering afterwards would leave a delegated
    // turn holding tools the pack denied — the one thing a deny list must not do.
    let (registry, allowed) = surfaces::apply_workbench(
        &options,
        registry,
        &mode_plugin_tools,
        team_wanted,
        &mut notes,
    )?;
    let ptc_root = pack_ptc_root || (options.cfg.ptc.enabled && options.cfg.ptc.root);
    if ptc_root && registry.lookup(h_agent_tool::ptc::SCRIPT_TOOL).is_none() {
        return Err(h_agent_core::Error::new(
            h_agent_core::ErrorKind::Invalid,
            "ptc.root requires run_script, but the active workbench filters it out; allow run_script in the pack or turn ptc.root off"
                .to_string(),
        ));
    }

    // --- Policy ------------------------------------------------------------
    let base = h_agent_tool::default_rules(&options.sandbox);
    {
        let mut shared = shared_bridge_rules
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *shared = bridge_rules;
    }
    let policy: Arc<dyn Policy> =
        Arc::new(OverlayPolicy::new(base, Arc::clone(&shared_bridge_rules)));

    register_team(
        &options,
        &registry,
        &policy,
        team_wanted,
        agents_slot.as_ref(),
        expert_set.as_ref(),
        allowed.as_ref(),
        &logger,
        &mut notes,
    );
    let mut child_hooks = plugin_hooks.clone();
    child_hooks.extend(&options.hooks);
    register_subagent(
        &options,
        &registry,
        &policy,
        expert_set.as_ref(),
        allowed.as_ref(),
        &shared_bridge_rules,
        &logger,
        &mut notes,
        &child_hooks,
    );
    // Every name the pack allowed must really exist now. The two bridges above
    // can fail to build (a roster with no team, a runner that would not start),
    // and a turn that silently lacked a tool the pack promised is the trap this
    // refusal exists to prevent.
    if let (Some(pack), Some(set)) = (options.workbench, allowed.as_ref()) {
        for name in set {
            if registry.lookup(name).is_none() {
                return Err(h_agent_core::Error::new(
                    h_agent_core::ErrorKind::Invalid,
                    format!(
                        "workbench {:?} requires tool {:?}, which this build does not provide",
                        pack.slug, name
                    ),
                ));
            }
        }
    }

    // Diagnostics the bridges collected (a child process that complained, a
    // skill that was skipped) are the operator's business.
    notes.extend(logger.take());

    let auto_verify = auto_verify_group(&registry, options.cfg);
    // A search: true pack keeps the tools array small on purpose. Without this
    // the runner would hand every schema back and undo the pack at the last step.
    let search_core = if ptc_root {
        None
    } else {
        options
            .workbench
            .filter(|pack| pack.search)
            .map(|pack| pack.core.clone())
    };
    // Same reason on the prompt side: the catalog names the tools the runner is
    // keeping out of the array, so the two halves are computed from one registry.
    // Root mode replaces the catalog with its compact SDK summary.
    let workbench_prompt = options
        .workbench
        .map(|pack| system_for_with_tools_mode(Some(pack), "", &registry.specs(), ptc_root));

    Ok(WiredTools {
        registry,
        policy,
        notes,
        approver: options.approver,
        middleware: options.middleware,
        limits: options.limits,
        workspace: options.workspace,
        clients,
        plugins: plugin_host,
        hooks: plugin_hooks,
        script_slot,
        script_cancel,
        auto_verify,
        search_core,
        workbench_prompt,
        plugin_prompt,
        ptc_root,
        ptc_only,
        spill_bytes: options.cfg.tools.spill_bytes,
        spill_preview_bytes: options.cfg.tools.spill_preview_bytes,
        host_classes,
    })
}

/// Give a child runner the same search treatment as its parent workbench.
///
/// Only a `search: true` pack has a hidden long tail, so only it needs a
/// catalog. A pack that advertises every schema keeps the historical child
/// behaviour: no duplicate list and no `tool_search` adapter.
fn configure_child_search(
    sub: &mut h_agent_subagent::Options,
    pack: Option<&h_agent_workbench::Workbench>,
) {
    let Some(pack) = pack.filter(|pack| pack.search) else {
        return;
    };
    sub.search = true;
    sub.core = pack.core.clone();
    let core = pack.core.clone();
    sub.catalog = Some(Arc::new(move |tools: &[ToolSpec]| {
        child_catalog(&core, tools)
    }));
}

/// A subagent runner for team workers.
///
/// Separate from the `subagent` tool's runner on purpose: a team worker is not a
/// delegated turn of this session (it has no parent session, and its transcript
/// belongs to the board), so the two runs differ in exactly the fields that make
/// the difference and agree on everything else.
fn build_worker_runner(
    options: &BuildOptions<'_>,
    registry: &Arc<Registry>,
    policy: Arc<dyn Policy>,
    logger: NoteLogger,
) -> h_agent_core::Result<Arc<h_agent_subagent::Runner>> {
    let child_approver = options.child_approver.clone();
    let parent_runner = parent_executor_runner(options, registry, policy);
    let mut sub = base_subagent_options(options);
    sub.tools = Some(parent_runner);
    // A worker is one level deep, whatever `subagent.maxDepth` says: the roster
    // said how many workers, not how many generations of workers.
    sub.max_depth = 1;
    // Team parallelism lives in the team runner's permits, but the subagent
    // runner has its own pool. Give it room for the whole team, or the pool
    // (default one) would serialise workers the team meant to run together.
    sub.max_active = options.cfg.team.max_parallel.max(1) as usize;
    sub.approver = child_approver;
    sub.logger = Arc::new(logger);
    sub.limits = options.limits;
    Ok(Arc::new(h_agent_subagent::Runner::new(sub)?))
}

#[cfg(test)]
mod tests;
