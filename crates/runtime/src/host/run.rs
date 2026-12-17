//! Re-export of the agent crate's active-run table.
//!
//! The implementation lives in `h-agent-agent` so L2 crates (the turn loop and
//! subagent runner) can share it without depending on this L3 runtime crate.
//! This path stays public for hosts already importing `h_agent_runtime::run`.

pub use h_agent_agent::run_coordinator::RunCoordinator;
