//! Compatibility re-export for the sandbox bridge.
//!
//! The implementation moved to `h-agent-runtime` so a library host can
//! install the same enforcer without depending on this binary crate. The CLI
//! keeps this module path because commands and tests already name it.

pub use h_agent_runtime::exec_sandbox::*;
