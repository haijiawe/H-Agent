//! Reusable agent runtime assembly.
//!
//! This crate owns the bridge tools, the context tools and the tool wiring that
//! used to live in `agent-cli`. The CLI keeps its command parsing, OAuth login
//! and memory prompt wiring; those are product adapters, not runtime policy.
//!
//! A host that wants the stable surface should call [`Runtime::build`] with
//! [`RuntimeOptions`]. [`RuntimeOptions::builder`] supplies the defaults for
//! everything except the six values a host must know. A host that also wants to
//! run turns should keep the runtime and agent together in [`Host`]. Session reads use the log-only projection in [`session::SessionProjection`]. `wiring::BuildOptions` and
//! `wiring::WiredTools` remain public as the low-level implementation, so an
//! existing caller can migrate one name at a time without changing behaviour.

pub mod app;
pub mod bridges;
pub mod capability;
pub mod context_tools;
pub mod defaults;
pub mod exec_sandbox;
pub mod host;
pub mod run;
pub mod scope;
pub mod session;
pub mod wiring;

pub use capability::{CapabilityDescriptor, CapabilitySource};
pub use defaults::AgentDefaults;
pub use exec_sandbox::{tool_sandbox, tool_sandbox_with_spec, ExecSandbox};
pub use host::Host;
pub use scope::{AgentScope, ScopeRegistry, ScopedTool};
pub use wiring::{build, BuildOptions, BuildOptionsBuilder, McpAuth, WiredTools};

// Environment surfaces a host needs to name without depending on L1 directly.
pub use agent_exec::{Enforcement, Sandbox, SandboxPolicy};
pub use agent_workbench::{builtin as builtin_workbenches, Set as WorkbenchSet, Workbench};

use std::sync::Arc;

use agent_tool::{Policy, Registry};

/// The stable name for the inputs needed to assemble one runtime.
///
/// The fields still live on [`BuildOptions`] during the migration window;
/// callers that use this alias are insulated from the module path moving again.
pub type RuntimeOptions<'a> = BuildOptions<'a>;

/// A built runtime, owning every registry, policy and child process it created.
///
/// Dropping it closes the MCP clients and unloads the plugin host in the same
/// order the low-level [`WiredTools`] did. The accessors are the stable API;
/// [`Runtime::into_wired`] is the escape hatch for code that still needs the
/// raw wiring.
pub struct Runtime {
    inner: WiredTools,
    defaults: Option<AgentDefaults>,
}

impl Runtime {
    /// Build the full tool set for one turn.
    pub fn build(options: RuntimeOptions<'_>) -> agent_core::Result<Self> {
        let defaults = AgentDefaults::new(
            options.cfg.clone(),
            options.provider_name.clone(),
            options.data_dir.clone(),
        );
        wiring::build(options).map(|inner| Self {
            inner,
            defaults: Some(defaults),
        })
    }

    /// Adopt a runtime that was assembled through [`wiring::build`].
    pub fn from_wired(inner: WiredTools) -> Self {
        Self {
            inner,
            defaults: None,
        }
    }

    /// Resolved loop defaults captured from the build options, when this
    /// runtime came through [`Runtime::build`].
    pub fn defaults(&self) -> Option<&AgentDefaults> {
        self.defaults.as_ref()
    }

    /// Apply the captured `[context]`/`[cache]` defaults to loop options.
    ///
    /// Returns `false` when the runtime was adopted through
    /// [`Runtime::from_wired`] and carries no captured configuration.
    pub fn apply_agent_defaults(&self, options: &mut agent_agent::Options) -> bool {
        let Some(defaults) = &self.defaults else {
            return false;
        };
        defaults.apply(options);
        true
    }

    /// The raw wiring, for callers that have not migrated yet.
    pub fn as_wired(&self) -> &WiredTools {
        &self.inner
    }

    /// Consume the facade and return the raw wiring.
    pub fn into_wired(self) -> WiredTools {
        self.inner
    }

    /// The executor the loop runs tools through.
    pub fn executor(&self) -> agent_tool::Executor {
        self.inner.executor()
    }

    /// The executor as the agent loop's `ToolRunner`, for a host that wants to
    /// hand it straight to [`agent_agent::Options::tools`].
    pub fn runner(&self) -> Arc<dyn agent_agent::ToolRunner> {
        self.inner.runner()
    }

    /// Names in registry order, for the `tools=N` diagnostic line.
    pub fn names(&self) -> Vec<String> {
        self.inner.names()
    }

    /// Unified descriptions of every registered tool (source and search deferral).
    pub fn capabilities(&self) -> Vec<capability::CapabilityDescriptor> {
        self.inner.capabilities()
    }

    /// Every advertised tool with its description, sorted by name.
    pub fn catalog(&self) -> Vec<agent_llm::ToolSpec> {
        self.inner.catalog()
    }

    /// The plugin host, if any plugin was loaded.
    pub fn plugins(&self) -> Option<&Arc<agent_plugin::Host>> {
        self.inner.plugins()
    }

    /// The hook seams a loaded plugin contributed.
    pub fn hooks(&self) -> &agent_agent::Hooks {
        self.inner.hooks()
    }

    /// The runtime approver adapted for `exit_plan_mode`; `None` when this
    /// runtime has no approver and plan exits must fail closed.
    pub fn plan_review(&self) -> Option<agent_agent::PlanReview> {
        self.inner.plan_review()
    }

    /// Warnings collected while wiring (skipped MCP servers, skill problems).
    pub fn notes(&self) -> &[String] {
        &self.inner.notes
    }

    /// The registry, exposed for diagnostics and tests.
    pub fn registry(&self) -> &Arc<Registry> {
        &self.inner.registry
    }

    /// The policy that gates every tool call.
    pub fn policy(&self) -> &Arc<dyn Policy> {
        &self.inner.policy
    }

    /// Close every MCP client now. Dropping the runtime does the same thing.
    pub fn close(&mut self) {
        self.inner.close();
    }
}
