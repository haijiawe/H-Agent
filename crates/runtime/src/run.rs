//! Re-export of the agent crate's active-run table.
//!
//! The implementation lives in `agent-agent` so L2 crates (the turn loop and
//! subagent runner) can share it without depending on this L3 runtime crate.
//! This path stays public for hosts already importing `agent_runtime::run`.

pub use agent_agent::run_coordinator::RunCoordinator;
