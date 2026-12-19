//! The inputs to one tool-wiring build, and the builder that supplies the
//! defaults a host should not have to repeat.

use std::path::PathBuf;
use std::sync::Arc;

use h_agent_config::Config;
use h_agent_exec::Sandbox;
use h_agent_llm::Provider;
use h_agent_tool::truncate::DefaultLimits;
use h_agent_tool::{Approver, Asker, Class, Limits, Tool};
use h_agent_workbench::Workbench;

use super::McpAuth;

/// Everything needed to build the tool set for one command.
pub struct BuildOptions<'a> {
    pub cfg: &'a Config,
    /// The log this turn appends to. `Some` registers the four log tools
    /// (`session_trace` and the three context tools); `None` leaves them out,
    /// because a tool that cannot resolve one specific log is a trap.
    pub log: Option<PathBuf>,
    pub provider: Arc<dyn Provider>,
    /// Label of the host `provider` points at. Used for `request/context` and
    /// for resolving the `[cache]` policy without a second argument.
    pub provider_name: String,
    pub model: String,
    pub data_dir: PathBuf,
    pub workspace: String,
    pub sandbox: String,
    /// Remote shell commands, if the operator chose an SSH execution surface.
    /// `None` keeps every command local. File tools are remote only when
    /// `remote_fs` is also set; `remote` by itself is the remote shell surface.
    pub remote: Option<h_agent_tool::RemoteShell>,
    /// A probed remote sandbox for `remote`. `None` leaves the remote account as
    /// the only boundary; `Some(Unavailable)` still registers `shell` but every
    /// call refuses, which is what "fail closed" means here.
    pub remote_sandbox: Option<h_agent_tool::RemoteSandbox>,
    /// When set, the file tools run against this SSH host rather than the
    /// local workspace. `remote` still controls `shell`; both normally carry the
    /// same destination, but keeping them separate makes the two decisions
    /// explicit at the call site.
    pub remote_fs: Option<h_agent_tool::RemoteShell>,
    /// The sandbox installed on every child process the tools start.
    ///
    /// `None` runs them with this process's own privileges, which is right for a
    /// test harness that builds a registry and starts nothing, and wrong for a
    /// real turn: `chat` and `web` both build an enforcer before they get here, so
    /// a missing value would be a bug rather than a mode.
    pub exec_sandbox: Option<Arc<dyn Sandbox>>,
    /// `None` means no human is available; every `ask` is refused by the
    /// executor, which is the intended unattended behaviour.
    pub approver: Option<Arc<dyn Approver>>,
    /// The approver a delegated child may use for its own `Decision::Ask`
    /// calls. `None` keeps the fail-closed rule. The CLI fills this only for
    /// `--approve=always`; the Web surface fills it with a child approver that
    /// posts the request into the parent session log, because a child has no
    /// approval card of its own.
    pub child_approver: Option<Arc<dyn Approver>>,
    /// Host-provided MCP OAuth. `None` means a configured OAuth server is
    /// skipped with a note instead of starting an interactive login here.
    pub mcp_auth: Option<Arc<dyn McpAuth>>,
    /// An optional memory tool. The CLI passes its server-backed implementation;
    /// a host without one simply does not register the capability.
    pub memory: Option<Arc<dyn Tool>>,
    pub limits: Limits,
    pub system: String,
    pub parent_session: String,
    /// Whether this turn is one round of an open goal. It decides whether
    /// `goal_end` exists at all: the tool is how the model talks to the loop,
    /// and there is no loop to talk to in a one-shot turn.
    pub goal: bool,
    /// The capability pack this turn runs under, already resolved by the caller
    /// from the session's log. `None` means no pack: every tool this build
    /// provides stays, which is what `h-agent chat` did before workbenches
    /// existed and what a caller with no pack root still gets.
    pub workbench: Option<&'a Workbench>,
    /// Somewhere a human can answer a question about this turn. `None` means no
    /// `ask_user` tool at all: with nobody reachable, offering the tool would
    /// only teach the model to fail in a way that looks like a policy problem.
    pub asker: Option<Arc<dyn Asker>>,
    /// Per-call middleware installed on every executor this wiring builds,
    /// including nested `batch`/script calls. `None` keeps the old behaviour.
    pub middleware: Option<Arc<dyn h_agent_tool::ToolMiddleware>>,
    /// Tools this host adds to the built set, each with the class that decides
    /// how every sandbox mode treats it.
    ///
    /// A fork that adds a tool hands it over here instead of editing `build()`
    /// in `mod.rs`: it is registered like a builtin, gets its rule from the same
    /// class table (`h_agent_tool::action_for`), and is filtered by the
    /// workbench like everything else.
    ///
    /// The class is not optional on purpose. A tool registered without one
    /// would appear in the catalog and then be denied by every confined mode —
    /// present but unrunnable, which is the failure mode hardest to diagnose
    /// from the model's side. Naming the class makes the host say what the tool
    /// does, and the policy derives the rest.
    pub extra: Vec<(Arc<dyn Tool>, Class)>,
    /// Host-level hooks that also travel into delegated children (the external
    /// command-hook bridge is loaded here by the CLI and web hosts). Plugin
    /// hooks are appended by wiring before children inherit the set.
    pub hooks: h_agent_agent::Hooks,
}

impl<'a> BuildOptions<'a> {
    /// Start from the only six values a host must know. Every other field is
    /// supplied here or by one of the setters below; a caller that wants the
    /// raw struct can still construct `BuildOptions` directly.
    pub fn builder(
        cfg: &'a Config,
        provider: Arc<dyn Provider>,
        model: impl Into<String>,
        data_dir: impl Into<PathBuf>,
        workspace: impl Into<String>,
        sandbox: impl Into<String>,
    ) -> BuildOptionsBuilder<'a> {
        BuildOptionsBuilder {
            options: BuildOptions {
                cfg,
                log: None,
                provider,
                provider_name: String::new(),
                model: model.into(),
                data_dir: data_dir.into(),
                workspace: workspace.into(),
                sandbox: sandbox.into(),
                remote: None,
                remote_sandbox: None,
                remote_fs: None,
                exec_sandbox: None,
                approver: None,
                child_approver: None,
                mcp_auth: None,
                memory: None,
                limits: DefaultLimits,
                system: String::new(),
                parent_session: String::new(),
                goal: false,
                workbench: None,
                asker: None,
                middleware: None,
                extra: Vec::new(),
                hooks: h_agent_agent::Hooks::none(),
            },
        }
    }
}

/// A builder for [`BuildOptions`].
///
/// The struct stays public because the low-level `wiring::build` takes it and
/// existing callers construct it by name. This builder is the path new hosts
/// should use: six required values, then only the fields that matter to them.
pub struct BuildOptionsBuilder<'a> {
    options: BuildOptions<'a>,
}

impl<'a> BuildOptionsBuilder<'a> {
    pub fn log(mut self, log: Option<PathBuf>) -> Self {
        self.options.log = log;
        self
    }

    pub fn provider_name(mut self, provider_name: impl Into<String>) -> Self {
        self.options.provider_name = provider_name.into();
        self
    }

    pub fn remote(mut self, remote: Option<h_agent_tool::RemoteShell>) -> Self {
        self.options.remote = remote;
        self
    }

    pub fn remote_sandbox(mut self, remote_sandbox: Option<h_agent_tool::RemoteSandbox>) -> Self {
        self.options.remote_sandbox = remote_sandbox;
        self
    }

    pub fn remote_fs(mut self, remote_fs: Option<h_agent_tool::RemoteShell>) -> Self {
        self.options.remote_fs = remote_fs;
        self
    }

    pub fn exec_sandbox(mut self, exec_sandbox: Option<Arc<dyn Sandbox>>) -> Self {
        self.options.exec_sandbox = exec_sandbox;
        self
    }

    pub fn approver(mut self, approver: Option<Arc<dyn Approver>>) -> Self {
        self.options.approver = approver;
        self
    }

    pub fn child_approver(mut self, child_approver: Option<Arc<dyn Approver>>) -> Self {
        self.options.child_approver = child_approver;
        self
    }

    pub fn mcp_auth(mut self, mcp_auth: Option<Arc<dyn McpAuth>>) -> Self {
        self.options.mcp_auth = mcp_auth;
        self
    }

    pub fn memory(mut self, memory: Option<Arc<dyn Tool>>) -> Self {
        self.options.memory = memory;
        self
    }

    pub fn limits(mut self, limits: Limits) -> Self {
        self.options.limits = limits;
        self
    }

    pub fn system(mut self, system: impl Into<String>) -> Self {
        self.options.system = system.into();
        self
    }

    pub fn parent_session(mut self, parent_session: impl Into<String>) -> Self {
        self.options.parent_session = parent_session.into();
        self
    }

    pub fn goal(mut self, goal: bool) -> Self {
        self.options.goal = goal;
        self
    }

    pub fn workbench(mut self, workbench: Option<&'a Workbench>) -> Self {
        self.options.workbench = workbench;
        self
    }

    pub fn asker(mut self, asker: Option<Arc<dyn Asker>>) -> Self {
        self.options.asker = asker;
        self
    }

    pub fn middleware(mut self, middleware: Option<Arc<dyn h_agent_tool::ToolMiddleware>>) -> Self {
        self.options.middleware = middleware;
        self
    }

    /// Add one tool this host supplies. Call it once per tool; order is the
    /// order they are registered in, which only matters for error messages.
    pub fn tool(mut self, tool: Arc<dyn Tool>, class: Class) -> Self {
        self.options.extra.push((tool, class));
        self
    }

    /// Host-level hooks inherited by delegated children.
    pub fn hooks(mut self, hooks: h_agent_agent::Hooks) -> Self {
        self.options.hooks = hooks;
        self
    }

    pub fn build(self) -> BuildOptions<'a> {
        self.options
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use h_agent_core::{Error, ErrorKind, Result as CoreResult};
    use h_agent_llm::{Request, Stream};

    struct NoStream;

    impl Provider for NoStream {
        fn stream(&self, _request: &Request) -> CoreResult<Box<dyn Stream>> {
            Err(Error::new(
                ErrorKind::Invalid,
                "the builder test never streams",
            ))
        }
    }

    #[test]
    fn builder_supplies_the_defaults_and_keeps_the_explicit_ones() {
        let cfg = Config::defaults();
        let options = BuildOptions::builder(
            &cfg,
            Arc::new(NoStream),
            "test-model",
            PathBuf::from("data"),
            "workspace",
            "full-access",
        )
        .system("system")
        .parent_session("session")
        .goal(true)
        .build();

        assert_eq!(options.model, "test-model");
        assert_eq!(options.system, "system");
        assert_eq!(options.parent_session, "session");
        assert!(options.goal);
        assert!(options.log.is_none());
        assert!(options.exec_sandbox.is_none());
        assert!(options.workbench.is_none());
        assert_eq!(options.limits, DefaultLimits);
    }
}
