//! Reusable agent runtime assembly.
//!
//! This crate owns the bridge tools, the context tools and the tool wiring that
//! used to live in `haijiawe-cli`. The CLI keeps its command parsing, OAuth login
//! and memory prompt wiring; those are product adapters, not runtime policy.
//!
//! A host that wants the stable surface should call [`Runtime::build`] with
//! [`RuntimeOptions`]. [`RuntimeOptions::builder`] supplies the defaults for
//! everything except the six values a host must know. A host that also wants to
//! run turns should keep the runtime and agent together in [`Host`]. `wiring::BuildOptions` and
//! `wiring::WiredTools` remain public as the low-level implementation, so an
//! existing caller can migrate one name at a time without changing behaviour.

pub mod bridges;
pub mod context_tools;
pub mod exec_sandbox;
pub mod host;
pub mod scope;
pub mod wiring;

pub use exec_sandbox::{tool_sandbox, tool_sandbox_with_spec, ExecSandbox};
pub use host::Host;
pub use scope::{AgentScope, ScopeRegistry, ScopedTool};
pub use wiring::{build, BuildOptions, BuildOptionsBuilder, McpAuth, WiredTools};

use std::sync::Arc;

use haijiawe_tool::{Policy, Registry};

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
}

impl Runtime {
    /// Build the full tool set for one turn.
    pub fn build(options: RuntimeOptions<'_>) -> haijiawe_core::Result<Self> {
        wiring::build(options).map(Self::from_wired)
    }

    /// Adopt a runtime that was assembled through [`wiring::build`].
    pub fn from_wired(inner: WiredTools) -> Self {
        Self { inner }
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
    pub fn executor(&self) -> haijiawe_tool::Executor {
        self.inner.executor()
    }

    /// The executor as the agent loop's `ToolRunner`, for a host that wants to
    /// hand it straight to [`haijiawe_agent::Options::tools`].
    pub fn runner(&self) -> Arc<dyn haijiawe_agent::ToolRunner> {
        self.inner.runner()
    }

    /// Names in registry order, for the `tools=N` diagnostic line.
    pub fn names(&self) -> Vec<String> {
        self.inner.names()
    }

    /// Every advertised tool with its description, sorted by name.
    pub fn catalog(&self) -> Vec<haijiawe_llm::ToolSpec> {
        self.inner.catalog()
    }

    /// The plugin host, if any plugin was loaded.
    pub fn plugins(&self) -> Option<&Arc<haijiawe_plugin::Host>> {
        self.inner.plugins()
    }

    /// The hook seams a loaded plugin contributed.
    pub fn hooks(&self) -> &haijiawe_agent::Hooks {
        self.inner.hooks()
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
