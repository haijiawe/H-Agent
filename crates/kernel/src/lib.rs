//! The kernel, as one crate.
//!
//! A fork should not have to learn which of twenty-six crates holds `Agent`,
//! which holds the `Store`, and which one only exists to wire the other two.
//! This crate is that answer: depend on it, `use agent_evolution_kernel::*`,
//! and the surface below is the whole kernel.
//!
//! What is here is a promise: these names keep their meaning across minor
//! versions. What is not here is not a promise — a nested module, a helper that
//! only the CLI needs, anything a recipe in `docs/30-extension-recipes.md`
//! tells you to edit rather than import. Adding a name to this list is the
//! cheapest way to promise stability and the easiest way to promise too much,
//! so the list stays deliberately short: the pieces a host needs to open a log,
//! build a provider, run a turn, and read what happened.
//!
//! This crate has no logic of its own. If you need to change a behaviour, the
//! crate that owns it is one `pub use` away, and the layer map in
//! `architecture.yaml` says which way dependencies are allowed to point.

pub use agent_evolution_agent::{Agent, EventLog, Options as AgentOptions, ToolResult, ToolRunner};
pub use agent_evolution_config::Config;
pub use agent_evolution_core::{Error, ErrorKind, Event, EventType, Result};
pub use agent_evolution_llm::{
    Delta, Provider, Request, Stream, ToolCall, ToolCallDelta, ToolSpec,
};
pub use agent_evolution_runtime::{Host, Runtime, RuntimeOptions};
pub use agent_evolution_session::{Options as StoreOptions, Store};
pub use agent_evolution_tool::{Call, Executor, Registry, Rule, Rules, Tool};
