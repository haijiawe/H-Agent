//! Card-set eval: one offline fixture check and one live runner.
//!
//! A suite is either the general-task cards or the kernel cards. The cards name
//! a task, its inputs, its allowed tools, its budget, and the checks its output
//! must satisfy. The offline half runs the checks against each card's own
//! fixture. That proves the card, fixture and checker agree; it does **not**
//! prove a model can do the task, so that report says `agent=not-run` out loud.
//!
//! The live half runs the same cards through the real agent loop, a configured
//! provider, the real tool executor and a temporary workspace. It filters the
//! tool surface to the card's `allowedTools`, enforces its tool-call budget, and
//! runs every check including the `liveOnly` ones. A live `PASS` is evidence
//! about one model on one machine, not a benchmark.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use h_agent_agent::{Agent, EventLog, Options as AgentOptions, ToolResult, ToolRunner};
use h_agent_llm::{Provider, ToolCall as LlmCall, ToolSpec};
use h_agent_session::{Options as StoreOptions, Store};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{one_line, EXIT_FAILURE, EXIT_OK, EXIT_USAGE};

mod cards;
mod fixture;
mod live;
mod report;
mod stats;
mod suite;
mod types;

use cards::*;
use fixture::*;
#[cfg(test)]
use live::*;
use report::*;
use stats::*;
use types::*;

pub use fixture::run;
pub(crate) use fixture::run_suite;
pub use live::{run_live, LiveOptions};
pub use report::trend;
pub(crate) use report::trend_for;
pub(crate) use suite::{for_mode as suite_for_mode, Suite, GENERAL, KERNEL};

#[cfg(test)]
mod tests;
