//! The host-facing façade: one runtime and one resident turn loop.
//!
//! A client that wants to run the agent used to assemble two objects and hope
//! they stayed alive together: [`Runtime`] for tools, then
//! [`h_agent_agent::Agent`] with `runtime.runner()` and
//! `runtime.hooks()`. Dropping the runtime early closed the MCP clients and
//! unloaded plugin hosts while the agent still held their tool handles.
//!
//! [`Host`] owns both. It fills the tool runner when the caller did not install
//! one, installs plugin hooks before caller hooks, and keeps the runtime alive
//! for the whole turn. It does not parse CLI flags, open a session log, choose a
//! provider or decide a sandbox policy; those remain host adapters.

use std::sync::Arc;

use h_agent_agent::{Agent, Options, RunResult, ToolRunner};
use h_agent_core::Error;

use crate::{Runtime, RuntimeOptions};

/// Which tool runner a host wants for its turns.
///
/// `Options::tools == None` used to mean "use the runtime's executor" in
/// [`Host::from_runtime`] and "no tools at all" in the web runner and the
/// CLI's tool-less workbenches. The choice is now explicit; the historical
/// constructors remain as thin adapters so existing callers keep their
/// previous meaning while new hosts state their intent once.
#[derive(Clone)]
pub enum RunnerChoice {
    /// Use the runtime's executor unless the caller already installed a
    /// wrapped runner in `Options::tools` (for example a search workbench).
    RuntimeDefault,
    /// Offer no tools at all, even if `Options::tools` was left populated.
    Disabled,
    /// Use exactly this runner in place of the runtime's executor.
    Custom(Arc<dyn ToolRunner>),
}

/// A runtime and the resident loop that uses it.
///
/// The agent is dropped first, then the runtime, so a tool handle cannot outlive
/// the plugin host or MCP client that serves it.
pub struct Host {
    agent: Agent,
    runtime: Runtime,
}

impl Host {
    /// Build a runtime, then a host around it.
    ///
    /// This is the shortest path for a library client that already has
    /// [`RuntimeOptions`] and [`Options`]. A host that needs to inspect the
    /// catalog before writing its system prompt can call [`Runtime::build`],
    /// use the catalog, then pass the runtime to [`Host::from_runtime`].
    pub fn from_options(
        runtime_options: RuntimeOptions<'_>,
        agent_options: Options,
    ) -> Result<Self, Error> {
        Self::from_options_with_runner(runtime_options, agent_options, RunnerChoice::RuntimeDefault)
    }

    /// Build a runtime and a host with an explicit runner choice.
    ///
    /// Runtime defaults are applied once here, then the runner choice is
    /// resolved through [`Host::from_runtime_with_runner`].
    pub fn from_options_with_runner(
        runtime_options: RuntimeOptions<'_>,
        agent_options: Options,
        runner: RunnerChoice,
    ) -> Result<Self, Error> {
        let runtime = Runtime::build(runtime_options)?;
        let mut agent_options = agent_options;
        runtime.apply_agent_defaults(&mut agent_options);
        Self::from_runtime_with_runner(runtime, agent_options, runner)
    }

    /// Build a host from an assembled runtime and the caller's loop options.
    ///
    /// Unlike [`Host::from_options`], this does not apply [`Runtime`]'s
    /// captured `[context]`/`[cache]` defaults: callers that assembled their
    /// options first keep full control. Call `runtime.apply_agent_defaults`
    /// before this method when the defaults are wanted.
    ///
    /// `options.tools` is filled with the runtime's executor when the caller
    /// left it empty. A caller that wrapped the executor (a search workbench,
    /// an auto-verify adapter) keeps that runner. Plugin hooks are installed
    /// before the caller's hooks; this preserves the CLI order where a plugin's
    /// rewrite is seen before the host's own policy.
    pub fn from_runtime(runtime: Runtime, options: Options) -> Result<Self, Error> {
        Self::from_runtime_with_runner(runtime, options, RunnerChoice::RuntimeDefault)
    }

    /// Build a host from a runtime with an explicit runner choice.
    ///
    /// - `RuntimeDefault` fills an empty `options.tools` with the runtime's
    ///   executor and keeps a caller-installed runner untouched.
    /// - `Disabled` clears `options.tools` even if it was populated, so a
    ///   tool-less turn really has zero tools.
    /// - `Custom` installs exactly that runner.
    ///
    /// Plugin hooks are installed before the caller's hooks; this preserves the
    /// CLI order where a plugin's rewrite is seen before the host's own policy.
    pub fn from_runtime_with_runner(
        runtime: Runtime,
        mut options: Options,
        runner: RunnerChoice,
    ) -> Result<Self, Error> {
        match runner {
            RunnerChoice::RuntimeDefault => {
                if options.tools.is_none() {
                    options.tools = Some(runtime.runner());
                }
            }
            RunnerChoice::Disabled => options.tools = None,
            RunnerChoice::Custom(runner) => options.tools = Some(runner),
        }
        Self::assemble(runtime, options)
    }

    /// Build a host without filling an empty `options.tools`.
    ///
    /// Kept as a compatibility adapter: an already installed runner stays
    /// [`RunnerChoice::Custom`], while an empty slot means
    /// [`RunnerChoice::Disabled`]. New code should say which choice it means.
    pub fn from_runtime_without_default_runner(
        runtime: Runtime,
        mut options: Options,
    ) -> Result<Self, Error> {
        let choice = match options.tools.take() {
            Some(runner) => RunnerChoice::Custom(runner),
            None => RunnerChoice::Disabled,
        };
        Self::from_runtime_with_runner(runtime, options, choice)
    }

    fn assemble(runtime: Runtime, mut options: Options) -> Result<Self, Error> {
        let mut hooks = runtime.hooks().clone();
        hooks.extend(&options.hooks);
        options.hooks = hooks;
        if options.plan_review.is_none() {
            options.plan_review = runtime.plan_review();
        }
        if options.tool_review.is_none() {
            options.tool_review = runtime.tool_review();
        }
        // The script tool is built once with the runtime; give it this agent's
        // cancellation token so a cancel stops a running script too.
        runtime.bind_cancel(&options.cancel);
        let agent = Agent::new(options)?;
        Ok(Self { agent, runtime })
    }

    /// Run one user turn. The error accompanies, and never replaces, the
    /// partial result, exactly as [`Agent::run`] reports it.
    pub fn run(&self, text: &str) -> (RunResult, Option<Error>) {
        self.agent.run(text)
    }

    /// Run one turn with a system prompt that applies only to this run.
    pub fn run_with_system(&self, text: &str, system: Option<&str>) -> (RunResult, Option<Error>) {
        self.agent.run_with_system(text, system)
    }

    /// The loop, for callers that need cancel handles, snapshots or hooks.
    pub fn agent(&self) -> &Agent {
        &self.agent
    }

    /// The tools, for callers that need a catalog or a diagnostic count.
    pub fn runtime(&self) -> &Runtime {
        &self.runtime
    }

    /// Consume the host and close its MCP clients and plugin host now.
    ///
    /// Dropping the host does the same thing; this method exists for a client
    /// that wants the close to be an explicit statement in its own code.
    pub fn close(mut self) {
        self.runtime.close();
    }

    /// Split the two halves when a caller needs to keep one alive longer.
    ///
    /// The caller then owns both lifetimes: dropping the runtime before the
    /// agent has the same failure this type exists to prevent.
    pub fn into_parts(self) -> (Agent, Runtime) {
        (self.agent, self.runtime)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use h_agent_config::Config;
    use h_agent_core::Result as CoreResult;
    use h_agent_llm::{Delta, Provider, Request, Stream};
    use h_agent_session::{Options as StoreOptions, Store};

    struct OneShotProvider;

    struct OneShotStream {
        delivered: bool,
    }

    impl Provider for OneShotProvider {
        fn stream(&self, _request: &Request) -> CoreResult<Box<dyn Stream>> {
            Ok(Box::new(OneShotStream { delivered: false }))
        }
    }

    impl Stream for OneShotStream {
        fn recv(&mut self) -> CoreResult<Option<Delta>> {
            if self.delivered {
                return Ok(None);
            }
            self.delivered = true;
            Ok(Some(Delta {
                text: "hello from the host".into(),
                ..Delta::default()
            }))
        }

        fn close(&mut self) {}
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("agent-host-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create test dir");
        dir
    }

    #[test]
    fn host_owns_the_runtime_for_the_whole_turn() {
        let dir = temp_dir("one-turn");
        let log_path = dir.join("session.jsonl");
        let mut cfg = Config::defaults();
        cfg.skills.roots.clear();
        cfg.workbench.roots.clear();
        let set = h_agent_workbench::builtin().expect("builtin workbenches");
        let workbench = set
            .get("general")
            .cloned()
            .expect("the general workbench is built in");
        let provider: Arc<dyn Provider> = Arc::new(OneShotProvider);
        let runtime = Runtime::build(
            RuntimeOptions::builder(
                &cfg,
                Arc::clone(&provider),
                "test-model",
                dir.clone(),
                dir.to_string_lossy().into_owned(),
                "full-access",
            )
            .parent_session("host-test")
            .workbench(Some(&workbench))
            .build(),
        )
        .expect("runtime builds");

        let store = Arc::new(
            Store::open(
                &log_path,
                StoreOptions {
                    no_fsync: true,
                    ..StoreOptions::default()
                },
            )
            .expect("open test log"),
        );
        let log: Arc<dyn h_agent_agent::EventLog> = store;
        let mut options = Options::new(
            provider,
            log,
            "test-model",
            "host-test",
            dir.to_string_lossy().into_owned(),
        );
        options.system = "You are a test host.".into();

        let host = Host::from_runtime(runtime, options).expect("host builds");
        let (result, error) = host.run("say hello");

        assert!(error.is_none(), "turn failed: {error:?}");
        assert_eq!(result.last_text, "hello from the host");
    }
}
