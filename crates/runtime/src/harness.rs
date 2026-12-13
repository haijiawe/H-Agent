//! The host-facing façade: one runtime plus one resident turn loop.
//!
//! Assembling a usable agent used to be two independent acts: build
//! [`Runtime`] for tools, then construct [`agent_evolution_agent::Agent`] and
//! remember to hand it `runtime.runner()` and `runtime.hooks()`. Forgetting
//! either produced an agent that could not call tools or silently ignored
//! plugin hooks. [`Harness`] makes that one act.
//!
//! It is deliberately thin. The runtime still owns MCP clients and plugin
//! processes, the agent still owns the log and the loop, and a host that needs
//! either can borrow both. What changes is that the default wiring is correct
//! before the first turn.

use agent_evolution_agent::{Agent, Options, RunResult};
use agent_evolution_core::Error;

use crate::Runtime;

/// A runtime and the resident loop that uses it.
pub struct Harness {
    runtime: Runtime,
    agent: Agent,
}

impl Harness {
    /// Build a harness from an assembled runtime and the caller's loop options.
    ///
    /// `options.tools` is filled with the runtime's executor when the caller
    /// left it empty. Hooks supplied by the caller are kept, and the runtime's
    /// plugin hooks are appended after them, so a host's own policy sees a call
    /// before a plugin does.
    pub fn new(runtime: Runtime, mut options: Options) -> Result<Self, Error> {
        if options.tools.is_none() {
            options.tools = Some(runtime.runner());
        }
        options.hooks.extend(runtime.hooks());
        let agent = Agent::new(options)?;
        Ok(Self { runtime, agent })
    }

    /// Run one user turn. The error accompanies, and never replaces, the
    /// partial result, exactly as [`Agent::run`] reports it.
    pub fn run(&self, text: &str) -> (RunResult, Option<Error>) {
        self.agent.run(text)
    }

    /// The loop, for callers that need cancel handles, snapshots or hooks.
    pub fn agent(&self) -> &Agent {
        &self.agent
    }

    /// The tools, for callers that need a catalog or a diagnostic count.
    pub fn runtime(&self) -> &Runtime {
        &self.runtime
    }

    /// Close MCP clients and unload plugins. Dropping the harness also does it.
    pub fn close(&mut self) {
        self.runtime.close();
    }
}
