//! Reusable agent runtime assembly.
//!
//! This crate owns the bridge tools, the context tools and the tool wiring that
//! used to live in `h-agent-cli`. The CLI keeps its command parsing, OAuth login
//! and memory prompt wiring; those are product adapters, not runtime policy.
//!
//! A host that wants the stable surface should call [`Runtime::build`] with
//! [`RuntimeOptions`]. [`RuntimeOptions::builder`] supplies the defaults for
//! everything except the six values a host must know. A host that also wants to
//! run turns should keep the runtime and agent together in [`Host`]. Session reads use the log-only projection in [`session::SessionProjection`]. `wiring::BuildOptions` and
//! `wiring::WiredTools` remain public as the low-level implementation, so an
//! existing caller can migrate one name at a time without changing behaviour.

#[path = "acceptance.rs"]
pub mod acceptance;
#[path = "session/app.rs"]
pub mod app;
#[path = "artifacts.rs"]
pub mod artifacts;
pub mod bridges;
#[path = "wiring/capability.rs"]
pub mod capability;
pub mod context_tools;
pub mod defaults;
#[path = "bridges/exec_sandbox.rs"]
pub mod exec_sandbox;
#[path = "fact_trace.rs"]
pub mod fact_trace;
#[path = "host/mod.rs"]
pub mod host;
#[path = "host/run.rs"]
pub mod run;
#[path = "host/scope.rs"]
pub mod scope;
#[path = "session/mod.rs"]
pub mod session;
pub mod wiring;

pub use acceptance::{
    judge_optional, reconcile_files, Acceptance, CompletionReport, Evidence, Outcome, TaskLimits,
    TaskSpec,
};
pub use artifacts::{
    ArtifactCheck, ArtifactEntry, ArtifactGeneration, ArtifactManifest, ArtifactOrigin,
    ArtifactState, ArtifactVerification, ArtifactVersion, VerificationStatus,
};
pub use capability::{CapabilityDescriptor, CapabilitySource};
pub use defaults::AgentDefaults;
pub use exec_sandbox::{tool_sandbox, tool_sandbox_with_spec, ExecSandbox};
pub use fact_trace::{
    ClaimTrace, ClaimVerdict, ConflictKind, FactClaim, FactConflict, FactTrace, FactTraceReport,
    SourceDocument, SourceSpan,
};
pub use host::{Host, RunnerChoice};
pub use scope::{AgentScope, ScopeRegistry, ScopedTool};
pub use wiring::{build, BuildOptions, BuildOptionsBuilder, McpAuth, WiredTools};

// Environment surfaces a host needs to name without depending on L1 directly.
pub use h_agent_exec::{Enforcement, Sandbox, SandboxPolicy};
pub use h_agent_workbench::{builtin as builtin_workbenches, Set as WorkbenchSet, Workbench};

use std::sync::Arc;

use h_agent_tool::{Policy, Registry};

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
    pub fn build(options: RuntimeOptions<'_>) -> h_agent_core::Result<Self> {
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
    pub fn apply_agent_defaults(&self, options: &mut h_agent_agent::Options) -> bool {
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
    pub fn executor(&self) -> h_agent_tool::Executor {
        self.inner.executor()
    }

    /// The executor as the agent loop's `ToolRunner`, for a host that wants to
    /// hand it straight to [`h_agent_agent::Options::tools`].
    pub fn runner(&self) -> Arc<dyn h_agent_agent::ToolRunner> {
        self.inner.runner()
    }

    /// Whether this runtime presents the PTC root tool surface: only
    /// `run_script` advertised, other allowed tools called from inside a script.
    pub fn ptc_root(&self) -> bool {
        self.inner.ptc_root()
    }

    /// Bind `run_script` to the session's cancellation token so a user cancel
    /// interrupts a running script, not only the model stream.
    pub fn bind_cancel(&self, cancel: &h_agent_agent::Cancel) {
        self.inner.bind_cancel(cancel);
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
    pub fn catalog(&self) -> Vec<h_agent_llm::ToolSpec> {
        self.inner.catalog()
    }

    /// The plugin host, if any plugin was loaded.
    pub fn plugins(&self) -> Option<&Arc<h_agent_plugin::Host>> {
        self.inner.plugins()
    }

    /// Prompt sections contributed by loaded external plugins.
    pub fn plugin_prompt(&self) -> &str {
        self.inner.plugin_prompt()
    }

    /// The hook seams a loaded plugin contributed.
    pub fn hooks(&self) -> &h_agent_agent::Hooks {
        self.inner.hooks()
    }

    /// The runtime approver adapted for `exit_plan_mode`; `None` when this
    /// runtime has no approver and plan exits must fail closed.
    pub fn plan_review(&self) -> Option<h_agent_agent::PlanReview> {
        self.inner.plan_review()
    }

    /// The runtime approver adapted for pre-tool hook approval asks; `None`
    /// when this runtime has no approver and such asks must fail closed.
    pub fn tool_review(&self) -> Option<h_agent_agent::ToolReview> {
        self.inner.tool_review()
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
