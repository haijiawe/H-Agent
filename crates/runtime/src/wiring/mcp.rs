//! The MCP bridge: one local `Tool` per remote tool, resource surface, prompt
//! surface, change feed and refresh control.
//!
//! A server is a single client behind a mutex, so calls serialise per server and
//! two servers stay independent. The bridge only forwards names and arguments;
//! it deliberately does not reinterpret a remote schema.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, RwLock};

use h_agent_llm::ToolSpec;
use h_agent_mcp::{CallResult, Client, Content, ToolDef, Transport};
use h_agent_tool::receipt::{IdempotentTool, Receipts};
use h_agent_tool::{
    effective_limits, truncate, Call, Limits, Meta, Registry, Result as ToolResult, Tool,
    ACTION_ASK, CODE_TIMEOUT, ERR_BAD_ARGS,
};
use serde_json::{json, Value};

use super::{
    push_bridge_rule, CODE_MCP_CALL_FAILED, CODE_MCP_SERVER_GONE, CODE_MCP_TOOL_ERROR,
    MCP_NAME_PREFIX,
};

/// Escapes one name segment so the result contains only `[a-z0-9_]`.
///
/// `_` becomes `__` and `.` becomes `_dot_`; every other byte outside
/// `[a-z0-9]` becomes `_u<2 hex>_`, uppercase letters included — lower-casing
/// `Read` would collide with a real `read`. The result is pure ASCII and
/// deterministic, so the same server yields the same tool name on every run,
/// which is what lets a policy rule name it.
pub fn escape_mcp_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 8);
    for byte in name.bytes() {
        match byte {
            b'a'..=b'z' | b'0'..=b'9' => out.push(byte as char),
            b'_' => out.push_str("__"),
            b'.' => out.push_str("_dot_"),
            // Escaped per byte, so a multi-byte rune becomes several escapes
            // rather than one lossy character.
            other => out.push_str(&format!("_u{other:02x}_")),
        }
    }
    out
}

/// `mcp__<server>__<tool>`, the frozen bridge name.
///
/// `MCP_NAME_PREFIX` already carries its trailing double underscore, so the
/// separator here is exactly one more `__` between the two escaped segments.
pub fn mcp_tool_name(server: &str, remote: &str) -> String {
    format!(
        "{MCP_NAME_PREFIX}{}__{}",
        escape_mcp_name(server),
        escape_mcp_name(remote)
    )
}

/// One remote tool behind the `Tool` interface.
pub(super) struct McpTool {
    /// Shared with every other tool of the same server: a `Client` is `&mut`
    /// for every call, so the connection is serialised. Two MCP servers stay
    /// independent because they have two handles.
    pub(super) client: Arc<Mutex<Box<dyn Client>>>,
    pub(super) server: String,
    /// The name the server knows.
    pub(super) remote: String,
    /// `mcp__<server>__<tool>`.
    pub(super) name: String,
    /// Precomputed: the loop asks for the spec on every request, and a remote
    /// description must not be re-fetched per request.
    pub(super) spec: ToolSpec,
    pub(super) limits: Limits,
}

impl Tool for McpTool {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> ToolSpec {
        self.spec.clone()
    }

    fn call(&self, call: Call) -> ToolResult {
        // Verbatim, not decoded and re-encoded: the arguments belong to the
        // remote tool's schema, and a round trip would drop fields this build
        // does not know about.
        let args = if call.args.is_null() {
            json!({})
        } else {
            call.args.clone()
        };

        let mut guard = match self.client.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let outcome = guard.call(&self.remote, args);

        let mut meta = Meta::new();
        meta.insert("server".into(), json!(self.server));
        meta.insert("tool".into(), json!(self.remote));

        match outcome {
            Ok(result) => {
                meta.insert("blocks".into(), json!(result.content.len()));
                let (output, cut) = truncate(&self.render(&result), effective_limits(self.limits));
                let mut out = ToolResult::ok(output);
                out.meta = meta;
                out.truncated = cut;
                if result.is_error {
                    // The server said the call failed. Pass that through but
                    // keep its text: it is usually the only explanation.
                    out.is_error = true;
                    out.code = CODE_MCP_TOOL_ERROR.to_string();
                }
                out
            }
            Err(err) => {
                let code = self.failure_code(&err);
                let mut out = ToolResult::error(code, self.failure_text(code, &err));
                out.meta = meta;
                out
            }
        }
    }
}

/// Put the idempotency wrapper in front of every MCP tool that is not declared
/// read-only. Read-only tools keep their verbatim schema and arguments; write
/// and unclassified tools accept `idempotencyKey` when this turn has a receipt
/// store, and always reject an unknown-outcome retry instead of calling the
/// remote server twice.
pub(super) fn receipted_mcp_tool(
    tool: McpTool,
    receipts: Option<Receipts>,
    read_only: bool,
) -> Arc<dyn Tool> {
    if read_only {
        return Arc::new(tool);
    }
    let scope = format!("mcp:{}:{}", tool.server, tool.remote);
    Arc::new(IdempotentTool::new(
        tool,
        receipts,
        scope,
        "Inspect the MCP server or remote resource state before retrying with a new key.",
    ))
}

/// One MCP resource surface behind one tool per server.
pub(super) struct McpResourceTool {
    pub(super) client: Arc<Mutex<Box<dyn Client>>>,
    pub(super) server: String,
    pub(super) spec: ToolSpec,
    pub(super) limits: Limits,
}

impl Tool for McpResourceTool {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> ToolSpec {
        self.spec.clone()
    }

    fn call(&self, call: Call) -> ToolResult {
        let uri = call
            .args
            .get("uri")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if uri.is_empty() {
            return ToolResult::error(ERR_BAD_ARGS, "mcp_resource: \"uri\" is required");
        }
        let mut guard = match self.client.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        match guard.read_resource(uri) {
            Ok(contents) => {
                if contents.is_empty() {
                    return ToolResult::ok(format!(
                        "mcp_resource: server {:?} returned no content for {uri:?}",
                        self.server
                    ))
                    .with_meta("server", json!(self.server))
                    .with_meta("uri", json!(uri));
                }
                let mut text = String::new();
                for content in &contents {
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    text.push_str(&content.as_text());
                }
                let (text, cut) = truncate(&text, effective_limits(self.limits));
                let mut out = ToolResult::ok(text);
                out.truncated = cut;
                out.meta.insert("server".into(), json!(self.server));
                out.meta.insert("uri".into(), json!(uri));
                out.meta.insert("blocks".into(), json!(contents.len()));
                out
            }
            Err(err) => ToolResult::error(
                CODE_MCP_CALL_FAILED,
                format!("mcp_resource: server {:?}: {err}", self.server),
            ),
        }
    }
}

/// One MCP change-notification surface. The protocol delivers these
/// asynchronously; this tool is where the model drains them. It is deliberately
/// polling rather than hot-swapping the registry: a tool list that changes
/// under a running turn would let the model call a tool that was never in the
/// request it just sent.
pub(super) struct McpNotificationTool {
    pub(super) client: Arc<Mutex<Box<dyn Client>>>,
    pub(super) server: String,
    pub(super) spec: ToolSpec,
    pub(super) limits: Limits,
}

impl Tool for McpNotificationTool {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> ToolSpec {
        self.spec.clone()
    }

    fn call(&self, call: Call) -> ToolResult {
        let action = call
            .args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let mut guard = match self.client.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        match action {
            "poll" => {
                let notes = guard.notifications();
                let mut lines = Vec::new();
                for note in notes.iter().take(50) {
                    lines.push(format!("- {}", note.render()));
                }
                if notes.len() > 50 {
                    lines.push(format!(
                        "- ... and {} more; poll again after this batch",
                        notes.len() - 50
                    ));
                }
                let body = if lines.is_empty() {
                    format!(
                        "mcp_changes: server {:?} has no queued notifications",
                        self.server
                    )
                } else {
                    format!(
                        "mcp_changes: {} notification(s) from server {:?}:\n{}",
                        notes.len(),
                        self.server,
                        lines.join("\n")
                    )
                };
                let (body, cut) = truncate(&body, effective_limits(self.limits));
                let mut out = ToolResult::ok(body);
                out.truncated = cut;
                out.meta.insert("server".into(), json!(self.server));
                out.meta.insert("action".into(), json!("poll"));
                out.meta.insert("count".into(), json!(notes.len()));
                out.meta.insert(
                    "notifications".into(),
                    serde_json::to_value(&notes).unwrap_or(Value::Null),
                );
                out
            }
            "subscribe" | "unsubscribe" => {
                let uri = call
                    .args
                    .get("uri")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if uri.is_empty() {
                    return ToolResult::error(
                        ERR_BAD_ARGS,
                        format!("mcp_changes: action={action} requires \"uri\""),
                    );
                }
                let result = if action == "subscribe" {
                    guard.subscribe(uri)
                } else {
                    guard.unsubscribe(uri)
                };
                match result {
                    Ok(()) => ToolResult::ok(format!(
                        "mcp_changes: {action}d {uri:?} on server {:?}\nNotifications are queued in this process; use action=poll to read them.",
                        self.server
                    ))
                    .with_meta("server", json!(self.server))
                    .with_meta("action", json!(action))
                    .with_meta("uri", json!(uri)),
                    Err(err) => ToolResult::error(
                        CODE_MCP_CALL_FAILED,
                        format!("mcp_changes: server {:?}: {err}", self.server),
                    ),
                }
            }
            other => ToolResult::error(
                ERR_BAD_ARGS,
                format!(
                    "mcp_changes: unknown action {other:?}; use poll, subscribe or unsubscribe"
                ),
            ),
        }
    }

    fn parallel_safe(&self) -> bool {
        false
    }
}

/// Re-read one MCP server's `tools/list` and update the live registry.
///
/// The loop asks the registry for specs before every request, so a tool added
/// here is advertised from the next request without restarting the session.
/// Removal is immediate: a tool the server withdrew disappears from the
/// registry, and a call already in flight keeps the `Arc` it looked up.
struct RefreshBatch {
    attempted: usize,
    problems: Vec<String>,
    tools: Option<ToolRefresh>,
    resources: Option<ListRefresh>,
    prompts: Option<ListRefresh>,
}

pub(super) struct McpRefreshTool {
    pub(super) client: Arc<Mutex<Box<dyn Client>>>,
    pub(super) server: String,
    pub(super) registry: Arc<Registry>,
    pub(super) extra: Arc<RwLock<Vec<h_agent_tool::Rule>>>,
    /// Full bridge names this server's tool surface owned at the previous
    /// refresh. Only these may be removed; another server's tools share the
    /// registry but not this set.
    pub(super) known: Arc<Mutex<BTreeSet<String>>>,
    /// Resource URIs this server listed at the previous refresh, so a refresh
    /// can say what it added and removed instead of just "changed".
    pub(super) resource_known: Arc<Mutex<BTreeSet<String>>>,
    /// Prompt names this server listed at the previous refresh.
    pub(super) prompt_known: Arc<Mutex<BTreeSet<String>>>,
    /// Which lists the server promised can change. A surface that did not
    /// declare `listChanged` is not re-read: re-reading it would turn a
    /// notification bridge into a polling loop the server never agreed to.
    pub(super) surfaces: McpSurfaces,
    pub(super) resource_name: String,
    pub(super) prompt_name: String,
    /// Whether this server got the bridge name. A duplicate server name can
    /// lose it to the first server, and the loser must not steal it back.
    pub(super) owns_resource: bool,
    pub(super) owns_prompt: bool,
    /// Names this server has already spent on resources, prompts, changes and
    /// refresh. A remote tool with the same short name must not overwrite them.
    pub(super) reserved: BTreeSet<String>,
    /// Allow/deny lists from the server's config entry. Re-applied on every
    /// refresh so a tool hidden at startup cannot reappear after `list_changed`.
    pub(super) filter: super::McpToolFilter,
    /// Receipt store shared by this server's non-read-only tools; `None`
    /// when this turn has no session data directory.
    pub(super) receipts: Option<Receipts>,
    pub(super) spec: ToolSpec,
    pub(super) limits: Limits,
}

/// `(total, added, removed, skipped)` from a tool-list refresh.
type ToolRefresh = (usize, Vec<String>, Vec<String>, Vec<String>);
/// `(total, added, removed)` from a resource or prompt refresh.
type ListRefresh = (usize, Vec<String>, Vec<String>);

impl McpRefreshTool {
    fn apply_tools(&self, defs: Vec<ToolDef>) -> ToolRefresh {
        let (defs, _hidden) = self.filter.filter(defs);
        let mut next: BTreeSet<String> = BTreeSet::new();
        let mut added = Vec::new();
        let mut skipped = Vec::new();
        for def in defs {
            let remote = def.name.trim().to_string();
            if remote.is_empty() {
                continue;
            }
            let name = mcp_tool_name(&self.server, &remote);
            if !next.insert(name.clone()) {
                continue;
            }
            if self.reserved.contains(&name) {
                skipped.push(remote);
                continue;
            }
            let tool = McpTool {
                client: Arc::clone(&self.client),
                server: self.server.clone(),
                remote: remote.clone(),
                spec: mcp_spec(&name, &self.server, &remote, &def),
                name: name.clone(),
                limits: self.limits,
            };
            let tool = receipted_mcp_tool(
                tool,
                self.receipts.clone(),
                self.filter.is_read_only(&remote),
            );
            let existed = self.registry.upsert_arc(tool).is_some();
            if !existed {
                added.push(name.clone());
                let rule = super::mcp_remote_tool_rule(&self.filter, &remote);
                push_bridge_rule(&self.extra, h_agent_tool::Rule::new(name, "", rule));
            }
        }

        let mut removed = Vec::new();
        let mut known = match self.known.lock() {
            Ok(known) => known,
            Err(poisoned) => poisoned.into_inner(),
        };
        for old in known.iter() {
            if next.contains(old) {
                continue;
            }
            if self.registry.remove(old).is_some() {
                removed.push(old.clone());
            }
        }
        let total = next.len();
        *known = next;
        (total, added, removed, skipped)
    }

    fn apply_resources(&self, list: Vec<h_agent_mcp::ResourceDef>) -> ListRefresh {
        let next: BTreeSet<String> = list
            .iter()
            .map(|resource| resource.uri.trim().to_string())
            .filter(|uri| !uri.is_empty())
            .collect();
        let existed = self.registry.lookup(&self.resource_name).is_some();
        if next.is_empty() {
            if existed {
                self.registry.remove(&self.resource_name);
            }
        } else if self.owns_resource {
            let tool = McpResourceTool {
                client: Arc::clone(&self.client),
                server: self.server.clone(),
                spec: mcp_resource_spec(&self.resource_name, &self.server, &list),
                limits: self.limits,
            };
            self.registry.upsert_arc(Arc::new(tool));
            if !existed {
                push_bridge_rule(
                    &self.extra,
                    h_agent_tool::Rule::new(self.resource_name.clone(), "", ACTION_ASK),
                );
            }
        }
        let mut known = match self.resource_known.lock() {
            Ok(known) => known,
            Err(poisoned) => poisoned.into_inner(),
        };
        let added: Vec<String> = next.difference(&known).cloned().collect();
        let removed: Vec<String> = known.difference(&next).cloned().collect();
        let total = next.len();
        *known = next;
        (total, added, removed)
    }

    fn apply_prompts(&self, list: Vec<h_agent_mcp::PromptDef>) -> ListRefresh {
        let next: BTreeSet<String> = list
            .iter()
            .map(|prompt| prompt.name.trim().to_string())
            .filter(|name| !name.is_empty())
            .collect();
        let existed = self.registry.lookup(&self.prompt_name).is_some();
        if next.is_empty() {
            if existed {
                self.registry.remove(&self.prompt_name);
            }
        } else if self.owns_prompt {
            let tool = McpPromptTool {
                client: Arc::clone(&self.client),
                server: self.server.clone(),
                spec: mcp_prompt_spec(&self.prompt_name, &self.server, &list),
                limits: self.limits,
                prompts: list,
            };
            self.registry.upsert_arc(Arc::new(tool));
            if !existed {
                push_bridge_rule(
                    &self.extra,
                    h_agent_tool::Rule::new(self.prompt_name.clone(), "", ACTION_ASK),
                );
            }
        }
        let mut known = match self.prompt_known.lock() {
            Ok(known) => known,
            Err(poisoned) => poisoned.into_inner(),
        };
        let added: Vec<String> = next.difference(&known).cloned().collect();
        let removed: Vec<String> = known.difference(&next).cloned().collect();
        let total = next.len();
        *known = next;
        (total, added, removed)
    }
}

impl McpRefreshTool {
    fn refresh(&self) -> RefreshBatch {
        let mut guard = match self.client.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let mut batch = RefreshBatch {
            attempted: 0,
            problems: Vec::new(),
            tools: None,
            resources: None,
            prompts: None,
        };
        if self.surfaces.tools {
            batch.attempted += 1;
            match guard.tools() {
                Ok(defs) => batch.tools = Some(self.apply_tools(defs)),
                Err(err) => batch.problems.push(format!("tools/list: {err}")),
            }
        }
        if self.surfaces.resources {
            batch.attempted += 1;
            match guard.resources() {
                Ok(list) => batch.resources = Some(self.apply_resources(list)),
                Err(err) => batch.problems.push(format!("resources/list: {err}")),
            }
        }
        if self.surfaces.prompts {
            batch.attempted += 1;
            match guard.prompts() {
                Ok(list) => batch.prompts = Some(self.apply_prompts(list)),
                Err(err) => batch.problems.push(format!("prompts/list: {err}")),
            }
        }
        batch
    }

    fn render_body(&self, batch: &RefreshBatch) -> String {
        let mut body = format!("mcp_refresh: server {:?}", self.server);
        if let Some((total, added, removed, skipped)) = &batch.tools {
            body.push_str(&format!(
                " now lists {total} tool(s); {} added, {} removed.",
                added.len(),
                removed.len()
            ));
            if !added.is_empty() {
                body.push_str(&format!("\nAdded: {}", added.join(", ")));
            }
            if !removed.is_empty() {
                body.push_str(&format!("\nRemoved: {}", removed.join(", ")));
            }
            if !skipped.is_empty() {
                body.push_str(&format!(
                    "\nSkipped (name already used by a bridge surface): {}",
                    skipped.join(", ")
                ));
            }
        } else if !self.surfaces.tools {
            body.push_str(" (tools not refreshed)");
        }
        if let Some((total, added, removed)) = &batch.resources {
            body.push_str(&format!(
                "\nResources: {total} now; {} added, {} removed.",
                added.len(),
                removed.len()
            ));
            if !added.is_empty() {
                body.push_str(&format!("\nResource added: {}", added.join(", ")));
            }
            if !removed.is_empty() {
                body.push_str(&format!("\nResource removed: {}", removed.join(", ")));
            }
        }
        if let Some((total, added, removed)) = &batch.prompts {
            body.push_str(&format!(
                "\nPrompts: {total} now; {} added, {} removed.",
                added.len(),
                removed.len()
            ));
            if !added.is_empty() {
                body.push_str(&format!("\nPrompt added: {}", added.join(", ")));
            }
            if !removed.is_empty() {
                body.push_str(&format!("\nPrompt removed: {}", removed.join(", ")));
            }
        }
        if !batch.problems.is_empty() {
            body.push_str(&format!("\nNot refreshed: {}", batch.problems.join("; ")));
        }
        body.push_str(
            "\nNew tools are advertised from the next model request. Resource and prompt lists changed here take effect on the next request too; a surface this server did not declare as changeable stays fixed until restart.",
        );
        body
    }

    fn finish(&self, batch: RefreshBatch, body: String, cut: bool) -> ToolResult {
        if batch.attempted > 0 && batch.problems.len() == batch.attempted {
            return ToolResult::error(CODE_MCP_CALL_FAILED, body);
        }
        let mut out = ToolResult::ok(body)
            .with_meta("server", json!(self.server))
            .with_meta("surfaces", {
                let mut names = Vec::new();
                if self.surfaces.tools {
                    names.push("tools");
                }
                if self.surfaces.resources {
                    names.push("resources");
                }
                if self.surfaces.prompts {
                    names.push("prompts");
                }
                json!(names)
            });
        if let Some((total, added, removed, _)) = batch.tools {
            out = out
                .with_meta("total", json!(total))
                .with_meta("added", json!(added))
                .with_meta("removed", json!(removed));
        }
        if let Some((total, added, removed)) = batch.resources {
            out = out.with_meta(
                "resources",
                json!({"total": total, "added": added, "removed": removed}),
            );
        }
        if let Some((total, added, removed)) = batch.prompts {
            out = out.with_meta(
                "prompts",
                json!({"total": total, "added": added, "removed": removed}),
            );
        }
        out.truncated = cut;
        out
    }
}

impl Tool for McpRefreshTool {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> ToolSpec {
        self.spec.clone()
    }

    fn call(&self, _call: Call) -> ToolResult {
        let batch = self.refresh();
        let (body, cut) = truncate(&self.render_body(&batch), effective_limits(self.limits));
        self.finish(batch, body, cut)
    }

    fn parallel_safe(&self) -> bool {
        false
    }
}

/// One MCP prompt surface behind one tool per server.
pub(super) struct McpPromptTool {
    pub(super) client: Arc<Mutex<Box<dyn Client>>>,
    pub(super) server: String,
    pub(super) spec: ToolSpec,
    pub(super) limits: Limits,
    pub(super) prompts: Vec<h_agent_mcp::PromptDef>,
}

pub(super) fn missing_required_prompt_args(
    prompt: &h_agent_mcp::PromptDef,
    arguments: &Value,
) -> Vec<String> {
    let Some(values) = arguments.as_object() else {
        return prompt
            .arguments
            .iter()
            .filter(|arg| arg.required)
            .map(|arg| arg.name.clone())
            .collect();
    };
    prompt
        .arguments
        .iter()
        .filter(|arg| arg.required)
        .filter(|arg| match values.get(&arg.name) {
            None | Some(Value::Null) => true,
            Some(_) => false,
        })
        .map(|arg| arg.name.clone())
        .collect()
}

impl Tool for McpPromptTool {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> ToolSpec {
        self.spec.clone()
    }

    fn call(&self, call: Call) -> ToolResult {
        let name = call
            .args
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if name.is_empty() {
            return ToolResult::error(ERR_BAD_ARGS, "mcp_prompt: \"name\" is required");
        }
        let arguments = match call.args.get("arguments") {
            None => json!({}),
            Some(value @ Value::Object(_)) => value.clone(),
            Some(_) => {
                return ToolResult::error(
                    ERR_BAD_ARGS,
                    "mcp_prompt: \"arguments\" must be an object",
                )
            }
        };
        let Some(prompt) = self.prompts.iter().find(|prompt| prompt.name == name) else {
            let available: Vec<&str> = self.prompts.iter().map(|p| p.name.as_str()).collect();
            return ToolResult::error(
                ERR_BAD_ARGS,
                format!(
                    "mcp_prompt: server {:?} has no prompt {:?}; available: {}",
                    self.server,
                    name,
                    available.join(", ")
                ),
            );
        };
        let missing = missing_required_prompt_args(prompt, &arguments);
        if !missing.is_empty() {
            return ToolResult::error(
                ERR_BAD_ARGS,
                format!(
                    "mcp_prompt: prompt {:?} requires argument(s): {}",
                    name,
                    missing.join(", ")
                ),
            );
        }
        let mut guard = match self.client.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        match guard.prompt(name, arguments) {
            Ok(prompt) => {
                let (text, cut) = truncate(&prompt.as_text(), effective_limits(self.limits));
                let mut out = ToolResult::ok(text);
                out.truncated = cut;
                out.meta.insert("server".into(), json!(self.server));
                out.meta.insert("prompt".into(), json!(name));
                out
            }
            Err(err) => ToolResult::error(
                CODE_MCP_CALL_FAILED,
                format!("mcp_prompt: server {:?}: {err}", self.server),
            ),
        }
    }
}

impl McpTool {
    fn render(&self, result: &CallResult) -> String {
        if result.content.is_empty() {
            return format!("{}: the MCP server returned no content.", self.name);
        }
        let mut out = String::new();
        for (index, block) in result.content.iter().enumerate() {
            if index > 0 {
                out.push('\n');
            }
            out.push_str(&render_block(block));
        }
        out
    }

    fn failure_code(&self, err: &h_agent_mcp::Error) -> &'static str {
        match err {
            // Sticky by design: the same client will never answer again, so a
            // retry is a guaranteed lost turn.
            h_agent_mcp::Error::ServerGone(_) => CODE_MCP_SERVER_GONE,
            h_agent_mcp::Error::Timeout(_) => CODE_TIMEOUT,
            _ => CODE_MCP_CALL_FAILED,
        }
    }

    fn failure_text(&self, code: &str, err: &h_agent_mcp::Error) -> String {
        match code {
            CODE_MCP_SERVER_GONE => format!(
                "{}: MCP server {:?} is gone ({err}). Do not retry this tool: that server will not answer again in this session. Continue without its tools, or tell the user the server needs to be restarted.",
                self.name, self.server
            ),
            CODE_TIMEOUT => format!(
                "{}: MCP server {:?} did not answer in time: {err}",
                self.name, self.server
            ),
            _ => format!(
                "{}: MCP server {:?} call failed: {err}",
                self.name, self.server
            ),
        }
    }
}

/// Text blocks pass through; binary blocks are summarised by type, size and
/// MIME type and their base64 payload is dropped — a base64 image in the
/// context window is thousands of tokens the model cannot decode.
pub(super) fn render_block(block: &Content) -> String {
    match block.type_.as_str() {
        "text" | "" => block.text.clone().unwrap_or_default(),
        "image" => format!("[{}]", summarise_binary("image", block)),
        other => {
            // Unknown block types keep their text if the server sent any (the
            // spec allows extra fields), otherwise they are summarised.
            match &block.text {
                Some(text) if !text.is_empty() => text.clone(),
                _ => format!("[{}]", summarise_binary(other, block)),
            }
        }
    }
}

fn summarise_binary(kind: &str, block: &Content) -> String {
    let mime = match &block.mime_type {
        Some(mime) if !mime.is_empty() => mime.as_str(),
        _ => "unknown type",
    };
    // `data` is base64, so 3/4 of its length is the decoded size: close enough
    // for a summary, and never an excuse to decode the payload.
    let decoded = block
        .data
        .as_ref()
        .map(|data| data.len() / 4 * 3)
        .unwrap_or(0);
    format!("{kind} {mime}, about {decoded} bytes; payload not shown")
}

/// Maps the config's transport spelling onto the client's enum. Anything that
/// is not `http` is stdio, which is the config default and the only other
/// transport the contract defines.
pub(super) fn transport_of(value: &str) -> Transport {
    if value.trim().eq_ignore_ascii_case("http") {
        Transport::Http
    } else {
        Transport::Stdio
    }
}

/// Whether a server declared any change surface this client can expose. The
/// capability is read, not guessed: a server that only has `resources: {}` may
/// answer `resources/list` and still never emit an update.
pub(super) fn mcp_change_surface(capabilities: &Value) -> bool {
    h_agent_mcp::change_surface(capabilities)
}

/// Which of one server's lists promised that they can change. MCP lets each
/// surface opt in separately; treating one `listChanged` as if it covered the
/// others would re-read a list the server never said was dynamic.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct McpSurfaces {
    pub(super) tools: bool,
    pub(super) resources: bool,
    pub(super) prompts: bool,
}

impl McpSurfaces {
    pub(super) fn of(capabilities: &Value) -> Self {
        Self {
            tools: mcp_list_changed(capabilities, "tools"),
            resources: mcp_list_changed(capabilities, "resources"),
            prompts: mcp_list_changed(capabilities, "prompts"),
        }
    }

    pub(super) fn any(self) -> bool {
        self.tools || self.resources || self.prompts
    }
}

fn mcp_list_changed(capabilities: &Value, surface: &str) -> bool {
    capabilities
        .get(surface)
        .and_then(|value| value.get("listChanged"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

pub(super) fn mcp_spec(name: &str, server: &str, remote: &str, def: &ToolDef) -> ToolSpec {
    let description = def.description.trim();
    let text = if description.is_empty() {
        format!("Remote tool {remote:?} on the MCP server {server:?} (the server supplied no description).")
    } else {
        // Provenance matters: the model should know this capability lives
        // outside the harness, because a failure here is the remote's fault.
        format!("{description}\n\n(Remote tool {remote:?} on MCP server {server:?}. It runs outside h and asks for approval every time.)")
    };
    let schema = if def.input_schema.is_object() {
        def.input_schema.clone()
    } else {
        json!({"type": "object", "properties": {}})
    };
    ToolSpec {
        name: name.to_string(),
        description: text,
        schema,
    }
}

pub(super) fn mcp_resource_spec(
    name: &str,
    server: &str,
    resources: &[h_agent_mcp::ResourceDef],
) -> ToolSpec {
    let mut lines = Vec::new();
    for resource in resources.iter().take(40) {
        let label = if resource.name.trim().is_empty() {
            resource.uri.clone()
        } else {
            format!("{} ({})", resource.uri, resource.name.trim())
        };
        lines.push(format!("- {label}"));
    }
    let description = format!(
        "Read a resource exposed by the MCP server {:?}. Available resources:\n{}\n\nThe server runs outside h; every call asks for approval.",
        server,
        lines.join("\n")
    );
    let uris: Vec<&str> = resources.iter().map(|r| r.uri.as_str()).collect();
    let schema = json!({
        "type": "object",
        "properties": {
            "uri": { "type": "string", "enum": uris }
        },
        "required": ["uri"],
        "additionalProperties": false
    });
    ToolSpec {
        name: name.to_string(),
        description,
        schema,
    }
}

pub(super) fn mcp_prompt_spec(
    name: &str,
    server: &str,
    prompts: &[h_agent_mcp::PromptDef],
) -> ToolSpec {
    let mut lines = Vec::new();
    let names: Vec<&str> = prompts.iter().map(|p| p.name.as_str()).collect();
    for prompt in prompts.iter().take(40) {
        let args: Vec<String> = prompt
            .arguments
            .iter()
            .map(|arg| {
                if arg.required {
                    arg.name.clone()
                } else {
                    format!("{}?", arg.name)
                }
            })
            .collect();
        let suffix = if args.is_empty() {
            String::new()
        } else {
            format!(" args: {}", args.join(", "))
        };
        lines.push(format!("- {}{}", prompt.name, suffix));
    }
    let description = format!(
        "Fetch a prompt template exposed by the MCP server {:?}, filling its arguments. Available prompts:\n{}\n\nThe server runs outside h; every call asks for approval.",
        server,
        lines.join("\n")
    );
    let schema = json!({
        "type": "object",
        "properties": {
            "name": { "type": "string", "enum": names },
            "arguments": { "type": "object", "additionalProperties": true }
        },
        "required": ["name"],
        "additionalProperties": false
    });
    ToolSpec {
        name: name.to_string(),
        description,
        schema,
    }
}
