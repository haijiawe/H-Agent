//! Per-agent runtime scopes: register, restrict, shadow and remove tools and
//! prompt sections without rebuilding the process.
//!
//! A scope wraps an existing [`ToolRunner`] and keeps its own live overlay.
//! The agent keeps the same `Options`; callers pass `scope.runner()` as the
//! agent's tools and `scope.attach(&agent)` to share its prompt sections.
//! Every change takes effect on the next step because `specs()` and `run()`
//! consult the overlay on each call.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, RwLock};

use haijiawe_agent::{PromptSections, ToolResult, ToolRunner};
use haijiawe_core::{Error, ErrorKind, Result};
use haijiawe_llm::{ToolCall, ToolSpec};

/// A tool registered in one scope (or shadowing a base tool of the same name).
pub struct ScopedTool {
    pub spec: ToolSpec,
    pub parallel_safe: bool,
    pub run: Arc<dyn Fn(ToolCall) -> Result<ToolResult> + Send + Sync>,
}

impl ScopedTool {
    pub fn new<F>(spec: ToolSpec, run: F) -> Self
    where
        F: Fn(ToolCall) -> Result<ToolResult> + Send + Sync + 'static,
    {
        Self {
            spec,
            parallel_safe: false,
            run: Arc::new(run),
        }
    }

    pub fn parallel(mut self, yes: bool) -> Self {
        self.parallel_safe = yes;
        self
    }
}

#[derive(Default)]
struct ScopeState {
    hidden: HashSet<String>,
    /// `Some(names)` keeps only those names (overlay names included).
    restricted: Option<HashSet<String>>,
    tools: BTreeMap<String, ScopedTool>,
    prompt_sections: PromptSections,
}

impl ScopeState {
    fn visible(&self, name: &str) -> bool {
        if self.hidden.contains(name) {
            return false;
        }
        match &self.restricted {
            Some(allowed) => allowed.contains(name),
            None => true,
        }
    }

    fn is_plain(&self) -> bool {
        self.hidden.is_empty() && self.restricted.is_none() && self.tools.is_empty()
    }
}

/// A live overlay over a base runner. Cheap to clone; the state is shared.
#[derive(Clone)]
pub struct AgentScope {
    inner: Arc<dyn ToolRunner>,
    state: Arc<RwLock<ScopeState>>,
}

impl AgentScope {
    pub fn new(inner: Arc<dyn ToolRunner>) -> Self {
        Self {
            inner,
            state: Arc::new(RwLock::new(ScopeState::default())),
        }
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, ScopeState> {
        self.state.read().unwrap_or_else(|e| e.into_inner())
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, ScopeState> {
        self.state.write().unwrap_or_else(|e| e.into_inner())
    }

    /// Register or replace a tool for this scope. Clears a previous hide of the
    /// same name so `add` is the obvious inverse of an accidental restriction.
    pub fn add_tool(&self, tool: ScopedTool) -> Option<ScopedTool> {
        let name = tool.spec.name.clone();
        let mut state = self.write();
        state.hidden.remove(&name);
        if let Some(allowed) = &mut state.restricted {
            allowed.insert(name.clone());
        }
        state.tools.insert(name, tool)
    }

    /// Remove an overlay tool. This does not hide a base tool of the same name;
    /// use [`Self::hide_tool`] for that.
    pub fn remove_tool(&self, name: &str) -> Option<ScopedTool> {
        self.write().tools.remove(name)
    }

    /// Hide a tool from this scope whether it comes from the base runner or the
    /// overlay. Re-adding it through `add_tool` unhides it.
    pub fn hide_tool(&self, name: impl Into<String>) -> bool {
        self.write().hidden.insert(name.into())
    }

    pub fn show_tool(&self, name: &str) -> bool {
        self.write().hidden.remove(name)
    }

    /// Keep only the named tools visible. Unknown names are harmless: a tool
    /// that is not in the base or overlay simply never appears.
    pub fn restrict_to<I, S>(&self, names: I)
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let allowed: HashSet<String> = names.into_iter().map(Into::into).collect();
        self.write().restricted = Some(allowed);
    }

    pub fn clear_restriction(&self) {
        self.write().restricted = None;
    }

    /// Hide every base tool, keeping only the overlay registrations (minus any
    /// explicitly hidden names). Useful for a workbench that starts empty.
    pub fn hide_all_base(&self) {
        let base = self.inner.specs();
        let mut state = self.write();
        for spec in base {
            state.hidden.insert(spec.name);
        }
    }

    /// Add or replace a prompt section. `text == ""` removes it.
    pub fn set_prompt_section(&self, id: impl Into<String>, text: impl Into<String>) {
        self.read().prompt_sections.set(id, text);
    }

    pub fn remove_prompt_section(&self, id: &str) -> bool {
        self.read().prompt_sections.remove(id)
    }

    pub fn prompt_sections(&self) -> PromptSections {
        self.read().prompt_sections.clone()
    }

    pub fn prompt_extra(&self) -> String {
        self.read().prompt_sections.render()
    }

    /// Share this scope's prompt sections with a resident agent. Tool changes
    /// still need `scope.runner()` to have been passed as the agent's tools.
    pub fn attach(&self, agent: &haijiawe_agent::Agent) {
        agent.attach_prompt_sections(self.prompt_sections());
    }

    /// The overlay as an agent's tool runner. All clones share one state.
    pub fn runner(&self) -> Arc<dyn ToolRunner> {
        Arc::new(self.clone())
    }

    fn denied(name: &str) -> ToolResult {
        ToolResult {
            output: format!("unknown tool \"{name}\": it is not registered in this scope"),
            is_error: true,
            code: "unknown_tool".to_string(),
            truncated: false,
            meta: None,
            parts: Vec::new(),
        }
    }

    fn run_inner(
        &self,
        call: ToolCall,
        workspace: Option<&str>,
        preapproved: Option<bool>,
    ) -> Result<ToolResult> {
        let state = self.read();
        if !state.visible(&call.name) {
            return Ok(Self::denied(&call.name));
        }
        if let Some(tool) = state.tools.get(&call.name) {
            let tool_run = Arc::clone(&tool.run);
            drop(state);
            return tool_run(call);
        }
        drop(state);
        match (workspace, preapproved) {
            (Some(workspace), Some(approved)) => {
                self.inner.run_in_preapproved(call, workspace, approved)
            }
            (Some(workspace), None) => self.inner.run_in(call, workspace),
            _ => self.inner.run(call),
        }
    }
}

impl ToolRunner for AgentScope {
    fn specs(&self) -> Vec<ToolSpec> {
        let state = self.read();
        // Preserve base order, then overlay-only tools in name order.
        let mut out: Vec<ToolSpec> = Vec::new();
        for spec in self.inner.specs() {
            if state.tools.contains_key(&spec.name) || !state.visible(&spec.name) {
                continue;
            }
            if !out.iter().any(|have| have.name == spec.name) {
                out.push(spec);
            }
        }
        for (name, tool) in &state.tools {
            if !state.visible(name) {
                continue;
            }
            if !out.iter().any(|have| have.name == *name) {
                out.push(tool.spec.clone());
            }
        }
        out
    }

    fn spec(&self, name: &str) -> Option<ToolSpec> {
        let state = self.read();
        if !state.visible(name) {
            return None;
        }
        if let Some(tool) = state.tools.get(name) {
            return Some(tool.spec.clone());
        }
        drop(state);
        self.inner.spec(name)
    }

    fn supports_tool_interceptor(&self) -> bool {
        self.inner.supports_tool_interceptor()
    }

    fn with_tool_interceptor(
        &self,
        interceptor: Arc<dyn haijiawe_agent::ToolInterceptor>,
    ) -> Option<Arc<dyn ToolRunner>> {
        let inner = self.inner.with_tool_interceptor(interceptor)?;
        Some(Arc::new(Self {
            inner,
            state: Arc::clone(&self.state),
        }))
    }

    fn run(&self, call: ToolCall) -> Result<ToolResult> {
        self.run_inner(call, None, None)
    }

    fn execute_batch(&self, calls: &[ToolCall], max_parallel: usize) -> Vec<Result<ToolResult>> {
        let plain = self.read().is_plain();
        if plain {
            return self.inner.execute_batch(calls, max_parallel);
        }
        // Overlay entries may hide or replace individual calls; each call goes
        // through this scope's admission, while contiguous untouched calls keep
        // the base runner's parallel batching.
        let mut out = Vec::with_capacity(calls.len());
        let mut start = 0;
        while start < calls.len() {
            let mut end = start + 1;
            let state = self.read();
            let untouched = |name: &str| state.visible(name) && !state.tools.contains_key(name);
            if !untouched(&calls[start].name) {
                drop(state);
                out.push(self.run(calls[start].clone()));
                start += 1;
                continue;
            }
            while end < calls.len() && untouched(&calls[end].name) {
                end += 1;
            }
            drop(state);
            out.extend(self.inner.execute_batch(&calls[start..end], max_parallel));
            start = end;
        }
        out
    }

    fn run_in(&self, call: ToolCall, workspace: &str) -> Result<ToolResult> {
        self.run_inner(call, Some(workspace), None)
    }

    fn run_in_preapproved(
        &self,
        call: ToolCall,
        workspace: &str,
        approved_escalation: bool,
    ) -> Result<ToolResult> {
        self.run_inner(call, Some(workspace), Some(approved_escalation))
    }

    fn auto_verify(&self) -> Option<String> {
        self.inner.auto_verify()
    }

    fn parallel_safe(&self, name: &str) -> bool {
        let state = self.read();
        if !state.visible(name) {
            return false;
        }
        if let Some(tool) = state.tools.get(name) {
            return tool.parallel_safe;
        }
        drop(state);
        self.inner.parallel_safe(name)
    }
}

/// A map of session/agent id to live scope. Removing a scope drops the map's
/// handle; an Agent still holding the scope's runner keeps working until it is
/// released by the caller.
#[derive(Default)]
pub struct ScopeRegistry {
    scopes: Mutex<HashMap<String, Arc<AgentScope>>>,
}

impl ScopeRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Get or create the scope for `scope_id` over `base`.
    pub fn scope(&self, scope_id: impl Into<String>, base: Arc<dyn ToolRunner>) -> Arc<AgentScope> {
        let id = scope_id.into();
        let mut map = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(id)
            .or_insert_with(|| Arc::new(AgentScope::new(base)))
            .clone()
    }

    pub fn get(&self, scope_id: &str) -> Option<Arc<AgentScope>> {
        self.scopes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(scope_id)
            .cloned()
    }

    pub fn remove(&self, scope_id: &str) -> Option<Arc<AgentScope>> {
        self.scopes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(scope_id)
    }

    pub fn ids(&self) -> Vec<String> {
        self.scopes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect()
    }

    pub fn len(&self) -> usize {
        self.scopes.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Helper for a caller that wants a typed invalid-argument error without
    /// importing core's error kinds.
    pub fn require_id(scope_id: &str) -> Result<()> {
        if scope_id.trim().is_empty() {
            return Err(Error::new(
                ErrorKind::Invalid,
                "scope registry: scope id is required",
            ));
        }
        Ok(())
    }
}
